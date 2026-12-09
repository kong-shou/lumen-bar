use crate::i18n::{tr, ResolvedLang};
use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::CreateBitmap;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, DestroyIcon, GetSystemMetrics, LoadImageW, HICON, ICONINFO, IMAGE_ICON,
    LR_DEFAULTCOLOR, SM_CXSMICON, SM_CYSMICON, WM_APP,
};

pub const WM_TRAY_CALLBACK: u32 = WM_APP + 42;
pub const WM_LBUTTONUP_CODE: u32 = 0x0202;
pub const WM_RBUTTONUP_CODE: u32 = 0x0205;

pub struct TrayIcon {
    hwnd: HWND,
    hicon: HICON,
    added: bool,
}

impl TrayIcon {
    pub fn new(hwnd: HWND) -> Self {
        let hicon = unsafe { load_embedded_tray_icon() };
        let mut tray = Self {
            hwnd,
            hicon,
            added: false,
        };
        tray.ensure_added();
        tray
    }

    pub fn ensure_added(&mut self) {
        unsafe {
            let mut nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: 1,
                uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
                uCallbackMessage: WM_TRAY_CALLBACK,
                hIcon: self.hicon,
                ..Default::default()
            };
            let tip: Vec<u16> = "LumenBar · 任务栏光学音频频谱".encode_utf16().collect();
            let copy_len = tip.len().min(nid.szTip.len() - 1);
            nid.szTip[..copy_len].copy_from_slice(&tip[..copy_len]);
            self.added = Shell_NotifyIconW(NIM_ADD, &nid).as_bool();
        }
    }

    pub fn update_tip(&self, lang: ResolvedLang) {
        if !self.added {
            return;
        }
        unsafe {
            let mut nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: 1,
                uFlags: NIF_TIP,
                ..Default::default()
            };
            let tip_str = tr(
                lang,
                "LumenBar · 任务栏光学音频频谱",
                "LumenBar · Taskbar Optical Audio Spectrum",
            );
            let tip: Vec<u16> = tip_str.encode_utf16().collect();
            let copy_len = tip.len().min(nid.szTip.len() - 1);
            nid.szTip[..copy_len].copy_from_slice(&tip[..copy_len]);
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        unsafe {
            if self.added {
                let nid = NOTIFYICONDATAW {
                    cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                    hWnd: self.hwnd,
                    uID: 1,
                    ..Default::default()
                };
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            }
            if !self.hicon.is_invalid() {
                let _ = DestroyIcon(self.hicon);
            }
        }
    }
}

unsafe fn load_embedded_tray_icon() -> HICON {
    let hinst = GetModuleHandleW(None).unwrap_or_default();
    let cx = GetSystemMetrics(SM_CXSMICON).max(16);
    let cy = GetSystemMetrics(SM_CYSMICON).max(16);
    if let Ok(handle) = LoadImageW(
        hinst,
        PCWSTR(1 as *const u16),
        IMAGE_ICON,
        cx,
        cy,
        LR_DEFAULTCOLOR,
    ) {
        if !handle.is_invalid() {
            return HICON(handle.0);
        }
    }
    create_prism_tray_icon()
}

/// Programmatically builds a luminous 32x32 ARGB prism spectrum icon in memory (fallback).
unsafe fn create_prism_tray_icon() -> HICON {
    let w = 32i32;
    let h = 32i32;
    let mut pixels = vec![0u32; (w * h) as usize];

    for y in 0..h {
        for x in 0..w {
            let nx = x as f32 / (w - 1) as f32;
            let ny = y as f32 / (h - 1) as f32;
            let dx = nx - 0.5;
            let dy = ny - 0.5;
            let dist = (dx * dx + dy * dy).sqrt();

            let mut r = 0.0f32;
            let mut g = 0.0f32;
            let mut b = 0.0f32;
            let mut a = 0.0f32;

            if dist <= 0.46 {
                a = 240.0;
                r = 22.0 + nx * 24.0;
                g = 26.0 + (1.0 - ny) * 28.0;
                b = 46.0 + nx * 42.0;
            }

            let bars = [
                (0.24f32, 0.36f32, (115.0, 175.0, 255.0)),
                (0.41f32, 0.62f32, (165.0, 130.0, 255.0)),
                (0.58f32, 0.74f32, (255.0, 210.0, 125.0)),
                (0.75f32, 0.46f32, (110.0, 240.0, 225.0)),
            ];
            for (bx, bh, (cr, cg, cb)) in bars {
                if (nx - bx).abs() <= 0.055 && ny >= (0.82 - bh) && ny <= 0.82 {
                    a = 255.0;
                    r = cr;
                    g = cg;
                    b = cb;
                }
            }

            let px = ((a as u32) << 24)
                | ((r.min(255.0) as u32) << 16)
                | ((g.min(255.0) as u32) << 8)
                | (b.min(255.0) as u32);
            pixels[(y * w + x) as usize] = px;
        }
    }

    let color_bmp = CreateBitmap(w, h, 1, 32, Some(pixels.as_ptr() as *const _));
    let mask_bytes = vec![0u8; ((w * h) / 8) as usize];
    let mask_bmp = CreateBitmap(w, h, 1, 1, Some(mask_bytes.as_ptr() as *const _));

    let ii = ICONINFO {
        fIcon: true.into(),
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask_bmp,
        hbmColor: color_bmp,
    };
    let hicon = CreateIconIndirect(&ii).unwrap_or_default();
    let _ = windows::Win32::Graphics::Gdi::DeleteObject(color_bmp);
    let _ = windows::Win32::Graphics::Gdi::DeleteObject(mask_bmp);
    hicon
}
