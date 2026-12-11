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
use std::time::{Duration, SystemTime};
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LyricLine {
    pub time_secs: f64,
    pub text: String,
    pub translation: Option<String>,
    #[serde(default)]
    pub words: Vec<LyricWord>,
}

#[derive(Debug, Clone)]
pub struct ActiveLyric {
    pub text: String,
    pub translation: Option<String>,
    pub progress: f32,
    pub karaoke_char_progress: f32,
    pub line_index: usize,
}

#[derive(Debug, Clone, Default)]
pub struct LyricsState {
    pub track_key: String,
    pub lines: Vec<LyricLine>,
    pub resolved_duration_secs: Option<f64>,
    pub resolved_artist: Option<String>,
    pub source_name: String,
    #[allow(dead_code)]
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
}

const LYRICS_CACHE_VERSION: u8 = 2;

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
                    let stale_krc =
                        cached.cache_version < LYRICS_CACHE_VERSION && cached.source_name.contains("KRC");
                    if !stale_krc && !cached.lines.is_empty() {
                        let mut changed = cached.cache_version < LYRICS_CACHE_VERSION;
                        if let Some(auth_dur) = authoritative_duration {
                            let mismatch = cached
                                .duration_secs
                                .is_none_or(|cd| (cd - auth_dur).abs() > 2.0);
                            if mismatch {
                                cached.duration_secs = Some(auth_dur);
                                changed = true;
                            }
                        }
                        cached.cache_version = LYRICS_CACHE_VERSION;
                        if changed {
                            if let Ok(json) = serde_json::to_string(&cached) {
                                let _ = fs::write(&path, json);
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
                let lines = fetch_netease_lyric_by_id(exact_id);
                if !lines.is_empty() {
                    result.lines = lines;
                    result.duration_secs = authoritative_duration.or((exact_dur > 5.0).then_some(exact_dur));
                    result.artist = resolved_artist.clone();
                    result.source_name = "网易云本地/精准匹配".to_string();
                }
            }
        }
    }

    // 3. Universal multi-provider online API lookup & candidate rotation
    if result.lines.is_empty() {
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

    let providers: [u8; 4] = if candidate_index == 0 {
        [0, 1, 2, 3]
    } else {
        match candidate_index % 4 {
            1 => [0, 2, 3, 1],
            2 => [2, 3, 0, 1],
            3 => [3, 0, 1, 2],
            _ => [1, 0, 2, 3],
        }
    };
    let netease_pick = candidate_index / 4;
    let kugou_pick = candidate_index / 4;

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
    let artist_norm = normalize_match_str(artist);

    if let (Some(hash), Ok(local)) = (target_hash, std::env::var("LOCALAPPDATA")) {
        let temp_krc = PathBuf::from(&local).join("Temp").join(format!("{hash}.krc"));
        if let Some(parsed) = try_parse_krc_file(&temp_krc, None) {
            return Some(parsed);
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

                if score > 0.0 && !artist_norm.is_empty() {
                    let fa_norm = normalize_match_str(fa);
                    if !fa_norm.is_empty()
                        && (fa_norm.contains(&artist_norm) || artist_norm.contains(&fa_norm))
                    {
                        score += 45.0;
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
                if matched {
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
            if !target_artist.is_empty() {
                let sa = normalize_match_str(singer);
                if !sa.is_empty() && (sa.contains(&target_artist) || target_artist.contains(&sa)) {
                    score += 40.0;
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
    let top = &cands[candidate_pick.min(cands.len() - 1)];
    let cand_dur = top["duration"]
        .as_f64()
        .filter(|&ms| ms > 5000.0)
        .map(|ms| ms / 1000.0);
    let id = top["id"].as_str().unwrap_or("");
    let accesskey = top["accesskey"].as_str().unwrap_or("");
    if id.is_empty() || accesskey.is_empty() {
        return CachedLyrics::default();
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
        return CachedLyrics::default();
    };
    let Ok(dl_val) = serde_json::from_str::<Value>(&dl_json) else {
        return CachedLyrics::default();
    };
    let Some(content_b64) = dl_val["content"].as_str() else {
        return CachedLyrics::default();
    };
    let Some(raw_bytes) = base64_decode(content_b64) else {
        return CachedLyrics::default();
    };
    let Some(krc_text) = decrypt_krc(&raw_bytes) else {
        return CachedLyrics::default();
    };
    let (lines, dur, ar) = parse_krc(&krc_text);
    CachedLyrics {
        lines,
        duration_secs: dur.or(cand_dur),
        artist: ar,
        source_name: "酷狗在线 KRC".to_string(),
        cache_version: LYRICS_CACHE_VERSION,
    }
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
    let target_artist = normalize_match_str(artist);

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
        if !target_artist.is_empty() {
            let artist_match = e.artists.iter().any(|a| {
                let na = normalize_match_str(a);
                !na.is_empty() && (target_artist.contains(&na) || na.contains(&target_artist))
            });
            if artist_match {
                score += 45.0;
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
                    '/' | '·' | '-' | '—' | '(' | ')' | '（' | '）' | '[' | ']' | '【' | '】' | '\'' | '"' | '’'
                )
        })
        .collect()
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

fn fetch_netease_lyric_by_id(song_id: u64) -> Vec<LyricLine> {
    if let Some(local_lines) = try_load_netease_local_lyric(song_id) {
        if !local_lines.is_empty() {
            return local_lines;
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
        return Vec::new();
    };
    parse_netease_lyric_json(&lyric_json)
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
    let target_artist_norm = normalize_match_str(artist);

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
                primary_artist = artists
                    .first()
                    .and_then(|a| a["name"].as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                if !target_artist_norm.is_empty() {
                    let matched_artist = artists.iter().any(|a| {
                        let an = normalize_match_str(a["name"].as_str().unwrap_or(""));
                        !an.is_empty()
                            && (target_artist_norm.contains(&an) || an.contains(&target_artist_norm))
                    });
                    if matched_artist {
                        score += 45.0;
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
        if let Some(&(_, song_id, dur_s, ref ar)) = scored.get(candidate_pick) {
            let lines = fetch_netease_lyric_by_id(song_id);
            if !lines.is_empty() {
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

fn parse_netease_lyric_json(raw: &str) -> Vec<LyricLine> {
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    let trans_raw = val["tlyric"]["lyric"].as_str().unwrap_or("");
    let trans = parse_lrc(trans_raw);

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
        return yrc_lines;
    }

    let orig_raw = val["lrc"]["lyric"].as_str().unwrap_or("");
    let orig = parse_lrc(orig_raw);
    if orig.is_empty() {
        return Vec::new();
    }
    merge_bilingual(&orig, &trans)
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
    CachedLyrics {
        lines,
        duration_secs: None,
        artist: (!artist.trim().is_empty()).then(|| artist.trim().to_string()),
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

    for item in items {
        let track_norm = normalize_match_str(item["trackName"].as_str().unwrap_or(""));
        if track_norm.is_empty()
            || (!track_norm.contains(&target_title_norm) && !target_title_norm.contains(&track_norm))
        {
            continue;
        }
        let dur = item["duration"].as_f64().unwrap_or(0.0);
        if duration_secs > 5.0 && dur > 5.0 && (dur - duration_secs).abs() > 5.0 {
            continue;
        }
        if let Some(synced) = item["syncedLyrics"].as_str() {
            let orig = parse_lrc(synced);
            if !orig.is_empty() {
                let ar = item["artistName"]
                    .as_str()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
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

fn is_credit_line(text: &str) -> bool {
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
        let total_u16: usize = cur.words.iter().map(|w| w.text.encode_utf16().count()).sum();
        if total_u16 > 0 {
            let mut sung = 0.0f64;
            for w in &cur.words {
                let wu = w.text.encode_utf16().count() as f64;
                if pos >= w.end_secs {
                    sung += wu;
                } else if pos > w.start_secs {
                    let wdur = (w.end_secs - w.start_secs).max(0.05);
                    sung += wu * ((pos - w.start_secs) / wdur).clamp(0.0, 1.0);
                }
            }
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
            words: vec![
                LyricWord {
                    start_secs: 10.0,
                    end_secs: 11.0,
                    text: "AB".to_string(),
                },
                LyricWord {
                    start_secs: 12.0,
                    end_secs: 14.0,
                    text: "CD".to_string(),
                },
            ],
        }];
        let active_mid = find_active_lyric(&lines, 11.5).expect("paused between AB and CD");
        assert!((active_mid.karaoke_char_progress - 0.5).abs() < 0.02);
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
                words: Vec::new(),
            },
            LyricLine {
                time_secs: 14.0,
                text: "Line 2".to_string(),
                translation: Some("第二行".to_string()),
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
}
