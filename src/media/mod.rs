pub mod smtc;
pub mod uia_progress;

use crate::audio::{AudioSessionInfo, IconBitmap};
use crate::config::ColorTheme;
use crate::lyrics::LiveLyricLine;
use std::cell::RefCell;
use std::sync::Arc;
use std::time::{Duration, Instant};

thread_local! {
    static FALLBACK_PALETTE_CACHE: RefCell<Option<(usize, bool, Option<OpticalPalette>)>> =
        const { RefCell::new(None) };
}

fn cached_extract_optical_palette(
    bmp: &Arc<IconBitmap>,
    is_light_theme: bool,
) -> Option<OpticalPalette> {
    let ptr_key = Arc::as_ptr(bmp) as usize;
    FALLBACK_PALETTE_CACHE.with(|cell| {
        if let Some((cached_ptr, cached_light, cached_pal)) = *cell.borrow() {
            if cached_ptr == ptr_key && cached_light == is_light_theme {
                return cached_pal;
            }
        }
        let pal = extract_optical_palette(&bmp.pixels, bmp.width, bmp.height, is_light_theme);
        *cell.borrow_mut() = Some((ptr_key, is_light_theme, pal));
        pal
    })
}

#[derive(Debug, Clone, Copy)]
pub struct RgbColor {
    pub r: f32,
    pub g: f32,
    pub b: f32,
}

impl RgbColor {
    pub const fn new(r: f32, g: f32, b: f32) -> Self {
        Self { r, g, b }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct OpticalPalette {
    pub primary: RgbColor,
    pub secondary: RgbColor,
    pub highlight: RgbColor,
}

impl OpticalPalette {
    pub fn preset(theme: ColorTheme, album_palette: Option<OpticalPalette>, is_light_theme: bool) -> Self {
        match theme {
            ColorTheme::AutoAlbum => album_palette.unwrap_or_else(|| Self::starlight_gold(is_light_theme)),
            ColorTheme::StarlightGold => Self::starlight_gold(is_light_theme),
            ColorTheme::AuroraPrism => Self::aurora_prism(is_light_theme),
            ColorTheme::AmberGlass => Self::amber_glass(is_light_theme),
        }
    }

    pub fn starlight_gold(is_light_theme: bool) -> Self {
        if is_light_theme {
            Self {
                primary: RgbColor::new(0.28, 0.36, 0.85),
                secondary: RgbColor::new(0.56, 0.25, 0.78),
                highlight: RgbColor::new(0.76, 0.48, 0.08),
            }
        } else {
            Self {
                primary: RgbColor::new(0.45, 0.62, 1.0),
                secondary: RgbColor::new(0.74, 0.48, 1.0),
                highlight: RgbColor::new(1.0, 0.86, 0.48),
            }
        }
    }

    pub fn aurora_prism(is_light_theme: bool) -> Self {
        if is_light_theme {
            Self {
                primary: RgbColor::new(0.0, 0.56, 0.66),
                secondary: RgbColor::new(0.28, 0.34, 0.86),
                highlight: RgbColor::new(0.06, 0.68, 0.52),
            }
        } else {
            Self {
                primary: RgbColor::new(0.18, 0.90, 0.96),
                secondary: RgbColor::new(0.48, 0.52, 1.0),
                highlight: RgbColor::new(0.65, 1.0, 0.86),
            }
        }
    }

    pub fn amber_glass(is_light_theme: bool) -> Self {
        if is_light_theme {
            Self {
                primary: RgbColor::new(0.84, 0.36, 0.14),
                secondary: RgbColor::new(0.76, 0.18, 0.44),
                highlight: RgbColor::new(0.86, 0.56, 0.08),
            }
        } else {
            Self {
                primary: RgbColor::new(1.0, 0.58, 0.28),
                secondary: RgbColor::new(0.98, 0.36, 0.58),
                highlight: RgbColor::new(1.0, 0.90, 0.62),
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct SmtcSnapshot {
    pub active: bool,
    pub is_playing: bool,
    pub playback_rate: f64,
    pub has_smtc_timeline: bool,
    pub title: String,
    pub artist: String,
    #[allow(dead_code)]
    pub album: String,
    pub source_id: String,
    pub source_app: String,
    pub duration_secs: f64,
    pub position_secs: f64,
    pub updated_at: Instant,
    pub track_revision: u64,
    pub thumbnail: Option<Arc<IconBitmap>>,
    pub album_palette_dark: Option<OpticalPalette>,
    pub album_palette_light: Option<OpticalPalette>,
    pub session_index: usize,
    pub session_count: usize,
    pub session_switch_seq: u64,
    pub has_live_lyrics: bool,
    pub live_lyric: Option<LiveLyricLine>,
}

impl Default for SmtcSnapshot {
    fn default() -> Self {
        Self {
            active: false,
            is_playing: false,
            playback_rate: 1.0,
            has_smtc_timeline: false,
            title: String::new(),
            artist: String::new(),
            album: String::new(),
            source_id: String::new(),
            source_app: String::new(),
            duration_secs: 0.0,
            position_secs: 0.0,
            updated_at: Instant::now(),
            track_revision: 0,
            thumbnail: None,
            album_palette_dark: None,
            album_palette_light: None,
            session_index: 0,
            session_count: 0,
            session_switch_seq: 0,
            has_live_lyrics: false,
            live_lyric: None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum MediaCommand {
    PlayPause,
    Next,
    Previous,
    SwitchSession(i32),
}

#[derive(Debug, Clone)]
pub struct UnifiedMediaState {
    pub title: String,
    pub artist: String,
    pub subtitle: String,
    pub source_id: String,
    pub source_label: String,
    pub is_playing: bool,
    pub playback_rate: f64,
    pub has_smtc_timeline: bool,
    pub can_control: bool,
    pub progress: Option<f32>,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub icon_or_art: Option<Arc<IconBitmap>>,
    pub album_palette: Option<OpticalPalette>,
    pub extra_sources_count: usize,
    pub track_revision: u64,
    #[allow(dead_code)]
    pub has_audio: bool,
    pub has_smtc_live_lyrics: bool,
    pub smtc_live_lyric: Option<LiveLyricLine>,
}

pub fn fuse_media_state(
    smtc: &SmtcSnapshot,
    sessions: &[AudioSessionInfo],
    is_silent: bool,
    is_light_theme: bool,
) -> UnifiedMediaState {
    let active_emitting: Vec<&AudioSessionInfo> = sessions
        .iter()
        .filter(|s| s.peak > 0.004 && !s.muted)
        .collect();

    if smtc.active && !smtc.title.trim().is_empty() {
        let source = if !smtc.source_app.is_empty() {
            smtc.source_app.clone()
        } else if let Some(top) = active_emitting.first().copied().or_else(|| sessions.first()) {
            top.app_name.clone()
        } else {
            "媒体播放".to_string()
        };

        let subtitle = if !smtc.artist.trim().is_empty() {
            format!("{} · {}", smtc.artist.trim(), source)
        } else {
            source.clone()
        };

        let rate = smtc.playback_rate.clamp(0.25, 4.0);
        let extra = if smtc.is_playing {
            smtc.updated_at.elapsed().as_secs_f64() * rate
        } else {
            0.0
        };
        let pos_secs = if smtc.duration_secs > 1.0 {
            (smtc.position_secs + extra).clamp(0.0, smtc.duration_secs)
        } else {
            (smtc.position_secs + extra).max(0.0)
        };
        let progress = if smtc.duration_secs > 1.0 {
            Some((pos_secs / smtc.duration_secs) as f32)
        } else {
            None
        };

        let matched_session_icon = sessions
            .iter()
            .find(|s| source.eq_ignore_ascii_case(&s.app_name) || s.app_name.contains(&source))
            .or_else(|| active_emitting.first().copied())
            .and_then(|s| s.icon_bgra.clone());

        let icon_or_art = smtc.thumbnail.clone().or(matched_session_icon);

        let album_palette = if is_light_theme {
            smtc.album_palette_light
        } else {
            smtc.album_palette_dark
        }
        .or_else(|| {
            icon_or_art
                .as_ref()
                .and_then(|bmp| cached_extract_optical_palette(bmp, is_light_theme))
        });

        // Count other concurrently sounding apps that don't match primary source
        let extra_sources_count = active_emitting
            .iter()
            .filter(|s| !source.eq_ignore_ascii_case(&s.app_name))
            .count();

        return UnifiedMediaState {
            title: smtc.title.trim().to_string(),
            artist: smtc.artist.trim().to_string(),
            subtitle,
            source_id: smtc.source_id.clone(),
            source_label: source,
            is_playing: smtc.is_playing,
            playback_rate: rate,
            has_smtc_timeline: smtc.has_smtc_timeline,
            can_control: true,
            progress,
            position_secs: pos_secs,
            duration_secs: smtc.duration_secs,
            icon_or_art,
            album_palette,
            extra_sources_count,
            track_revision: smtc.track_revision,
            has_audio: true,
            has_smtc_live_lyrics: smtc.has_live_lyrics,
            smtc_live_lyric: smtc.live_lyric.clone(),
        };
    }

    if let Some(top) = active_emitting.first().copied().or_else(|| sessions.first()) {
        let title = if !top.window_title.trim().is_empty() {
            top.window_title.trim().to_string()
        } else {
            top.app_name.clone()
        };
        let subtitle = if !top.window_title.trim().is_empty() {
            format!("{} · 音频输出", top.app_name)
        } else {
            "正在输出音频".to_string()
        };
        let album_palette = top
            .icon_bgra
            .as_ref()
            .and_then(|bmp| cached_extract_optical_palette(bmp, is_light_theme));
        let extra_sources_count = active_emitting.len().saturating_sub(1);

        return UnifiedMediaState {
            title,
            artist: String::new(),
            subtitle,
            source_id: String::new(),
            source_label: top.app_name.clone(),
            is_playing: !is_silent,
            playback_rate: 1.0,
            has_smtc_timeline: false,
            can_control: false,
            progress: None,
            position_secs: 0.0,
            duration_secs: 0.0,
            icon_or_art: top.icon_bgra.clone(),
            album_palette,
            extra_sources_count,
            track_revision: 0,
            has_audio: !is_silent || top.peak > 0.002,
            has_smtc_live_lyrics: false,
            smtc_live_lyric: None,
        };
    }

    UnifiedMediaState {
        title: "LumenBar".to_string(),
        artist: String::new(),
        subtitle: if is_silent {
            "待机中 · 无音频输出".to_string()
        } else {
            "系统音频混音".to_string()
        },
        source_id: String::new(),
        source_label: "系统音频".to_string(),
        is_playing: !is_silent,
        playback_rate: 1.0,
        has_smtc_timeline: false,
        can_control: false,
        progress: None,
        position_secs: 0.0,
        duration_secs: 0.0,
        icon_or_art: None,
        album_palette: None,
        extra_sources_count: 0,
        track_revision: 0,
        has_audio: !is_silent,
        has_smtc_live_lyrics: false,
        smtc_live_lyric: None,
    }
}

/// Extracts a vibrant primary/secondary/highlight optical palette from premultiplied BGRA32 pixels.
pub fn extract_optical_palette(
    bgra: &[u8],
    width: u32,
    height: u32,
    is_light_theme: bool,
) -> Option<OpticalPalette> {
    if width == 0 || height == 0 || bgra.len() < (width * height * 4) as usize {
        return None;
    }

    // 12 hue buckets (each 30 degrees)
    #[derive(Default, Clone, Copy)]
    struct Bucket {
        weight: f32,
        r_sum: f32,
        g_sum: f32,
        b_sum: f32,
    }

    let mut buckets = [Bucket::default(); 12];
    let step = ((width * height) / 400).max(1) as usize;

    for (idx, px) in bgra.chunks_exact(4).enumerate() {
        if idx % step != 0 {
            continue;
        }
        let a = px[3] as f32 / 255.0;
        if a < 0.25 {
            continue;
        }
        // Un-premultiply safely
        let b = (px[0] as f32 / 255.0 / a).clamp(0.0, 1.0);
        let g = (px[1] as f32 / 255.0 / a).clamp(0.0, 1.0);
        let r = (px[2] as f32 / 255.0 / a).clamp(0.0, 1.0);

        let (h, s, v) = rgb_to_hsv(r, g, b);
        if s < 0.18 || v < 0.15 {
            continue;
        }
        let score = a * (s * 1.4 + 0.2) * (1.0 - (v - 0.65).abs() * 0.5).max(0.25);
        let bucket_idx = ((h / 30.0).floor() as usize) % 12;
        buckets[bucket_idx].weight += score;
        buckets[bucket_idx].r_sum += r * score;
        buckets[bucket_idx].g_sum += g * score;
        buckets[bucket_idx].b_sum += b * score;
    }

    let mut ranked: Vec<(usize, Bucket)> = buckets
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, b)| b.weight > 0.05)
        .collect();

    if ranked.is_empty() {
        return None;
    }

    ranked.sort_by(|a, b| b.1.weight.partial_cmp(&a.1.weight).unwrap_or(std::cmp::Ordering::Equal));

    let (b1_idx, b1) = ranked[0];
    let p_raw = RgbColor::new(
        b1.r_sum / b1.weight,
        b1.g_sum / b1.weight,
        b1.b_sum / b1.weight,
    );

    // Pick a secondary color at least 2 hue buckets apart if available; else hue-shift primary
    let s_raw = ranked
        .iter()
        .skip(1)
        .find(|(idx, _)| {
            let diff = (*idx as i32 - b1_idx as i32).abs();
            diff.min(12 - diff) >= 2
        })
        .map(|(_, b)| RgbColor::new(b.r_sum / b.weight, b.g_sum / b.weight, b.b_sum / b.weight))
        .unwrap_or_else(|| shift_hue(p_raw, 42.0));

    let primary = tune_for_theme(p_raw, is_light_theme, false);
    let secondary = tune_for_theme(s_raw, is_light_theme, false);
    let highlight = tune_for_theme(shift_hue(p_raw, -18.0), is_light_theme, true);

    Some(OpticalPalette {
        primary,
        secondary,
        highlight,
    })
}

fn tune_for_theme(c: RgbColor, is_light_theme: bool, is_highlight: bool) -> RgbColor {
    let (h, s, v) = rgb_to_hsv(c.r, c.g, c.b);
    let (target_s, target_v) = if is_light_theme {
        if is_highlight {
            (s.clamp(0.55, 0.90), v.clamp(0.42, 0.65))
        } else {
            (s.clamp(0.60, 0.95), v.clamp(0.45, 0.72))
        }
    } else if is_highlight {
        (s.clamp(0.35, 0.78), v.clamp(0.88, 1.0))
    } else {
        (s.clamp(0.58, 0.95), v.clamp(0.72, 0.98))
    };
    hsv_to_rgb(h, target_s, target_v)
}

fn shift_hue(c: RgbColor, deg: f32) -> RgbColor {
    let (h, s, v) = rgb_to_hsv(c.r, c.g, c.b);
    let mut nh = (h + deg) % 360.0;
    if nh < 0.0 {
        nh += 360.0;
    }
    hsv_to_rgb(nh, s.max(0.55), v.max(0.65))
}

fn rgb_to_hsv(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d < 1e-5 {
        0.0
    } else if (max - r).abs() < 1e-5 {
        60.0 * (((g - b) / d).rem_euclid(6.0))
    } else if (max - g).abs() < 1e-5 {
        60.0 * (((b - r) / d) + 2.0)
    } else {
        60.0 * (((r - g) / d) + 4.0)
    };
    let s = if max < 1e-5 { 0.0 } else { d / max };
    (h, s, max)
}

fn hsv_to_rgb(h: f32, s: f32, v: f32) -> RgbColor {
    let c = v * s;
    let x = c * (1.0 - (((h / 60.0) % 2.0) - 1.0).abs());
    let m = v - c;
    let (r1, g1, b1) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    RgbColor::new(r1 + m, g1 + m, b1 + m)
}

#[allow(dead_code)]
pub fn format_duration_pair(pos_secs: f64, dur_secs: f64) -> String {
    let fmt = |s: f64| -> String {
        let total = s.max(0.0).round() as u64;
        format!("{:02}:{:02}", total / 60, total % 60)
    };
    if dur_secs > 1.0 {
        format!("{} / {}", fmt(pos_secs), fmt(dur_secs))
    } else {
        String::new()
    }
}

pub fn _unused_duration_marker(_: Duration) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_extractor_reads_dominant_hue_and_respects_theme() {
        // 8x8 bright cyan-blue BGRA image (B=255, G=210, R=30, A=255)
        let mut pixels = Vec::with_capacity(8 * 8 * 4);
        for _ in 0..64 {
            pixels.extend_from_slice(&[255, 210, 30, 255]);
        }
        let dark_pal = extract_optical_palette(&pixels, 8, 8, false).expect("dark palette");
        let light_pal = extract_optical_palette(&pixels, 8, 8, true).expect("light palette");

        assert!(dark_pal.primary.b > dark_pal.primary.r);
        assert!(
            dark_pal.primary.b >= light_pal.primary.b,
            "dark theme palette should remain brighter than light theme"
        );
    }

    #[test]
    fn media_fusion_handles_smtc_multisource_and_fallback() {
        let s1 = AudioSessionInfo {
            pid: 100,
            app_name: "网易云音乐".to_string(),
            window_title: "夜に駆ける".to_string(),
            peak: 0.4,
            volume: 0.8,
            muted: false,
            first_seen_seq: 1,
            recently_active: true,
            icon_bgra: None,
        };
        let s2 = AudioSessionInfo {
            pid: 200,
            app_name: "Discord".to_string(),
            window_title: "Voice".to_string(),
            peak: 0.2,
            volume: 0.5,
            muted: false,
            first_seen_seq: 2,
            recently_active: true,
            icon_bgra: None,
        };

        let smtc = SmtcSnapshot {
            active: true,
            is_playing: true,
            title: "Racing into the Night".to_string(),
            artist: "YOASOBI".to_string(),
            source_app: "网易云音乐".to_string(),
            duration_secs: 260.0,
            position_secs: 130.0,
            updated_at: Instant::now(),
            track_revision: 3,
            ..Default::default()
        };

        let fused = fuse_media_state(&smtc, &[s1, s2.clone()], false, false);
        assert_eq!(fused.title, "Racing into the Night");
        assert_eq!(fused.extra_sources_count, 1);
        assert!(fused.can_control);
        assert!(fused.progress.unwrap() >= 0.49);

        // Fallback when SMTC is inactive
        let fallback = fuse_media_state(&SmtcSnapshot::default(), &[s2], false, false);
        assert_eq!(fallback.source_label, "Discord");
        assert_eq!(fallback.title, "Voice");
        assert!(!fallback.can_control);
    }
}
