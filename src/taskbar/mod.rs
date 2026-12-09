use parking_lot::Mutex;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, TreeScope_Descendants,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::{
    SHQueryUserNotificationState, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, FindWindowW, GetClassNameW, GetForegroundWindow, GetWindowRect, IsWindow,
    IsWindowVisible,
};

#[derive(Debug, Clone)]
pub struct TaskbarGeometry {
    #[allow(dead_code)]
    pub taskbar_hwnd: isize,
    pub taskbar_rect: RECT,
    pub monitor_rect: RECT,
    pub safe_left: i32,
    pub safe_right: i32,
    pub available_width: i32,
    pub taskbar_height: i32,
    pub dpi_scale: f32,
    pub is_light_theme: bool,
    pub should_hide: bool,
    pub hide_reason: &'static str,
}

impl Default for TaskbarGeometry {
    fn default() -> Self {
        Self {
            taskbar_hwnd: 0,
            taskbar_rect: RECT {
                left: 0,
                top: 1032,
                right: 1920,
                bottom: 1080,
            },
            monitor_rect: RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            },
            safe_left: 8,
            safe_right: 620,
            available_width: 612,
            taskbar_height: 48,
            dpi_scale: 1.0,
            is_light_theme: false,
            should_hide: false,
            hide_reason: "",
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct UiaBlankSpan {
    safe_left: i32,
    safe_right: i32,
    updated_at: Instant,
}

pub struct TaskbarTracker {
    uia_span: Arc<Mutex<Option<UiaBlankSpan>>>,
}

impl TaskbarTracker {
    pub fn new() -> Self {
        let uia_span: Arc<Mutex<Option<UiaBlankSpan>>> = Arc::new(Mutex::new(None));
        let uia_bg = Arc::clone(&uia_span);

        thread::Builder::new()
            .name("lumen-taskbar-uia".to_string())
            .spawn(move || unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                let uia: Option<IUIAutomation> =
                    CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok();
                loop {
                    if let Some(ref auto) = uia {
                        if let Some(span) = probe_taskbar_blank_uia(auto) {
                            *uia_bg.lock() = Some(span);
                        }
                    }
                    thread::sleep(Duration::from_millis(1200));
                }
            })
            .ok();

        Self { uia_span }
    }

    pub fn query(&self, own_hwnd: HWND) -> TaskbarGeometry {
        unsafe {
            let tb_hwnd = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null())
                .unwrap_or_default();
            if tb_hwnd.is_invalid() || !IsWindow(tb_hwnd).as_bool() {
                return TaskbarGeometry {
                    should_hide: true,
                    hide_reason: "no_shell_tray",
                    ..Default::default()
                };
            }

            let mut tb_rect = RECT::default();
            if GetWindowRect(tb_hwnd, &mut tb_rect).is_err() {
                return TaskbarGeometry {
                    should_hide: true,
                    hide_reason: "no_shell_tray",
                    ..Default::default()
                };
            }

            let hmon = MonitorFromWindow(tb_hwnd, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let mut mon_rect = tb_rect;
            if GetMonitorInfoW(hmon, &mut mi).as_bool() {
                mon_rect = mi.rcMonitor;
            }

            let dpi = GetDpiForWindow(tb_hwnd);
            let dpi_scale = if dpi >= 96 { dpi as f32 / 96.0 } else { 1.0 };

            let tb_width = (tb_rect.right - tb_rect.left).max(1);
            let tb_height = (tb_rect.bottom - tb_rect.top).max(1);

            // Detect taskbar auto-hide / off-screen / minimized state
            let tb_visible = IsWindowVisible(tb_hwnd).as_bool();
            let auto_hidden = tb_rect.top >= mon_rect.bottom - 4 || tb_height < 24;
            let fullscreen = is_fullscreen_active(own_hwnd, tb_hwnd, mon_rect);
            let should_hide = !tb_visible || auto_hidden || fullscreen;
            let hide_reason = if !tb_visible {
                "tb_not_visible"
            } else if auto_hidden {
                "tb_auto_hidden"
            } else if fullscreen {
                "fullscreen_active"
            } else {
                ""
            };

            let is_light_theme = read_system_uses_light_theme();

            // Determine safe horizontal blank region inside taskbar left area
            let pad = (6.0 * dpi_scale).round() as i32;
            let mut safe_left = tb_rect.left + pad;
            let mut safe_right = tb_rect.left + (tb_width * 34 / 100);

            if let Ok(tray_hwnd) = FindWindowExW(tb_hwnd, None, w!("TrayNotifyWnd"), PCWSTR::null()) {
                if !tray_hwnd.is_invalid() {
                    let mut tray_rect = RECT::default();
                    if GetWindowRect(tray_hwnd, &mut tray_rect).is_ok() {
                        safe_right = safe_right.min(tray_rect.left - pad);
                    }
                }
            }

            if let Some(span) = *self.uia_span.lock() {
                if span.updated_at.elapsed() < Duration::from_secs(6)
                    && span.safe_right > span.safe_left + (80.0 * dpi_scale) as i32
                    && span.safe_left >= tb_rect.left
                    && span.safe_right <= tb_rect.right
                {
                    safe_left = span.safe_left;
                    safe_right = span.safe_right;
                }
            }

            let available_width = (safe_right - safe_left).max(0);

            TaskbarGeometry {
                taskbar_hwnd: tb_hwnd.0 as isize,
                taskbar_rect: tb_rect,
                monitor_rect: mon_rect,
                safe_left,
                safe_right,
                available_width,
                taskbar_height: tb_height,
                dpi_scale,
                is_light_theme,
                should_hide,
                hide_reason,
            }
        }
    }
}

unsafe fn probe_taskbar_blank_uia(auto: &IUIAutomation) -> Option<UiaBlankSpan> {
    let tb_hwnd = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()).ok()?;
    if tb_hwnd.is_invalid() {
        return None;
    }

    let mut tb_rect = RECT::default();
    GetWindowRect(tb_hwnd, &mut tb_rect).ok()?;
    let dpi = GetDpiForWindow(tb_hwnd);
    let scale = if dpi >= 96 { dpi as f32 / 96.0 } else { 1.0 };
    let tb_width = (tb_rect.right - tb_rect.left).max(1);
    let pad = (6.0 * scale).round() as i32;

    let mut tray_left = tb_rect.right - (180.0 * scale) as i32;
    if let Ok(tray_hwnd) = FindWindowExW(tb_hwnd, None, w!("TrayNotifyWnd"), PCWSTR::null()) {
        if !tray_hwnd.is_invalid() {
            let mut tr = RECT::default();
            if GetWindowRect(tray_hwnd, &mut tr).is_ok() && tr.left > tb_rect.left {
                tray_left = tr.left;
            }
        }
    }

    let root = auto.ElementFromHandle(tb_hwnd).ok()?;
    let cond = auto.CreateTrueCondition().ok()?;
    let elements = root.FindAll(TreeScope_Descendants, &cond).ok()?;
    let len = elements.Length().ok()?;

    let mut widgets_right: Option<i32> = None;
    let mut start_left: Option<i32> = None;
    let mut center_or_left_rects: Vec<RECT> = Vec::new();

    for i in 0..len {
        let Ok(el) = elements.GetElement(i) else {
            continue;
        };
        let Ok(r) = el.CurrentBoundingRectangle() else {
            continue;
        };
        let w = r.right - r.left;
        let h = r.bottom - r.top;
        if w <= 4 || h <= 4 || w >= (tb_width * 75 / 100) {
            continue;
        }
        // Only consider elements inside the main taskbar area (left of TrayNotifyWnd)
        if r.right > tray_left + 4 || r.left < tb_rect.left - 2 {
            continue;
        }

        let aid = el
            .CurrentAutomationId()
            .map(|b| b.to_string())
            .unwrap_or_default();
        let cls = el
            .CurrentClassName()
            .map(|b| b.to_string())
            .unwrap_or_default();

        if aid.contains("Widgets") || cls.contains("Widgets") {
            if r.right < tb_rect.left + (tb_width * 30 / 100) {
                widgets_right = Some(widgets_right.map_or(r.right, |cur| cur.max(r.right)));
            }
            continue;
        }

        let is_start = aid.contains("StartButton") || aid == "Start";
        if is_start {
            start_left = Some(r.left);
        }

        let is_taskbar_item = is_start
            || aid.contains("Search")
            || aid.contains("TaskView")
            || aid.contains("Appid:")
            || cls.contains("TaskListButton")
            || cls.contains("ToggleButton")
            || cls.contains("ExperienceToggleButton");

        if is_taskbar_item {
            center_or_left_rects.push(r);
        }
    }

    let left_edge = widgets_right
        .map(|wr| wr + pad)
        .unwrap_or(tb_rect.left + pad);

    // Determine whether taskbar icons are centered or left-aligned
    let is_left_aligned = start_left
        .map(|sl| sl < tb_rect.left + (110.0 * scale) as i32)
        .unwrap_or(false);

    if is_left_aligned {
        // Left-aligned taskbar: place to the right of the last taskbar icon up to TrayNotifyWnd
        let occupied_right = center_or_left_rects
            .iter()
            .filter(|r| r.right < tray_left - (40.0 * scale) as i32)
            .map(|r| r.right)
            .max()
            .unwrap_or(left_edge);
        let s_left = (occupied_right + pad).max(left_edge);
        let s_right = (tray_left - pad).max(s_left);
        return Some(UiaBlankSpan {
            safe_left: s_left,
            safe_right: s_right,
            updated_at: Instant::now(),
        });
    }

    // Centered Win11 taskbar: find the leftmost centered icon strictly to the right of widgets
    let center_left = center_or_left_rects
        .iter()
        .filter(|r| r.left > left_edge + (40.0 * scale) as i32)
        .map(|r| r.left)
        .min()
        .unwrap_or_else(|| tb_rect.left + (tb_width * 36 / 100));

    let s_right = (center_left - pad).min(tray_left - pad).max(left_edge);
    Some(UiaBlankSpan {
        safe_left: left_edge,
        safe_right: s_right,
        updated_at: Instant::now(),
    })
}

unsafe fn is_fullscreen_active(own_hwnd: HWND, tb_hwnd: HWND, monitor_rect: RECT) -> bool {
    if let Ok(state) = SHQueryUserNotificationState() {
        if state == QUNS_RUNNING_D3D_FULL_SCREEN || state == QUNS_PRESENTATION_MODE {
            return true;
        }
    }

    let fg = GetForegroundWindow();
    if fg.is_invalid() || fg == own_hwnd || fg == tb_hwnd {
        return false;
    }

    let mut cls_buf = [0u16; 64];
    let len = GetClassNameW(fg, &mut cls_buf);
    if len > 0 {
        let cls = String::from_utf16_lossy(&cls_buf[..len as usize]);
        if cls == "Progman" || cls == "WorkerW" || cls == "Shell_TrayWnd" || cls == "Shell_SecondaryTrayWnd" {
            return false;
        }
    }

    let mut fg_rect = RECT::default();
    if GetWindowRect(fg, &mut fg_rect).is_ok() {
        let covers_screen = fg_rect.left <= monitor_rect.left + 1
            && fg_rect.top <= monitor_rect.top + 1
            && fg_rect.right >= monitor_rect.right - 1
            && fg_rect.bottom >= monitor_rect.bottom - 1;
        if covers_screen {
            return true;
        }
    }
    false
}

fn read_system_uses_light_theme() -> bool {
    unsafe {
        let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\0"
            .encode_utf16()
            .collect();
        let val_name: Vec<u16> = "SystemUsesLightTheme\0".encode_utf16().collect();
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        )
        .is_err()
        {
            return false;
        }
        let mut data: u32 = 0;
        let mut data_size = std::mem::size_of::<u32>() as u32;
        let ok = RegQueryValueExW(
            hkey,
            PCWSTR(val_name.as_ptr()),
            None,
            None,
            Some(&mut data as *mut u32 as *mut u8),
            Some(&mut data_size),
        )
        .is_ok();
        let _ = RegCloseKey(hkey);
        ok && data == 1
    }
}
