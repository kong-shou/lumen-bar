use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread;
use std::time::SystemTime;
use windows::core::{w, PCWSTR};
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LyricLine {
    pub time_secs: f64,
    pub text: String,
    pub translation: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ActiveLyric {
    pub text: String,
    pub translation: Option<String>,
    pub progress: f32,
    #[allow(dead_code)]
    pub line_index: usize,
}

#[derive(Debug, Clone, Default)]
pub struct LyricsState {
    pub track_key: String,
    pub lines: Vec<LyricLine>,
    #[allow(dead_code)]
    pub loaded: bool,
}

#[derive(Debug, Clone)]
pub struct LyricQuery {
    pub track_key: String,
    pub title: String,
    pub artist: String,
    pub duration_secs: f64,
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
                if req.track_key == last_requested_key || req.title.trim().is_empty() {
                    continue;
                }
                last_requested_key = req.track_key.clone();

                *shared_bg.lock() = LyricsState {
                    track_key: req.track_key.clone(),
                    lines: Vec::new(),
                    loaded: false,
                };

                let lines = fetch_or_load_lyrics(&req, &mut queue_cache);
                let mut guard = shared_bg.lock();
                if guard.track_key == req.track_key {
                    guard.lines = lines;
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
    let versioned_key = format!("v2||{track_key}");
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

fn fetch_or_load_lyrics(req: &LyricQuery, queue_cache: &mut PlayingListCache) -> Vec<LyricLine> {
    // 1. Check LumenBar v2 disk cache
    if let Some(path) = cache_path_for(&req.track_key) {
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(cached) = serde_json::from_str::<Vec<LyricLine>>(&raw) {
                if !cached.is_empty() {
                    return cached;
                }
            }
        }
    }

    // 2. Exact NetEase local queue ID lookup -> direct /api/song/lyric
    let mut lines = Vec::new();
    if let Some(exact_id) = lookup_netease_playing_list_id(
        &req.title,
        &req.artist,
        req.duration_secs,
        queue_cache,
    ) {
        lines = fetch_netease_lyric_by_id(exact_id);
    }

    // 3. Strict online NetEase search fallback
    if lines.is_empty() {
        lines = fetch_netease_lyrics_online(&req.title, &req.artist, req.duration_secs);
    }

    // 4. Strict LRCLIB fallback
    if lines.is_empty() {
        lines = fetch_lrclib_lyrics(&req.title, &req.artist, req.duration_secs);
    }

    if !lines.is_empty() {
        if let Some(path) = cache_path_for(&req.track_key) {
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if let Ok(json) = serde_json::to_string(&lines) {
                let _ = fs::write(path, json);
            }
        }
    }

    lines
}

fn lookup_netease_playing_list_id(
    title: &str,
    artist: &str,
    duration_secs: f64,
    cache: &mut PlayingListCache,
) -> Option<u64> {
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
) -> Option<u64> {
    let target_title = normalize_match_str(title);
    if target_title.is_empty() {
        return None;
    }
    let target_artist = normalize_match_str(artist);

    let mut best: Option<(u64, f64)> = None;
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

        if score >= 70.0 && best.map_or(true, |(_, bs)| score > bs) {
            best = Some((e.id, score));
        }
    }
    best.map(|(id, _)| id)
}

fn normalize_match_str(s: &str) -> String {
    s.trim()
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '/' && *c != '·' && *c != '-')
        .collect()
}

fn fetch_netease_lyric_by_id(song_id: u64) -> Vec<LyricLine> {
    if let Some(local_lines) = try_load_netease_local_lyric(song_id) {
        if !local_lines.is_empty() {
            return local_lines;
        }
    }
    let lyric_path = format!("/api/song/lyric?id={song_id}&lv=1&tv=1");
    let get_headers = "Referer: https://music.163.com/\r\nCookie: appver=1.5.0.75771;\r\n";
    let Some(lyric_json) = winhttp_request(
        "music.163.com",
        443,
        true,
        "GET",
        &lyric_path,
        get_headers,
        None,
    ) else {
        return Vec::new();
    };
    parse_netease_lyric_json(&lyric_json)
}

fn fetch_netease_lyrics_online(title: &str, artist: &str, duration_secs: f64) -> Vec<LyricLine> {
    let clean_title = clean_song_title(title);
    let query_str = if artist.trim().is_empty() {
        clean_title.clone()
    } else {
        format!("{clean_title} {}", artist.trim())
    };
    let form_body = format!("s={}&type=1&limit=8", url_encode(&query_str));
    let headers = "Content-Type: application/x-www-form-urlencoded\r\nReferer: https://music.163.com/\r\nCookie: appver=1.5.0.75771;\r\n";

    for (endpoint, artist_key, dur_key) in [
        ("/api/cloudsearch/pc", "ar", "dt"),
        ("/api/search/get", "artists", "duration"),
    ] {
        let Some(search_json) = winhttp_request(
            "music.163.com",
            443,
            true,
            "POST",
            endpoint,
            headers,
            Some(form_body.as_bytes()),
        ) else {
            continue;
        };

        let Ok(val) = serde_json::from_str::<Value>(&search_json) else {
            continue;
        };
        let Some(songs) = val["result"]["songs"].as_array() else {
            continue;
        };

        let target_title_norm = normalize_match_str(&clean_title);
        let target_artist_norm = normalize_match_str(artist);

        let mut best_id: Option<u64> = None;
        let mut best_score = 0.0f64;

        for song in songs {
            let Some(id) = song["id"].as_u64() else {
                continue;
            };
            let s_name = normalize_match_str(song["name"].as_str().unwrap_or(""));
            if s_name.is_empty() {
                continue;
            }
            let title_score = if s_name == target_title_norm {
                65.0
            } else if s_name.contains(&target_title_norm) || target_title_norm.contains(&s_name) {
                35.0
            } else {
                0.0
            };
            // Never pick an unrelated song
            if title_score == 0.0 {
                continue;
            }

            let mut score = title_score;
            if !target_artist_norm.is_empty() {
                if let Some(artists) = song[artist_key].as_array() {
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

            if score >= 60.0 && score > best_score {
                best_score = score;
                best_id = Some(id);
            }
        }

        if let Some(song_id) = best_id {
            let lines = fetch_netease_lyric_by_id(song_id);
            if !lines.is_empty() {
                return lines;
            }
        }
    }

    Vec::new()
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

fn parse_netease_lyric_json(raw: &str) -> Vec<LyricLine> {
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    let orig_raw = val["lrc"]["lyric"].as_str().unwrap_or("");
    let trans_raw = val["tlyric"]["lyric"].as_str().unwrap_or("");
    let orig = parse_lrc(orig_raw);
    if orig.is_empty() {
        return Vec::new();
    }
    let trans = parse_lrc(trans_raw);
    merge_bilingual(&orig, &trans)
}

fn fetch_lrclib_lyrics(title: &str, artist: &str, duration_secs: f64) -> Vec<LyricLine> {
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
    let Some(json_str) = winhttp_request("lrclib.net", 443, true, "GET", &path, "", None) else {
        return Vec::new();
    };
    let Ok(arr) = serde_json::from_str::<Value>(&json_str) else {
        return Vec::new();
    };
    let Some(items) = arr.as_array() else {
        return Vec::new();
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
                return merge_bilingual(&orig, &[]);
            }
        }
    }
    Vec::new()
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
    t.starts_with("作词")
        || t.starts_with("作曲")
        || t.starts_with("编曲")
        || t.starts_with("制作人")
        || t.starts_with("词：")
        || t.starts_with("曲：")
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

    Some(ActiveLyric {
        text: cur.text.clone(),
        translation: cur.translation.clone(),
        progress,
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

fn winhttp_request(
    host: &str,
    port: u16,
    https: bool,
    method: &str,
    path: &str,
    headers: &str,
    body: Option<&[u8]>,
) -> Option<String> {
    unsafe {
        let session = WinHttpOpen(
            w!("LumenBar/1.0"),
            WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session.is_null() {
            return None;
        }
        let _ = WinHttpSetTimeouts(session, 4000, 4000, 4000, 5000);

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

    #[test]
    fn parse_playing_list_extracts_exact_song_id() {
        let sample = r#"{"list":[
            {"id":"2699945658","track":{"id":"2699945658","duration":81440,"name":"熏沐的香氛 Misty Redolence","artists":[{"name":"HOYO-MiX"}]}},
            {"id":"1922346283","track":{"id":"1922346283","duration":192000,"name":"舞 feat. 理芽","artists":[{"name":"Guiano"},{"name":"理芽"}]}}
        ]}"#;
        let entries = parse_playing_list_entries(sample);
        assert_eq!(entries.len(), 2);
        let matched = match_queue_entries(&entries, "舞 feat. 理芽", "Guiano / 理芽", 192.0);
        assert_eq!(matched, Some(1922346283));
        assert_eq!(
            match_queue_entries(&entries, "Completely Different Song", "Nobody", 200.0),
            None
        );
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
            },
            LyricLine {
                time_secs: 14.0,
                text: "Line 2".to_string(),
                translation: Some("第二行".to_string()),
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
}
