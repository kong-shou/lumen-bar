use crate::config::{ColorTheme, DockAlignment, LayoutMode, LyricsMode, OpticalStyle};
use crate::i18n::{tr, ResolvedLang};
use crate::ui::RectF;
use std::cell::RefCell;
use std::sync::atomic::{AtomicIsize, Ordering};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, PostMessageW, WM_ACTIVATE, WM_APP, WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_RBUTTONUP,
};

pub const WM_MENU_EVENT: u32 = WM_APP + 50;
const WM_MOUSELEAVE: u32 = 0x02A3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuHit {
    Mode(LayoutMode),
    Style(OpticalStyle),
    ToggleSpectrum,
    ToggleMirror,
    ToggleWindowPulse,
    SensitivityDelta(i32),
    SensitivityReset,
    Theme(ColorTheme),
    Lyrics(LyricsMode),
    ToggleTranslation,
    ReloadLyrics,
    LyricOffsetDelta(i32),
    LyricOffsetReset,
    BgOff,
    BgSample,
    BgPickFile,
    BgOpacityDelta(i32),
    BgOpacityReset,
    Dock(DockAlignment),
    CycleMonitor,
    CycleLanguage,
    ToggleHideFullscreen,
    ToggleDrawer,
    ResetOffset,
    ToggleAutoStart,
    CheckUpdate,
    Exit,
}

#[derive(Debug, Clone)]
pub struct MenuChip {
    pub rect: RectF,
    pub label: &'static str,
    pub hit: MenuHit,
}

#[derive(Debug, Clone)]
pub struct MenuSectionLabel {
    pub rect: RectF,
    pub text: &'static str,
}

#[derive(Debug, Clone)]
pub struct MenuLayout {
    pub width: f32,
    pub height: f32,
    pub panel_rect: RectF,
    pub header_rect: RectF,
    pub sections: Vec<MenuSectionLabel>,
    pub chips: Vec<MenuChip>,
    pub sensitivity_label_rect: RectF,
    pub offset_label_rect: RectF,
    pub bg_opacity_label_rect: RectF,
    pub dividers: Vec<f32>,
}

pub fn compute_menu_layout(dpi_scale: f32, lang: ResolvedLang) -> MenuLayout {
    let s = dpi_scale.max(1.0);
    let margin = 4.0 * s;
    let pad_x = 12.0 * s;
    let panel_w = 312.0 * s;
    let total_w = panel_w + margin * 2.0;
    let inner_x0 = margin + pad_x;
    let inner_x1 = margin + panel_w - pad_x;
    let inner_w = inner_x1 - inner_x0;

    let mut y = margin + 8.0 * s;
    let header_rect = RectF::new(inner_x0, y, inner_x1, y + 18.0 * s);
    y += 22.0 * s;

    let mut sections = Vec::new();
    let mut chips = Vec::new();
    let mut dividers = Vec::new();

    let push_section = |y: &mut f32, sections: &mut Vec<MenuSectionLabel>, title: &'static str| {
        sections.push(MenuSectionLabel {
            rect: RectF::new(inner_x0, *y, inner_x1, *y + 13.0 * s),
            text: title,
        });
        *y += 15.0 * s;
    };

    let gap = 5.0 * s;
    let col3_w = (inner_w - gap * 2.0) / 3.0;
    let col2_w = (inner_w - gap) / 2.0;
    let row_h = 22.0 * s;
    let compact_h = 21.0 * s;
    let small_btn_w = 42.0 * s;
    let small_gap = 4.0 * s;
    let btns_total_w = small_btn_w * 3.0 + small_gap * 2.0;
    let bx0 = inner_x1 - btns_total_w;

    // 1. Layout Mode (3 columns)
    push_section(&mut y, &mut sections, tr(lang, "布局模式", "Layout Mode"));
    for (i, mode) in [
        LayoutMode::Standard,
        LayoutMode::OpticalFocus,
        LayoutMode::Compact,
    ]
    .into_iter()
    .enumerate()
    {
        let x0 = inner_x0 + i as f32 * (col3_w + gap);
        chips.push(MenuChip {
            rect: RectF::new(x0, y, x0 + col3_w, y + row_h),
            label: mode.label_i18n(lang),
            hit: MenuHit::Mode(mode),
        });
    }
    y += row_h + 7.0 * s;

    // 2. Optical Spectrum Styles (2 rows x 3 cols = 6 styles) + Mirror & Sensitivity row
    push_section(
        &mut y,
        &mut sections,
        tr(lang, "光学频谱 & 细节", "Optical Spectrum & Detail"),
    );
    let styles = [
        OpticalStyle::PrismBars,
        OpticalStyle::AuroraWave,
        OpticalStyle::OpticalFilaments,
        OpticalStyle::StardustMatrix,
        OpticalStyle::LiquidGlassWave,
        OpticalStyle::PulseLine,
    ];
    for (i, st) in styles.into_iter().enumerate() {
        let col = (i % 3) as f32;
        let row = (i / 3) as f32;
        let x0 = inner_x0 + col * (col3_w + gap);
        let y0 = y + row * (row_h + 4.0 * s);
        chips.push(MenuChip {
            rect: RectF::new(x0, y0, x0 + col3_w, y0 + row_h),
            label: st.label_i18n(lang),
            hit: MenuHit::Style(st),
        });
    }
    y += row_h * 2.0 + 4.0 * s + 5.0 * s;

    // Row 1: [频谱开关] [镜面倒影] [窗口闪动]
    for (i, (label, hit)) in [
        (tr(lang, "频谱开关", "Spectrum"), MenuHit::ToggleSpectrum),
        (tr(lang, "镜面倒影", "Reflection"), MenuHit::ToggleMirror),
        (tr(lang, "窗口闪动", "Beat Pulse"), MenuHit::ToggleWindowPulse),
    ]
    .into_iter()
    .enumerate()
    {
        let x0 = inner_x0 + i as f32 * (col3_w + gap);
        chips.push(MenuChip {
            rect: RectF::new(x0, y, x0 + col3_w, y + compact_h),
            label,
            hit,
        });
    }
    y += compact_h + 4.0 * s;

    // Row 2: [灵敏度 label] [-][1.0x][+]
    let sensitivity_label_rect = RectF::new(inner_x0, y, bx0 - 6.0 * s, y + compact_h);
    for (i, (label, hit)) in [
        ("-", MenuHit::SensitivityDelta(-15)),
        ("1.0x", MenuHit::SensitivityReset),
        ("+", MenuHit::SensitivityDelta(15)),
    ]
    .into_iter()
    .enumerate()
    {
        let x0 = bx0 + i as f32 * (small_btn_w + small_gap);
        chips.push(MenuChip {
            rect: RectF::new(x0, y, x0 + small_btn_w, y + compact_h),
            label,
            hit,
        });
    }
    y += compact_h + 7.0 * s;

    // 3. Color Theme (2x2 grid)
    push_section(
        &mut y,
        &mut sections,
        tr(lang, "光学配色主题", "Optical Palette"),
    );
    let themes = [
        (tr(lang, "封面取色", "Auto Album"), ColorTheme::AutoAlbum),
        (
            tr(lang, "星夜流金", "Starlight Gold"),
            ColorTheme::StarlightGold,
        ),
        (
            tr(lang, "极光棱镜", "Aurora Prism"),
            ColorTheme::AuroraPrism,
        ),
        (tr(lang, "琥珀暖光", "Amber Glass"), ColorTheme::AmberGlass),
    ];
    for (i, (label, theme)) in themes.into_iter().enumerate() {
        let col = (i % 2) as f32;
        let row = (i / 2) as f32;
        let x0 = inner_x0 + col * (col2_w + gap);
        let y0 = y + row * (row_h + 4.0 * s);
        chips.push(MenuChip {
            rect: RectF::new(x0, y0, x0 + col2_w, y0 + row_h),
            label,
            hit: MenuHit::Theme(theme),
        });
    }
    y += row_h * 2.0 + 4.0 * s + 7.0 * s;

    // 4. Lyrics Mode (3 cols + 2-col translation/reload + offset row)
    push_section(
        &mut y,
        &mut sections,
        tr(lang, "歌词显示 (逐字卡拉OK)", "Lyrics (Word Karaoke)"),
    );
    for (i, (label, lmode)) in [
        (tr(lang, "不显示", "Off"), LyricsMode::Off),
        (tr(lang, "任务栏内", "Inline"), LyricsMode::InlineSubtitle),
        (
            tr(lang, "上方悬浮", "Floating"),
            LyricsMode::FloatingAbove,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let x0 = inner_x0 + i as f32 * (col3_w + gap);
        chips.push(MenuChip {
            rect: RectF::new(x0, y, x0 + col3_w, y + row_h),
            label,
            hit: MenuHit::Lyrics(lmode),
        });
    }
    y += row_h + 4.0 * s;

    for (i, (label, hit)) in [
        (tr(lang, "双语翻译", "Translation"), MenuHit::ToggleTranslation),
        (tr(lang, "重载 / 换源", "Reload / Alt"), MenuHit::ReloadLyrics),
    ]
    .into_iter()
    .enumerate()
    {
        let x0 = inner_x0 + i as f32 * (col2_w + gap);
        chips.push(MenuChip {
            rect: RectF::new(x0, y, x0 + col2_w, y + row_h),
            label,
            hit,
        });
    }
    y += row_h + 4.0 * s;

    let offset_label_rect = RectF::new(inner_x0, y, bx0 - 6.0 * s, y + compact_h);
    for (i, (label, hit)) in [
        ("-0.5s", MenuHit::LyricOffsetDelta(-500)),
        ("0.0s", MenuHit::LyricOffsetReset),
        ("+0.5s", MenuHit::LyricOffsetDelta(500)),
    ]
    .into_iter()
    .enumerate()
    {
        let x0 = bx0 + i as f32 * (small_btn_w + small_gap);
        chips.push(MenuChip {
            rect: RectF::new(x0, y, x0 + small_btn_w, y + compact_h),
            label,
            hit,
        });
    }
    y += compact_h + 7.0 * s;

    // 5. Custom Background (3 cols + opacity row)
    push_section(&mut y, &mut sections, tr(lang, "自定义背景", "Background"));
    for (i, (label, hit)) in [
        (tr(lang, "关闭", "Off"), MenuHit::BgOff),
        (tr(lang, "示例图", "Sample"), MenuHit::BgSample),
        (tr(lang, "选图片...", "Browse..."), MenuHit::BgPickFile),
    ]
    .into_iter()
    .enumerate()
    {
        let x0 = inner_x0 + i as f32 * (col3_w + gap);
        chips.push(MenuChip {
            rect: RectF::new(x0, y, x0 + col3_w, y + row_h),
            label,
            hit,
        });
    }
    y += row_h + 4.0 * s;

    let bg_opacity_label_rect = RectF::new(inner_x0, y, bx0 - 6.0 * s, y + compact_h);
    for (i, (label, hit)) in [
        ("-10%", MenuHit::BgOpacityDelta(-10)),
        (tr(lang, "默认", "Default"), MenuHit::BgOpacityReset),
        ("+10%", MenuHit::BgOpacityDelta(10)),
    ]
    .into_iter()
    .enumerate()
    {
        let x0 = bx0 + i as f32 * (small_btn_w + small_gap);
        chips.push(MenuChip {
            rect: RectF::new(x0, y, x0 + small_btn_w, y + compact_h),
            label,
            hit,
        });
    }
    y += compact_h + 7.0 * s;

    // 6. Taskbar Docking & Language (3 dock chips + 2 monitor/language chips)
    push_section(
        &mut y,
        &mut sections,
        tr(lang, "任务栏停靠 & 语言", "Taskbar & Language"),
    );
    for (i, dock) in [
        DockAlignment::Auto,
        DockAlignment::LeftBlank,
        DockAlignment::RightBlank,
    ]
    .into_iter()
    .enumerate()
    {
        let x0 = inner_x0 + i as f32 * (col3_w + gap);
        chips.push(MenuChip {
            rect: RectF::new(x0, y, x0 + col3_w, y + row_h),
            label: dock.label_i18n(lang),
            hit: MenuHit::Dock(dock),
        });
    }
    y += row_h + 4.0 * s;

    for (i, (label, hit)) in [
        (tr(lang, "屏幕切换", "Display"), MenuHit::CycleMonitor),
        (tr(lang, "语言切换", "Language"), MenuHit::CycleLanguage),
    ]
    .into_iter()
    .enumerate()
    {
        let x0 = inner_x0 + i as f32 * (col2_w + gap);
        chips.push(MenuChip {
            rect: RectF::new(x0, y, x0 + col2_w, y + row_h),
            label,
            hit,
        });
    }
    y += row_h + 4.0 * s;

    chips.push(MenuChip {
        rect: RectF::new(inner_x0, y, inner_x1, y + row_h),
        label: tr(lang, "全屏 / 游戏免打扰", "Hide in Fullscreen / Games"),
        hit: MenuHit::ToggleHideFullscreen,
    });
    y += row_h + 7.0 * s;

    // Divider 1
    dividers.push(y);
    y += 6.0 * s;

    // 7. Compact 2x2 action grid
    for row_items in [
        [
            (tr(lang, "音源抽屉", "Sources"), MenuHit::ToggleDrawer),
            (tr(lang, "复位位置", "Reset Pos"), MenuHit::ResetOffset),
        ],
        [
            (tr(lang, "开机自启", "Autostart"), MenuHit::ToggleAutoStart),
            (tr(lang, "检查更新", "Updates"), MenuHit::CheckUpdate),
        ],
    ] {
        for (i, (label, hit)) in row_items.into_iter().enumerate() {
            let x0 = inner_x0 + i as f32 * (col2_w + gap);
            chips.push(MenuChip {
                rect: RectF::new(x0, y, x0 + col2_w, y + row_h),
                label,
                hit,
            });
        }
        y += row_h + 4.0 * s;
    }

    y += 2.0 * s;
    dividers.push(y);
    y += 6.0 * s;

    // 8. Exit row
    let exit_h = 23.0 * s;
    chips.push(MenuChip {
        rect: RectF::new(inner_x0, y, inner_x1, y + exit_h),
        label: tr(lang, "退出 LumenBar", "Exit LumenBar"),
        hit: MenuHit::Exit,
    });
    y += exit_h + 9.0 * s;

    let panel_rect = RectF::new(margin, margin, margin + panel_w, y);
    let total_h = y + margin;

    MenuLayout {
        width: total_w,
        height: total_h,
        panel_rect,
        header_rect,
        sections,
        chips,
        sensitivity_label_rect,
        offset_label_rect,
        bg_opacity_label_rect,
        dividers,
    }
}

pub fn hit_test_menu(layout: &MenuLayout, x: f32, y: f32) -> Option<MenuHit> {
    for chip in &layout.chips {
        if chip.rect.contains(x, y) {
            return Some(chip.hit);
        }
    }
    None
}

pub fn compute_menu_origin(
    cursor: (i32, i32),
    menu_w: i32,
    menu_h: i32,
    monitor: (i32, i32, i32, i32),
) -> (i32, i32) {
    let (mon_l, mon_t, mon_r, mon_b) = monitor;
    let pad = 6;
    let max_x = (mon_r - menu_w - pad).max(mon_l + pad);
    let max_y = (mon_b - menu_h - pad).max(mon_t + pad);

    let x = cursor.0.clamp(mon_l + pad, max_x);
    let y_above = cursor.1 - menu_h - 8;
    let y = if y_above >= mon_t + pad {
        y_above
    } else {
        (cursor.1 + 8).clamp(mon_t + pad, max_y)
    };
    (x, y)
}

#[derive(Debug, Clone, Copy)]
pub enum MenuEvent {
    Hover(Option<(f32, f32)>),
    Click(f32, f32),
    Dismiss,
}

static MAIN_NOTIFY_HWND: AtomicIsize = AtomicIsize::new(0);

thread_local! {
    static MENU_EVENTS: RefCell<Vec<MenuEvent>> = const { RefCell::new(Vec::new()) };
}

pub fn set_menu_notify_hwnd(hwnd: HWND) {
    MAIN_NOTIFY_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
}

pub fn drain_menu_events() -> Vec<MenuEvent> {
    MENU_EVENTS.with(|q| std::mem::take(&mut *q.borrow_mut()))
}

fn push_menu_event(ev: MenuEvent) {
    MENU_EVENTS.with(|q| q.borrow_mut().push(ev));
    let raw = MAIN_NOTIFY_HWND.load(Ordering::Relaxed);
    if raw != 0 {
        unsafe {
            let _ = PostMessageW(HWND(raw as *mut _), WM_MENU_EVENT, WPARAM(0), LPARAM(0));
        }
    }
}

pub unsafe extern "system" fn menu_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEMOVE => {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            let _ = TrackMouseEvent(&mut tme);
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            push_menu_event(MenuEvent::Hover(Some((x, y))));
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            push_menu_event(MenuEvent::Hover(None));
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            push_menu_event(MenuEvent::Click(x, y));
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            push_menu_event(MenuEvent::Dismiss);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 as u16 == VK_ESCAPE.0 {
                push_menu_event(MenuEvent::Dismiss);
            }
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) == 0 {
                push_menu_event(MenuEvent::Dismiss);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_layout_has_valid_non_overlapping_hitboxes() {
        for lang in [ResolvedLang::Zh, ResolvedLang::En] {
            let layout = compute_menu_layout(1.0, lang);
            assert!(layout.width > 280.0 && layout.height < 640.0);
            assert_eq!(layout.chips.len(), 44);

            for (i, a) in layout.chips.iter().enumerate() {
                assert!(
                    a.rect.left >= layout.panel_rect.left
                        && a.rect.right <= layout.panel_rect.right
                        && a.rect.top >= layout.panel_rect.top
                        && a.rect.bottom <= layout.panel_rect.bottom
                );
                let cx = (a.rect.left + a.rect.right) * 0.5;
                let cy = (a.rect.top + a.rect.bottom) * 0.5;
                assert_eq!(hit_test_menu(&layout, cx, cy), Some(a.hit));

                for (j, b) in layout.chips.iter().enumerate() {
                    if i == j {
                        continue;
                    }
                    let overlaps_x =
                        a.rect.left < b.rect.right - 0.5 && b.rect.left < a.rect.right - 0.5;
                    let overlaps_y =
                        a.rect.top < b.rect.bottom - 0.5 && b.rect.top < a.rect.bottom - 0.5;
                    assert!(
                        !(overlaps_x && overlaps_y),
                        "Menu chips {} and {} overlap!",
                        a.label,
                        b.label
                    );
                }
            }
        }
    }

    #[test]
    fn menu_origin_clamps_strictly_inside_monitor() {
        let mon = (0, 0, 1920, 1080);
        let (x1, y1) = compute_menu_origin((20, 1050), 320, 580, mon);
        assert!(x1 >= 6 && x1 + 320 <= 1914);
        assert!(y1 >= 6 && y1 + 580 <= 1074);

        let (x2, y2) = compute_menu_origin((1910, 15), 320, 580, mon);
        assert!(x2 >= 6 && x2 + 320 <= 1914);
        assert!(y2 >= 6 && y2 + 580 <= 1074);
    }
}
