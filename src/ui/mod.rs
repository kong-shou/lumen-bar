pub mod menu;
pub mod renderer;
pub mod tray;

use crate::audio::AudioSessionInfo;
use crate::config::{ColorTheme, LayoutMode, LyricsMode};
use crate::lyrics::format_inline_lyric;
use crate::media::UnifiedMediaState;

#[derive(Debug, Clone)]
pub struct LyricRenderFrame {
    pub current_text: String,
    pub current_trans: Option<String>,
    pub current_phonetic: Option<String>,
    pub is_instrumental: bool,
    #[allow(dead_code)]
    pub progress: f32,
    pub karaoke_progress: f32,
    pub prev_text: Option<String>,
    pub prev_trans: Option<String>,
    pub prev_phonetic: Option<String>,
    pub anim_t: f32,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct RectF {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl RectF {
    pub const fn new(left: f32, top: f32, right: f32, bottom: f32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub fn width(self) -> f32 {
        (self.right - self.left).max(0.0)
    }

    pub fn height(self) -> f32 {
        (self.bottom - self.top).max(0.0)
    }

    pub fn contains(self, x: f32, y: f32) -> bool {
        self.width() > 0.5
            && self.height() > 0.5
            && x >= self.left
            && x <= self.right
            && y >= self.top
            && y <= self.bottom
    }
}

#[derive(Debug, Clone)]
pub struct SourcePillHitbox {
    pub rect: RectF,
    pub pid: u32,
    pub app_name: String,
    pub peak: f32,
    pub volume: f32,
    pub muted: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct ThemeDotHitbox {
    pub rect: RectF,
    pub theme: ColorTheme,
}

#[derive(Debug, Clone)]
pub struct ComputedLayout {
    pub total_width: f32,
    pub total_height: f32,
    pub pill_rect: RectF,
    pub art_rect: Option<RectF>,
    pub text_rect: Option<RectF>,
    pub progress_rect: Option<RectF>,
    pub prev_rect: Option<RectF>,
    pub play_rect: Option<RectF>,
    pub next_rect: Option<RectF>,
    pub spectrum_rect: RectF,
    pub spectrum_bands: usize,
    pub style_btn_rect: Option<RectF>,
    pub mode_btn_rect: Option<RectF>,
    pub drawer_btn_rect: Option<RectF>,
    pub drawer_rect: Option<RectF>,
    pub sources_area_rect: Option<RectF>,
    pub drawer_page_size: usize,
    pub drawer_page_count: usize,
    pub drawer_page_index: usize,
    pub source_pills: Vec<SourcePillHitbox>,
    pub theme_dots: Vec<ThemeDotHitbox>,
    pub reveal_capsule_rect: Option<RectF>,
    pub reveal_alpha: f32,
    pub single_line_text: bool,
    pub content_alpha: f32,
    pub morph_progress: Option<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HitTarget {
    #[default]
    None,
    Art,
    Text,
    Prev,
    PlayPause,
    Next,
    Spectrum,
    StyleBtn,
    ModeBtn,
    DrawerBtn,
    SourcePill(u32),
    ThemeDot(ColorTheme),
}

#[derive(Debug, Clone, Copy, Default)]
pub struct TransportAnimSnapshot {
    /// 0.0 = Play triangle, 1.0 = Pause twin bars.
    pub play_morph: f32,
    /// Click pulse progress in (0.0..1.0), 0.0 when idle.
    pub play_pulse: f32,
    pub prev_pulse: f32,
    pub next_pulse: f32,
    /// Smooth hover intensities in [0.0, 1.0].
    pub prev_hover: f32,
    pub play_hover: f32,
    pub next_hover: f32,
    pub pressed: HitTarget,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SkipClickKinematics {
    pub tri_dx: f32,
    pub tri_scale_x: f32,
    pub tri_scale_y: f32,
    pub bar_dx: f32,
    pub bar_scale_y: f32,
    pub ghost_dx: f32,
    pub ghost_alpha: f32,
    pub highlight_mix: f32,
}

pub fn hit_test(layout: &ComputedLayout, x: f32, y: f32) -> HitTarget {
    if let Some(r) = layout.prev_rect {
        if r.contains(x, y) {
            return HitTarget::Prev;
        }
    }
    if let Some(r) = layout.play_rect {
        if r.contains(x, y) {
            return HitTarget::PlayPause;
        }
    }
    if let Some(r) = layout.next_rect {
        if r.contains(x, y) {
            return HitTarget::Next;
        }
    }
    if let Some(r) = layout.style_btn_rect {
        if r.contains(x, y) {
            return HitTarget::StyleBtn;
        }
    }
    if let Some(r) = layout.mode_btn_rect {
        if r.contains(x, y) {
            return HitTarget::ModeBtn;
        }
    }
    if let Some(r) = layout.drawer_btn_rect {
        if r.contains(x, y) {
            return HitTarget::DrawerBtn;
        }
    }
    for pill in &layout.source_pills {
        if pill.rect.contains(x, y) {
            return HitTarget::SourcePill(pill.pid);
        }
    }
    for dot in &layout.theme_dots {
        if dot.rect.contains(x, y) {
            return HitTarget::ThemeDot(dot.theme);
        }
    }
    if let Some(r) = layout.art_rect {
        if r.contains(x, y) {
            return HitTarget::Art;
        }
    }
    if layout.spectrum_rect.contains(x, y) {
        return HitTarget::Spectrum;
    }
    if let Some(r) = layout.text_rect {
        if r.contains(x, y) {
            return HitTarget::Text;
        }
    }
    HitTarget::None
}

/// Computes `(clamped_page, page_count, start_idx, end_idx)` for fixed-size source pages.
pub fn paginate_source_indices(
    total: usize,
    page_size: usize,
    requested_page: usize,
) -> (usize, usize, usize, usize) {
    if total == 0 || page_size == 0 {
        return (0, 0, 0, 0);
    }
    let page_count = total.div_ceil(page_size);
    let clamped_page = requested_page.min(page_count - 1);
    let start = clamped_page * page_size;
    let end = (start + page_size).min(total);
    (clamped_page, page_count, start, end)
}

/// Steps drawer page index forward or backward with clean wrap-around modulo `page_count`.
pub fn step_drawer_page(current_page: usize, page_count: usize, delta_steps: i32) -> usize {
    if page_count <= 1 {
        return 0;
    }
    let cur = (current_page % page_count) as i32;
    (cur + delta_steps).rem_euclid(page_count as i32) as usize
}

/// Computes `(outgoing(dy, scale_y, alpha), incoming(dy, scale_y, alpha))` for flip-clock / slot-machine group paging.
pub fn compute_flip_clock_group_motion(
    raw_t: f32,
    direction: f32,
    travel_h: f32,
) -> ((f32, f32, f32), (f32, f32, f32)) {
    let t = raw_t.clamp(0.0, 1.0);
    let dir = if direction >= 0.0 { 1.0 } else { -1.0 };

    let e_out = ease_out_cubic(t);
    let out_dy = -dir * travel_h * e_out;
    let out_scale_y = (1.0 - 0.38 * e_out).clamp(0.4, 1.0);
    let out_alpha = (1.0 - t * 1.15).clamp(0.0, 1.0);

    let e_in = ease_out_back(t);
    let in_dy = dir * travel_h * (1.0 - e_in);
    let in_scale_y = (0.62 + 0.38 * ease_out_cubic(t)).min(1.0);
    let in_alpha = (t * 1.35).clamp(0.0, 1.0);

    ((out_dy, out_scale_y, out_alpha), (in_dy, in_scale_y, in_alpha))
}

/// Computes an all-in-taskbar horizontal layout strictly clamped inside `available_width x taskbar_height`.
pub fn compute_layout(
    mode: LayoutMode,
    inline_drawer_open: bool,
    drawer_page: usize,
    spectrum_enabled: bool,
    available_width_px: i32,
    taskbar_height_px: i32,
    dpi_scale: f32,
    media: &UnifiedMediaState,
    sessions: &[AudioSessionInfo],
    reveal_alpha: f32,
) -> ComputedLayout {
    let s = dpi_scale.max(1.0);
    let h = taskbar_height_px.max(32) as f32;
    let avail = available_width_px.max(96) as f32;

    let v_pad = (4.0 * s).round();
    let h_pad = (3.0 * s).round();
    let pill_top = v_pad;
    let pill_bottom = (h - v_pad).max(pill_top + 24.0);
    let inner_h = pill_bottom - pill_top;

    // Reserve optional horizontal inline drawer on the right edge if open and space allows
    let wants_drawer = inline_drawer_open && avail >= 280.0 * s;
    let mut drawer_w = if wants_drawer {
        if sessions.is_empty() {
            82.0 * s
        } else {
            let shown_sources = sessions.len().clamp(1, 3) as f32;
            (shown_sources * 98.0 * s + 76.0 * s).min((avail * 0.48).max(168.0 * s))
        }
    } else {
        0.0
    };

    let target_main_w = match mode {
        LayoutMode::Standard => (510.0 * s).min(avail),
        LayoutMode::OpticalFocus => (430.0 * s).min(avail),
        LayoutMode::Compact => (220.0 * s).min(avail),
    };

    let total_width = (target_main_w + drawer_w).min(avail).max(96.0);
    if wants_drawer && total_width - drawer_w < 190.0 * s {
        drawer_w = (total_width - 190.0 * s).max(0.0);
    }
    let main_w = (total_width - drawer_w).max(96.0);
    let pill_rect = RectF::new(h_pad, pill_top, (total_width - h_pad).max(h_pad + 64.0), pill_bottom);

    let mut x = pill_rect.left + 6.0 * s;
    let right_limit = if drawer_w > 0.0 {
        (main_w - 6.0 * s).max(x + 60.0 * s)
    } else {
        (pill_rect.right - 6.0 * s).max(x + 60.0 * s)
    };

    let (
        art_rect,
        text_rect,
        progress_rect,
        prev_rect,
        play_rect,
        next_rect,
        spectrum_rect,
        spectrum_bands,
        style_btn_rect,
        mode_btn_rect,
        drawer_btn_rect,
        reveal_capsule_rect,
        single_line_text,
    ) = match mode {
        LayoutMode::Standard => {
            let art_sz = (inner_h - 6.0 * s).clamp(22.0 * s, 32.0 * s);
            let art_y = pill_top + (inner_h - art_sz) * 0.5;
            let art = RectF::new(x, art_y, x + art_sz, art_y + art_sz);
            x += art_sz + 8.0 * s;

            // Right micro-controls: 3 compact 18x18 buttons
            let micro_sz = 18.0 * s;
            let micro_gap = 3.0 * s;
            let micro_y = pill_top + (inner_h - micro_sz) * 0.5;
            let mut rx = right_limit;

            let drawer_btn = if rx - micro_sz > x + 90.0 * s {
                let r = RectF::new(rx - micro_sz, micro_y, rx, micro_y + micro_sz);
                rx -= micro_sz + micro_gap;
                Some(r)
            } else {
                None
            };
            let mode_btn = if rx - micro_sz > x + 90.0 * s {
                let r = RectF::new(rx - micro_sz, micro_y, rx, micro_y + micro_sz);
                rx -= micro_sz + micro_gap;
                Some(r)
            } else {
                None
            };
            let style_btn = if rx - micro_sz > x + 90.0 * s {
                let r = RectF::new(rx - micro_sz, micro_y, rx, micro_y + micro_sz);
                rx -= micro_sz + 6.0 * s;
                Some(r)
            } else {
                None
            };

            let remain = (rx - x).max(40.0 * s);
            let show_transport = media.can_control && remain >= 250.0 * s;
            let transport_w = if show_transport { 66.0 * s } else { 0.0 };

            let text_w = (remain * 0.42).clamp(68.0 * s, 175.0 * s);
            let text_r = RectF::new(x, pill_top + 2.0 * s, x + text_w, pill_bottom - 5.0 * s);
            let prog_r = if media.progress.is_some() {
                Some(RectF::new(
                    x,
                    pill_bottom - 3.0 * s,
                    x + text_w,
                    pill_bottom - 1.2 * s,
                ))
            } else {
                None
            };
            x += text_w + 6.0 * s;

            let (prev_r, play_r, next_r) = if show_transport {
                let btn_sz = 20.0 * s;
                let btn_y = pill_top + (inner_h - btn_sz) * 0.5;
                let p1 = RectF::new(x, btn_y, x + btn_sz, btn_y + btn_sz);
                let p2 = RectF::new(
                    x + btn_sz + 2.0 * s,
                    btn_y,
                    x + btn_sz * 2.0 + 2.0 * s,
                    btn_y + btn_sz,
                );
                let p3 = RectF::new(
                    x + (btn_sz + 2.0 * s) * 2.0,
                    btn_y,
                    x + btn_sz * 3.0 + 4.0 * s,
                    btn_y + btn_sz,
                );
                x += transport_w + 4.0 * s;
                (Some(p1), Some(p2), Some(p3))
            } else {
                (None, None, None)
            };

            let spec_left = x;
            let spec_right = rx.max(spec_left + 32.0 * s);
            let spec_r = RectF::new(spec_left, pill_top + 3.0 * s, spec_right, pill_bottom - 3.0 * s);
            let bands = ((spec_r.width() / (5.2 * s)).round() as usize).clamp(14, 48);

            (
                Some(art),
                Some(text_r),
                prog_r,
                prev_r,
                play_r,
                next_r,
                spec_r,
                bands,
                style_btn,
                mode_btn,
                drawer_btn,
                None,
                false,
            )
        }
        LayoutMode::OpticalFocus => {
            // Right micro-controls
            let micro_sz = 18.0 * s;
            let micro_gap = 3.0 * s;
            let micro_y = pill_top + (inner_h - micro_sz) * 0.5;
            let mut rx = right_limit;

            let drawer_btn = if rx - micro_sz > x + 100.0 * s {
                let r = RectF::new(rx - micro_sz, micro_y, rx, micro_y + micro_sz);
                rx -= micro_sz + micro_gap;
                Some(r)
            } else {
                None
            };
            let mode_btn = if rx - micro_sz > x + 100.0 * s {
                let r = RectF::new(rx - micro_sz, micro_y, rx, micro_y + micro_sz);
                rx -= micro_sz + micro_gap;
                Some(r)
            } else {
                None
            };
            let style_btn = if rx - micro_sz > x + 100.0 * s {
                let r = RectF::new(rx - micro_sz, micro_y, rx, micro_y + micro_sz);
                rx -= micro_sz + 6.0 * s;
                Some(r)
            } else {
                None
            };

            let avail_inner = (rx - x).max(80.0 * s);

            // Allocate a dedicated non-overlapping left info area when revealing (never overlaps spectrum_rect)
            let (capsule_r, art_r, text_r, prev_r, play_r, next_r, spec_left) = if reveal_alpha > 0.02 {
                let target_info_w = (avail_inner * 0.56).clamp(150.0 * s, 260.0 * s).min(avail_inner - 64.0 * s);
                let info_w = (target_info_w * reveal_alpha).max(0.0);
                if info_w >= 44.0 * s {
                    let cap = RectF::new(x, pill_top + 2.0 * s, x + info_w, pill_bottom - 2.0 * s);
                    let art_sz = (cap.height() - 6.0 * s).clamp(20.0 * s, 28.0 * s);
                    let ay = cap.top + (cap.height() - art_sz) * 0.5;
                    let art = RectF::new(cap.left, ay, (cap.left + art_sz).min(cap.right), ay + art_sz);
                    let cx = art.right + 6.0 * s;
                    let btn_sz = 18.0 * s;
                    let by = cap.top + (cap.height() - btn_sz) * 0.5;
                    let (p1, p2, p3, txt_right) = if media.can_control && info_w >= 188.0 * s {
                        let b3 = RectF::new(cap.right - 2.0 * s - btn_sz, by, cap.right - 2.0 * s, by + btn_sz);
                        let b2 = RectF::new(b3.left - 2.0 * s - btn_sz, by, b3.left - 2.0 * s, by + btn_sz);
                        let b1 = RectF::new(b2.left - 2.0 * s - btn_sz, by, b2.left - 2.0 * s, by + btn_sz);
                        (Some(b1), Some(b2), Some(b3), b1.left - 5.0 * s)
                    } else {
                        (None, None, None, cap.right - 4.0 * s)
                    };
                    let txt = if txt_right > cx + 18.0 * s {
                        Some(RectF::new(cx, cap.top + 1.0 * s, txt_right, cap.bottom - 1.0 * s))
                    } else {
                        None
                    };
                    (Some(cap), Some(art), txt, p1, p2, p3, (cap.right + 8.0 * s).min(rx - 32.0 * s))
                } else {
                    (None, None, None, None, None, None, x + info_w)
                }
            } else {
                (None, None, None, None, None, None, x)
            };

            let spec_r = RectF::new(spec_left, pill_top + 2.0 * s, rx.max(spec_left + 32.0 * s), pill_bottom - 2.0 * s);
            let bands = ((spec_r.width() / (5.8 * s)).round() as usize).clamp(14, 48);

            (
                art_r,
                text_r,
                None,
                prev_r,
                play_r,
                next_r,
                spec_r,
                bands,
                style_btn,
                mode_btn,
                drawer_btn,
                capsule_r,
                false,
            )
        }
        LayoutMode::Compact => {
            let art_sz = (inner_h - 8.0 * s).clamp(20.0 * s, 28.0 * s);
            let art_y = pill_top + (inner_h - art_sz) * 0.5;
            let art = RectF::new(x, art_y, x + art_sz, art_y + art_sz);
            x += art_sz + 6.0 * s;

            let micro_sz = 16.0 * s;
            let micro_y = pill_top + (inner_h - micro_sz) * 0.5;
            let drawer_btn = if right_limit - micro_sz > x + 70.0 * s {
                Some(RectF::new(
                    right_limit - micro_sz,
                    micro_y,
                    right_limit,
                    micro_y + micro_sz,
                ))
            } else {
                None
            };
            let rx = drawer_btn.map(|r| r.left - 4.0 * s).unwrap_or(right_limit);

            let (spec_r, bands) = if spectrum_enabled {
                let spec_w = ((rx - x) * 0.46).clamp(48.0 * s, 88.0 * s);
                let sr = RectF::new(x, pill_top + 4.0 * s, x + spec_w, pill_bottom - 4.0 * s);
                x += spec_w + 6.0 * s;
                let b = ((sr.width() / (4.8 * s)).round() as usize).clamp(10, 18);
                (sr, b)
            } else {
                let sr = RectF::new(x, pill_top + 4.0 * s, x, pill_bottom - 4.0 * s);
                (sr, 10)
            };

            let txt_r = RectF::new(x, pill_top + 2.0 * s, rx.max(x + 24.0 * s), pill_bottom - 2.0 * s);

            (
                Some(art),
                Some(txt_r),
                None,
                None,
                None,
                None,
                spec_r,
                bands,
                None,
                None,
                drawer_btn,
                None,
                true,
            )
        }
    };

    // Build inline horizontal drawer inside the taskbar if open
    let mut source_pills = Vec::new();
    let mut theme_dots = Vec::new();
    let mut sources_area_rect = None;
    let mut drawer_page_size = 0usize;
    let mut drawer_page_count = 0usize;
    let mut drawer_page_index = 0usize;
    let drawer_rect = if drawer_w >= 72.0 * s {
        let dr = RectF::new(main_w + 2.0 * s, pill_top + 2.0 * s, (pill_rect.right - 4.0 * s).max(main_w + 48.0 * s), pill_bottom - 2.0 * s);
        let mut dx = dr.left + 6.0 * s;

        // Place 4 optical theme swatches on the right end of the drawer
        let dot_sz = 12.0 * s;
        let dot_gap = 4.0 * s;
        let themes = ColorTheme::all();
        let dots_total_w = themes.len() as f32 * dot_sz + (themes.len() as f32 - 1.0) * dot_gap;
        let dots_left = (dr.right - 6.0 * s - dots_total_w).max(dx + 40.0 * s);
        let dot_y = dr.top + (dr.height() - dot_sz) * 0.5;
        for (i, &theme) in themes.iter().enumerate() {
            let lx = dots_left + i as f32 * (dot_sz + dot_gap);
            if lx + dot_sz <= dr.right - 2.0 * s {
                theme_dots.push(ThemeDotHitbox {
                    rect: RectF::new(lx, dot_y, lx + dot_sz, dot_y + dot_sz),
                    theme,
                });
            }
        }

        // Fill remaining space on the left of the drawer with paginated active audio source pills
        let sources_left = dx;
        let sources_right = dots_left - 8.0 * s;
        let avail_sources_w = (sources_right - sources_left).max(0.0);
        if avail_sources_w >= 24.0 * s {
            sources_area_rect = Some(RectF::new(sources_left, dr.top, sources_right, dr.bottom));
        }

        let prelim_max = ((avail_sources_w / (68.0 * s)).floor() as usize).clamp(0, 3);
        let has_multi_pages = prelim_max > 0 && sessions.len() > prelim_max;
        let pills_avail_w = if has_multi_pages {
            (avail_sources_w - 6.0 * s).max(0.0)
        } else {
            avail_sources_w
        };
        let page_size = if prelim_max == 0 {
            0
        } else if has_multi_pages {
            ((pills_avail_w / (68.0 * s)).floor() as usize).clamp(1, 3)
        } else {
            prelim_max
        };

        let (clamped_page, page_count, start, end) =
            paginate_source_indices(sessions.len(), page_size, drawer_page);
        drawer_page_size = page_size;
        drawer_page_count = page_count;
        drawer_page_index = clamped_page;

        if end > start {
            let slot_count = sessions.len().min(page_size).max(end - start);
            let pill_gap = 4.0 * s;
            let each_w =
                ((pills_avail_w - pill_gap * (slot_count as f32 - 1.0)) / slot_count as f32)
                    .min(118.0 * s);
            for sess in &sessions[start..end] {
                let pr = RectF::new(dx, dr.top + 3.0 * s, dx + each_w, dr.bottom - 3.0 * s);
                source_pills.push(SourcePillHitbox {
                    rect: pr,
                    pid: sess.pid,
                    app_name: sess.app_name.clone(),
                    peak: sess.peak,
                    volume: sess.volume,
                    muted: sess.muted,
                });
                dx += each_w + pill_gap;
            }
        }
        Some(dr)
    } else {
        None
    };

    ComputedLayout {
        total_width,
        total_height: h,
        pill_rect,
        art_rect,
        text_rect,
        progress_rect,
        prev_rect,
        play_rect,
        next_rect,
        spectrum_rect,
        spectrum_bands,
        style_btn_rect,
        mode_btn_rect,
        drawer_btn_rect,
        drawer_rect,
        sources_area_rect,
        drawer_page_size,
        drawer_page_count,
        drawer_page_index,
        source_pills,
        theme_dots,
        reveal_capsule_rect,
        reveal_alpha,
        single_line_text,
        content_alpha: 1.0,
        morph_progress: None,
    }
}

pub fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

pub fn ease_in_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) * 0.5
    }
}

/// Computes the two clockwise morphing quads `[half_0, half_1]` smoothly transforming Play (0.0) <-> Pause (1.0).
pub fn compute_play_pause_morph_polys(
    cx: f32,
    cy: f32,
    r: f32,
    bw: f32,
    gap: f32,
    s: f32,
    raw_t: f32,
) -> ([(f32, f32); 4], [(f32, f32); 4]) {
    let t = raw_t.clamp(0.0, 1.0);
    let m = ease_in_out_cubic(t);
    let angle = m * std::f32::consts::FRAC_PI_2;
    let (sin_a, cos_a) = angle.sin_cos();
    let spin_scale = 1.0 - 0.11 * (std::f32::consts::PI * t).sin().max(0.0);
    let overlap = (1.0 - (t / 0.12).clamp(0.0, 1.0)) * 0.35 * s;

    let play_0 = [
        (-0.65 * r, -r),
        (0.95 * r, 0.0),
        (0.95 * r, overlap),
        (-0.65 * r, overlap),
    ];
    let pause_0 = [
        (-r, -gap - bw),
        (r, -gap - bw),
        (r, -gap),
        (-r, -gap),
    ];

    let play_1 = [
        (-0.65 * r, -overlap),
        (0.95 * r, -overlap),
        (0.95 * r, 0.0),
        (-0.65 * r, r),
    ];
    let pause_1 = [
        (-r, gap),
        (r, gap),
        (r, gap + bw),
        (-r, gap + bw),
    ];

    let transform_quad = |a: [(f32, f32); 4], b: [(f32, f32); 4]| -> [(f32, f32); 4] {
        let mut out = [(0.0f32, 0.0f32); 4];
        for i in 0..4 {
            let lx = (a[i].0 + (b[i].0 - a[i].0) * m) * spin_scale;
            let ly = (a[i].1 + (b[i].1 - a[i].1) * m) * spin_scale;
            out[i] = (cx + lx * cos_a - ly * sin_a, cy + lx * sin_a + ly * cos_a);
        }
        out
    };

    (transform_quad(play_0, pause_0), transform_quad(play_1, pause_1))
}

/// Computes silky spring-kick kinematics for Previous (`dir = -1.0`) and Next (`dir = +1.0`) track clicks.
pub fn compute_skip_click_kinematics(raw_t: f32, dir: f32, s: f32) -> SkipClickKinematics {
    if raw_t <= 0.0 || raw_t >= 1.0 {
        return SkipClickKinematics {
            tri_dx: 0.0,
            tri_scale_x: 1.0,
            tri_scale_y: 1.0,
            bar_dx: 0.0,
            bar_scale_y: 1.0,
            ghost_dx: 0.0,
            ghost_alpha: 0.0,
            highlight_mix: 0.0,
        };
    }
    let t = raw_t.clamp(0.0, 1.0);
    let e = ease_out_cubic(t);
    let impulse = (std::f32::consts::PI * e).sin().max(0.0);
    let bar_impulse = (std::f32::consts::PI * ease_out_cubic((t * 1.18).min(1.0)))
        .sin()
        .max(0.0);
    let d = if dir >= 0.0 { 1.0 } else { -1.0 };

    SkipClickKinematics {
        tri_dx: d * 3.1 * s * impulse,
        tri_scale_x: 1.0 + 0.14 * impulse,
        tri_scale_y: 1.0 - 0.09 * impulse,
        bar_dx: d * 1.15 * s * bar_impulse,
        bar_scale_y: 1.0 + 0.18 * bar_impulse,
        ghost_dx: d * 5.2 * s * e,
        ghost_alpha: (1.0 - e) * 0.58,
        highlight_mix: impulse,
    }
}

/// Mild spring pop-in easing with subtle 3% overshoot for incoming lyric lines.
pub fn ease_out_back(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let c1 = 1.15;
    let c3 = c1 + 1.0;
    1.0 + c3 * (t - 1.0).powi(3) + c1 * (t - 1.0).powi(2)
}

pub fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

pub fn lerp_rect(a: RectF, b: RectF, t: f32) -> RectF {
    RectF::new(
        lerp_f32(a.left, b.left, t),
        lerp_f32(a.top, b.top, t),
        lerp_f32(a.right, b.right, t),
        lerp_f32(a.bottom, b.bottom, t),
    )
}

fn lerp_opt(from: Option<RectF>, to: Option<RectF>, t: f32, slide_dx: f32) -> Option<RectF> {
    match (from, to) {
        (Some(a), Some(b)) => Some(lerp_rect(a, b, t)),
        (None, Some(b)) => Some(RectF::new(
            b.left + slide_dx * (1.0 - t),
            b.top,
            b.right + slide_dx * (1.0 - t),
            b.bottom,
        )),
        (_, None) => None,
    }
}

/// Smoothly morphs between `from` and `to` layouts without resizing the underlying swap-chain mid-flight.
pub fn interpolate_layout(from: &ComputedLayout, to: &ComputedLayout, raw_t: f32) -> ComputedLayout {
    interpolate_layout_with_fade(from, to, raw_t, true)
}

/// Morphs between `from` and `to` layouts while optionally keeping content alpha opaque (e.g. taskbar resize).
pub fn interpolate_layout_with_fade(
    from: &ComputedLayout,
    to: &ComputedLayout,
    raw_t: f32,
    fade_content: bool,
) -> ComputedLayout {
    let t = raw_t.clamp(0.0, 1.0);
    let e = ease_out_cubic(t);

    let pill_rect = lerp_rect(from.pill_rect, to.pill_rect, e);
    let spectrum_rect = lerp_rect(from.spectrum_rect, to.spectrum_rect, e);
    let art_rect = lerp_opt(from.art_rect, to.art_rect, e, -8.0);
    let text_rect = lerp_opt(from.text_rect, to.text_rect, e, -12.0);
    let progress_rect = lerp_opt(from.progress_rect, to.progress_rect, e, -12.0);
    let prev_rect = lerp_opt(from.prev_rect, to.prev_rect, e, -10.0);
    let play_rect = lerp_opt(from.play_rect, to.play_rect, e, -10.0);
    let next_rect = lerp_opt(from.next_rect, to.next_rect, e, -10.0);
    let style_btn_rect = lerp_opt(from.style_btn_rect, to.style_btn_rect, e, 8.0);
    let mode_btn_rect = lerp_opt(from.mode_btn_rect, to.mode_btn_rect, e, 8.0);
    let drawer_btn_rect = lerp_opt(from.drawer_btn_rect, to.drawer_btn_rect, e, 8.0);
    let drawer_rect = lerp_opt(from.drawer_rect, to.drawer_rect, e, 18.0);
    let sources_area_rect = lerp_opt(from.sources_area_rect, to.sources_area_rect, e, 18.0);

    let source_pills = to
        .source_pills
        .iter()
        .map(|tp| {
            let from_r = from
                .source_pills
                .iter()
                .find(|fp| fp.pid == tp.pid)
                .map(|fp| fp.rect);
            let rect = lerp_opt(from_r, Some(tp.rect), e, 16.0).unwrap_or(tp.rect);
            SourcePillHitbox {
                rect,
                pid: tp.pid,
                app_name: tp.app_name.clone(),
                peak: tp.peak,
                volume: tp.volume,
                muted: tp.muted,
            }
        })
        .collect();

    let theme_dots = to
        .theme_dots
        .iter()
        .map(|td| {
            let from_r = from
                .theme_dots
                .iter()
                .find(|fd| fd.theme == td.theme)
                .map(|fd| fd.rect);
            let rect = lerp_opt(from_r, Some(td.rect), e, 16.0).unwrap_or(td.rect);
            ThemeDotHitbox {
                rect,
                theme: td.theme,
            }
        })
        .collect();

    let reveal_capsule_rect = lerp_opt(from.reveal_capsule_rect, to.reveal_capsule_rect, e, -10.0);

    ComputedLayout {
        total_width: from.total_width.max(to.total_width),
        total_height: to.total_height,
        pill_rect,
        art_rect,
        text_rect,
        progress_rect,
        prev_rect,
        play_rect,
        next_rect,
        spectrum_rect,
        spectrum_bands: to.spectrum_bands,
        style_btn_rect,
        mode_btn_rect,
        drawer_btn_rect,
        drawer_rect,
        sources_area_rect,
        drawer_page_size: to.drawer_page_size,
        drawer_page_count: to.drawer_page_count,
        drawer_page_index: to.drawer_page_index,
        source_pills,
        theme_dots,
        reveal_capsule_rect,
        reveal_alpha: lerp_f32(from.reveal_alpha, to.reveal_alpha, e),
        single_line_text: to.single_line_text,
        content_alpha: if fade_content {
            (t * 1.45).clamp(0.0, 1.0)
        } else {
            1.0
        },
        morph_progress: Some(e),
    }
}

/// Resolves inline text lines for Standard/OpticalFocus (subtitle slot) and Compact (reuses song title slot).
/// Returns `(line1, line2, prev_inline_lyric, is_lyric_active)`.
pub fn resolve_inline_display(
    mode: LayoutMode,
    lyrics_mode: LyricsMode,
    show_translation: bool,
    media: &UnifiedMediaState,
    lyric_frame: Option<&LyricRenderFrame>,
    track_elapsed_secs: f32,
    hovering_text: bool,
) -> (String, String, Option<String>, bool) {
    if lyrics_mode == LyricsMode::InlineSubtitle && track_elapsed_secs >= 4.0 && !hovering_text {
        if let Some(lyr) = lyric_frame {
            let combined = if lyr.is_instrumental {
                lyr.current_text.trim().to_string()
            } else {
                format_inline_lyric(
                    &lyr.current_text,
                    lyr.current_phonetic.as_deref(),
                    lyr.current_trans.as_deref(),
                    show_translation,
                )
            };
            let lyric_str = format!("♪ {combined}");
            let prev_str = if lyr.is_instrumental {
                None
            } else {
                lyr.prev_text.as_deref().map(|pt| {
                    let pc = format_inline_lyric(
                        pt,
                        lyr.prev_phonetic.as_deref(),
                        lyr.prev_trans.as_deref(),
                        show_translation,
                    );
                    format!("♪ {pc}")
                })
            };
            if mode == LayoutMode::Compact {
                return (lyric_str, media.subtitle.clone(), prev_str, true);
            }
            return (media.title.clone(), lyric_str, prev_str, true);
        }
    }
    let line1 = if mode == LayoutMode::Compact && media.title == "LumenBar" {
        media.source_label.clone()
    } else {
        media.title.clone()
    };
    (line1, media.subtitle.clone(), None, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_inside(r: RectF, max_w: f32, max_h: f32, name: &str) {
        assert!(
            r.left >= 0.0 && r.top >= 0.0 && r.right <= max_w + 0.5 && r.bottom <= max_h + 0.5,
            "{name} ({:?}) exceeds bounds {max_w}x{max_h}",
            r
        );
    }

    #[test]
    fn all_three_modes_and_drawer_stay_strictly_inside_taskbar() {
        let media = UnifiedMediaState {
            title: "Test Song".to_string(),
            artist: "Artist".to_string(),
            subtitle: "Artist · Spotify".to_string(),
            source_id: String::new(),
            source_label: "Spotify".to_string(),
            is_playing: true,
            playback_rate: 1.0,
            has_smtc_timeline: true,
            can_control: true,
            progress: Some(0.5),
            position_secs: 30.0,
            duration_secs: 60.0,
            icon_or_art: None,
            album_palette: None,
            extra_sources_count: 1,
            track_revision: 1,
            has_audio: true,
            has_smtc_live_lyrics: false,
            smtc_live_lyric: None,
        };
        let sessions = vec![
            AudioSessionInfo {
                pid: 1,
                app_name: "Spotify".to_string(),
                window_title: String::new(),
                peak: 0.5,
                volume: 0.8,
                muted: false,
                first_seen_seq: 1,
                recently_active: true,
                icon_bgra: None,
            },
            AudioSessionInfo {
                pid: 2,
                app_name: "Discord".to_string(),
                window_title: String::new(),
                peak: 0.2,
                volume: 0.6,
                muted: false,
                first_seen_seq: 2,
                recently_active: true,
                icon_bgra: None,
            },
        ];

        for mode in [LayoutMode::Standard, LayoutMode::OpticalFocus, LayoutMode::Compact] {
            for drawer in [false, true] {
                let avail_w = 680;
                let tb_h = 48;
                let layout = compute_layout(
                    mode,
                    drawer,
                    0,
                    true,
                    avail_w,
                    tb_h,
                    1.0,
                    &media,
                    &sessions,
                    1.0,
                );
                assert!(layout.total_width <= avail_w as f32);
                assert_eq!(layout.total_height, tb_h as f32);
                assert_inside(layout.pill_rect, avail_w as f32, tb_h as f32, "pill");
                assert_inside(layout.spectrum_rect, avail_w as f32, tb_h as f32, "spectrum");
                if mode != LayoutMode::Compact {
                    for (name, opt_r) in [
                        ("art", layout.art_rect),
                        ("text", layout.text_rect),
                        ("prev", layout.prev_rect),
                        ("play", layout.play_rect),
                        ("next", layout.next_rect),
                    ] {
                        if let Some(r) = opt_r {
                            assert!(
                                r.right <= layout.spectrum_rect.left + 0.5,
                                "{name} ({:?}) overlaps spectrum ({:?}) in {:?}",
                                r,
                                layout.spectrum_rect,
                                mode
                            );
                        }
                    }
                }
                if let Some(r) = layout.drawer_rect {
                    assert_inside(r, avail_w as f32, tb_h as f32, "drawer");
                }
                for p in &layout.source_pills {
                    assert_inside(p.rect, avail_w as f32, tb_h as f32, "source_pill");
                }
                for d in &layout.theme_dots {
                    assert_inside(d.rect, avail_w as f32, tb_h as f32, "theme_dot");
                }
            }
        }
    }

    #[test]
    fn mode_transition_interpolates_smoothly_inside_bounds() {
        let media = UnifiedMediaState {
            title: "Test".to_string(),
            artist: "Artist".to_string(),
            subtitle: "Artist".to_string(),
            source_id: String::new(),
            source_label: "Spotify".to_string(),
            is_playing: true,
            playback_rate: 1.0,
            has_smtc_timeline: true,
            can_control: true,
            progress: Some(0.5),
            position_secs: 30.0,
            duration_secs: 60.0,
            icon_or_art: None,
            album_palette: None,
            extra_sources_count: 0,
            track_revision: 1,
            has_audio: true,
            has_smtc_live_lyrics: false,
            smtc_live_lyric: None,
        };
        let std_l = compute_layout(LayoutMode::Standard, false, 0, true, 640, 48, 1.0, &media, &[], 0.0);
        let opt_l = compute_layout(LayoutMode::OpticalFocus, false, 0, true, 640, 48, 1.0, &media, &[], 0.0);
        let cmp_l = compute_layout(LayoutMode::Compact, false, 0, true, 640, 48, 1.0, &media, &[], 0.0);

        for (from, to) in [(&std_l, &opt_l), (&opt_l, &cmp_l), (&cmp_l, &std_l)] {
            let mut prev_w = from.pill_rect.width();
            for t in [0.0f32, 0.25, 0.5, 0.75, 1.0] {
                let m = interpolate_layout(from, to, t);
                assert!(m.total_width <= 640.0);
                assert_inside(m.pill_rect, m.total_width, 48.0, "morph_pill");
                assert_inside(m.spectrum_rect, m.total_width, 48.0, "morph_spectrum");
                let cur_w = m.pill_rect.width();
                if to.pill_rect.width() >= from.pill_rect.width() {
                    assert!(cur_w + 0.01 >= prev_w);
                } else {
                    assert!(cur_w - 0.01 <= prev_w);
                }
                prev_w = cur_w;
            }
        }
    }

    #[test]
    fn compact_mode_reuses_title_for_inline_lyrics() {
        let media = UnifiedMediaState {
            title: "Collateral".to_string(),
            artist: "The Midnight".to_string(),
            subtitle: "The Midnight · 网易云音乐".to_string(),
            source_id: String::new(),
            source_label: "网易云音乐".to_string(),
            is_playing: true,
            playback_rate: 1.0,
            has_smtc_timeline: true,
            can_control: true,
            progress: Some(0.3),
            position_secs: 18.0,
            duration_secs: 200.0,
            icon_or_art: None,
            album_palette: None,
            extra_sources_count: 0,
            track_revision: 2,
            has_audio: true,
            has_smtc_live_lyrics: false,
            smtc_live_lyric: None,
        };
        let lyr = LyricRenderFrame {
            current_text: "Chasing the neon light".to_string(),
            current_trans: Some("追逐霓虹微光".to_string()),
            current_phonetic: None,
            is_instrumental: false,
            progress: 0.4,
            karaoke_progress: 0.45,
            prev_text: Some("Old line".to_string()),
            prev_trans: None,
            prev_phonetic: None,
            anim_t: 0.5,
        };

        // Before 4s or when hovering, keeps artist/source & title
        let (l1_early, l2_early, _, act_early) = resolve_inline_display(
            LayoutMode::Standard,
            LyricsMode::InlineSubtitle,
            true,
            &media,
            Some(&lyr),
            2.0,
            false,
        );
        assert!(!act_early);
        assert_eq!(l1_early, "Collateral");
        assert_eq!(l2_early, "The Midnight · 网易云音乐");

        // After 4s in Standard: line2 becomes single-line bilingual lyrics
        let (l1_std, l2_std, prev_std, act_std) = resolve_inline_display(
            LayoutMode::Standard,
            LyricsMode::InlineSubtitle,
            true,
            &media,
            Some(&lyr),
            5.0,
            false,
        );
        assert!(act_std);
        assert_eq!(l1_std, "Collateral");
        assert_eq!(l2_std, "♪ Chasing the neon light  ·  追逐霓虹微光");
        assert_eq!(prev_std.as_deref(), Some("♪ Old line"));

        // After 4s in Compact: line1 (title slot) is reused for lyrics!
        let (l1_cmp, _, _, act_cmp) = resolve_inline_display(
            LayoutMode::Compact,
            LyricsMode::InlineSubtitle,
            false,
            &media,
            Some(&lyr),
            5.0,
            false,
        );
        assert!(act_cmp);
        assert_eq!(l1_cmp, "♪ Chasing the neon light");

        // When LyricsMode is Off or FloatingAbove, inline text stays normal
        let (l1_flt, _, _, act_flt) = resolve_inline_display(
            LayoutMode::Compact,
            LyricsMode::FloatingAbove,
            true,
            &media,
            Some(&lyr),
            5.0,
            false,
        );
        assert!(!act_flt);
        assert_eq!(l1_flt, "Collateral");

        // Phonetic annotation formats cleanly inline
        let lyr_jp = LyricRenderFrame {
            current_text: "桜の匂い".to_string(),
            current_trans: Some("樱花的香气".to_string()),
            current_phonetic: Some("さくらのにおい".to_string()),
            is_instrumental: false,
            progress: 0.5,
            karaoke_progress: 0.5,
            prev_text: None,
            prev_trans: None,
            prev_phonetic: None,
            anim_t: 1.0,
        };
        let (_, l2_jp, _, act_jp) = resolve_inline_display(
            LayoutMode::Standard,
            LyricsMode::InlineSubtitle,
            true,
            &media,
            Some(&lyr_jp),
            5.0,
            false,
        );
        assert!(act_jp);
        assert_eq!(l2_jp, "♪ 桜の匂い (さくらのにおい)  ·  樱花的香气");

        // Instrumental frame displays clean instrumental marker
        let lyr_inst = LyricRenderFrame {
            current_text: "纯音乐 · 器乐欣赏".to_string(),
            current_trans: None,
            current_phonetic: None,
            is_instrumental: true,
            progress: 0.2,
            karaoke_progress: 0.0,
            prev_text: None,
            prev_trans: None,
            prev_phonetic: None,
            anim_t: 1.0,
        };
        let (_, l2_inst, _, act_inst) = resolve_inline_display(
            LayoutMode::Standard,
            LyricsMode::InlineSubtitle,
            true,
            &media,
            Some(&lyr_inst),
            5.0,
            false,
        );
        assert!(act_inst);
        assert_eq!(l2_inst, "♪ 纯音乐 · 器乐欣赏");
    }

    #[test]
    fn spectrum_toggle_layout_behavior() {
        let media = UnifiedMediaState {
            title: "Test".to_string(),
            artist: "Artist".to_string(),
            subtitle: "Artist".to_string(),
            source_id: String::new(),
            source_label: "Spotify".to_string(),
            is_playing: true,
            playback_rate: 1.0,
            has_smtc_timeline: true,
            can_control: true,
            progress: Some(0.5),
            position_secs: 30.0,
            duration_secs: 60.0,
            icon_or_art: None,
            album_palette: None,
            extra_sources_count: 0,
            track_revision: 1,
            has_audio: true,
            has_smtc_live_lyrics: false,
            smtc_live_lyric: None,
        };
        let std_on = compute_layout(LayoutMode::Standard, false, 0, true, 640, 48, 1.0, &media, &[], 0.0);
        let std_off = compute_layout(LayoutMode::Standard, false, 0, false, 640, 48, 1.0, &media, &[], 0.0);
        let btn_on = std_on.style_btn_rect.expect("standard style btn on");
        let btn_off = std_off.style_btn_rect.expect("standard style btn off");
        assert_eq!(btn_on.left, btn_off.left);
        assert_eq!(btn_on.right, btn_off.right);
        assert_eq!(std_on.pill_rect.width(), std_off.pill_rect.width());

        let opt_on = compute_layout(LayoutMode::OpticalFocus, false, 0, true, 640, 48, 1.0, &media, &[], 0.0);
        let opt_btn = opt_on.style_btn_rect.expect("optical focus exposes spectrum toggle");
        assert!(opt_btn.left >= opt_on.spectrum_rect.right);

        let cmp_on = compute_layout(LayoutMode::Compact, false, 0, true, 640, 48, 1.0, &media, &[], 0.0);
        let cmp_off = compute_layout(LayoutMode::Compact, false, 0, false, 640, 48, 1.0, &media, &[], 0.0);
        assert!(cmp_on.spectrum_rect.width() > 0.0);
        assert_eq!(cmp_off.spectrum_rect.width(), 0.0);
        assert!(
            cmp_off.text_rect.unwrap().width() > cmp_on.text_rect.unwrap().width(),
            "compact mode should reclaim spectrum width for text when spectrum is off"
        );
    }

    #[test]
    fn interpolate_layout_with_fade_preserves_content_alpha_for_resize_morph() {
        let media = UnifiedMediaState {
            title: "Test".to_string(),
            artist: "Artist".to_string(),
            subtitle: "Artist".to_string(),
            source_id: String::new(),
            source_label: "Spotify".to_string(),
            is_playing: true,
            playback_rate: 1.0,
            has_smtc_timeline: true,
            can_control: true,
            progress: Some(0.5),
            position_secs: 30.0,
            duration_secs: 60.0,
            icon_or_art: None,
            album_palette: None,
            extra_sources_count: 0,
            track_revision: 1,
            has_audio: true,
            has_smtc_live_lyrics: false,
            smtc_live_lyric: None,
        };
        let wide = compute_layout(LayoutMode::Standard, false, 0, true, 640, 48, 1.0, &media, &[], 0.0);
        let narrow = compute_layout(LayoutMode::Standard, false, 0, true, 380, 48, 1.0, &media, &[], 0.0);

        let shrink_start = interpolate_layout_with_fade(&wide, &narrow, 0.0, false);
        assert_eq!(shrink_start.content_alpha, 1.0);
        assert_eq!(shrink_start.morph_progress, Some(0.0));
        assert_eq!(shrink_start.total_width, wide.total_width.max(narrow.total_width));
        assert!((shrink_start.pill_rect.width() - wide.pill_rect.width()).abs() < 1e-4);

        let shrink_mid = interpolate_layout_with_fade(&wide, &narrow, 0.25, false);
        assert_eq!(shrink_mid.content_alpha, 1.0);
        assert_eq!(shrink_mid.morph_progress, Some(ease_out_cubic(0.25)));
        assert!(shrink_mid.pill_rect.width() < wide.pill_rect.width());
        assert!(shrink_mid.pill_rect.width() > narrow.pill_rect.width());

        let expand_mid = interpolate_layout_with_fade(&narrow, &wide, 0.25, false);
        assert_eq!(expand_mid.content_alpha, 1.0);
        assert_eq!(expand_mid.total_width, wide.total_width.max(narrow.total_width));
        assert!(expand_mid.pill_rect.width() > narrow.pill_rect.width());
        assert!(expand_mid.pill_rect.width() < wide.pill_rect.width());

        let fading_mid = interpolate_layout_with_fade(&wide, &narrow, 0.25, true);
        assert!(fading_mid.content_alpha < 1.0);
    }

    #[test]
    fn drawer_pagination_slices_clamps_and_wraps_pages() {
        assert_eq!(paginate_source_indices(0, 3, 2), (0, 0, 0, 0));
        assert_eq!(paginate_source_indices(5, 3, 0), (0, 2, 0, 3));
        assert_eq!(paginate_source_indices(5, 3, 1), (1, 2, 3, 5));
        assert_eq!(paginate_source_indices(5, 3, 9), (1, 2, 3, 5));

        assert_eq!(step_drawer_page(0, 3, 1), 1);
        assert_eq!(step_drawer_page(2, 3, 1), 0);
        assert_eq!(step_drawer_page(0, 3, -1), 2);
        assert_eq!(step_drawer_page(0, 1, -1), 0);

        let media = UnifiedMediaState {
            title: "Test".to_string(),
            artist: "Artist".to_string(),
            subtitle: "Artist".to_string(),
            source_id: String::new(),
            source_label: "Spotify".to_string(),
            is_playing: true,
            playback_rate: 1.0,
            has_smtc_timeline: true,
            can_control: true,
            progress: Some(0.5),
            position_secs: 30.0,
            duration_secs: 60.0,
            icon_or_art: None,
            album_palette: None,
            extra_sources_count: 2,
            track_revision: 1,
            has_audio: true,
            has_smtc_live_lyrics: false,
            smtc_live_lyric: None,
        };
        let sessions: Vec<AudioSessionInfo> = (1..=5)
            .map(|pid| AudioSessionInfo {
                pid,
                app_name: format!("App{pid}"),
                window_title: String::new(),
                peak: 0.2,
                volume: 0.5,
                muted: false,
                first_seen_seq: pid as u64,
                recently_active: true,
                icon_bgra: None,
            })
            .collect();

        let p0 = compute_layout(LayoutMode::Standard, true, 0, true, 900, 48, 1.0, &media, &sessions, 0.0);
        let p1 = compute_layout(LayoutMode::Standard, true, 1, true, 900, 48, 1.0, &media, &sessions, 0.0);
        assert_eq!(p0.drawer_page_size, 3);
        assert_eq!(p0.drawer_page_count, 2);
        assert_eq!(p0.drawer_page_index, 0);
        assert_eq!(p0.source_pills.iter().map(|p| p.pid).collect::<Vec<_>>(), vec![1, 2, 3]);
        assert_eq!(p1.drawer_page_index, 1);
        assert_eq!(p1.source_pills.iter().map(|p| p.pid).collect::<Vec<_>>(), vec![4, 5]);
        assert!(p0.sources_area_rect.is_some());
        // Last page aligns column width to full page width
        assert!((p0.source_pills[0].rect.width() - p1.source_pills[0].rect.width()).abs() < 1e-3);
    }

    #[test]
    fn flip_clock_group_motion_starts_at_rest_and_settles_cleanly() {
        let ((o_dy0, o_sy0, o_a0), (i_dy0, i_sy0, i_a0)) =
            compute_flip_clock_group_motion(0.0, 1.0, 36.0);
        assert_eq!(o_dy0, 0.0);
        assert!((o_sy0 - 1.0).abs() < 1e-6);
        assert!((o_a0 - 1.0).abs() < 1e-6);
        assert!((i_dy0 - 36.0).abs() < 1e-4);
        assert!((i_sy0 - 0.62).abs() < 1e-6);
        assert_eq!(i_a0, 0.0);

        let ((o_dy1, _, o_a1), (i_dy1, i_sy1, i_a1)) =
            compute_flip_clock_group_motion(1.0, 1.0, 36.0);
        assert!((o_dy1 + 36.0).abs() < 1e-4);
        assert_eq!(o_a1, 0.0);
        assert!(i_dy1.abs() < 1e-4);
        assert!((i_sy1 - 1.0).abs() < 1e-6);
        assert!((i_a1 - 1.0).abs() < 1e-6);
    }

    #[test]
    fn play_pause_morph_matches_play_and_pause_endpoints() {
        let (q0_play, q1_play) = compute_play_pause_morph_polys(100.0, 50.0, 10.0, 2.0, 2.0, 1.0, 0.0);
        assert!((q0_play[0].0 - 93.5).abs() < 1e-3 && (q0_play[0].1 - 40.0).abs() < 1e-3);
        assert!((q0_play[1].0 - 109.5).abs() < 1e-3 && (q0_play[1].1 - 50.0).abs() < 1e-3);
        assert!((q1_play[3].0 - 93.5).abs() < 1e-3 && (q1_play[3].1 - 60.0).abs() < 1e-3);

        let (q0_pause, q1_pause) = compute_play_pause_morph_polys(100.0, 50.0, 10.0, 2.0, 2.0, 1.0, 1.0);
        let right_min_x = q0_pause.iter().map(|p| p.0).fold(f32::INFINITY, f32::min);
        let right_max_x = q0_pause.iter().map(|p| p.0).fold(f32::NEG_INFINITY, f32::max);
        let left_min_x = q1_pause.iter().map(|p| p.0).fold(f32::INFINITY, f32::min);
        let left_max_x = q1_pause.iter().map(|p| p.0).fold(f32::NEG_INFINITY, f32::max);
        assert!((left_min_x - 96.0).abs() < 1e-3 && (left_max_x - 98.0).abs() < 1e-3);
        assert!((right_min_x - 102.0).abs() < 1e-3 && (right_max_x - 104.0).abs() < 1e-3);
    }

    #[test]
    fn skip_click_kinematics_kicks_directionally_and_settles_to_rest() {
        let rest0 = compute_skip_click_kinematics(0.0, 1.0, 1.5);
        assert_eq!(rest0.tri_dx, 0.0);
        assert_eq!(rest0.ghost_alpha, 0.0);

        let peak_next = compute_skip_click_kinematics(0.22, 1.0, 1.0);
        let peak_prev = compute_skip_click_kinematics(0.22, -1.0, 1.0);
        assert!(peak_next.tri_dx > 2.0 && peak_next.ghost_dx > 0.0);
        assert!((peak_prev.tri_dx + peak_next.tri_dx).abs() < 1e-4);
        assert!(peak_next.highlight_mix > 0.5);

        let end = compute_skip_click_kinematics(1.0, 1.0, 1.5);
        assert_eq!(end.tri_dx, 0.0);
        assert_eq!(end.bar_scale_y, 1.0);
    }
}
