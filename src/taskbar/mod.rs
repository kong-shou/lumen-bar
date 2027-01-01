use crate::config::DockAlignment;
use parking_lot::Mutex;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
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
    CUIAutomation, IUIAutomation, IUIAutomationCondition, TreeScope_Descendants,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::{
    SHQueryUserNotificationState, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, FindWindowW, GetClassNameW, GetForegroundWindow, GetWindowRect,
    IsWindow, IsWindowVisible,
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
    #[allow(dead_code)]
    pub hide_reason: &'static str,
    pub monitor_count: usize,
    pub active_monitor_idx: usize,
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
            monitor_count: 1,
            active_monitor_idx: 0,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct UiaBlankSpan {
    tb_hwnd: isize,
    dock_alignment: DockAlignment,
    safe_left: i32,
    safe_right: i32,
    updated_at: Instant,
}

struct TaskbarCache {
    taskbars: Vec<HWND>,
    taskbars_updated_at: Option<Instant>,
    is_light_theme: bool,
    theme_updated_at: Option<Instant>,
    fullscreen_active: bool,
    fullscreen_updated_at: Option<Instant>,
    fullscreen_monitor: (i32, i32, i32, i32),
}

impl Default for TaskbarCache {
    fn default() -> Self {
        Self {
            taskbars: Vec::new(),
            taskbars_updated_at: None,
            is_light_theme: false,
            theme_updated_at: None,
            fullscreen_active: false,
            fullscreen_updated_at: None,
            fullscreen_monitor: (0, 0, 0, 0),
        }
    }
}

pub struct TaskbarTracker {
    uia_span: Arc<Mutex<Option<UiaBlankSpan>>>,
    probe_req: Arc<Mutex<(usize, DockAlignment)>>,
    cache: Mutex<TaskbarCache>,
}

impl TaskbarTracker {
    pub fn new() -> Self {
        let uia_span: Arc<Mutex<Option<UiaBlankSpan>>> = Arc::new(Mutex::new(None));
        let uia_bg = Arc::clone(&uia_span);
        let probe_req = Arc::new(Mutex::new((0usize, DockAlignment::Auto)));
        let req_bg = Arc::clone(&probe_req);

        thread::Builder::new()
            .name("lumen-taskbar-uia".to_string())
            .spawn(move || unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                let uia: Option<IUIAutomation> =
                    CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok();
                let true_cond: Option<IUIAutomationCondition> =
                    uia.as_ref().and_then(|auto| auto.CreateTrueCondition().ok());
                let mut last_req = (usize::MAX, DockAlignment::Auto);
                let mut last_probe = Instant::now() - Duration::from_secs(10);
                loop {
                    let cur_req = *req_bg.lock();
                    if cur_req != last_req || last_probe.elapsed() >= Duration::from_millis(2500) {
                        last_req = cur_req;
                        last_probe = Instant::now();
                        if let (Some(ref auto), Some(ref cond)) = (&uia, &true_cond) {
                            let tbs = enumerate_taskbar_windows();
                            if !tbs.is_empty() {
                                let idx = cur_req.0.min(tbs.len() - 1);
                                let is_primary = idx == 0;
                                if let Some(span) = probe_taskbar_blank_uia(
                                    auto,
                                    cond,
                                    tbs[idx],
                                    is_primary,
                                    cur_req.1,
                                ) {
                                    *uia_bg.lock() = Some(span);
                                }
                            }
                        }
                    }
                    thread::sleep(Duration::from_millis(220));
                }
            })
            .ok();

        Self {
            uia_span,
            probe_req,
            cache: Mutex::new(TaskbarCache::default()),
        }
    }

    pub fn invalidate_cache(&self) {
        let mut c = self.cache.lock();
        c.taskbars_updated_at = None;
        c.theme_updated_at = None;
        c.fullscreen_updated_at = None;
    }

    pub fn query(
        &self,
        own_hwnd: HWND,
        target_monitor: usize,
        dock_alignment: DockAlignment,
        hide_in_fullscreen: bool,
    ) -> TaskbarGeometry {
        *self.probe_req.lock() = (target_monitor, dock_alignment);

        unsafe {
            let now = Instant::now();
            let (monitor_count, active_monitor_idx, tb_hwnd) = {
                let mut c = self.cache.lock();
                let need_refresh = c.taskbars.is_empty()
                    || c.taskbars_updated_at
                        .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_millis(1500))
                    || c.taskbars
                        .iter()
                        .any(|&h| h.is_invalid() || !IsWindow(h).as_bool());
                if need_refresh {
                    c.taskbars = enumerate_taskbar_windows();
                    c.taskbars_updated_at = Some(now);
                }
                if c.taskbars.is_empty() {
                    return TaskbarGeometry {
                        should_hide: true,
                        hide_reason: "no_shell_tray",
                        ..Default::default()
                    };
                }
                let mc = c.taskbars.len();
                let idx = target_monitor.min(mc - 1);
                (mc, idx, c.taskbars[idx])
            };
            if tb_hwnd.is_invalid() || !IsWindow(tb_hwnd).as_bool() {
                return TaskbarGeometry {
                    should_hide: true,
                    hide_reason: "no_shell_tray",
                    monitor_count,
                    active_monitor_idx,
                    ..Default::default()
                };
            }

            let mut tb_rect = RECT::default();
            if GetWindowRect(tb_hwnd, &mut tb_rect).is_err() {
                return TaskbarGeometry {
                    should_hide: true,
                    hide_reason: "no_shell_tray",
                    monitor_count,
                    active_monitor_idx,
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

            let tb_visible = IsWindowVisible(tb_hwnd).as_bool();
            let auto_hidden = tb_rect.top >= mon_rect.bottom - 4 || tb_height < 24;
            let mon_tuple = (mon_rect.left, mon_rect.top, mon_rect.right, mon_rect.bottom);
            let fullscreen = if hide_in_fullscreen {
                let mut c = self.cache.lock();
                let need_fs = c.fullscreen_monitor != mon_tuple
                    || c.fullscreen_updated_at
                        .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_millis(500));
                if need_fs {
                    c.fullscreen_active = is_fullscreen_active(own_hwnd, tb_hwnd, mon_rect);
                    c.fullscreen_updated_at = Some(now);
                    c.fullscreen_monitor = mon_tuple;
                }
                c.fullscreen_active
            } else {
                false
            };
            let (should_hide, hide_reason) =
                resolve_strip_visibility(tb_visible, auto_hidden, fullscreen, hide_in_fullscreen);

            let is_light_theme = {
                let mut c = self.cache.lock();
                let need_theme = c
                    .theme_updated_at
                    .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_millis(2000));
                if need_theme {
                    c.is_light_theme = read_system_uses_light_theme();
                    c.theme_updated_at = Some(now);
                }
                c.is_light_theme
            };

            // Fallback bounds before UIA probe arrives
            let pad = (6.0 * dpi_scale).round() as i32;
            let mut safe_left = tb_rect.left + pad;
            let mut safe_right = tb_rect.left + (tb_width * 34 / 100);

            if active_monitor_idx == 0 {
                if let Ok(tray_hwnd) =
                    FindWindowExW(tb_hwnd, None, w!("TrayNotifyWnd"), PCWSTR::null())
                {
                    if !tray_hwnd.is_invalid() {
                        let mut tray_rect = RECT::default();
                        if GetWindowRect(tray_hwnd, &mut tray_rect).is_ok() {
                            safe_right = safe_right.min(tray_rect.left - pad);
                        }
                    }
                }
            } else {
                safe_right = tb_rect.right - (84.0 * dpi_scale).round() as i32;
            }

            if let Some(span) = *self.uia_span.lock() {
                if span.tb_hwnd == tb_hwnd.0 as isize
                    && span.dock_alignment == dock_alignment
                    && span.updated_at.elapsed() < Duration::from_secs(10)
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
                monitor_count,
                active_monitor_idx,
            }
        }
    }
}

fn utf16_eq_ascii(slice: &[u16], ascii: &str) -> bool {
    let bytes = ascii.as_bytes();
    if slice.len() != bytes.len() {
        return false;
    }
    slice.iter().zip(bytes.iter()).all(|(&u, &b)| u == b as u16)
}

unsafe fn enumerate_taskbar_windows() -> Vec<HWND> {
    let mut out = Vec::new();
    if let Ok(primary) = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) {
        if !primary.is_invalid() && IsWindow(primary).as_bool() {
            out.push(primary);
        }
    }

    let mut secondary: Vec<(i32, HWND)> = Vec::new();
    let ptr = &mut secondary as *mut Vec<(i32, HWND)>;
    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
        let mut cls_buf = [0u16; 64];
        let len = GetClassNameW(hwnd, &mut cls_buf);
        if len > 0 && utf16_eq_ascii(&cls_buf[..len as usize], "Shell_SecondaryTrayWnd") {
            let mut r = RECT::default();
            let left = if GetWindowRect(hwnd, &mut r).is_ok() {
                r.left
            } else {
                0
            };
            let vec = &mut *(lparam.0 as *mut Vec<(i32, HWND)>);
            vec.push((left, hwnd));
        }
        BOOL(1)
    }
    let _ = EnumWindows(Some(enum_cb), LPARAM(ptr as isize));
    secondary.sort_by_key(|(left, _)| *left);
    for (_, hwnd) in secondary {
        out.push(hwnd);
    }
    out
}

pub fn select_dock_span(
    left_span: (i32, i32),
    right_span: (i32, i32),
    is_left_aligned: bool,
    align: DockAlignment,
    min_preferred: i32,
) -> (i32, i32) {
    let left_w = (left_span.1 - left_span.0).max(0);
    let right_w = (right_span.1 - right_span.0).max(0);

    match align {
        DockAlignment::LeftBlank => {
            if left_w >= min_preferred || right_w < min_preferred {
                left_span
            } else {
                right_span
            }
        }
        DockAlignment::RightBlank => {
            if right_w >= min_preferred || left_w < min_preferred {
                right_span
            } else {
                left_span
            }
        }
        DockAlignment::Auto => {
            if is_left_aligned {
                if right_w >= min_preferred {
                    right_span
                } else if left_w > right_w {
                    left_span
                } else {
                    right_span
                }
            } else if left_w >= min_preferred {
                left_span
            } else if right_w > left_w {
                right_span
            } else {
                left_span
            }
        }
    }
}

unsafe fn probe_taskbar_blank_uia(
    auto: &IUIAutomation,
    cond: &IUIAutomationCondition,
    tb_hwnd: HWND,
    is_primary: bool,
    dock_alignment: DockAlignment,
) -> Option<UiaBlankSpan> {
    if tb_hwnd.is_invalid() || !IsWindow(tb_hwnd).as_bool() {
        return None;
    }

    let mut tb_rect = RECT::default();
    GetWindowRect(tb_hwnd, &mut tb_rect).ok()?;
    let dpi = GetDpiForWindow(tb_hwnd);
    let scale = if dpi >= 96 { dpi as f32 / 96.0 } else { 1.0 };
    let tb_width = (tb_rect.right - tb_rect.left).max(1);
    let pad = (6.0 * scale).round() as i32;

    let mut tray_left = if is_primary {
        tb_rect.right - (180.0 * scale) as i32
    } else {
        tb_rect.right - (84.0 * scale) as i32
    };
    if is_primary {
        if let Ok(tray_hwnd) = FindWindowExW(tb_hwnd, None, w!("TrayNotifyWnd"), PCWSTR::null()) {
            if !tray_hwnd.is_invalid() {
                let mut tr = RECT::default();
                if GetWindowRect(tray_hwnd, &mut tr).is_ok() && tr.left > tb_rect.left {
                    tray_left = tr.left;
                }
            }
        }
    }

    let root = auto.ElementFromHandle(tb_hwnd).ok()?;
    let elements = root.FindAll(TreeScope_Descendants, cond).ok()?;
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

    let is_left_aligned = start_left
        .map(|sl| sl < tb_rect.left + (110.0 * scale) as i32)
        .unwrap_or(!is_primary);

    // Compute left blank span (to the left of the centered block)
    let center_left = center_or_left_rects
        .iter()
        .filter(|r| r.left > left_edge + (40.0 * scale) as i32)
        .map(|r| r.left)
        .min()
        .unwrap_or_else(|| tb_rect.left + (tb_width * 36 / 100));
    let left_span = (
        left_edge,
        (center_left - pad).min(tray_left - pad).max(left_edge),
    );

    // Compute right blank span (after the rightmost taskbar app icon up to TrayNotifyWnd)
    let occupied_right = center_or_left_rects
        .iter()
        .filter(|r| r.right < tray_left - (40.0 * scale) as i32)
        .map(|r| r.right)
        .max()
        .unwrap_or(left_edge);
    let r_left = (occupied_right + pad).max(left_edge);
    let right_span = (r_left, (tray_left - pad).max(r_left));

    let min_preferred = (120.0 * scale).round() as i32;
    let (s_left, s_right) = select_dock_span(
        left_span,
        right_span,
        is_left_aligned,
        dock_alignment,
        min_preferred,
    );

    Some(UiaBlankSpan {
        tb_hwnd: tb_hwnd.0 as isize,
        dock_alignment,
        safe_left: s_left,
        safe_right: s_right,
        updated_at: Instant::now(),
    })
}

pub fn resolve_strip_visibility(
    tb_visible: bool,
    auto_hidden: bool,
    fullscreen_detected: bool,
    hide_in_fullscreen: bool,
) -> (bool, &'static str) {
    if !tb_visible {
        (true, "tb_not_visible")
    } else if auto_hidden {
        (true, "tb_auto_hidden")
    } else if hide_in_fullscreen && fullscreen_detected {
        (true, "fullscreen_active")
    } else {
        (false, "")
    }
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
        let cls = &cls_buf[..len as usize];
        if utf16_eq_ascii(cls, "Progman")
            || utf16_eq_ascii(cls, "WorkerW")
            || utf16_eq_ascii(cls, "Shell_TrayWnd")
            || utf16_eq_ascii(cls, "Shell_SecondaryTrayWnd")
        {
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
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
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
            w!("SystemUsesLightTheme"),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_dock_span_respects_alignment_and_auto() {
        let left = (8, 560);
        let right = (1280, 1740);
        // Centered taskbar with Auto picks left blank
        assert_eq!(
            select_dock_span(left, right, false, DockAlignment::Auto, 120),
            left
        );
        // Left-aligned taskbar with Auto picks right blank
        assert_eq!(
            select_dock_span(left, right, true, DockAlignment::Auto, 120),
            right
        );
        // Explicit RightBlank picks right even when centered
        assert_eq!(
            select_dock_span(left, right, false, DockAlignment::RightBlank, 120),
            right
        );
        // Explicit LeftBlank with narrow left (<120) falls back to right if wide
        assert_eq!(
            select_dock_span((8, 60), right, true, DockAlignment::LeftBlank, 120),
            right
        );
    }

    #[test]
    fn fullscreen_dnd_toggle_controls_hide_behavior() {
        assert_eq!(
            resolve_strip_visibility(true, false, true, true),
            (true, "fullscreen_active")
        );
        assert_eq!(
            resolve_strip_visibility(true, false, true, false),
            (false, "")
        );
        // Taskbar visibility & auto-hide still take precedence even when fullscreen DND is off
        assert_eq!(
            resolve_strip_visibility(false, false, false, false),
            (true, "tb_not_visible")
        );
        assert_eq!(
            resolve_strip_visibility(true, true, true, false),
            (true, "tb_auto_hidden")
        );
    }
}
