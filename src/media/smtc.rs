use crate::audio::IconBitmap;
use crate::lyrics::{parse_smtc_lyric_text, LiveLyricLine};
use crate::media::{extract_optical_palette, MediaCommand, OpticalPalette, SmtcSnapshot};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const VALID_FILETIME_MIN: i64 = 116_444_736_000_000_000;

fn now_utc_filetime_ticks() -> i64 {
    let unix_ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    (unix_ns / 100) as i64 + VALID_FILETIME_MIN
}
use windows::core::Interface;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession, GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus,
};
use windows::Storage::Streams::{Buffer, DataReader, InputStreamOptions};
use windows::Win32::Foundation::HGLOBAL;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom,
};
use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

pub type SharedSmtc = Arc<Mutex<Arc<SmtcSnapshot>>>;

pub fn spawn_smtc_thread() -> (SharedSmtc, Sender<MediaCommand>) {
    let shared = Arc::new(Mutex::new(Arc::new(SmtcSnapshot::default())));
    let shared_bg = Arc::clone(&shared);
    let (tx, rx) = mpsc::channel::<MediaCommand>();

    thread::Builder::new()
        .name("lumen-smtc-reader".to_string())
        .spawn(move || unsafe {
            let _ = RoInitialize(RO_INIT_MULTITHREADED);
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);

            let wic: Option<IWICImagingFactory> =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok();

            let mut manager: Option<GlobalSystemMediaTransportControlsSessionManager> = None;
            let mut track_classifier = SmtcTrackClassifier::default();
            let mut track_revision = 0u64;
            let mut cached_thumb: Option<Arc<IconBitmap>> = None;
            let mut cached_thumb_hash: u64 = 0;
            let mut prev_track_thumb_hash: u64 = 0;
            let mut cached_pal_dark: Option<OpticalPalette> = None;
            let mut cached_pal_light: Option<OpticalPalette> = None;
            let mut track_changed_at = Instant::now();
            let mut last_thumb_check = Instant::now() - Duration::from_secs(10);
            let mut last_raw_pos_ticks: i64 = -1;
            let mut last_raw_updated_ticks: i64 = -1;
            let mut anchor_pos_secs: f64 = 0.0;
            let mut anchor_instant = Instant::now();
            let mut was_playing = false;
            let mut pinned_session_key: Option<String> = None;
            let mut session_order: Vec<String> = Vec::new();
            let mut session_switch_seq: u64 = 0;
            let mut pending_cmd: Option<MediaCommand> = None;
            let mut last_published = Arc::new(SmtcSnapshot::default());

            loop {
                if manager.is_none() {
                    if let Ok(op) = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
                    {
                        if let Ok(mgr) = op.get() {
                            manager = Some(mgr);
                        }
                    }
                }

                // Process media control / session-switch commands first
                let mut queued_cmds = Vec::new();
                if let Some(c) = pending_cmd.take() {
                    queued_cmds.push(c);
                }
                while let Ok(cmd) = rx.try_recv() {
                    queued_cmds.push(cmd);
                }
                for cmd in queued_cmds {
                    if let Some(mgr) = &manager {
                        let sessions = collect_ordered_sessions(mgr, &mut session_order);
                        match cmd {
                            MediaCommand::SwitchSession(delta) => {
                                let cur_key = pinned_session_key.clone().or_else(|| {
                                    pick_active_session(mgr, &sessions, &mut pinned_session_key)
                                        .map(|(_, k, _)| k)
                                });
                                let titled_keys: Vec<String> = sessions
                                    .iter()
                                    .filter(|(_, s)| {
                                        s.TryGetMediaPropertiesAsync()
                                            .ok()
                                            .and_then(|op| op.get().ok())
                                            .map(|p| {
                                                !p.Title()
                                                    .map(|t| t.to_string_lossy())
                                                    .unwrap_or_default()
                                                    .trim()
                                                    .is_empty()
                                            })
                                            .unwrap_or(true)
                                    })
                                    .map(|(k, _)| k.clone())
                                    .collect();
                                let cand_keys: Vec<String> = if titled_keys.len() >= 2 {
                                    titled_keys
                                } else {
                                    sessions.iter().map(|(k, _)| k.clone()).collect()
                                };
                                if let Some(next_idx) =
                                    step_session_index(&cand_keys, cur_key.as_deref(), delta)
                                {
                                    pinned_session_key = Some(cand_keys[next_idx].clone());
                                    session_switch_seq = session_switch_seq.saturating_add(1);
                                    track_classifier.reset();
                                    cached_thumb = None;
                                    cached_thumb_hash = 0;
                                    prev_track_thumb_hash = 0;
                                    cached_pal_dark = None;
                                    cached_pal_light = None;
                                    last_raw_pos_ticks = -1;
                                    last_raw_updated_ticks = -1;
                                    anchor_pos_secs = 0.0;
                                    was_playing = false;
                                }
                            }
                            MediaCommand::PlayPause
                            | MediaCommand::Next
                            | MediaCommand::Previous => {
                                if let Some((_, _, session)) =
                                    pick_active_session(mgr, &sessions, &mut pinned_session_key)
                                {
                                    match cmd {
                                        MediaCommand::PlayPause => {
                                            if let Ok(op) = session.TryTogglePlayPauseAsync() {
                                                let _ = op.get();
                                            }
                                        }
                                        MediaCommand::Next => {
                                            if let Ok(op) = session.TrySkipNextAsync() {
                                                let _ = op.get();
                                            }
                                        }
                                        MediaCommand::Previous => {
                                            if let Ok(op) = session.TrySkipPreviousAsync() {
                                                let _ = op.get();
                                            }
                                        }
                                        MediaCommand::SwitchSession(_) => {}
                                    }
                                }
                            }
                        }
                    }
                }

                let mut next_snap = SmtcSnapshot {
                    session_switch_seq,
                    ..Default::default()
                };
                if let Some(mgr) = &manager {
                    let sessions = collect_ordered_sessions(mgr, &mut session_order);
                    next_snap.session_count = sessions.len();
                    if let Some((active_idx, active_key, session)) =
                        pick_active_session(mgr, &sessions, &mut pinned_session_key)
                    {
                        let source_id = session
                            .SourceAppUserModelId()
                            .map(|s| s.to_string_lossy())
                            .unwrap_or_default();
                        let source_app = friendly_aumid(&source_id);

                        let playback_info = session.GetPlaybackInfo().ok();
                        let is_playing = playback_info
                            .as_ref()
                            .and_then(|pi| pi.PlaybackStatus().ok())
                            .map(|st| {
                                st == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing
                            })
                            .unwrap_or(false);
                        let playback_rate = playback_info
                            .as_ref()
                            .and_then(|pi| pi.PlaybackRate().ok())
                            .and_then(|r| r.Value().ok())
                            .unwrap_or(1.0)
                            .clamp(0.25, 4.0);

                        if let Ok(op) = session.TryGetMediaPropertiesAsync() {
                            if let Ok(props) = op.get() {
                                let raw_title = props
                                    .Title()
                                    .map(|s| s.to_string_lossy())
                                    .unwrap_or_default();
                                let raw_artist = props
                                    .Artist()
                                    .map(|s| s.to_string_lossy())
                                    .unwrap_or_default();
                                let album_artist = props
                                    .AlbumArtist()
                                    .map(|s| s.to_string_lossy())
                                    .unwrap_or_default();
                                let subtitle = props
                                    .Subtitle()
                                    .map(|s| s.to_string_lossy())
                                    .unwrap_or_default();
                                let raw_album = props
                                    .AlbumTitle()
                                    .map(|s| s.to_string_lossy())
                                    .unwrap_or_default();

                                if !raw_title.trim().is_empty() {
                                    let now = Instant::now();
                                    let (duration_secs, raw_pos_secs, raw_pos_ticks, raw_upd_ticks) =
                                        session
                                            .GetTimelineProperties()
                                            .map(|tl| {
                                                let start =
                                                    tl.StartTime().map(|d| d.Duration).unwrap_or(0);
                                                let end =
                                                    tl.EndTime().map(|d| d.Duration).unwrap_or(0);
                                                let pos =
                                                    tl.Position().map(|d| d.Duration).unwrap_or(0);
                                                let upd = tl
                                                    .LastUpdatedTime()
                                                    .map(|dt| dt.UniversalTime)
                                                    .unwrap_or(0);
                                                let dur =
                                                    ((end - start).max(0) as f64) / 10_000_000.0;
                                                let cur =
                                                    ((pos - start).max(0) as f64) / 10_000_000.0;
                                                (dur, cur, pos, upd)
                                            })
                                            .unwrap_or((0.0, 0.0, 0, 0));

                                    let has_smtc_timeline = duration_secs > 1.0
                                        && (raw_upd_ticks > VALID_FILETIME_MIN || raw_pos_ticks > 0);
                                    let est_cur_pos = if has_smtc_timeline {
                                        raw_pos_secs
                                    } else if is_playing {
                                        anchor_pos_secs
                                            + now
                                                .saturating_duration_since(anchor_instant)
                                                .as_secs_f64()
                                                * playback_rate
                                    } else {
                                        anchor_pos_secs
                                    };

                                    let classified = track_classifier.classify(SmtcTrackInput {
                                        active_key: &active_key,
                                        title: &raw_title,
                                        raw_artist: &raw_artist,
                                        album_artist: &album_artist,
                                        subtitle: &subtitle,
                                        album: &raw_album,
                                        has_smtc_timeline,
                                        duration_secs,
                                        position_secs: est_cur_pos,
                                    });
                                    let title = classified.canonical_title;
                                    let artist = classified.canonical_artist;
                                    let album = classified.canonical_album;
                                    let track_changed = classified.track_changed;
                                    if track_changed {
                                        track_revision = track_revision.saturating_add(1);
                                        prev_track_thumb_hash = cached_thumb_hash;
                                        track_changed_at = now;
                                    }

                                    let matches_prev_track = prev_track_thumb_hash != 0
                                        && prev_track_thumb_hash == cached_thumb_hash;
                                    let since_change =
                                        now.saturating_duration_since(track_changed_at);
                                    let thumb_interval = if cached_thumb.is_some()
                                        && !matches_prev_track
                                        && since_change >= Duration::from_secs(15)
                                    {
                                        Duration::from_secs(30)
                                    } else {
                                        thumbnail_poll_interval(
                                            since_change,
                                            cached_thumb.is_some(),
                                            matches_prev_track,
                                        )
                                    };
                                    if track_changed || last_thumb_check.elapsed() >= thumb_interval {
                                        last_thumb_check = now;
                                        let thumb_bytes = props
                                            .Thumbnail()
                                            .ok()
                                            .and_then(|tref| read_thumbnail_bytes(&tref));
                                        if let Some(bytes) = thumb_bytes {
                                            let h = hash_bytes_fnv1a(&bytes);
                                            if h != cached_thumb_hash || cached_thumb.is_none() {
                                                if let Some(bmp) =
                                                    decode_thumbnail_bytes(wic.as_ref(), &bytes)
                                                {
                                                    cached_pal_dark = extract_optical_palette(
                                                        &bmp.pixels,
                                                        bmp.width,
                                                        bmp.height,
                                                        false,
                                                    );
                                                    cached_pal_light = extract_optical_palette(
                                                        &bmp.pixels,
                                                        bmp.width,
                                                        bmp.height,
                                                        true,
                                                    );
                                                    cached_thumb = Some(Arc::new(bmp));
                                                    cached_thumb_hash = h;
                                                    if h != prev_track_thumb_hash {
                                                        prev_track_thumb_hash = 0;
                                                    }
                                                }
                                            }
                                        } else if track_changed {
                                            cached_thumb = None;
                                            cached_thumb_hash = 0;
                                            cached_pal_dark = None;
                                            cached_pal_light = None;
                                        }
                                    }

                                    let tl_changed = raw_pos_ticks != last_raw_pos_ticks
                                        || raw_upd_ticks != last_raw_updated_ticks;
                                    let has_valid_tl = raw_upd_ticks > VALID_FILETIME_MIN
                                        || raw_pos_ticks > 0
                                        || (last_raw_pos_ticks > 0 && raw_pos_ticks == 0);
                                    if track_changed || (tl_changed && has_valid_tl) {
                                        let upd_changed = raw_upd_ticks != last_raw_updated_ticks;
                                        let pos_changed = raw_pos_ticks != last_raw_pos_ticks;
                                        let age_secs = if is_playing
                                            && duration_secs > 1.0
                                            && raw_upd_ticks > VALID_FILETIME_MIN
                                        {
                                            let now_ft = now_utc_filetime_ticks();
                                            let raw_age = (((now_ft - raw_upd_ticks) as f64)
                                                / 10_000_000.0)
                                                .max(0.0);
                                            if track_changed {
                                                raw_age.min(600.0) * playback_rate
                                            } else if pos_changed && !upd_changed {
                                                // Player updated Position on seek without bumping LastUpdatedTime
                                                0.0
                                            } else {
                                                // Clamp age after in-track seek/update so skewed LastUpdatedTime never overshoots
                                                raw_age.min(2.5) * playback_rate
                                            }
                                        } else {
                                            0.0
                                        };
                                        let effective_pos = if duration_secs > 1.0 {
                                            (raw_pos_secs + age_secs).clamp(0.0, duration_secs)
                                        } else {
                                            (raw_pos_secs + age_secs).max(0.0)
                                        };
                                        anchor_pos_secs = effective_pos;
                                        anchor_instant = now;
                                        last_raw_pos_ticks = raw_pos_ticks;
                                        last_raw_updated_ticks = raw_upd_ticks;
                                    } else if is_playing != was_playing {
                                        if was_playing && !is_playing {
                                            // Freeze interpolated position when pausing
                                            anchor_pos_secs += now
                                                .saturating_duration_since(anchor_instant)
                                                .as_secs_f64()
                                                * playback_rate;
                                        }
                                        anchor_instant = now;
                                    }
                                    was_playing = is_playing;

                                    let (pal_dark, pal_light) = (cached_pal_dark, cached_pal_light);
                                    next_snap = SmtcSnapshot {
                                        active: true,
                                        is_playing,
                                        playback_rate,
                                        has_smtc_timeline,
                                        title,
                                        artist,
                                        album,
                                        source_id: source_id.clone(),
                                        source_app,
                                        duration_secs,
                                        position_secs: anchor_pos_secs,
                                        updated_at: anchor_instant,
                                        track_revision,
                                        thumbnail: cached_thumb.clone(),
                                        album_palette_dark: pal_dark,
                                        album_palette_light: pal_light,
                                        session_index: active_idx + 1,
                                        session_count: sessions.len(),
                                        session_switch_seq,
                                        has_live_lyrics: classified.has_live_lyrics,
                                        live_lyric: classified.live_lyric,
                                    };
                                } else if pinned_session_key.as_deref() == Some(active_key.as_str()) {
                                    pinned_session_key = None;
                                }
                            }
                        }
                    } else {
                        track_classifier.reset();
                        cached_thumb = None;
                        cached_thumb_hash = 0;
                        prev_track_thumb_hash = 0;
                        cached_pal_dark = None;
                        cached_pal_light = None;
                        last_raw_pos_ticks = -1;
                        last_raw_updated_ticks = -1;
                        anchor_pos_secs = 0.0;
                        was_playing = false;
                    }
                }

                let poll_ms = if next_snap.active
                    && (track_changed_at.elapsed() < Duration::from_secs(5)
                        || (next_snap.is_playing && next_snap.has_live_lyrics))
                {
                    120
                } else if next_snap.active && next_snap.is_playing {
                    250
                } else {
                    500
                };
                if smtc_snapshot_changed(&last_published, &next_snap) {
                    let published = Arc::new(next_snap);
                    last_published = Arc::clone(&published);
                    *shared_bg.lock() = published;
                }
                match rx.recv_timeout(Duration::from_millis(poll_ms)) {
                    Ok(cmd) => {
                        pending_cmd = Some(cmd);
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        })
        .ok();

    (shared, tx)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SmtcLyricChannel {
    Subtitle,
    Artist,
    AlbumTitle,
    Title,
}

struct SmtcTrackInput<'a> {
    active_key: &'a str,
    title: &'a str,
    raw_artist: &'a str,
    album_artist: &'a str,
    subtitle: &'a str,
    album: &'a str,
    has_smtc_timeline: bool,
    duration_secs: f64,
    position_secs: f64,
}

#[derive(Debug, Clone)]
struct ClassifiedSmtcTrack {
    canonical_title: String,
    canonical_artist: String,
    canonical_album: String,
    track_changed: bool,
    has_live_lyrics: bool,
    live_lyric: Option<LiveLyricLine>,
}

/// Stateful per-session SMTC metadata & live-lyric classifier.
/// Isolates dynamic live-lyric updates pushed via `Subtitle`, `Artist`, `AlbumTitle`, or `Title`
/// from stable track identity so lyric line changes never trigger false track switches or online re-fetches.
#[derive(Debug, Default)]
struct SmtcTrackClassifier {
    active_key: String,
    canonical_title: String,
    canonical_artist: String,
    canonical_album: String,
    last_raw_artist: String,
    last_raw_subtitle: String,
    last_raw_album: String,
    last_duration_secs: f64,
    last_position_secs: f64,
    first_seen_pos_secs: f64,
    first_seen_has_timeline: bool,
    artist_uses_explicit_prefix: bool,
    lyric_channel: Option<SmtcLyricChannel>,
}

impl SmtcTrackClassifier {
    fn reset(&mut self) {
        self.active_key.clear();
        self.canonical_title.clear();
        self.canonical_artist.clear();
        self.canonical_album.clear();
        self.last_raw_artist.clear();
        self.last_raw_subtitle.clear();
        self.last_raw_album.clear();
        self.last_duration_secs = 0.0;
        self.last_position_secs = 0.0;
        self.first_seen_pos_secs = 0.0;
        self.first_seen_has_timeline = false;
        self.artist_uses_explicit_prefix = false;
        self.lyric_channel = None;
    }

    fn classify(&mut self, input: SmtcTrackInput<'_>) -> ClassifiedSmtcTrack {
        let title_t = input.title.trim();
        let raw_artist_t = input.raw_artist.trim();
        let album_artist_t = input.album_artist.trim();
        let subtitle_t = input.subtitle.trim();
        let album_t = input.album.trim();

        let same_session = !self.active_key.is_empty() && self.active_key == input.active_key;

        // 1. Continue an already-locked Title live-lyric channel if playback continuity holds
        if same_session && self.lyric_channel == Some(SmtcLyricChannel::Title) {
            let dur_matches = input.has_smtc_timeline
                && self.last_duration_secs > 15.0
                && input.duration_secs > 15.0
                && (input.duration_secs - self.last_duration_secs).abs() < 0.5;
            let pos_reset = self.last_position_secs > 2.0
                && input.position_secs < self.last_position_secs - 2.0
                && input.position_secs < 3.0;
            let same_meta = raw_artist_t == self.last_raw_artist && album_t == self.last_raw_album;
            if dur_matches && !pos_reset && same_meta {
                self.last_duration_secs = input.duration_secs;
                self.last_position_secs = input.position_secs;
                self.last_raw_subtitle = subtitle_t.to_string();
                let live_lyric = if title_t.eq_ignore_ascii_case(&self.canonical_title) {
                    None
                } else {
                    parse_smtc_lyric_text(input.title)
                };
                return ClassifiedSmtcTrack {
                    canonical_title: self.canonical_title.clone(),
                    canonical_artist: self.canonical_artist.clone(),
                    canonical_album: self.canonical_album.clone(),
                    track_changed: false,
                    has_live_lyrics: true,
                    live_lyric,
                };
            }
        }

        // 2. Same session & same title: check Subtitle / Artist / AlbumTitle live-lyric updates
        if same_session && title_t == self.canonical_title {
            let continuous = is_same_track_continuity(
                self.last_duration_secs,
                input.duration_secs,
                self.last_position_secs,
                input.position_secs,
                input.has_smtc_timeline,
            );
            if continuous {
                if let Some(ch) = self.lyric_channel {
                    self.last_duration_secs = input.duration_secs;
                    self.last_position_secs = input.position_secs;
                    let live_lyric = match ch {
                        SmtcLyricChannel::Subtitle => {
                            self.last_raw_subtitle = subtitle_t.to_string();
                            if is_same_as_canonical_meta(
                                subtitle_t,
                                &self.canonical_title,
                                &self.canonical_artist,
                                &self.canonical_album,
                            ) {
                                None
                            } else {
                                parse_smtc_lyric_text(input.subtitle)
                            }
                        }
                        SmtcLyricChannel::Artist => {
                            self.last_raw_artist = raw_artist_t.to_string();
                            let raw_is_explicit = looks_like_explicit_lyric(input.raw_artist);
                            if raw_is_explicit {
                                self.artist_uses_explicit_prefix = true;
                            }
                            if raw_artist_t.is_empty()
                                || (!self.canonical_artist.is_empty()
                                    && raw_artist_t.eq_ignore_ascii_case(&self.canonical_artist))
                                || (!album_artist_t.is_empty()
                                    && !looks_like_explicit_lyric(input.album_artist)
                                    && raw_artist_t.eq_ignore_ascii_case(album_artist_t))
                            {
                                None
                            } else if self.artist_uses_explicit_prefix
                                && !raw_is_explicit
                                && self.canonical_artist.is_empty()
                                && !raw_artist_t.eq_ignore_ascii_case(&self.canonical_title)
                                && raw_artist_t.chars().count() <= 48
                            {
                                // Player uses explicit lyric prefixes (e.g. `♪ ...`) and restored the real artist during an interlude
                                self.canonical_artist = raw_artist_t.to_string();
                                None
                            } else {
                                parse_smtc_lyric_text(input.raw_artist)
                            }
                        }
                        SmtcLyricChannel::AlbumTitle => {
                            self.last_raw_album = album_t.to_string();
                            if album_t.eq_ignore_ascii_case(&self.canonical_album) {
                                None
                            } else {
                                parse_smtc_lyric_text(input.album)
                            }
                        }
                        SmtcLyricChannel::Title => None,
                    };
                    return ClassifiedSmtcTrack {
                        canonical_title: self.canonical_title.clone(),
                        canonical_artist: self.canonical_artist.clone(),
                        canonical_album: self.canonical_album.clone(),
                        track_changed: false,
                        has_live_lyrics: true,
                        live_lyric,
                    };
                }

                // Detect a newly active live-lyric channel mid-track
                let raw_artist_explicit = looks_like_explicit_lyric(input.raw_artist);
                let subtitle_explicit = looks_like_explicit_lyric(input.subtitle);
                let album_explicit = looks_like_explicit_lyric(input.album);

                let has_explicit_non_lyric_artist = (!raw_artist_t.is_empty() && !raw_artist_explicit)
                    || (!album_artist_t.is_empty() && !looks_like_explicit_lyric(input.album_artist));
                let subtitle_is_live = subtitle_explicit
                    || if has_explicit_non_lyric_artist {
                        is_distinct_smtc_subtitle(
                            subtitle_t,
                            title_t,
                            raw_artist_t,
                            album_artist_t,
                            album_t,
                        )
                    } else {
                        !subtitle_t.is_empty()
                            && subtitle_t != self.last_raw_subtitle
                            && !self.last_raw_subtitle.is_empty()
                    };

                if subtitle_is_live {
                    self.lyric_channel = Some(SmtcLyricChannel::Subtitle);
                    if !has_explicit_non_lyric_artist
                        || looks_like_explicit_lyric(&self.canonical_artist)
                    {
                        // Previous subtitle had been borrowed as artist fallback; clear it so lyrics never pollute artist
                        self.canonical_artist = resolve_smtc_artist(
                            raw_artist_t,
                            album_artist_t,
                            "",
                            title_t,
                            album_t,
                        );
                    }
                    self.last_raw_subtitle = subtitle_t.to_string();
                    self.last_duration_secs = input.duration_secs;
                    self.last_position_secs = input.position_secs;
                    return ClassifiedSmtcTrack {
                        canonical_title: self.canonical_title.clone(),
                        canonical_artist: self.canonical_artist.clone(),
                        canonical_album: self.canonical_album.clone(),
                        track_changed: false,
                        has_live_lyrics: true,
                        live_lyric: parse_smtc_lyric_text(input.subtitle),
                    };
                }

                if raw_artist_explicit
                    || (!raw_artist_t.is_empty()
                        && !self.last_raw_artist.is_empty()
                        && raw_artist_t != self.last_raw_artist)
                {
                    self.lyric_channel = Some(SmtcLyricChannel::Artist);
                    if raw_artist_explicit {
                        self.artist_uses_explicit_prefix = true;
                    }
                    if !album_artist_t.is_empty() && !looks_like_explicit_lyric(input.album_artist) {
                        self.canonical_artist = album_artist_t.to_string();
                    } else if looks_like_explicit_lyric(&self.canonical_artist)
                        || (self.first_seen_has_timeline
                            && self.first_seen_pos_secs > 6.0
                            && !raw_artist_explicit)
                    {
                        self.canonical_artist = resolve_smtc_artist(
                            "",
                            album_artist_t,
                            subtitle_t,
                            title_t,
                            album_t,
                        );
                    }
                    self.last_raw_artist = raw_artist_t.to_string();
                    self.last_duration_secs = input.duration_secs;
                    self.last_position_secs = input.position_secs;
                    return ClassifiedSmtcTrack {
                        canonical_title: self.canonical_title.clone(),
                        canonical_artist: self.canonical_artist.clone(),
                        canonical_album: self.canonical_album.clone(),
                        track_changed: false,
                        has_live_lyrics: true,
                        live_lyric: parse_smtc_lyric_text(input.raw_artist),
                    };
                }

                if album_explicit
                    || (!album_t.is_empty()
                        && !self.last_raw_album.is_empty()
                        && album_t != self.last_raw_album)
                {
                    self.lyric_channel = Some(SmtcLyricChannel::AlbumTitle);
                    if album_explicit && looks_like_explicit_lyric(&self.canonical_album) {
                        self.canonical_album.clear();
                    }
                    self.last_raw_album = album_t.to_string();
                    self.last_duration_secs = input.duration_secs;
                    self.last_position_secs = input.position_secs;
                    return ClassifiedSmtcTrack {
                        canonical_title: self.canonical_title.clone(),
                        canonical_artist: self.canonical_artist.clone(),
                        canonical_album: self.canonical_album.clone(),
                        track_changed: false,
                        has_live_lyrics: true,
                        live_lyric: parse_smtc_lyric_text(input.album),
                    };
                }

                // Still the same track with static metadata
                if self.canonical_artist.is_empty() {
                    let resolved = resolve_smtc_artist(
                        raw_artist_t,
                        album_artist_t,
                        subtitle_t,
                        title_t,
                        album_t,
                    );
                    if !resolved.is_empty() {
                        self.canonical_artist = resolved;
                    }
                }
                self.last_raw_artist = raw_artist_t.to_string();
                self.last_raw_subtitle = subtitle_t.to_string();
                self.last_raw_album = album_t.to_string();
                self.last_duration_secs = input.duration_secs;
                self.last_position_secs = input.position_secs;
                return ClassifiedSmtcTrack {
                    canonical_title: self.canonical_title.clone(),
                    canonical_artist: self.canonical_artist.clone(),
                    canonical_album: self.canonical_album.clone(),
                    track_changed: false,
                    has_live_lyrics: false,
                    live_lyric: None,
                };
            }
        }

        // 3. Strict detection for players that push live lyrics directly into `Title`
        if same_session && self.lyric_channel.is_none() && title_t != self.canonical_title {
            let strict_title_lyric = input.has_smtc_timeline
                && self.last_duration_secs > 15.0
                && input.duration_secs > 15.0
                && (input.duration_secs - self.last_duration_secs).abs() < 0.5
                && self.last_position_secs > 2.0
                && input.position_secs >= self.last_position_secs - 0.5
                && input.position_secs <= self.last_position_secs + 10.0
                && !self.last_raw_artist.is_empty()
                && raw_artist_t == self.last_raw_artist
                && album_t == self.last_raw_album;
            if strict_title_lyric {
                self.lyric_channel = Some(SmtcLyricChannel::Title);
                self.last_duration_secs = input.duration_secs;
                self.last_position_secs = input.position_secs;
                return ClassifiedSmtcTrack {
                    canonical_title: self.canonical_title.clone(),
                    canonical_artist: self.canonical_artist.clone(),
                    canonical_album: self.canonical_album.clone(),
                    track_changed: false,
                    has_live_lyrics: true,
                    live_lyric: parse_smtc_lyric_text(input.title),
                };
            }
        }

        // 4. Genuine new track (or first track / session switch)
        let raw_artist_explicit = looks_like_explicit_lyric(input.raw_artist);
        let subtitle_explicit = looks_like_explicit_lyric(input.subtitle);
        let album_explicit = looks_like_explicit_lyric(input.album);
        let has_explicit_non_lyric_artist = (!raw_artist_t.is_empty() && !raw_artist_explicit)
            || (!album_artist_t.is_empty() && !looks_like_explicit_lyric(input.album_artist));
        let immediate_subtitle_lyric = subtitle_explicit
            || (has_explicit_non_lyric_artist
                && is_distinct_smtc_subtitle(
                    subtitle_t,
                    title_t,
                    raw_artist_t,
                    album_artist_t,
                    album_t,
                ));

        let (
            canonical_artist,
            canonical_album,
            lyric_channel,
            has_live_lyrics,
            live_lyric,
            artist_uses_explicit_prefix,
        ) = if immediate_subtitle_lyric {
            let artist = resolve_smtc_artist(raw_artist_t, album_artist_t, "", title_t, album_t);
            (
                artist,
                if album_explicit { String::new() } else { album_t.to_string() },
                Some(SmtcLyricChannel::Subtitle),
                true,
                parse_smtc_lyric_text(input.subtitle),
                false,
            )
        } else if raw_artist_explicit {
            let artist = resolve_smtc_artist("", album_artist_t, subtitle_t, title_t, album_t);
            (
                artist,
                if album_explicit { String::new() } else { album_t.to_string() },
                Some(SmtcLyricChannel::Artist),
                true,
                parse_smtc_lyric_text(input.raw_artist),
                true,
            )
        } else if album_explicit {
            let artist = resolve_smtc_artist(raw_artist_t, album_artist_t, subtitle_t, title_t, "");
            (
                artist,
                String::new(),
                Some(SmtcLyricChannel::AlbumTitle),
                true,
                parse_smtc_lyric_text(input.album),
                false,
            )
        } else {
            let artist =
                resolve_smtc_artist(raw_artist_t, album_artist_t, subtitle_t, title_t, album_t);
            (artist, album_t.to_string(), None, false, None, false)
        };

        self.active_key = input.active_key.to_string();
        self.canonical_title = title_t.to_string();
        self.canonical_artist = canonical_artist.clone();
        self.canonical_album = canonical_album;
        self.last_raw_artist = raw_artist_t.to_string();
        self.last_raw_subtitle = subtitle_t.to_string();
        self.last_raw_album = album_t.to_string();
        self.last_duration_secs = input.duration_secs;
        self.last_position_secs = input.position_secs;
        self.first_seen_pos_secs = input.position_secs;
        self.first_seen_has_timeline = input.has_smtc_timeline;
        self.artist_uses_explicit_prefix = artist_uses_explicit_prefix;
        self.lyric_channel = lyric_channel;

        ClassifiedSmtcTrack {
            canonical_title: self.canonical_title.clone(),
            canonical_artist,
            canonical_album: self.canonical_album.clone(),
            track_changed: true,
            has_live_lyrics,
            live_lyric,
        }
    }
}

fn is_same_track_continuity(
    prev_dur: f64,
    cur_dur: f64,
    prev_pos: f64,
    cur_pos: f64,
    has_timeline: bool,
) -> bool {
    if prev_dur > 1.0 && cur_dur > 1.0 && (cur_dur - prev_dur).abs() > 1.5 {
        return false;
    }
    if has_timeline && prev_pos > 8.0 && cur_pos < 2.0 {
        return false;
    }
    true
}

fn looks_like_explicit_lyric(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    if raw.contains('\n')
        || trimmed.starts_with('♪')
        || trimmed.starts_with('♫')
        || trimmed.starts_with('♬')
        || trimmed.starts_with('♩')
        || trimmed.starts_with('🎵')
        || trimmed.starts_with('🎶')
        || trimmed.starts_with('🎤')
    {
        return true;
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        if let Some(close) = rest.find(']') {
            let tag = &rest[..close];
            if !tag.is_empty()
                && tag.contains(':')
                && tag
                    .bytes()
                    .all(|b| b.is_ascii_digit() || b == b':' || b == b'.')
            {
                return true;
            }
        }
    }
    false
}

fn is_distinct_smtc_subtitle(
    subtitle: &str,
    title: &str,
    raw_artist: &str,
    album_artist: &str,
    album: &str,
) -> bool {
    let sub = subtitle.trim();
    if sub.is_empty() {
        return false;
    }
    if sub.eq_ignore_ascii_case(title.trim())
        || (!raw_artist.trim().is_empty() && sub.eq_ignore_ascii_case(raw_artist.trim()))
        || (!album_artist.trim().is_empty() && sub.eq_ignore_ascii_case(album_artist.trim()))
        || (!album.trim().is_empty() && sub.eq_ignore_ascii_case(album.trim()))
    {
        return false;
    }
    if !raw_artist.trim().is_empty() && !album.trim().is_empty() {
        let ar_al = format!("{} - {}", raw_artist.trim(), album.trim());
        let al_ar = format!("{} - {}", album.trim(), raw_artist.trim());
        if sub.eq_ignore_ascii_case(&ar_al) || sub.eq_ignore_ascii_case(&al_ar) {
            return false;
        }
    }
    if !title.trim().is_empty() && !raw_artist.trim().is_empty() {
        let ti_ar = format!("{} - {}", title.trim(), raw_artist.trim());
        let ar_ti = format!("{} - {}", raw_artist.trim(), title.trim());
        if sub.eq_ignore_ascii_case(&ti_ar) || sub.eq_ignore_ascii_case(&ar_ti) {
            return false;
        }
    }
    true
}

fn is_same_as_canonical_meta(value: &str, title: &str, artist: &str, album: &str) -> bool {
    let v = value.trim();
    if v.is_empty() {
        return true;
    }
    v.eq_ignore_ascii_case(title.trim())
        || (!artist.trim().is_empty() && v.eq_ignore_ascii_case(artist.trim()))
        || (!album.trim().is_empty() && v.eq_ignore_ascii_case(album.trim()))
}

fn smtc_snapshot_changed(a: &SmtcSnapshot, b: &SmtcSnapshot) -> bool {
    let thumb_eq = match (&a.thumbnail, &b.thumbnail) {
        (Some(x), Some(y)) => Arc::ptr_eq(x, y),
        (None, None) => true,
        _ => false,
    };
    !(a.active == b.active
        && a.is_playing == b.is_playing
        && a.has_smtc_timeline == b.has_smtc_timeline
        && a.track_revision == b.track_revision
        && a.session_index == b.session_index
        && a.session_count == b.session_count
        && a.session_switch_seq == b.session_switch_seq
        && a.updated_at == b.updated_at
        && (a.duration_secs - b.duration_secs).abs() < 1e-3
        && (a.position_secs - b.position_secs).abs() < 1e-3
        && (a.playback_rate - b.playback_rate).abs() < 1e-3
        && a.title == b.title
        && a.artist == b.artist
        && a.source_id == b.source_id
        && a.has_live_lyrics == b.has_live_lyrics
        && a.live_lyric == b.live_lyric
        && thumb_eq)
}

fn sync_session_order(order: &mut Vec<String>, active_keys: &[String]) {
    order.retain(|k| active_keys.iter().any(|a| a == k));
    for k in active_keys {
        if !order.iter().any(|existing| existing == k) {
            order.push(k.clone());
        }
    }
}

fn step_session_index(keys: &[String], current_key: Option<&str>, delta: i32) -> Option<usize> {
    if keys.len() < 2 {
        return None;
    }
    let cur = current_key
        .and_then(|ck| keys.iter().position(|k| k == ck))
        .unwrap_or(0) as isize;
    let step = if delta >= 0 { 1isize } else { -1isize };
    let len = keys.len() as isize;
    Some((cur + step).rem_euclid(len) as usize)
}

unsafe fn collect_ordered_sessions(
    mgr: &GlobalSystemMediaTransportControlsSessionManager,
    session_order: &mut Vec<String>,
) -> Vec<(String, GlobalSystemMediaTransportControlsSession)> {
    let mut raw: Vec<(String, GlobalSystemMediaTransportControlsSession)> = Vec::new();
    let mut occ_counts: HashMap<String, usize> = HashMap::new();

    if let Ok(sessions) = mgr.GetSessions() {
        let count = sessions.Size().unwrap_or(0);
        for i in 0..count {
            if let Ok(s) = sessions.GetAt(i) {
                let aumid = s
                    .SourceAppUserModelId()
                    .map(|id| id.to_string_lossy())
                    .unwrap_or_default();
                if aumid.trim().is_empty() {
                    continue;
                }
                let occ = occ_counts.entry(aumid.clone()).or_insert(0);
                *occ += 1;
                let key = format!("{aumid}#{}", *occ);
                raw.push((key, s));
            }
        }
    }

    let active_keys: Vec<String> = raw.iter().map(|(k, _)| k.clone()).collect();
    sync_session_order(session_order, &active_keys);

    raw.sort_by_key(|(k, _)| {
        session_order
            .iter()
            .position(|o| o == k)
            .unwrap_or(usize::MAX)
    });
    raw
}

unsafe fn pick_active_session(
    mgr: &GlobalSystemMediaTransportControlsSessionManager,
    sessions: &[(String, GlobalSystemMediaTransportControlsSession)],
    pinned_key: &mut Option<String>,
) -> Option<(usize, String, GlobalSystemMediaTransportControlsSession)> {
    if sessions.is_empty() {
        *pinned_key = None;
        return None;
    }

    if let Some(ref pk) = *pinned_key {
        if let Some((idx, (k, s))) = sessions.iter().enumerate().find(|(_, (k, _))| k == pk) {
            return Some((idx, k.clone(), s.clone()));
        }
        *pinned_key = None;
    }

    for (idx, (k, s)) in sessions.iter().enumerate() {
        if let Ok(info) = s.GetPlaybackInfo() {
            if let Ok(status) = info.PlaybackStatus() {
                if status == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing {
                    return Some((idx, k.clone(), s.clone()));
                }
            }
        }
    }

    if let Ok(cur) = mgr.GetCurrentSession() {
        let cur_aumid = cur
            .SourceAppUserModelId()
            .map(|id| id.to_string_lossy())
            .unwrap_or_default();
        if !cur_aumid.is_empty() {
            let prefix = format!("{cur_aumid}#");
            if let Some((idx, (k, s))) = sessions
                .iter()
                .enumerate()
                .find(|(_, (k, _))| k.starts_with(&prefix))
            {
                return Some((idx, k.clone(), s.clone()));
            }
        }
    }

    let (k, s) = &sessions[0];
    Some((0, k.clone(), s.clone()))
}

pub fn resolve_smtc_artist(
    artist: &str,
    album_artist: &str,
    subtitle: &str,
    title: &str,
    album: &str,
) -> String {
    let a = artist.trim();
    if !a.is_empty() && !looks_like_explicit_lyric(artist) {
        return a.to_string();
    }
    let aa = album_artist.trim();
    if !aa.is_empty() && !looks_like_explicit_lyric(album_artist) {
        return aa.to_string();
    }
    let sub = subtitle.trim();
    let t = title.trim();
    let al = album.trim();
    if !sub.is_empty()
        && !looks_like_explicit_lyric(subtitle)
        && !sub.eq_ignore_ascii_case(t)
        && (al.is_empty() || !sub.eq_ignore_ascii_case(al))
    {
        return sub.to_string();
    }
    String::new()
}

fn friendly_aumid(aumid: &str) -> String {
    let lower = aumid.to_ascii_lowercase();
    if lower.contains("furina-ncm") || lower.contains("furinancm") {
        "FurinaNCM".to_string()
    } else if lower.contains("cloudmusic") {
        "网易云音乐".to_string()
    } else if lower.contains("kugou") || lower.contains("kgmusic") {
        "酷狗音乐".to_string()
    } else if lower.contains("qqmusic") {
        "QQ音乐".to_string()
    } else if lower.contains("kwmusic") || lower.contains("kuwo") {
        "酷我音乐".to_string()
    } else if lower.contains("yesplaymusic") {
        "YesPlayMusic".to_string()
    } else if lower.contains("lx-music") {
        "LX Music".to_string()
    } else if lower.contains("echo") {
        "Echo".to_string()
    } else if lower.contains("spotify") {
        "Spotify".to_string()
    } else if lower.contains("applemusic") || lower.contains("appleinc.applemusic") {
        "Apple Music".to_string()
    } else if lower.contains("msedge") {
        "Edge".to_string()
    } else if lower.contains("chrome") {
        "Chrome".to_string()
    } else if lower.contains("firefox") {
        "Firefox".to_string()
    } else if lower.contains("potplayer") {
        "PotPlayer".to_string()
    } else if lower.contains("foobar") {
        "Foobar2000".to_string()
    } else if lower.contains("bilibili") {
        "哔哩哔哩".to_string()
    } else if lower.contains("vlc") {
        "VLC".to_string()
    } else {
        let clean = aumid
            .split('!')
            .next()
            .unwrap_or(aumid)
            .split('\\')
            .last()
            .unwrap_or(aumid)
            .trim_end_matches(".exe");
        if clean.is_empty() {
            "媒体播放".to_string()
        } else {
            clean.to_string()
        }
    }
}

fn hash_bytes_fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn thumbnail_poll_interval(
    since_track_change: Duration,
    has_thumb: bool,
    matches_prev_track: bool,
) -> Duration {
    if (!has_thumb || matches_prev_track) && since_track_change < Duration::from_secs(15) {
        Duration::from_millis(250)
    } else if since_track_change < Duration::from_secs(6) {
        Duration::from_millis(600)
    } else {
        Duration::from_millis(2500)
    }
}

unsafe fn read_thumbnail_bytes(
    tref: &windows::Storage::Streams::IRandomAccessStreamReference,
) -> Option<Vec<u8>> {
    let stream = tref.OpenReadAsync().ok()?.get().ok()?;
    let size = stream.Size().ok()? as u32;
    if size == 0 || size > 4 * 1024 * 1024 {
        return None;
    }

    let buffer = Buffer::Create(size).ok()?;
    let read_buf = stream
        .ReadAsync(&buffer, size, InputStreamOptions::None)
        .ok()?
        .get()
        .ok()?;
    let len = read_buf.Length().ok()? as usize;
    if len == 0 {
        return None;
    }

    let reader = DataReader::FromBuffer(&read_buf).ok()?;
    let mut bytes = vec![0u8; len];
    reader.ReadBytes(&mut bytes).ok()?;
    Some(bytes)
}

unsafe fn decode_thumbnail_bytes(
    wic: Option<&IWICImagingFactory>,
    bytes: &[u8],
) -> Option<IconBitmap> {
    let wic = wic?;
    if bytes.is_empty() {
        return None;
    }

    // Feed raw encoded image bytes into an in-memory COM IStream for WIC decoding
    let com_stream = CreateStreamOnHGlobal(HGLOBAL::default(), true).ok()?;
    let mut written = 0u32;
    let hr = com_stream.Write(bytes.as_ptr() as *const _, bytes.len() as u32, Some(&mut written));
    if hr.is_err() || written == 0 {
        return None;
    }
    let _ = com_stream.Seek(0, windows::Win32::System::Com::STREAM_SEEK_SET, None);

    let decoder = wic
        .CreateDecoderFromStream(
            &com_stream,
            std::ptr::null(),
            windows::Win32::Graphics::Imaging::WICDecodeMetadataCacheOnDemand,
        )
        .ok()?;
    let frame = decoder.GetFrame(0).ok()?;

    let mut orig_w = 0u32;
    let mut orig_h = 0u32;
    frame.GetSize(&mut orig_w, &mut orig_h).ok()?;
    if orig_w == 0 || orig_h == 0 {
        return None;
    }

    let target_size = 64u32;
    let scaler = wic.CreateBitmapScaler().ok()?;
    scaler
        .Initialize(
            &frame,
            target_size,
            target_size,
            WICBitmapInterpolationModeFant,
        )
        .ok()?;

    let converter = wic.CreateFormatConverter().ok()?;
    converter
        .Initialize(
            &scaler.cast::<windows::Win32::Graphics::Imaging::IWICBitmapSource>().ok()?,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )
        .ok()?;

    let stride = target_size * 4;
    let mut pixels = vec![0u8; (stride * target_size) as usize];
    converter
        .CopyPixels(std::ptr::null(), stride, &mut pixels)
        .ok()?;

    Some(IconBitmap {
        width: target_size,
        height: target_size,
        pixels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_session_order_preserves_existing_order_and_prunes_closed() {
        let mut order = vec![
            "cloudmusic.exe#1".to_string(),
            "Chrome#1".to_string(),
            "kugou.exe#1".to_string(),
        ];
        let active = vec![
            "Edge#1".to_string(),
            "kugou.exe#1".to_string(),
            "cloudmusic.exe#1".to_string(),
        ];
        sync_session_order(&mut order, &active);
        assert_eq!(
            order,
            vec!["cloudmusic.exe#1", "kugou.exe#1", "Edge#1"]
        );
    }

    #[test]
    fn step_session_index_wraps_forward_and_backward() {
        let keys = vec![
            "cloudmusic.exe#1".to_string(),
            "Chrome#1".to_string(),
            "kugou.exe#1".to_string(),
        ];
        assert_eq!(step_session_index(&keys, Some("cloudmusic.exe#1"), 1), Some(1));
        assert_eq!(step_session_index(&keys, Some("kugou.exe#1"), 1), Some(0));
        assert_eq!(step_session_index(&keys, Some("cloudmusic.exe#1"), -1), Some(2));
        assert_eq!(step_session_index(&keys[..1], Some("cloudmusic.exe#1"), 1), None);
    }

    #[test]
    fn thumbnail_hash_distinguishes_different_covers() {
        let a = hash_bytes_fnv1a(b"cover_bytes_track_a");
        let b = hash_bytes_fnv1a(b"cover_bytes_track_b");
        assert_ne!(a, 0);
        assert_ne!(a, b);
        assert_eq!(a, hash_bytes_fnv1a(b"cover_bytes_track_a"));
    }

    #[test]
    fn thumbnail_poll_interval_retries_quickly_when_cover_stale_or_missing() {
        assert_eq!(
            thumbnail_poll_interval(Duration::from_secs(1), false, false),
            Duration::from_millis(250)
        );
        assert_eq!(
            thumbnail_poll_interval(Duration::from_secs(2), true, true),
            Duration::from_millis(250)
        );
        assert_eq!(
            thumbnail_poll_interval(Duration::from_secs(3), true, false),
            Duration::from_millis(600)
        );
        assert_eq!(
            thumbnail_poll_interval(Duration::from_secs(20), true, false),
            Duration::from_millis(2500)
        );
    }

    #[test]
    fn resolve_smtc_artist_falls_back_to_album_artist_and_subtitle() {
        assert_eq!(
            resolve_smtc_artist("  shameless. / Viznode ", "Other", "Sub", "windflower", "windflower"),
            "shameless. / Viznode"
        );
        assert_eq!(
            resolve_smtc_artist("", "HOYO-MiX", "Sub", "Title", "Album"),
            "HOYO-MiX"
        );
        assert_eq!(
            resolve_smtc_artist("  ", "", "Guiano / 理芽", "舞", "Album"),
            "Guiano / 理芽"
        );
        assert_eq!(
            resolve_smtc_artist("", "", "windflower", "windflower", "windflower"),
            ""
        );
    }

    #[test]
    fn classifier_extracts_subtitle_live_lyrics_without_churning_track_identity() {
        let mut cls = SmtcTrackClassifier::default();
        let c1 = cls.classify(SmtcTrackInput {
            active_key: "lx-music#1",
            title: "夜に駆ける",
            raw_artist: "YOASOBI",
            album_artist: "",
            subtitle: "沈むように溶けてゆくように\n仿佛要沉沦融化一般",
            album: "THE BOOK",
            has_smtc_timeline: true,
            duration_secs: 261.0,
            position_secs: 5.0,
        });
        assert!(c1.track_changed);
        assert!(c1.has_live_lyrics);
        assert_eq!(c1.canonical_title, "夜に駆ける");
        assert_eq!(c1.canonical_artist, "YOASOBI");
        assert_eq!(
            c1.live_lyric.as_ref().map(|l| l.text.as_str()),
            Some("沈むように溶けてゆくように")
        );
        assert_eq!(
            c1.live_lyric.as_ref().and_then(|l| l.translation.as_deref()),
            Some("仿佛要沉沦融化一般")
        );

        // Next line updates smoothly without triggering track_changed
        let c2 = cls.classify(SmtcTrackInput {
            active_key: "lx-music#1",
            title: "夜に駆ける",
            raw_artist: "YOASOBI",
            album_artist: "",
            subtitle: "二人だけの空が広がる夜に",
            album: "THE BOOK",
            has_smtc_timeline: true,
            duration_secs: 261.0,
            position_secs: 9.0,
        });
        assert!(!c2.track_changed);
        assert!(c2.has_live_lyrics);
        assert_eq!(
            c2.live_lyric.as_ref().map(|l| l.text.as_str()),
            Some("二人だけの空が広がる夜に")
        );

        // Interlude clears subtitle -> keeps has_live_lyrics=true so external lyrics cannot fight!
        let c3 = cls.classify(SmtcTrackInput {
            active_key: "lx-music#1",
            title: "夜に駆ける",
            raw_artist: "YOASOBI",
            album_artist: "",
            subtitle: "",
            album: "THE BOOK",
            has_smtc_timeline: true,
            duration_secs: 261.0,
            position_secs: 15.0,
        });
        assert!(!c3.track_changed);
        assert!(c3.has_live_lyrics);
        assert!(c3.live_lyric.is_none());

        // Switching to a new song without subtitle resets has_live_lyrics
        let c4 = cls.classify(SmtcTrackInput {
            active_key: "lx-music#1",
            title: "群青",
            raw_artist: "YOASOBI",
            album_artist: "",
            subtitle: "",
            album: "THE BOOK",
            has_smtc_timeline: true,
            duration_secs: 248.0,
            position_secs: 0.5,
        });
        assert!(c4.track_changed);
        assert!(!c4.has_live_lyrics);
        assert!(c4.live_lyric.is_none());
    }

    #[test]
    fn classifier_detects_artist_live_lyrics_and_preserves_canonical_artist() {
        let mut cls = SmtcTrackClassifier::default();
        let c1 = cls.classify(SmtcTrackInput {
            active_key: "cloudmusic#1",
            title: "Lemon",
            raw_artist: "米津玄師",
            album_artist: "",
            subtitle: "",
            album: "Lemon",
            has_smtc_timeline: true,
            duration_secs: 255.0,
            position_secs: 1.0,
        });
        assert!(c1.track_changed);
        assert!(!c1.has_live_lyrics);
        assert_eq!(c1.canonical_artist, "米津玄師");

        // Plugin replaces Artist field mid-song with live lyric line
        let c2 = cls.classify(SmtcTrackInput {
            active_key: "cloudmusic#1",
            title: "Lemon",
            raw_artist: "夢ならばどれほどよかったでしょう",
            album_artist: "",
            subtitle: "",
            album: "Lemon",
            has_smtc_timeline: true,
            duration_secs: 255.0,
            position_secs: 6.0,
        });
        assert!(!c2.track_changed);
        assert!(c2.has_live_lyrics);
        assert_eq!(c2.canonical_artist, "米津玄師");
        assert_eq!(
            c2.live_lyric.as_ref().map(|l| l.text.as_str()),
            Some("夢ならばどれほどよかったでしょう")
        );

        // Interlude restores original artist name -> treated as gap, not displayed as lyric
        let c3 = cls.classify(SmtcTrackInput {
            active_key: "cloudmusic#1",
            title: "Lemon",
            raw_artist: "米津玄師",
            album_artist: "",
            subtitle: "",
            album: "Lemon",
            has_smtc_timeline: true,
            duration_secs: 255.0,
            position_secs: 12.0,
        });
        assert!(!c3.track_changed);
        assert!(c3.has_live_lyrics);
        assert!(c3.live_lyric.is_none());
    }

    #[test]
    fn classifier_distinguishes_title_live_lyrics_from_next_track_on_same_album() {
        let mut cls = SmtcTrackClassifier::default();
        let _ = cls.classify(SmtcTrackInput {
            active_key: "player#1",
            title: "Track One",
            raw_artist: "Artist A",
            album_artist: "",
            subtitle: "",
            album: "Album X",
            has_smtc_timeline: true,
            duration_secs: 200.0,
            position_secs: 10.0,
        });

        // Continuous timeline (10s -> 13s) with identical duration/artist/album => Title carries live lyrics
        let live = cls.classify(SmtcTrackInput {
            active_key: "player#1",
            title: "First lyric line pushed into title",
            raw_artist: "Artist A",
            album_artist: "",
            subtitle: "",
            album: "Album X",
            has_smtc_timeline: true,
            duration_secs: 200.0,
            position_secs: 13.0,
        });
        assert!(!live.track_changed);
        assert!(live.has_live_lyrics);
        assert_eq!(live.canonical_title, "Track One");
        assert_eq!(
            live.live_lyric.as_ref().map(|l| l.text.as_str()),
            Some("First lyric line pushed into title")
        );

        // Next song on same album resets position to 0.2s and changes duration => genuine track switch!
        let next = cls.classify(SmtcTrackInput {
            active_key: "player#1",
            title: "Track Two",
            raw_artist: "Artist A",
            album_artist: "",
            subtitle: "",
            album: "Album X",
            has_smtc_timeline: true,
            duration_secs: 215.0,
            position_secs: 0.2,
        });
        assert!(next.track_changed);
        assert!(!next.has_live_lyrics);
        assert_eq!(next.canonical_title, "Track Two");
    }

    #[test]
    fn classifier_isolates_immediate_note_prefixed_artist_lyrics_and_never_leaks_into_artist() {
        // Reproduces players like furina-ncm that push `♪ <lyric>` directly into SMTC Artist from frame 1
        let mut cls = SmtcTrackClassifier::default();
        let c1 = cls.classify(SmtcTrackInput {
            active_key: "furina-ncm#1",
            title: "春風 (feat. nakotanmaru)",
            raw_artist: "♪ 春は続いてく",
            album_artist: "",
            subtitle: "",
            album: "",
            has_smtc_timeline: true,
            duration_secs: 210.0,
            position_secs: 24.0,
        });
        assert!(c1.track_changed);
        assert!(c1.has_live_lyrics);
        assert_eq!(c1.canonical_title, "春風 (feat. nakotanmaru)");
        assert_eq!(
            c1.canonical_artist, "",
            "lyric line must never leak into taskbar artist/subtitle slot"
        );
        assert_eq!(
            c1.live_lyric.as_ref().map(|l| l.text.as_str()),
            Some("春は続いてく")
        );

        // Interlude restores real artist without ♪ prefix -> learned cleanly as canonical_artist, not shown as lyric
        let c2 = cls.classify(SmtcTrackInput {
            active_key: "furina-ncm#1",
            title: "春風 (feat. nakotanmaru)",
            raw_artist: "nakotanmaru",
            album_artist: "",
            subtitle: "",
            album: "",
            has_smtc_timeline: true,
            duration_secs: 210.0,
            position_secs: 30.0,
        });
        assert!(!c2.track_changed);
        assert!(c2.has_live_lyrics);
        assert_eq!(c2.canonical_artist, "nakotanmaru");
        assert!(c2.live_lyric.is_none());

        // Next lyric line with ♪ prefix updates live_lyric while preserving canonical_artist
        let c3 = cls.classify(SmtcTrackInput {
            active_key: "furina-ncm#1",
            title: "春風 (feat. nakotanmaru)",
            raw_artist: "♪ 桜舞う坂道で",
            album_artist: "",
            subtitle: "",
            album: "",
            has_smtc_timeline: true,
            duration_secs: 210.0,
            position_secs: 35.0,
        });
        assert!(!c3.track_changed);
        assert!(c3.has_live_lyrics);
        assert_eq!(c3.canonical_artist, "nakotanmaru");
        assert_eq!(
            c3.live_lyric.as_ref().map(|l| l.text.as_str()),
            Some("桜舞う坂道で")
        );
    }
}
