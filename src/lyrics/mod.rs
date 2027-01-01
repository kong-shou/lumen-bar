pub mod native_feed;

pub use native_feed::spawn_native_lyric_pipe_server;

use crate::i18n::{tr, ResolvedLang};
use flate2::read::ZlibDecoder;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};
use windows::core::PCWSTR;
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE,
};

const KRC_KEY: [u8; 16] = [
    64, 71, 97, 119, 94, 50, 116, 71, 81, 54, 49, 45, 206, 210, 110, 105,
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LyricWord {
    pub start_secs: f64,
    pub end_secs: f64,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ruby: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub romaji: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LyricLine {
    pub time_secs: f64,
    pub text: String,
    pub translation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ruby: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub romaji: Option<String>,
    #[serde(default)]
    pub words: Vec<LyricWord>,
}

#[derive(Debug, Clone)]
pub struct ActiveLyric {
    pub text: String,
    pub translation: Option<String>,
    pub ruby: Option<String>,
    pub romaji: Option<String>,
    pub progress: f32,
    pub karaoke_char_progress: f32,
    pub line_index: usize,
}

pub const SMTC_LYRIC_SOURCE_NAME: &str = "SMTC 自动歌词";
pub const NATIVE_APP_LYRIC_SOURCE_NAME: &str = "自有软件";

/// Strict lyric source priority tiers (higher discriminant wins).
/// Reserved highest priority for our own companion software, followed by SMTC auto-lyrics,
/// and finally local/online fetched lyric providers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LyricSourceTier {
    ExternalFetched = 100,
    SmtcLive = 200,
    NativeApp = 300,
}

/// Real-time single-line lyric payload pushed by SMTC or our own companion software.
#[derive(Debug, Clone, PartialEq)]
pub struct LiveLyricLine {
    pub text: String,
    pub translation: Option<String>,
    pub ruby: Option<String>,
    pub romaji: Option<String>,
    pub progress: Option<f32>,
    pub karaoke_progress: Option<f32>,
}

/// Reserved highest-priority lyric feed slot for direct integration with our own software.
/// Supports full timed YRC/TTML/LRC lyric sheets (`lines`) + millisecond playback clock anchors
/// or live pushed lines (`live_line`), with automatic TTL expiration and broken-pipe cleanup.
#[derive(Debug, Clone)]
pub struct NativeAppLyricFeed {
    pub active: bool,
    /// Optional exact track key binding; when empty, matches via (`app_id`/`source_name`, `title`).
    pub track_key: String,
    pub source_name: String,
    pub app_id: String,
    pub track_id: String,
    pub title: String,
    pub artist: String,
    pub lyric_format: String,
    pub has_lyrics: bool,
    pub instrumental: bool,
    pub lines: Vec<LyricLine>,
    pub live_line: Option<LiveLyricLine>,
    pub has_clock: bool,
    pub anchor_pos_secs: f64,
    pub anchor_instant: Instant,
    pub duration_secs: f64,
    pub is_playing: bool,
    pub playback_rate: f64,
    pub conn_id: u64,
    pub updated_at: Instant,
    pub ttl: Duration,
}

impl Default for NativeAppLyricFeed {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            active: false,
            track_key: String::new(),
            source_name: NATIVE_APP_LYRIC_SOURCE_NAME.to_string(),
            app_id: String::new(),
            track_id: String::new(),
            title: String::new(),
            artist: String::new(),
            lyric_format: String::new(),
            has_lyrics: false,
            instrumental: false,
            lines: Vec::new(),
            live_line: None,
            has_clock: false,
            anchor_pos_secs: 0.0,
            anchor_instant: now,
            duration_secs: 0.0,
            is_playing: false,
            playback_rate: 1.0,
            conn_id: 0,
            updated_at: now,
            ttl: Duration::from_secs(15),
        }
    }
}

impl NativeAppLyricFeed {
    pub fn is_alive(&self, now: Instant) -> bool {
        self.active && now.saturating_duration_since(self.updated_at) <= self.ttl
    }

    pub fn clear_if_owner(&mut self, conn_id: u64) {
        if self.conn_id == 0 || self.conn_id == conn_id {
            self.active = false;
            self.has_clock = false;
            self.lines.clear();
            self.live_line = None;
            self.track_id.clear();
            self.title.clear();
            self.artist.clear();
            self.lyric_format.clear();
            self.has_lyrics = false;
            self.instrumental = false;
        }
    }

    pub fn display_source_name(&self) -> String {
        let base = self.source_name.trim();
        let base = if base.is_empty() {
            NATIVE_APP_LYRIC_SOURCE_NAME
        } else {
            base
        };
        if self.instrumental && self.lines.is_empty() {
            return format!("{base} · 纯音乐");
        }
        if !self.lines.is_empty() {
            match self.lyric_format.as_str() {
                "yrc" => return format!("{base} · YRC"),
                "ttml" => return format!("{base} · TTML"),
                "lrc" => return format!("{base} · LRC"),
                _ => {}
            }
        }
        base.to_string()
    }

    pub fn current_position_secs(&self, now: Instant) -> Option<f64> {
        if !self.is_alive(now) || !self.has_clock {
            return None;
        }
        let rate = self.playback_rate.clamp(0.25, 4.0);
        let elapsed = if self.is_playing {
            now.saturating_duration_since(self.anchor_instant)
                .as_secs_f64()
                * rate
        } else {
            0.0
        };
        let pos = self.anchor_pos_secs + elapsed;
        Some(if self.duration_secs > 0.5 {
            pos.clamp(0.0, self.duration_secs)
        } else {
            pos.max(0.0)
        })
    }

    pub fn matches_track(&self, track_key: &str, now: Instant) -> bool {
        if !self.is_alive(now) || track_key.is_empty() {
            return false;
        }
        if !self.track_key.is_empty() {
            return self.track_key == track_key;
        }
        if !self.title.is_empty() {
            let mut parts = track_key.split("||");
            let smtc_source_id = parts.next().unwrap_or("");
            let smtc_title = parts.next().unwrap_or("");
            let smtc_artist = parts.next().unwrap_or("");
            if !native_titles_match(&self.title, smtc_title) {
                return false;
            }
            if native_feed::native_app_matches_source(
                &self.app_id,
                &self.source_name,
                smtc_source_id,
            ) {
                return true;
            }
            // Fallback for Windows Start-Menu shortcut autogenerated AUMIDs when both title & artist match.
            return native_feed::is_autogenerated_aumid(smtc_source_id)
                && !self.artist.is_empty()
                && !smtc_artist.is_empty()
                && artist_matches(&self.artist, smtc_artist);
        }
        true
    }
}

fn native_titles_match(native_title: &str, smtc_title: &str) -> bool {
    let a = native_title.trim();
    let b = smtc_title.trim();
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a.eq_ignore_ascii_case(b) {
        return true;
    }
    let sa = strip_title_decorations(a);
    let sb = strip_title_decorations(b);
    !sa.is_empty() && sa.eq_ignore_ascii_case(&sb)
}

pub type SharedNativeLyrics = Arc<Mutex<NativeAppLyricFeed>>;

pub fn create_native_lyrics_slot() -> SharedNativeLyrics {
    Arc::new(Mutex::new(NativeAppLyricFeed::default()))
}

#[derive(Debug, Clone)]
pub struct ResolvedLyric {
    pub active: Option<ActiveLyric>,
    #[allow(dead_code)]
    pub tier: Option<LyricSourceTier>,
    pub source_name: String,
    pub instrumental: bool,
}

/// Parses raw live lyric text pushed through SMTC (supporting single-line and `\n`-delimited bilingual lines).
/// Returns `None` for empty strings or pure decorative/interlude placeholders (e.g., `"♪"`, `"..."`).
pub fn parse_smtc_lyric_text(raw: &str) -> Option<LiveLyricLine> {
    let cleaned_lines: Vec<String> = raw
        .replace('\r', "")
        .split('\n')
        .map(|part| {
            let trimmed = part
                .trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}' || c == '\u{200b}');
            let without_ts = strip_leading_lrc_timestamps(trimmed);
            without_ts
                .trim_matches(|c: char| {
                    c.is_whitespace()
                        || matches!(c, '♪' | '♫' | '♬' | '♩' | '🎵' | '🎶' | '🎤')
                })
                .to_string()
        })
        .filter(|s| !is_empty_or_placeholder_lyric(s))
        .collect();

    let first = cleaned_lines.first()?.clone();
    let second = cleaned_lines
        .get(1)
        .filter(|s| *s != &first)
        .cloned();

    Some(LiveLyricLine {
        text: first,
        translation: second,
        ruby: None,
        romaji: None,
        progress: None,
        karaoke_progress: None,
    })
}

fn strip_leading_lrc_timestamps(mut s: &str) -> &str {
    loop {
        let t = s.trim_start();
        let Some(rest) = t.strip_prefix('[') else {
            return t;
        };
        let Some(close) = rest.find(']') else {
            return t;
        };
        let tag = &rest[..close];
        let is_ts = !tag.is_empty()
            && tag.contains(':')
            && tag
                .bytes()
                .all(|b| b.is_ascii_digit() || b == b':' || b == b'.');
        if is_ts {
            s = &rest[close + 1..];
        } else {
            return t;
        }
    }
}

fn is_empty_or_placeholder_lyric(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return true;
    }
    t.chars().all(|c| {
        c.is_whitespace()
            || matches!(
                c,
                '.' | '·'
                    | '•'
                    | '…'
                    | '-'
                    | '—'
                    | '–'
                    | '~'
                    | '～'
                    | '_'
                    | '='
                    | '/'
                    | '|'
                    | '♪'
                    | '♫'
                    | '♬'
                    | '♩'
                    | '🎵'
                    | '🎶'
                    | '🎤'
            )
    })
}

/// Per-track sticky-ownership priority arbiter that eliminates competing/flickering lyrics.
/// Enforces `NativeApp > SmtcLive > ExternalFetched` in Auto mode (`manual_candidate_index == 0`):
/// once a higher-priority source takes ownership of a track, lower-priority sources can never
/// steal the display back (even during instrumental interludes when live text is temporarily empty).
#[derive(Debug, Default)]
pub struct LyricSourceArbiter {
    track_key: String,
    locked_tier: Option<LyricSourceTier>,
    active_source_name: String,
    live_line_seq: usize,
    last_live_signature: Option<(LyricSourceTier, String, Option<String>)>,
    live_line_elapsed_secs: f32,
    live_line_last_tick: Option<Instant>,
}

impl LyricSourceArbiter {
    pub fn reset(&mut self) {
        self.track_key.clear();
        self.locked_tier = None;
        self.active_source_name.clear();
        self.live_line_seq = 0;
        self.last_live_signature = None;
        self.live_line_elapsed_secs = 0.0;
        self.live_line_last_tick = None;
    }

    pub fn active_source_name(&self) -> &str {
        &self.active_source_name
    }

    #[allow(dead_code)]
    pub fn locked_tier(&self) -> Option<LyricSourceTier> {
        self.locked_tier
    }

    fn reset_live_timing(&mut self) {
        self.last_live_signature = None;
        self.live_line_elapsed_secs = 0.0;
        self.live_line_last_tick = None;
    }

    fn build_live_active(
        &mut self,
        tier: LyricSourceTier,
        live: &LiveLyricLine,
        is_playing: bool,
        now: Instant,
    ) -> ActiveLyric {
        let changed = match &self.last_live_signature {
            Some((prev_tier, prev_text, prev_trans)) => {
                *prev_tier != tier
                    || *prev_text != live.text
                    || *prev_trans != live.translation
            }
            None => true,
        };
        if changed {
            self.live_line_seq = self.live_line_seq.wrapping_add(1);
            self.live_line_elapsed_secs = 0.0;
            self.live_line_last_tick = Some(now);
            self.last_live_signature = Some((tier, live.text.clone(), live.translation.clone()));
        } else {
            if is_playing {
                if let Some(prev) = self.live_line_last_tick {
                    let dt = now.saturating_duration_since(prev).as_secs_f32().min(0.25);
                    self.live_line_elapsed_secs += dt;
                }
            }
            self.live_line_last_tick = Some(now);
        }

        let est_dur = (live.text.chars().count() as f32 * 0.18).clamp(2.4, 6.0);
        let fallback_prog = (self.live_line_elapsed_secs / est_dur).clamp(0.08, 1.0);
        let progress = live.progress.unwrap_or(fallback_prog).clamp(0.0, 1.0);
        let karaoke_char_progress = live
            .karaoke_progress
            .or(live.progress)
            .unwrap_or(fallback_prog)
            .clamp(0.0, 1.0);

        ActiveLyric {
            text: live.text.clone(),
            translation: live.translation.clone(),
            ruby: live.ruby.clone(),
            romaji: live.romaji.clone(),
            progress,
            karaoke_char_progress,
            line_index: self.live_line_seq,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn resolve(
        &mut self,
        track_key: &str,
        manual_candidate_index: usize,
        native_feed: Option<&NativeAppLyricFeed>,
        smtc_has_live_lyrics: bool,
        smtc_live_lyric: Option<&LiveLyricLine>,
        external_active: Option<ActiveLyric>,
        external_source_name: &str,
        pos_secs: f64,
        is_playing: bool,
        now: Instant,
    ) -> ResolvedLyric {
        if self.track_key != track_key {
            self.reset();
            self.track_key = track_key.to_string();
        }
        if track_key.is_empty() {
            return ResolvedLyric {
                active: None,
                tier: None,
                source_name: String::new(),
                instrumental: false,
            };
        }

        // Explicit manual source override via "Reload / Alt" (slots 1..4)
        if manual_candidate_index > 0 {
            self.reset_live_timing();
            self.active_source_name = external_source_name.to_string();
            let instrumental =
                external_active.is_none() && external_source_name.contains("纯音乐");
            return ResolvedLyric {
                active: external_active,
                tier: Some(LyricSourceTier::ExternalFetched),
                source_name: external_source_name.to_string(),
                instrumental,
            };
        }

        // Tier 1 (Highest): Own companion software direct feed
        if let Some(nf) = native_feed.filter(|nf| nf.matches_track(track_key, now)) {
            self.locked_tier = Some(LyricSourceTier::NativeApp);
            let source_name = nf.display_source_name();
            self.active_source_name = source_name.clone();
            let active = if !nf.lines.is_empty() {
                self.reset_live_timing();
                find_active_lyric(&nf.lines, pos_secs)
            } else if let Some(ref live) = nf.live_line {
                Some(self.build_live_active(LyricSourceTier::NativeApp, live, is_playing, now))
            } else {
                self.reset_live_timing();
                None
            };
            let instrumental = nf.instrumental && active.is_none();
            return ResolvedLyric {
                active,
                tier: Some(LyricSourceTier::NativeApp),
                source_name,
                instrumental,
            };
        } else if self.locked_tier == Some(LyricSourceTier::NativeApp) {
            // Native app disconnected or expired -> cleanly release lock so SMTC/External can take over
            self.locked_tier = None;
            self.reset_live_timing();
        }

        // Tier 2: SMTC auto-lyrics (strictly higher than local/online fetched sources)
        if smtc_has_live_lyrics || smtc_live_lyric.is_some() {
            self.locked_tier = Some(LyricSourceTier::SmtcLive);
        }
        if self.locked_tier == Some(LyricSourceTier::SmtcLive) {
            self.active_source_name = SMTC_LYRIC_SOURCE_NAME.to_string();
            let active = if let Some(live) = smtc_live_lyric {
                Some(self.build_live_active(LyricSourceTier::SmtcLive, live, is_playing, now))
            } else {
                self.reset_live_timing();
                None
            };
            return ResolvedLyric {
                active,
                tier: Some(LyricSourceTier::SmtcLive),
                source_name: SMTC_LYRIC_SOURCE_NAME.to_string(),
                instrumental: false,
            };
        }

        // Tier 3: Local/online fetched lyrics (fallback only when no higher-priority source owns the track)
        self.reset_live_timing();
        let instrumental = external_active.is_none() && external_source_name.contains("纯音乐");
        if external_active.is_some() || !external_source_name.is_empty() {
            self.locked_tier = Some(LyricSourceTier::ExternalFetched);
            self.active_source_name = external_source_name.to_string();
        }
        let has_external = external_active.is_some() || instrumental;
        ResolvedLyric {
            active: external_active,
            tier: has_external.then_some(LyricSourceTier::ExternalFetched),
            source_name: external_source_name.to_string(),
            instrumental,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct LyricsState {
    pub track_key: String,
    pub lines: Vec<LyricLine>,
    pub resolved_duration_secs: Option<f64>,
    pub resolved_artist: Option<String>,
    pub source_name: String,
    pub request_seq: u64,
    pub loaded: bool,
}

#[derive(Debug, Clone)]
pub struct LyricQuery {
    pub track_key: String,
    pub source_id: String,
    pub source_app: String,
    pub title: String,
    pub artist: String,
    pub duration_secs: f64,
    pub force_refresh: bool,
    pub candidate_index: usize,
    pub request_seq: u64,
}

const LYRICS_CACHE_VERSION: u8 = 3;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct CachedLyrics {
    lines: Vec<LyricLine>,
    duration_secs: Option<f64>,
    artist: Option<String>,
    #[serde(default)]
    source_name: String,
    #[serde(default)]
    cache_version: u8,
}

#[derive(Debug, Clone)]
struct QueueTrackEntry {
    id: u64,
    name: String,
    artists: Vec<String>,
    duration_secs: f64,
}

struct PlayingListCache {
    modified: Option<SystemTime>,
    entries: Vec<QueueTrackEntry>,
}

pub type SharedLyrics = Arc<Mutex<LyricsState>>;

pub fn spawn_lyrics_service() -> (SharedLyrics, Sender<LyricQuery>) {
    let shared = Arc::new(Mutex::new(LyricsState::default()));
    let shared_bg = Arc::clone(&shared);
    let (tx, rx) = mpsc::channel::<LyricQuery>();

    thread::Builder::new()
        .name("lumen-lyrics-fetcher".to_string())
        .spawn(move || {
            let mut last_requested_key = String::new();
            let mut queue_cache = PlayingListCache {
                modified: None,
                entries: Vec::new(),
            };
            while let Ok(mut req) = rx.recv() {
                while let Ok(newer) = rx.try_recv() {
                    req = newer;
                }
                if req.title.trim().is_empty()
                    || (!req.force_refresh && req.track_key == last_requested_key)
                {
                    continue;
                }
                last_requested_key = req.track_key.clone();

                *shared_bg.lock() = LyricsState {
                    track_key: req.track_key.clone(),
                    lines: Vec::new(),
                    resolved_duration_secs: None,
                    resolved_artist: None,
                    source_name: String::new(),
                    request_seq: req.request_seq,
                    loaded: false,
                };

                let mut result = fetch_or_load_lyrics(&req, &mut queue_cache);

                // If Kugou is still downloading the .krc for a brand-new track, retry once shortly
                if result.lines.is_empty() && !req.force_refresh && is_kugou_source(&req) {
                    match rx.recv_timeout(Duration::from_millis(1500)) {
                        Ok(newer) => {
                            if (newer.force_refresh || newer.track_key != req.track_key)
                                && !newer.title.trim().is_empty()
                            {
                                req = newer;
                                last_requested_key = req.track_key.clone();
                                *shared_bg.lock() = LyricsState {
                                    track_key: req.track_key.clone(),
                                    lines: Vec::new(),
                                    resolved_duration_secs: None,
                                    resolved_artist: None,
                                    source_name: String::new(),
                                    request_seq: req.request_seq,
                                    loaded: false,
                                };
                                result = fetch_or_load_lyrics(&req, &mut queue_cache);
                            }
                        }
                        Err(RecvTimeoutError::Timeout) => {
                            result = fetch_or_load_lyrics(&req, &mut queue_cache);
                        }
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                }

                let mut guard = shared_bg.lock();
                if guard.track_key == req.track_key {
                    guard.lines = result.lines;
                    guard.resolved_duration_secs = result.duration_secs;
                    guard.resolved_artist = result.artist;
                    guard.source_name = result.source_name;
                    guard.request_seq = req.request_seq;
                    guard.loaded = true;
                }
            }
        })
        .ok();

    (shared, tx)
}

pub fn format_single_line_lyric(
    text: &str,
    translation: Option<&str>,
    show_translation: bool,
) -> String {
    if show_translation {
        if let Some(tr) = translation {
            let tr_trim = tr.trim();
            if !tr_trim.is_empty() && tr_trim != text.trim() {
                return format!("{}  ·  {}", text.trim(), tr_trim);
            }
        }
    }
    text.trim().to_string()
}

pub fn format_inline_lyric(
    text: &str,
    phonetic: Option<&str>,
    translation: Option<&str>,
    show_translation: bool,
) -> String {
    let base = text.trim();
    let ph = phonetic
        .map(str::trim)
        .filter(|p| !p.is_empty() && *p != base);
    let tr = if show_translation {
        translation
            .map(str::trim)
            .filter(|t| !t.is_empty() && *t != base)
    } else {
        None
    };
    match (ph, tr) {
        (Some(p), Some(t)) => format!("{base} ({p})  ·  {t}"),
        (Some(p), None) => format!("{base}  ·  {p}"),
        (None, Some(t)) => format!("{base}  ·  {t}"),
        (None, None) => base.to_string(),
    }
}

fn cache_path_for(track_key: &str) -> Option<PathBuf> {
    let appdata = std::env::var("APPDATA").ok()?;
    let versioned_key = format!("v4||{track_key}");
    let hash = fnv1a_64(versioned_key.as_bytes());
    Some(
        PathBuf::from(appdata)
            .join("LumenBar")
            .join("lyrics_cache")
            .join(format!("{hash:016x}.json")),
    )
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn is_kugou_source(req: &LyricQuery) -> bool {
    let id = req.source_id.to_ascii_lowercase();
    let app = req.source_app.to_ascii_lowercase();
    id.contains("kugou") || id.contains("kgmusic") || app.contains("kugou") || req.source_app.contains("酷狗")
}

fn is_netease_source(req: &LyricQuery) -> bool {
    let id = req.source_id.to_ascii_lowercase();
    let app = req.source_app.to_ascii_lowercase();
    id.contains("cloudmusic") || app.contains("cloudmusic") || req.source_app.contains("网易云")
}

fn merge_resolved_duration(
    authoritative: Option<f64>,
    metadata_dur: Option<f64>,
    lyric_dur: Option<f64>,
) -> Option<f64> {
    authoritative
        .filter(|&d| d > 1.0)
        .or_else(|| metadata_dur.filter(|&d| d > 1.0))
        .or_else(|| lyric_dur.filter(|&d| d > 1.0))
}

fn fetch_or_load_lyrics(req: &LyricQuery, queue_cache: &mut PlayingListCache) -> CachedLyrics {
    let (parsed_title, inferred_artist) = split_artist_title(&req.title, &req.artist);
    let netease_queue_match = if is_netease_source(req) {
        lookup_netease_playing_list_id(&parsed_title, &inferred_artist, req.duration_secs, queue_cache)
    } else {
        None
    };
    let authoritative_duration = if req.duration_secs > 1.0 {
        Some(req.duration_secs)
    } else {
        netease_queue_match.and_then(|(_, d)| (d > 5.0).then_some(d))
    };

    // 1. Check LumenBar disk cache unless manual reload / candidate switch requested
    if !req.force_refresh && req.candidate_index == 0 {
        if let Some(path) = cache_path_for(&req.track_key) {
            if let Ok(raw) = fs::read_to_string(&path) {
                if let Ok(mut cached) = serde_json::from_str::<CachedLyrics>(&raw) {
                    if cached.cache_version >= LYRICS_CACHE_VERSION && !cached.lines.is_empty() {
                        if let Some(auth_dur) = authoritative_duration {
                            let mismatch = cached
                                .duration_secs
                                .is_none_or(|cd| (cd - auth_dur).abs() > 2.0);
                            if mismatch {
                                cached.duration_secs = Some(auth_dur);
                                if let Ok(json) = serde_json::to_string(&cached) {
                                    let _ = fs::write(&path, json);
                                }
                            }
                        }
                        return cached;
                    }
                }
            }
        }
    }

    let mut metadata_duration: Option<f64> = None;
    let mut resolved_artist = if !inferred_artist.is_empty() {
        Some(inferred_artist.clone())
    } else {
        None
    };

    let mut result = CachedLyrics::default();

    // 2. Player-specific fast & exact paths (when candidate_index == 0)
    if req.candidate_index == 0 {
        if is_kugou_source(req) {
            if let Some(local_krc) = find_kugou_local_krc(&parsed_title, &inferred_artist, None) {
                result = local_krc;
            }
            if result.lines.is_empty()
                || result.duration_secs.is_none()
                || resolved_artist.is_none()
            {
                if let Some((kg_hash, kg_singer, kg_dur)) =
                    search_kugou_metadata(&parsed_title, &inferred_artist)
                {
                    if kg_dur > 5.0 {
                        metadata_duration = Some(kg_dur);
                    }
                    if !kg_singer.is_empty() && resolved_artist.is_none() {
                        resolved_artist = Some(kg_singer);
                    }
                    if result.lines.is_empty() {
                        if let Some(local_by_hash) =
                            find_kugou_local_krc(&parsed_title, &inferred_artist, Some(&kg_hash))
                        {
                            result = local_by_hash;
                        }
                    }
                    if result.lines.is_empty() {
                        let effective_artist = resolved_artist.as_deref().unwrap_or(&inferred_artist);
                        let effective_dur = authoritative_duration
                            .or(metadata_duration)
                            .unwrap_or(req.duration_secs);
                        let kg_online = fetch_kugou_lyrics_online(
                            &parsed_title,
                            effective_artist,
                            effective_dur,
                            Some(&kg_hash),
                            0,
                        );
                        if !kg_online.lines.is_empty() {
                            result = kg_online;
                        }
                    }
                }
            }
        } else if is_netease_source(req) {
            if let Some((exact_id, exact_dur)) = netease_queue_match {
                match fetch_netease_lyric_outcome_by_id(exact_id) {
                    NeteaseLyricOutcome::Found(lines) => {
                        result.lines = lines;
                        result.duration_secs =
                            authoritative_duration.or((exact_dur > 5.0).then_some(exact_dur));
                        result.artist = resolved_artist.clone();
                        result.source_name = "网易云本地/精准匹配".to_string();
                    }
                    NeteaseLyricOutcome::Instrumental => {
                        result.duration_secs =
                            authoritative_duration.or((exact_dur > 5.0).then_some(exact_dur));
                        result.artist = resolved_artist.clone();
                        result.source_name = "网易云纯音乐".to_string();
                    }
                    NeteaseLyricOutcome::Empty => {}
                }
            }
        }
    }

    // 3. Universal multi-provider online API lookup & candidate rotation
    let skip_universal_instrumental =
        req.candidate_index == 0 && result.source_name == "网易云纯音乐";
    if result.lines.is_empty() && !skip_universal_instrumental {
        let effective_artist = resolved_artist.as_deref().unwrap_or(&inferred_artist);
        let effective_dur = authoritative_duration
            .or(metadata_duration)
            .unwrap_or(req.duration_secs);
        result = fetch_universal_online_lyrics(
            &parsed_title,
            effective_artist,
            effective_dur,
            !is_kugou_source(req) || req.candidate_index > 0,
            req.candidate_index,
        );
    }

    result.duration_secs =
        merge_resolved_duration(authoritative_duration, metadata_duration, result.duration_secs);
    if result.artist.is_none() {
        result.artist = resolved_artist;
    }
    result.cache_version = LYRICS_CACHE_VERSION;

    if !result.lines.is_empty() {
        if let Some(path) = cache_path_for(&req.track_key) {
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if let Ok(json) = serde_json::to_string(&result) {
                let _ = fs::write(path, json);
            }
        }
    }

    result
}

fn fetch_universal_online_lyrics(
    title: &str,
    artist: &str,
    duration_secs: f64,
    try_kugou_api: bool,
    candidate_index: usize,
) -> CachedLyrics {
    let base_title = strip_title_decorations(title);
    let mut title_variants = vec![clean_song_title(title)];
    if !base_title.is_empty() && !title_variants.contains(&base_title) {
        title_variants.push(base_title);
    }

    let slot = candidate_index % LYRIC_SOURCE_SLOTS;
    let providers: [u8; 4] = match slot {
        1 => [1, 2, 3, 0],
        2 => [2, 3, 0, 1],
        3 => [3, 0, 1, 2],
        _ => [0, 1, 2, 3],
    };
    let netease_pick = 0;
    let kugou_pick = 0;

    for p in providers {
        match p {
            0 => {
                for tv in &title_variants {
                    let ne = fetch_netease_lyrics_online(tv, artist, duration_secs, netease_pick);
                    if !ne.lines.is_empty() {
                        return ne;
                    }
                }
                if netease_pick > 0 {
                    for tv in &title_variants {
                        let ne = fetch_netease_lyrics_online(tv, artist, duration_secs, 0);
                        if !ne.lines.is_empty() {
                            return ne;
                        }
                    }
                }
            }
            1 if try_kugou_api => {
                for tv in &title_variants {
                    let kg = fetch_kugou_lyrics_online(tv, artist, duration_secs, None, kugou_pick);
                    if !kg.lines.is_empty() {
                        return kg;
                    }
                }
            }
            2 => {
                for tv in &title_variants {
                    let lrcapi = fetch_lrcapi_lyrics(tv, artist);
                    if !lrcapi.lines.is_empty() {
                        return lrcapi;
                    }
                }
            }
            3 => {
                for tv in &title_variants {
                    let lrclib = fetch_lrclib_lyrics(tv, artist, duration_secs);
                    if !lrclib.lines.is_empty() {
                        return lrclib;
                    }
                }
            }
            _ => {}
        }
    }

    CachedLyrics::default()
}

// ---------------------------------------------------------------------------
// Kugou local .krc decryption & word-level parsing
// ---------------------------------------------------------------------------

pub fn decrypt_krc(raw: &[u8]) -> Option<String> {
    if raw.len() <= 4 || &raw[..4] != b"krc1" {
        return None;
    }
    let mut xored = Vec::with_capacity(raw.len() - 4);
    for (i, &b) in raw[4..].iter().enumerate() {
        xored.push(b ^ KRC_KEY[i % KRC_KEY.len()]);
    }
    let mut decoder = ZlibDecoder::new(&xored[..]);
    let mut inflated = Vec::new();
    decoder.read_to_end(&mut inflated).ok()?;
    let text = String::from_utf8(inflated).ok()?;
    Some(text.trim_start_matches('\u{feff}').to_string())
}

fn base64_decode(input: &str) -> Option<Vec<u8>> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' | b'-' => Some(62),
            b'/' | b'_' => Some(63),
            _ => None,
        }
    }
    let cleaned: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if cleaned.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(cleaned.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u8;
    for &b in &cleaned {
        if b == b'=' {
            break;
        }
        let v = val(b)?;
        buf = (buf << 6) | (v as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Some(out)
}

fn parse_krc_words_and_clean(body: &str, line_start_secs: f64) -> (String, Vec<LyricWord>) {
    let mut clean = String::with_capacity(body.len());
    let mut words = Vec::new();
    let mut rest = body;

    while let Some(lt) = rest.find('<') {
        let prefix = &rest[..lt];
        if !prefix.is_empty() && !words.is_empty() {
            if let Some(last) = words.last_mut() {
                let lw: &mut LyricWord = last;
                lw.text.push_str(prefix);
            }
            clean.push_str(prefix);
        }
        let after_lt = &rest[lt + 1..];
        let Some(gt) = after_lt.find('>') else {
            break;
        };
        let tag = &after_lt[..gt];
        rest = &after_lt[gt + 1..];

        let next_lt = rest.find('<').unwrap_or(rest.len());
        let seg_text = &rest[..next_lt];
        rest = &rest[next_lt..];

        clean.push_str(seg_text);

        let mut parts = tag.split(',');
        if let (Some(off_s), Some(dur_s)) = (parts.next(), parts.next()) {
            if let (Ok(off_ms), Ok(dur_ms)) = (
                off_s.trim().parse::<i64>(),
                dur_s.trim().parse::<i64>(),
            ) {
                if !seg_text.is_empty() {
                    let start_secs = (line_start_secs + (off_ms as f64 / 1000.0)).max(0.0);
                    let end_secs = start_secs + (dur_ms.max(20) as f64 / 1000.0);
                    words.push(LyricWord {
                        start_secs,
                        end_secs,
                        text: seg_text.to_string(),
                        ruby: None,
                        romaji: None,
                    });
                }
            }
        }
    }

    if !rest.is_empty() {
        clean.push_str(rest);
        if words.is_empty() {
            // Line had no <...> tags at all
        } else if let Some(last) = words.last_mut() {
            last.text.push_str(rest);
        }
    }

    (clean.trim().to_string(), words)
}

pub fn parse_krc(text: &str) -> (Vec<LyricLine>, Option<f64>, Option<String>) {
    let mut ar_header: Option<String> = None;
    let mut total_ms: i64 = 0;
    let mut offset_ms: i64 = 0;
    let mut manual_offset_ms: i64 = 0;
    let mut trans_lines: Vec<Option<String>> = Vec::new();
    let mut timed_rows: Vec<(i64, i64, String)> = Vec::new();

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if !line.starts_with('[') {
            continue;
        }
        let Some(close_idx) = line.find(']') else {
            continue;
        };
        let tag = &line[1..close_idx];
        let body = &line[close_idx + 1..];

        if let Some((start_s, dur_s)) = tag.split_once(',') {
            if let (Ok(start_ms), Ok(dur_ms)) = (
                start_s.trim().parse::<i64>(),
                dur_s.trim().parse::<i64>(),
            ) {
                timed_rows.push((start_ms, dur_ms.max(0), body.to_string()));
                continue;
            }
        }

        if let Some(val) = tag.strip_prefix("ar:") {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                ar_header = Some(trimmed.to_string());
            }
        } else if let Some(val) = tag.strip_prefix("total:") {
            if let Ok(v) = val.trim().parse::<i64>() {
                total_ms = v;
            }
        } else if let Some(val) = tag.strip_prefix("offset:") {
            if let Ok(v) = val.trim().parse::<i64>() {
                offset_ms = v;
            }
        } else if let Some(val) = tag.strip_prefix("manualoffset:") {
            if let Ok(v) = val.trim().parse::<i64>() {
                manual_offset_ms = v;
            }
        } else if let Some(b64) = tag.strip_prefix("language:") {
            if let Some(decoded) = base64_decode(b64.trim()) {
                if let Ok(v) = serde_json::from_slice::<Value>(&decoded) {
                    if let Some(arr) = v["content"].as_array() {
                        for entry in arr {
                            if entry["type"].as_i64() == Some(1) {
                                if let Some(lc) = entry["lyricContent"].as_array() {
                                    trans_lines = lc
                                        .iter()
                                        .map(|row| {
                                            row.as_array().and_then(|parts| {
                                                let joined: String = parts
                                                    .iter()
                                                    .filter_map(|p| p.as_str())
                                                    .collect::<Vec<_>>()
                                                    .join(" ");
                                                let t = joined.trim().to_string();
                                                if t.is_empty() { None } else { Some(t) }
                                            })
                                        })
                                        .collect();
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    let total_offset_ms = offset_ms + manual_offset_ms;
    let mut lines = Vec::with_capacity(timed_rows.len());

    for (idx, (start_ms, _dur_ms, raw_body)) in timed_rows.into_iter().enumerate() {
        let time_secs = ((start_ms + total_offset_ms).max(0) as f64) / 1000.0;
        let (clean_text, words) = parse_krc_words_and_clean(&raw_body, time_secs);
        if clean_text.is_empty() {
            continue;
        }
        let translation = if is_credit_line(&clean_text) {
            None
        } else {
            trans_lines.get(idx).and_then(|t| t.clone())
        };
        lines.push(LyricLine {
            time_secs,
            text: clean_text,
            translation,
            ruby: None,
            romaji: None,
            words,
        });
    }

    lines.sort_by(|a, b| {
        a.time_secs
            .partial_cmp(&b.time_secs)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    // Only trust an explicit [total:...] header; never infer song duration from the
    // last credit/lyric timestamp, which causes short/instrumental tracks to finish early.
    let duration_secs = if total_ms > 5000 {
        Some(total_ms as f64 / 1000.0)
    } else {
        None
    };

    (lines, duration_secs, ar_header)
}

fn collect_kugou_lyric_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut push_unique = |p: PathBuf| {
        if p.is_dir() && !dirs.iter().any(|d| d == &p) {
            dirs.push(p);
        }
    };

    if let Ok(appdata) = std::env::var("APPDATA") {
        let kg_dir = PathBuf::from(&appdata).join("KuGou8");
        let ini_path = kg_dir.join("KuGou.ini");
        if let Ok(ini) = fs::read_to_string(&ini_path) {
            for line in ini.lines() {
                let trimmed = line.trim();
                if let Some(rest) = trimmed.strip_prefix("DownloadPath=") {
                    let base = PathBuf::from(rest.trim());
                    push_unique(base.join("Lyric"));
                }
            }
        }
        push_unique(kg_dir.join("Lyric"));
    }

    if let Ok(profile) = std::env::var("USERPROFILE") {
        push_unique(PathBuf::from(profile).join("Documents").join("KuGou").join("Lyric"));
    }
    for root in ["C:\\KuGou", "D:\\KuGou", "E:\\KuGou", "F:\\KuGou"] {
        push_unique(PathBuf::from(root).join("Lyric"));
    }
    dirs
}

fn find_kugou_local_krc(
    title: &str,
    artist: &str,
    target_hash: Option<&str>,
) -> Option<CachedLyrics> {
    let full_norm = normalize_match_str(title);
    let base_title = strip_title_decorations(title);
    let base_norm = normalize_match_str(&base_title);
    let has_artist = !artist.trim().is_empty();

    if let (Some(hash), Ok(local)) = (target_hash, std::env::var("LOCALAPPDATA")) {
        let temp_krc = PathBuf::from(&local).join("Temp").join(format!("{hash}.krc"));
        if let Some(parsed) = try_parse_krc_file(&temp_krc, None) {
            let ar_ok = !has_artist
                || parsed
                    .artist
                    .as_deref()
                    .is_none_or(|pa| pa.trim().is_empty() || artist_matches(artist, pa));
            if ar_ok {
                return Some(parsed);
            }
        }
    }

    let mut best: Option<(f64, SystemTime, PathBuf, Option<String>)> = None;
    for dir in collect_kugou_lyric_dirs() {
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.filter_map(|e| e.ok()) {
            let path = entry.path();
            let is_krc = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("krc"))
                .unwrap_or(false);
            if !is_krc {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };

            let mut score = 0.0f64;
            let mut file_artist: Option<String> = None;

            if let Some(h) = target_hash {
                if !h.is_empty() && stem.to_ascii_lowercase().contains(&h.to_ascii_lowercase()) {
                    score += 140.0;
                }
            }

            let stem_clean = strip_krc_filename_suffix(stem);
            if let Some((f_ar, f_ti)) = stem_clean.split_once(" - ") {
                let fa = f_ar.trim();
                if !fa.is_empty() {
                    file_artist = Some(fa.to_string());
                }
                let f_ti_norm = normalize_match_str(f_ti);
                let f_ti_base = normalize_match_str(&strip_title_decorations(f_ti));
                if !full_norm.is_empty() && f_ti_norm == full_norm {
                    score += 100.0;
                } else if !base_norm.is_empty()
                    && (f_ti_base == base_norm
                        || f_ti_norm.contains(&base_norm)
                        || base_norm.contains(&f_ti_base))
                {
                    score += 65.0;
                }

                if score > 0.0 && has_artist && !fa.is_empty() {
                    if artist_matches(artist, fa) {
                        score += 45.0;
                    } else {
                        continue;
                    }
                }
            } else {
                let s_norm = normalize_match_str(stem_clean);
                if !base_norm.is_empty() && s_norm.contains(&base_norm) {
                    score += 55.0;
                }
            }

            if score >= 60.0 {
                let mtime = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                let replace = match &best {
                    None => true,
                    Some((bs, bm, _, _)) => score > *bs || (score == *bs && mtime > *bm),
                };
                if replace {
                    best = Some((score, mtime, path, file_artist));
                }
            }
        }
    }

    if let Some((_, _, path, file_artist)) = best {
        if let Some(parsed) = try_parse_krc_file(&path, file_artist) {
            return Some(parsed);
        }
    }

    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let temp_dir = PathBuf::from(local).join("Temp");
        if let Ok(rd) = fs::read_dir(&temp_dir) {
            let mut recent: Vec<(SystemTime, PathBuf)> = rd
                .filter_map(|e| e.ok())
                .filter_map(|e| {
                    let p = e.path();
                    let is_krc = p
                        .extension()
                        .and_then(|x| x.to_str())
                        .map(|x| x.eq_ignore_ascii_case("krc"))
                        .unwrap_or(false);
                    if !is_krc {
                        return None;
                    }
                    let mtime = e
                        .metadata()
                        .and_then(|m| m.modified())
                        .unwrap_or(SystemTime::UNIX_EPOCH);
                    Some((mtime, p))
                })
                .collect();
            recent.sort_by(|a, b| b.0.cmp(&a.0));
            for (_, path) in recent.into_iter().take(25) {
                let Ok(bytes) = fs::read(&path) else {
                    continue;
                };
                let Some(text) = decrypt_krc(&bytes) else {
                    continue;
                };
                let ti = extract_krc_header(&text, "ti:").unwrap_or_default();
                let ti_norm = normalize_match_str(&ti);
                let ti_base = normalize_match_str(&strip_title_decorations(&ti));
                let matched = (!full_norm.is_empty() && ti_norm == full_norm)
                    || (!base_norm.is_empty()
                        && !ti_base.is_empty()
                        && (ti_base == base_norm
                            || ti_norm.contains(&base_norm)
                            || base_norm.contains(&ti_base)));
                let ar = extract_krc_header(&text, "ar:").unwrap_or_default();
                let ar_ok = !has_artist || ar.trim().is_empty() || artist_matches(artist, &ar);
                if matched && ar_ok {
                    let (lines, duration_secs, header_ar) = parse_krc(&text);
                    if !lines.is_empty() {
                        return Some(CachedLyrics {
                            lines,
                            duration_secs,
                            artist: header_ar,
                            source_name: "酷狗本地 KRC".to_string(),
                            cache_version: LYRICS_CACHE_VERSION,
                        });
                    }
                }
            }
        }
    }

    None
}

fn strip_krc_filename_suffix(stem: &str) -> &str {
    let mut s = stem;
    for _ in 0..3 {
        if let Some((left, right)) = s.rsplit_once('-') {
            if !right.is_empty() && right.chars().all(|c| c.is_ascii_hexdigit()) {
                s = left;
                continue;
            }
        }
        break;
    }
    s
}

fn extract_krc_header(text: &str, prefix: &str) -> Option<String> {
    for line in text.lines().take(16) {
        let trimmed = line.trim();
        if let Some(inner) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            if let Some(val) = inner.strip_prefix(prefix) {
                return Some(val.trim().to_string());
            }
        }
    }
    None
}

fn try_parse_krc_file(path: &Path, fallback_artist: Option<String>) -> Option<CachedLyrics> {
    let bytes = fs::read(path).ok()?;
    let text = decrypt_krc(&bytes)?;
    let (lines, duration_secs, header_artist) = parse_krc(&text);
    if lines.is_empty() {
        return None;
    }
    Some(CachedLyrics {
        lines,
        duration_secs,
        artist: header_artist.or(fallback_artist),
        source_name: "酷狗本地 KRC".to_string(),
        cache_version: LYRICS_CACHE_VERSION,
    })
}

// ---------------------------------------------------------------------------
// Kugou metadata & online APIs
// ---------------------------------------------------------------------------

fn search_kugou_metadata(title: &str, artist: &str) -> Option<(String, String, f64)> {
    let base_title = strip_title_decorations(title);
    let mut queries = vec![if artist.trim().is_empty() {
        clean_song_title(title)
    } else {
        format!("{} {}", clean_song_title(title), artist.trim())
    }];
    if !base_title.is_empty() && base_title != clean_song_title(title) {
        queries.push(if artist.trim().is_empty() {
            base_title.clone()
        } else {
            format!("{base_title} {}", artist.trim())
        });
    }

    let target_full = normalize_match_str(title);
    let target_base = normalize_match_str(&base_title);
    let target_artist = normalize_match_str(artist);

    for q in queries {
        let path = format!(
            "/api/v3/search/song?keyword={}&page=1&pagesize=5",
            url_encode(&q)
        );
        let Some(resp) = winhttp_request_timeout(
            "msearchcdn.kugou.com",
            80,
            false,
            "GET",
            &path,
            "User-Agent: Mozilla/5.0\r\n",
            None,
            2800,
        ) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(&resp) else {
            continue;
        };
        let Some(items) = val["data"]["info"].as_array() else {
            continue;
        };

        let mut best: Option<(f64, String, String, f64)> = None;
        for item in items {
            let hash = item["hash"].as_str().unwrap_or("").trim();
            if hash.is_empty() {
                continue;
            }
            let song_name = item["songname"].as_str().unwrap_or("");
            let singer = item["singername"].as_str().unwrap_or("").trim();
            let dur = item["duration"].as_f64().unwrap_or(0.0);

            let sn_norm = normalize_match_str(song_name);
            let sn_base = normalize_match_str(&strip_title_decorations(song_name));
            let mut score = if !target_full.is_empty() && sn_norm == target_full {
                80.0
            } else if !target_base.is_empty()
                && !sn_base.is_empty()
                && (sn_base == target_base
                    || sn_norm.contains(&target_base)
                    || target_base.contains(&sn_base))
            {
                55.0
            } else {
                0.0
            };
            if score == 0.0 {
                continue;
            }
            if !target_artist.is_empty() && !singer.is_empty() {
                if artist_matches(artist, singer) {
                    score += 40.0;
                } else {
                    continue;
                }
            }
            if best.as_ref().is_none_or(|(bs, _, _, _)| score > *bs) {
                best = Some((score, hash.to_string(), singer.to_string(), dur));
            }
        }

        if let Some((_, hash, singer, dur)) = best {
            return Some((hash, singer, dur));
        }
    }
    None
}

fn fetch_kugou_lyrics_online(
    title: &str,
    artist: &str,
    duration_secs: f64,
    hash: Option<&str>,
    candidate_pick: usize,
) -> CachedLyrics {
    let keyword = if artist.trim().is_empty() {
        clean_song_title(title)
    } else {
        format!("{} - {}", artist.trim(), clean_song_title(title))
    };
    let dur_ms = (duration_secs.max(0.0) * 1000.0) as u64;
    let search_path = match hash {
        Some(h) if !h.is_empty() => format!(
            "/search?ver=1&man=yes&client=pc&hash={}&keyword={}&duration={}",
            url_encode(h),
            url_encode(&keyword),
            dur_ms
        ),
        _ => format!(
            "/search?ver=1&man=yes&client=pc&keyword={}&duration={}",
            url_encode(&keyword),
            dur_ms
        ),
    };

    let Some(search_json) = winhttp_request_timeout(
        "lyrics.kugou.com",
        80,
        false,
        "GET",
        &search_path,
        "User-Agent: Mozilla/5.0\r\n",
        None,
        2200,
    ) else {
        return CachedLyrics::default();
    };
    let Ok(val) = serde_json::from_str::<Value>(&search_json) else {
        return CachedLyrics::default();
    };
    let Some(cands) = val["candidates"].as_array() else {
        return CachedLyrics::default();
    };
    if cands.is_empty() {
        return CachedLyrics::default();
    }

    let target_title_norm = normalize_match_str(&clean_song_title(title));
    let target_base_norm = normalize_match_str(&strip_title_decorations(title));
    let has_hash = hash.is_some_and(|h| !h.is_empty());
    let has_artist = !artist.trim().is_empty();

    let mut ranked: Vec<(f64, &Value)> = Vec::new();
    for cand in cands {
        let id = cand["id"].as_str().unwrap_or("");
        let accesskey = cand["accesskey"].as_str().unwrap_or("");
        if id.is_empty() || accesskey.is_empty() {
            continue;
        }
        let cand_song = cand["song"].as_str().unwrap_or("").trim();
        let cand_singer = cand["singer"].as_str().unwrap_or("").trim();
        let mut score = 50.0f64;

        if !cand_song.is_empty() && !has_hash {
            let cs_norm = normalize_match_str(cand_song);
            let cs_base = normalize_match_str(&strip_title_decorations(cand_song));
            if !target_title_norm.is_empty() && cs_norm == target_title_norm {
                score += 40.0;
            } else if !target_base_norm.is_empty()
                && !cs_base.is_empty()
                && (cs_base == target_base_norm
                    || cs_norm.contains(&target_base_norm)
                    || target_base_norm.contains(&cs_base))
            {
                score += 20.0;
            } else {
                continue;
            }
        }

        if has_artist && !cand_singer.is_empty() {
            if artist_matches(artist, cand_singer) {
                score += 45.0;
            } else {
                continue;
            }
        }

        let cdur = cand["duration"]
            .as_f64()
            .filter(|&ms| ms > 5000.0)
            .map(|ms| ms / 1000.0);
        if duration_secs > 5.0 {
            if let Some(d) = cdur {
                let diff = (d - duration_secs).abs();
                if diff <= 3.5 {
                    score += 25.0 - diff * 3.0;
                } else {
                    score -= diff.min(25.0);
                }
            }
        }
        ranked.push((score, cand));
    }
    ranked.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    if ranked.is_empty() {
        return CachedLyrics::default();
    }

    for (_, top) in ranked.iter().skip(candidate_pick.min(ranked.len() - 1)) {
        let cand_dur = top["duration"]
            .as_f64()
            .filter(|&ms| ms > 5000.0)
            .map(|ms| ms / 1000.0);
        let id = top["id"].as_str().unwrap_or("");
        let accesskey = top["accesskey"].as_str().unwrap_or("");
        if id.is_empty() || accesskey.is_empty() {
            continue;
        }

        let dl_path = format!(
            "/download?ver=1&client=pc&id={}&accesskey={}&fmt=krc&charset=utf8",
            url_encode(id),
            url_encode(accesskey)
        );
        let Some(dl_json) = winhttp_request_timeout(
            "lyrics.kugou.com",
            80,
            false,
            "GET",
            &dl_path,
            "User-Agent: Mozilla/5.0\r\n",
            None,
            2200,
        ) else {
            continue;
        };
        let Ok(dl_val) = serde_json::from_str::<Value>(&dl_json) else {
            continue;
        };
        let Some(content_b64) = dl_val["content"].as_str() else {
            continue;
        };
        let Some(raw_bytes) = base64_decode(content_b64) else {
            continue;
        };
        let Some(krc_text) = decrypt_krc(&raw_bytes) else {
            continue;
        };
        let (lines, dur, ar) = parse_krc(&krc_text);
        if lines.is_empty() {
            continue;
        }
        if has_artist
            && ar
                .as_deref()
                .is_some_and(|a| !a.trim().is_empty() && !artist_matches(artist, a))
        {
            continue;
        }
        return CachedLyrics {
            lines,
            duration_secs: dur.or(cand_dur),
            artist: ar,
            source_name: "酷狗在线 KRC".to_string(),
            cache_version: LYRICS_CACHE_VERSION,
        };
    }
    CachedLyrics::default()
}

// ---------------------------------------------------------------------------
// NetEase local queue, YRC word-level & online lookup
// ---------------------------------------------------------------------------

fn lookup_netease_playing_list_id(
    title: &str,
    artist: &str,
    duration_secs: f64,
    cache: &mut PlayingListCache,
) -> Option<(u64, f64)> {
    let local = std::env::var("LOCALAPPDATA").ok()?;
    let base = PathBuf::from(local)
        .join("NetEase")
        .join("CloudMusic")
        .join("webdata")
        .join("file");

    let primary = base.join("playingList");
    let path = if primary.exists() {
        primary
    } else {
        base.join("lastTimePlayingList")
    };

    let mtime = fs::metadata(&path).and_then(|m| m.modified()).ok();
    if cache.modified != mtime || cache.entries.is_empty() {
        if let Ok(raw) = fs::read_to_string(&path) {
            let entries = parse_playing_list_entries(&raw);
            if !entries.is_empty() {
                cache.entries = entries;
                cache.modified = mtime;
            }
        }
    }

    match_queue_entries(&cache.entries, title, artist, duration_secs)
}

fn parse_playing_list_entries(raw: &str) -> Vec<QueueTrackEntry> {
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    let Some(list) = val["list"].as_array() else {
        return Vec::new();
    };
    let mut entries = Vec::with_capacity(list.len());
    for item in list {
        let track = &item["track"];
        let id = track["id"]
            .as_u64()
            .or_else(|| track["id"].as_str().and_then(|s| s.parse::<u64>().ok()))
            .or_else(|| item["id"].as_u64())
            .or_else(|| item["id"].as_str().and_then(|s| s.parse::<u64>().ok()));
        let Some(id) = id else {
            continue;
        };
        let name = track["name"].as_str().unwrap_or("").trim().to_string();
        if name.is_empty() {
            continue;
        }
        let duration_secs = track["duration"].as_f64().unwrap_or(0.0) / 1000.0;
        let artists = track["artists"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|a| a["name"].as_str().map(|s| s.trim().to_string()))
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        entries.push(QueueTrackEntry {
            id,
            name,
            artists,
            duration_secs,
        });
    }
    entries
}

fn match_queue_entries(
    entries: &[QueueTrackEntry],
    title: &str,
    artist: &str,
    duration_secs: f64,
) -> Option<(u64, f64)> {
    let target_title = normalize_match_str(title);
    if target_title.is_empty() {
        return None;
    }

    let mut best: Option<(u64, f64, f64)> = None;
    for e in entries {
        let e_title = normalize_match_str(&e.name);
        let title_score = if e_title == target_title {
            85.0
        } else if !e_title.is_empty()
            && (e_title.contains(&target_title) || target_title.contains(&e_title))
        {
            45.0
        } else {
            0.0
        };
        if title_score == 0.0 {
            continue;
        }

        let mut score = title_score;
        if !artist.trim().is_empty() && !e.artists.is_empty() {
            if artist_list_matches(artist, &e.artists) {
                score += 45.0;
            } else {
                continue;
            }
        }
        if duration_secs > 5.0 && e.duration_secs > 5.0 {
            let diff = (e.duration_secs - duration_secs).abs();
            if diff <= 3.5 {
                score += 35.0 - diff * 4.0;
            } else {
                score -= diff.min(35.0);
            }
        }

        if score >= 70.0 && best.is_none_or(|(_, _, bs)| score > bs) {
            best = Some((e.id, e.duration_secs, score));
        }
    }
    best.map(|(id, dur, _)| (id, dur))
}

fn normalize_match_str(s: &str) -> String {
    s.trim()
        .to_lowercase()
        .chars()
        .filter(|c| {
            !c.is_whitespace()
                && !matches!(
                    *c,
                    '/' | '·'
                        | '-'
                        | '—'
                        | '('
                        | ')'
                        | '（'
                        | '）'
                        | '['
                        | ']'
                        | '【'
                        | '】'
                        | '\''
                        | '"'
                        | '’'
                        | '.'
                        | ','
                        | '、'
                        | '&'
                        | ';'
                        | '!'
                        | '?'
                        | ':'
                        | '：'
                )
        })
        .collect()
}

pub fn split_artist_tokens(raw: &str) -> Vec<String> {
    let mut normalized = raw.replace(" feat. ", "/");
    for pat in [" Feat. ", " FEAT. ", " ft. ", " Ft. ", " FT. ", " featuring ", " Featuring "] {
        normalized = normalized.replace(pat, "/");
    }
    let mut tokens = Vec::new();
    for part in normalized.split(['/', '、', ',', ';', '&', '×', '+']) {
        let tok = normalize_match_str(part);
        if !tok.is_empty() && !tokens.contains(&tok) {
            tokens.push(tok);
        }
    }
    tokens
}

pub fn artist_matches(target_artist: &str, candidate_artist: &str) -> bool {
    let t_full = normalize_match_str(target_artist);
    let c_full = normalize_match_str(candidate_artist);
    if t_full.is_empty() || c_full.is_empty() {
        return false;
    }
    if t_full == c_full {
        return true;
    }
    let t_tokens = split_artist_tokens(target_artist);
    let c_tokens = split_artist_tokens(candidate_artist);
    for ta in &t_tokens {
        for ca in &c_tokens {
            if ta == ca {
                return true;
            }
            if ta.chars().count() >= 2
                && ca.chars().count() >= 2
                && (ta.contains(ca) || ca.contains(ta))
            {
                return true;
            }
        }
    }
    false
}

fn artist_list_matches(target_artist: &str, candidate_artists: &[String]) -> bool {
    if candidate_artists
        .iter()
        .any(|a| artist_matches(target_artist, a))
    {
        return true;
    }
    if candidate_artists.len() > 1 {
        let joined = candidate_artists.join(" / ");
        return artist_matches(target_artist, &joined);
    }
    false
}

fn extract_lrc_header(raw: &str, prefix: &str) -> Option<String> {
    let prefix_lower = prefix.to_ascii_lowercase();
    for line in raw.lines().take(20) {
        let trimmed = line.trim();
        if let Some(inner) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            if inner.len() >= prefix_lower.len()
                && inner[..prefix_lower.len()].eq_ignore_ascii_case(&prefix_lower)
            {
                let val = inner[prefix_lower.len()..].trim();
                if !val.is_empty() {
                    return Some(val.to_string());
                }
            }
        }
    }
    None
}

pub const LYRIC_SOURCE_SLOTS: usize = 5;

pub fn next_lyric_candidate_index(current: usize) -> usize {
    (current + 1) % LYRIC_SOURCE_SLOTS
}

pub fn candidate_provider_hint(candidate_index: usize, lang: ResolvedLang) -> &'static str {
    match candidate_index % LYRIC_SOURCE_SLOTS {
        0 => tr(lang, "自动优选", "Auto"),
        1 => tr(lang, "酷狗在线", "Kugou"),
        2 => "LrcApi",
        3 => "LRCLIB",
        _ => tr(lang, "网易云在线", "NetEase"),
    }
}

pub fn format_lyric_source_label(source_name: &str, lang: ResolvedLang) -> String {
    if let Some(prefix) = source_name.strip_suffix(" · 纯音乐") {
        return format!("{prefix} · {}", tr(lang, "纯音乐", "Instrumental"));
    }
    match source_name {
        SMTC_LYRIC_SOURCE_NAME => tr(lang, "SMTC 自动歌词", "SMTC Live").to_string(),
        NATIVE_APP_LYRIC_SOURCE_NAME => tr(lang, "自有软件", "Companion App").to_string(),
        "网易云本地/精准匹配" => tr(lang, "网易云本地/精准匹配", "NetEase Exact").to_string(),
        "网易云纯音乐" => tr(lang, "网易云纯音乐", "NetEase Instrumental").to_string(),
        "网易云在线" => tr(lang, "网易云在线", "NetEase Online").to_string(),
        "酷狗本地 KRC" => tr(lang, "酷狗本地 KRC", "Kugou Local KRC").to_string(),
        "酷狗在线 KRC" => tr(lang, "酷狗在线 KRC", "Kugou Online KRC").to_string(),
        "" => tr(lang, "未知来源", "Unknown").to_string(),
        other => other.to_string(),
    }
}

pub fn strip_title_decorations(title: &str) -> String {
    let mut out = String::with_capacity(title.len());
    let mut depth_round = 0u32;
    let mut depth_square = 0u32;
    for ch in title.chars() {
        match ch {
            '(' | '（' => depth_round += 1,
            ')' | '）' => depth_round = depth_round.saturating_sub(1),
            '[' | '【' => depth_square += 1,
            ']' | '】' => depth_square = depth_square.saturating_sub(1),
            _ if depth_round == 0 && depth_square == 0 => out.push(ch),
            _ => {}
        }
    }
    let lowered = out.to_ascii_lowercase();
    for marker in [" feat.", " ft."] {
        if let Some(idx) = lowered.find(marker) {
            out.truncate(idx);
            break;
        }
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        title.trim().to_string()
    } else {
        trimmed.to_string()
    }
}

fn split_artist_title(title: &str, artist: &str) -> (String, String) {
    let clean_a = artist.trim().to_string();
    let trimmed_t = title.trim();
    if !clean_a.is_empty() {
        return (trimmed_t.to_string(), clean_a);
    }
    if let Some((left, right)) = trimmed_t.split_once(" - ") {
        let l = left.trim();
        let r = right.trim();
        if !l.is_empty() && !r.is_empty() {
            return (l.to_string(), r.to_string());
        }
    }
    (trimmed_t.to_string(), String::new())
}

#[derive(Debug, Clone)]
enum NeteaseLyricOutcome {
    Found(Vec<LyricLine>),
    Instrumental,
    Empty,
}

fn fetch_netease_lyric_outcome_by_id(song_id: u64) -> NeteaseLyricOutcome {
    if let Some(local_lines) = try_load_netease_local_lyric(song_id) {
        if !local_lines.is_empty() {
            return NeteaseLyricOutcome::Found(local_lines);
        }
    }
    let lyric_path = format!("/api/song/lyric?id={song_id}&lv=1&tv=1&yv=1");
    let get_headers = "Referer: https://music.163.com/\r\nCookie: appver=1.5.0.75771;\r\n";
    let Some(lyric_json) = winhttp_request_timeout(
        "music.163.com",
        443,
        true,
        "GET",
        &lyric_path,
        get_headers,
        None,
        3500,
    ) else {
        return NeteaseLyricOutcome::Empty;
    };
    parse_netease_lyric_outcome(&lyric_json)
}

fn fetch_netease_lyrics_online(
    title: &str,
    artist: &str,
    duration_secs: f64,
    candidate_pick: usize,
) -> CachedLyrics {
    let clean_title = clean_song_title(title);
    let query_str = if artist.trim().is_empty() {
        clean_title.clone()
    } else {
        format!("{clean_title} {}", artist.trim())
    };
    let form_body = format!("s={}&type=1&limit=8", url_encode(&query_str));
    let headers = "Content-Type: application/x-www-form-urlencoded\r\nReferer: https://music.163.com/\r\nCookie: appver=1.5.0.75771;\r\n";

    let target_title_norm = normalize_match_str(&clean_title);
    let target_base_norm = normalize_match_str(&strip_title_decorations(&clean_title));
    let has_artist = !artist.trim().is_empty();

    for (endpoint, artist_key, dur_key) in [
        ("/api/cloudsearch/pc", "ar", "dt"),
        ("/api/search/get", "artists", "duration"),
    ] {
        let Some(search_json) = winhttp_request_timeout(
            "music.163.com",
            443,
            true,
            "POST",
            endpoint,
            headers,
            Some(form_body.as_bytes()),
            3500,
        ) else {
            continue;
        };

        let Ok(val) = serde_json::from_str::<Value>(&search_json) else {
            continue;
        };
        let Some(songs) = val["result"]["songs"].as_array() else {
            continue;
        };

        let mut scored: Vec<(f64, u64, f64, Option<String>)> = Vec::new();

        for song in songs {
            let Some(id) = song["id"].as_u64() else {
                continue;
            };
            let raw_name = song["name"].as_str().unwrap_or("");
            let s_name = normalize_match_str(raw_name);
            let s_base = normalize_match_str(&strip_title_decorations(raw_name));
            if s_name.is_empty() {
                continue;
            }
            let title_score = if s_name == target_title_norm {
                68.0
            } else if !target_base_norm.is_empty()
                && !s_base.is_empty()
                && (s_base == target_base_norm
                    || s_name.contains(&target_base_norm)
                    || target_base_norm.contains(&s_base))
            {
                50.0
            } else {
                0.0
            };
            if title_score == 0.0 {
                continue;
            }

            let mut score = title_score;
            let mut primary_artist: Option<String> = None;
            if let Some(artists) = song[artist_key].as_array() {
                let cand_artists: Vec<String> = artists
                    .iter()
                    .filter_map(|a| a["name"].as_str().map(|s| s.trim().to_string()))
                    .filter(|s| !s.is_empty())
                    .collect();
                primary_artist = cand_artists.first().cloned();
                if has_artist && !cand_artists.is_empty() {
                    if artist_list_matches(artist, &cand_artists) {
                        score += 45.0;
                    } else {
                        continue;
                    }
                }
            }

            let dur_s = song[dur_key].as_f64().unwrap_or(0.0) / 1000.0;
            if duration_secs > 5.0 && dur_s > 5.0 {
                let diff = (dur_s - duration_secs).abs();
                if diff <= 3.5 {
                    score += 35.0 - diff * 4.0;
                } else {
                    score -= diff.min(35.0);
                }
            }

            if score >= 60.0 {
                scored.push((score, id, dur_s, primary_artist));
            }
        }

        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        for &(_, song_id, dur_s, ref ar) in scored.iter().skip(candidate_pick) {
            if let NeteaseLyricOutcome::Found(lines) = fetch_netease_lyric_outcome_by_id(song_id) {
                return CachedLyrics {
                    lines,
                    duration_secs: (dur_s > 5.0).then_some(dur_s),
                    artist: ar.clone(),
                    source_name: "网易云在线".to_string(),
                    cache_version: LYRICS_CACHE_VERSION,
                };
            }
        }
    }

    CachedLyrics::default()
}

fn try_load_netease_local_lyric(song_id: u64) -> Option<Vec<LyricLine>> {
    let local = std::env::var("LOCALAPPDATA").ok()?;
    let path = PathBuf::from(local)
        .join("NetEase")
        .join("CloudMusic")
        .join("webdata")
        .join("lyric")
        .join(song_id.to_string());
    let raw = fs::read_to_string(path).ok()?;
    let lines = parse_netease_lyric_json(&raw);
    if lines.is_empty() {
        None
    } else {
        Some(lines)
    }
}

pub fn parse_netease_yrc(raw: &str) -> Vec<LyricLine> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('{') || !trimmed.starts_with('[') {
            continue;
        }
        let Some(close_idx) = trimmed.find(']') else {
            continue;
        };
        let tag = &trimmed[1..close_idx];
        let Some((start_s, _dur_s)) = tag.split_once(',') else {
            continue;
        };
        let Ok(line_start_ms) = start_s.trim().parse::<i64>() else {
            continue;
        };
        let time_secs = (line_start_ms.max(0) as f64) / 1000.0;

        let mut rest = &trimmed[close_idx + 1..];
        let mut clean = String::new();
        let mut words = Vec::new();

        while let Some(lp) = rest.find('(') {
            let prefix = &rest[..lp];
            if !prefix.is_empty() && !words.is_empty() {
                if let Some(last) = words.last_mut() {
                    let lw: &mut LyricWord = last;
                    lw.text.push_str(prefix);
                }
                clean.push_str(prefix);
            }
            let after_lp = &rest[lp + 1..];
            let Some(rp) = after_lp.find(')') else {
                break;
            };
            let wtag = &after_lp[..rp];
            rest = &after_lp[rp + 1..];

            let next_lp = rest.find('(').unwrap_or(rest.len());
            let seg_text = &rest[..next_lp];
            rest = &rest[next_lp..];

            clean.push_str(seg_text);

            let mut parts = wtag.split(',');
            if let (Some(ws_s), Some(wd_s)) = (parts.next(), parts.next()) {
                if let (Ok(ws_ms), Ok(wd_ms)) = (
                    ws_s.trim().parse::<i64>(),
                    wd_s.trim().parse::<i64>(),
                ) {
                    if !seg_text.is_empty() {
                        let start_secs = (ws_ms.max(0) as f64) / 1000.0;
                        let end_secs = start_secs + (wd_ms.max(20) as f64 / 1000.0);
                        words.push(LyricWord {
                            start_secs,
                            end_secs,
                            text: seg_text.to_string(),
                            ruby: None,
                            romaji: None,
                        });
                    }
                }
            }
        }
        if !rest.is_empty() {
            clean.push_str(rest);
            if let Some(last) = words.last_mut() {
                last.text.push_str(rest);
            }
        }

        let clean_trimmed = clean.trim().to_string();
        if clean_trimmed.is_empty() {
            continue;
        }
        out.push(LyricLine {
            time_secs,
            text: clean_trimmed,
            translation: None,
            ruby: None,
            romaji: None,
            words,
        });
    }
    out.sort_by(|a, b| {
        a.time_secs
            .partial_cmp(&b.time_secs)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out
}

pub(crate) fn is_instrumental_notice_line(text: &str) -> bool {
    let t = text.trim();
    let lower = t.to_ascii_lowercase();
    t.contains("纯音乐")
        || t.contains("无歌词")
        || lower.contains("instrumental")
        || lower.contains("no lyrics")
}

fn attach_aligned_romaji(lines: &mut [LyricLine], roma: &[(f64, String)], tolerance_secs: f64) {
    if roma.is_empty() {
        return;
    }
    for line in lines.iter_mut() {
        if is_credit_line(&line.text) {
            continue;
        }
        line.romaji = roma
            .iter()
            .filter(|(rt, _)| (*rt - line.time_secs).abs() <= tolerance_secs)
            .min_by(|a, b| {
                (a.0 - line.time_secs)
                    .abs()
                    .partial_cmp(&(b.0 - line.time_secs).abs())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(_, rm)| rm.trim().to_string())
            .filter(|rm| !rm.is_empty() && rm != &line.text);
    }
}

fn parse_netease_lyric_outcome(raw: &str) -> NeteaseLyricOutcome {
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return NeteaseLyricOutcome::Empty;
    };
    let explicit_nolyric = val["nolyric"].as_bool() == Some(true)
        || val["uncollected"].as_bool() == Some(true) && val["lrc"]["lyric"].as_str().unwrap_or("").trim().is_empty();

    let trans_raw = val["tlyric"]["lyric"].as_str().unwrap_or("");
    let trans = parse_lrc(trans_raw);
    let roma_raw = val["romalrc"]["lyric"].as_str().unwrap_or("");
    let roma = parse_lrc(roma_raw);

    let yrc_raw = val["yrc"]["lyric"].as_str().unwrap_or("");
    let mut yrc_lines = parse_netease_yrc(yrc_raw);
    if !yrc_lines.is_empty() {
        for line in &mut yrc_lines {
            if !is_credit_line(&line.text) {
                line.translation = trans
                    .iter()
                    .filter(|(tt, _)| (*tt - line.time_secs).abs() <= 0.25)
                    .min_by(|a, b| {
                        (a.0 - line.time_secs)
                            .abs()
                            .partial_cmp(&(b.0 - line.time_secs).abs())
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .map(|(_, tr)| tr.clone());
            }
        }
        attach_aligned_romaji(&mut yrc_lines, &roma, 0.25);
        let only_credits_or_inst = yrc_lines
            .iter()
            .all(|l| is_credit_line(&l.text) || is_instrumental_notice_line(&l.text));
        if only_credits_or_inst
            && (yrc_lines.iter().any(|l| is_instrumental_notice_line(&l.text)) || explicit_nolyric)
        {
            return NeteaseLyricOutcome::Instrumental;
        }
        return NeteaseLyricOutcome::Found(yrc_lines);
    }

    let orig_raw = val["lrc"]["lyric"].as_str().unwrap_or("");
    let orig = parse_lrc(orig_raw);
    if orig.is_empty() {
        return if val["nolyric"].as_bool() == Some(true) {
            NeteaseLyricOutcome::Instrumental
        } else {
            NeteaseLyricOutcome::Empty
        };
    }
    let mut merged = merge_bilingual(&orig, &trans);
    attach_aligned_romaji(&mut merged, &roma, 0.20);
    let only_credits_or_inst = merged
        .iter()
        .all(|l| is_credit_line(&l.text) || is_instrumental_notice_line(&l.text));
    if only_credits_or_inst
        && (merged.iter().any(|l| is_instrumental_notice_line(&l.text))
            || val["nolyric"].as_bool() == Some(true))
    {
        return NeteaseLyricOutcome::Instrumental;
    }
    NeteaseLyricOutcome::Found(merged)
}

fn parse_netease_lyric_json(raw: &str) -> Vec<LyricLine> {
    match parse_netease_lyric_outcome(raw) {
        NeteaseLyricOutcome::Found(lines) => lines,
        NeteaseLyricOutcome::Instrumental | NeteaseLyricOutcome::Empty => Vec::new(),
    }
}

fn fetch_lrcapi_lyrics(title: &str, artist: &str) -> CachedLyrics {
    let clean_title = clean_song_title(title);
    let path = if artist.trim().is_empty() {
        format!("/lyrics?title={}", url_encode(&clean_title))
    } else {
        format!(
            "/lyrics?title={}&artist={}",
            url_encode(&clean_title),
            url_encode(artist.trim())
        )
    };
    let Some(lrc_raw) = winhttp_request_timeout(
        "api.lrc.cx",
        443,
        true,
        "GET",
        &path,
        concat!("User-Agent: LumenBar/", env!("CARGO_PKG_VERSION"), "\r\n"),
        None,
        2500,
    ) else {
        return CachedLyrics::default();
    };
    if !artist.trim().is_empty() {
        if let Some(lrc_ar) = extract_lrc_header(&lrc_raw, "ar:") {
            if !artist_matches(artist, &lrc_ar) {
                return CachedLyrics::default();
            }
        }
    }
    if let Some(lrc_ti) = extract_lrc_header(&lrc_raw, "ti:") {
        let lti = normalize_match_str(&strip_title_decorations(&lrc_ti));
        let tbase = normalize_match_str(&strip_title_decorations(&clean_title));
        if !lti.is_empty() && !tbase.is_empty() && !lti.contains(&tbase) && !tbase.contains(&lti) {
            return CachedLyrics::default();
        }
    }
    let lower_title = title.to_ascii_lowercase();
    let lower_lrc = lrc_raw.to_ascii_lowercase();
    if !lower_title.contains("0.8x")
        && !lower_title.contains("slowed")
        && (lower_lrc.contains("(0.8x)") || lower_lrc.contains("slowed down"))
    {
        return CachedLyrics::default();
    }
    let parsed = parse_lrc(&lrc_raw);
    if parsed.is_empty() {
        return CachedLyrics::default();
    }
    let lines = merge_bilingual(&parsed, &[]);
    let lrc_ar = extract_lrc_header(&lrc_raw, "ar:");
    CachedLyrics {
        lines,
        duration_secs: None,
        artist: lrc_ar.or_else(|| (!artist.trim().is_empty()).then(|| artist.trim().to_string())),
        source_name: "LrcApi".to_string(),
        cache_version: LYRICS_CACHE_VERSION,
    }
}

fn fetch_lrclib_lyrics(title: &str, artist: &str, duration_secs: f64) -> CachedLyrics {
    let clean_title = clean_song_title(title);
    let target_title_norm = normalize_match_str(&clean_title);
    let path = if artist.trim().is_empty() {
        format!("/api/search?track_name={}", url_encode(&clean_title))
    } else {
        format!(
            "/api/search?track_name={}&artist_name={}",
            url_encode(&clean_title),
            url_encode(artist.trim())
        )
    };
    let Some(json_str) =
        winhttp_request_timeout("lrclib.net", 443, true, "GET", &path, "", None, 2800)
    else {
        return CachedLyrics::default();
    };
    let Ok(arr) = serde_json::from_str::<Value>(&json_str) else {
        return CachedLyrics::default();
    };
    let Some(items) = arr.as_array() else {
        return CachedLyrics::default();
    };
    let has_artist = !artist.trim().is_empty();

    for item in items {
        if item["instrumental"].as_bool() == Some(true) {
            continue;
        }
        let track_norm = normalize_match_str(item["trackName"].as_str().unwrap_or(""));
        if track_norm.is_empty()
            || (!track_norm.contains(&target_title_norm) && !target_title_norm.contains(&track_norm))
        {
            continue;
        }
        let ar = item["artistName"]
            .as_str()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        if has_artist {
            if let Some(ref item_ar) = ar {
                if !artist_matches(artist, item_ar) {
                    continue;
                }
            }
        }
        let dur = item["duration"].as_f64().unwrap_or(0.0);
        if duration_secs > 5.0 && dur > 5.0 && (dur - duration_secs).abs() > 5.0 {
            continue;
        }
        if let Some(synced) = item["syncedLyrics"].as_str() {
            let orig = parse_lrc(synced);
            if !orig.is_empty() {
                return CachedLyrics {
                    lines: merge_bilingual(&orig, &[]),
                    duration_secs: (dur > 5.0).then_some(dur),
                    artist: ar,
                    source_name: "LRCLIB".to_string(),
                    cache_version: LYRICS_CACHE_VERSION,
                };
            }
        }
    }
    CachedLyrics::default()
}

fn clean_song_title(title: &str) -> String {
    let trimmed = title.trim();
    if let Some(idx) = trimmed.find(" - ") {
        let left = trimmed[..idx].trim();
        if !left.is_empty() {
            return left.to_string();
        }
    }
    trimmed.to_string()
}

/// Parses standard LRC `[mm:ss.xx]` / `[mm:ss.xxx]` timestamps and skips NetEase JSON credit lines.
pub fn parse_lrc(raw: &str) -> Vec<(f64, String)> {
    let mut out = Vec::new();
    let mut global_offset_secs = 0.0f64;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('{') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("[offset:") {
            if let Some(end) = rest.find(']') {
                if let Ok(ms) = rest[..end].trim().parse::<f64>() {
                    global_offset_secs = ms / 1000.0;
                }
            }
            continue;
        }

        let mut times = Vec::new();
        let mut rest = trimmed;
        while rest.starts_with('[') {
            let Some(close_idx) = rest.find(']') else {
                break;
            };
            let tag = &rest[1..close_idx];
            if let Some(t) = parse_lrc_timestamp(tag) {
                times.push(t);
                rest = &rest[close_idx + 1..];
            } else {
                rest = &rest[close_idx + 1..];
                if times.is_empty() {
                    rest = "";
                    break;
                }
            }
        }

        let text = rest.trim();
        if times.is_empty() || text.is_empty() {
            continue;
        }
        for t in times {
            out.push(((t + global_offset_secs).max(0.0), text.to_string()));
        }
    }

    out.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    out
}

fn parse_lrc_timestamp(tag: &str) -> Option<f64> {
    let (m_str, s_str) = tag.split_once(':')?;
    let mins: f64 = m_str.trim().parse().ok()?;
    let secs: f64 = s_str.trim().parse().ok()?;
    if mins < 0.0 || secs < 0.0 || secs >= 60.0 {
        return None;
    }
    Some(mins * 60.0 + secs)
}

pub(crate) fn is_credit_line(text: &str) -> bool {
    let t = text.trim();
    let lower = t.to_ascii_lowercase();
    t.starts_with("作词")
        || t.starts_with("作曲")
        || t.starts_with("编曲")
        || t.starts_with("制作人")
        || t.starts_with("词：")
        || t.starts_with("曲：")
        || lower.starts_with("lyrics by")
        || lower.starts_with("composed by")
        || lower.starts_with("arranged by")
}

pub fn merge_bilingual(orig: &[(f64, String)], trans: &[(f64, String)]) -> Vec<LyricLine> {
    let mut result: Vec<LyricLine> = orig
        .iter()
        .map(|(t, text)| {
            let matched_trans = if is_credit_line(text) {
                None
            } else {
                trans
                    .iter()
                    .filter(|(tt, _)| (*tt - *t).abs() <= 0.18)
                    .min_by(|a, b| {
                        (a.0 - *t)
                            .abs()
                            .partial_cmp(&(b.0 - *t).abs())
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .map(|(_, tr)| tr.clone())
            };
            LyricLine {
                time_secs: *t,
                text: text.clone(),
                translation: matched_trans,
                ruby: None,
                romaji: None,
                words: Vec::new(),
            }
        })
        .collect();
    result.sort_by(|a, b| {
        a.time_secs
            .partial_cmp(&b.time_secs)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    result
}

pub fn find_active_lyric(lines: &[LyricLine], pos_secs: f64) -> Option<ActiveLyric> {
    if lines.is_empty() {
        return None;
    }
    let pos = pos_secs.max(0.0);
    let idx = lines.partition_point(|l| l.time_secs <= pos + 0.08);
    if idx == 0 {
        return None;
    }
    let cur_idx = idx - 1;
    let cur = &lines[cur_idx];
    let next_time = lines
        .get(cur_idx + 1)
        .map(|n| n.time_secs)
        .unwrap_or(cur.time_secs + 6.0);
    let dur = (next_time - cur.time_secs).clamp(0.4, 10.0);
    let progress = ((pos - cur.time_secs) / dur).clamp(0.0, 1.0) as f32;

    let karaoke_char_progress = if !cur.words.is_empty() {
        let mut total_u16 = 0usize;
        let mut sung = 0.0f64;
        for w in &cur.words {
            let wu_usize = w.text.encode_utf16().count();
            total_u16 += wu_usize;
            if pos >= w.end_secs {
                sung += wu_usize as f64;
            } else if pos > w.start_secs {
                let wdur = (w.end_secs - w.start_secs).max(0.05);
                sung += (wu_usize as f64) * ((pos - w.start_secs) / wdur).clamp(0.0, 1.0);
            }
        }
        if total_u16 > 0 {
            (sung / total_u16 as f64).clamp(0.0, 1.0) as f32
        } else {
            progress
        }
    } else {
        progress
    };

    Some(ActiveLyric {
        text: cur.text.clone(),
        translation: cur.translation.clone(),
        ruby: cur.ruby.clone(),
        romaji: cur.romaji.clone(),
        progress,
        karaoke_char_progress,
        line_index: cur_idx,
    })
}

fn url_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for &b in input.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push_str("%20"),
            _ => {
                out.push_str(&format!("%{b:02X}"));
            }
        }
    }
    out
}

fn winhttp_request_timeout(
    host: &str,
    port: u16,
    https: bool,
    method: &str,
    path: &str,
    headers: &str,
    body: Option<&[u8]>,
    timeout_ms: i32,
) -> Option<String> {
    unsafe {
        let ua_w: Vec<u16> = concat!("LumenBar/", env!("CARGO_PKG_VERSION"))
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let session = WinHttpOpen(
            PCWSTR(ua_w.as_ptr()),
            WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session.is_null() {
            return None;
        }
        let _ = WinHttpSetTimeouts(session, timeout_ms, timeout_ms, timeout_ms, timeout_ms);

        let host_w: Vec<u16> = host.encode_utf16().chain(std::iter::once(0)).collect();
        let conn = WinHttpConnect(session, PCWSTR(host_w.as_ptr()), port, 0);
        if conn.is_null() {
            let _ = WinHttpCloseHandle(session);
            return None;
        }

        let verb_w: Vec<u16> = method.encode_utf16().chain(std::iter::once(0)).collect();
        let path_w: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        let flags = if https {
            WINHTTP_FLAG_SECURE
        } else {
            Default::default()
        };
        let req = WinHttpOpenRequest(
            conn,
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        );
        if req.is_null() {
            let _ = WinHttpCloseHandle(conn);
            let _ = WinHttpCloseHandle(session);
            return None;
        }

        let hdr_w: Vec<u16> = headers.encode_utf16().collect();
        let hdr_slice = if hdr_w.is_empty() {
            None
        } else {
            Some(hdr_w.as_slice())
        };
        let (opt_ptr, opt_len) = match body {
            Some(b) if !b.is_empty() => (Some(b.as_ptr() as *const _), b.len() as u32),
            _ => (None, 0),
        };

        let ok = WinHttpSendRequest(req, hdr_slice, opt_ptr, opt_len, opt_len, 0).is_ok()
            && WinHttpReceiveResponse(req, std::ptr::null_mut()).is_ok();

        let mut resp_bytes = Vec::new();
        if ok {
            loop {
                let mut avail = 0u32;
                if WinHttpQueryDataAvailable(req, &mut avail).is_err() || avail == 0 {
                    break;
                }
                let to_read = avail.min(16384) as usize;
                let mut chunk = vec![0u8; to_read];
                let mut read = 0u32;
                if WinHttpReadData(req, chunk.as_mut_ptr() as *mut _, to_read as u32, &mut read)
                    .is_err()
                    || read == 0
                {
                    break;
                }
                resp_bytes.extend_from_slice(&chunk[..read as usize]);
                if resp_bytes.len() > 2 * 1024 * 1024 {
                    break;
                }
            }
        }

        let _ = WinHttpCloseHandle(req);
        let _ = WinHttpCloseHandle(conn);
        let _ = WinHttpCloseHandle(session);

        if resp_bytes.is_empty() {
            None
        } else {
            String::from_utf8(resp_bytes).ok()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::Write;

    fn encode_b64_for_test(data: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        let mut i = 0;
        while i < data.len() {
            let b0 = data[i];
            let b1 = if i + 1 < data.len() { data[i + 1] } else { 0 };
            let b2 = if i + 2 < data.len() { data[i + 2] } else { 0 };
            let triple = ((b0 as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32);
            out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
            out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
            out.push(if i + 1 < data.len() {
                TABLE[((triple >> 6) & 0x3F) as usize] as char
            } else {
                '='
            });
            out.push(if i + 2 < data.len() {
                TABLE[(triple & 0x3F) as usize] as char
            } else {
                '='
            });
            i += 3;
        }
        out
    }

    #[test]
    fn parse_playing_list_extracts_exact_song_id() {
        let sample = r#"{"list":[
            {"id":"2699945658","track":{"id":"2699945658","duration":81440,"name":"熏沐的香氛 Misty Redolence","artists":[{"name":"HOYO-MiX"}]}},
            {"id":"1922346283","track":{"id":"1922346283","duration":192000,"name":"舞 feat. 理芽","artists":[{"name":"Guiano"},{"name":"理芽"}]}}
        ]}"#;
        let entries = parse_playing_list_entries(sample);
        assert_eq!(entries.len(), 2);
        let matched = match_queue_entries(&entries, "舞 feat. 理芽", "Guiano / 理芽", 192.0);
        assert_eq!(matched, Some((1922346283, 192.0)));
        assert_eq!(
            match_queue_entries(&entries, "Completely Different Song", "Nobody", 200.0),
            None
        );
    }

    #[test]
    fn decrypt_and_parse_krc_with_bilingual_translation_and_words() {
        let lang_json = r#"{"content":[{"language":0,"lyricContent":[[""],["中文第一句"],["中文第二句"]],"type":1}],"version":1}"#;
        let lang_b64 = encode_b64_for_test(lang_json.as_bytes());
        let raw_krc_text = format!(
            "[ar:Jordann]\n[ti:Dehors]\n[total:215000]\n[offset:0]\n[language:{lang_b64}]\n[0,1500]<0,500,0>Lyrics <500,500,0>by: Someone\n[5000,3200]<0,1200,0>La <1200,2000,0>fanfare\n[9000,2500]<0,2500,0>Poésie\n"
        );
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(raw_krc_text.as_bytes()).unwrap();
        let zipped = encoder.finish().unwrap();

        let mut encrypted = b"krc1".to_vec();
        for (i, b) in zipped.into_iter().enumerate() {
            encrypted.push(b ^ KRC_KEY[i % KRC_KEY.len()]);
        }

        let decrypted = decrypt_krc(&encrypted).expect("krc decrypts cleanly");
        let (lines, dur, artist) = parse_krc(&decrypted);
        assert_eq!(artist.as_deref(), Some("Jordann"));
        assert_eq!(dur, Some(215.0));
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].text, "Lyrics by: Someone");
        assert!(lines[0].translation.is_none());
        assert_eq!(lines[1].text, "La fanfare");
        assert_eq!(lines[1].translation.as_deref(), Some("中文第一句"));
        assert_eq!(lines[1].words.len(), 2);
        assert!((lines[1].words[0].start_secs - 5.0).abs() < 0.01);
        assert!((lines[1].words[1].start_secs - 6.2).abs() < 0.01);
        assert_eq!(lines[2].text, "Poésie");
        assert_eq!(lines[2].translation.as_deref(), Some("中文第二句"));
    }

    #[test]
    fn parse_netease_yrc_extracts_word_level_timings() {
        let raw_yrc = "\
{\"t\":0,\"c\":[{\"tx\":\"作词\"}]}\n\
[12000,4000](12000,1000,0)桜(13000,1000,0)の(14000,2000,0)匂い\n\
";
        let lines = parse_netease_yrc(raw_yrc);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "桜の匂い");
        assert_eq!(lines[0].words.len(), 3);
        assert!((lines[0].words[0].start_secs - 12.0).abs() < 0.01);
        assert!((lines[0].words[2].end_secs - 16.0).abs() < 0.01);
    }

    #[test]
    fn find_active_lyric_computes_word_karaoke_progress() {
        let lines = vec![LyricLine {
            time_secs: 10.0,
            text: "ABCD".to_string(),
            translation: None,
            ruby: Some("えーびー".to_string()),
            romaji: Some("a b c d".to_string()),
            words: vec![
                LyricWord {
                    start_secs: 10.0,
                    end_secs: 11.0,
                    text: "AB".to_string(),
                    ruby: None,
                    romaji: None,
                },
                LyricWord {
                    start_secs: 12.0,
                    end_secs: 14.0,
                    text: "CD".to_string(),
                    ruby: None,
                    romaji: None,
                },
            ],
        }];
        let active_mid = find_active_lyric(&lines, 11.5).expect("paused between AB and CD");
        assert!((active_mid.karaoke_char_progress - 0.5).abs() < 0.02);
        assert_eq!(active_mid.ruby.as_deref(), Some("えーびー"));
        assert_eq!(active_mid.romaji.as_deref(), Some("a b c d"));
        let active_end = find_active_lyric(&lines, 13.0).expect("halfway into CD");
        assert!((active_end.karaoke_char_progress - 0.75).abs() < 0.02);
    }

    #[test]
    fn strip_title_decorations_handles_parentheses_and_versions() {
        assert_eq!(
            strip_title_decorations("Dehors (外面)(Single Version)"),
            "Dehors"
        );
        assert_eq!(strip_title_decorations("舞 feat. 理芽 (Remix)"), "舞");
        assert_eq!(strip_title_decorations("溯 (Reverse) [Live]"), "溯");
    }

    #[test]
    fn merge_bilingual_respects_tight_tolerance_and_skips_credits() {
        let orig_lrc = "\
[00:00.00] 作词 : Guiano
[00:00.62] 作曲 : Guiano
[00:01.24] 桜の匂いがします
[00:18.00][01:05.25] 二人だけの空が広がる夜に
";
        let trans_lrc = "\
[00:01.24] 樱花散发着香气
[00:18.05] 在只属于两人的夜空展开之时
";
        let orig = parse_lrc(orig_lrc);
        let trans = parse_lrc(trans_lrc);
        let merged = merge_bilingual(&orig, &trans);
        assert_eq!(merged[0].text, "作词 : Guiano");
        assert!(merged[0].translation.is_none());
        assert!(merged[1].translation.is_none());
        assert_eq!(merged[2].translation.as_deref(), Some("樱花散发着香气"));
        assert_eq!(
            merged[3].translation.as_deref(),
            Some("在只属于两人的夜空展开之时")
        );
        assert!(merged[4].translation.is_none());
    }

    #[test]
    fn find_active_lyric_computes_progress() {
        let lines = vec![
            LyricLine {
                time_secs: 10.0,
                text: "Line 1".to_string(),
                translation: None,
                ruby: None,
                romaji: None,
                words: Vec::new(),
            },
            LyricLine {
                time_secs: 14.0,
                text: "Line 2".to_string(),
                translation: Some("第二行".to_string()),
                ruby: None,
                romaji: None,
                words: Vec::new(),
            },
        ];
        assert!(find_active_lyric(&lines, 5.0).is_none());
        let active = find_active_lyric(&lines, 12.0).expect("line 1 active");
        assert_eq!(active.text, "Line 1");
        assert!((active.progress - 0.5).abs() < 0.02);

        let active2 = find_active_lyric(&lines, 17.0).expect("line 2 active");
        assert_eq!(active2.text, "Line 2");
        assert_eq!(active2.translation.as_deref(), Some("第二行"));
        assert!((active2.progress - 0.5).abs() < 0.02);
    }

    #[test]
    fn format_single_line_combines_original_and_translation() {
        assert_eq!(
            format_single_line_lyric("桜の匂いがします", Some("樱花散发着香气"), true),
            "桜の匂いがします  ·  樱花散发着香气"
        );
        assert_eq!(
            format_single_line_lyric("桜の匂いがします", Some("樱花散发着香气"), false),
            "桜の匂いがします"
        );
        assert_eq!(
            format_single_line_lyric("Same", Some("Same"), true),
            "Same"
        );
    }

    #[test]
    fn parse_krc_without_total_header_does_not_fabricate_duration_from_credits() {
        let raw_krc = "[ar:HOYO-MiX]\n\
            [0,4500]<0,4500,0>八十世界环月旅 - HOYO-MiX\n\
            [4560,2900]<0,2900,0>作曲 Composer：李洋\n\
            [7510,3000]<0,3000,0>编曲 Arranger：李洋\n\
            [10550,3800]<0,3800,0>混音师 Mixing Engineer：李洋\n\
            [14390,4000]<0,4000,0>母带制作 Mastering Engineer：黄巍\n\
            [18450,2100]<0,2100,0>出品 Produced by：HOYO-MiX\n";
        let (lines, duration_secs, artist) = parse_krc(raw_krc);
        assert_eq!(lines.len(), 6);
        assert_eq!(artist.as_deref(), Some("HOYO-MiX"));
        assert_eq!(duration_secs, None);
    }

    #[test]
    fn authoritative_duration_overrides_guessed_lyric_duration() {
        assert_eq!(
            merge_resolved_duration(Some(94.1), None, Some(24.641)),
            Some(94.1)
        );
        assert_eq!(
            merge_resolved_duration(None, Some(112.0), Some(24.641)),
            Some(112.0)
        );
        assert_eq!(merge_resolved_duration(None, None, Some(180.0)), Some(180.0));
    }

    #[test]
    fn artist_matches_handles_multi_artist_punctuation_and_rejects_mismatch() {
        assert!(artist_matches("shameless. / Viznode", "shameless"));
        assert!(artist_matches("shameless. / Viznode", "Viznode feat. Guest"));
        assert!(artist_matches("Guiano / 理芽", "Guiano、理芽"));
        assert!(!artist_matches("shameless. / Viznode", "TWICE"));
        assert!(!artist_matches("HOYO-MiX", "周杰伦"));
    }

    #[test]
    fn match_queue_entries_rejects_same_title_different_artist() {
        let entries = vec![QueueTrackEntry {
            id: 999999,
            name: "windflower".to_string(),
            artists: vec!["Other Singer".to_string()],
            duration_secs: 200.0,
        }];
        assert_eq!(
            match_queue_entries(&entries, "windflower", "shameless. / Viznode", 190.0),
            None
        );

        let mixed = vec![
            QueueTrackEntry {
                id: 1,
                name: "windflower".to_string(),
                artists: vec!["Other Singer".to_string()],
                duration_secs: 200.0,
            },
            QueueTrackEntry {
                id: 2,
                name: "windflower".to_string(),
                artists: vec!["shameless.".to_string(), "Viznode".to_string()],
                duration_secs: 185.0,
            },
        ];
        assert_eq!(
            match_queue_entries(&mixed, "windflower", "shameless. / Viznode", 185.0),
            Some((2, 185.0))
        );
    }

    #[test]
    fn parse_netease_lyric_outcome_detects_nolyric_instrumental() {
        assert!(matches!(
            parse_netease_lyric_outcome(r#"{"nolyric":true,"lrc":{"lyric":""}}"#),
            NeteaseLyricOutcome::Instrumental
        ));
        assert!(matches!(
            parse_netease_lyric_outcome(
                r#"{"lrc":{"lyric":"[00:00.00] 作曲 : Rafael Morales\n[00:01.00]纯音乐，请欣赏\n"}}"#
            ),
            NeteaseLyricOutcome::Instrumental
        ));
    }

    #[test]
    fn lrc_header_extraction_and_source_label_formatting() {
        let raw = "[ti:windflower]\n[ar:shameless. / Viznode]\n[00:10.00]Hello\n";
        assert_eq!(
            extract_lrc_header(raw, "ar:").as_deref(),
            Some("shameless. / Viznode")
        );
        assert_eq!(extract_lrc_header(raw, "ti:").as_deref(), Some("windflower"));
        assert_eq!(candidate_provider_hint(0, ResolvedLang::Zh), "自动优选");
        assert_eq!(candidate_provider_hint(1, ResolvedLang::Zh), "酷狗在线");
        assert_eq!(candidate_provider_hint(2, ResolvedLang::Zh), "LrcApi");
        assert_eq!(candidate_provider_hint(3, ResolvedLang::Zh), "LRCLIB");
        assert_eq!(candidate_provider_hint(4, ResolvedLang::Zh), "网易云在线");
        assert_eq!(next_lyric_candidate_index(0), 1);
        assert_eq!(next_lyric_candidate_index(3), 4);
        assert_eq!(next_lyric_candidate_index(4), 0);
        assert_eq!(
            format_lyric_source_label("网易云纯音乐", ResolvedLang::En),
            "NetEase Instrumental"
        );
        assert_eq!(
            format_lyric_source_label(SMTC_LYRIC_SOURCE_NAME, ResolvedLang::En),
            "SMTC Live"
        );
        assert_eq!(
            format_lyric_source_label(NATIVE_APP_LYRIC_SOURCE_NAME, ResolvedLang::En),
            "Companion App"
        );
    }

    #[test]
    fn parse_smtc_lyric_text_strips_notes_splits_bilingual_and_ignores_placeholders() {
        let single = parse_smtc_lyric_text("  ♪ 沈むように溶けてゆくように  ").expect("single");
        assert_eq!(single.text, "沈むように溶けてゆくように");
        assert!(single.translation.is_none());

        let bilingual =
            parse_smtc_lyric_text("♪ 桜の匂いがします\r\n樱花散发着香气").expect("bilingual");
        assert_eq!(bilingual.text, "桜の匂いがします");
        assert_eq!(bilingual.translation.as_deref(), Some("樱花散发着香气"));

        assert!(parse_smtc_lyric_text("   ").is_none());
        assert!(parse_smtc_lyric_text("♪").is_none());
        assert!(parse_smtc_lyric_text("...").is_none());
        assert!(parse_smtc_lyric_text("———").is_none());
    }

    #[test]
    fn arbiter_prioritizes_native_over_smtc_over_external_and_blocks_interlude_fighting() {
        let mut arbiter = LyricSourceArbiter::default();
        let t0 = Instant::now();
        let ext = || {
            Some(ActiveLyric {
                text: "External Line".to_string(),
                translation: None,
                ruby: None,
                romaji: None,
                progress: 0.4,
                karaoke_char_progress: 0.4,
                line_index: 1,
            })
        };
        let smtc_line = LiveLyricLine {
            text: "SMTC Line 1".to_string(),
            translation: Some("SMTC 翻译".to_string()),
            ruby: None,
            romaji: None,
            progress: None,
            karaoke_progress: None,
        };

        // 1. Track starts with only ExternalFetched available
        let r1 = arbiter.resolve(
            "app||Song||Artist",
            0,
            None,
            false,
            None,
            ext(),
            "网易云在线",
            5.0,
            true,
            t0,
        );
        assert_eq!(r1.tier, Some(LyricSourceTier::ExternalFetched));
        assert_eq!(r1.active.as_ref().unwrap().text, "External Line");

        // 2. SMTC pushes a live lyric -> immediately promotes and locks SmtcLive
        let r2 = arbiter.resolve(
            "app||Song||Artist",
            0,
            None,
            true,
            Some(&smtc_line),
            ext(),
            "网易云在线",
            10.0,
            true,
            t0 + Duration::from_millis(500),
        );
        assert_eq!(r2.tier, Some(LyricSourceTier::SmtcLive));
        assert_eq!(r2.source_name, SMTC_LYRIC_SOURCE_NAME);
        assert_eq!(r2.active.as_ref().unwrap().text, "SMTC Line 1");

        // 3. Interlude: SMTC clears line temporarily -> MUST NOT fall back to ExternalFetched!
        let r3 = arbiter.resolve(
            "app||Song||Artist",
            0,
            None,
            true,
            None,
            ext(),
            "网易云在线",
            14.0,
            true,
            t0 + Duration::from_secs(4),
        );
        assert_eq!(r3.tier, Some(LyricSourceTier::SmtcLive));
        assert!(r3.active.is_none());

        // 4. Own companion software connects -> overrides SMTC immediately (highest priority)
        let native_feed = NativeAppLyricFeed {
            active: true,
            track_key: String::new(),
            source_name: "MyOwnPlayer".to_string(),
            lines: Vec::new(),
            live_line: Some(LiveLyricLine {
                text: "Native Highest Line".to_string(),
                translation: None,
                ruby: None,
                romaji: None,
                progress: Some(0.75),
                karaoke_progress: Some(0.8),
            }),
            updated_at: t0 + Duration::from_secs(5),
            ttl: Duration::from_secs(10),
            ..Default::default()
        };
        let r4 = arbiter.resolve(
            "app||Song||Artist",
            0,
            Some(&native_feed),
            true,
            Some(&smtc_line),
            ext(),
            "网易云在线",
            15.0,
            true,
            t0 + Duration::from_secs(5),
        );
        assert_eq!(r4.tier, Some(LyricSourceTier::NativeApp));
        assert_eq!(r4.source_name, "MyOwnPlayer");
        assert_eq!(r4.active.as_ref().unwrap().text, "Native Highest Line");
        assert!((r4.active.as_ref().unwrap().karaoke_char_progress - 0.8).abs() < 0.01);

        // 5. Own software TTL expires -> cleanly falls back to SMTC (not ExternalFetched)
        let r5 = arbiter.resolve(
            "app||Song||Artist",
            0,
            Some(&native_feed),
            true,
            Some(&smtc_line),
            ext(),
            "网易云在线",
            32.0,
            true,
            t0 + Duration::from_secs(20),
        );
        assert_eq!(r5.tier, Some(LyricSourceTier::SmtcLive));
        assert_eq!(r5.active.as_ref().unwrap().text, "SMTC Line 1");

        // 6. User manually clicks Reload/Alt (slot 1) -> yields to ExternalFetched
        let r6 = arbiter.resolve(
            "app||Song||Artist",
            1,
            None,
            true,
            Some(&smtc_line),
            ext(),
            "酷狗在线 KRC",
            33.0,
            true,
            t0 + Duration::from_secs(21),
        );
        assert_eq!(r6.tier, Some(LyricSourceTier::ExternalFetched));
        assert_eq!(r6.active.as_ref().unwrap().text, "External Line");

        // 7. New track resets sticky lock -> ExternalFetched works cleanly when new track has no SMTC lyrics
        let r7 = arbiter.resolve(
            "app||NextSong||Artist",
            0,
            None,
            false,
            None,
            ext(),
            "网易云在线",
            5.0,
            true,
            t0 + Duration::from_secs(25),
        );
        assert_eq!(r7.tier, Some(LyricSourceTier::ExternalFetched));
        assert_eq!(r7.active.as_ref().unwrap().text, "External Line");
    }

    #[test]
    fn netease_romalrc_and_inline_phonetic_formatting() {
        let json = r#"{
            "lrc":{"lyric":"[00:10.00]桜の匂いがします\n"},
            "tlyric":{"lyric":"[00:10.00]樱花散发着香气\n"},
            "romalrc":{"lyric":"[00:10.00]sakura no nioi ga shimasu\n"}
        }"#;
        let NeteaseLyricOutcome::Found(lines) = parse_netease_lyric_outcome(json) else {
            panic!("expected Found");
        };
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].translation.as_deref(), Some("樱花散发着香气"));
        assert_eq!(lines[0].romaji.as_deref(), Some("sakura no nioi ga shimasu"));
        assert_eq!(
            format_inline_lyric(
                &lines[0].text,
                lines[0].romaji.as_deref(),
                lines[0].translation.as_deref(),
                true
            ),
            "桜の匂いがします (sakura no nioi ga shimasu)  ·  樱花散发着香气"
        );
        assert_eq!(
            format_inline_lyric(
                &lines[0].text,
                lines[0].romaji.as_deref(),
                lines[0].translation.as_deref(),
                false
            ),
            "桜の匂いがします  ·  sakura no nioi ga shimasu"
        );
        assert_eq!(
            format_lyric_source_label("FurinaNCM · 纯音乐", ResolvedLang::En),
            "FurinaNCM · Instrumental"
        );
    }
}
