use crate::lyrics::{
    is_credit_line, is_instrumental_notice_line, LyricLine, LyricWord, NativeAppLyricFeed,
    SharedNativeLyrics, NATIVE_APP_LYRIC_SOURCE_NAME,
};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_BROKEN_PIPE, ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::Storage::FileSystem::{ReadFile, PIPE_ACCESS_INBOUND};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};

/// Well-known local-only Windows Named Pipe for Tier 1 native companion software feeds.
pub const NATIVE_LYRIC_PIPE_NAME: &str = r"\\.\pipe\LumenBar.NativeLyricFeed.v1";

const MAX_LINE_BYTES: usize = 2 * 1024 * 1024;
const PIPE_BUF_BYTES: u32 = 64 * 1024;
const DEFAULT_TTL_MS: u64 = 12_000;
const MIN_TTL_MS: u64 = 4_000;
const MAX_TTL_MS: u64 = 60_000;
const MAX_TRANSIT_COMPENSATION_MS: u64 = 250;

static NEXT_CONN_ID: AtomicU64 = AtomicU64::new(1);

fn default_v1() -> u8 {
    1
}

fn default_rate() -> f64 {
    1.0
}

fn default_ttl_ms() -> u64 {
    DEFAULT_TTL_MS
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WireLyricWord {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ruby: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub romaji: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WireLyricLine {
    pub start_ms: u64,
    #[serde(default)]
    pub end_ms: u64,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ruby: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub romaji: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub words: Vec<WireLyricWord>,
}

/// NDJSON wire protocol (v1) accepted on `NATIVE_LYRIC_PIPE_NAME`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NativeFeedMessage {
    /// Full track payload with parsed YRC/TTML/LRC lines, translations, ruby/romaji phonetics,
    /// instrumental flag, and libmpv clock anchor.
    Track {
        #[serde(default = "default_v1")]
        v: u8,
        source_name: String,
        #[serde(default)]
        app_id: String,
        track_id: String,
        title: String,
        artist: String,
        #[serde(default)]
        album: String,
        duration_ms: u64,
        position_ms: u64,
        #[serde(default)]
        host_timestamp_ms: u64,
        playing: bool,
        #[serde(default = "default_rate")]
        playback_rate: f64,
        #[serde(default)]
        lyric_format: String,
        #[serde(default)]
        has_lyrics: bool,
        #[serde(default)]
        instrumental: bool,
        #[serde(default)]
        lines: Vec<WireLyricLine>,
        #[serde(default = "default_ttl_ms")]
        ttl_ms: u64,
    },
    /// Lightweight clock anchor / play-pause / seek / playback-rate / heartbeat packet.
    Clock {
        #[serde(default = "default_v1")]
        v: u8,
        #[serde(default)]
        track_id: String,
        position_ms: u64,
        #[serde(default)]
        duration_ms: u64,
        #[serde(default)]
        host_timestamp_ms: u64,
        playing: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        playback_rate: Option<f64>,
        #[serde(default = "default_ttl_ms")]
        ttl_ms: u64,
    },
    /// Clean disconnect / playback idle signal.
    Clear {
        #[serde(default = "default_v1")]
        v: u8,
    },
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn clean_optional_field(raw: Option<String>, exclude_if_eq: &str) -> Option<String> {
    raw.map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s != exclude_if_eq)
}

fn synthesize_ruby_from_words(words: &[LyricWord], line_text: &str) -> Option<String> {
    if !words.iter().any(|w| w.ruby.is_some()) {
        return None;
    }
    let mut joined = String::new();
    for w in words {
        if let Some(ref r) = w.ruby {
            joined.push_str(r);
        } else {
            joined.push_str(&w.text);
        }
    }
    let trimmed = joined.trim().to_string();
    if trimmed.is_empty() || trimmed == line_text {
        None
    } else {
        Some(trimmed)
    }
}

fn synthesize_romaji_from_words(words: &[LyricWord], line_text: &str) -> Option<String> {
    if !words.iter().any(|w| w.romaji.is_some()) {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for w in words {
        if let Some(ref r) = w.romaji {
            let rt = r.trim();
            if !rt.is_empty() {
                parts.push(rt);
            }
        }
    }
    let joined = parts.join(" ");
    if joined.is_empty() || joined == line_text {
        None
    } else {
        Some(joined)
    }
}

fn convert_wire_lines(wire: Vec<WireLyricLine>) -> Vec<LyricLine> {
    let mut out: Vec<LyricLine> = wire
        .into_iter()
        .filter_map(|line| {
            let text = line.text.trim().to_string();
            if text.is_empty() {
                return None;
            }
            let translation = clean_optional_field(line.translation, &text);
            let explicit_ruby = clean_optional_field(line.ruby, &text);
            let explicit_romaji = clean_optional_field(line.romaji, &text);

            let mut words: Vec<LyricWord> = line
                .words
                .into_iter()
                .filter(|w| !w.text.is_empty())
                .map(|w| {
                    let end_ms = w.end_ms.max(w.start_ms);
                    let word_ruby = w.ruby.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
                    let word_romaji = w
                        .romaji
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty());
                    LyricWord {
                        start_secs: w.start_ms as f64 / 1000.0,
                        end_secs: end_ms as f64 / 1000.0,
                        text: w.text,
                        ruby: word_ruby,
                        romaji: word_romaji,
                    }
                })
                .collect();

            // Trim trailing spaces on the final word so UTF-16 char weights match `text`
            while let Some(last) = words.last_mut() {
                let trimmed = last.text.trim_end();
                if trimmed.is_empty() {
                    words.pop();
                } else {
                    if trimmed.len() != last.text.len() {
                        last.text = trimmed.to_string();
                    }
                    break;
                }
            }

            let ruby = explicit_ruby.or_else(|| synthesize_ruby_from_words(&words, &text));
            let romaji = explicit_romaji.or_else(|| synthesize_romaji_from_words(&words, &text));

            Some(LyricLine {
                time_secs: line.start_ms as f64 / 1000.0,
                text,
                translation,
                ruby,
                romaji,
                words,
            })
        })
        .collect();

    out.sort_by(|a, b| {
        a.time_secs
            .partial_cmp(&b.time_secs)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out
}

fn compensate_position_secs(
    position_ms: u64,
    duration_secs: f64,
    host_timestamp_ms: u64,
    now_unix_ms: u64,
    playing: bool,
    playback_rate: f64,
) -> f64 {
    let base = position_ms as f64 / 1000.0;
    let rate = playback_rate.clamp(0.25, 4.0);
    let transit_secs = if playing && host_timestamp_ms > 0 && now_unix_ms >= host_timestamp_ms {
        let delta_ms = (now_unix_ms - host_timestamp_ms).min(MAX_TRANSIT_COMPENSATION_MS);
        (delta_ms as f64 / 1000.0) * rate
    } else {
        0.0
    };
    let pos = base + transit_secs;
    if duration_secs > 0.5 {
        pos.clamp(0.0, duration_secs)
    } else {
        pos.max(0.0)
    }
}

/// Applies one decoded wire message onto `NativeAppLyricFeed`.
pub fn apply_native_feed_message(
    feed: &mut NativeAppLyricFeed,
    msg: NativeFeedMessage,
    conn_id: u64,
    now: Instant,
    now_ms: u64,
) -> bool {
    match msg {
        NativeFeedMessage::Track {
            source_name,
            app_id,
            track_id,
            title,
            artist,
            duration_ms,
            position_ms,
            host_timestamp_ms,
            playing,
            playback_rate,
            lyric_format,
            has_lyrics,
            instrumental,
            lines,
            ttl_ms,
            ..
        } => {
            let clean_title = title.trim().to_string();
            if clean_title.is_empty() {
                feed.clear_if_owner(conn_id);
                return false;
            }
            let clean_source = {
                let s = source_name.trim();
                if s.is_empty() {
                    NATIVE_APP_LYRIC_SOURCE_NAME.to_string()
                } else {
                    s.to_string()
                }
            };
            let rate = if playback_rate.is_finite() && playback_rate > 0.0 {
                playback_rate.clamp(0.25, 4.0)
            } else {
                1.0
            };
            let duration_secs = duration_ms as f64 / 1000.0;
            let anchor_pos_secs = compensate_position_secs(
                position_ms,
                duration_secs,
                host_timestamp_ms,
                now_ms,
                playing,
                rate,
            );
            let clean_format = lyric_format.trim().to_ascii_lowercase();
            let is_instrumental = instrumental || clean_format == "instrumental";
            let mut converted_lines = convert_wire_lines(lines);
            if is_instrumental
                && converted_lines
                    .iter()
                    .all(|l| is_credit_line(&l.text) || is_instrumental_notice_line(&l.text))
            {
                converted_lines.clear();
            }

            feed.active = true;
            feed.conn_id = conn_id;
            feed.track_key.clear();
            feed.source_name = clean_source;
            feed.app_id = app_id.trim().to_string();
            feed.track_id = track_id.trim().to_string();
            feed.title = clean_title;
            feed.artist = artist.trim().to_string();
            feed.lyric_format = clean_format;
            feed.has_lyrics = has_lyrics || !converted_lines.is_empty();
            feed.instrumental = is_instrumental;
            feed.lines = converted_lines;
            feed.live_line = None;
            feed.has_clock = true;
            feed.anchor_pos_secs = anchor_pos_secs;
            feed.anchor_instant = now;
            feed.duration_secs = duration_secs;
            feed.is_playing = playing;
            feed.playback_rate = rate;
            feed.updated_at = now;
            feed.ttl = Duration::from_millis(ttl_ms.clamp(MIN_TTL_MS, MAX_TTL_MS));
            true
        }
        NativeFeedMessage::Clock {
            track_id,
            position_ms,
            duration_ms,
            host_timestamp_ms,
            playing,
            playback_rate,
            ttl_ms,
            ..
        } => {
            if !feed.active {
                return false;
            }
            let tid = track_id.trim();
            if !tid.is_empty() && !feed.track_id.is_empty() && tid != feed.track_id {
                return false;
            }
            let rate = match playback_rate {
                Some(r) if r.is_finite() && r > 0.0 => r.clamp(0.25, 4.0),
                _ => feed.playback_rate.clamp(0.25, 4.0),
            };
            if duration_ms > 0 {
                feed.duration_secs = duration_ms as f64 / 1000.0;
            }
            feed.anchor_pos_secs = compensate_position_secs(
                position_ms,
                feed.duration_secs,
                host_timestamp_ms,
                now_ms,
                playing,
                rate,
            );
            feed.anchor_instant = now;
            feed.has_clock = true;
            feed.is_playing = playing;
            feed.playback_rate = rate;
            feed.conn_id = conn_id;
            feed.updated_at = now;
            feed.ttl = Duration::from_millis(ttl_ms.clamp(MIN_TTL_MS, MAX_TTL_MS));
            true
        }
        NativeFeedMessage::Clear { .. } => {
            feed.clear_if_owner(conn_id);
            true
        }
    }
}

/// Spawns the background Windows Named Pipe server on `NATIVE_LYRIC_PIPE_NAME`.
pub fn spawn_native_lyric_pipe_server(shared: SharedNativeLyrics) {
    spawn_native_lyric_pipe_server_on(NATIVE_LYRIC_PIPE_NAME.to_string(), shared);
}

/// Spawns the Named Pipe server on an arbitrary pipe path (also used by integration tests).
pub fn spawn_native_lyric_pipe_server_on(pipe_name: String, shared: SharedNativeLyrics) {
    let _ = thread::Builder::new()
        .name("lumen-native-lyric-pipe".to_string())
        .spawn(move || {
            run_pipe_server_loop(&pipe_name, &shared);
        });
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn run_pipe_server_loop(pipe_name: &str, shared: &SharedNativeLyrics) {
    let wide_name = to_wide_null(pipe_name);
    let mut read_buf = vec![0u8; 16 * 1024];
    let mut line_buf: Vec<u8> = Vec::with_capacity(8192);

    loop {
        let pipe: HANDLE = unsafe {
            CreateNamedPipeW(
                PCWSTR(wide_name.as_ptr()),
                PIPE_ACCESS_INBOUND,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                4,
                PIPE_BUF_BYTES,
                PIPE_BUF_BYTES,
                0,
                None,
            )
        };
        if pipe == INVALID_HANDLE_VALUE || pipe.is_invalid() {
            thread::sleep(Duration::from_millis(1000));
            continue;
        }

        loop {
            let connected = unsafe {
                match ConnectNamedPipe(pipe, None) {
                    Ok(()) => true,
                    Err(_) => GetLastError() == ERROR_PIPE_CONNECTED,
                }
            };
            if !connected {
                thread::sleep(Duration::from_millis(200));
                break;
            }

            let conn_id = NEXT_CONN_ID.fetch_add(1, Ordering::Relaxed);
            line_buf.clear();
            let mut oversized = false;
            let mut received_any = false;

            loop {
                let mut bytes_read = 0u32;
                let ok = unsafe { ReadFile(pipe, Some(&mut read_buf), Some(&mut bytes_read), None) };
                if ok.is_err() || bytes_read == 0 {
                    let err = unsafe { GetLastError() };
                    let _ = err == ERROR_BROKEN_PIPE;
                    break;
                }
                let chunk = &read_buf[..bytes_read as usize];
                for &b in chunk {
                    if b == b'\n' {
                        if !oversized && !line_buf.is_empty() {
                            if line_buf.last() == Some(&b'\r') {
                                line_buf.pop();
                            }
                            if let Ok(msg) = serde_json::from_slice::<NativeFeedMessage>(&line_buf) {
                                received_any = true;
                                let mut guard = shared.lock();
                                apply_native_feed_message(
                                    &mut guard,
                                    msg,
                                    conn_id,
                                    Instant::now(),
                                    now_unix_ms(),
                                );
                            }
                        }
                        line_buf.clear();
                        oversized = false;
                    } else if !oversized {
                        if line_buf.len() < MAX_LINE_BYTES {
                            line_buf.push(b);
                        } else {
                            oversized = true;
                            line_buf.clear();
                        }
                    }
                }
            }

            if received_any {
                shared.lock().clear_if_owner(conn_id);
            }
            unsafe {
                let _ = DisconnectNamedPipe(pipe);
            }
        }

        unsafe {
            let _ = CloseHandle(pipe);
        }
    }
}

/// Normalizes an app identifier or process/AUMID string for case- and punctuation-insensitive matching.
pub fn normalize_app_token(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Detects opaque Windows autogenerated shortcut AUMIDs (`Microsoft.AutoGenerated.{GUID}`).
pub fn is_autogenerated_aumid(smtc_source_id: &str) -> bool {
    smtc_source_id
        .trim()
        .to_ascii_lowercase()
        .starts_with("microsoft.autogenerated.")
}

/// Helper used by `NativeAppLyricFeed::matches_track` to match source IDs like `furina-ncm.exe`
/// or `com.furina.ncm` against `app_id = "furina-ncm"` / `source_name = "FurinaNCM"`.
pub fn native_app_matches_source(app_id: &str, source_name: &str, smtc_source_id: &str) -> bool {
    let smtc_norm = normalize_app_token(smtc_source_id);
    if smtc_norm.is_empty() {
        return true;
    }
    let id_norm = normalize_app_token(app_id);
    if !id_norm.is_empty() && (smtc_norm.contains(&id_norm) || id_norm.contains(&smtc_norm)) {
        return true;
    }
    let src_norm = normalize_app_token(source_name);
    if !src_norm.is_empty() && (smtc_norm.contains(&src_norm) || src_norm.contains(&smtc_norm)) {
        return true;
    }
    // Check base token before any " · " suffix (e.g. "FurinaNCM · YRC" -> "furinancm")
    if let Some((head, _)) = source_name.split_once('·') {
        let head_norm = normalize_app_token(head);
        if !head_norm.is_empty()
            && (smtc_norm.contains(&head_norm) || head_norm.contains(&smtc_norm))
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lyrics::{create_native_lyrics_slot, find_active_lyric, LyricSourceArbiter, LyricSourceTier};
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::sync::Arc;

    #[test]
    fn wire_track_clock_and_clear_lifecycle_with_transit_compensation() {
        let mut feed = NativeAppLyricFeed::default();
        let t0 = Instant::now();
        let msg = NativeFeedMessage::Track {
            v: 1,
            source_name: "FurinaNCM".to_string(),
            app_id: "furina-ncm".to_string(),
            track_id: "20999".to_string(),
            title: "La Vaguelette".to_string(),
            artist: "HOYO-MiX".to_string(),
            album: "Fontaine OST".to_string(),
            duration_ms: 180_000,
            position_ms: 10_000,
            host_timestamp_ms: 1_700_000_000_000,
            playing: true,
            playback_rate: 1.0,
            lyric_format: "yrc".to_string(),
            has_lyrics: true,
            instrumental: false,
            lines: vec![WireLyricLine {
                start_ms: 10_000,
                end_ms: 13_000,
                text: "Si je suis".to_string(),
                translation: Some("若我化作".to_string()),
                ruby: None,
                romaji: None,
                words: vec![
                    WireLyricWord {
                        start_ms: 10_000,
                        end_ms: 11_000,
                        text: "Si ".to_string(),
                        ruby: None,
                        romaji: None,
                    },
                    WireLyricWord {
                        start_ms: 11_000,
                        end_ms: 12_000,
                        text: "je ".to_string(),
                        ruby: None,
                        romaji: None,
                    },
                    WireLyricWord {
                        start_ms: 12_000,
                        end_ms: 13_000,
                        text: "suis ".to_string(),
                        ruby: None,
                        romaji: None,
                    },
                ],
            }],
            ttl_ms: 12_000,
        };

        // 40ms transit time -> anchor compensates to 10.04s
        assert!(apply_native_feed_message(
            &mut feed,
            msg,
            1,
            t0,
            1_700_000_000_040
        ));
        assert!(feed.active);
        assert_eq!(feed.display_source_name(), "FurinaNCM · YRC");
        assert!((feed.anchor_pos_secs - 10.04).abs() < 0.005);
        // Trailing space on final word was trimmed cleanly
        assert_eq!(feed.lines[0].words[2].text, "suis");

        // Matches FurinaNCM SMTC track key, rejects other apps (multi-app safety)
        assert!(feed.matches_track("furina-ncm.exe||La Vaguelette||HOYO-MiX", t0));
        assert!(feed.matches_track("D:\\Apps\\FurinaNCM\\furina-ncm.exe||La Vaguelette||", t0));
        assert!(feed.matches_track("Microsoft.AutoGenerated.{1234}||La Vaguelette||HOYO-MiX", t0));
        assert!(!feed.matches_track("Microsoft.AutoGenerated.{1234}||La Vaguelette||OtherArtist", t0));
        assert!(!feed.matches_track("chrome.exe||La Vaguelette||HOYO-MiX", t0));
        assert!(!feed.matches_track("furina-ncm.exe||Other Song||HOYO-MiX", t0));

        // 500ms later, 60fps clock extrapolates smoothly to ~10.54s
        let pos = feed
            .current_position_secs(t0 + Duration::from_millis(500))
            .unwrap();
        assert!((pos - 10.54).abs() < 0.01);

        // Clock seek to 12.5s paused -> freezes cleanly
        let clock = NativeFeedMessage::Clock {
            v: 1,
            track_id: "20999".to_string(),
            position_ms: 12_500,
            duration_ms: 180_000,
            host_timestamp_ms: 1_700_000_001_000,
            playing: false,
            playback_rate: Some(1.0),
            ttl_ms: 12_000,
        };
        assert!(apply_native_feed_message(
            &mut feed,
            clock,
            1,
            t0 + Duration::from_secs(1),
            1_700_000_001_020
        ));
        let paused_pos = feed
            .current_position_secs(t0 + Duration::from_secs(3))
            .unwrap();
        assert!((paused_pos - 12.5).abs() < 0.005);

        // Clear deactivates immediately
        assert!(apply_native_feed_message(
            &mut feed,
            NativeFeedMessage::Clear { v: 1 },
            1,
            t0 + Duration::from_secs(4),
            1_700_000_004_000
        ));
        assert!(!feed.active);
    }

    #[test]
    fn named_pipe_end_to_end_delivers_yrc_and_auto_clears_on_disconnect() {
        let pipe_name = format!(
            r"\\.\pipe\LumenBar.NativeLyricFeed.test.{}",
            std::process::id()
        );
        let shared = create_native_lyrics_slot();
        spawn_native_lyric_pipe_server_on(pipe_name.clone(), Arc::clone(&shared));

        // Retry opening pipe briefly while server thread enters ConnectNamedPipe
        let mut client = None;
        for _ in 0..40 {
            if let Ok(f) = OpenOptions::new().write(true).open(&pipe_name) {
                client = Some(f);
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
        let mut client = client.expect("pipe server should accept local client");

        let track_msg = NativeFeedMessage::Track {
            v: 1,
            source_name: "FurinaNCM".to_string(),
            app_id: "furina-ncm".to_string(),
            track_id: "42".to_string(),
            title: "轻涟".to_string(),
            artist: "HOYO-MiX".to_string(),
            album: "枫丹".to_string(),
            duration_ms: 210_000,
            position_ms: 11_000,
            host_timestamp_ms: now_unix_ms(),
            playing: true,
            playback_rate: 1.0,
            lyric_format: "yrc".to_string(),
            has_lyrics: true,
            instrumental: false,
            lines: vec![WireLyricLine {
                start_ms: 10_000,
                end_ms: 14_000,
                text: "轻轻涟漪".to_string(),
                translation: Some("Gentle ripples".to_string()),
                ruby: None,
                romaji: None,
                words: vec![
                    WireLyricWord {
                        start_ms: 10_000,
                        end_ms: 12_000,
                        text: "轻轻".to_string(),
                        ruby: None,
                        romaji: None,
                    },
                    WireLyricWord {
                        start_ms: 12_000,
                        end_ms: 14_000,
                        text: "涟漪".to_string(),
                        ruby: None,
                        romaji: None,
                    },
                ],
            }],
            ttl_ms: 12_000,
        };
        let mut payload = serde_json::to_string(&track_msg).unwrap();
        payload.push('\n');
        client.write_all(payload.as_bytes()).unwrap();
        client.flush().unwrap();

        let mut received = false;
        for _ in 0..40 {
            if shared.lock().active {
                received = true;
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(received, "lumen-bar should receive Track payload over Named Pipe");

        // Verify Tier 1 arbiter resolution & YRC karaoke progress
        {
            let feed = shared.lock().clone();
            let mut arbiter = LyricSourceArbiter::default();
            let resolved = arbiter.resolve(
                "furina-ncm.exe||轻涟||HOYO-MiX",
                0,
                Some(&feed),
                true,
                None,
                None,
                "",
                12.0,
                true,
                Instant::now(),
            );
            assert_eq!(resolved.tier, Some(LyricSourceTier::NativeApp));
            assert_eq!(resolved.source_name, "FurinaNCM · YRC");
            assert!(!resolved.instrumental);
            let active = resolved.active.expect("active YRC line");
            assert_eq!(active.text, "轻轻涟漪");
            assert_eq!(active.translation.as_deref(), Some("Gentle ripples"));
            assert!((active.karaoke_char_progress - 0.5).abs() < 0.05);

            let active2 = find_active_lyric(&feed.lines, 13.0).unwrap();
            assert!((active2.karaoke_char_progress - 0.75).abs() < 0.05);
        }

        // Dropping client breaks pipe -> server auto-clears active state
        drop(client);
        let mut cleared = false;
        for _ in 0..40 {
            if !shared.lock().active {
                cleared = true;
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(cleared, "broken pipe must immediately deactivate NativeAppLyricFeed");
    }

    #[test]
    fn v1_protocol_backcompat_phonetics_instrumental_and_playback_rate() {
        // 1. Legacy v1 JSON (without ruby / romaji / instrumental / playback_rate) still parses
        let legacy_json = r#"{"type":"track","v":1,"source_name":"FurinaNCM","app_id":"furina-ncm","track_id":"1","title":"Song","artist":"Art","duration_ms":120000,"position_ms":5000,"playing":true,"lyric_format":"lrc","has_lyrics":true,"lines":[{"start_ms":5000,"text":"Hello"}]}"#;
        let legacy_msg: NativeFeedMessage = serde_json::from_str(legacy_json).unwrap();
        let mut feed = NativeAppLyricFeed::default();
        let t0 = Instant::now();
        assert!(apply_native_feed_message(&mut feed, legacy_msg, 1, t0, 100_000));
        assert!(!feed.instrumental);
        assert!((feed.playback_rate - 1.0).abs() < 1e-6);
        assert!(feed.lines[0].ruby.is_none());
        assert!(feed.lines[0].romaji.is_none());

        // 2. Extended v1 JSON with word-level ruby & romaji + 1.5x playback_rate
        let jp_json = r#"{"type":"track","v":1,"source_name":"FurinaNCM","app_id":"furina-ncm","track_id":"2","title":"桜","artist":"Guiano","duration_ms":200000,"position_ms":10000,"host_timestamp_ms":200000,"playing":true,"playback_rate":1.5,"lyric_format":"ttml","has_lyrics":true,"lines":[{"start_ms":10000,"end_ms":14000,"text":"桜の匂い","translation":"樱花的香气","words":[{"start_ms":10000,"end_ms":11500,"text":"桜","ruby":"さくら","romaji":"sakura"},{"start_ms":11500,"end_ms":12000,"text":"の","romaji":"no"},{"start_ms":12000,"end_ms":14000,"text":"匂い","ruby":"におい","romaji":"nioi"}]}]}"#;
        let jp_msg: NativeFeedMessage = serde_json::from_str(jp_json).unwrap();
        assert!(apply_native_feed_message(&mut feed, jp_msg, 2, t0, 200_040));
        assert_eq!(feed.display_source_name(), "FurinaNCM · TTML");
        assert!((feed.playback_rate - 1.5).abs() < 1e-6);
        // 40ms transit * 1.5x = 60ms compensation -> 10.06s
        assert!((feed.anchor_pos_secs - 10.06).abs() < 0.005);
        // Synthesized line-level ruby & romaji from word annotations
        assert_eq!(feed.lines[0].ruby.as_deref(), Some("さくらのにおい"));
        assert_eq!(feed.lines[0].romaji.as_deref(), Some("sakura no nioi"));
        // 1.0s real time at 1.5x advances 1.5s song time -> 11.56s
        let pos_1s = feed.current_position_secs(t0 + Duration::from_secs(1)).unwrap();
        assert!((pos_1s - 11.56).abs() < 0.01);

        // Heartbeat Clock omitting playback_rate preserves active 1.5x rate
        let clock_omit_rate: NativeFeedMessage = serde_json::from_str(
            r#"{"type":"clock","v":1,"track_id":"2","position_ms":12000,"playing":true}"#,
        )
        .unwrap();
        assert!(apply_native_feed_message(
            &mut feed,
            clock_omit_rate,
            2,
            t0 + Duration::from_secs(2),
            202_000
        ));
        assert!((feed.playback_rate - 1.5).abs() < 1e-6);

        // 3. Instrumental track payload sets instrumental flag and resolves via arbiter
        let inst_json = r#"{"type":"track","v":1,"source_name":"FurinaNCM","app_id":"furina-ncm","track_id":"3","title":"Fontaine Theme","artist":"HOYO-MiX","duration_ms":180000,"position_ms":5000,"playing":true,"instrumental":true,"lines":[{"start_ms":0,"text":"纯音乐，请欣赏"}]}"#;
        let inst_msg: NativeFeedMessage = serde_json::from_str(inst_json).unwrap();
        assert!(apply_native_feed_message(&mut feed, inst_msg, 3, t0, 300_000));
        assert!(feed.instrumental);
        assert!(feed.lines.is_empty());
        assert_eq!(feed.display_source_name(), "FurinaNCM · 纯音乐");

        let mut arbiter = LyricSourceArbiter::default();
        let resolved = arbiter.resolve(
            "furina-ncm.exe||Fontaine Theme||HOYO-MiX",
            0,
            Some(&feed),
            false,
            None,
            None,
            "",
            5.0,
            true,
            t0,
        );
        assert_eq!(resolved.tier, Some(LyricSourceTier::NativeApp));
        assert!(resolved.instrumental);
        assert!(resolved.active.is_none());
    }
}
