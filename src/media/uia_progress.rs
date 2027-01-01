use parking_lot::Mutex;
use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use windows::core::{PWSTR, VARIANT};
use windows::Win32::Foundation::{BOOL, CloseHandle, HWND, LPARAM, RECT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationCondition, IUIAutomationRangeValuePattern,
    TreeScope_Descendants, UIA_ControlTypePropertyId, UIA_ProgressBarControlTypeId,
    UIA_RangeValuePatternId, UIA_SliderControlTypeId, UIA_TextControlTypeId,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindow,
    IsWindowVisible,
};

#[derive(Debug, Clone, Default)]
pub struct UiaProbeTarget {
    pub active: bool,
    pub needs_uia: bool,
    pub track_key: String,
    pub source_id: String,
    pub source_app: String,
    pub known_duration_secs: f64,
}

#[derive(Debug, Clone)]
pub struct UiaProgressReading {
    pub track_key: String,
    pub pos_secs: f64,
    pub duration_secs: Option<f64>,
    pub is_exact_float: bool,
    pub duration_from_player: bool,
    pub sampled_at: Instant,
}

#[derive(Debug, Clone)]
pub enum UiaNodeKind {
    Text(String),
    Range {
        name: String,
        value: f64,
        min: f64,
        max: f64,
    },
}

#[derive(Debug, Clone)]
pub struct UiaNodeSample {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub kind: UiaNodeKind,
}

pub struct UiaProgressTracker {
    target: Arc<Mutex<UiaProbeTarget>>,
    reading: Arc<Mutex<Option<UiaProgressReading>>>,
}

impl UiaProgressTracker {
    pub fn spawn() -> Self {
        let target = Arc::new(Mutex::new(UiaProbeTarget::default()));
        let reading: Arc<Mutex<Option<UiaProgressReading>>> = Arc::new(Mutex::new(None));
        let target_bg = Arc::clone(&target);
        let reading_bg = Arc::clone(&reading);

        thread::Builder::new()
            .name("lumen-uia-progress".to_string())
            .spawn(move || unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                let uia: Option<IUIAutomation> =
                    CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok();
                let probe_cond: Option<IUIAutomationCondition> =
                    uia.as_ref().and_then(|auto| build_probe_condition(auto));
                let mut cached_hwnd: Option<(String, String, HWND)> = None;

                loop {
                    let tgt = target_bg.lock().clone();
                    if !tgt.active || !tgt.needs_uia || tgt.track_key.is_empty() {
                        *reading_bg.lock() = None;
                        cached_hwnd = None;
                        thread::sleep(Duration::from_millis(600));
                        continue;
                    }

                    let (Some(ref auto), Some(ref cond)) = (&uia, &probe_cond) else {
                        thread::sleep(Duration::from_millis(1000));
                        continue;
                    };

                    let (hwnd_opt, is_foreground) = resolve_cached_player_window(
                        &mut cached_hwnd,
                        &tgt.source_id,
                        &tgt.source_app,
                    );
                    if let Some(hwnd) = hwnd_opt {
                        if let Some((pos_secs, duration_secs, is_exact_float, duration_from_player)) =
                            probe_window_progress(auto, cond, hwnd, tgt.known_duration_secs)
                        {
                            *reading_bg.lock() = Some(UiaProgressReading {
                                track_key: tgt.track_key.clone(),
                                pos_secs,
                                duration_secs,
                                is_exact_float,
                                duration_from_player,
                                sampled_at: Instant::now(),
                            });
                        }
                        let sleep_ms = if is_foreground { 450 } else { 1400 };
                        thread::sleep(Duration::from_millis(sleep_ms));
                    } else {
                        thread::sleep(Duration::from_millis(1200));
                    }
                }
            })
            .ok();

        Self { target, reading }
    }

    pub fn update_target(&self, next: UiaProbeTarget) {
        *self.target.lock() = next;
    }

    pub fn latest(&self) -> Option<UiaProgressReading> {
        self.reading.lock().clone()
    }
}

unsafe fn resolve_cached_player_window(
    cache: &mut Option<(String, String, HWND)>,
    source_id: &str,
    source_app: &str,
) -> (Option<HWND>, bool) {
    if let Some((ref cid, ref capp, hwnd)) = *cache {
        if cid == source_id
            && capp == source_app
            && !hwnd.is_invalid()
            && IsWindow(hwnd).as_bool()
            && IsWindowVisible(hwnd).as_bool()
            && !IsIconic(hwnd).as_bool()
        {
            let is_fg = GetForegroundWindow() == hwnd;
            return (Some(hwnd), is_fg);
        }
    }
    let (found, is_fg) = find_player_window(source_id, source_app);
    *cache = found.map(|h| (source_id.to_string(), source_app.to_string(), h));
    (found, is_fg)
}

unsafe fn build_probe_condition(auto: &IUIAutomation) -> Option<IUIAutomationCondition> {
    let c_text = auto
        .CreatePropertyCondition(
            UIA_ControlTypePropertyId,
            &VARIANT::from(UIA_TextControlTypeId.0),
        )
        .ok()?;
    let c_slider = auto
        .CreatePropertyCondition(
            UIA_ControlTypePropertyId,
            &VARIANT::from(UIA_SliderControlTypeId.0),
        )
        .ok()?;
    let c_prog = auto
        .CreatePropertyCondition(
            UIA_ControlTypePropertyId,
            &VARIANT::from(UIA_ProgressBarControlTypeId.0),
        )
        .ok()?;

    let c_12 = auto.CreateOrCondition(&c_text, &c_slider).ok()?;
    auto.CreateOrCondition(&c_12, &c_prog).ok()
}

unsafe fn find_player_window(source_id: &str, source_app: &str) -> (Option<HWND>, bool) {
    let patterns = build_exe_match_patterns(source_id, source_app);
    if patterns.is_empty() {
        return (None, false);
    }

    let fg = GetForegroundWindow();
    if !fg.is_invalid() && window_matches_player(fg, &patterns).is_some() {
        return (Some(fg), true);
    }

    let mut matches: Vec<(i32, HWND)> = Vec::new();
    let ptr = &mut (&patterns, &mut matches) as *mut (&Vec<String>, &mut Vec<(i32, HWND)>);

    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let data = &mut *(lparam.0 as *mut (&Vec<String>, &mut Vec<(i32, HWND)>));
        if let Some(area) = window_matches_player(hwnd, data.0) {
            data.1.push((area, hwnd));
        }
        BOOL(1)
    }

    let _ = EnumWindows(Some(enum_cb), LPARAM(ptr as isize));
    matches.sort_by(|a, b| b.0.cmp(&a.0));
    (matches.first().map(|(_, h)| *h), false)
}

fn build_exe_match_patterns(source_id: &str, source_app: &str) -> Vec<String> {
    let id_l = source_id.to_ascii_lowercase();
    let app_l = source_app.to_ascii_lowercase();
    let mut out = Vec::new();

    if id_l.contains("cloudmusic") || source_app.contains("网易云") {
        out.push("cloudmusic".to_string());
    } else if id_l.contains("kugou") || id_l.contains("kgmusic") || source_app.contains("酷狗") {
        out.push("kugou".to_string());
        out.push("kgmusic".to_string());
    } else if id_l.contains("qqmusic") || source_app.contains("QQ") {
        out.push("qqmusic".to_string());
    } else if id_l.contains("kwmusic") || id_l.contains("kuwo") || source_app.contains("酷我") {
        out.push("kwmusic".to_string());
        out.push("kuwo".to_string());
    } else {
        let stem = id_l
            .split('!')
            .next()
            .unwrap_or("")
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or("")
            .trim_end_matches(".exe")
            .trim();
        if stem.len() >= 3 {
            out.push(stem.to_string());
        } else if app_l.len() >= 3 && app_l.is_ascii() {
            out.push(app_l);
        }
    }
    out
}

unsafe fn window_matches_player(hwnd: HWND, patterns: &[String]) -> Option<i32> {
    if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
        return None;
    }
    let mut r = RECT::default();
    if GetWindowRect(hwnd, &mut r).is_err() {
        return None;
    }
    let w = r.right - r.left;
    let h = r.bottom - r.top;
    if w < 300 || h < 200 {
        return None;
    }

    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == 0 || pid == std::process::id() {
        return None;
    }

    let exe_stem = query_exe_stem(pid)?;
    if patterns.iter().any(|p| exe_stem.contains(p)) {
        Some(w.saturating_mul(h))
    } else {
        None
    }
}

unsafe fn query_exe_stem(pid: u32) -> Option<String> {
    let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
    let mut buf = [0u16; 512];
    let mut len = buf.len() as u32;
    let ok = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len)
        .is_ok();
    let _ = CloseHandle(handle);
    if !ok || len == 0 {
        return None;
    }
    let full = String::from_utf16_lossy(&buf[..len as usize]);
    let stem = Path::new(&full)
        .file_stem()
        .and_then(|s| s.to_str())?
        .to_ascii_lowercase();
    Some(stem)
}

unsafe fn probe_window_progress(
    auto: &IUIAutomation,
    cond: &IUIAutomationCondition,
    hwnd: HWND,
    known_duration_secs: f64,
) -> Option<(f64, Option<f64>, bool, bool)> {
    let mut win_rect = RECT::default();
    GetWindowRect(hwnd, &mut win_rect).ok()?;
    let root = auto.ElementFromHandle(hwnd).ok()?;

    let elements = root.FindAll(TreeScope_Descendants, cond).ok()?;
    let total = elements.Length().unwrap_or(0).min(600);
    let mut nodes = Vec::with_capacity(64);

    for i in 0..total {
        let Ok(el) = elements.GetElement(i) else {
            continue;
        };
        let Ok(r) = el.CurrentBoundingRectangle() else {
            continue;
        };
        if r.right <= r.left || r.bottom <= r.top {
            continue;
        }
        let ct = el.CurrentControlType().ok()?;
        let name = el
            .CurrentName()
            .map(|b| b.to_string())
            .unwrap_or_default();

        if ct == UIA_TextControlTypeId {
            let trimmed = name.trim();
            if trimmed.len() >= 4 && trimmed.len() <= 28 && trimmed.contains(':') {
                nodes.push(UiaNodeSample {
                    left: r.left,
                    top: r.top,
                    right: r.right,
                    bottom: r.bottom,
                    kind: UiaNodeKind::Text(trimmed.to_string()),
                });
            }
        } else if ct == UIA_SliderControlTypeId || ct == UIA_ProgressBarControlTypeId {
            if r.right - r.left >= 140 {
                if let Ok(rv) = el.GetCurrentPatternAs::<IUIAutomationRangeValuePattern>(UIA_RangeValuePatternId) {
                    let val = rv.CurrentValue().unwrap_or(0.0);
                    let min = rv.CurrentMinimum().unwrap_or(0.0);
                    let max = rv.CurrentMaximum().unwrap_or(0.0);
                    if max > min {
                        nodes.push(UiaNodeSample {
                            left: r.left,
                            top: r.top,
                            right: r.right,
                            bottom: r.bottom,
                            kind: UiaNodeKind::Range {
                                name,
                                value: val,
                                min,
                                max,
                            },
                        });
                    }
                }
            }
        }
    }

    extract_uia_progress(&nodes, win_rect.top, win_rect.bottom, known_duration_secs)
}

pub fn parse_time_token(raw: &str) -> Option<f64> {
    let s = raw.trim();
    if s.is_empty() || s.len() > 10 {
        return None;
    }
    let parts: Vec<&str> = s.split(':').collect();
    match parts.len() {
        2 => {
            if parts[0].is_empty() || parts[1].len() != 2 {
                return None;
            }
            let mins: u32 = parts[0].parse().ok()?;
            let secs: u32 = parts[1].parse().ok()?;
            if secs >= 60 || mins > 360 {
                return None;
            }
            Some((mins * 60 + secs) as f64)
        }
        3 => {
            if parts[0].is_empty() || parts[1].len() != 2 || parts[2].len() != 2 {
                return None;
            }
            let hrs: u32 = parts[0].parse().ok()?;
            let mins: u32 = parts[1].parse().ok()?;
            let secs: u32 = parts[2].parse().ok()?;
            if mins >= 60 || secs >= 60 || hrs > 24 {
                return None;
            }
            Some((hrs * 3600 + mins * 60 + secs) as f64)
        }
        _ => None,
    }
}

pub fn parse_time_pair(raw: &str) -> Option<(f64, f64)> {
    let (left, right) = raw.split_once('/')?;
    let pos = parse_time_token(left)?;
    let dur = parse_time_token(right)?;
    if dur >= 15.0 && dur <= 7200.0 && pos <= dur + 1.5 {
        Some((pos.min(dur), dur))
    } else {
        None
    }
}

pub fn extract_uia_progress(
    nodes: &[UiaNodeSample],
    win_top: i32,
    win_bottom: i32,
    known_duration_secs: f64,
) -> Option<(f64, Option<f64>, bool, bool)> {
    let win_h = (win_bottom - win_top).max(200) as f32;
    let bottom_band_top = win_bottom - (win_h * 0.30).round() as i32;

    // 1. Combined "mm:ss / mm:ss" text control (prefer bottom player bar & closest duration)
    let mut best_combined: Option<(f64, f64, f64)> = None;
    for n in nodes {
        if let UiaNodeKind::Text(ref txt) = n.kind {
            if let Some((pos, dur)) = parse_time_pair(txt) {
                let in_bottom = n.top >= bottom_band_top;
                let mut score = if in_bottom { 100.0 } else { 10.0 };
                if known_duration_secs > 10.0 {
                    let diff = (dur - known_duration_secs).abs();
                    if diff <= 8.0 {
                        score += 60.0 - diff * 3.0;
                    } else {
                        score -= diff.min(40.0);
                    }
                }
                if best_combined.is_none_or(|(bs, _, _)| score > bs) {
                    best_combined = Some((score, pos, dur));
                }
            }
        }
    }
    if let Some((_, pos, dur)) = best_combined {
        return Some((pos, Some(dur), false, true));
    }

    // 2. Separate "mm:ss" text controls inside the bottom 30% player bar
    let mut bottom_times: Vec<(i32, i32, f64)> = Vec::new();
    for n in nodes {
        if n.top < bottom_band_top {
            continue;
        }
        if let UiaNodeKind::Text(ref txt) = n.kind {
            if let Some(secs) = parse_time_token(txt) {
                bottom_times.push((n.left, (n.top + n.bottom) / 2, secs));
            }
        }
    }
    bottom_times.sort_by_key(|(left, _, _)| *left);

    let mut best_pair: Option<(f64, f64, f64)> = None;
    for i in 0..bottom_times.len() {
        for j in (i + 1)..bottom_times.len() {
            let (lx, ly, lt) = bottom_times[i];
            let (rx, ry, rt) = bottom_times[j];
            if (ly - ry).abs() > 48 || rx <= lx {
                continue;
            }
            if rt >= 15.0 && rt <= 7200.0 && lt <= rt + 1.5 {
                let mut score = 40.0;
                if known_duration_secs > 10.0 {
                    let diff = (rt - known_duration_secs).abs();
                    if diff <= 8.0 {
                        score += 80.0 - diff * 4.0;
                    } else {
                        score -= diff.min(50.0);
                    }
                }
                if best_pair.is_none_or(|(bs, _, _)| score > bs) {
                    best_pair = Some((score, lt.min(rt), rt));
                }
            }
        }
    }
    if let Some((_, pos, dur)) = best_pair {
        return Some((pos, Some(dur), false, true));
    }

    // Single elapsed timestamp in bottom bar when track duration is already known
    if known_duration_secs > 10.0 && bottom_times.len() == 1 {
        let secs = bottom_times[0].2;
        if secs <= known_duration_secs + 2.0 {
            return Some((secs.min(known_duration_secs), Some(known_duration_secs), false, false));
        }
    }

    // 3. Wide horizontal Slider / ProgressBar in bottom 30% bar
    let mut best_slider: Option<(i32, f64, Option<f64>)> = None;
    for n in nodes {
        if n.top < bottom_band_top {
            continue;
        }
        let width = n.right - n.left;
        if width < 160 {
            continue;
        }
        if let UiaNodeKind::Range {
            ref name,
            value,
            min,
            max,
        } = n.kind
        {
            let lower_name = name.to_ascii_lowercase();
            if name.contains("音量") || lower_name.contains("volume") {
                continue;
            }
            let span = max - min;
            if span <= 0.0 {
                continue;
            }
            let norm = ((value - min) / span).clamp(0.0, 1.0);
            let mapped = if known_duration_secs > 10.0 && (span - known_duration_secs).abs() <= 5.0
            {
                Some((value.clamp(0.0, known_duration_secs), Some(known_duration_secs)))
            } else if known_duration_secs > 10.0
                && (span - known_duration_secs * 1000.0).abs() <= 5000.0
            {
                Some((
                    (value / 1000.0).clamp(0.0, known_duration_secs),
                    Some(known_duration_secs),
                ))
            } else if known_duration_secs > 10.0 {
                Some((norm * known_duration_secs, Some(known_duration_secs)))
            } else if span >= 20.0 && span <= 7200.0 {
                Some(((value - min).max(0.0), Some(span)))
            } else {
                None
            };

            if let Some((pos, dur)) = mapped {
                if best_slider.is_none_or(|(bw, _, _)| width > bw) {
                    best_slider = Some((width, pos, dur));
                }
            }
        }
    }
    if let Some((_, pos, dur)) = best_slider {
        return Some((pos, dur, true, false));
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_time_token_and_pair_handles_mmss_and_hhmmss() {
        assert_eq!(parse_time_token("01:23"), Some(83.0));
        assert_eq!(parse_time_token("1:02:05"), Some(3725.0));
        assert_eq!(parse_time_token("00:00"), Some(0.0));
        assert_eq!(parse_time_token("12:99"), None);
        assert_eq!(parse_time_pair("01:23 / 03:45"), Some((83.0, 225.0)));
        assert_eq!(parse_time_pair("01:23/03:45"), Some((83.0, 225.0)));
        assert_eq!(parse_time_pair("04:00 / 03:00"), None);
    }

    #[test]
    fn extract_uia_progress_reads_combined_and_split_bottom_bar_times() {
        let combined = vec![
            // Upper playlist timestamp should be ignored
            UiaNodeSample {
                left: 500,
                top: 220,
                right: 540,
                bottom: 240,
                kind: UiaNodeKind::Text("04:12".to_string()),
            },
            UiaNodeSample {
                left: 120,
                top: 760,
                right: 210,
                bottom: 780,
                kind: UiaNodeKind::Text("01:15 / 03:40".to_string()),
            },
        ];
        assert_eq!(
            extract_uia_progress(&combined, 0, 800, 220.0),
            Some((75.0, Some(220.0), false, true))
        );

        let split = vec![
            UiaNodeSample {
                left: 300,
                top: 180,
                right: 340,
                bottom: 200,
                kind: UiaNodeKind::Text("05:00".to_string()),
            },
            UiaNodeSample {
                left: 100,
                top: 760,
                right: 140,
                bottom: 780,
                kind: UiaNodeKind::Text("01:42".to_string()),
            },
            UiaNodeSample {
                left: 480,
                top: 760,
                right: 520,
                bottom: 780,
                kind: UiaNodeKind::Text("03:40".to_string()),
            },
        ];
        assert_eq!(
            extract_uia_progress(&split, 0, 800, 220.0),
            Some((102.0, Some(220.0), false, true))
        );
    }

    #[test]
    fn extract_uia_progress_reads_wide_slider_and_ignores_volume_slider() {
        let nodes = vec![
            UiaNodeSample {
                left: 880,
                top: 755,
                right: 960,
                bottom: 775,
                kind: UiaNodeKind::Range {
                    name: "音量".to_string(),
                    value: 60.0,
                    min: 0.0,
                    max: 100.0,
                },
            },
            UiaNodeSample {
                left: 220,
                top: 755,
                right: 680,
                bottom: 775,
                kind: UiaNodeKind::Range {
                    name: "播放进度".to_string(),
                    value: 0.5,
                    min: 0.0,
                    max: 1.0,
                },
            },
        ];
        let res = extract_uia_progress(&nodes, 0, 800, 200.0).expect("slider progress");
        assert!((res.0 - 100.0).abs() < 0.01);
        assert_eq!(res.1, Some(200.0));
        assert!(res.2);
        assert!(!res.3);
    }
}
