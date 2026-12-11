#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod config;
mod i18n;
mod lyrics;
mod media;
mod taskbar;
mod ui;
mod updater;

use crate::audio::{start_audio_engine, SessionCommand, SharedSessions, SharedSpectrum};
use crate::config::{set_autostart, AppConfig, LayoutMode, LyricsMode};
use crate::i18n::{resolve_language, tr, ResolvedLang};
use crate::lyrics::{find_active_lyric, spawn_lyrics_service, LyricQuery, SharedLyrics};
use crate::media::smtc::{spawn_smtc_thread, SharedSmtc};
use crate::media::uia_progress::{UiaProbeTarget, UiaProgressReading, UiaProgressTracker};
use crate::media::{fuse_media_state, MediaCommand, OpticalPalette};
use crate::taskbar::{TaskbarGeometry, TaskbarTracker};
use crate::ui::menu::{
    compute_menu_layout, compute_menu_origin, drain_menu_events, hit_test_menu,
    set_menu_notify_hwnd, MenuEvent, MenuHit, MenuLayout, WM_MENU_EVENT,
};
use crate::ui::renderer::{MenuRenderState, OpticalRenderer, RenderState};
use crate::ui::tray::{TrayIcon, WM_LBUTTONUP_CODE, WM_RBUTTONUP_CODE, WM_TRAY_CALLBACK};
use crate::ui::{compute_layout, hit_test, interpolate_layout, ComputedLayout, HitTarget, LyricRenderFrame};
use crate::updater::{open_url_in_browser, UpdateChecker, UpdateStatus};
use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{GetLastError, COLORREF, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::HBRUSH;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST,
    OPENFILENAMEW,
};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_MENU,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetCursorPos, KillTimer, PeekMessageW,
    PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SetTimer, SetWindowPos, ShowWindow,
    TranslateMessage, CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST, IDC_ARROW, LoadCursorW, LoadIconW, MSG,
    PM_REMOVE, SET_WINDOW_POS_FLAGS, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE,
    WM_CAPTURECHANGED, WM_CREATE, WM_DESTROY, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const WM_MOUSELEAVE: u32 = 0x02A3;

const RENDER_TIMER_ID: usize = 1;

struct LyricAnimTracker {
    track_key: String,
    current_line_index: Option<usize>,
    current_text: String,
    current_trans: Option<String>,
    prev_text: Option<String>,
    prev_trans: Option<String>,
    changed_at: Instant,
}

impl Default for LyricAnimTracker {
    fn default() -> Self {
        Self {
            track_key: String::new(),
            current_line_index: None,
            current_text: String::new(),
            current_trans: None,
            prev_text: None,
            prev_trans: None,
            changed_at: Instant::now(),
        }
    }
}

struct UiaClockOverride {
    track_key: String,
    anchor_pos_secs: f64,
    anchor_instant: Instant,
    last_sample_at: Option<Instant>,
    last_raw_pos: Option<f64>,
    was_playing: bool,
    active: bool,
}

impl Default for UiaClockOverride {
    fn default() -> Self {
        Self {
            track_key: String::new(),
            anchor_pos_secs: 0.0,
            anchor_instant: Instant::now(),
            last_sample_at: None,
            last_raw_pos: None,
            was_playing: false,
            active: false,
        }
    }
}

fn reconcile_uia_clock(
    state: &mut UiaClockOverride,
    track_key: &str,
    is_playing: bool,
    playback_rate: f64,
    duration_secs: f64,
    sample: Option<&UiaProgressReading>,
    now: Instant,
) -> Option<f64> {
    let rate = playback_rate.clamp(0.25, 4.0);
    if state.track_key != track_key {
        *state = UiaClockOverride {
            track_key: track_key.to_string(),
            anchor_pos_secs: 0.0,
            anchor_instant: now,
            last_sample_at: None,
            last_raw_pos: None,
            was_playing: is_playing,
            active: false,
        };
    } else if state.was_playing != is_playing {
        if state.was_playing && !is_playing && state.active {
            state.anchor_pos_secs += now
                .saturating_duration_since(state.anchor_instant)
                .as_secs_f64()
                * rate;
            state.anchor_instant = now;
        } else if !state.was_playing && is_playing {
            state.anchor_instant = now;
        }
        state.was_playing = is_playing;
    }

    let pred_pos = if state.active {
        if is_playing {
            state.anchor_pos_secs
                + now
                    .saturating_duration_since(state.anchor_instant)
                    .as_secs_f64()
                    * rate
        } else {
            state.anchor_pos_secs
        }
    } else {
        0.0
    };

    if let Some(s) = sample {
        if s.track_key == track_key && state.last_sample_at != Some(s.sampled_at) {
            state.last_sample_at = Some(s.sampled_at);
            let jump = (s.pos_secs - pred_pos).abs();
            let raw_changed = state
                .last_raw_pos
                .is_some_and(|prev| (s.pos_secs - prev).abs() >= 0.5);

            let should_snap = if !state.active {
                true
            } else if s.is_exact_float {
                jump > 0.65
            } else {
                jump > 1.35
                    || (!is_playing && jump > 0.5)
                    || (raw_changed && jump > 0.25)
            };

            if should_snap {
                state.anchor_pos_secs = s.pos_secs.max(0.0);
                state.anchor_instant = if is_playing && s.sampled_at <= now {
                    s.sampled_at
                } else {
                    now
                };
                state.active = true;
            }
            state.last_raw_pos = Some(s.pos_secs);
        }
    }

    if !state.active {
        return None;
    }

    let raw_out = if is_playing {
        state.anchor_pos_secs
            + now
                .saturating_duration_since(state.anchor_instant)
                .as_secs_f64()
                * rate
    } else {
        state.anchor_pos_secs
    };
    let clamped = if duration_secs > 1.0 {
        raw_out.clamp(0.0, duration_secs)
    } else {
        raw_out.max(0.0)
    };
    Some(clamped)
}

#[derive(Debug, Clone, Copy)]
struct VolumeDragState {
    pid: u32,
    pill_left: f32,
    pill_right: f32,
    start_x: f32,
    dpi_scale: f32,
    volume: f32,
    dragged: bool,
}

fn compute_pill_volume_from_x(pill_left: f32, pill_right: f32, dpi_scale: f32, x: f32) -> f32 {
    let inset = 3.0 * dpi_scale.max(0.5);
    let left = pill_left + inset;
    let right = pill_right - inset;
    let span = right - left;
    if span <= 1.0 {
        return 1.0;
    }
    ((x - left) / span).clamp(0.0, 1.0)
}

struct AppState {
    hwnd: HWND,
    cfg: AppConfig,
    tracker: TaskbarTracker,
    spectrum: SharedSpectrum,
    sessions: SharedSessions,
    session_cmd: Sender<SessionCommand>,
    smtc: SharedSmtc,
    media_cmd: Sender<MediaCommand>,
    lyrics: SharedLyrics,
    lyrics_tx: Sender<LyricQuery>,
    uia_progress: UiaProgressTracker,
    uia_clock: UiaClockOverride,
    last_lyric_track_key: String,
    lyric_candidate_index: usize,
    force_lyric_reload: bool,
    track_started_at: Instant,
    lyric_anim: LyricAnimTracker,
    updater: UpdateChecker,
    reported_update_ver: String,
    update_check_pending: bool,
    last_audio_device_id: String,
    last_resolved_lang: ResolvedLang,
    renderer: Option<OpticalRenderer>,
    tray: Option<TrayIcon>,
    last_geo: TaskbarGeometry,
    last_layout: Option<ComputedLayout>,
    started_at: Instant,
    last_track_revision: u64,
    last_session_switch_seq: u64,
    last_media_switch_at: Option<Instant>,
    track_reveal_until: Instant,
    reveal_alpha_anim: f32,
    is_hovered: bool,
    last_hover_pos: Option<(f32, f32)>,
    hovered_target: HitTarget,
    pinned_drawer_order: Vec<u32>,
    morph: Option<(ComputedLayout, Instant)>,
    menu_open: bool,
    menu_origin: (i32, i32),
    menu_opened_at: Instant,
    menu_hovered: Option<MenuHit>,
    menu_layout: Option<MenuLayout>,
    tracking_mouse_leave: bool,
    last_dpi_scale: f32,
    toast_text: Option<(String, Instant)>,
    dragging_nudge: Option<(i32, i32)>,
    dragging_volume: Option<VolumeDragState>,
    is_hidden: bool,
    current_timer_ms: u32,
    frames_rendered: u64,
    last_win_rect: (i32, i32, i32, i32),
    smoke_test: bool,
}

static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);

thread_local! {
    static APP_STATE: RefCell<Option<AppState>> = const { RefCell::new(None) };
}

fn main() {
    let smoke_test = std::env::args().any(|a| a == "--smoke-test");

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    if !smoke_test {
        unsafe {
            let _mutex = CreateMutexW(None, true, w!("Global\\LumenBarSingleInstanceMutex"));
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CoUninitialize();
                return;
            }
        }
    }

    let cfg = AppConfig::load();
    let lang_init = resolve_language(cfg.ui_language);
    let tracker = TaskbarTracker::new();
    let (spectrum, sessions, session_cmd) = start_audio_engine();
    let (smtc, media_cmd) = spawn_smtc_thread();
    let (lyrics, lyrics_tx) = spawn_lyrics_service();
    let uia_progress = UiaProgressTracker::spawn();
    let updater = UpdateChecker::spawn();

    unsafe {
        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let class_name = w!("LumenBarTaskbarWindow");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance.into(),
            hIcon: LoadIconW(hinstance, PCWSTR(1 as *const u16)).unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH::default(),
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassW(&wc);

        let taskbar_created_msg = RegisterWindowMessageW(w!("TaskbarCreated"));
        TASKBAR_CREATED_MSG.store(taskbar_created_msg, Ordering::Relaxed);

        let initial_geo = tracker.query(
            HWND::default(),
            cfg.target_monitor,
            cfg.dock_alignment,
            cfg.hide_in_fullscreen,
        );
        let init_w = initial_geo.available_width.clamp(120, 520);
        let init_h = initial_geo.taskbar_height.max(36);

        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP,
            class_name,
            w!("LumenBar"),
            WS_POPUP,
            initial_geo.safe_left,
            initial_geo.taskbar_rect.top,
            init_w,
            init_h,
            None,
            None,
            hinstance,
            None,
        )
        .expect("Failed to create LumenBar window");

        set_menu_notify_hwnd(hwnd);

        let renderer = match OpticalRenderer::new(hwnd, init_w as u32, init_h as u32) {
            Ok(r) => Some(r),
            Err(e) => {
                if smoke_test {
                    write_smoke_log(&format!("ERROR: OpticalRenderer::new failed: {e:?}"));
                }
                None
            }
        };

        let tray = if smoke_test {
            None
        } else {
            let t = TrayIcon::new(hwnd);
            t.update_tip(lang_init);
            Some(t)
        };

        let mut app = AppState {
            hwnd,
            cfg,
            tracker,
            spectrum,
            sessions,
            session_cmd,
            smtc,
            media_cmd,
            lyrics,
            lyrics_tx,
            uia_progress,
            uia_clock: UiaClockOverride::default(),
            last_lyric_track_key: String::new(),
            lyric_candidate_index: 0,
            force_lyric_reload: false,
            track_started_at: Instant::now(),
            lyric_anim: LyricAnimTracker::default(),
            updater,
            reported_update_ver: String::new(),
            update_check_pending: false,
            last_audio_device_id: String::new(),
            last_resolved_lang: lang_init,
            renderer,
            tray,
            last_geo: initial_geo.clone(),
            last_layout: None,
            started_at: Instant::now(),
            last_track_revision: 0,
            last_session_switch_seq: 0,
            last_media_switch_at: None,
            track_reveal_until: Instant::now(),
            reveal_alpha_anim: 0.0,
            is_hovered: false,
            last_hover_pos: None,
            hovered_target: HitTarget::None,
            pinned_drawer_order: Vec::new(),
            morph: None,
            menu_open: false,
            menu_origin: (0, 0),
            menu_opened_at: Instant::now(),
            menu_hovered: None,
            menu_layout: None,
            tracking_mouse_leave: false,
            last_dpi_scale: initial_geo.dpi_scale,
            toast_text: None,
            dragging_nudge: None,
            dragging_volume: None,
            is_hidden: false,
            current_timer_ms: 16,
            frames_rendered: 0,
            last_win_rect: (initial_geo.safe_left, initial_geo.taskbar_rect.top, init_w, init_h),
            smoke_test,
        };

        if let Some(ref mut r) = app.renderer {
            r.update_text_scale(initial_geo.dpi_scale);
        }

        APP_STATE.with(|cell| {
            *cell.borrow_mut() = Some(app);
        });

        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetTimer(hwnd, RENDER_TIMER_ID, 16, None);

        if smoke_test {
            run_smoke_loop(hwnd);
        } else {
            let mut msg = MSG::default();
            while windows::Win32::UI::WindowsAndMessaging::GetMessageW(&mut msg, None, 0, 0)
                .as_bool()
            {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        APP_STATE.with(|cell| {
            *cell.borrow_mut() = None;
        });
        CoUninitialize();
    }
}

unsafe fn run_smoke_loop(hwnd: HWND) {
    let deadline = Instant::now() + Duration::from_millis(650);
    let mut msg = MSG::default();
    while Instant::now() < deadline {
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let done = APP_STATE.with(|cell| {
            cell.borrow()
                .as_ref()
                .map(|s| s.frames_rendered >= 15)
                .unwrap_or(false)
        });
        if done {
            break;
        }
        std::thread::sleep(Duration::from_millis(12));
    }

    let (report, ok) = APP_STATE.with(|cell| {
        let borrow = cell.borrow();
        let s = borrow.as_ref().unwrap();
        let spec = s.spectrum.lock().clone();
        let sess_n = s.sessions.lock().len();
        let ok = s.renderer.is_some() && s.frames_rendered >= 15;
        let msg = format!(
            "LumenBar Smoke Test {}\n\
             Taskbar Rect: ({}, {}, {}, {}), height={}, dpi_scale={:.2}\n\
             Left Blank Span: safe_left={}, safe_right={}, available_width={}\n\
             Light Theme: {}, should_hide={}, hide_reason='{}'\n\
             Audio Device: {} ({} Hz), active_sessions={}\n\
             Renderer Initialized: {}, Frames Rendered: {}",
            if ok { "OK" } else { "FAILED" },
            s.last_geo.taskbar_rect.left,
            s.last_geo.taskbar_rect.top,
            s.last_geo.taskbar_rect.right,
            s.last_geo.taskbar_rect.bottom,
            s.last_geo.taskbar_height,
            s.last_geo.dpi_scale,
            s.last_geo.safe_left,
            s.last_geo.safe_right,
            s.last_geo.available_width,
            s.last_geo.is_light_theme,
            s.last_geo.should_hide,
            s.last_geo.hide_reason,
            spec.device_name,
            spec.sample_rate,
            sess_n,
            s.renderer.is_some(),
            s.frames_rendered,
        );
        (msg, ok)
    });
    println!("{report}");
    write_smoke_log(&report);
    let _ = KillTimer(hwnd, RENDER_TIMER_ID);
    let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd);
    if !ok {
        std::process::exit(1);
    }
}

fn write_smoke_log(content: &str) {
    let path = std::env::temp_dir().join("lumen-bar-smoke.log");
    let _ = fs::write(path, content);
}

fn _unused_colorref(_: COLORREF) {}
fn _unused_pathbuf(_: PathBuf) {}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let taskbar_created = TASKBAR_CREATED_MSG.load(Ordering::Relaxed);

    if taskbar_created != 0 && msg == taskbar_created {
        APP_STATE.with(|cell| {
            if let Ok(mut b) = cell.try_borrow_mut() {
                if let Some(ref mut s) = *b {
                    if let Some(ref mut tray) = s.tray {
                        tray.ensure_added();
                    }
                }
            }
        });
        return LRESULT(0);
    }

    match msg {
        WM_CREATE => LRESULT(0),
        WM_TIMER => {
            if wparam.0 == RENDER_TIMER_ID {
                on_render_tick();
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            on_mouse_move(hwnd, x, y);
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            APP_STATE.with(|cell| {
                if let Some(ref mut s) = *cell.borrow_mut() {
                    s.tracking_mouse_leave = false;
                    if s.dragging_volume.is_none() {
                        s.is_hovered = false;
                        s.last_hover_pos = None;
                        s.hovered_target = HitTarget::None;
                        s.pinned_drawer_order.clear();
                        s.dragging_nudge = None;
                    }
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            on_left_button_down(hwnd, x, y);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            on_left_button_up(x, y);
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            APP_STATE.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(ref mut s) = *guard {
                        s.dragging_volume = None;
                    }
                }
            });
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            toggle_optical_menu();
            LRESULT(0)
        }
        WM_MENU_EVENT => {
            process_menu_events();
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as f32 / 120.0;
            on_mouse_wheel(delta);
            LRESULT(0)
        }
        WM_TRAY_CALLBACK => {
            let ev = (lparam.0 & 0xFFFF) as u32;
            if ev == WM_RBUTTONUP_CODE {
                toggle_optical_menu();
            } else if ev == WM_LBUTTONUP_CODE {
                APP_STATE.with(|cell| {
                    if let Some(ref mut s) = *cell.borrow_mut() {
                        begin_layout_morph(s);
                        s.cfg.inline_drawer_open = !s.cfg.inline_drawer_open;
                        s.cfg.save();
                        let label = if s.cfg.inline_drawer_open {
                            "已展开音源抽屉"
                        } else {
                            "已收起音源抽屉"
                        };
                        s.toast_text = Some((label.to_string(), Instant::now() + Duration::from_millis(1400)));
                    }
                });
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(hwnd, RENDER_TIMER_ID);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn on_mouse_move(hwnd: HWND, x: f32, y: f32) {
    let alt_down = (GetKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0;
    let mut pt = windows::Win32::Foundation::POINT::default();
    let _ = GetCursorPos(&mut pt);

    let mut release_capture = false;

    APP_STATE.with(|cell| {
        if let Some(ref mut s) = *cell.borrow_mut() {
            if !s.tracking_mouse_leave {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                if TrackMouseEvent(&mut tme).is_ok() {
                    s.tracking_mouse_leave = true;
                }
            }
            s.is_hovered = true;
            s.last_hover_pos = Some((x, y));

            if let Some(mut drag) = s.dragging_volume {
                let lbtn_down = (GetKeyState(0x01) as u16 & 0x8000) != 0;
                if !lbtn_down {
                    s.dragging_volume = None;
                    release_capture = true;
                } else {
                    if !drag.dragged
                        && (x - drag.start_x).abs() >= 4.0 * drag.dpi_scale.max(0.5)
                    {
                        drag.dragged = true;
                    }
                    if drag.dragged {
                        let next_vol = compute_pill_volume_from_x(
                            drag.pill_left,
                            drag.pill_right,
                            drag.dpi_scale,
                            x,
                        );
                        if (next_vol - drag.volume).abs() >= 0.005
                            || (next_vol == 0.0 && drag.volume != 0.0)
                            || (next_vol == 1.0 && drag.volume != 1.0)
                        {
                            drag.volume = next_vol;
                            let _ = s.session_cmd.send(SessionCommand::SetVolume {
                                pid: drag.pid,
                                volume: next_vol,
                            });
                        }
                    }
                    s.dragging_volume = Some(drag);
                    s.hovered_target = HitTarget::SourcePill(drag.pid);
                }
            } else {
                if let Some(ref layout) = s.last_layout {
                    s.hovered_target = hit_test(layout, x, y);
                }

                // Support Alt+Drag horizontal nudge inside the taskbar blank space
                let lbtn_down = (GetKeyState(0x01) as u16 & 0x8000) != 0;
                if alt_down && lbtn_down {
                    if let Some((start_x, start_off)) = s.dragging_nudge {
                        s.cfg.horizontal_offset = start_off + (pt.x - start_x);
                    } else {
                        s.dragging_nudge = Some((pt.x, s.cfg.horizontal_offset));
                    }
                } else if s.dragging_nudge.is_some() {
                    s.dragging_nudge = None;
                    s.cfg.save();
                }
            }
        }
    });

    if release_capture {
        let _ = ReleaseCapture();
    }
}

unsafe fn on_left_button_down(hwnd: HWND, x: f32, y: f32) {
    let alt_down = (GetKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0;
    if alt_down {
        return;
    }

    let mut should_capture = false;
    APP_STATE.with(|cell| {
        if let Some(ref mut s) = *cell.borrow_mut() {
            let hit_pill = s.last_layout.as_ref().and_then(|layout| {
                if let HitTarget::SourcePill(pid) = hit_test(layout, x, y) {
                    layout
                        .source_pills
                        .iter()
                        .find(|p| p.pid == pid)
                        .map(|p| (pid, p.rect, p.volume))
                } else {
                    None
                }
            });

            if let Some((pid, rect, cur_vol)) = hit_pill {
                let scale = s.last_dpi_scale.max(0.5);
                let on_slider_track = y >= rect.bottom - 10.0 * scale;
                let init_vol = if on_slider_track {
                    let v = compute_pill_volume_from_x(rect.left, rect.right, scale, x);
                    let _ = s.session_cmd.send(SessionCommand::SetVolume { pid, volume: v });
                    v
                } else {
                    cur_vol
                };
                s.dragging_volume = Some(VolumeDragState {
                    pid,
                    pill_left: rect.left,
                    pill_right: rect.right,
                    start_x: x,
                    dpi_scale: scale,
                    volume: init_vol,
                    dragged: on_slider_track,
                });
                s.hovered_target = HitTarget::SourcePill(pid);
                should_capture = true;
            }
        }
    });

    if should_capture {
        let _ = SetCapture(hwnd);
    }
}

unsafe fn on_left_button_up(x: f32, y: f32) {
    let mut drag_done: Option<VolumeDragState> = None;

    APP_STATE.with(|cell| {
        if let Some(ref mut s) = *cell.borrow_mut() {
            if let Some(mut drag) = s.dragging_volume.take() {
                if drag.dragged {
                    let final_vol = compute_pill_volume_from_x(
                        drag.pill_left,
                        drag.pill_right,
                        drag.dpi_scale,
                        x,
                    );
                    if (final_vol - drag.volume).abs() >= 0.002
                        || final_vol == 0.0
                        || final_vol == 1.0
                    {
                        drag.volume = final_vol;
                        let _ = s.session_cmd.send(SessionCommand::SetVolume {
                            pid: drag.pid,
                            volume: final_vol,
                        });
                    }
                }
                drag_done = Some(drag);
            }
        }
    });

    if let Some(drag) = drag_done {
        let _ = ReleaseCapture();
        if !drag.dragged {
            on_left_click(x, y);
        }
    } else {
        on_left_click(x, y);
    }
}

fn begin_layout_morph(s: &mut AppState) {
    if let Some(prev) = s.last_layout.clone() {
        s.morph = Some((prev, Instant::now()));
    }
}

fn on_left_click(x: f32, y: f32) {
    APP_STATE.with(|cell| {
        if let Some(ref mut s) = *cell.borrow_mut() {
            let target = s
                .last_layout
                .as_ref()
                .map(|l| hit_test(l, x, y))
                .unwrap_or(HitTarget::None);

            match target {
                HitTarget::Prev => {
                    let _ = s.media_cmd.send(MediaCommand::Previous);
                }
                HitTarget::PlayPause => {
                    let _ = s.media_cmd.send(MediaCommand::PlayPause);
                }
                HitTarget::Next => {
                    let _ = s.media_cmd.send(MediaCommand::Next);
                }
                HitTarget::StyleBtn => {
                    s.cfg.spectrum_enabled = !s.cfg.spectrum_enabled;
                    s.cfg.save();
                    let lang = resolve_language(s.cfg.ui_language);
                    let msg = if s.cfg.spectrum_enabled {
                        tr(lang, "已开启频谱显示", "Spectrum On")
                    } else {
                        tr(lang, "已关闭频谱显示", "Spectrum Off")
                    };
                    s.toast_text = Some((
                        msg.to_string(),
                        Instant::now() + Duration::from_millis(1300),
                    ));
                }
                HitTarget::Spectrum => {
                    if s.cfg.spectrum_enabled {
                        s.cfg.optical_style = s.cfg.optical_style.next();
                        s.cfg.save();
                        let lang = resolve_language(s.cfg.ui_language);
                        s.toast_text = Some((
                            s.cfg.optical_style.label_i18n(lang).to_string(),
                            Instant::now() + Duration::from_millis(1400),
                        ));
                    }
                }
                HitTarget::Art | HitTarget::ModeBtn => {
                    begin_layout_morph(s);
                    s.cfg.layout_mode = s.cfg.layout_mode.next();
                    s.cfg.save();
                    let lang = resolve_language(s.cfg.ui_language);
                    s.toast_text = Some((
                        s.cfg.layout_mode.label_i18n(lang).to_string(),
                        Instant::now() + Duration::from_millis(1400),
                    ));
                }
                HitTarget::DrawerBtn => {
                    begin_layout_morph(s);
                    s.cfg.inline_drawer_open = !s.cfg.inline_drawer_open;
                    s.cfg.save();
                }
                HitTarget::SourcePill(pid) => {
                    let _ = s.session_cmd.send(SessionCommand::ToggleMute { pid });
                }
                HitTarget::ThemeDot(theme) => {
                    s.cfg.color_theme = theme;
                    s.cfg.save();
                    let lang = resolve_language(s.cfg.ui_language);
                    s.toast_text = Some((
                        theme.label_i18n(lang).to_string(),
                        Instant::now() + Duration::from_millis(1400),
                    ));
                }
                HitTarget::Text | HitTarget::None => {}
            }
        }
    });
}

fn on_mouse_wheel(delta: f32) {
    APP_STATE.with(|cell| {
        if let Some(ref mut s) = *cell.borrow_mut() {
            let step = delta * 0.05;
            let lang = resolve_language(s.cfg.ui_language);
            let on_media_info = matches!(
                s.hovered_target,
                HitTarget::Text
                    | HitTarget::Art
                    | HitTarget::Prev
                    | HitTarget::PlayPause
                    | HitTarget::Next
            ) || s
                .last_layout
                .as_ref()
                .and_then(|l| l.reveal_capsule_rect)
                .zip(s.last_hover_pos)
                .map(|(r, (hx, hy))| r.contains(hx, hy))
                .unwrap_or(false);

            if let HitTarget::SourcePill(pid) = s.hovered_target {
                let _ = s
                    .session_cmd
                    .send(SessionCommand::AdjustVolume { pid, delta: step });
                s.toast_text = Some((
                    tr(lang, "已调节音源音量", "Volume adjusted").to_string(),
                    Instant::now() + Duration::from_millis(1100),
                ));
            } else if s.hovered_target == HitTarget::Spectrum && s.cfg.spectrum_enabled {
                if delta > 0.0 {
                    s.cfg.optical_style = s.cfg.optical_style.next();
                } else {
                    // Cycle backward through 6 styles
                    s.cfg.optical_style = s.cfg.optical_style.next().next().next().next().next();
                }
                s.cfg.save();
                s.toast_text = Some((
                    s.cfg.optical_style.label_i18n(lang).to_string(),
                    Instant::now() + Duration::from_millis(1300),
                ));
            } else if on_media_info && delta.abs() >= 0.1 {
                let now = Instant::now();
                let debounced = s
                    .last_media_switch_at
                    .is_some_and(|prev| now.saturating_duration_since(prev) < Duration::from_millis(120));
                if !debounced {
                    s.last_media_switch_at = Some(now);
                    let count = s.smtc.lock().session_count;
                    if count == 0 {
                        s.toast_text = Some((
                            tr(lang, "暂无可切换的媒体应用", "No active media apps").to_string(),
                            now + Duration::from_millis(1200),
                        ));
                    } else if count == 1 {
                        s.toast_text = Some((
                            tr(lang, "当前仅检测到 1 个媒体应用", "Only 1 active media app").to_string(),
                            now + Duration::from_millis(1200),
                        ));
                    } else {
                        let _ = s
                            .media_cmd
                            .send(MediaCommand::SwitchSession(if delta < 0.0 { 1 } else { -1 }));
                    }
                }
            }
        }
    });
}

fn toggle_optical_menu() {
    let mut pt = windows::Win32::Foundation::POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    APP_STATE.with(|cell| {
        if let Some(ref mut s) = *cell.borrow_mut() {
            let lang = resolve_language(s.cfg.ui_language);
            if s.menu_open {
                s.menu_open = false;
                s.menu_hovered = None;
                if let Some(ref mut r) = s.renderer {
                    let ml = s
                        .menu_layout
                        .get_or_insert_with(|| compute_menu_layout(s.last_geo.dpi_scale, lang));
                    let pal = OpticalPalette::preset(s.cfg.color_theme, None, s.last_geo.is_light_theme);
                    r.render_context_menu(&MenuRenderState {
                        open: false,
                        origin: s.menu_origin,
                        layout: ml,
                        cfg: &s.cfg,
                        hovered: None,
                        palette: pal,
                        album_palette: None,
                        is_light_theme: s.last_geo.is_light_theme,
                        dpi_scale: s.last_geo.dpi_scale,
                        open_anim_t: 1.0,
                        set_foreground: false,
                        lang,
                        monitor_count: s.last_geo.monitor_count,
                        active_monitor_idx: s.last_geo.active_monitor_idx,
                        update_available_ver: None,
                    });
                }
                return;
            }
            let ml = compute_menu_layout(s.last_geo.dpi_scale, lang);
            let mon = s.last_geo.monitor_rect;
            let origin = compute_menu_origin(
                (pt.x, pt.y),
                ml.width.ceil() as i32,
                ml.height.ceil() as i32,
                (mon.left, mon.top, mon.right, mon.bottom),
            );
            s.menu_layout = Some(ml);
            s.menu_origin = origin;
            s.menu_opened_at = Instant::now();
            s.menu_hovered = None;
            s.menu_open = true;
            let _ = unsafe { SetTimer(s.hwnd, RENDER_TIMER_ID, 16, None) };
            s.current_timer_ms = 16;
        }
    });
    unsafe {
        on_render_tick();
    }
}

fn pick_background_image_file(owner: HWND) -> Option<String> {
    let filter: Vec<u16> =
        "图片文件 (*.png;*.jpg;*.jpeg;*.bmp;*.webp)\0*.png;*.jpg;*.jpeg;*.bmp;*.webp\0所有文件 (*.*)\0*.*\0\0"
            .encode_utf16()
            .collect();
    let title: Vec<u16> = "选择 LumenBar 自定义背景图片\0".encode_utf16().collect();
    let mut file_buf = vec![0u16; 1024];

    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(file_buf.as_mut_ptr()),
        nMaxFile: file_buf.len() as u32,
        lpstrTitle: PCWSTR(title.as_ptr()),
        Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR | OFN_HIDEREADONLY,
        ..Default::default()
    };

    unsafe {
        if GetOpenFileNameW(&mut ofn).as_bool() {
            let end = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
            let path = String::from_utf16_lossy(&file_buf[..end]).trim().to_string();
            if !path.is_empty() {
                return Some(path);
            }
        }
    }
    None
}

fn process_menu_events() {
    let events = drain_menu_events();
    if events.is_empty() {
        return;
    }
    let mut need_redraw = false;
    let mut destroy_hwnd: Option<HWND> = None;
    let mut pick_bg_hwnd: Option<HWND> = None;
    let mut open_update_url: Option<String> = None;

    APP_STATE.with(|cell| {
        if let Some(ref mut s) = *cell.borrow_mut() {
            for ev in events {
                match ev {
                    MenuEvent::Hover(pos) => {
                        let next_hov = pos.and_then(|(x, y)| {
                            s.menu_layout.as_ref().and_then(|ml| hit_test_menu(ml, x, y))
                        });
                        if next_hov != s.menu_hovered {
                            s.menu_hovered = next_hov;
                            need_redraw = true;
                        }
                    }
                    MenuEvent::Dismiss => {
                        if s.menu_open {
                            s.menu_open = false;
                            s.menu_hovered = None;
                            need_redraw = true;
                        }
                    }
                    MenuEvent::Click(x, y) => {
                        let hit = s.menu_layout.as_ref().and_then(|ml| hit_test_menu(ml, x, y));
                        if let Some(hit) = hit {
                            let lang = resolve_language(s.cfg.ui_language);
                            need_redraw = true;
                            match hit {
                                MenuHit::Mode(mode) => {
                                    if s.cfg.layout_mode != mode {
                                        begin_layout_morph(s);
                                        s.cfg.layout_mode = mode;
                                    }
                                    s.toast_text = Some((
                                        mode.label_i18n(lang).to_string(),
                                        Instant::now() + Duration::from_millis(1400),
                                    ));
                                }
                                MenuHit::Style(st) => {
                                    s.cfg.spectrum_enabled = true;
                                    s.cfg.optical_style = st;
                                    s.toast_text = Some((
                                        st.label_i18n(lang).to_string(),
                                        Instant::now() + Duration::from_millis(1400),
                                    ));
                                }
                                MenuHit::ToggleSpectrum => {
                                    s.cfg.spectrum_enabled = !s.cfg.spectrum_enabled;
                                    let msg = if s.cfg.spectrum_enabled {
                                        tr(lang, "已开启频谱显示", "Spectrum On")
                                    } else {
                                        tr(lang, "已关闭频谱显示", "Spectrum Off")
                                    };
                                    s.toast_text = Some((
                                        msg.to_string(),
                                        Instant::now() + Duration::from_millis(1300),
                                    ));
                                }
                                MenuHit::ToggleMirror => {
                                    s.cfg.spectrum_mirror = !s.cfg.spectrum_mirror;
                                    let msg = if s.cfg.spectrum_mirror {
                                        tr(lang, "已开启镜面倒影", "Reflection On")
                                    } else {
                                        tr(lang, "已关闭镜面倒影", "Reflection Off")
                                    };
                                    s.toast_text = Some((
                                        msg.to_string(),
                                        Instant::now() + Duration::from_millis(1200),
                                    ));
                                }
                                MenuHit::ToggleWindowPulse => {
                                    s.cfg.window_pulse = !s.cfg.window_pulse;
                                    let msg = if s.cfg.window_pulse {
                                        tr(lang, "窗口节奏闪动：开启", "Border Pulse: On")
                                    } else {
                                        tr(lang, "窗口节奏闪动：关闭", "Border Pulse: Off")
                                    };
                                    s.toast_text = Some((
                                        msg.to_string(),
                                        Instant::now() + Duration::from_millis(1300),
                                    ));
                                }
                                MenuHit::SensitivityDelta(delta) => {
                                    let pct = ((s.cfg.spectrum_sensitivity * 100.0).round() as i32
                                        + delta)
                                        .clamp(50, 180);
                                    s.cfg.spectrum_sensitivity = pct as f32 / 100.0;
                                    s.toast_text = Some((
                                        format!(
                                            "{} {:.2}x",
                                            tr(lang, "灵敏度", "Gain"),
                                            s.cfg.spectrum_sensitivity
                                        ),
                                        Instant::now() + Duration::from_millis(1200),
                                    ));
                                }
                                MenuHit::SensitivityReset => {
                                    s.cfg.spectrum_sensitivity = 1.0;
                                    s.toast_text = Some((
                                        tr(lang, "灵敏度已重置 1.0x", "Gain reset 1.0x").to_string(),
                                        Instant::now() + Duration::from_millis(1200),
                                    ));
                                }
                                MenuHit::Theme(th) => {
                                    s.cfg.color_theme = th;
                                    s.toast_text = Some((
                                        th.label_i18n(lang).to_string(),
                                        Instant::now() + Duration::from_millis(1400),
                                    ));
                                }
                                MenuHit::Lyrics(lm) => {
                                    s.cfg.lyrics_mode = lm;
                                    s.toast_text = Some((
                                        lm.label_i18n(lang).to_string(),
                                        Instant::now() + Duration::from_millis(1400),
                                    ));
                                }
                                MenuHit::ToggleTranslation => {
                                    s.cfg.show_lyric_translation = !s.cfg.show_lyric_translation;
                                }
                                MenuHit::ReloadLyrics => {
                                    if !s.last_lyric_track_key.is_empty() {
                                        s.lyric_candidate_index =
                                            s.lyric_candidate_index.saturating_add(1);
                                        s.force_lyric_reload = true;
                                        s.toast_text = Some((
                                            format!(
                                                "{} #{}",
                                                tr(lang, "切换候选歌词", "Reloading lyrics"),
                                                s.lyric_candidate_index
                                            ),
                                            Instant::now() + Duration::from_millis(1500),
                                        ));
                                    } else {
                                        s.toast_text = Some((
                                            tr(lang, "当前无播放曲目", "No active track")
                                                .to_string(),
                                            Instant::now() + Duration::from_millis(1200),
                                        ));
                                    }
                                }
                                MenuHit::LyricOffsetDelta(delta) => {
                                    s.cfg.lyrics_offset_ms =
                                        (s.cfg.lyrics_offset_ms + delta).clamp(-15_000, 15_000);
                                    s.toast_text = Some((
                                        format!(
                                            "{} {:+.1}s",
                                            tr(lang, "歌词偏移", "Lyric offset"),
                                            s.cfg.lyrics_offset_ms as f32 / 1000.0
                                        ),
                                        Instant::now() + Duration::from_millis(1200),
                                    ));
                                }
                                MenuHit::LyricOffsetReset => {
                                    s.cfg.lyrics_offset_ms = 0;
                                    s.toast_text = Some((
                                        tr(lang, "歌词偏移已重置", "Lyric offset reset").to_string(),
                                        Instant::now() + Duration::from_millis(1200),
                                    ));
                                }
                                MenuHit::BgOff => {
                                    s.cfg.custom_bg_enabled = false;
                                    s.toast_text = Some((
                                        tr(lang, "已关闭自定义背景", "Background off").to_string(),
                                        Instant::now() + Duration::from_millis(1300),
                                    ));
                                }
                                MenuHit::BgSample => {
                                    s.cfg.custom_bg_enabled = true;
                                    s.cfg.custom_bg_path.clear();
                                    s.toast_text = Some((
                                        tr(lang, "已切换内置示例背景", "Sample background")
                                            .to_string(),
                                        Instant::now() + Duration::from_millis(1300),
                                    ));
                                }
                                MenuHit::BgPickFile => {
                                    s.menu_open = false;
                                    s.menu_hovered = None;
                                    pick_bg_hwnd = Some(s.hwnd);
                                }
                                MenuHit::BgOpacityDelta(delta) => {
                                    let pct = ((s.cfg.custom_bg_opacity * 100.0).round() as i32
                                        + delta)
                                        .clamp(20, 95);
                                    s.cfg.custom_bg_opacity = pct as f32 / 100.0;
                                    s.cfg.custom_bg_enabled = true;
                                    s.toast_text = Some((
                                        format!("{} {pct}%", tr(lang, "背景浓度", "Opacity")),
                                        Instant::now() + Duration::from_millis(1200),
                                    ));
                                }
                                MenuHit::BgOpacityReset => {
                                    s.cfg.custom_bg_opacity = 0.75;
                                    s.cfg.custom_bg_enabled = true;
                                    s.toast_text = Some((
                                        tr(lang, "背景浓度已恢复 75%", "Opacity reset 75%")
                                            .to_string(),
                                        Instant::now() + Duration::from_millis(1200),
                                    ));
                                }
                                MenuHit::Dock(dock) => {
                                    s.cfg.dock_alignment = dock;
                                    s.cfg.horizontal_offset = 0;
                                    s.toast_text = Some((
                                        dock.label_i18n(lang).to_string(),
                                        Instant::now() + Duration::from_millis(1300),
                                    ));
                                }
                                MenuHit::CycleMonitor => {
                                    if s.last_geo.monitor_count > 1 {
                                        s.cfg.target_monitor =
                                            (s.last_geo.active_monitor_idx + 1)
                                                % s.last_geo.monitor_count;
                                        s.cfg.horizontal_offset = 0;
                                        s.toast_text = Some((
                                            format!(
                                                "{} {}/{}",
                                                tr(lang, "已切换屏幕", "Display"),
                                                s.cfg.target_monitor + 1,
                                                s.last_geo.monitor_count
                                            ),
                                            Instant::now() + Duration::from_millis(1400),
                                        ));
                                    } else {
                                        s.toast_text = Some((
                                            tr(lang, "仅检测到 1 个显示器", "Single display")
                                                .to_string(),
                                            Instant::now() + Duration::from_millis(1300),
                                        ));
                                    }
                                }
                                MenuHit::CycleLanguage => {
                                    s.cfg.ui_language = s.cfg.ui_language.next();
                                    let next_lang = resolve_language(s.cfg.ui_language);
                                    s.menu_layout = None;
                                    s.last_resolved_lang = next_lang;
                                    if let Some(ref tray) = s.tray {
                                        tray.update_tip(next_lang);
                                    }
                                    s.toast_text = Some((
                                        s.cfg.ui_language.chip_label(next_lang).to_string(),
                                        Instant::now() + Duration::from_millis(1400),
                                    ));
                                }
                                MenuHit::ToggleHideFullscreen => {
                                    s.cfg.hide_in_fullscreen = !s.cfg.hide_in_fullscreen;
                                    let msg = if s.cfg.hide_in_fullscreen {
                                        tr(
                                            lang,
                                            "全屏 / 游戏免打扰：开启",
                                            "Fullscreen / Game DND: On",
                                        )
                                    } else {
                                        tr(
                                            lang,
                                            "全屏 / 游戏免打扰：关闭",
                                            "Fullscreen / Game DND: Off",
                                        )
                                    };
                                    s.toast_text = Some((
                                        msg.to_string(),
                                        Instant::now() + Duration::from_millis(1400),
                                    ));
                                }
                                MenuHit::ToggleDrawer => {
                                    begin_layout_morph(s);
                                    s.cfg.inline_drawer_open = !s.cfg.inline_drawer_open;
                                }
                                MenuHit::ResetOffset => {
                                    s.cfg.horizontal_offset = 0;
                                    s.menu_open = false;
                                    s.menu_hovered = None;
                                }
                                MenuHit::ToggleAutoStart => {
                                    let next = !s.cfg.auto_start;
                                    if set_autostart(next) {
                                        s.cfg.auto_start = next;
                                    }
                                }
                                MenuHit::CheckUpdate => {
                                    if let UpdateStatus::Available { url, .. } =
                                        s.updater.snapshot()
                                    {
                                        s.menu_open = false;
                                        s.menu_hovered = None;
                                        open_update_url = Some(url);
                                    } else {
                                        s.update_check_pending = true;
                                        s.updater.trigger_check();
                                        s.toast_text = Some((
                                            tr(lang, "正在检查更新...", "Checking updates...")
                                                .to_string(),
                                            Instant::now() + Duration::from_millis(1500),
                                        ));
                                    }
                                }
                                MenuHit::Exit => {
                                    s.menu_open = false;
                                    destroy_hwnd = Some(s.hwnd);
                                    return;
                                }
                            }
                            s.cfg.save();
                        }
                    }
                }
            }
        }
    });

    if let Some(hwnd) = destroy_hwnd {
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd);
        }
        return;
    }
    if let Some(url) = open_update_url {
        open_url_in_browser(&url);
        need_redraw = true;
    }
    if let Some(hwnd) = pick_bg_hwnd {
        unsafe {
            on_render_tick();
        }
        if let Some(chosen) = pick_background_image_file(hwnd) {
            APP_STATE.with(|cell| {
                if let Some(ref mut s) = *cell.borrow_mut() {
                    s.cfg.custom_bg_path = chosen;
                    s.cfg.custom_bg_enabled = true;
                    s.cfg.save();
                    s.toast_text = Some((
                        "已应用自定义背景".to_string(),
                        Instant::now() + Duration::from_millis(1400),
                    ));
                }
            });
            need_redraw = true;
        }
    }
    if need_redraw {
        unsafe {
            on_render_tick();
        }
    }
}

unsafe fn on_render_tick() {
    APP_STATE.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let Some(ref mut s) = *borrow else {
            return;
        };

        let lang = resolve_language(s.cfg.ui_language);
        if lang != s.last_resolved_lang {
            s.last_resolved_lang = lang;
            s.menu_layout = None;
            if let Some(ref tray) = s.tray {
                tray.update_tip(lang);
            }
        }

        let mut geo = s.tracker.query(
            s.hwnd,
            s.cfg.target_monitor,
            s.cfg.dock_alignment,
            s.cfg.hide_in_fullscreen,
        );
        if s.smoke_test && (geo.should_hide || geo.available_width < 88) {
            geo = TaskbarGeometry::default();
        }
        if (geo.dpi_scale - s.last_dpi_scale).abs() > 0.05 {
            s.last_dpi_scale = geo.dpi_scale;
            s.menu_layout = None;
            if let Some(ref mut r) = s.renderer {
                r.update_text_scale(geo.dpi_scale);
            }
        }

        let mut spec = s.spectrum.lock().clone();
        if !spec.device_id.is_empty() && spec.device_id != s.last_audio_device_id {
            if !s.last_audio_device_id.is_empty() {
                s.toast_text = Some((
                    format!(
                        "{} {}",
                        tr(lang, "音频设备:", "Output:"),
                        spec.device_name
                    ),
                    Instant::now() + Duration::from_millis(1800),
                ));
            }
            s.last_audio_device_id = spec.device_id.clone();
        }
        let mut sess = s.sessions.lock().clone();
        let smtc = s.smtc.lock().clone();
        let mut media = fuse_media_state(&smtc, &sess, spec.is_silent, geo.is_light_theme);
        if smtc.session_switch_seq != s.last_session_switch_seq {
            s.last_session_switch_seq = smtc.session_switch_seq;
            s.track_reveal_until = Instant::now() + Duration::from_millis(4500);
            let idx = smtc.session_index.max(1);
            let total = smtc.session_count.max(idx);
            let label = format!(
                "{}{} ({idx}/{total})",
                tr(lang, "媒体源：", "Media: "),
                media.source_label
            );
            s.toast_text = Some((label, Instant::now() + Duration::from_millis(1600)));
        }

        // Lock drawer pill order while the user's cursor is inside the drawer so clicks/peaks never swap pills under the pointer
        let hovering_drawer = s.dragging_volume.is_some()
            || (s.is_hovered
                && (matches!(
                    s.hovered_target,
                    HitTarget::SourcePill(_) | HitTarget::ThemeDot(_)
                ) || s
                    .last_layout
                    .as_ref()
                    .and_then(|l| l.drawer_rect)
                    .zip(s.last_hover_pos)
                    .map(|(dr, (hx, hy))| dr.contains(hx, hy))
                    .unwrap_or(false)));

        if hovering_drawer {
            if s.pinned_drawer_order.is_empty() {
                s.pinned_drawer_order = sess.iter().map(|a| a.pid).collect();
            } else {
                for item in &sess {
                    if !s.pinned_drawer_order.contains(&item.pid) {
                        s.pinned_drawer_order.push(item.pid);
                    }
                }
                let order = &s.pinned_drawer_order;
                sess.sort_by_key(|item| {
                    order
                        .iter()
                        .position(|&p| p == item.pid)
                        .unwrap_or(usize::MAX)
                });
            }
        } else {
            s.pinned_drawer_order.clear();
        }

        let (active_mode, active_style, active_drawer) = if s.smoke_test {
            let f = s.frames_rendered as usize;
            let modes = [LayoutMode::Standard, LayoutMode::OpticalFocus, LayoutMode::Compact];
            let styles = [
                config::OpticalStyle::PrismBars,
                config::OpticalStyle::AuroraWave,
                config::OpticalStyle::OpticalFilaments,
                config::OpticalStyle::StardustMatrix,
                config::OpticalStyle::LiquidGlassWave,
                config::OpticalStyle::PulseLine,
            ];
            if spec.is_silent {
                spec.is_silent = false;
                spec.bass_energy = 0.65;
                for i in 0..crate::audio::NUM_BANDS {
                    let v = (0.25 + 0.65 * ((i as f32 * 0.35 + f as f32 * 0.4).sin().abs())).clamp(0.05, 1.0);
                    spec.bands[i] = v;
                    spec.peaks[i] = (v + 0.12).min(1.0);
                    spec.trails[i] = (v + 0.06).min(1.0);
                    spec.history[0][i] = v * 0.9;
                    spec.history[1][i] = v * 0.7;
                    spec.history[2][i] = v * 0.5;
                }
            }
            (modes[f % modes.len()], styles[f % styles.len()], f % 2 == 1)
        } else {
            (s.cfg.layout_mode, s.cfg.optical_style, s.cfg.inline_drawer_open)
        };

        let should_fetch_lyrics = (media.can_control && media.title != "LumenBar")
            || (media.has_audio && media.title != "LumenBar" && media.title.contains(" - "));
        if should_fetch_lyrics {
            let lyr_key = format!("{}||{}||{}", media.source_id, media.title, media.artist);
            let track_switched = lyr_key != s.last_lyric_track_key;
            if track_switched {
                s.last_lyric_track_key = lyr_key.clone();
                s.lyric_candidate_index = 0;
                s.track_started_at = Instant::now();
            }
            if track_switched || s.force_lyric_reload {
                let is_reload = s.force_lyric_reload && !track_switched;
                s.force_lyric_reload = false;
                let _ = s.lyrics_tx.send(LyricQuery {
                    track_key: lyr_key,
                    source_id: media.source_id.clone(),
                    source_app: media.source_label.clone(),
                    title: media.title.clone(),
                    artist: media.artist.clone(),
                    duration_secs: media.duration_secs,
                    force_refresh: is_reload,
                    candidate_index: s.lyric_candidate_index,
                });
            }
        } else if !s.last_lyric_track_key.is_empty() {
            s.last_lyric_track_key.clear();
            s.lyric_candidate_index = 0;
            s.force_lyric_reload = false;
        }

        // Enrich missing artist / duration (e.g. Kugou SMTC) from resolved lyrics metadata
        if !s.last_lyric_track_key.is_empty() {
            let guard = s.lyrics.lock();
            if guard.track_key == s.last_lyric_track_key {
                if media.artist.is_empty() {
                    if let Some(ref ar) = guard.resolved_artist {
                        media.artist = ar.clone();
                        media.subtitle = format!("{ar} · {}", media.source_label);
                    }
                }
                if media.duration_secs <= 1.0 {
                    if let Some(dur) = guard.resolved_duration_secs {
                        if dur > 1.0 {
                            media.duration_secs = dur;
                            media.position_secs = media.position_secs.clamp(0.0, dur);
                            media.progress = Some((media.position_secs / dur) as f32);
                        }
                    }
                }
            }
        }
        if !s.smoke_test {
            let needs_uia = media.can_control && !media.has_smtc_timeline;
            s.uia_progress.update_target(UiaProbeTarget {
                active: media.can_control && !s.last_lyric_track_key.is_empty(),
                needs_uia,
                track_key: s.last_lyric_track_key.clone(),
                source_id: media.source_id.clone(),
                source_app: media.source_label.clone(),
                known_duration_secs: media.duration_secs,
            });
            if needs_uia {
                let sample = s.uia_progress.latest();
                if let Some(ref rd) = sample {
                    if rd.track_key == s.last_lyric_track_key {
                        if let Some(dur) = rd.duration_secs {
                            if dur > 1.0 && (media.duration_secs <= 1.0 || rd.duration_from_player) {
                                media.duration_secs = dur;
                            }
                        }
                    }
                }
                if let Some(pos) = reconcile_uia_clock(
                    &mut s.uia_clock,
                    &s.last_lyric_track_key,
                    media.is_playing,
                    media.playback_rate,
                    media.duration_secs,
                    sample.as_ref(),
                    Instant::now(),
                ) {
                    media.position_secs = pos;
                    if media.duration_secs > 1.0 {
                        media.progress = Some((pos / media.duration_secs) as f32);
                    }
                }
            } else {
                s.uia_clock.active = false;
            }
        }
        if s.smoke_test {
            media.progress = Some((0.25 + s.frames_rendered as f32 * 0.04).fract());
        }

        // Trigger Mode B 4.5s inline reveal capsule whenever the track changes
        if media.track_revision != s.last_track_revision && media.track_revision > 0 {
            s.last_track_revision = media.track_revision;
            s.track_reveal_until = Instant::now() + Duration::from_millis(4500);
        }

        let reveal_target = if active_mode == LayoutMode::OpticalFocus {
            if s.smoke_test || s.is_hovered || active_drawer {
                1.0
            } else if Instant::now() < s.track_reveal_until {
                1.0
            } else {
                0.0
            }
        } else {
            0.0
        };
        if s.smoke_test {
            s.reveal_alpha_anim = reveal_target;
        } else {
            s.reveal_alpha_anim += (reveal_target - s.reveal_alpha_anim) * 0.24;
            if (reveal_target - s.reveal_alpha_anim).abs() < 0.01 {
                s.reveal_alpha_anim = reveal_target;
            }
        }
        let reveal_alpha = s.reveal_alpha_anim;

        if !s.smoke_test && (geo.should_hide || geo.available_width < 88) {
            if let Some(ref mut r) = s.renderer {
                r.hide_floating_layers();
            }
            let hwnd = s.hwnd;
            let was_hidden = s.is_hidden;
            s.is_hidden = true;
            s.last_geo = geo;
            drop(borrow);
            if !was_hidden {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            return;
        }

        let active_spectrum_enabled = if s.smoke_test {
            true
        } else {
            s.cfg.spectrum_enabled
        };

        let target_layout = compute_layout(
            active_mode,
            active_drawer,
            active_spectrum_enabled,
            geo.available_width,
            geo.taskbar_height,
            geo.dpi_scale,
            &media,
            &sess,
            reveal_alpha,
        );

        let layout = if s.smoke_test {
            if let Some(ref prev) = s.last_layout {
                if s.frames_rendered % 3 == 1 {
                    interpolate_layout(prev, &target_layout, 0.5)
                } else {
                    target_layout
                }
            } else {
                target_layout
            }
        } else if let Some((ref from_layout, started)) = s.morph {
            let raw_t = started.elapsed().as_secs_f32() / 0.28;
            if raw_t < 1.0 {
                interpolate_layout(from_layout, &target_layout, raw_t)
            } else {
                s.morph = None;
                target_layout
            }
        } else {
            target_layout
        };

        let w = layout.total_width.ceil() as i32;
        let h = layout.total_height.ceil() as i32;
        let max_x = (geo.safe_right - w).max(geo.safe_left);
        let target_x = (geo.safe_left + s.cfg.horizontal_offset).clamp(geo.safe_left, max_x);
        let target_y = geo.taskbar_rect.top;
        let rect_tuple = (target_x, target_y, w, h);

        let pos_changed = s.is_hidden || rect_tuple != s.last_win_rect;

        if pos_changed || s.frames_rendered % 30 == 0 {
            let flags = SWP_NOACTIVATE | if s.is_hidden { SWP_SHOWWINDOW } else { SET_WINDOW_POS_FLAGS(0) };
            let _ = SetWindowPos(s.hwnd, HWND_TOPMOST, target_x, target_y, w, h, flags);
            s.last_win_rect = rect_tuple;
            s.is_hidden = false;
        }

        if let Some((_, until)) = &s.toast_text {
            if Instant::now() >= *until {
                s.toast_text = None;
            }
        }
        let upd_snap = s.updater.snapshot();
        if s.update_check_pending {
            match &upd_snap {
                UpdateStatus::Available { version, .. } => {
                    s.update_check_pending = false;
                    s.reported_update_ver = version.clone();
                    s.toast_text = Some((
                        format!("{} {version}", tr(lang, "发现新版本", "New version")),
                        Instant::now() + Duration::from_millis(2400),
                    ));
                }
                UpdateStatus::UpToDate(_) => {
                    s.update_check_pending = false;
                    s.toast_text = Some((
                        tr(lang, "已是最新版本", "Up to date").to_string(),
                        Instant::now() + Duration::from_millis(1600),
                    ));
                }
                UpdateStatus::Failed => {
                    s.update_check_pending = false;
                    s.toast_text = Some((
                        tr(lang, "检查更新失败", "Update check failed").to_string(),
                        Instant::now() + Duration::from_millis(1600),
                    ));
                }
                UpdateStatus::Checking | UpdateStatus::Idle => {}
            }
        }
        let update_available_ver = match &upd_snap {
            UpdateStatus::Available { version, .. } => Some(version.as_str()),
            _ => None,
        };
        if s.smoke_test && s.toast_text.is_none() {
            s.toast_text = Some((
                active_mode.label_i18n(lang).to_string(),
                Instant::now() + Duration::from_millis(600),
            ));
        }
        let (toast_ref, toast_alpha) = if let Some((t, until)) = &s.toast_text {
            let rem = until.saturating_duration_since(Instant::now()).as_secs_f32();
            (Some(t.as_str()), (rem / 0.3).clamp(0.0, 1.0))
        } else {
            (None, 0.0)
        };

        let lyric_frame = if s.smoke_test {
            Some(LyricRenderFrame {
                current_text: "私とあなたとの違い　隠すように息をして".to_string(),
                current_trans: Some("为了将你我的差异隐藏而深吸一口气".to_string()),
                progress: ((s.frames_rendered % 10) as f32) / 10.0,
                karaoke_progress: ((s.frames_rendered % 10) as f32) / 10.0,
                prev_text: Some("桜の匂いがします".to_string()),
                prev_trans: Some("樱花散发着香气".to_string()),
                anim_t: 0.45,
            })
        } else if !s.last_lyric_track_key.is_empty() {
            let active_opt = {
                let guard = s.lyrics.lock();
                if guard.track_key == s.last_lyric_track_key {
                    let pos = media.position_secs + (s.cfg.lyrics_offset_ms as f64 / 1000.0);
                    find_active_lyric(&guard.lines, pos)
                } else {
                    None
                }
            };
            if let Some(lyr) = active_opt {
                if s.lyric_anim.track_key != s.last_lyric_track_key {
                    s.lyric_anim.track_key = s.last_lyric_track_key.clone();
                    s.lyric_anim.current_line_index = Some(lyr.line_index);
                    s.lyric_anim.prev_text = None;
                    s.lyric_anim.prev_trans = None;
                    s.lyric_anim.current_text = lyr.text.clone();
                    s.lyric_anim.current_trans = lyr.translation.clone();
                    s.lyric_anim.changed_at = Instant::now();
                } else if s.lyric_anim.current_line_index != Some(lyr.line_index)
                    || s.lyric_anim.current_text != lyr.text
                {
                    s.lyric_anim.current_line_index = Some(lyr.line_index);
                    s.lyric_anim.prev_text = Some(std::mem::take(&mut s.lyric_anim.current_text));
                    s.lyric_anim.prev_trans = s.lyric_anim.current_trans.take();
                    s.lyric_anim.current_text = lyr.text.clone();
                    s.lyric_anim.current_trans = lyr.translation.clone();
                    s.lyric_anim.changed_at = Instant::now();
                }
                let anim_t = (s.lyric_anim.changed_at.elapsed().as_secs_f32() / 0.34).clamp(0.0, 1.0);
                Some(LyricRenderFrame {
                    current_text: lyr.text,
                    current_trans: lyr.translation,
                    progress: lyr.progress,
                    karaoke_progress: lyr.karaoke_char_progress,
                    prev_text: s.lyric_anim.prev_text.clone(),
                    prev_trans: s.lyric_anim.prev_trans.clone(),
                    anim_t,
                })
            } else {
                s.lyric_anim = LyricAnimTracker::default();
                None
            }
        } else {
            s.lyric_anim = LyricAnimTracker::default();
            None
        };

        let (active_lyrics_mode, track_elapsed_secs) = if s.smoke_test {
            let lm = if s.frames_rendered % 2 == 0 {
                LyricsMode::FloatingAbove
            } else {
                LyricsMode::InlineSubtitle
            };
            (lm, 5.0)
        } else {
            (s.cfg.lyrics_mode, s.track_started_at.elapsed().as_secs_f32())
        };

        if let Some(ref mut renderer) = s.renderer {
            let state = RenderState {
                layout: &layout,
                spectrum: &spec,
                media: &media,
                style: active_style,
                mode: active_mode,
                theme: s.cfg.color_theme,
                lyrics_mode: active_lyrics_mode,
                show_lyric_translation: s.cfg.show_lyric_translation,
                lyric_frame: lyric_frame.as_ref(),
                track_elapsed_secs,
                is_light_theme: geo.is_light_theme,
                dpi_scale: geo.dpi_scale,
                time_secs: s.started_at.elapsed().as_secs_f32(),
                hovered: s.hovered_target,
                is_strip_hovered: s.is_hovered,
                custom_bg_enabled: s.cfg.custom_bg_enabled,
                custom_bg_path: &s.cfg.custom_bg_path,
                custom_bg_opacity: s.cfg.custom_bg_opacity,
                spectrum_enabled: active_spectrum_enabled,
                spectrum_sensitivity: s.cfg.spectrum_sensitivity,
                spectrum_mirror: s.cfg.spectrum_mirror,
                window_pulse: s.cfg.window_pulse,
                lang,
                status_toast: toast_ref,
                toast_alpha,
                dragging_volume_pill: s
                    .dragging_volume
                    .filter(|d| d.dragged)
                    .map(|d| (d.pid, d.volume)),
                main_win_rect: rect_tuple,
                monitor_bounds: (geo.monitor_rect.left, geo.monitor_rect.right),
            };
            if renderer.render(&state).is_err() {
                // Recover cleanly if GPU device was reset
                if let Ok(new_r) = OpticalRenderer::new(s.hwnd, w as u32, h as u32) {
                    s.renderer = Some(new_r);
                }
            } else {
                s.frames_rendered = s.frames_rendered.saturating_add(1);
            }

            let smoke_menu = s.smoke_test && s.frames_rendered >= 10 && s.frames_rendered < 14;
            let show_menu = s.menu_open || smoke_menu;
            if let Some(ref mut r) = s.renderer {
                if show_menu {
                    let ml = s
                        .menu_layout
                        .get_or_insert_with(|| compute_menu_layout(geo.dpi_scale, lang));
                    let origin = if smoke_menu {
                        (target_x + 20, (target_y - ml.height.ceil() as i32 - 8).max(0))
                    } else {
                        s.menu_origin
                    };
                    let pal = OpticalPalette::preset(
                        s.cfg.color_theme,
                        media.album_palette,
                        geo.is_light_theme,
                    );
                    let open_t = if smoke_menu {
                        1.0
                    } else {
                        (s.menu_opened_at.elapsed().as_secs_f32() / 0.14).clamp(0.0, 1.0)
                    };
                    r.render_context_menu(&MenuRenderState {
                        open: true,
                        origin,
                        layout: ml,
                        cfg: &s.cfg,
                        hovered: s.menu_hovered,
                        palette: pal,
                        album_palette: media.album_palette,
                        is_light_theme: geo.is_light_theme,
                        dpi_scale: geo.dpi_scale,
                        open_anim_t: open_t,
                        set_foreground: !smoke_menu,
                        lang,
                        monitor_count: geo.monitor_count,
                        active_monitor_idx: geo.active_monitor_idx,
                        update_available_ver,
                    });
                } else {
                    let ml = s
                        .menu_layout
                        .get_or_insert_with(|| compute_menu_layout(geo.dpi_scale, lang));
                    let pal = OpticalPalette::preset(
                        s.cfg.color_theme,
                        media.album_palette,
                        geo.is_light_theme,
                    );
                    r.render_context_menu(&MenuRenderState {
                        open: false,
                        origin: s.menu_origin,
                        layout: ml,
                        cfg: &s.cfg,
                        hovered: None,
                        palette: pal,
                        album_palette: media.album_palette,
                        is_light_theme: geo.is_light_theme,
                        dpi_scale: geo.dpi_scale,
                        open_anim_t: 1.0,
                        set_foreground: false,
                        lang,
                        monitor_count: geo.monitor_count,
                        active_monitor_idx: geo.active_monitor_idx,
                        update_available_ver,
                    });
                }
            }
        }

        // Dynamic power-saving refresh throttling: 60fps active vs 15fps silent standby
        let lyric_animating = lyric_frame.as_ref().map(|f| f.anim_t < 1.0).unwrap_or(false);
        let desired_ms = if !spec.is_silent
            || (media.is_playing && active_lyrics_mode != LyricsMode::Off)
            || s.is_hovered
            || s.dragging_volume.is_some()
            || reveal_alpha > 0.0
            || (reveal_target - s.reveal_alpha_anim).abs() > 0.01
            || s.morph.is_some()
            || lyric_animating
            || s.menu_open
            || s.toast_text.is_some()
        {
            16
        } else {
            66
        };
        if desired_ms != s.current_timer_ms {
            s.current_timer_ms = desired_ms;
            let _ = SetTimer(s.hwnd, RENDER_TIMER_ID, desired_ms, None);
        }

        s.last_geo = geo;
        s.last_layout = Some(layout);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uia_clock_reconciler_snaps_on_seek_and_avoids_integer_jitter() {
        let t0 = Instant::now();
        let mut clock = UiaClockOverride::default();

        // Initial sample at 15.0s
        let s1 = UiaProgressReading {
            track_key: "track1".to_string(),
            pos_secs: 15.0,
            duration_secs: Some(200.0),
            is_exact_float: false,
            duration_from_player: true,
            sampled_at: t0,
        };
        let p1 = reconcile_uia_clock(&mut clock, "track1", true, 1.0, 200.0, Some(&s1), t0)
            .expect("active");
        assert!((p1 - 15.0).abs() < 0.05);

        // 0.7s later, integer label is still "00:15" -> should NOT rewind back to 15.0!
        let t1 = t0 + Duration::from_millis(700);
        let s2 = UiaProgressReading {
            track_key: "track1".to_string(),
            pos_secs: 15.0,
            duration_secs: Some(200.0),
            is_exact_float: false,
            duration_from_player: true,
            sampled_at: t1,
        };
        let p2 = reconcile_uia_clock(&mut clock, "track1", true, 1.0, 200.0, Some(&s2), t1)
            .expect("active");
        assert!((p2 - 15.7).abs() < 0.05);

        // Forward seek: user drags slider to 95.0s -> snaps immediately!
        let t2 = t0 + Duration::from_millis(900);
        let s3 = UiaProgressReading {
            track_key: "track1".to_string(),
            pos_secs: 95.0,
            duration_secs: Some(200.0),
            is_exact_float: false,
            duration_from_player: true,
            sampled_at: t2,
        };
        let p3 = reconcile_uia_clock(&mut clock, "track1", true, 1.0, 200.0, Some(&s3), t2)
            .expect("active");
        assert!((p3 - 95.0).abs() < 0.05);

        // Backward seek: user drags back to 12.0s while paused -> snaps and stays frozen!
        let t3 = t0 + Duration::from_millis(1200);
        let s4 = UiaProgressReading {
            track_key: "track1".to_string(),
            pos_secs: 12.0,
            duration_secs: Some(200.0),
            is_exact_float: false,
            duration_from_player: true,
            sampled_at: t3,
        };
        let p4 = reconcile_uia_clock(&mut clock, "track1", false, 1.0, 200.0, Some(&s4), t3)
            .expect("active");
        assert!((p4 - 12.0).abs() < 0.05);
        let p5 = reconcile_uia_clock(
            &mut clock,
            "track1",
            false,
            1.0,
            200.0,
            None,
            t3 + Duration::from_secs(2),
        )
        .expect("still frozen");
        assert!((p5 - 12.0).abs() < 0.05);
    }

    #[test]
    fn pill_volume_slider_maps_x_linearly_and_clamps() {
        let left = 100.0_f32;
        let right = 206.0_f32;
        let dpi = 1.0_f32; // usable track span: [103.0, 203.0] => 100px
        assert_eq!(compute_pill_volume_from_x(left, right, dpi, 90.0), 0.0);
        assert_eq!(compute_pill_volume_from_x(left, right, dpi, 103.0), 0.0);
        assert!((compute_pill_volume_from_x(left, right, dpi, 153.0) - 0.5).abs() < 1e-5);
        assert_eq!(compute_pill_volume_from_x(left, right, dpi, 203.0), 1.0);
        assert_eq!(compute_pill_volume_from_x(left, right, dpi, 260.0), 1.0);
    }
}
