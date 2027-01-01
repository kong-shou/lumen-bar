use crate::audio::{
    AudioSessionInfo, IconBitmap, SessionCommand, SharedSessionPollMode, SharedSessions,
    SESSION_POLL_DRAWER_OPEN, SESSION_POLL_FALLBACK_TITLES,
};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use windows::core::{Interface, PCWSTR, PWSTR};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, S_OK};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom,
};
use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::{
    eConsole, eRender, AudioSessionStateActive, IAudioSessionControl2, IAudioSessionEnumerator,
    IAudioSessionManager2, IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, CLSCTX_INPROC_SERVER,
    COINIT_MULTITHREADED,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Shell::{SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, EnumWindows, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId,
    IsWindowVisible, HICON,
};

struct CachedSessionMeta {
    exe_path: String,
    app_name: String,
    icon: Option<Arc<IconBitmap>>,
}

struct ActiveSessionHandle {
    pid: u32,
    app_name: String,
    meter: Option<IAudioMeterInformation>,
    volume: Option<ISimpleAudioVolume>,
    icon: Option<Arc<IconBitmap>>,
}

pub fn spawn_sessions_thread(
    shared: SharedSessions,
    poll_mode: SharedSessionPollMode,
) -> Sender<SessionCommand> {
    let (tx, rx) = mpsc::channel::<SessionCommand>();
    thread::Builder::new()
        .name("lumen-audio-sessions".to_string())
        .spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let wic: Option<IWICImagingFactory> =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok();
            let enumerator: Option<IMMDeviceEnumerator> =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok();
            let mut cached_manager: Option<(String, IAudioSessionManager2)> = None;
            let mut meta_cache: HashMap<u32, CachedSessionMeta> = HashMap::new();
            let mut active_handles: Vec<ActiveSessionHandle> = Vec::new();
            let mut first_seen: HashMap<u32, u64> = HashMap::new();
            let mut last_audible: HashMap<u32, Instant> = HashMap::new();
            let mut next_seq: u64 = 1;
            let mut last_enum = Instant::now() - Duration::from_secs(5);
            let mut last_snapshot = Instant::now() - Duration::from_secs(5);
            let mut had_cmd = true;
            let mut window_titles: HashMap<u32, String> = HashMap::new();
            let mut last_mode = poll_mode.load(Ordering::Relaxed);

            loop {
                while let Ok(cmd) = rx.try_recv() {
                    apply_session_command(&active_handles, cmd);
                    had_cmd = true;
                }

                let mode = poll_mode.load(Ordering::Relaxed);
                let mode_upgraded = mode != last_mode && mode > last_mode;
                last_mode = mode;

                let (enum_ms, snap_ms, wait_ms, want_titles) = match mode {
                    SESSION_POLL_DRAWER_OPEN => (450u64, 110u64, 25u64, false),
                    SESSION_POLL_FALLBACK_TITLES => (750u64, 260u64, 45u64, true),
                    _ => (1500u64, 650u64, 90u64, false),
                };

                if mode_upgraded || last_enum.elapsed() >= Duration::from_millis(enum_ms) {
                    if let Some(ref enum_obj) = enumerator {
                        if let Ok(new_handles) = enumerate_active_sessions(
                            enum_obj,
                            &mut cached_manager,
                            &mut meta_cache,
                            wic.as_ref(),
                        ) {
                            active_handles = new_handles;
                            if meta_cache.len() > 48 {
                                let live: HashSet<u32> = active_handles.iter().map(|h| h.pid).collect();
                                meta_cache.retain(|pid, _| live.contains(pid));
                                first_seen.retain(|pid, _| live.contains(pid));
                                last_audible.retain(|pid, _| live.contains(pid));
                            }
                        } else {
                            cached_manager = None;
                        }
                    }
                    if want_titles && !active_handles.is_empty() {
                        window_titles = collect_window_titles();
                    } else if !want_titles && !window_titles.is_empty() {
                        window_titles.clear();
                    }
                    last_enum = Instant::now();
                }

                if had_cmd
                    || mode_upgraded
                    || last_snapshot.elapsed() >= Duration::from_millis(snap_ms)
                {
                    let now = Instant::now();
                    let mut infos = Vec::with_capacity(active_handles.len());
                    for h in &active_handles {
                        let seq = *first_seen.entry(h.pid).or_insert_with(|| {
                            let s = next_seq;
                            next_seq += 1;
                            s
                        });
                        let peak = h
                            .meter
                            .as_ref()
                            .and_then(|m| m.GetPeakValue().ok())
                            .unwrap_or(0.0)
                            .clamp(0.0, 1.0);
                        let volume = h
                            .volume
                            .as_ref()
                            .and_then(|v| v.GetMasterVolume().ok())
                            .unwrap_or(1.0)
                            .clamp(0.0, 1.0);
                        let muted = h
                            .volume
                            .as_ref()
                            .and_then(|v| v.GetMute().ok())
                            .map(|b| b.as_bool())
                            .unwrap_or(false);
                        if !muted && peak > 0.008 {
                            last_audible.insert(h.pid, now);
                        }
                        let recently_active = !muted
                            && last_audible
                                .get(&h.pid)
                                .map(|t| now.saturating_duration_since(*t) < Duration::from_secs(4))
                                .unwrap_or(false);
                        let window_title = if want_titles {
                            window_titles.get(&h.pid).cloned().unwrap_or_default()
                        } else {
                            String::new()
                        };

                        infos.push(AudioSessionInfo {
                            pid: h.pid,
                            app_name: h.app_name.clone(),
                            window_title,
                            peak,
                            volume,
                            muted,
                            first_seen_seq: seq,
                            recently_active,
                            icon_bgra: h.icon.clone(),
                        });
                    }

                    sort_sessions_stable(&mut infos);

                    *shared.lock() = Arc::new(infos);
                    last_snapshot = Instant::now();
                    had_cmd = false;
                }

                match rx.recv_timeout(Duration::from_millis(wait_ms)) {
                    Ok(cmd) => {
                        apply_session_command(&active_handles, cmd);
                        while let Ok(more) = rx.try_recv() {
                            apply_session_command(&active_handles, more);
                        }
                        had_cmd = true;
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        })
        .ok();
    tx
}

unsafe fn apply_session_command(handles: &[ActiveSessionHandle], cmd: SessionCommand) {
    match cmd {
        SessionCommand::AdjustVolume { pid, delta } => {
            for h in handles.iter().filter(|h| h.pid == pid) {
                if let Some(vol) = &h.volume {
                    if let Ok(cur) = vol.GetMasterVolume() {
                        let next = (cur + delta).clamp(0.0, 1.0);
                        let _ = vol.SetMasterVolume(next, std::ptr::null());
                    }
                }
            }
        }
        SessionCommand::SetVolume { pid, volume } => {
            let next = volume.clamp(0.0, 1.0);
            for h in handles.iter().filter(|h| h.pid == pid) {
                if let Some(vol) = &h.volume {
                    let _ = vol.SetMasterVolume(next, std::ptr::null());
                    if next > 0.005 {
                        if let Ok(muted) = vol.GetMute() {
                            if muted.as_bool() {
                                let _ = vol.SetMute(false, std::ptr::null());
                            }
                        }
                    }
                }
            }
        }
        SessionCommand::ToggleMute { pid } => {
            for h in handles.iter().filter(|h| h.pid == pid) {
                if let Some(vol) = &h.volume {
                    if let Ok(muted) = vol.GetMute() {
                        let _ = vol.SetMute(!muted.as_bool(), std::ptr::null());
                    }
                }
            }
        }
    }
}

unsafe fn enumerate_active_sessions(
    enumerator: &IMMDeviceEnumerator,
    cached_manager: &mut Option<(String, IAudioSessionManager2)>,
    meta_cache: &mut HashMap<u32, CachedSessionMeta>,
    wic: Option<&IWICImagingFactory>,
) -> windows::core::Result<Vec<ActiveSessionHandle>> {
    let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
    let device_id = if let Ok(pwstr) = device.GetId() {
        let s = pwstr.to_string().unwrap_or_default();
        CoTaskMemFree(Some(pwstr.0 as *const _));
        s
    } else {
        String::new()
    };
    let need_activate = cached_manager
        .as_ref()
        .is_none_or(|(id, _)| id != &device_id);
    if need_activate {
        let mgr: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None)?;
        *cached_manager = Some((device_id, mgr));
    }
    let manager = &cached_manager.as_ref().unwrap().1;
    let session_enum: IAudioSessionEnumerator = manager.GetSessionEnumerator()?;
    let count = session_enum.GetCount()?;

    let mut by_pid: HashMap<u32, ActiveSessionHandle> = HashMap::new();

    for i in 0..count {
        let Ok(ctrl) = session_enum.GetSession(i) else {
            continue;
        };
        let Ok(state) = ctrl.GetState() else {
            continue;
        };
        if state != AudioSessionStateActive {
            continue;
        }
        let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() else {
            continue;
        };
        if ctrl2.IsSystemSoundsSession() == S_OK {
            // Skip pure system beep session when real apps exist
            continue;
        }
        let Ok(pid) = ctrl2.GetProcessId() else {
            continue;
        };
        if pid == 0 || pid == std::process::id() {
            continue;
        }

        let meta = meta_cache.entry(pid).or_insert_with(|| {
            let exe_path = query_process_exe_path(pid).unwrap_or_default();
            let app_name = friendly_app_name(&exe_path, pid);
            let icon = if !exe_path.is_empty() {
                wic.and_then(|factory| extract_exe_icon_bgra(factory, &exe_path))
                    .map(Arc::new)
            } else {
                None
            };
            CachedSessionMeta {
                exe_path,
                app_name,
                icon,
            }
        });

        let meter = ctrl.cast::<IAudioMeterInformation>().ok();
        let volume = ctrl.cast::<ISimpleAudioVolume>().ok();

        // Keep one representative handle per PID (prefer one with higher peak)
        let peak = meter
            .as_ref()
            .and_then(|m| m.GetPeakValue().ok())
            .unwrap_or(0.0);
        let replace = match by_pid.get(&pid) {
            None => true,
            Some(existing) => {
                let existing_peak = existing
                    .meter
                    .as_ref()
                    .and_then(|m| m.GetPeakValue().ok())
                    .unwrap_or(0.0);
                peak > existing_peak
            }
        };
        if replace {
            let _ = &meta.exe_path;
            by_pid.insert(
                pid,
                ActiveSessionHandle {
                    pid,
                    app_name: meta.app_name.clone(),
                    meter,
                    volume,
                    icon: meta.icon.clone(),
                },
            );
        }
    }

    Ok(by_pid.into_values().collect())
}

unsafe fn query_process_exe_path(pid: u32) -> Option<String> {
    let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
    let mut buf = [0u16; 512];
    let mut len = buf.len() as u32;
    let ok = QueryFullProcessImageNameW(
        handle,
        PROCESS_NAME_WIN32,
        PWSTR(buf.as_mut_ptr()),
        &mut len,
    )
    .is_ok();
    let _ = windows::Win32::Foundation::CloseHandle(handle);
    if !ok || len == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

pub fn friendly_app_name(exe_path: &str, pid: u32) -> String {
    let stem = Path::new(exe_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let lower = stem.to_ascii_lowercase();
    match lower.as_str() {
        "cloudmusic" => "网易云音乐".to_string(),
        "qqmusic" => "QQ音乐".to_string(),
        "kugou" => "酷狗音乐".to_string(),
        "kuwo" => "酷我音乐".to_string(),
        "spotify" => "Spotify".to_string(),
        "applemusic" => "Apple Music".to_string(),
        "foobar2000" => "Foobar2000".to_string(),
        "potplayermini64" | "potplayermini" => "PotPlayer".to_string(),
        "vlc" => "VLC".to_string(),
        "mpv" => "mpv".to_string(),
        "msedge" => "Edge".to_string(),
        "chrome" => "Chrome".to_string(),
        "firefox" => "Firefox".to_string(),
        "brave" => "Brave".to_string(),
        "discord" => "Discord".to_string(),
        "qq" => "QQ".to_string(),
        "weixin" | "wechat" => "微信".to_string(),
        "bilibili" => "哔哩哔哩".to_string(),
        "lx-music-desktop" => "LX Music".to_string(),
        "wallpaper64" | "wallpaper32" => "Wallpaper".to_string(),
        "deskbox" => "DeskBox".to_string(),
        "" => format!("应用 #{pid}"),
        _ => {
            let mut chars = stem.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => format!("应用 #{pid}"),
            }
        }
    }
}

unsafe fn extract_exe_icon_bgra(
    wic: &IWICImagingFactory,
    exe_path: &str,
) -> Option<IconBitmap> {
    let wide: Vec<u16> = exe_path.encode_utf16().chain(std::iter::once(0)).collect();
    let mut shfi = SHFILEINFOW::default();
    let res = SHGetFileInfoW(
        PCWSTR(wide.as_ptr()),
        Default::default(),
        Some(&mut shfi),
        std::mem::size_of::<SHFILEINFOW>() as u32,
        SHGFI_ICON | SHGFI_LARGEICON,
    );
    if res == 0 || shfi.hIcon.is_invalid() {
        return None;
    }
    let bitmap = hicon_to_pbgra(wic, shfi.hIcon);
    let _ = DestroyIcon(shfi.hIcon);
    bitmap
}

unsafe fn hicon_to_pbgra(wic: &IWICImagingFactory, hicon: HICON) -> Option<IconBitmap> {
    let bmp = wic.CreateBitmapFromHICON(hicon).ok()?;
    let converter = wic.CreateFormatConverter().ok()?;
    converter
        .Initialize(
            &bmp,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )
        .ok()?;
    let mut w = 0u32;
    let mut h = 0u32;
    converter.GetSize(&mut w, &mut h).ok()?;
    if w == 0 || h == 0 {
        return None;
    }
    let stride = w * 4;
    let mut pixels = vec![0u8; (stride * h) as usize];
    converter
        .CopyPixels(std::ptr::null(), stride, &mut pixels)
        .ok()?;
    Some(IconBitmap {
        width: w,
        height: h,
        pixels,
    })
}

unsafe fn collect_window_titles() -> HashMap<u32, String> {
    let mut map: HashMap<u32, String> = HashMap::new();
    let ptr = &mut map as *mut HashMap<u32, String>;
    let _ = EnumWindows(Some(enum_windows_cb), LPARAM(ptr as isize));
    map
}

unsafe extern "system" fn enum_windows_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if !IsWindowVisible(hwnd).as_bool() {
        return BOOL(1);
    }
    let len = GetWindowTextLengthW(hwnd);
    if len <= 0 {
        return BOOL(1);
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == 0 {
        return BOOL(1);
    }
    let mut buf = vec![0u16; (len + 1) as usize];
    let copied = GetWindowTextW(hwnd, &mut buf);
    if copied > 0 {
        let title = String::from_utf16_lossy(&buf[..copied as usize])
            .trim()
            .to_string();
        if !title.is_empty() {
            let map = &mut *(lparam.0 as *mut HashMap<u32, String>);
            map.entry(pid).or_insert(title);
        }
    }
    BOOL(1)
}

/// Stable tier + hysteresis + discovery-order sort so source pills never jitter or swap on peak spikes.
pub fn sort_sessions_stable(infos: &mut [AudioSessionInfo]) {
    let tier = |s: &AudioSessionInfo| -> u8 {
        if s.muted {
            2
        } else if s.recently_active {
            0
        } else {
            1
        }
    };
    infos.sort_by(|a, b| {
        tier(a)
            .cmp(&tier(b))
            .then_with(|| a.first_seen_seq.cmp(&b.first_seen_seq))
            .then_with(|| a.pid.cmp(&b.pid))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_session(pid: u32, name: &str, peak: f32, muted: bool, seq: u64, recent: bool) -> AudioSessionInfo {
        AudioSessionInfo {
            pid,
            app_name: name.to_string(),
            window_title: String::new(),
            peak,
            volume: 1.0,
            muted,
            first_seen_seq: seq,
            recently_active: recent,
            icon_bgra: None,
        }
    }

    #[test]
    fn stable_session_sorting_prevents_peak_jitter() {
        let mut a = vec![
            make_session(10, "网易云音乐", 0.05, false, 1, true),
            make_session(20, "Chrome", 0.92, false, 2, true),
            make_session(30, "DeskBox", 0.80, true, 3, false),
            make_session(40, "Wallpaper", 0.00, true, 4, false),
        ];
        sort_sessions_stable(&mut a);
        assert_eq!(a.iter().map(|s| s.pid).collect::<Vec<_>>(), vec![10, 20, 30, 40]);

        // Even when peaks invert wildly within the same active tier, slot #1 stays stable
        let mut b = vec![
            make_session(20, "Chrome", 0.02, false, 2, true),
            make_session(10, "网易云音乐", 0.99, false, 1, true),
            make_session(30, "DeskBox", 0.99, true, 3, false),
        ];
        sort_sessions_stable(&mut b);
        assert_eq!(b.iter().map(|s| s.pid).collect::<Vec<_>>(), vec![10, 20, 30]);
    }
}
