#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod config;
mod i18n;
mod lyrics;
mod media;
mod taskbar;
mod ui;
mod updater;

use crate::audio::{
    start_audio_engine, AudioSessionInfo, SessionCommand, SharedSessionPollMode, SharedSessions,
    SharedSpectrum, SharedSpectrumParams, SharedSpectrumRange, SpectrumSnapshot,
    SESSION_POLL_BACKGROUND, SESSION_POLL_DRAWER_OPEN, SESSION_POLL_FALLBACK_TITLES,
};
use crate::config::{
    normalize_spectrum_freq_bounds, set_autostart, AppConfig, LayoutMode, LyricsMode,
};
use crate::i18n::{resolve_language, tr, ResolvedLang};
use crate::lyrics::{
    candidate_provider_hint, create_native_lyrics_slot, find_active_lyric,
    format_lyric_source_label, next_lyric_candidate_index, spawn_lyrics_service,
    spawn_native_lyric_pipe_server, LyricQuery, LyricSourceArbiter, LyricSourceTier, SharedLyrics,
    SharedNativeLyrics, LYRIC_SOURCE_SLOTS,
};
use crate::media::smtc::{spawn_smtc_thread, SharedSmtc};
use crate::media::uia_progress::{UiaProbeTarget, UiaProgressReading, UiaProgressTracker};
use crate::media::{fuse_media_state, MediaCommand, OpticalPalette};
use crate::taskbar::{TaskbarGeometry, TaskbarTracker};
use crate::ui::menu::{
    compute_menu_layout, compute_menu_origin, drain_menu_events, hit_test_menu,
    set_menu_notify_hwnd, MenuEvent, MenuHit, MenuLayout, WM_MENU_EVENT,
};
use crate::ui::renderer::{DrawerFlipRender, MenuRenderState, OpticalRenderer, RenderState};
use crate::ui::tray::{TrayIcon, WM_LBUTTONUP_CODE, WM_RBUTTONUP_CODE, WM_TRAY_CALLBACK};
use crate::ui::{
    compute_layout, ease_out_cubic, hit_test, interpolate_layout, interpolate_layout_with_fade,
    step_drawer_page, ComputedLayout, HitTarget, LyricRenderFrame, SourcePillHitbox,
    TransportAnimSnapshot,
};
use crate::updater::{open_url_in_browser, UpdateChecker, UpdateStatus};
use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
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
    GetAsyncKeyState, GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE,
    TRACKMOUSEEVENT, VK_CONTROL, VK_MENU,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetCursorPos, KillTimer, PeekMessageW,
    PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SetTimer, SetWindowPos, ShowWindow,
    TranslateMessage, CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST, IDC_ARROW, LoadCursorW, LoadIconW, MSG,
    PM_REMOVE, SET_WINDOW_POS_FLAGS, SWP_NOACTIVATE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE,
    SW_SHOWNOACTIVATE, WM_CAPTURECHANGED, WM_CREATE, WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONUP, WM_SETTINGCHANGE,
    WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

const WM_MOUSELEAVE: u32 = 0x02A3;

const RENDER_TIMER_ID: usize = 1;

struct LyricAnimTracker {
    track_key: String,
    current_line_index: Option<usize>,
    current_text: String,
    current_trans: Option<String>,
    current_phonetic: Option<String>,
    prev_text: Option<String>,
    prev_trans: Option<String>,
    prev_phonetic: Option<String>,
    changed_at: Instant,
}

impl Default for LyricAnimTracker {
    fn default() -> Self {
        Self {
            track_key: String::new(),
            current_line_index: None,
            current_text: String::new(),
            current_trans: None,
            current_phonetic: None,
            prev_text: None,
            prev_trans: None,
            prev_phonetic: None,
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
    session_poll_mode: SharedSessionPollMode,
    spectrum_range: SharedSpectrumRange,
    spectrum_params: SharedSpectrumParams,
    smtc: SharedSmtc,
    media_cmd: Sender<MediaCommand>,
    lyrics: SharedLyrics,
    lyrics_tx: Sender<LyricQuery>,
    native_lyrics: SharedNativeLyrics,
    lyric_arbiter: LyricSourceArbiter,
    uia_progress: UiaProgressTracker,
    uia_clock: UiaClockOverride,
    cached_spec: SpectrumSnapshot,
    last_lyric_track_key: String,
    last_lyric_parts: (String, String, String),
    lyric_candidate_index: usize,
    force_lyric_reload: bool,
    lyric_request_seq: u64,
    pending_lyric_source_toast: Option<u64>,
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
    drawer_page_index: usize,
    ctrl_pager: CtrlPagerState,
    drawer_armed_glow: f32,
    drawer_flip: Option<DrawerPageFlipState>,
    transport_anim: TransportAnimState,
    spectrum_fade: SpectrumFadeState,
    morph: Option<LayoutMorph>,
    manual_morph_pending: bool,
    last_target_width: Option<f32>,
    last_target_x: Option<i32>,
    menu_open: bool,
    menu_expanded: bool,
    menu_anchor: (i32, i32),
    menu_origin: (i32, i32),
    menu_opened_at: Instant,
    menu_hovered: Option<MenuHit>,
    menu_layout: Option<MenuLayout>,
    menu_dirty: bool,
    menu_rendered_open: bool,
    last_uia_target_key: (bool, bool, String, u64),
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum CtrlPagePhase {
    #[default]
    Idle,
    Pending(Instant),
    Armed,
}

#[derive(Debug, Default)]
struct CtrlPagerState {
    phase: CtrlPagePhase,
}

const CTRL_ARM_DELAY_MS: u64 = 80;
const TRANSPORT_MORPH_SECS: f32 = 0.24;
const TRANSPORT_PULSE_SECS: f32 = 0.28;
const SPECTRUM_FADE_SECS: f32 = 0.24;

#[derive(Debug, Default)]
struct SpectrumFadeState {
    initialized: bool,
    from: f32,
    to: f32,
    started: Option<Instant>,
}

impl SpectrumFadeState {
    fn current_value(&self, now: Instant) -> f32 {
        match self.started {
            Some(st) => {
                let t = (now.saturating_duration_since(st).as_secs_f32() / SPECTRUM_FADE_SECS)
                    .clamp(0.0, 1.0);
                let e = crate::ui::ease_in_out_cubic(t);
                (self.from + (self.to - self.from) * e).clamp(0.0, 1.0)
            }
            None => self.to.clamp(0.0, 1.0),
        }
    }

    fn tick(&mut self, enabled: bool, now: Instant) -> f32 {
        let desired = if enabled { 1.0 } else { 0.0 };
        if !self.initialized {
            self.initialized = true;
            self.from = desired;
            self.to = desired;
            self.started = None;
            return desired;
        }
        let cur = self.current_value(now);
        if let Some(st) = self.started {
            if now.saturating_duration_since(st).as_secs_f32() >= SPECTRUM_FADE_SECS {
                self.from = self.to;
                self.started = None;
            }
        }
        if (desired - self.to).abs() > 0.01 {
            self.from = cur;
            self.to = desired;
            self.started = Some(now);
        }
        self.current_value(now)
    }

    fn is_animating(&self) -> bool {
        self.started.is_some()
    }
}

#[derive(Debug, Default)]
struct TransportAnimState {
    play_initialized: bool,
    last_is_playing: bool,
    play_from: f32,
    play_to: f32,
    play_started: Option<Instant>,
    optimistic_play: Option<(bool, Instant)>,
    play_pulse_at: Option<Instant>,
    prev_click_at: Option<Instant>,
    next_click_at: Option<Instant>,
    prev_hover: f32,
    play_hover: f32,
    next_hover: f32,
    pressed: Option<HitTarget>,
}

impl TransportAnimState {
    fn current_play_morph(&self, now: Instant) -> f32 {
        match self.play_started {
            Some(st) => {
                let t = (now.saturating_duration_since(st).as_secs_f32() / TRANSPORT_MORPH_SECS)
                    .clamp(0.0, 1.0);
                self.play_from + (self.play_to - self.play_from) * t
            }
            None => self.play_to,
        }
    }

    fn trigger_play_toggle(&mut self, now: Instant) {
        let base_playing = self
            .optimistic_play
            .filter(|&(_, until)| now < until)
            .map(|(v, _)| v)
            .unwrap_or(self.last_is_playing);
        let next_playing = !base_playing;
        self.optimistic_play = Some((next_playing, now + Duration::from_millis(500)));
        self.play_pulse_at = Some(now);

        let desired = if next_playing { 1.0 } else { 0.0 };
        let cur = self.current_play_morph(now);
        self.play_from = cur;
        self.play_to = desired;
        self.play_started = Some(now);
    }

    fn trigger_prev(&mut self, now: Instant) {
        self.prev_click_at = Some(now);
    }

    fn trigger_next(&mut self, now: Instant) {
        self.next_click_at = Some(now);
    }

    fn step_hover(cur: &mut f32, active: bool) {
        let target = if active { 1.0 } else { 0.0 };
        let diff = target - *cur;
        if diff.abs() < 0.01 {
            *cur = target;
        } else {
            *cur += diff * 0.30;
        }
    }

    fn resolve_pulse(slot: &mut Option<Instant>, now: Instant) -> f32 {
        if let Some(st) = *slot {
            let t = now.saturating_duration_since(st).as_secs_f32() / TRANSPORT_PULSE_SECS;
            if t >= 1.0 {
                *slot = None;
                0.0
            } else {
                t.clamp(0.001, 0.999)
            }
        } else {
            0.0
        }
    }

    fn tick(&mut self, is_playing: bool, hovered: HitTarget, now: Instant) -> TransportAnimSnapshot {
        self.last_is_playing = is_playing;

        let target_playing = if let Some((opt_val, until)) = self.optimistic_play {
            if is_playing == opt_val || now >= until {
                self.optimistic_play = None;
                is_playing
            } else {
                opt_val
            }
        } else {
            is_playing
        };
        let desired = if target_playing { 1.0 } else { 0.0 };

        if !self.play_initialized {
            self.play_initialized = true;
            self.play_from = desired;
            self.play_to = desired;
            self.play_started = None;
        } else {
            let cur = self.current_play_morph(now);
            if let Some(st) = self.play_started {
                if now.saturating_duration_since(st).as_secs_f32() >= TRANSPORT_MORPH_SECS {
                    self.play_from = self.play_to;
                    self.play_started = None;
                }
            }
            if (desired - self.play_to).abs() > 0.01 {
                self.play_from = cur;
                self.play_to = desired;
                self.play_started = Some(now);
            }
        }

        Self::step_hover(&mut self.prev_hover, hovered == HitTarget::Prev);
        Self::step_hover(&mut self.play_hover, hovered == HitTarget::PlayPause);
        Self::step_hover(&mut self.next_hover, hovered == HitTarget::Next);

        TransportAnimSnapshot {
            play_morph: self.current_play_morph(now),
            play_pulse: Self::resolve_pulse(&mut self.play_pulse_at, now),
            prev_pulse: Self::resolve_pulse(&mut self.prev_click_at, now),
            next_pulse: Self::resolve_pulse(&mut self.next_click_at, now),
            prev_hover: self.prev_hover,
            play_hover: self.play_hover,
            next_hover: self.next_hover,
            pressed: self.pressed.unwrap_or(HitTarget::None),
        }
    }

    fn is_animating(&self) -> bool {
        self.play_started.is_some()
            || self.play_pulse_at.is_some()
            || self.prev_click_at.is_some()
            || self.next_click_at.is_some()
            || (self.prev_hover > 0.0 && self.prev_hover < 1.0)
            || (self.play_hover > 0.0 && self.play_hover < 1.0)
            || (self.next_hover > 0.0 && self.next_hover < 1.0)
    }
}

impl CtrlPagerState {
    fn tick(&mut self, ctrl_down: bool, active: bool, now: Instant) -> bool {
        if !ctrl_down || !active {
            self.phase = CtrlPagePhase::Idle;
            return false;
        }
        match self.phase {
            CtrlPagePhase::Idle => {
                self.phase = CtrlPagePhase::Pending(now);
                false
            }
            CtrlPagePhase::Pending(since) => {
                if now.saturating_duration_since(since) >= Duration::from_millis(CTRL_ARM_DELAY_MS)
                {
                    self.phase = CtrlPagePhase::Armed;
                    true
                } else {
                    false
                }
            }
            CtrlPagePhase::Armed => true,
        }
    }

    #[cfg(test)]
    fn is_armed(&self) -> bool {
        matches!(self.phase, CtrlPagePhase::Armed)
    }

    fn is_pending(&self) -> bool {
        matches!(self.phase, CtrlPagePhase::Pending(_))
    }

    fn reset(&mut self) {
        self.phase = CtrlPagePhase::Idle;
    }
}

#[derive(Debug, Clone)]
struct DrawerPageFlipState {
    outgoing_pills: Vec<SourcePillHitbox>,
    direction: f32,
    started: Instant,
}

#[derive(Debug, Clone)]
struct LayoutMorph {
    from: ComputedLayout,
    from_x: i32,
    started: Instant,
    fade_content: bool,
}

fn should_trigger_geometry_morph(
    prev_target_width: Option<f32>,
    prev_target_x: Option<i32>,
    new_target_width: f32,
    new_target_x: i32,
    same_surface: bool,
    is_dragging_nudge: bool,
) -> bool {
    if !same_surface || is_dragging_nudge {
        return false;
    }
    let width_changed = prev_target_width.is_some_and(|pw| (new_target_width - pw).abs() > 1.5);
    let x_changed = prev_target_x.is_some_and(|px| (new_target_x - px).abs() > 2);
    width_changed || x_changed
}

fn interpolate_window_x(from_x: i32, to_x: i32, raw_t: f32) -> i32 {
    let e = ease_out_cubic(raw_t);
    (from_x as f32 + (to_x - from_x) as f32 * e).round() as i32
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
    let (spectrum, sessions, session_cmd, session_poll_mode, spectrum_range, spectrum_params) =
        start_audio_engine();
    spectrum_range.set(cfg.spectrum_min_freq_hz, cfg.spectrum_max_freq_hz);
    spectrum_params.set(cfg.spectrum_params());
    let (smtc, media_cmd) = spawn_smtc_thread();
    let (lyrics, lyrics_tx) = spawn_lyrics_service();
    let native_lyrics = create_native_lyrics_slot();
    if !smoke_test {
        spawn_native_lyric_pipe_server(Arc::clone(&native_lyrics));
    }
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
            session_poll_mode,
            spectrum_range,
            spectrum_params,
            smtc,
            media_cmd,
            lyrics,
            lyrics_tx,
            native_lyrics,
            lyric_arbiter: LyricSourceArbiter::default(),
            uia_progress,
            uia_clock: UiaClockOverride::default(),
            cached_spec: SpectrumSnapshot::default(),
            last_lyric_track_key: String::new(),
            last_lyric_parts: (String::new(), String::new(), String::new()),
            lyric_candidate_index: 0,
            force_lyric_reload: false,
            lyric_request_seq: 0,
            pending_lyric_source_toast: None,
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
            drawer_page_index: 0,
            ctrl_pager: CtrlPagerState::default(),
            drawer_armed_glow: 0.0,
            drawer_flip: None,
            transport_anim: TransportAnimState::default(),
            spectrum_fade: SpectrumFadeState::default(),
            morph: None,
            manual_morph_pending: false,
            last_target_width: None,
            last_target_x: None,
            menu_open: false,
            menu_expanded: false,
            menu_anchor: (0, 0),
            menu_origin: (0, 0),
            menu_opened_at: Instant::now(),
            menu_hovered: None,
            menu_layout: None,
            menu_dirty: false,
            menu_rendered_open: false,
            last_uia_target_key: (false, false, String::new(), 0),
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
                    s.tracker.invalidate_cache();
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
        WM_SETTINGCHANGE | WM_DISPLAYCHANGE | WM_DPICHANGED => {
            APP_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(ref mut s) = *b {
                        s.tracker.invalidate_cache();
                    }
                }
            });
            LRESULT(0)
        }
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
                        s.transport_anim.pressed = None;
                        s.pinned_drawer_order.clear();
                        s.ctrl_pager.reset();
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
                        s.transport_anim.pressed = None;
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
            let ctrl_down = ((wparam.0 & 0x0008) != 0) || is_ctrl_down();
            on_mouse_wheel(delta, ctrl_down);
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
            } else if let Some(target) = s.last_layout.as_ref().map(|l| hit_test(l, x, y)) {
                if matches!(target, HitTarget::Prev | HitTarget::PlayPause | HitTarget::Next) {
                    s.transport_anim.pressed = Some(target);
                    should_capture = true;
                }
            }
        }
    });

    if should_capture {
        let _ = SetCapture(hwnd);
    }
}

unsafe fn on_left_button_up(x: f32, y: f32) {
    let mut drag_done: Option<VolumeDragState> = None;
    let mut transport_pressed: Option<HitTarget> = None;
    let mut allow_transport_click = false;

    APP_STATE.with(|cell| {
        if let Some(ref mut s) = *cell.borrow_mut() {
            transport_pressed = s.transport_anim.pressed.take();
            if let Some(pressed) = transport_pressed {
                let current_hit = s
                    .last_layout
                    .as_ref()
                    .map(|l| hit_test(l, x, y))
                    .unwrap_or(HitTarget::None);
                allow_transport_click = current_hit == pressed;
            }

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
    } else if transport_pressed.is_some() {
        let _ = ReleaseCapture();
        if allow_transport_click {
            on_left_click(x, y);
        }
    } else {
        on_left_click(x, y);
    }
}

fn begin_layout_morph(s: &mut AppState) {
    if let Some(prev) = s.last_layout.clone() {
        s.morph = Some(LayoutMorph {
            from: prev,
            from_x: s.last_win_rect.0,
            started: Instant::now(),
            fade_content: true,
        });
        s.manual_morph_pending = true;
    }
}

fn begin_resize_morph(s: &mut AppState) {
    if let Some(prev) = s.last_layout.clone() {
        s.morph = Some(LayoutMorph {
            from: prev,
            from_x: s.last_win_rect.0,
            started: Instant::now(),
            fade_content: false,
        });
        s.manual_morph_pending = true;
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
                    s.transport_anim.trigger_prev(Instant::now());
                    let _ = s.media_cmd.send(MediaCommand::Previous);
                }
                HitTarget::PlayPause => {
                    s.transport_anim.trigger_play_toggle(Instant::now());
                    let _ = s.media_cmd.send(MediaCommand::PlayPause);
                }
                HitTarget::Next => {
                    s.transport_anim.trigger_next(Instant::now());
                    let _ = s.media_cmd.send(MediaCommand::Next);
                }
                HitTarget::StyleBtn => {
                    if s.cfg.layout_mode == LayoutMode::Compact {
                        begin_resize_morph(s);
                    }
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

fn is_ctrl_down() -> bool {
    unsafe { (GetAsyncKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0 }
}

fn is_in_capsule_context(s: &AppState) -> bool {
    if !s.cfg.inline_drawer_open || s.dragging_volume.is_some() || !s.is_hovered {
        return false;
    }
    if matches!(s.hovered_target, HitTarget::SourcePill(_)) {
        return true;
    }
    s.last_layout
        .as_ref()
        .and_then(|l| l.sources_area_rect.or(l.drawer_rect))
        .zip(s.last_hover_pos)
        .map(|(rect, (hx, hy))| rect.contains(hx, hy))
        .unwrap_or(false)
}

fn on_mouse_wheel(delta: f32, ctrl_down: bool) {
    APP_STATE.with(|cell| {
        if let Some(ref mut s) = *cell.borrow_mut() {
            let step = delta * 0.05;
            let lang = resolve_language(s.cfg.ui_language);
            let now = Instant::now();
            let in_capsules = is_in_capsule_context(s);
            let ctrl_armed = s.ctrl_pager.tick(ctrl_down, in_capsules, now);

            if in_capsules && ctrl_armed {
                if delta.abs() >= 0.1 {
                    let page_info = s.last_layout.as_ref().map(|l| {
                        (
                            l.drawer_page_count,
                            l.drawer_page_index,
                            l.source_pills.clone(),
                        )
                    });
                    if let Some((page_count, cur_page, outgoing_pills)) = page_info {
                        if page_count > 1 {
                            let (step_dir, flip_dir) = if delta < 0.0 {
                                (1, 1.0f32)
                            } else {
                                (-1, -1.0f32)
                            };
                            let next_page = step_drawer_page(cur_page, page_count, step_dir);
                            s.drawer_page_index = next_page;
                            s.drawer_flip = Some(DrawerPageFlipState {
                                outgoing_pills,
                                direction: flip_dir,
                                started: now,
                            });
                            s.toast_text = Some((
                                format!(
                                    "{} {}/{}",
                                    tr(lang, "音源页", "Sources"),
                                    next_page + 1,
                                    page_count
                                ),
                                now + Duration::from_millis(1100),
                            ));
                            if s.current_timer_ms != 16 {
                                s.current_timer_ms = 16;
                                unsafe {
                                    let _ = SetTimer(s.hwnd, RENDER_TIMER_ID, 16, None);
                                }
                            }
                        } else {
                            s.toast_text = Some((
                                tr(lang, "当前仅 1 页音源", "Single page of sources").to_string(),
                                now + Duration::from_millis(1000),
                            ));
                        }
                    }
                }
                return;
            } else if in_capsules && ctrl_down {
                // During the 80ms Ctrl hold guard, lock volume wheel to avoid accidental changes
                return;
            }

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
                    s.cfg.optical_style = s.cfg.optical_style.prev();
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
                s.menu_expanded = false;
                s.menu_hovered = None;
                let ml_owned;
                let ml = if let Some(ref existing) = s.menu_layout {
                    existing
                } else {
                    ml_owned = compute_menu_layout(s.last_geo.dpi_scale, lang, false);
                    &ml_owned
                };
                if let Some(ref mut r) = s.renderer {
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
                s.menu_layout = None;
                return;
            }
            s.menu_expanded = false;
            let ml = compute_menu_layout(s.last_geo.dpi_scale, lang, false);
            let mon = s.last_geo.monitor_rect;
            let anchor_y = pt.y.min(s.last_geo.taskbar_rect.top);
            s.menu_anchor = (pt.x, anchor_y);
            let origin = compute_menu_origin(
                s.menu_anchor,
                ml.width.ceil() as i32,
                ml.height.ceil() as i32,
                (mon.left, mon.top, mon.right, mon.bottom),
            );
            s.menu_layout = Some(ml);
            s.menu_origin = origin;
            s.menu_opened_at = Instant::now();
            s.menu_hovered = None;
            s.menu_open = true;
            s.menu_dirty = true;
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
                            s.menu_dirty = true;
                            need_redraw = true;
                        }
                    }
                    MenuEvent::Dismiss => {
                        if s.menu_open {
                            s.menu_open = false;
                            s.menu_expanded = false;
                            s.menu_hovered = None;
                            s.menu_layout = None;
                            s.menu_dirty = true;
                            need_redraw = true;
                        }
                    }
                    MenuEvent::Click(x, y) => {
                        let hit = s.menu_layout.as_ref().and_then(|ml| hit_test_menu(ml, x, y));
                        if let Some(hit) = hit {
                            let lang = resolve_language(s.cfg.ui_language);
                            s.menu_dirty = true;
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
                                    if !s.cfg.spectrum_enabled && s.cfg.layout_mode == LayoutMode::Compact {
                                        begin_resize_morph(s);
                                    }
                                    s.cfg.spectrum_enabled = true;
                                    s.cfg.optical_style = st;
                                    s.toast_text = Some((
                                        st.label_i18n(lang).to_string(),
                                        Instant::now() + Duration::from_millis(1400),
                                    ));
                                }
                                MenuHit::ToggleSpectrum => {
                                    if s.cfg.layout_mode == LayoutMode::Compact {
                                        begin_resize_morph(s);
                                    }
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
                                MenuHit::SpectrumAlgorithm(alg) => {
                                    s.cfg.spectrum_algorithm = alg;
                                    s.spectrum_params.set(s.cfg.spectrum_params());
                                    s.toast_text = Some((
                                        format!(
                                            "{} {}",
                                            tr(lang, "频谱算法", "Spectrum"),
                                            alg.label_i18n(lang)
                                        ),
                                        Instant::now() + Duration::from_millis(1400),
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
                                MenuHit::SpectrumMinFreqDelta(delta) => {
                                    let next = normalize_spectrum_freq_bounds(
                                        s.cfg.spectrum_min_freq_hz + delta as f32,
                                        s.cfg.spectrum_max_freq_hz,
                                    );
                                    s.cfg.spectrum_min_freq_hz = next.0;
                                    s.cfg.spectrum_max_freq_hz = next.1;
                                    s.spectrum_range.set(next.0, next.1);
                                    s.toast_text = Some((
                                        format!(
                                            "{} {:.0} Hz",
                                            tr(lang, "频段下限", "Low cut"),
                                            next.0
                                        ),
                                        Instant::now() + Duration::from_millis(1200),
                                    ));
                                }
                                MenuHit::SpectrumMinFreqReset => {
                                    let next = normalize_spectrum_freq_bounds(
                                        30.0,
                                        s.cfg.spectrum_max_freq_hz,
                                    );
                                    s.cfg.spectrum_min_freq_hz = next.0;
                                    s.cfg.spectrum_max_freq_hz = next.1;
                                    s.spectrum_range.set(next.0, next.1);
                                    s.toast_text = Some((
                                        tr(lang, "频段下限已重置 30 Hz", "Low cut reset 30 Hz")
                                            .to_string(),
                                        Instant::now() + Duration::from_millis(1200),
                                    ));
                                }
                                MenuHit::SpectrumMaxFreqDelta(delta) => {
                                    let next = normalize_spectrum_freq_bounds(
                                        s.cfg.spectrum_min_freq_hz,
                                        s.cfg.spectrum_max_freq_hz + delta as f32,
                                    );
                                    s.cfg.spectrum_min_freq_hz = next.0;
                                    s.cfg.spectrum_max_freq_hz = next.1;
                                    s.spectrum_range.set(next.0, next.1);
                                    s.toast_text = Some((
                                        format!(
                                            "{} {:.1} kHz",
                                            tr(lang, "频段上限", "High cut"),
                                            next.1 / 1000.0
                                        ),
                                        Instant::now() + Duration::from_millis(1200),
                                    ));
                                }
                                MenuHit::SpectrumMaxFreqReset => {
                                    let next = normalize_spectrum_freq_bounds(
                                        s.cfg.spectrum_min_freq_hz,
                                        16_000.0,
                                    );
                                    s.cfg.spectrum_min_freq_hz = next.0;
                                    s.cfg.spectrum_max_freq_hz = next.1;
                                    s.spectrum_range.set(next.0, next.1);
                                    s.toast_text = Some((
                                        tr(lang, "频段上限已重置 16 kHz", "High cut reset 16 kHz")
                                            .to_string(),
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
                                MenuHit::CyclePhonetics => {
                                    s.cfg.lyric_phonetic_mode = s.cfg.lyric_phonetic_mode.next();
                                    s.toast_text = Some((
                                        format!(
                                            "{}{}",
                                            tr(lang, "歌词注音：", "Phonetics: "),
                                            s.cfg.lyric_phonetic_mode.label_i18n(lang)
                                        ),
                                        Instant::now() + Duration::from_millis(1400),
                                    ));
                                }
                                MenuHit::ReloadLyrics => {
                                    if !s.last_lyric_track_key.is_empty() {
                                        s.lyric_candidate_index =
                                            next_lyric_candidate_index(s.lyric_candidate_index);
                                        s.force_lyric_reload = true;
                                        let cur_src = {
                                            let arb_src = s.lyric_arbiter.active_source_name();
                                            if !arb_src.is_empty() {
                                                Some(format_lyric_source_label(arb_src, lang))
                                            } else {
                                                let g = s.lyrics.lock();
                                                if g.track_key == s.last_lyric_track_key
                                                    && !g.source_name.is_empty()
                                                {
                                                    Some(format_lyric_source_label(&g.source_name, lang))
                                                } else {
                                                    None
                                                }
                                            }
                                        };
                                        let slot_num = if s.lyric_candidate_index == 0 {
                                            LYRIC_SOURCE_SLOTS
                                        } else {
                                            s.lyric_candidate_index
                                        };
                                        let native_hint = if s.lyric_candidate_index == 0 {
                                            let nf = s.native_lyrics.lock();
                                            if nf.matches_track(&s.last_lyric_track_key, Instant::now()) {
                                                Some(nf.display_source_name())
                                            } else {
                                                None
                                            }
                                        } else {
                                            None
                                        };
                                        let next_hint: String = if let Some(nh) = native_hint {
                                            nh
                                        } else if s.lyric_candidate_index == 0
                                            && s.smtc.lock().has_live_lyrics
                                        {
                                            tr(lang, "SMTC 自动歌词", "SMTC Live").to_string()
                                        } else {
                                            candidate_provider_hint(s.lyric_candidate_index, lang)
                                                .to_string()
                                        };
                                        let msg = match cur_src {
                                            Some(src) => format!(
                                                "{} ({slot_num}/{LYRIC_SOURCE_SLOTS}): {src} -> {next_hint}...",
                                                tr(lang, "切换歌词源", "Switch lyrics")
                                            ),
                                            None => format!(
                                                "{} ({slot_num}/{LYRIC_SOURCE_SLOTS} {next_hint})...",
                                                tr(lang, "切换歌词源", "Switch lyrics")
                                            ),
                                        };
                                        s.toast_text = Some((
                                            msg,
                                            Instant::now() + Duration::from_millis(1600),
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
                                    s.menu_expanded = false;
                                    s.menu_hovered = None;
                                    s.menu_layout = None;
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
                                    let ml = compute_menu_layout(
                                        s.last_geo.dpi_scale,
                                        next_lang,
                                        s.menu_expanded,
                                    );
                                    let mon = s.last_geo.monitor_rect;
                                    s.menu_origin = compute_menu_origin(
                                        s.menu_anchor,
                                        ml.width.ceil() as i32,
                                        ml.height.ceil() as i32,
                                        (mon.left, mon.top, mon.right, mon.bottom),
                                    );
                                    s.menu_layout = Some(ml);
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
                                MenuHit::ResetOffset => {
                                    s.cfg.horizontal_offset = 0;
                                    s.menu_open = false;
                                    s.menu_expanded = false;
                                    s.menu_hovered = None;
                                    s.menu_layout = None;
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
                                        s.menu_expanded = false;
                                        s.menu_hovered = None;
                                        s.menu_layout = None;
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
                                MenuHit::ToggleAdvanced => {
                                    s.menu_expanded = !s.menu_expanded;
                                    let ml = compute_menu_layout(
                                        s.last_geo.dpi_scale,
                                        lang,
                                        s.menu_expanded,
                                    );
                                    let mon = s.last_geo.monitor_rect;
                                    s.menu_origin = compute_menu_origin(
                                        s.menu_anchor,
                                        ml.width.ceil() as i32,
                                        ml.height.ceil() as i32,
                                        (mon.left, mon.top, mon.right, mon.bottom),
                                    );
                                    s.menu_layout = Some(ml);
                                    s.menu_hovered = None;
                                }
                                MenuHit::Exit => {
                                    s.menu_open = false;
                                    s.menu_expanded = false;
                                    s.menu_layout = None;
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

        {
            let guard = s.spectrum.lock();
            s.cached_spec.copy_from(&guard);
        }
        if !s.cached_spec.device_id.is_empty() && s.cached_spec.device_id != s.last_audio_device_id
        {
            if !s.last_audio_device_id.is_empty() {
                s.toast_text = Some((
                    format!(
                        "{} {}",
                        tr(lang, "音频设备:", "Output:"),
                        s.cached_spec.device_name
                    ),
                    Instant::now() + Duration::from_millis(1800),
                ));
            }
            s.last_audio_device_id.clone_from(&s.cached_spec.device_id);
        }
        let sess_arc = Arc::clone(&*s.sessions.lock());
        let smtc = Arc::clone(&*s.smtc.lock());
        let desired_session_mode = if s.cfg.inline_drawer_open {
            SESSION_POLL_DRAWER_OPEN
        } else if !smtc.active || smtc.title.trim().is_empty() {
            SESSION_POLL_FALLBACK_TITLES
        } else {
            SESSION_POLL_BACKGROUND
        };
        s.session_poll_mode
            .store(desired_session_mode, Ordering::Relaxed);
        let mut media = fuse_media_state(
            &smtc,
            sess_arc.as_slice(),
            s.cached_spec.is_silent,
            geo.is_light_theme,
        );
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

        let mut reordered_sess: Option<Vec<AudioSessionInfo>> = None;
        if hovering_drawer {
            if s.pinned_drawer_order.is_empty() {
                s.pinned_drawer_order = sess_arc.iter().map(|a| a.pid).collect();
            } else {
                for item in sess_arc.iter() {
                    if !s.pinned_drawer_order.contains(&item.pid) {
                        s.pinned_drawer_order.push(item.pid);
                    }
                }
                let order = &s.pinned_drawer_order;
                let already_ordered = sess_arc.windows(2).all(|w| {
                    let p0 = order.iter().position(|&p| p == w[0].pid).unwrap_or(usize::MAX);
                    let p1 = order.iter().position(|&p| p == w[1].pid).unwrap_or(usize::MAX);
                    p0 <= p1
                });
                if !already_ordered {
                    let mut v = sess_arc.as_slice().to_vec();
                    v.sort_by_key(|item| {
                        order
                            .iter()
                            .position(|&p| p == item.pid)
                            .unwrap_or(usize::MAX)
                    });
                    reordered_sess = Some(v);
                }
            }
        } else if !s.pinned_drawer_order.is_empty() {
            s.pinned_drawer_order.clear();
        }
        let sess: &[AudioSessionInfo] = reordered_sess
            .as_deref()
            .unwrap_or(sess_arc.as_slice());

        let (active_mode, active_style, active_drawer) = if s.smoke_test {
            let f = s.frames_rendered as usize;
            let modes = [LayoutMode::Standard, LayoutMode::OpticalFocus, LayoutMode::Compact];
            let styles = config::OpticalStyle::all();
            if s.cached_spec.is_silent {
                s.cached_spec.is_silent = false;
                s.cached_spec.bass_energy = 0.65;
                for i in 0..crate::audio::NUM_BANDS {
                    let v = (0.25 + 0.65 * ((i as f32 * 0.35 + f as f32 * 0.4).sin().abs()))
                        .clamp(0.05, 1.0);
                    s.cached_spec.bands[i] = v;
                    s.cached_spec.peaks[i] = (v + 0.12).min(1.0);
                    s.cached_spec.trails[i] = (v + 0.06).min(1.0);
                    s.cached_spec.history[0][i] = v * 0.9;
                    s.cached_spec.history[1][i] = v * 0.7;
                    s.cached_spec.history[2][i] = v * 0.5;
                }
            }
            (modes[f % modes.len()], styles[f % styles.len()], f % 2 == 1)
        } else {
            (s.cfg.layout_mode, s.cfg.optical_style, s.cfg.inline_drawer_open)
        };

        let should_fetch_lyrics = (media.can_control && media.title != "LumenBar")
            || (media.has_audio && media.title != "LumenBar" && media.title.contains(" - "));
        let now_tick = Instant::now();
        if should_fetch_lyrics {
            let track_switched = s.last_lyric_track_key.is_empty()
                || s.last_lyric_parts.0 != media.source_id
                || s.last_lyric_parts.1 != media.title
                || s.last_lyric_parts.2 != media.artist;
            if track_switched {
                let same_track_lyric_upgrade = !s.last_lyric_track_key.is_empty()
                    && s.last_lyric_parts.0 == media.source_id
                    && s.last_lyric_parts.1 == media.title
                    && media.has_smtc_live_lyrics;
                s.last_lyric_parts.0.clone_from(&media.source_id);
                s.last_lyric_parts.1.clone_from(&media.title);
                s.last_lyric_parts.2.clone_from(&media.artist);
                s.last_lyric_track_key =
                    format!("{}||{}||{}", media.source_id, media.title, media.artist);
                s.lyric_candidate_index = 0;
                s.force_lyric_reload = false;
                s.pending_lyric_source_toast = None;
                if !same_track_lyric_upgrade {
                    s.track_started_at = now_tick;
                }
            }
            if track_switched || s.force_lyric_reload {
                let is_reload = s.force_lyric_reload && !track_switched;
                s.force_lyric_reload = false;
                let native_owns_track = s
                    .native_lyrics
                    .lock()
                    .matches_track(&s.last_lyric_track_key, now_tick);
                let high_prio_auto = s.lyric_candidate_index == 0
                    && (native_owns_track
                        || (media.has_smtc_live_lyrics && media.duration_secs > 1.0));
                if !high_prio_auto {
                    s.lyric_request_seq = s.lyric_request_seq.saturating_add(1);
                    if is_reload {
                        s.pending_lyric_source_toast = Some(s.lyric_request_seq);
                    }
                    let _ = s.lyrics_tx.send(LyricQuery {
                        track_key: s.last_lyric_track_key.clone(),
                        source_id: media.source_id.clone(),
                        source_app: media.source_label.clone(),
                        title: media.title.clone(),
                        artist: media.artist.clone(),
                        duration_secs: media.duration_secs,
                        force_refresh: is_reload,
                        candidate_index: s.lyric_candidate_index,
                        request_seq: s.lyric_request_seq,
                    });
                } else if is_reload {
                    // User cycled back to Auto (slot 0) while NativeApp or SMTC live lyrics is active
                    let src = if native_owns_track {
                        s.native_lyrics.lock().display_source_name()
                    } else {
                        crate::lyrics::SMTC_LYRIC_SOURCE_NAME.to_string()
                    };
                    let msg = format!(
                        "{}{}",
                        tr(lang, "当前歌词源：", "Lyric source: "),
                        format_lyric_source_label(&src, lang)
                    );
                    s.toast_text = Some((msg, now_tick + Duration::from_millis(2200)));
                }
            }
        } else if !s.last_lyric_track_key.is_empty() {
            s.last_lyric_track_key.clear();
            s.last_lyric_parts.0.clear();
            s.last_lyric_parts.1.clear();
            s.last_lyric_parts.2.clear();
            s.lyric_candidate_index = 0;
            s.force_lyric_reload = false;
            s.pending_lyric_source_toast = None;
            s.lyric_arbiter.reset();
        }

        // Tier 1 Native App direct clock anchor override (millisecond libmpv sync at 60fps)
        let matched_native_feed = if !s.smoke_test && !s.last_lyric_track_key.is_empty() {
            let nf = s.native_lyrics.lock();
            if nf.matches_track(&s.last_lyric_track_key, now_tick) {
                Some(nf.clone())
            } else {
                None
            }
        } else {
            None
        };
        if let Some(ref nf) = matched_native_feed {
            if media.artist.is_empty() && !nf.artist.is_empty() {
                media.artist = nf.artist.clone();
                media.subtitle = format!("{} · {}", nf.artist, media.source_label);
            }
            if let Some(native_pos) = nf.current_position_secs(now_tick) {
                if nf.duration_secs > 0.5 {
                    media.duration_secs = nf.duration_secs;
                }
                media.position_secs = if media.duration_secs > 0.5 {
                    native_pos.clamp(0.0, media.duration_secs)
                } else {
                    native_pos.max(0.0)
                };
                media.is_playing = nf.is_playing;
                media.playback_rate = nf.playback_rate;
                media.has_smtc_timeline = true;
                if media.duration_secs > 0.5 {
                    media.progress = Some((media.position_secs / media.duration_secs) as f32);
                }
            }
        }

        // Enrich missing artist / duration (e.g. Kugou SMTC) and report active source after reload
        if !s.last_lyric_track_key.is_empty() {
            let guard = s.lyrics.lock();
            if guard.track_key == s.last_lyric_track_key {
                if s.pending_lyric_source_toast == Some(guard.request_seq) && guard.loaded {
                    s.pending_lyric_source_toast = None;
                    let msg = if !guard.source_name.is_empty()
                        && (!guard.lines.is_empty() || guard.source_name.contains("纯音乐"))
                    {
                        format!(
                            "{}{}",
                            tr(lang, "当前歌词源：", "Lyric source: "),
                            format_lyric_source_label(&guard.source_name, lang)
                        )
                    } else {
                        tr(lang, "未找到匹配当前歌手的歌词", "No matching lyrics for artist")
                            .to_string()
                    };
                    s.toast_text = Some((msg, Instant::now() + Duration::from_millis(2200)));
                }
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
            let active = media.can_control && !s.last_lyric_track_key.is_empty();
            let needs_uia = media.can_control && !media.has_smtc_timeline;
            let dur_bucket = media.duration_secs.round() as u64;
            let uia_changed = s.last_uia_target_key.0 != active
                || s.last_uia_target_key.1 != needs_uia
                || s.last_uia_target_key.2 != s.last_lyric_track_key
                || s.last_uia_target_key.3 != dur_bucket;
            if uia_changed {
                s.last_uia_target_key.0 = active;
                s.last_uia_target_key.1 = needs_uia;
                s.last_uia_target_key.2.clone_from(&s.last_lyric_track_key);
                s.last_uia_target_key.3 = dur_bucket;
                s.uia_progress.update_target(UiaProbeTarget {
                    active,
                    needs_uia,
                    track_key: s.last_lyric_track_key.clone(),
                    source_id: media.source_id.clone(),
                    source_app: media.source_label.clone(),
                    known_duration_secs: media.duration_secs,
                });
            }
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
            s.menu_rendered_open = false;
            s.last_geo = geo;
            s.morph = None;
            s.manual_morph_pending = false;
            s.last_target_width = None;
            s.last_target_x = None;
            if s.current_timer_ms != 300 {
                s.current_timer_ms = 300;
                let _ = SetTimer(hwnd, RENDER_TIMER_ID, 300, None);
            }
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

        if !active_drawer {
            s.drawer_page_index = 0;
            s.ctrl_pager.reset();
            s.drawer_armed_glow = 0.0;
            s.drawer_flip = None;
        } else if !s.smoke_test {
            let now = Instant::now();
            let ctrl_armed = s
                .ctrl_pager
                .tick(is_ctrl_down(), is_in_capsule_context(s), now);
            let glow_target = if ctrl_armed { 1.0 } else { 0.0 };
            s.drawer_armed_glow += (glow_target - s.drawer_armed_glow) * 0.24;
            if (glow_target - s.drawer_armed_glow).abs() < 0.01 {
                s.drawer_armed_glow = glow_target;
            }
        }

        let target_layout = compute_layout(
            active_mode,
            active_drawer,
            s.drawer_page_index,
            active_spectrum_enabled,
            geo.available_width,
            geo.taskbar_height,
            geo.dpi_scale,
            &media,
            sess,
            reveal_alpha,
        );
        if active_drawer && target_layout.drawer_page_index != s.drawer_page_index {
            s.drawer_page_index = target_layout.drawer_page_index;
        }

        let target_w_i32 = target_layout.total_width.ceil() as i32;
        let target_max_x = (geo.safe_right - target_w_i32).max(geo.safe_left);
        let resting_target_x =
            (geo.safe_left + s.cfg.horizontal_offset).clamp(geo.safe_left, target_max_x);

        let same_surface = !s.is_hidden
            && s.last_layout.is_some()
            && geo.taskbar_hwnd == s.last_geo.taskbar_hwnd
            && geo.active_monitor_idx == s.last_geo.active_monitor_idx
            && (geo.dpi_scale - s.last_geo.dpi_scale).abs() <= 0.01;

        if !s.smoke_test {
            if s.dragging_nudge.is_some() || !same_surface {
                s.morph = None;
                s.manual_morph_pending = false;
            } else if s.manual_morph_pending {
                s.manual_morph_pending = false;
            } else if should_trigger_geometry_morph(
                s.last_target_width,
                s.last_target_x,
                target_layout.total_width,
                resting_target_x,
                same_surface,
                false,
            ) {
                if let Some(prev) = s.last_layout.clone() {
                    s.morph = Some(LayoutMorph {
                        from: prev,
                        from_x: s.last_win_rect.0,
                        started: Instant::now(),
                        fade_content: false,
                    });
                }
            }
            s.last_target_width = Some(target_layout.total_width);
            s.last_target_x = Some(resting_target_x);
        }

        let (layout, target_x) = if s.smoke_test {
            let l = if let Some(ref prev) = s.last_layout {
                if s.frames_rendered % 3 == 1 {
                    interpolate_layout(prev, &target_layout, 0.5)
                } else {
                    target_layout
                }
            } else {
                target_layout
            };
            (l, resting_target_x)
        } else if let Some(ref morph) = s.morph {
            let raw_t = morph.started.elapsed().as_secs_f32() / 0.28;
            if raw_t < 1.0 {
                let l = interpolate_layout_with_fade(
                    &morph.from,
                    &target_layout,
                    raw_t,
                    morph.fade_content,
                );
                let tx = interpolate_window_x(morph.from_x, resting_target_x, raw_t);
                (l, tx)
            } else {
                s.morph = None;
                (target_layout, resting_target_x)
            }
        } else {
            (target_layout, resting_target_x)
        };

        let w = layout.total_width.ceil() as i32;
        let h = layout.total_height.ceil() as i32;
        let target_y = geo.taskbar_rect.top;
        let rect_tuple = (target_x, target_y, w, h);

        let pos_changed = s.is_hidden || rect_tuple != s.last_win_rect;

        if pos_changed || (!s.menu_open && s.frames_rendered % 180 == 0) {
            let mut flags = SWP_NOACTIVATE
                | if s.is_hidden { SWP_SHOWWINDOW } else { SET_WINDOW_POS_FLAGS(0) };
            if s.menu_open && !s.is_hidden {
                flags |= SWP_NOZORDER;
            }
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

        let lyric_frame = if s.smoke_test {
            Some(LyricRenderFrame {
                current_text: "私とあなたとの違い　隠すように息をして".to_string(),
                current_trans: Some("为了将你我的差异隐藏而深吸一口气".to_string()),
                current_phonetic: Some("わたしとあなたとのちがい".to_string()),
                is_instrumental: false,
                progress: ((s.frames_rendered % 10) as f32) / 10.0,
                karaoke_progress: ((s.frames_rendered % 10) as f32) / 10.0,
                prev_text: Some("桜の匂いがします".to_string()),
                prev_trans: Some("樱花散发着香气".to_string()),
                prev_phonetic: Some("さくらのにおいがします".to_string()),
                anim_t: 0.45,
            })
        } else if !s.last_lyric_track_key.is_empty() {
            let pos = media.position_secs + (s.cfg.lyrics_offset_ms as f64 / 1000.0);
            let (external_active, external_source_name) = {
                let guard = s.lyrics.lock();
                if guard.track_key == s.last_lyric_track_key {
                    (find_active_lyric(&guard.lines, pos), guard.source_name.clone())
                } else {
                    (None, String::new())
                }
            };
            let resolved = s.lyric_arbiter.resolve(
                &s.last_lyric_track_key,
                s.lyric_candidate_index,
                matched_native_feed.as_ref(),
                media.has_smtc_live_lyrics,
                media.smtc_live_lyric.as_ref(),
                external_active,
                &external_source_name,
                pos,
                media.is_playing,
                now_tick,
            );
            if s.pending_lyric_source_toast.is_some()
                && matches!(
                    resolved.tier,
                    Some(LyricSourceTier::NativeApp) | Some(LyricSourceTier::SmtcLive)
                )
            {
                s.pending_lyric_source_toast = None;
                let msg = format!(
                    "{}{}",
                    tr(lang, "当前歌词源：", "Lyric source: "),
                    format_lyric_source_label(&resolved.source_name, lang)
                );
                s.toast_text = Some((msg, now_tick + Duration::from_millis(2200)));
            }
            if let Some(lyr) = resolved.active {
                let resolved_phonetic = s
                    .cfg
                    .lyric_phonetic_mode
                    .resolve(lyr.ruby.as_deref(), lyr.romaji.as_deref())
                    .map(str::to_string);
                if s.lyric_anim.track_key != s.last_lyric_track_key {
                    s.lyric_anim.track_key = s.last_lyric_track_key.clone();
                    s.lyric_anim.current_line_index = Some(lyr.line_index);
                    s.lyric_anim.prev_text = None;
                    s.lyric_anim.prev_trans = None;
                    s.lyric_anim.prev_phonetic = None;
                    s.lyric_anim.current_text = lyr.text.clone();
                    s.lyric_anim.current_trans = lyr.translation.clone();
                    s.lyric_anim.current_phonetic = resolved_phonetic.clone();
                    s.lyric_anim.changed_at = Instant::now();
                } else if s.lyric_anim.current_line_index != Some(lyr.line_index)
                    || s.lyric_anim.current_text != lyr.text
                {
                    s.lyric_anim.current_line_index = Some(lyr.line_index);
                    s.lyric_anim.prev_text = Some(std::mem::take(&mut s.lyric_anim.current_text));
                    s.lyric_anim.prev_trans = s.lyric_anim.current_trans.take();
                    s.lyric_anim.prev_phonetic = s.lyric_anim.current_phonetic.take();
                    s.lyric_anim.current_text = lyr.text.clone();
                    s.lyric_anim.current_trans = lyr.translation.clone();
                    s.lyric_anim.current_phonetic = resolved_phonetic.clone();
                    s.lyric_anim.changed_at = Instant::now();
                } else {
                    s.lyric_anim.current_phonetic = resolved_phonetic.clone();
                }
                let anim_t = (s.lyric_anim.changed_at.elapsed().as_secs_f32() / 0.34).clamp(0.0, 1.0);
                Some(LyricRenderFrame {
                    current_text: lyr.text,
                    current_trans: lyr.translation,
                    current_phonetic: resolved_phonetic,
                    is_instrumental: false,
                    progress: lyr.progress,
                    karaoke_progress: lyr.karaoke_char_progress,
                    prev_text: s.lyric_anim.prev_text.clone(),
                    prev_trans: s.lyric_anim.prev_trans.clone(),
                    prev_phonetic: s.lyric_anim.prev_phonetic.clone(),
                    anim_t,
                })
            } else if resolved.instrumental {
                s.lyric_anim = LyricAnimTracker::default();
                Some(LyricRenderFrame {
                    current_text: tr(lang, "纯音乐 · 器乐欣赏", "Instrumental").to_string(),
                    current_trans: None,
                    current_phonetic: None,
                    is_instrumental: true,
                    progress: media.progress.unwrap_or(0.0),
                    karaoke_progress: 0.0,
                    prev_text: None,
                    prev_trans: None,
                    prev_phonetic: None,
                    anim_t: 1.0,
                })
            } else {
                s.lyric_anim = LyricAnimTracker::default();
                None
            }
        } else {
            s.lyric_anim = LyricAnimTracker::default();
            None
        };

        let (toast_ref, toast_alpha) = if let Some((t, until)) = &s.toast_text {
            let rem = until.saturating_duration_since(Instant::now()).as_secs_f32();
            (Some(t.as_str()), (rem / 0.3).clamp(0.0, 1.0))
        } else {
            (None, 0.0)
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

        let drawer_flip_render = if s.smoke_test {
            None
        } else if let Some(ref flip) = s.drawer_flip {
            let p = flip.started.elapsed().as_secs_f32() / 0.28;
            if p < 1.0 {
                Some(DrawerFlipRender {
                    outgoing_pills: &flip.outgoing_pills,
                    direction: flip.direction,
                    progress: p,
                })
            } else {
                s.drawer_flip = None;
                None
            }
        } else {
            None
        };

        let open_menu_rect = if s.menu_open {
            s.menu_layout.as_ref().map(|ml| {
                (
                    s.menu_origin.0,
                    s.menu_origin.1,
                    ml.width.ceil() as i32,
                    ml.height.ceil() as i32,
                )
            })
        } else {
            None
        };

        let active_spectrum_alpha = if s.smoke_test {
            1.0
        } else {
            s.spectrum_fade.tick(active_spectrum_enabled, Instant::now())
        };

        let transport_snap = if s.smoke_test {
            let phase = (s.frames_rendered % 6) as f32 / 5.0;
            TransportAnimSnapshot {
                play_morph: phase,
                play_pulse: if s.frames_rendered % 4 == 1 { 0.35 } else { 0.0 },
                prev_pulse: if s.frames_rendered % 5 == 2 { 0.30 } else { 0.0 },
                next_pulse: if s.frames_rendered % 5 == 3 { 0.30 } else { 0.0 },
                prev_hover: 0.0,
                play_hover: 0.5,
                next_hover: 0.0,
                pressed: HitTarget::None,
            }
        } else {
            s.transport_anim
                .tick(media.is_playing, s.hovered_target, Instant::now())
        };

        if let Some(ref mut renderer) = s.renderer {
            let state = RenderState {
                layout: &layout,
                spectrum: &s.cached_spec,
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
                spectrum_alpha: active_spectrum_alpha,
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
                drawer_ctrl_armed_glow: s.drawer_armed_glow,
                drawer_flip: drawer_flip_render,
                transport: transport_snap,
                open_menu_rect,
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
                    let open_t = if smoke_menu {
                        1.0
                    } else {
                        (s.menu_opened_at.elapsed().as_secs_f32() / 0.14).clamp(0.0, 1.0)
                    };
                    let need_menu_draw = !s.menu_rendered_open || s.menu_dirty || open_t < 1.0 || smoke_menu;
                    if need_menu_draw {
                        let menu_expanded = if smoke_menu { false } else { s.menu_expanded };
                        let ml = s
                            .menu_layout
                            .get_or_insert_with(|| compute_menu_layout(geo.dpi_scale, lang, menu_expanded));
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
                        s.menu_rendered_open = true;
                        s.menu_dirty = open_t < 1.0;
                    }
                } else if s.menu_rendered_open {
                    let ml = s
                        .menu_layout
                        .get_or_insert_with(|| compute_menu_layout(geo.dpi_scale, lang, false));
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
                    s.menu_rendered_open = false;
                    s.menu_dirty = false;
                }
            }
        }

        // Dynamic power-saving refresh throttling: 60fps active, 30fps static hover, 15fps silent breathing, 5fps idle
        let lyric_animating = lyric_frame.as_ref().map(|f| f.anim_t < 1.0).unwrap_or(false);
        let active_lyric_tick = lyric_frame
            .as_ref()
            .is_some_and(|f| !f.is_instrumental)
            && active_lyrics_mode != LyricsMode::Off
            && (media.is_playing || lyric_animating);
        let desired_ms = if !s.cached_spec.is_silent
            || active_lyric_tick
            || s.dragging_volume.is_some()
            || s.dragging_nudge.is_some()
            || reveal_alpha > 0.0
            || (reveal_target - s.reveal_alpha_anim).abs() > 0.01
            || s.morph.is_some()
            || s.ctrl_pager.is_pending()
            || s.drawer_flip.is_some()
            || s.transport_anim.is_animating()
            || s.spectrum_fade.is_animating()
            || (s.drawer_armed_glow > 0.0 && s.drawer_armed_glow < 1.0)
            || s.menu_open
            || s.toast_text.is_some()
        {
            16
        } else if s.is_hovered {
            33
        } else if active_spectrum_enabled {
            66
        } else {
            200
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

    #[test]
    fn geometry_morph_triggers_on_taskbar_resize_and_skips_drag_or_monitor_switch() {
        assert!(!should_trigger_geometry_morph(
            None,
            None,
            510.0,
            8,
            true,
            false
        ));
        assert!(!should_trigger_geometry_morph(
            Some(510.0),
            Some(8),
            511.0,
            9,
            true,
            false
        ));
        assert!(should_trigger_geometry_morph(
            Some(510.0),
            Some(8),
            440.0,
            8,
            true,
            false
        ));
        assert!(should_trigger_geometry_morph(
            Some(440.0),
            Some(8),
            440.0,
            40,
            true,
            false
        ));
        assert!(!should_trigger_geometry_morph(
            Some(510.0),
            Some(8),
            400.0,
            40,
            true,
            true
        ));
        assert!(!should_trigger_geometry_morph(
            Some(510.0),
            Some(8),
            400.0,
            40,
            false,
            false
        ));
    }

    #[test]
    fn interpolate_window_x_eases_smoothly_between_endpoints() {
        assert_eq!(interpolate_window_x(10, 110, 0.0), 10);
        let mid = interpolate_window_x(10, 110, 0.5);
        assert!(mid > 60 && mid < 110);
        assert_eq!(interpolate_window_x(10, 110, 1.0), 110);
        let rev_mid = interpolate_window_x(110, 10, 0.5);
        assert!(rev_mid < 60 && rev_mid > 10);
        assert_eq!(interpolate_window_x(110, 10, 1.0), 10);
    }

    #[test]
    fn ctrl_pager_requires_80ms_hold_and_cancels_quick_shortcuts() {
        let t0 = Instant::now();
        let mut pager = CtrlPagerState::default();

        // Quick Ctrl+C/Ctrl+V tap (< 80ms) must never arm
        assert!(!pager.tick(true, true, t0));
        assert!(pager.is_pending());
        assert!(!pager.is_armed());
        assert!(!pager.tick(true, true, t0 + Duration::from_millis(60)));
        assert!(!pager.is_armed());
        assert!(!pager.tick(false, true, t0 + Duration::from_millis(65)));
        assert!(!pager.is_pending());

        // Holding Ctrl >= 80ms inside capsules enters Armed state
        assert!(!pager.tick(true, true, t0 + Duration::from_millis(100)));
        assert!(!pager.tick(true, true, t0 + Duration::from_millis(179)));
        assert!(pager.tick(true, true, t0 + Duration::from_millis(180)));
        assert!(pager.is_armed());

        // Moving out of capsule region or releasing Ctrl resets immediately
        assert!(!pager.tick(true, false, t0 + Duration::from_millis(200)));
        assert!(!pager.is_armed());
    }

    #[test]
    fn spectrum_fade_interpolates_and_reverses_midflight() {
        let t0 = Instant::now();
        let mut fade = SpectrumFadeState::default();

        // Initialized directly to configured state without startup jump
        assert_eq!(fade.tick(true, t0), 1.0);
        assert!(!fade.is_animating());

        // Trigger fade-out
        let a0 = fade.tick(false, t0 + Duration::from_millis(10));
        assert!((a0 - 1.0).abs() < 1e-4);
        assert!(fade.is_animating());

        let mid = fade.tick(false, t0 + Duration::from_millis(130));
        assert!(mid > 0.2 && mid < 0.8, "mid fade alpha={mid}");

        // Reverse mid-flight back to enabled without discontinuity
        let rev0 = fade.tick(true, t0 + Duration::from_millis(130));
        assert!((rev0 - mid).abs() < 1e-4);
        let done = fade.tick(true, t0 + Duration::from_millis(400));
        assert_eq!(done, 1.0);
        assert!(!fade.is_animating());
    }
}
