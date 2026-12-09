use crate::config::{ColorTheme, LayoutMode, LyricsMode, OpticalStyle};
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
    Theme(ColorTheme),
    Lyrics(LyricsMode),
    ToggleTranslation,
    LyricOffsetDelta(i32),
    LyricOffsetReset,
    BgOff,
    BgSample,
    BgPickFile,
    BgOpacityDelta(i32),
    BgOpacityReset,
    ToggleDrawer,
    ResetOffset,
    ToggleAutoStart,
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
    pub offset_label_rect: RectF,
    pub bg_opacity_label_rect: RectF,
    pub dividers: Vec<f32>,
}

pub fn compute_menu_layout(dpi_scale: f32) -> MenuLayout {
    let s = dpi_scale.max(1.0);
    let margin = 4.0 * s;
    let pad_x = 12.0 * s;
    let panel_w = 286.0 * s;
    let total_w = panel_w + margin * 2.0;
    let inner_x0 = margin + pad_x;
    let inner_x1 = margin + panel_w - pad_x;
    let inner_w = inner_x1 - inner_x0;

    let mut y = margin + 10.0 * s;
    let header_rect = RectF::new(inner_x0, y, inner_x1, y + 20.0 * s);
    y += 24.0 * s;

    let mut sections = Vec::new();
    let mut chips = Vec::new();
    let mut dividers = Vec::new();

    let push_section = |y: &mut f32, sections: &mut Vec<MenuSectionLabel>, title: &'static str| {
        sections.push(MenuSectionLabel {
            rect: RectF::new(inner_x0, *y, inner_x1, *y + 15.0 * s),
            text: title,
        });
        *y += 17.0 * s;
    };

    // 1. Layout Mode (3 columns)
    push_section(&mut y, &mut sections, "布局模式");
    let gap = 5.0 * s;
    let col3_w = (inner_w - gap * 2.0) / 3.0;
    let row_h = 24.0 * s;
    for (i, (label, mode)) in [
        ("标准平铺", LayoutMode::Standard),
        ("光学主角", LayoutMode::OpticalFocus),
        ("极简紧凑", LayoutMode::Compact),
    ]
    .into_iter()
    .enumerate()
    {
        let x0 = inner_x0 + i as f32 * (col3_w + gap);
        chips.push(MenuChip {
            rect: RectF::new(x0, y, x0 + col3_w, y + row_h),
            label,
            hit: MenuHit::Mode(mode),
        });
    }
    y += row_h + 9.0 * s;

    // 2. Optical Spectrum Style (2x2 grid)
    push_section(&mut y, &mut sections, "光学频谱样式");
    let col2_w = (inner_w - gap) / 2.0;
    let styles = [
        ("棱镜光柱", OpticalStyle::PrismBars),
        ("极光双生波", OpticalStyle::AuroraWave),
        ("光子丝弦", OpticalStyle::OpticalFilaments),
        ("星尘光阵", OpticalStyle::StardustMatrix),
    ];
    for (i, (label, style)) in styles.into_iter().enumerate() {
        let col = (i % 2) as f32;
        let row = (i / 2) as f32;
        let x0 = inner_x0 + col * (col2_w + gap);
        let y0 = y + row * (row_h + gap);
        chips.push(MenuChip {
            rect: RectF::new(x0, y0, x0 + col2_w, y0 + row_h),
            label,
            hit: MenuHit::Style(style),
        });
    }
    y += row_h * 2.0 + gap + 9.0 * s;

    // 3. Optical Color Theme (2x2 grid)
    push_section(&mut y, &mut sections, "光学配色主题");
    let themes = [
        ("封面取色", ColorTheme::AutoAlbum),
        ("星夜流金", ColorTheme::StarlightGold),
        ("极光棱镜", ColorTheme::AuroraPrism),
        ("琥珀暖光", ColorTheme::AmberGlass),
    ];
    for (i, (label, theme)) in themes.into_iter().enumerate() {
        let col = (i % 2) as f32;
        let row = (i / 2) as f32;
        let x0 = inner_x0 + col * (col2_w + gap);
        let y0 = y + row * (row_h + gap);
        chips.push(MenuChip {
            rect: RectF::new(x0, y0, x0 + col2_w, y0 + row_h),
            label,
            hit: MenuHit::Theme(theme),
        });
    }
    y += row_h * 2.0 + gap + 9.0 * s;

    // 4. Lyrics Mode (3 columns + translation toggle + timing offset row)
    push_section(&mut y, &mut sections, "歌词显示 (多源适配)");
    for (i, (label, lmode)) in [
        ("不显示", LyricsMode::Off),
        ("任务栏内", LyricsMode::InlineSubtitle),
        ("上方悬浮", LyricsMode::FloatingAbove),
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
    y += row_h + 6.0 * s;

    let action_h = 25.0 * s;
    chips.push(MenuChip {
        rect: RectF::new(inner_x0, y, inner_x1, y + action_h),
        label: "单行歌词附带中文翻译",
        hit: MenuHit::ToggleTranslation,
    });
    y += action_h + 5.0 * s;

    // Timing offset row: [时间轴偏移 label]  [-0.5s] [0.0s] [+0.5s]
    let small_btn_w = 42.0 * s;
    let small_gap = 4.0 * s;
    let btns_total_w = small_btn_w * 3.0 + small_gap * 2.0;
    let offset_label_rect = RectF::new(inner_x0, y, inner_x1 - btns_total_w - 6.0 * s, y + 22.0 * s);
    let bx0 = inner_x1 - btns_total_w;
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
            rect: RectF::new(x0, y, x0 + small_btn_w, y + 22.0 * s),
            label,
            hit,
        });
    }
    y += 22.0 * s + 9.0 * s;

    // 5. Custom Background (3 columns + opacity row)
    push_section(&mut y, &mut sections, "自定义背景");
    for (i, (label, hit)) in [
        ("关闭", MenuHit::BgOff),
        ("示例图", MenuHit::BgSample),
        ("选图片...", MenuHit::BgPickFile),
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
    y += row_h + 5.0 * s;

    let bg_opacity_label_rect =
        RectF::new(inner_x0, y, inner_x1 - btns_total_w - 6.0 * s, y + 22.0 * s);
    for (i, (label, hit)) in [
        ("-10%", MenuHit::BgOpacityDelta(-10)),
        ("默认", MenuHit::BgOpacityReset),
        ("+10%", MenuHit::BgOpacityDelta(10)),
    ]
    .into_iter()
    .enumerate()
    {
        let x0 = bx0 + i as f32 * (small_btn_w + small_gap);
        chips.push(MenuChip {
            rect: RectF::new(x0, y, x0 + small_btn_w, y + 22.0 * s),
            label,
            hit,
        });
    }
    y += 22.0 * s + 9.0 * s;

    // Divider 1
    dividers.push(y);
    y += 8.0 * s;

    // 5. Action rows
    for (label, hit) in [
        ("任务栏内音源抽屉", MenuHit::ToggleDrawer),
        ("复位水平位置 (Alt+拖动微调)", MenuHit::ResetOffset),
        ("开机自动启动", MenuHit::ToggleAutoStart),
    ] {
        chips.push(MenuChip {
            rect: RectF::new(inner_x0, y, inner_x1, y + action_h),
            label,
            hit,
        });
        y += action_h + 4.0 * s;
    }

    y += 4.0 * s;
    dividers.push(y);
    y += 8.0 * s;

    // 6. Exit row
    chips.push(MenuChip {
        rect: RectF::new(inner_x0, y, inner_x1, y + action_h),
        label: "退出 LumenBar",
        hit: MenuHit::Exit,
    });
    y += action_h + 10.0 * s;

    let panel_rect = RectF::new(margin, margin, margin + panel_w, y);
    let total_h = y + margin;

    MenuLayout {
        width: total_w,
        height: total_h,
        panel_rect,
        header_rect,
        sections,
        chips,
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
        let layout = compute_menu_layout(1.0);
        assert!(layout.width > 240.0 && layout.height > 420.0);
        assert_eq!(layout.chips.len(), 28);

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
                let overlaps_x = a.rect.left < b.rect.right - 0.5 && b.rect.left < a.rect.right - 0.5;
                let overlaps_y = a.rect.top < b.rect.bottom - 0.5 && b.rect.top < a.rect.bottom - 0.5;
                assert!(
                    !(overlaps_x && overlaps_y),
                    "Menu chips {} and {} overlap!",
                    a.label,
                    b.label
                );
            }
        }
    }

    #[test]
    fn menu_origin_clamps_strictly_inside_monitor() {
        let mon = (0, 0, 1920, 1080);
        let (x1, y1) = compute_menu_origin((20, 1050), 294, 460, mon);
        assert!(x1 >= 6 && x1 + 294 <= 1914);
        assert!(y1 >= 6 && y1 + 460 <= 1074);

        let (x2, y2) = compute_menu_origin((1910, 15), 294, 460, mon);
        assert!(x2 >= 6 && x2 + 294 <= 1914);
        assert!(y2 >= 6 && y2 + 460 <= 1074);
    }
}
