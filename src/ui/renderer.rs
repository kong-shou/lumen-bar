use crate::audio::{IconBitmap, SpectrumSnapshot, NUM_BANDS};
use crate::config::{AppConfig, ColorTheme, LayoutMode, LyricsMode, OpticalStyle};
use crate::i18n::{tr, ResolvedLang};
use crate::lyrics::format_single_line_lyric;
use crate::media::{OpticalPalette, RgbColor, UnifiedMediaState};
use crate::ui::menu::{menu_wnd_proc, MenuHit, MenuLayout};
use crate::ui::{
    ease_out_back, ease_out_cubic, resolve_inline_display, ComputedLayout, HitTarget,
    LyricRenderFrame, RectF,
};
use std::f32::consts::PI;
use std::sync::Arc;
use windows::core::{w, Interface, Result};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::{HGLOBAL, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_BEZIER_SEGMENT, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_GRADIENT_STOP,
    D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap1, ID2D1Device, ID2D1DeviceContext, ID2D1Factory1,
    ID2D1Geometry, ID2D1LinearGradientBrush, ID2D1PathGeometry, ID2D1RadialGradientBrush,
    ID2D1RenderTarget, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_SMALL,
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_OPTIONS_TARGET,
    D2D1_BITMAP_PROPERTIES1, D2D1_CAP_STYLE_ROUND, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_GAMMA_2_2, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
    D2D1_INTERPOLATION_MODE_LINEAR, D2D1_LAYER_OPTIONS_NONE, D2D1_LAYER_PARAMETERS,
    D2D1_LINE_JOIN_ROUND, D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES1,
    D2D1_SWEEP_DIRECTION_CLOCKWISE,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_10_0,
    D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_MEDIUM,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIFactory2, IDXGISurface, IDXGISwapChain1, DXGI_PRESENT, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
    DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Graphics::Gdi::HBRUSH;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICBitmapSource, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom,
    WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER, STREAM_SEEK_SET};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, SetForegroundWindow,
    SetWindowPos, ShowWindow, HWND_TOPMOST, IDC_ARROW, LoadCursorW, SET_WINDOW_POS_FLAGS,
    SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, WINDOW_EX_STYLE, WNDCLASSW, WS_EX_NOACTIVATE,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

pub struct RenderState<'a> {
    pub layout: &'a ComputedLayout,
    pub spectrum: &'a SpectrumSnapshot,
    pub media: &'a UnifiedMediaState,
    pub style: OpticalStyle,
    pub mode: LayoutMode,
    pub theme: ColorTheme,
    pub lyrics_mode: LyricsMode,
    pub show_lyric_translation: bool,
    pub lyric_frame: Option<&'a LyricRenderFrame>,
    pub track_elapsed_secs: f32,
    pub is_light_theme: bool,
    pub dpi_scale: f32,
    pub time_secs: f32,
    pub hovered: HitTarget,
    pub is_strip_hovered: bool,
    pub custom_bg_enabled: bool,
    pub custom_bg_path: &'a str,
    pub custom_bg_opacity: f32,
    pub spectrum_enabled: bool,
    pub spectrum_sensitivity: f32,
    pub spectrum_mirror: bool,
    pub window_pulse: bool,
    #[allow(dead_code)]
    pub lang: ResolvedLang,
    pub status_toast: Option<&'a str>,
    pub toast_alpha: f32,
    pub dragging_volume_pill: Option<(u32, f32)>,
    pub main_win_rect: (i32, i32, i32, i32),
    pub monitor_bounds: (i32, i32),
}

pub struct MenuRenderState<'a> {
    pub open: bool,
    pub origin: (i32, i32),
    pub layout: &'a MenuLayout,
    pub cfg: &'a AppConfig,
    pub hovered: Option<MenuHit>,
    pub palette: OpticalPalette,
    pub album_palette: Option<OpticalPalette>,
    pub is_light_theme: bool,
    pub dpi_scale: f32,
    pub open_anim_t: f32,
    pub set_foreground: bool,
    pub lang: ResolvedLang,
    pub monitor_count: usize,
    pub active_monitor_idx: usize,
    pub update_available_ver: Option<&'a str>,
}

struct ToastOverlay {
    hwnd: HWND,
    width: u32,
    height: u32,
    swap_chain: IDXGISwapChain1,
    bitmap: Option<ID2D1Bitmap1>,
    _dcomp_target: IDCompositionTarget,
    _dcomp_visual: IDCompositionVisual,
    visible: bool,
}

pub struct OpticalRenderer {
    _hwnd: HWND,
    width: u32,
    height: u32,
    _d3d_device: ID3D11Device,
    d2d_factory: ID2D1Factory1,
    _d2d_device: ID2D1Device,
    d2d_ctx: ID2D1DeviceContext,
    d2d_rt: ID2D1RenderTarget,
    swap_chain: IDXGISwapChain1,
    target_bitmap: Option<ID2D1Bitmap1>,
    dcomp_device: IDCompositionDevice,
    _dcomp_target: IDCompositionTarget,
    _dcomp_visual: IDCompositionVisual,
    dwrite_factory: IDWriteFactory,
    title_fmt: IDWriteTextFormat,
    sub_fmt: IDWriteTextFormat,
    micro_fmt: IDWriteTextFormat,
    badge_fmt: IDWriteTextFormat,
    toast_fmt: IDWriteTextFormat,
    lyric_main_fmt: IDWriteTextFormat,
    menu_title_fmt: IDWriteTextFormat,
    menu_item_fmt: IDWriteTextFormat,
    menu_row_fmt: IDWriteTextFormat,
    round_stroke: windows::Win32::Graphics::Direct2D::ID2D1StrokeStyle,
    cached_art_src: Option<Arc<IconBitmap>>,
    cached_art_bmp: Option<ID2D1Bitmap1>,
    app_icon_bmp: Option<ID2D1Bitmap1>,
    default_bg_bmp: Option<ID2D1Bitmap1>,
    cached_custom_bg_path: String,
    cached_custom_bg_bmp: Option<ID2D1Bitmap1>,
    toast: Option<ToastOverlay>,
    lyrics_overlay: Option<ToastOverlay>,
    context_menu: Option<ToastOverlay>,
}

impl OpticalRenderer {
    pub fn new(hwnd: HWND, width: u32, height: u32) -> Result<Self> {
        unsafe {
            let w = width.max(64);
            let h = height.max(32);

            let d3d_device = create_d3d_device()?;
            let dxgi_device: IDXGIDevice = d3d_device.cast()?;

            let d2d_factory: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let d2d_device = d2d_factory.CreateDevice(&dxgi_device)?;
            let d2d_ctx = d2d_device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let d2d_rt: ID2D1RenderTarget = d2d_ctx.cast()?;

            let dxgi_adapter = dxgi_device.GetAdapter()?;
            let dxgi_factory: IDXGIFactory2 = dxgi_adapter.GetParent()?;

            let sc_desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w,
                Height: h,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: false.into(),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                Flags: 0,
            };

            let swap_chain =
                dxgi_factory.CreateSwapChainForComposition(&dxgi_device, &sc_desc, None)?;

            let dcomp_device: IDCompositionDevice = DCompositionCreateDevice(&dxgi_device)?;
            let dcomp_target = dcomp_device.CreateTargetForHwnd(hwnd, true)?;
            let dcomp_visual = dcomp_device.CreateVisual()?;
            dcomp_visual.SetContent(&swap_chain)?;
            dcomp_target.SetRoot(&dcomp_visual)?;
            dcomp_device.Commit()?;

            let dwrite_factory: IDWriteFactory =
                DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;

            let title_fmt = create_text_format(
                &dwrite_factory,
                12.5,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
            )?;
            let sub_fmt = create_text_format(
                &dwrite_factory,
                10.5,
                DWRITE_FONT_WEIGHT_NORMAL,
            )?;
            let micro_fmt = create_text_format(
                &dwrite_factory,
                9.5,
                DWRITE_FONT_WEIGHT_MEDIUM,
            )?;
            let badge_fmt = create_centered_badge_format(&dwrite_factory, 9.0)?;
            let toast_fmt = create_text_format(
                &dwrite_factory,
                11.0,
                DWRITE_FONT_WEIGHT_MEDIUM,
            )?;
            toast_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            let lyric_main_fmt = create_text_format(
                &dwrite_factory,
                13.5,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
            )?;
            lyric_main_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            let menu_title_fmt = create_text_format(
                &dwrite_factory,
                11.5,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
            )?;
            menu_title_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
            let menu_item_fmt = create_text_format(
                &dwrite_factory,
                10.5,
                DWRITE_FONT_WEIGHT_MEDIUM,
            )?;
            menu_item_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            let menu_row_fmt = create_text_format(
                &dwrite_factory,
                11.0,
                DWRITE_FONT_WEIGHT_NORMAL,
            )?;
            menu_row_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;

            let stroke_props = D2D1_STROKE_STYLE_PROPERTIES1 {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                dashCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                miterLimit: 4.0,
                ..Default::default()
            };
            let round_stroke = d2d_factory.CreateStrokeStyle(&stroke_props, None)?;

            let non_interactive_ex = WS_EX_TOPMOST
                | WS_EX_TOOLWINDOW
                | WS_EX_NOACTIVATE
                | WS_EX_TRANSPARENT
                | WS_EX_NOREDIRECTIONBITMAP;
            let toast = create_floating_overlay(
                &dxgi_factory,
                &dxgi_device,
                &dcomp_device,
                &d2d_ctx,
                w!("LumenBarToastWindow"),
                w!("LumenBarToast"),
                toast_wnd_proc,
                non_interactive_ex,
                120,
                26,
            )
            .ok();
            let lyrics_overlay = create_floating_overlay(
                &dxgi_factory,
                &dxgi_device,
                &dcomp_device,
                &d2d_ctx,
                w!("LumenBarToastWindow"),
                w!("LumenBarLyrics"),
                toast_wnd_proc,
                non_interactive_ex,
                120,
                30,
            )
            .ok();
            let context_menu = create_floating_overlay(
                &dxgi_factory,
                &dxgi_device,
                &dcomp_device,
                &d2d_ctx,
                w!("LumenBarMenuWindow"),
                w!("LumenBarMenu"),
                menu_wnd_proc,
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP,
                294,
                420,
            )
            .ok();

            let mut renderer = Self {
                _hwnd: hwnd,
                width: w,
                height: h,
                _d3d_device: d3d_device,
                d2d_factory,
                _d2d_device: d2d_device,
                d2d_ctx,
                d2d_rt,
                swap_chain,
                target_bitmap: None,
                dcomp_device,
                _dcomp_target: dcomp_target,
                _dcomp_visual: dcomp_visual,
                dwrite_factory,
                title_fmt,
                sub_fmt,
                micro_fmt,
                badge_fmt,
                toast_fmt,
                lyric_main_fmt,
                menu_title_fmt,
                menu_item_fmt,
                menu_row_fmt,
                round_stroke: round_stroke.into(),
                cached_art_src: None,
                cached_art_bmp: None,
                app_icon_bmp: None,
                default_bg_bmp: None,
                cached_custom_bg_path: String::new(),
                cached_custom_bg_bmp: None,
                toast,
                lyrics_overlay,
                context_menu,
            };
            renderer.app_icon_bmp = decode_image_bytes_to_bitmap(&renderer, APP_ICON_PNG, 256);
            renderer.default_bg_bmp = decode_image_bytes_to_bitmap(&renderer, DEFAULT_BG_JPG, 1920);
            renderer.bind_swapchain_bitmap()?;
            Ok(renderer)
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        let w = width.max(64);
        let h = height.max(32);
        if w == self.width && h == self.height && self.target_bitmap.is_some() {
            return Ok(());
        }
        unsafe {
            self.d2d_ctx.SetTarget(None);
            self.target_bitmap = None;
            self.swap_chain
                .ResizeBuffers(2, w, h, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SWAP_CHAIN_FLAG(0))?;
            self.width = w;
            self.height = h;
            self.bind_swapchain_bitmap()?;
            self.dcomp_device.Commit()?;
        }
        Ok(())
    }

    pub fn update_text_scale(&mut self, dpi_scale: f32) {
        let s = dpi_scale.max(1.0);
        unsafe {
            if let Ok(tf) = create_text_format(
                &self.dwrite_factory,
                12.5 * s,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
            ) {
                self.title_fmt = tf;
            }
            if let Ok(sf) =
                create_text_format(&self.dwrite_factory, 10.5 * s, DWRITE_FONT_WEIGHT_NORMAL)
            {
                self.sub_fmt = sf;
            }
            if let Ok(mf) =
                create_text_format(&self.dwrite_factory, 9.5 * s, DWRITE_FONT_WEIGHT_MEDIUM)
            {
                self.micro_fmt = mf;
            }
            if let Ok(bf) = create_centered_badge_format(&self.dwrite_factory, 9.0 * s) {
                self.badge_fmt = bf;
            }
            if let Ok(tf) =
                create_text_format(&self.dwrite_factory, 11.0 * s, DWRITE_FONT_WEIGHT_MEDIUM)
            {
                let _ = tf.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                self.toast_fmt = tf;
            }
            if let Ok(lm) =
                create_text_format(&self.dwrite_factory, 13.5 * s, DWRITE_FONT_WEIGHT_SEMI_BOLD)
            {
                let _ = lm.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                self.lyric_main_fmt = lm;
            }
            if let Ok(mt) =
                create_text_format(&self.dwrite_factory, 11.5 * s, DWRITE_FONT_WEIGHT_SEMI_BOLD)
            {
                let _ = mt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
                self.menu_title_fmt = mt;
            }
            if let Ok(mi) =
                create_text_format(&self.dwrite_factory, 10.5 * s, DWRITE_FONT_WEIGHT_MEDIUM)
            {
                let _ = mi.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                self.menu_item_fmt = mi;
            }
            if let Ok(mr) =
                create_text_format(&self.dwrite_factory, 11.0 * s, DWRITE_FONT_WEIGHT_NORMAL)
            {
                let _ = mr.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
                self.menu_row_fmt = mr;
            }
        }
    }

    unsafe fn bind_swapchain_bitmap(&mut self) -> Result<()> {
        let surface: IDXGISurface = self.swap_chain.GetBuffer(0)?;
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            ..Default::default()
        };
        let bmp = self
            .d2d_ctx
            .CreateBitmapFromDxgiSurface(&surface, Some(&props))?;
        self.d2d_ctx.SetTarget(&bmp);
        self.target_bitmap = Some(bmp);
        Ok(())
    }

    pub fn render(&mut self, state: &RenderState<'_>) -> Result<()> {
        unsafe {
            let target_w = state.layout.total_width.ceil() as u32;
            let target_h = state.layout.total_height.ceil() as u32;
            if target_w != self.width || target_h != self.height {
                self.resize(target_w, target_h)?;
            }

            if state.custom_bg_enabled && !state.custom_bg_path.is_empty() {
                if state.custom_bg_path != self.cached_custom_bg_path {
                    self.cached_custom_bg_path = state.custom_bg_path.to_string();
                    self.cached_custom_bg_bmp = std::fs::read(state.custom_bg_path)
                        .ok()
                        .and_then(|bytes| decode_image_bytes_to_bitmap(self, &bytes, 1920));
                }
            } else if !self.cached_custom_bg_path.is_empty() {
                self.cached_custom_bg_path.clear();
                self.cached_custom_bg_bmp = None;
            }

            let palette = OpticalPalette::preset(
                state.theme,
                state.media.album_palette,
                state.is_light_theme,
            );

            self.d2d_ctx.BeginDraw();
            self.d2d_ctx.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));

            let s = state.dpi_scale.max(1.0);

            // 1. Subtle glass strip backdrop
            self.draw_glass_chrome(state, &palette, s);

            // Clip strip interior to animating pill bounds so morph transitions never spill
            self.d2d_ctx.PushAxisAlignedClip(
                &to_d2d_rect(state.layout.pill_rect),
                D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            );

            // 2. Optical Spectrum Canvas (strictly non-overlapping with left info area)
            self.draw_optical_spectrum(state, &palette, s);

            // 3. Optional Mode B vertical divider & clip region for smooth reveal
            if let Some(cap) = state.layout.reveal_capsule_rect {
                self.draw_reveal_divider(cap, state.layout.reveal_alpha, &palette, s);
                self.d2d_ctx.PushAxisAlignedClip(
                    &to_d2d_rect(cap),
                    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                );
            }

            let content_alpha = state.layout.content_alpha;

            // 4. Album art / Process icon
            if let Some(art_rect) = state.layout.art_rect {
                let alpha = content_alpha
                    * if state.mode == LayoutMode::OpticalFocus {
                        state.layout.reveal_alpha
                    } else {
                        1.0
                    };
                self.draw_artwork(art_rect, state, &palette, alpha, s);
            }

            // 5. Text (playback progress is displayed along the optical border)
            if let Some(txt_rect) = state.layout.text_rect {
                let alpha = content_alpha
                    * if state.mode == LayoutMode::OpticalFocus {
                        state.layout.reveal_alpha
                    } else {
                        1.0
                    };
                self.draw_media_text(txt_rect, state, &palette, alpha, s);
            }

            // 6. Inline Media Transport Controls
            let ctrl_alpha = content_alpha
                * if state.mode == LayoutMode::OpticalFocus {
                    state.layout.reveal_alpha
                } else {
                    1.0
                };
            if let Some(r) = state.layout.prev_rect {
                self.draw_transport_btn(
                    r,
                    TransportGlyph::Prev,
                    state.hovered == HitTarget::Prev,
                    state.is_light_theme,
                    ctrl_alpha,
                    &palette,
                    s,
                );
            }
            if let Some(r) = state.layout.play_rect {
                let g = if state.media.is_playing {
                    TransportGlyph::Pause
                } else {
                    TransportGlyph::Play
                };
                self.draw_transport_btn(
                    r,
                    g,
                    state.hovered == HitTarget::PlayPause,
                    state.is_light_theme,
                    ctrl_alpha,
                    &palette,
                    s,
                );
            }
            if let Some(r) = state.layout.next_rect {
                self.draw_transport_btn(
                    r,
                    TransportGlyph::Next,
                    state.hovered == HitTarget::Next,
                    state.is_light_theme,
                    ctrl_alpha,
                    &palette,
                    s,
                );
            }

            if state.layout.reveal_capsule_rect.is_some() {
                self.d2d_ctx.PopAxisAlignedClip();
            }

            // 7. Right-edge inline micro-controls (Style / Mode / Drawer)
            let micro_alpha = if state.is_strip_hovered || state.layout.drawer_rect.is_some() {
                0.92
            } else {
                0.42
            };
            if let Some(r) = state.layout.style_btn_rect {
                self.draw_micro_btn(
                    r,
                    MicroGlyph::Prism(state.spectrum_enabled),
                    state.hovered == HitTarget::StyleBtn,
                    state.is_light_theme,
                    micro_alpha,
                    &palette,
                    s,
                );
            }
            if let Some(r) = state.layout.mode_btn_rect {
                self.draw_micro_btn(
                    r,
                    MicroGlyph::Mode,
                    state.hovered == HitTarget::ModeBtn,
                    state.is_light_theme,
                    micro_alpha,
                    &palette,
                    s,
                );
            }
            if let Some(r) = state.layout.drawer_btn_rect {
                let glyph = if state.layout.drawer_rect.is_some() {
                    MicroGlyph::Collapse
                } else {
                    MicroGlyph::Drawer(state.media.extra_sources_count)
                };
                self.draw_micro_btn(
                    r,
                    glyph,
                    state.hovered == HitTarget::DrawerBtn,
                    state.is_light_theme,
                    if state.media.extra_sources_count > 0 || state.layout.drawer_rect.is_some() {
                        0.95
                    } else {
                        micro_alpha
                    },
                    &palette,
                    s,
                );
            }

            // 8. Inline Horizontal Drawer (multi-source volume pills + color swatches)
            if let Some(dr) = state.layout.drawer_rect {
                self.draw_inline_drawer(dr, state, &palette, s);
            }

            // 8b. Optical prism shimmer sweep during mode/drawer morph transition
            if let Some(morph_e) = state.layout.morph_progress {
                self.draw_morph_gleam(state.layout.pill_rect, morph_e, &palette, s);
            }

            self.d2d_ctx.PopAxisAlignedClip();

            self.d2d_ctx.EndDraw(None, None)?;
            self.swap_chain.Present(1, DXGI_PRESENT(0)).ok()?;

            // 9. Floating click-through toast & optional floating optical lyrics above the main window
            let toast_h_used = self.render_floating_toast(state, &palette, s);
            self.render_floating_lyrics(state, &palette, toast_h_used, s);
            Ok(())
        }
    }

    unsafe fn draw_glass_chrome(
        &self,
        state: &RenderState<'_>,
        palette: &OpticalPalette,
        s: f32,
    ) {
        let r = state.layout.pill_rect;
        let radius = 8.0 * s;
        let rr = D2D1_ROUNDED_RECT {
            rect: to_d2d_rect(r),
            radiusX: radius,
            radiusY: radius,
        };

        let beat = compute_window_beat_pulse(
            state.window_pulse,
            state.spectrum.is_silent,
            state.spectrum.bass_energy,
            state.spectrum.mid_energy,
        );

        // Beat-reactive outer optical halo (matches the pulsing glow around the album art)
        let glow_pad = (0.8 + beat * 2.2) * s;
        let glow_rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: (r.left - glow_pad).max(0.5 * s),
                top: (r.top - glow_pad).max(0.5 * s),
                right: (r.right + glow_pad).min(state.layout.total_width - 0.5 * s),
                bottom: (r.bottom + glow_pad).min(state.layout.total_height - 0.5 * s),
            },
            radiusX: radius + glow_pad * 0.7,
            radiusY: radius + glow_pad * 0.7,
        };
        let halo_alpha = (0.04 + beat * 0.24) * if state.is_light_theme { 0.78 } else { 1.0 };
        if let Ok(halo_grad) = self.create_linear_brush(
            D2D_POINT_2F { x: glow_rr.rect.left, y: glow_rr.rect.top },
            D2D_POINT_2F { x: glow_rr.rect.right, y: glow_rr.rect.bottom },
            col_a(palette.primary, halo_alpha),
            col_a(palette.secondary, halo_alpha),
        ) {
            self.d2d_ctx.FillRoundedRectangle(&glow_rr, &halo_grad);
        }

        let active_chrome = state.is_strip_hovered || state.layout.drawer_rect.is_some();
        let bg_alpha = if active_chrome {
            if state.is_light_theme { 0.44 } else { 0.28 }
        } else if state.mode == LayoutMode::OpticalFocus {
            0.06 + beat * 0.05
        } else if state.is_light_theme {
            0.24
        } else {
            0.14
        };

        let bg_col = if state.is_light_theme {
            D2D1_COLOR_F { r: 0.96, g: 0.97, b: 0.99, a: bg_alpha }
        } else {
            D2D1_COLOR_F { r: 0.08, g: 0.09, b: 0.13, a: bg_alpha }
        };
        if let Ok(brush) = self.d2d_rt.CreateSolidColorBrush(&bg_col, None) {
            self.d2d_ctx.FillRoundedRectangle(&rr, &brush);
        }

        if state.custom_bg_enabled {
            let bg_bmp = if !state.custom_bg_path.is_empty() {
                self.cached_custom_bg_bmp.as_ref().or(self.default_bg_bmp.as_ref())
            } else {
                self.default_bg_bmp.as_ref()
            };
            if let Some(bmp) = bg_bmp {
                self.draw_custom_bg_layer(r, &rr, bmp, state.custom_bg_opacity, state.is_light_theme);
            }
        }

        // Beat-reactive gradient rim around the whole strip
        let has_progress = state.media.progress.is_some();
        let rim_base = if active_chrome {
            0.34
        } else if has_progress {
            0.14
        } else {
            0.18
        };
        let rim_alpha = (rim_base + beat * 0.42).clamp(0.0, 0.88);
        let rim_width = (0.95 + beat * 0.70) * s;
        if let Ok(rim_grad) = self.create_linear_brush(
            D2D_POINT_2F { x: r.left, y: r.top },
            D2D_POINT_2F { x: r.right, y: r.top },
            col_a(palette.primary, rim_alpha),
            col_a(lerp_rgb(palette.highlight, palette.secondary, 0.45), rim_alpha),
        ) {
            self.d2d_ctx.DrawRoundedRectangle(&rr, &rim_grad, rim_width, None);
        }

        // Optical playback progress beam hugging the rounded border
        if let Some(prog) = state.media.progress {
            self.draw_border_progress(r, radius, prog, palette, beat, s);
        }

        // Crisp inner highlight rim on stronger beats for optical prism depth
        if beat > 0.30 {
            let inner_rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: r.left + 1.0 * s,
                    top: r.top + 1.0 * s,
                    right: r.right - 1.0 * s,
                    bottom: r.bottom - 1.0 * s,
                },
                radiusX: (radius - 1.0 * s).max(2.0),
                radiusY: (radius - 1.0 * s).max(2.0),
            };
            if let Ok(inner_b) = self
                .d2d_rt
                .CreateSolidColorBrush(&col_a(palette.highlight, (beat - 0.30) * 0.32), None)
            {
                self.d2d_ctx.DrawRoundedRectangle(&inner_rr, &inner_b, 0.75 * s, None);
            }
        }
    }

    unsafe fn draw_custom_bg_layer(
        &self,
        rect: RectF,
        rr: &D2D1_ROUNDED_RECT,
        bmp: &ID2D1Bitmap1,
        opacity: f32,
        is_light_theme: bool,
    ) {
        let Ok(rounded_geom) = self.d2d_factory.CreateRoundedRectangleGeometry(rr) else {
            return;
        };
        let Ok(mask_geom) = rounded_geom.cast::<ID2D1Geometry>() else {
            return;
        };
        let mut mask = std::mem::ManuallyDrop::new(Some(mask_geom));
        let params = D2D1_LAYER_PARAMETERS {
            contentBounds: to_d2d_rect(rect),
            geometricMask: std::mem::ManuallyDrop::new(mask.take()),
            maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            maskTransform: Matrix3x2::identity(),
            opacity: 1.0,
            opacityBrush: std::mem::ManuallyDrop::new(None),
            layerOptions: D2D1_LAYER_OPTIONS_NONE,
        };
        self.d2d_rt.PushLayer(&params, None);

        let sz = bmp.GetSize();
        let src_rect = compute_cover_src_rect(sz.width, sz.height, rect.width(), rect.height());
        let dst_rect = to_d2d_rect(rect);
        self.d2d_ctx.DrawBitmap(
            bmp,
            Some(&dst_rect),
            opacity.clamp(0.20, 0.95),
            D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
            Some(&src_rect),
            None,
        );

        // Adaptive readability scrim (keeps text & spectrum legible over bright art)
        let (left_scrim, right_scrim) = if is_light_theme {
            (
                D2D1_COLOR_F { r: 0.96, g: 0.97, b: 0.99, a: 0.60 },
                D2D1_COLOR_F { r: 0.96, g: 0.97, b: 0.99, a: 0.34 },
            )
        } else {
            (
                D2D1_COLOR_F { r: 0.05, g: 0.06, b: 0.10, a: 0.64 },
                D2D1_COLOR_F { r: 0.05, g: 0.06, b: 0.10, a: 0.36 },
            )
        };
        if let Ok(scrim) = self.create_linear_brush(
            D2D_POINT_2F { x: rect.left, y: rect.top },
            D2D_POINT_2F { x: rect.right, y: rect.top },
            left_scrim,
            right_scrim,
        ) {
            self.d2d_ctx.FillRectangle(&dst_rect, &scrim);
        }

        self.d2d_rt.PopLayer();
        let _ = std::mem::ManuallyDrop::into_inner(params.geometricMask);
        let _ = std::mem::ManuallyDrop::into_inner(params.opacityBrush);
    }

    unsafe fn draw_border_progress(
        &self,
        rect: RectF,
        radius: f32,
        progress: f32,
        palette: &OpticalPalette,
        beat: f32,
        s: f32,
    ) {
        let p = progress.clamp(0.0, 1.0);
        if p <= 0.002 {
            return;
        }
        let Ok((geom, end_pt)) = build_border_progress_geometry(&self.d2d_factory, rect, radius, p) else {
            return;
        };

        // Pass 1: Soft outer optical bloom following progress arc
        let bloom_w = (3.4 + beat * 1.8) * s;
        if let Ok(bloom_grad) = self.create_linear_brush(
            D2D_POINT_2F { x: rect.left, y: rect.top },
            D2D_POINT_2F { x: rect.right, y: rect.bottom },
            col_a(palette.primary, 0.28 + beat * 0.22),
            col_a(palette.highlight, 0.36 + beat * 0.26),
        ) {
            self.d2d_ctx
                .DrawGeometry(&geom, &bloom_grad, bloom_w, Some(&self.round_stroke));
        }

        // Pass 2: Crisp luminous progress filament on the border
        let core_w = (1.65 + beat * 0.70) * s;
        if let Ok(core_grad) = self.create_linear_brush(
            D2D_POINT_2F { x: rect.left, y: rect.top },
            end_pt,
            col_a(palette.primary, 0.94),
            col_a(palette.highlight, 0.98),
        ) {
            self.d2d_ctx
                .DrawGeometry(&geom, &core_grad, core_w, Some(&self.round_stroke));
        }

        // Pass 3: Luminous leading spark node at progress head
        if p < 0.996 {
            let glow_r = (3.2 + beat * 1.6) * s;
            let dot_r = (1.65 + beat * 0.45) * s;
            if let Ok(glow_b) = self
                .d2d_rt
                .CreateSolidColorBrush(&col_a(palette.highlight, 0.42 + beat * 0.25), None)
            {
                self.d2d_ctx.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: end_pt,
                        radiusX: glow_r,
                        radiusY: glow_r,
                    },
                    &glow_b,
                );
            }
            if let Ok(dot_b) = self
                .d2d_rt
                .CreateSolidColorBrush(&col_a(RgbColor::new(1.0, 1.0, 1.0), 0.96), None)
            {
                self.d2d_ctx.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: end_pt,
                        radiusX: dot_r,
                        radiusY: dot_r,
                    },
                    &dot_b,
                );
            }
        }
    }

    unsafe fn draw_morph_gleam(
        &self,
        pill_rect: RectF,
        e: f32,
        palette: &OpticalPalette,
        s: f32,
    ) {
        let strength = (e * PI).sin().clamp(0.0, 1.0);
        if strength <= 0.02 {
            return;
        }
        let beam_w = (44.0 * s).min(pill_rect.width() * 0.45);
        let cx = pill_rect.left - beam_w * 0.5 + (pill_rect.width() + beam_w) * e;
        let x0 = (cx - beam_w * 0.5).max(pill_rect.left);
        let x1 = (cx + beam_w * 0.5).min(pill_rect.right);
        if x1 <= x0 + 1.0 {
            return;
        }
        if let Ok(grad) = self.create_linear_brush(
            D2D_POINT_2F { x: x0, y: pill_rect.top },
            D2D_POINT_2F { x: x1, y: pill_rect.top },
            col_a(palette.primary, 0.0),
            col_a(palette.highlight, 0.24 * strength),
        ) {
            self.d2d_ctx.FillRectangle(
                &D2D_RECT_F {
                    left: x0,
                    top: pill_rect.top,
                    right: x1,
                    bottom: pill_rect.bottom,
                },
                &grad,
            );
        }
    }

    unsafe fn draw_reveal_divider(
        &self,
        cap: RectF,
        alpha: f32,
        palette: &OpticalPalette,
        s: f32,
    ) {
        if alpha <= 0.05 {
            return;
        }
        let div_x = cap.right + 4.0 * s;
        if let Ok(div) = self
            .d2d_rt
            .CreateSolidColorBrush(&col_a(palette.highlight, 0.28 * alpha), None)
        {
            self.d2d_ctx.DrawLine(
                D2D_POINT_2F { x: div_x, y: cap.top + 4.0 * s },
                D2D_POINT_2F { x: div_x, y: cap.bottom - 4.0 * s },
                &div,
                1.0 * s,
                None,
            );
        }
    }

    unsafe fn draw_artwork(
        &mut self,
        rect: RectF,
        state: &RenderState<'_>,
        palette: &OpticalPalette,
        alpha: f32,
        s: f32,
    ) {
        if alpha <= 0.02 {
            return;
        }
        let bass_pulse = compute_artwork_bass_pulse(
            state.window_pulse,
            state.spectrum.is_silent,
            state.spectrum.bass_energy,
        );
        let glow_pad = (1.5 + bass_pulse * 2.5) * s;
        let glow_rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: rect.left - glow_pad,
                top: rect.top - glow_pad,
                right: rect.right + glow_pad,
                bottom: rect.bottom + glow_pad,
            },
            radiusX: 7.0 * s,
            radiusY: 7.0 * s,
        };
        if let Ok(gb) = self.d2d_rt.CreateSolidColorBrush(
            &col_a(palette.primary, (0.14 + bass_pulse * 0.28) * alpha),
            None,
        ) {
            self.d2d_ctx.FillRoundedRectangle(&glow_rr, &gb);
        }

        let rr = D2D1_ROUNDED_RECT {
            rect: to_d2d_rect(rect),
            radiusX: 5.5 * s,
            radiusY: 5.5 * s,
        };

        if let Some(art) = &state.media.icon_or_art {
            let same_art = self
                .cached_art_src
                .as_ref()
                .is_some_and(|prev| Arc::ptr_eq(prev, art));
            if !same_art {
                self.cached_art_bmp = self.upload_bitmap(art);
                self.cached_art_src = Some(Arc::clone(art));
            }
            if let Some(bmp) = &self.cached_art_bmp {
                if let Ok(geom) = self.d2d_factory.CreateRoundedRectangleGeometry(&rr) {
                    if let Ok(layer) = self.d2d_ctx.CreateLayer(None) {
                        let mut params = D2D1_LAYER_PARAMETERS {
                            contentBounds: to_d2d_rect(rect),
                            geometricMask: std::mem::ManuallyDrop::new(Some(geom.into())),
                            maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                            maskTransform: Matrix3x2::identity(),
                            opacity: alpha,
                            opacityBrush: std::mem::ManuallyDrop::new(None),
                            layerOptions: D2D1_LAYER_OPTIONS_NONE,
                        };
                        self.d2d_rt.PushLayer(&params, &layer);
                        self.d2d_ctx.DrawBitmap(
                            bmp,
                            Some(&to_d2d_rect(rect)),
                            1.0,
                            D2D1_INTERPOLATION_MODE_LINEAR,
                            None,
                            None,
                        );
                        self.d2d_rt.PopLayer();
                        std::mem::ManuallyDrop::drop(&mut params.geometricMask);
                    }
                }
                // Crisp subtle border
                if let Ok(rim) = self
                    .d2d_ctx
                    .CreateSolidColorBrush(&col_a(palette.highlight, 0.35 * alpha), None)
                {
                    self.d2d_ctx.DrawRoundedRectangle(&rr, &rim, 0.9 * s, None);
                }
                return;
            }
        } else {
            self.cached_art_src = None;
            self.cached_art_bmp = None;
        }

        // Embedded minimalist LumenBar squircle icon when no artwork/icon is present
        if let Some(ref icon_bmp) = self.app_icon_bmp {
            self.d2d_ctx.DrawBitmap(
                icon_bmp,
                Some(&to_d2d_rect(rect)),
                alpha,
                D2D1_INTERPOLATION_MODE_LINEAR,
                None,
                None,
            );
            return;
        }

        // Geometric fallback prism emblem if embedded icon decode is unavailable
        if let Ok(grad) = self.create_linear_brush(
            D2D_POINT_2F { x: rect.left, y: rect.top },
            D2D_POINT_2F { x: rect.right, y: rect.bottom },
            col_a(palette.primary, 0.85 * alpha),
            col_a(palette.secondary, 0.85 * alpha),
        ) {
            self.d2d_ctx.FillRoundedRectangle(&rr, &grad);
        }
        // Small musical wave glyph inside fallback prism
        let cx = (rect.left + rect.right) * 0.5;
        let cy = (rect.top + rect.bottom) * 0.5;
        if let Ok(wb) = self
            .d2d_ctx
            .CreateSolidColorBrush(&D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.92 * alpha }, None)
        {
            for (dx, h_mul) in [(-4.2f32, 0.24f32), (0.0, 0.44), (4.2, 0.30)] {
                let half_h = rect.height() * h_mul;
                self.d2d_ctx.DrawLine(
                    D2D_POINT_2F { x: cx + dx * s, y: cy - half_h },
                    D2D_POINT_2F { x: cx + dx * s, y: cy + half_h },
                    &wb,
                    2.0 * s,
                    Some(&self.round_stroke),
                );
            }
        }
    }

    unsafe fn draw_media_text(
        &self,
        rect: RectF,
        state: &RenderState<'_>,
        palette: &OpticalPalette,
        alpha: f32,
        s: f32,
    ) {
        if alpha <= 0.02 || rect.width() < 12.0 {
            return;
        }
        let primary_col = if state.is_light_theme {
            D2D1_COLOR_F { r: 0.08, g: 0.09, b: 0.12, a: 0.96 * alpha }
        } else {
            D2D1_COLOR_F { r: 0.96, g: 0.97, b: 1.0, a: 0.96 * alpha }
        };
        let sub_col = if state.is_light_theme {
            D2D1_COLOR_F { r: 0.26, g: 0.29, b: 0.36, a: 0.86 * alpha }
        } else {
            D2D1_COLOR_F {
                r: 0.74 + palette.highlight.r * 0.16,
                g: 0.77 + palette.highlight.g * 0.16,
                b: 0.84 + palette.highlight.b * 0.12,
                a: 0.84 * alpha,
            }
        };

        let hovering_text = state.hovered == HitTarget::Text;
        let (line1, line2, prev_inline, is_lyric_active) = resolve_inline_display(
            state.mode,
            state.lyrics_mode,
            state.show_lyric_translation,
            state.media,
            state.lyric_frame,
            state.track_elapsed_secs,
            hovering_text,
        );

        let lyric_base_rgb = if state.is_light_theme {
            palette.primary
        } else {
            RgbColor::new(
                (palette.highlight.r * 0.45 + 0.55).min(1.0),
                (palette.highlight.g * 0.45 + 0.55).min(1.0),
                (palette.highlight.b * 0.45 + 0.55).min(1.0),
            )
        };
        let anim_t = state.lyric_frame.map(|f| f.anim_t).unwrap_or(1.0).clamp(0.0, 1.0);
        let karaoke_prog = state
            .lyric_frame
            .map(|f| f.karaoke_progress.clamp(0.0, 1.0))
            .unwrap_or(0.0);
        let orig_char_end = state
            .lyric_frame
            .map(|f| 2 + f.current_text.trim().chars().count())
            .unwrap_or(0);
        let slide_dist = 9.0 * s;

        if state.layout.single_line_text {
            if is_lyric_active && anim_t < 1.0 {
                if let Some(prev_txt) = prev_inline {
                    let out_a = ((1.0 - anim_t * 1.25).clamp(0.0, 1.0)) * alpha;
                    let out_dy = -slide_dist * ease_out_cubic(anim_t);
                    self.draw_text_at_end_offset(
                        &prev_txt,
                        &self.title_fmt,
                        rect,
                        col_a(lyric_base_rgb, 0.92 * out_a),
                        out_dy,
                        s,
                    );
                }
                let in_a = (anim_t * 1.45).clamp(0.0, 1.0) * alpha;
                let in_dy = slide_dist * (1.0 - ease_out_back(anim_t));
                self.draw_inline_karaoke_text(
                    &line1,
                    orig_char_end,
                    karaoke_prog,
                    &self.title_fmt,
                    rect,
                    palette,
                    lyric_base_rgb,
                    in_a,
                    state.is_light_theme,
                    in_dy,
                    s,
                );
            } else if is_lyric_active {
                self.draw_inline_karaoke_text(
                    &line1,
                    orig_char_end,
                    karaoke_prog,
                    &self.title_fmt,
                    rect,
                    palette,
                    lyric_base_rgb,
                    alpha,
                    state.is_light_theme,
                    0.0,
                    s,
                );
            } else {
                self.draw_marquee_text_offset(&line1, &self.title_fmt, rect, primary_col, state.time_secs, 0.0, s);
            }
            return;
        }

        let mid_y = rect.top + rect.height() * 0.54;
        let title_r = RectF::new(rect.left, rect.top, rect.right, mid_y);
        let sub_r = RectF::new(rect.left, mid_y - 1.0 * s, rect.right, rect.bottom);

        self.draw_marquee_text_offset(
            &line1,
            &self.title_fmt,
            title_r,
            primary_col,
            state.time_secs,
            0.0,
            s,
        );

        if is_lyric_active && anim_t < 1.0 {
            if let Some(prev_txt) = prev_inline {
                let out_a = ((1.0 - anim_t * 1.25).clamp(0.0, 1.0)) * alpha;
                let out_dy = -slide_dist * ease_out_cubic(anim_t);
                self.draw_text_at_end_offset(
                    &prev_txt,
                    &self.sub_fmt,
                    sub_r,
                    col_a(lyric_base_rgb, 0.92 * out_a),
                    out_dy,
                    s,
                );
            }
            let in_a = (anim_t * 1.45).clamp(0.0, 1.0) * alpha;
            let in_dy = slide_dist * (1.0 - ease_out_back(anim_t));
            self.draw_inline_karaoke_text(
                &line2,
                orig_char_end,
                karaoke_prog,
                &self.sub_fmt,
                sub_r,
                palette,
                lyric_base_rgb,
                in_a,
                state.is_light_theme,
                in_dy,
                s,
            );
        } else if is_lyric_active {
            self.draw_inline_karaoke_text(
                &line2,
                orig_char_end,
                karaoke_prog,
                &self.sub_fmt,
                sub_r,
                palette,
                lyric_base_rgb,
                alpha,
                state.is_light_theme,
                0.0,
                s,
            );
        } else {
            self.draw_marquee_text_offset(
                &line2,
                &self.sub_fmt,
                sub_r,
                sub_col,
                state.time_secs * 0.85,
                0.0,
                s,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_inline_karaoke_text(
        &self,
        text: &str,
        orig_char_end: usize,
        karaoke_progress: f32,
        fmt: &IDWriteTextFormat,
        rect: RectF,
        palette: &OpticalPalette,
        base_rgb: RgbColor,
        alpha: f32,
        is_light_theme: bool,
        offset_y: f32,
        s: f32,
    ) {
        let wide: Vec<u16> = text.encode_utf16().collect();
        if wide.is_empty() {
            return;
        }
        let Ok(layout) = self.dwrite_factory.CreateTextLayout(
            &wide,
            fmt,
            10_000.0,
            rect.height().max(8.0),
        ) else {
            return;
        };
        let mut metrics = Default::default();
        if layout.GetMetrics(&mut metrics).is_err() {
            return;
        }

        let orig_prefix: String = text.chars().take(orig_char_end).collect();
        let orig_w = if orig_prefix.is_empty() {
            metrics.width
        } else {
            let ow: Vec<u16> = orig_prefix.encode_utf16().collect();
            self.dwrite_factory
                .CreateTextLayout(&ow, fmt, 10_000.0, rect.height().max(8.0))
                .ok()
                .and_then(|tl| {
                    let mut m = Default::default();
                    tl.GetMetrics(&mut m).ok().map(|_| m.width)
                })
                .unwrap_or(metrics.width)
        };

        let box_w = rect.width();
        let offset_x = compute_lyric_follow_scroll_x(
            metrics.width,
            orig_w,
            box_w,
            karaoke_progress,
            s,
        );

        let dim_col = if is_light_theme {
            D2D1_COLOR_F { r: 0.25, g: 0.28, b: 0.36, a: 0.72 * alpha }
        } else {
            col_a(base_rgb, 0.54 * alpha)
        };
        let sung_col = if is_light_theme {
            col_a(palette.primary, 0.98 * alpha)
        } else {
            D2D1_COLOR_F {
                r: (palette.highlight.r * 0.60 + 0.40).min(1.0),
                g: (palette.highlight.g * 0.60 + 0.40).min(1.0),
                b: (palette.highlight.b * 0.60 + 0.40).min(1.0),
                a: 0.98 * alpha,
            }
        };

        self.d2d_ctx
            .PushAxisAlignedClip(&to_d2d_rect(rect), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        if let Ok(db) = self.d2d_rt.CreateSolidColorBrush(&dim_col, None) {
            self.d2d_ctx.DrawTextLayout(
                D2D_POINT_2F {
                    x: rect.left + offset_x,
                    y: rect.top + offset_y,
                },
                &layout,
                &db,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
            );
        }

        let sweep_right = (rect.left + offset_x + orig_w * karaoke_progress.clamp(0.0, 1.0))
            .min(rect.right);
        if sweep_right > rect.left + 0.5 {
            let sweep_clip = D2D_RECT_F {
                left: rect.left,
                top: rect.top,
                right: sweep_right,
                bottom: rect.bottom,
            };
            self.d2d_ctx
                .PushAxisAlignedClip(&sweep_clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            if let Ok(sb) = self.d2d_rt.CreateSolidColorBrush(&sung_col, None) {
                self.d2d_ctx.DrawTextLayout(
                    D2D_POINT_2F {
                        x: rect.left + offset_x,
                        y: rect.top + offset_y,
                    },
                    &layout,
                    &sb,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                );
            }
            self.d2d_ctx.PopAxisAlignedClip();
        }
        self.d2d_ctx.PopAxisAlignedClip();
    }

    unsafe fn draw_text_at_end_offset(
        &self,
        text: &str,
        fmt: &IDWriteTextFormat,
        rect: RectF,
        color: D2D1_COLOR_F,
        offset_y: f32,
        s: f32,
    ) {
        let wide: Vec<u16> = text.encode_utf16().collect();
        if wide.is_empty() {
            return;
        }
        let Ok(layout) = self.dwrite_factory.CreateTextLayout(
            &wide,
            fmt,
            10_000.0,
            rect.height().max(8.0),
        ) else {
            return;
        };
        let mut metrics = Default::default();
        if layout.GetMetrics(&mut metrics).is_err() {
            return;
        }
        let Ok(brush) = self.d2d_rt.CreateSolidColorBrush(&color, None) else {
            return;
        };
        let overflow = metrics.width - rect.width();
        let offset_x = if overflow > 4.0 * s { -overflow } else { 0.0 };

        self.d2d_ctx
            .PushAxisAlignedClip(&to_d2d_rect(rect), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        self.d2d_ctx.DrawTextLayout(
            D2D_POINT_2F {
                x: rect.left + offset_x,
                y: rect.top + offset_y,
            },
            &layout,
            &brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
        );
        self.d2d_ctx.PopAxisAlignedClip();
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_marquee_text_offset(
        &self,
        text: &str,
        fmt: &IDWriteTextFormat,
        rect: RectF,
        color: D2D1_COLOR_F,
        time_secs: f32,
        offset_y: f32,
        s: f32,
    ) {
        let wide: Vec<u16> = text.encode_utf16().collect();
        if wide.is_empty() {
            return;
        }
        let Ok(layout) = self.dwrite_factory.CreateTextLayout(
            &wide,
            fmt,
            10_000.0,
            rect.height().max(8.0),
        ) else {
            return;
        };
        let mut metrics = Default::default();
        if layout.GetMetrics(&mut metrics).is_err() {
            return;
        }
        let Ok(brush) = self.d2d_rt.CreateSolidColorBrush(&color, None) else {
            return;
        };

        let box_w = rect.width();
        let overflow = metrics.width - box_w;
        let offset_x = if overflow > 4.0 * s {
            // Smooth ping-pong pause-scroll-pause marquee
            let speed = 22.0 * s;
            let travel_t = overflow / speed;
            let pause_t = 2.0;
            let cycle = travel_t * 2.0 + pause_t * 2.0;
            let t = time_secs % cycle;
            if t < pause_t {
                0.0
            } else if t < pause_t + travel_t {
                -((t - pause_t) * speed)
            } else if t < pause_t * 2.0 + travel_t {
                -overflow
            } else {
                -(overflow - (t - pause_t * 2.0 - travel_t) * speed)
            }
        } else {
            0.0
        };

        self.d2d_ctx.PushAxisAlignedClip(&to_d2d_rect(rect), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        self.d2d_ctx.DrawTextLayout(
            D2D_POINT_2F {
                x: rect.left + offset_x,
                y: rect.top + offset_y,
            },
            &layout,
            &brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
        );
        self.d2d_ctx.PopAxisAlignedClip();
    }

    unsafe fn draw_optical_spectrum(
        &self,
        state: &RenderState<'_>,
        palette: &OpticalPalette,
        s: f32,
    ) {
        if !state.spectrum_enabled {
            return;
        }
        let rect = state.layout.spectrum_rect;
        if rect.width() < 12.0 || rect.height() < 8.0 {
            return;
        }
        let bands_n = state.layout.spectrum_bands.clamp(8, NUM_BANDS);
        let mut sampled = [0.0f32; NUM_BANDS];
        let mut peaks = [0.0f32; NUM_BANDS];
        let mut trails = [0.0f32; NUM_BANDS];

        let sens = state.spectrum_sensitivity.clamp(0.50, 1.80);
        for i in 0..bands_n {
            let src = ((i as f32 / bands_n as f32) * NUM_BANDS as f32) as usize;
            let idx = src.min(NUM_BANDS - 1);
            // Gentle idle breathing shimmer when silent so standby mode feels alive
            let idle_wave = if state.spectrum.is_silent {
                let breath = 0.5 + 0.5 * (state.time_secs * 1.15).sin();
                0.04 + (0.03 + 0.025 * breath) * (state.time_secs * 1.8 + i as f32 * 0.35).sin().abs()
            } else {
                0.0
            };
            sampled[i] = (state.spectrum.bands[idx] * sens).clamp(0.0, 1.0).max(idle_wave);
            peaks[i] = (state.spectrum.peaks[idx] * sens).clamp(0.0, 1.0).max(sampled[i]);
            trails[i] = (state.spectrum.trails[idx] * sens).clamp(0.0, 1.0).max(sampled[i]);
        }

        self.d2d_ctx.PushAxisAlignedClip(
            &to_d2d_rect(rect),
            windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        );

        match state.style {
            OpticalStyle::PrismBars => {
                self.draw_style_prism_bars(
                    rect,
                    &sampled[..bands_n],
                    &peaks[..bands_n],
                    &trails[..bands_n],
                    palette,
                    state.spectrum.bass_energy,
                    state.time_secs,
                    state.is_light_theme,
                    s,
                );
            }
            OpticalStyle::AuroraWave => {
                self.draw_style_aurora_wave(
                    rect,
                    &sampled[..bands_n],
                    palette,
                    state.spectrum.bass_energy,
                    state.time_secs,
                    s,
                );
            }
            OpticalStyle::OpticalFilaments => {
                self.draw_style_optical_filaments(
                    rect,
                    &sampled[..bands_n],
                    &state.spectrum.history,
                    bands_n,
                    palette,
                    state.time_secs,
                    s,
                );
            }
            OpticalStyle::StardustMatrix => {
                self.draw_style_stardust_matrix(
                    rect,
                    &sampled[..bands_n],
                    &peaks[..bands_n],
                    &trails[..bands_n],
                    palette,
                    state.time_secs,
                    s,
                );
            }
            OpticalStyle::LiquidGlassWave => {
                self.draw_style_liquid_glass_wave(
                    rect,
                    &sampled[..bands_n],
                    palette,
                    state.spectrum.bass_energy,
                    state.time_secs,
                    s,
                );
            }
            OpticalStyle::PulseLine => {
                self.draw_style_pulse_line(
                    rect,
                    &sampled[..bands_n],
                    &state.spectrum.history,
                    palette,
                    state.spectrum.bass_energy,
                    state.time_secs,
                    s,
                );
            }
        }

        if state.spectrum_mirror {
            self.draw_spectrum_reflection(rect, &sampled[..bands_n], palette, s);
        }

        self.d2d_ctx.PopAxisAlignedClip();
    }

    /// Style 1: Prism Bars — 3-layer optical bloom, glass floor reflection, photon sparks, specular sweep.
    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_style_prism_bars(
        &self,
        rect: RectF,
        bands: &[f32],
        peaks: &[f32],
        trails: &[f32],
        palette: &OpticalPalette,
        bass: f32,
        time_secs: f32,
        is_light_theme: bool,
        s: f32,
    ) {
        let n = bands.len();
        let step = rect.width() / n as f32;
        let bar_w = (step * 0.64).clamp(2.2 * s, 9.0 * s);
        let floor_y = rect.top + rect.height() * 0.80;
        let max_up_h = (floor_y - rect.top - 2.0 * s).max(4.0);
        let max_ref_h = (rect.bottom - floor_y - 1.0 * s).max(2.0);

        // Luminous horizon baseline
        let base_col = col_a(palette.highlight, 0.28 + bass * 0.25);
        if let Ok(bb) = self.d2d_rt.CreateSolidColorBrush(&base_col, None) {
            self.d2d_ctx.DrawLine(
                D2D_POINT_2F { x: rect.left, y: floor_y },
                D2D_POINT_2F { x: rect.right, y: floor_y },
                &bb,
                0.9 * s,
                None,
            );
        }

        let sweep_phase = (time_secs * 0.35).fract();

        for i in 0..n {
            let t = i as f32 / (n.max(2) - 1) as f32;
            let cx = rect.left + (i as f32 + 0.5) * step;
            let x0 = cx - bar_w * 0.5;
            let x1 = cx + bar_w * 0.5;

            let val = bands[i].clamp(0.02, 1.0);
            let trail_v = trails[i].clamp(val, 1.0);
            let peak_v = peaks[i].clamp(val, 1.0);

            let bar_h = (val * max_up_h).max(2.0 * s);
            let y_top = floor_y - bar_h;

            let base_rgb = lerp_rgb(palette.primary, palette.secondary, t);
            let sheen = (1.0 - ((t - sweep_phase).abs() * 5.0)).clamp(0.0, 1.0) * 0.28;
            let tip_rgb = lerp_rgb(palette.highlight, RgbColor::new(1.0, 1.0, 1.0), sheen + val * 0.35);

            // Phosphor afterglow trail
            if trail_v > val + 0.03 {
                let ty = floor_y - trail_v * max_up_h;
                if let Ok(tb) = self.d2d_rt.CreateSolidColorBrush(&col_a(base_rgb, 0.18), None) {
                    let trr = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: x0,
                            top: ty,
                            right: x1,
                            bottom: floor_y,
                        },
                        radiusX: bar_w * 0.45,
                        radiusY: bar_w * 0.45,
                    };
                    self.d2d_ctx.FillRoundedRectangle(&trr, &tb);
                }
            }

            // Outer optical bloom halo
            let halo_pad = 1.8 * s;
            let halo_rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: x0 - halo_pad,
                    top: (y_top - halo_pad).max(rect.top),
                    right: x1 + halo_pad,
                    bottom: floor_y,
                },
                radiusX: (bar_w + halo_pad * 2.0) * 0.5,
                radiusY: (bar_w + halo_pad * 2.0) * 0.5,
            };
            let bloom_alpha = (0.12 + val * 0.22) * if is_light_theme { 0.75 } else { 1.0 };
            if let Ok(hb) = self.d2d_rt.CreateSolidColorBrush(&col_a(base_rgb, bloom_alpha), None) {
                self.d2d_ctx.FillRoundedRectangle(&halo_rr, &hb);
            }

            // Core prism bar with vertical gradient
            let bar_rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: x0,
                    top: y_top,
                    right: x1,
                    bottom: floor_y,
                },
                radiusX: bar_w * 0.48,
                radiusY: bar_w * 0.48,
            };
            if let Ok(grad) = self.create_linear_brush(
                D2D_POINT_2F { x: cx, y: floor_y },
                D2D_POINT_2F { x: cx, y: y_top },
                col_a(base_rgb, 0.88),
                col_a(tip_rgb, 0.98),
            ) {
                self.d2d_ctx.FillRoundedRectangle(&bar_rr, &grad);
            }

            // Specular highlight cap at bar tip
            if val > 0.14 {
                let cap_col = D2D1_COLOR_F {
                    r: tip_rgb.r,
                    g: tip_rgb.g,
                    b: tip_rgb.b,
                    a: 0.92,
                };
                if let Ok(cb) = self.d2d_rt.CreateSolidColorBrush(&cap_col, None) {
                    let cap_r = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: x0 + 0.3 * s,
                            top: y_top,
                            right: x1 - 0.3 * s,
                            bottom: (y_top + 1.8 * s).min(floor_y),
                        },
                        radiusX: 0.9 * s,
                        radiusY: 0.9 * s,
                    };
                    self.d2d_ctx.FillRoundedRectangle(&cap_r, &cb);
                }
            }

            // Glass floor reflection
            let ref_h = (bar_h * 0.28).min(max_ref_h);
            if let Ok(rb) = self.d2d_rt.CreateSolidColorBrush(&col_a(base_rgb, 0.20), None) {
                let ref_rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: x0,
                        top: floor_y + 0.6 * s,
                        right: x1,
                        bottom: floor_y + 0.6 * s + ref_h,
                    },
                    radiusX: bar_w * 0.45,
                    radiusY: bar_w * 0.45,
                };
                self.d2d_ctx.FillRoundedRectangle(&ref_rr, &rb);
            }

            // Floating Photon Peak Spark
            if peak_v > val + 0.025 {
                let py = (floor_y - peak_v * max_up_h - 1.5 * s).max(rect.top + 1.5 * s);
                if let Ok(sp) = self.d2d_rt.CreateSolidColorBrush(&col_a(palette.highlight, 0.95), None) {
                    let spark_rr = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: x0,
                            top: py - 1.0 * s,
                            right: x1,
                            bottom: py + 1.0 * s,
                        },
                        radiusX: 1.0 * s,
                        radiusY: 1.0 * s,
                    };
                    self.d2d_ctx.FillRoundedRectangle(&spark_rr, &sp);
                }
            }
        }
    }

    /// Style 2: Aurora Dual Wave — Smooth symmetric glowing Bézier ribbons with caustic center line.
    unsafe fn draw_style_aurora_wave(
        &self,
        rect: RectF,
        bands: &[f32],
        palette: &OpticalPalette,
        bass: f32,
        time_secs: f32,
        s: f32,
    ) {
        let n = bands.len();
        if n < 3 {
            return;
        }
        let cy = (rect.top + rect.bottom) * 0.5;
        let half_h = rect.height() * 0.46;

        let mut upper_pts = Vec::with_capacity(n);
        let mut lower_pts = Vec::with_capacity(n);
        for (i, &b) in bands.iter().enumerate() {
            let t = i as f32 / (n - 1) as f32;
            let env = (t * PI).sin().powf(0.32); // smooth taper at edges
            let amp = (b.clamp(0.03, 1.0) * half_h * (0.45 + 0.55 * env)).max(1.5 * s);
            let x = rect.left + t * rect.width();
            upper_pts.push(D2D_POINT_2F { x, y: cy - amp });
            lower_pts.push(D2D_POINT_2F { x, y: cy + amp });
        }

        // Build closed symmetric aurora ribbon path
        if let Ok(geom) = build_symmetric_wave_geometry(&self.d2d_factory, &upper_pts, &lower_pts) {
            if let Ok(grad) = self.create_linear_brush(
                D2D_POINT_2F { x: rect.left, y: cy },
                D2D_POINT_2F { x: rect.right, y: cy },
                col_a(palette.primary, 0.42),
                col_a(palette.secondary, 0.42),
            ) {
                self.d2d_ctx.FillGeometry(&geom, &grad, None);
            }
            if let Ok(aura) = self.d2d_rt.CreateSolidColorBrush(&col_a(palette.primary, 0.22), None) {
                self.d2d_ctx.DrawGeometry(&geom, &aura, 5.0 * s, Some(&self.round_stroke));
            }
        }

        // Upper & lower caustic rim curves
        if let Ok(top_curve) = build_open_spline(&self.d2d_factory, &upper_pts) {
            if let Ok(grad) = self.create_linear_brush(
                D2D_POINT_2F { x: rect.left, y: cy },
                D2D_POINT_2F { x: rect.right, y: cy },
                col_a(palette.highlight, 0.96),
                col_a(palette.secondary, 0.96),
            ) {
                self.d2d_ctx.DrawGeometry(&top_curve, &grad, 1.6 * s, Some(&self.round_stroke));
            }
        }
        if let Ok(bot_curve) = build_open_spline(&self.d2d_factory, &lower_pts) {
            if let Ok(grad) = self.create_linear_brush(
                D2D_POINT_2F { x: rect.left, y: cy },
                D2D_POINT_2F { x: rect.right, y: cy },
                col_a(palette.primary, 0.72),
                col_a(palette.highlight, 0.72),
            ) {
                self.d2d_ctx.DrawGeometry(&bot_curve, &grad, 1.2 * s, Some(&self.round_stroke));
            }
        }

        // Luminous center caustic filament + drifting optical pulse bead
        if let Ok(center_b) = self.d2d_rt.CreateSolidColorBrush(
            &D2D1_COLOR_F {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 0.35 + bass * 0.45,
            },
            None,
        ) {
            self.d2d_ctx.DrawLine(
                D2D_POINT_2F { x: rect.left, y: cy },
                D2D_POINT_2F { x: rect.right, y: cy },
                &center_b,
                0.8 * s,
                None,
            );
            let bead_x = rect.left + ((time_secs * 0.28).fract()) * rect.width();
            let ell = D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: bead_x, y: cy },
                radiusX: (2.2 + bass * 2.0) * s,
                radiusY: (2.2 + bass * 2.0) * s,
            };
            self.d2d_ctx.FillEllipse(&ell, &center_b);
        }
    }

    /// Style 3: Optical Filaments — Chromatic dispersion ghost strings + crisp interference crest.
    unsafe fn draw_style_optical_filaments(
        &self,
        rect: RectF,
        bands: &[f32],
        history: &[[f32; NUM_BANDS]; 4],
        bands_n: usize,
        palette: &OpticalPalette,
        time_secs: f32,
        s: f32,
    ) {
        let base_y = rect.bottom - 3.0 * s;
        let max_h = (rect.height() - 6.0 * s).max(6.0);

        // Draw 3 historical chromatic-dispersed ghost filaments
        for h_idx in (0..3).rev() {
            let mut pts = Vec::with_capacity(bands_n);
            let disp_x = (h_idx as f32 - 1.0) * 1.4 * s;
            for i in 0..bands_n {
                let src = ((i as f32 / bands_n as f32) * NUM_BANDS as f32) as usize;
                let v = history[h_idx][src.min(NUM_BANDS - 1)];
                let x = rect.left + (i as f32 / (bands_n - 1).max(1) as f32) * rect.width() + disp_x;
                let y = base_y - v.clamp(0.02, 1.0) * max_h * (0.92 - h_idx as f32 * 0.06);
                pts.push(D2D_POINT_2F { x, y });
            }
            if let Ok(curve) = build_open_spline(&self.d2d_factory, &pts) {
                let ghost_col = match h_idx {
                    2 => col_a(palette.primary, 0.22),
                    1 => col_a(palette.secondary, 0.34),
                    _ => col_a(palette.highlight, 0.45),
                };
                if let Ok(gb) = self.d2d_rt.CreateSolidColorBrush(&ghost_col, None) {
                    self.d2d_ctx
                        .DrawGeometry(&curve, &gb, (1.4 - h_idx as f32 * 0.2) * s, Some(&self.round_stroke));
                }
            }
        }

        // Primary live luminous filament
        let mut live_pts = Vec::with_capacity(bands_n);
        for (i, &v) in bands.iter().enumerate() {
            let t = i as f32 / (bands_n - 1).max(1) as f32;
            let micro_shimmer = (time_secs * 5.0 + i as f32 * 0.7).sin() * 0.015;
            let val = (v + micro_shimmer).clamp(0.02, 1.0);
            live_pts.push(D2D_POINT_2F {
                x: rect.left + t * rect.width(),
                y: base_y - val * max_h,
            });
        }
        if let Ok(live_curve) = build_open_spline(&self.d2d_factory, &live_pts) {
            if let Ok(aura) = self.d2d_rt.CreateSolidColorBrush(&col_a(palette.primary, 0.26), None) {
                self.d2d_ctx
                    .DrawGeometry(&live_curve, &aura, 4.5 * s, Some(&self.round_stroke));
            }
            if let Ok(grad) = self.create_linear_brush(
                D2D_POINT_2F { x: rect.left, y: base_y },
                D2D_POINT_2F { x: rect.right, y: rect.top },
                col_a(palette.primary, 0.98),
                col_a(palette.highlight, 0.98),
            ) {
                self.d2d_ctx
                    .DrawGeometry(&live_curve, &grad, 1.7 * s, Some(&self.round_stroke));
            }
        }
    }

    /// Style 4: Stardust Matrix — Discretized photon crystal cells + cross-flare peak glints.
    unsafe fn draw_style_stardust_matrix(
        &self,
        rect: RectF,
        bands: &[f32],
        peaks: &[f32],
        trails: &[f32],
        palette: &OpticalPalette,
        time_secs: f32,
        s: f32,
    ) {
        let cols = bands.len();
        let rows = ((rect.height() / (4.4 * s)).floor() as usize).clamp(5, 8);
        let cell_w = rect.width() / cols as f32;
        let cell_h = rect.height() / rows as f32;
        let dot_r = (cell_w.min(cell_h) * 0.34).clamp(1.2 * s, 2.2 * s);

        for c in 0..cols {
            let t = c as f32 / (cols.max(2) - 1) as f32;
            let val = bands[c].clamp(0.0, 1.0);
            let trail_v = trails[c].clamp(val, 1.0);
            let peak_v = peaks[c].clamp(val, 1.0);
            let lit_rows = ((val * rows as f32).ceil() as usize).clamp(1, rows);
            let trail_row = (trail_v * rows as f32).floor() as usize;
            let peak_row = ((peak_v * (rows as f32 - 1.0)).round() as usize).min(rows - 1);

            let base_rgb = lerp_rgb(palette.primary, palette.secondary, t);
            let cx = rect.left + (c as f32 + 0.5) * cell_w;

            for r in 0..rows {
                let cy = rect.bottom - (r as f32 + 0.5) * cell_h;
                let row_frac = r as f32 / (rows - 1).max(1) as f32;
                if r < lit_rows {
                    let col = lerp_rgb(base_rgb, palette.highlight, row_frac * 0.85);
                    if let Ok(b) = self.d2d_rt.CreateSolidColorBrush(&col_a(col, 0.92), None) {
                        let ell = D2D1_ELLIPSE {
                            point: D2D_POINT_2F { x: cx, y: cy },
                            radiusX: dot_r,
                            radiusY: dot_r,
                        };
                        self.d2d_ctx.FillEllipse(&ell, &b);
                    }
                } else if r <= trail_row {
                    if let Ok(b) = self.d2d_rt.CreateSolidColorBrush(&col_a(base_rgb, 0.24), None) {
                        let ell = D2D1_ELLIPSE {
                            point: D2D_POINT_2F { x: cx, y: cy },
                            radiusX: dot_r * 0.75,
                            radiusY: dot_r * 0.75,
                        };
                        self.d2d_ctx.FillEllipse(&ell, &b);
                    }
                }
            }

            // Sparkle star-flare on active peak crystal
            if peak_v > 0.25 {
                let py = rect.bottom - (peak_row as f32 + 0.5) * cell_h;
                let glint = 0.65 + 0.35 * (time_secs * 6.0 + c as f32).sin().abs();
                if let Ok(sb) = self
                    .d2d_ctx
                    .CreateSolidColorBrush(&col_a(palette.highlight, 0.88 * glint), None)
                {
                    let arm = dot_r * 2.1;
                    self.d2d_ctx.DrawLine(
                        D2D_POINT_2F { x: cx - arm, y: py },
                        D2D_POINT_2F { x: cx + arm, y: py },
                        &sb,
                        0.8 * s,
                        None,
                    );
                    self.d2d_ctx.DrawLine(
                        D2D_POINT_2F { x: cx, y: py - arm },
                        D2D_POINT_2F { x: cx, y: py + arm },
                        &sb,
                        0.8 * s,
                        None,
                    );
                }
            }
        }
    }

    /// Style 5: Liquid Glass Wave — layered translucent refractive wave ribbons + caustic rim.
    unsafe fn draw_style_liquid_glass_wave(
        &self,
        rect: RectF,
        bands: &[f32],
        palette: &OpticalPalette,
        bass: f32,
        time_secs: f32,
        s: f32,
    ) {
        let n = bands.len();
        if n < 3 {
            return;
        }
        let step_x = rect.width() / (n - 1) as f32;
        let max_h = (rect.height() - 6.0 * s).max(6.0);

        for (layer, (speed, phase, amp_scale, alpha, col_mix)) in [
            (1.1f32, 0.0f32, 0.72f32, 0.34f32, 0.0f32),
            (-1.6, 1.4, 0.88, 0.48, 0.5),
            (2.2, 2.7, 1.00, 0.62, 1.0),
        ]
        .into_iter()
        .enumerate()
        {
            let mut upper = Vec::with_capacity(n);
            for i in 0..n {
                let x = rect.left + i as f32 * step_x;
                let ripple = 0.08 * (time_secs * speed + i as f32 * 0.42 + phase).sin();
                let amp = (bands[i] * amp_scale + ripple.max(0.0)).clamp(0.05, 1.0);
                upper.push(D2D_POINT_2F {
                    x,
                    y: rect.bottom - 2.0 * s - amp * max_h,
                });
            }
            let lower: Vec<D2D_POINT_2F> = (0..n)
                .map(|i| D2D_POINT_2F {
                    x: rect.left + i as f32 * step_x,
                    y: rect.bottom - 1.5 * s,
                })
                .collect();

            if let Ok(geom) = build_symmetric_wave_geometry(&self.d2d_factory, &upper, &lower) {
                let c0 = lerp_rgb(palette.primary, palette.secondary, col_mix);
                let c1 = lerp_rgb(palette.secondary, palette.highlight, col_mix * 0.8);
                if let Ok(grad) = self.create_linear_brush(
                    D2D_POINT_2F { x: rect.left, y: rect.top },
                    D2D_POINT_2F { x: rect.right, y: rect.bottom },
                    col_a(c0, alpha + bass * 0.14),
                    col_a(c1, alpha * 0.75 + bass * 0.12),
                ) {
                    self.d2d_ctx.FillGeometry(&geom, &grad, None);
                }
            }

            if layer == 2 {
                if let Ok(edge) = build_open_spline(&self.d2d_factory, &upper) {
                    if let Ok(eb) = self.create_linear_brush(
                        D2D_POINT_2F { x: rect.left, y: rect.top },
                        D2D_POINT_2F { x: rect.right, y: rect.top },
                        col_a(palette.highlight, 0.90),
                        col_a(palette.primary, 0.90),
                    ) {
                        self.d2d_ctx
                            .DrawGeometry(&edge, &eb, (1.4 + bass * 0.6) * s, Some(&self.round_stroke));
                    }
                }
            }
        }
    }

    /// Style 6: Pulse Line — oscilloscope optical heartbeat beam + phosphor trails + peak nodes.
    unsafe fn draw_style_pulse_line(
        &self,
        rect: RectF,
        bands: &[f32],
        history: &[[f32; NUM_BANDS]; 4],
        palette: &OpticalPalette,
        bass: f32,
        time_secs: f32,
        s: f32,
    ) {
        let n = bands.len();
        if n < 3 {
            return;
        }
        let step_x = rect.width() / (n - 1) as f32;
        let mid_y = rect.top + rect.height() * 0.52;
        let half_h = (rect.height() * 0.42).max(4.0);

        for (h_idx, hist_alpha) in [(2usize, 0.18f32), (1usize, 0.34f32)] {
            let pts: Vec<D2D_POINT_2F> = (0..n)
                .map(|i| {
                    let src = ((i as f32 / n as f32) * NUM_BANDS as f32) as usize;
                    let val = history[h_idx][src.min(NUM_BANDS - 1)];
                    let sign = if i % 2 == 0 { 1.0 } else { -1.0 };
                    D2D_POINT_2F {
                        x: rect.left + i as f32 * step_x,
                        y: mid_y - sign * val * half_h,
                    }
                })
                .collect();
            if let Ok(geom) = build_open_spline(&self.d2d_factory, &pts) {
                if let Ok(b) = self
                    .d2d_rt
                    .CreateSolidColorBrush(&col_a(palette.secondary, hist_alpha), None)
                {
                    self.d2d_ctx
                        .DrawGeometry(&geom, &b, 1.1 * s, Some(&self.round_stroke));
                }
            }
        }

        let live_pts: Vec<D2D_POINT_2F> = (0..n)
            .map(|i| {
                let wave_mod = (i as f32 * 0.85 + time_secs * 4.5).sin();
                let amp = bands[i].clamp(0.03, 1.0) * wave_mod;
                D2D_POINT_2F {
                    x: rect.left + i as f32 * step_x,
                    y: mid_y - amp * half_h,
                }
            })
            .collect();
        if let Ok(geom) = build_open_spline(&self.d2d_factory, &live_pts) {
            if let Ok(bloom) = self.create_linear_brush(
                D2D_POINT_2F { x: rect.left, y: mid_y },
                D2D_POINT_2F { x: rect.right, y: mid_y },
                col_a(palette.primary, 0.32 + bass * 0.25),
                col_a(palette.highlight, 0.36 + bass * 0.25),
            ) {
                self.d2d_ctx
                    .DrawGeometry(&geom, &bloom, (3.2 + bass * 1.4) * s, Some(&self.round_stroke));
            }
            if let Ok(core) = self.create_linear_brush(
                D2D_POINT_2F { x: rect.left, y: mid_y },
                D2D_POINT_2F { x: rect.right, y: mid_y },
                col_a(palette.primary, 0.96),
                col_a(palette.highlight, 0.98),
            ) {
                self.d2d_ctx
                    .DrawGeometry(&geom, &core, 1.55 * s, Some(&self.round_stroke));
            }
        }
    }

    /// Subtle inverted glass floor reflection along the bottom 22% of the spectrum canvas.
    unsafe fn draw_spectrum_reflection(
        &self,
        rect: RectF,
        bands: &[f32],
        palette: &OpticalPalette,
        s: f32,
    ) {
        let n = bands.len();
        if n < 2 {
            return;
        }
        let refl_h = (rect.height() * 0.22).max(4.0 * s);
        let top = rect.bottom - refl_h;
        let step_w = rect.width() / n as f32;
        for (i, &val) in bands.iter().enumerate() {
            let amp = val.clamp(0.0, 1.0);
            if amp <= 0.14 {
                continue;
            }
            let x0 = rect.left + i as f32 * step_w + 0.5 * s;
            let x1 = (x0 + step_w - 1.0 * s).max(x0 + 1.0);
            let h = amp * refl_h * 0.85;
            let c = lerp_rgb(palette.primary, palette.secondary, i as f32 / (n - 1) as f32);
            if let Ok(rb) = self
                .d2d_rt
                .CreateSolidColorBrush(&col_a(c, 0.13 * amp), None)
            {
                self.d2d_ctx.FillRectangle(
                    &D2D_RECT_F {
                        left: x0,
                        top: rect.bottom - h,
                        right: x1,
                        bottom: rect.bottom.min(top + refl_h),
                    },
                    &rb,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_transport_btn(
        &self,
        rect: RectF,
        glyph: TransportGlyph,
        hovered: bool,
        is_light_theme: bool,
        alpha: f32,
        palette: &OpticalPalette,
        s: f32,
    ) {
        if alpha <= 0.02 {
            return;
        }
        if hovered {
            let rr = D2D1_ROUNDED_RECT {
                rect: to_d2d_rect(rect),
                radiusX: 5.0 * s,
                radiusY: 5.0 * s,
            };
            if let Ok(hb) = self.d2d_rt.CreateSolidColorBrush(&col_a(palette.primary, 0.24 * alpha), None) {
                self.d2d_ctx.FillRoundedRectangle(&rr, &hb);
            }
        }
        let fg = if is_light_theme {
            D2D1_COLOR_F { r: 0.12, g: 0.14, b: 0.18, a: if hovered { 0.98 } else { 0.78 } * alpha }
        } else {
            D2D1_COLOR_F { r: 0.96, g: 0.97, b: 1.0, a: if hovered { 1.0 } else { 0.82 } * alpha }
        };
        let Ok(brush) = self.d2d_rt.CreateSolidColorBrush(&fg, None) else {
            return;
        };
        let cx = (rect.left + rect.right) * 0.5;
        let cy = (rect.top + rect.bottom) * 0.5;
        let r = rect.width().min(rect.height()) * 0.24;

        match glyph {
            TransportGlyph::Play => {
                if let Ok(geom) = build_triangle(
                    &self.d2d_factory,
                    D2D_POINT_2F { x: cx - r * 0.65, y: cy - r },
                    D2D_POINT_2F { x: cx + r * 0.95, y: cy },
                    D2D_POINT_2F { x: cx - r * 0.65, y: cy + r },
                ) {
                    self.d2d_ctx.FillGeometry(&geom, &brush, None);
                }
            }
            TransportGlyph::Pause => {
                let bw = (1.8 * s).max(1.4);
                let gap = 1.8 * s;
                self.d2d_ctx.FillRectangle(
                    &D2D_RECT_F { left: cx - gap - bw, top: cy - r, right: cx - gap, bottom: cy + r },
                    &brush,
                );
                self.d2d_ctx.FillRectangle(
                    &D2D_RECT_F { left: cx + gap, top: cy - r, right: cx + gap + bw, bottom: cy + r },
                    &brush,
                );
            }
            TransportGlyph::Prev => {
                let bar_x = cx - r * 0.95;
                self.d2d_ctx.DrawLine(
                    D2D_POINT_2F { x: bar_x, y: cy - r * 0.85 },
                    D2D_POINT_2F { x: bar_x, y: cy + r * 0.85 },
                    &brush,
                    1.5 * s,
                    Some(&self.round_stroke),
                );
                if let Ok(geom) = build_triangle(
                    &self.d2d_factory,
                    D2D_POINT_2F { x: cx + r * 0.85, y: cy - r * 0.85 },
                    D2D_POINT_2F { x: cx - r * 0.55, y: cy },
                    D2D_POINT_2F { x: cx + r * 0.85, y: cy + r * 0.85 },
                ) {
                    self.d2d_ctx.FillGeometry(&geom, &brush, None);
                }
            }
            TransportGlyph::Next => {
                let bar_x = cx + r * 0.95;
                self.d2d_ctx.DrawLine(
                    D2D_POINT_2F { x: bar_x, y: cy - r * 0.85 },
                    D2D_POINT_2F { x: bar_x, y: cy + r * 0.85 },
                    &brush,
                    1.5 * s,
                    Some(&self.round_stroke),
                );
                if let Ok(geom) = build_triangle(
                    &self.d2d_factory,
                    D2D_POINT_2F { x: cx - r * 0.85, y: cy - r * 0.85 },
                    D2D_POINT_2F { x: cx + r * 0.55, y: cy },
                    D2D_POINT_2F { x: cx - r * 0.85, y: cy + r * 0.85 },
                ) {
                    self.d2d_ctx.FillGeometry(&geom, &brush, None);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_micro_btn(
        &self,
        rect: RectF,
        glyph: MicroGlyph,
        hovered: bool,
        is_light_theme: bool,
        alpha: f32,
        palette: &OpticalPalette,
        s: f32,
    ) {
        let rr = D2D1_ROUNDED_RECT {
            rect: to_d2d_rect(rect),
            radiusX: 4.5 * s,
            radiusY: 4.5 * s,
        };
        if hovered {
            if let Ok(hb) = self.d2d_rt.CreateSolidColorBrush(&col_a(palette.primary, 0.28), None) {
                self.d2d_ctx.FillRoundedRectangle(&rr, &hb);
            }
        }
        let fg = if is_light_theme {
            D2D1_COLOR_F { r: 0.14, g: 0.16, b: 0.22, a: if hovered { 0.98 } else { alpha } }
        } else {
            D2D1_COLOR_F { r: 0.92, g: 0.95, b: 1.0, a: if hovered { 1.0 } else { alpha } }
        };
        let Ok(brush) = self.d2d_rt.CreateSolidColorBrush(&fg, None) else {
            return;
        };
        let cx = (rect.left + rect.right) * 0.5;
        let cy = (rect.top + rect.bottom) * 0.5;
        let r = rect.width().min(rect.height()) * 0.28;

        match glyph {
            MicroGlyph::Prism(enabled) => {
                // 3 miniature equalizer bars; dimmed with diagonal slash when spectrum display is off
                let bar_brush = if enabled {
                    None
                } else {
                    let dim = D2D1_COLOR_F {
                        a: (fg.a * 0.42).clamp(0.0, 1.0),
                        ..fg
                    };
                    self.d2d_rt.CreateSolidColorBrush(&dim, None).ok()
                };
                let bars_fg = bar_brush.as_ref().unwrap_or(&brush);
                for (dx, h) in [(-r * 0.8, r * 0.7), (0.0, r * 1.15), (r * 0.8, r * 0.85)] {
                    self.d2d_ctx.DrawLine(
                        D2D_POINT_2F { x: cx + dx, y: cy + r * 0.8 },
                        D2D_POINT_2F { x: cx + dx, y: cy + r * 0.8 - h * 1.5 },
                        bars_fg,
                        1.5 * s,
                        Some(&self.round_stroke),
                    );
                }
                if !enabled {
                    self.d2d_ctx.DrawLine(
                        D2D_POINT_2F { x: cx - r * 1.15, y: cy + r * 0.95 },
                        D2D_POINT_2F { x: cx + r * 1.15, y: cy - r * 0.95 },
                        &brush,
                        1.35 * s,
                        Some(&self.round_stroke),
                    );
                }
            }
            MicroGlyph::Mode => {
                // Two interlocking layout rectangles
                self.d2d_ctx.DrawRectangle(
                    &D2D_RECT_F {
                        left: cx - r,
                        top: cy - r * 0.7,
                        right: cx + r * 0.1,
                        bottom: cy + r * 0.7,
                    },
                    &brush,
                    1.2 * s,
                    None,
                );
                self.d2d_ctx.FillRectangle(
                    &D2D_RECT_F {
                        left: cx + r * 0.35,
                        top: cy - r * 0.7,
                        right: cx + r,
                        bottom: cy + r * 0.7,
                    },
                    &brush,
                );
            }
            MicroGlyph::Drawer(extra) => {
                if extra > 0 {
                    // Draw glowing +N pill inside the button with pixel-centered alignment
                    if let Ok(accent) = self.d2d_rt.CreateSolidColorBrush(&col_a(palette.highlight, 0.90), None) {
                        self.d2d_ctx.DrawRoundedRectangle(&rr, &accent, 1.0 * s, None);
                    }
                    let txt = format!("+{}", extra.min(9));
                    let wide: Vec<u16> = txt.encode_utf16().collect();
                    let text_rect = D2D_RECT_F {
                        left: rect.left,
                        top: rect.top - 0.5 * s,
                        right: rect.right,
                        bottom: rect.bottom - 0.5 * s,
                    };
                    self.d2d_ctx.DrawText(
                        &wide,
                        &self.badge_fmt,
                        &text_rect,
                        &brush,
                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                        windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                    );
                } else {
                    // Right chevron >
                    self.d2d_ctx.DrawLine(
                        D2D_POINT_2F { x: cx - r * 0.4, y: cy - r * 0.8 },
                        D2D_POINT_2F { x: cx + r * 0.5, y: cy },
                        &brush,
                        1.5 * s,
                        Some(&self.round_stroke),
                    );
                    self.d2d_ctx.DrawLine(
                        D2D_POINT_2F { x: cx + r * 0.5, y: cy },
                        D2D_POINT_2F { x: cx - r * 0.4, y: cy + r * 0.8 },
                        &brush,
                        1.5 * s,
                        Some(&self.round_stroke),
                    );
                }
            }
            MicroGlyph::Collapse => {
                // Left chevron <
                self.d2d_ctx.DrawLine(
                    D2D_POINT_2F { x: cx + r * 0.4, y: cy - r * 0.8 },
                    D2D_POINT_2F { x: cx - r * 0.5, y: cy },
                    &brush,
                    1.5 * s,
                    Some(&self.round_stroke),
                );
                self.d2d_ctx.DrawLine(
                    D2D_POINT_2F { x: cx - r * 0.5, y: cy },
                    D2D_POINT_2F { x: cx + r * 0.4, y: cy + r * 0.8 },
                    &brush,
                    1.5 * s,
                    Some(&self.round_stroke),
                );
            }
        }
    }

    unsafe fn draw_inline_drawer(
        &mut self,
        dr: RectF,
        state: &RenderState<'_>,
        palette: &OpticalPalette,
        s: f32,
    ) {
        // Subtle vertical divider on drawer left edge
        if let Ok(div) = self.d2d_rt.CreateSolidColorBrush(&col_a(palette.highlight, 0.28), None) {
            self.d2d_ctx.DrawLine(
                D2D_POINT_2F { x: dr.left, y: dr.top + 4.0 * s },
                D2D_POINT_2F { x: dr.left, y: dr.bottom - 4.0 * s },
                &div,
                1.0 * s,
                None,
            );
        }

        // Draw active audio source pills (drag = slide volume, wheel = adjust volume, click = mute)
        for pill in &state.layout.source_pills {
            let dragging_vol = state.dragging_volume_pill.and_then(|(dpid, vol)| {
                if dpid == pill.pid {
                    Some(vol.clamp(0.0, 1.0))
                } else {
                    None
                }
            });
            let is_dragging = dragging_vol.is_some();
            let hovered = is_dragging || state.hovered == HitTarget::SourcePill(pill.pid);
            let display_vol = dragging_vol.unwrap_or(pill.volume).clamp(0.0, 1.0);
            let display_muted = pill.muted && !(is_dragging && display_vol > 0.005);

            let rr = D2D1_ROUNDED_RECT {
                rect: to_d2d_rect(pill.rect),
                radiusX: 5.0 * s,
                radiusY: 5.0 * s,
            };
            let bg_a = if is_dragging {
                0.34
            } else if hovered {
                0.28
            } else {
                0.14
            };
            let pill_bg = if display_muted {
                D2D1_COLOR_F { r: 0.9, g: 0.25, b: 0.35, a: bg_a }
            } else {
                col_a(palette.primary, bg_a)
            };
            if let Ok(b) = self.d2d_rt.CreateSolidColorBrush(&pill_bg, None) {
                self.d2d_ctx.FillRoundedRectangle(&rr, &b);
            }

            // Horizontal slider volume wash when hovering or dragging
            if (is_dragging || hovered) && !display_muted && display_vol > 0.008 {
                let fill_w = (pill.rect.width() - 2.0 * s) * display_vol;
                if fill_w > 1.5 * s {
                    let fill_rect = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: pill.rect.left + 1.0 * s,
                            top: pill.rect.top + 1.0 * s,
                            right: pill.rect.left + 1.0 * s + fill_w,
                            bottom: pill.rect.bottom - 1.0 * s,
                        },
                        radiusX: (fill_w * 0.5).min(4.0 * s),
                        radiusY: 4.0 * s,
                    };
                    let wash_col = lerp_rgb(palette.primary, palette.highlight, display_vol);
                    let wash_a = if is_dragging { 0.30 } else { 0.13 };
                    if let Ok(wb) = self.d2d_rt.CreateSolidColorBrush(&col_a(wash_col, wash_a), None) {
                        self.d2d_ctx.FillRoundedRectangle(&fill_rect, &wb);
                    }
                }
            }

            if is_dragging {
                if let Ok(bb) = self
                    .d2d_rt
                    .CreateSolidColorBrush(&col_a(palette.highlight, 0.72), None)
                {
                    self.d2d_ctx.DrawRoundedRectangle(&rr, &bb, 1.0 * s, None);
                }
            }

            // Live volume slider / peak meter bar along bottom of pill
            let track_left = pill.rect.left + 3.0 * s;
            let track_right = (pill.rect.right - 3.0 * s).max(track_left + 1.0);
            let track_w = track_right - track_left;
            let meter_w = track_w * display_vol;
            let meter_y = pill.rect.bottom - 3.5 * s;
            let stroke_w = if is_dragging {
                3.0 * s
            } else if hovered {
                2.5 * s
            } else {
                2.0 * s
            };
            if let Ok(tb) = self.d2d_rt.CreateSolidColorBrush(
                &D2D1_COLOR_F {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                    a: if is_dragging { 0.28 } else { 0.16 },
                },
                None,
            ) {
                self.d2d_ctx.DrawLine(
                    D2D_POINT_2F { x: track_left, y: meter_y },
                    D2D_POINT_2F { x: track_right, y: meter_y },
                    &tb,
                    stroke_w,
                    Some(&self.round_stroke),
                );
            }
            let meter_col = lerp_rgb(palette.primary, palette.highlight, pill.peak.clamp(0.0, 1.0));
            if !display_muted && meter_w > 1.0 {
                if let Ok(mb) = self.d2d_rt.CreateSolidColorBrush(&col_a(meter_col, 0.95), None) {
                    self.d2d_ctx.DrawLine(
                        D2D_POINT_2F { x: track_left, y: meter_y },
                        D2D_POINT_2F { x: track_left + meter_w, y: meter_y },
                        &mb,
                        stroke_w,
                        Some(&self.round_stroke),
                    );
                }
            }

            // Interactive slider thumb dot while hovering or dragging
            if hovered {
                let thumb_x = track_left + meter_w;
                if is_dragging {
                    let halo = D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: thumb_x, y: meter_y },
                        radiusX: 5.0 * s,
                        radiusY: 5.0 * s,
                    };
                    if let Ok(hb) = self
                        .d2d_rt
                        .CreateSolidColorBrush(&col_a(palette.highlight, 0.30), None)
                    {
                        self.d2d_ctx.FillEllipse(&halo, &hb);
                    }
                }
                let thumb = D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: thumb_x, y: meter_y },
                    radiusX: if is_dragging { 3.2 * s } else { 2.3 * s },
                    radiusY: if is_dragging { 3.2 * s } else { 2.3 * s },
                };
                let thumb_col = if display_muted {
                    D2D1_COLOR_F { r: 0.95, g: 0.45, b: 0.55, a: 0.95 }
                } else {
                    D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.98 }
                };
                if let Ok(kb) = self.d2d_rt.CreateSolidColorBrush(&thumb_col, None) {
                    self.d2d_ctx.FillEllipse(&thumb, &kb);
                }
            }

            // Source label + volume percentage
            let txt = if display_muted {
                format!("× {}", pill.app_name)
            } else {
                format!("{} {}%", pill.app_name, (display_vol * 100.0).round() as i32)
            };
            let txt_col = if state.is_light_theme {
                D2D1_COLOR_F { r: 0.1, g: 0.12, b: 0.15, a: 0.92 }
            } else {
                D2D1_COLOR_F { r: 0.95, g: 0.96, b: 1.0, a: 0.92 }
            };
            if let Ok(tb) = self.d2d_rt.CreateSolidColorBrush(&txt_col, None) {
                let wide: Vec<u16> = txt.encode_utf16().collect();
                let tr = D2D_RECT_F {
                    left: pill.rect.left + 5.0 * s,
                    top: pill.rect.top,
                    right: pill.rect.right - 5.0 * s,
                    bottom: pill.rect.bottom - 5.5 * s,
                };
                self.d2d_ctx.DrawText(
                    &wide,
                    &self.micro_fmt,
                    &tr,
                    &tb,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                );
            }
        }

        // Draw 4 optical theme swatches
        for dot in &state.layout.theme_dots {
            let selected = state.theme == dot.theme;
            let hovered = state.hovered == HitTarget::ThemeDot(dot.theme);
            let p = OpticalPalette::preset(dot.theme, state.media.album_palette, state.is_light_theme);
            let cx = (dot.rect.left + dot.rect.right) * 0.5;
            let cy = (dot.rect.top + dot.rect.bottom) * 0.5;
            let r = dot.rect.width() * if hovered { 0.46 } else { 0.40 };

            let ell = D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: cx, y: cy },
                radiusX: r,
                radiusY: r,
            };
            if let Ok(grad) = self.create_linear_brush(
                D2D_POINT_2F { x: dot.rect.left, y: dot.rect.top },
                D2D_POINT_2F { x: dot.rect.right, y: dot.rect.bottom },
                col_a(p.primary, 0.98),
                col_a(p.secondary, 0.98),
            ) {
                self.d2d_ctx.FillEllipse(&ell, &grad);
            }
            if selected || hovered {
                let ring_col = D2D1_COLOR_F {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                    a: if selected { 0.95 } else { 0.55 },
                };
                if let Ok(rb) = self.d2d_rt.CreateSolidColorBrush(&ring_col, None) {
                    let ring = D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: cx, y: cy },
                        radiusX: r + 1.5 * s,
                        radiusY: r + 1.5 * s,
                    };
                    self.d2d_ctx.DrawEllipse(&ring, &rb, 1.2 * s, None);
                }
            }
        }
    }

    pub fn hide_floating_layers(&mut self) {
        unsafe {
            if let Some(ref mut toast) = self.toast {
                if toast.visible {
                    let _ = ShowWindow(toast.hwnd, SW_HIDE);
                    toast.visible = false;
                }
            }
            if let Some(ref mut lyr) = self.lyrics_overlay {
                if lyr.visible {
                    let _ = ShowWindow(lyr.hwnd, SW_HIDE);
                    lyr.visible = false;
                }
            }
            if let Some(ref mut menu) = self.context_menu {
                if menu.visible {
                    let _ = ShowWindow(menu.hwnd, SW_HIDE);
                    menu.visible = false;
                }
            }
        }
    }

    pub fn render_context_menu(&mut self, ms: &MenuRenderState<'_>) {
        unsafe {
            if self.context_menu.is_none() {
                return;
            }
            if !ms.open {
                if let Some(ref mut menu) = self.context_menu {
                    if menu.visible {
                        let _ = ShowWindow(menu.hwnd, SW_HIDE);
                        menu.visible = false;
                    }
                }
                return;
            }

            let s = ms.dpi_scale.max(1.0);
            let win_w = ms.layout.width.ceil() as u32;
            let win_h = ms.layout.height.ceil() as u32;
            let mut overlay = self.context_menu.take().unwrap();
            self.ensure_overlay_size(&mut overlay, win_w, win_h);

            if let Some(ref bmp) = overlay.bitmap {
                self.d2d_ctx.SetTarget(bmp);
                self.d2d_ctx.BeginDraw();
                self.d2d_ctx.Clear(Some(&D2D1_COLOR_F {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.0,
                }));

                let e = ease_out_cubic(ms.open_anim_t.clamp(0.0, 1.0));
                let slide_y = 6.0 * s * (1.0 - e);
                let pr = RectF::new(
                    ms.layout.panel_rect.left,
                    ms.layout.panel_rect.top + slide_y,
                    ms.layout.panel_rect.right,
                    ms.layout.panel_rect.bottom + slide_y,
                );
                let panel_rr = D2D1_ROUNDED_RECT {
                    rect: to_d2d_rect(pr),
                    radiusX: 10.0 * s,
                    radiusY: 10.0 * s,
                };

                // Soft solid outer drop rim (no glass transparency on body)
                let shadow_rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: pr.left - 1.5 * s,
                        top: pr.top - 1.0 * s,
                        right: pr.right + 1.5 * s,
                        bottom: pr.bottom + 2.0 * s,
                    },
                    radiusX: 11.5 * s,
                    radiusY: 11.5 * s,
                };
                if let Ok(sb) = self.d2d_rt.CreateSolidColorBrush(
                    &D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.42 },
                    None,
                ) {
                    self.d2d_ctx.FillRoundedRectangle(&shadow_rr, &sb);
                }

                // 100% Solid Opaque Panel Surface matching LumenBar optical palette
                let panel_bg = if ms.is_light_theme {
                    D2D1_COLOR_F { r: 0.965, g: 0.972, b: 0.988, a: 1.0 }
                } else {
                    D2D1_COLOR_F { r: 0.078, g: 0.086, b: 0.125, a: 1.0 }
                };
                if let Ok(bg_b) = self.d2d_rt.CreateSolidColorBrush(&panel_bg, None) {
                    self.d2d_ctx.FillRoundedRectangle(&panel_rr, &bg_b);
                }

                // Outer optical gradient rim matching main window
                if let Ok(rim_grad) = self.create_linear_brush(
                    D2D_POINT_2F { x: pr.left, y: pr.top },
                    D2D_POINT_2F { x: pr.right, y: pr.bottom },
                    col_a(ms.palette.primary, 0.88),
                    col_a(lerp_rgb(ms.palette.highlight, ms.palette.secondary, 0.4), 0.88),
                ) {
                    self.d2d_ctx.DrawRoundedRectangle(&panel_rr, &rim_grad, 1.3 * s, None);
                }

                // Header emblem + title
                let hr = RectF::new(
                    ms.layout.header_rect.left,
                    ms.layout.header_rect.top + slide_y,
                    ms.layout.header_rect.right,
                    ms.layout.header_rect.bottom + slide_y,
                );
                let emblem_sz = 16.0 * s;
                let em_y = hr.top + (hr.height() - emblem_sz) * 0.5;
                let emblem_rect = D2D_RECT_F {
                    left: hr.left,
                    top: em_y,
                    right: hr.left + emblem_sz,
                    bottom: em_y + emblem_sz,
                };
                if let Some(ref icon_bmp) = self.app_icon_bmp {
                    self.d2d_ctx.DrawBitmap(
                        icon_bmp,
                        Some(&emblem_rect),
                        1.0,
                        D2D1_INTERPOLATION_MODE_LINEAR,
                        None,
                        None,
                    );
                } else {
                    let emblem_rr = D2D1_ROUNDED_RECT {
                        rect: emblem_rect,
                        radiusX: 3.5 * s,
                        radiusY: 3.5 * s,
                    };
                    if let Ok(eg) = self.create_linear_brush(
                        D2D_POINT_2F { x: emblem_rr.rect.left, y: emblem_rr.rect.top },
                        D2D_POINT_2F { x: emblem_rr.rect.right, y: emblem_rr.rect.bottom },
                        col_a(ms.palette.primary, 1.0),
                        col_a(ms.palette.secondary, 1.0),
                    ) {
                        self.d2d_ctx.FillRoundedRectangle(&emblem_rr, &eg);
                    }
                }

                let title_col = if ms.is_light_theme {
                    D2D1_COLOR_F { r: 0.08, g: 0.09, b: 0.13, a: 1.0 }
                } else {
                    D2D1_COLOR_F { r: 0.96, g: 0.97, b: 1.0, a: 1.0 }
                };
                if let Ok(tb) = self.d2d_rt.CreateSolidColorBrush(&title_col, None) {
                    let title_txt = tr(ms.lang, "LumenBar · 光学控制", "LumenBar · Optical Control");
                    let title_w: Vec<u16> = title_txt.encode_utf16().collect();
                    let tr = D2D_RECT_F {
                        left: hr.left + emblem_sz + 7.0 * s,
                        top: hr.top,
                        right: hr.right,
                        bottom: hr.bottom,
                    };
                    self.d2d_ctx.DrawText(
                        &title_w,
                        &self.menu_title_fmt,
                        &tr,
                        &tb,
                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                        DWRITE_MEASURING_MODE_NATURAL,
                    );
                }

                // Section headers
                let sec_col = if ms.is_light_theme {
                    D2D1_COLOR_F { r: 0.40, g: 0.44, b: 0.52, a: 1.0 }
                } else {
                    D2D1_COLOR_F { r: 0.60, g: 0.64, b: 0.75, a: 1.0 }
                };
                if let Ok(sb) = self.d2d_rt.CreateSolidColorBrush(&sec_col, None) {
                    for sec in &ms.layout.sections {
                        let wide: Vec<u16> = sec.text.encode_utf16().collect();
                        let sr = D2D_RECT_F {
                            left: sec.rect.left,
                            top: sec.rect.top + slide_y,
                            right: sec.rect.right,
                            bottom: sec.rect.bottom + slide_y,
                        };
                        self.d2d_ctx.DrawText(
                            &wide,
                            &self.micro_fmt,
                            &sr,
                            &sb,
                            D2D1_DRAW_TEXT_OPTIONS_CLIP,
                            DWRITE_MEASURING_MODE_NATURAL,
                        );
                    }
                    let sens_lbl_txt = tr(ms.lang, "灵敏度", "Gain");
                    let sens_w: Vec<u16> = sens_lbl_txt.encode_utf16().collect();
                    let sr = D2D_RECT_F {
                        left: ms.layout.sensitivity_label_rect.left,
                        top: ms.layout.sensitivity_label_rect.top + slide_y,
                        right: ms.layout.sensitivity_label_rect.right,
                        bottom: ms.layout.sensitivity_label_rect.bottom + slide_y,
                    };
                    self.d2d_ctx.DrawText(
                        &sens_w,
                        &self.menu_row_fmt,
                        &sr,
                        &sb,
                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                        DWRITE_MEASURING_MODE_NATURAL,
                    );

                    let off_lbl: Vec<u16> =
                        tr(ms.lang, "时间轴偏移", "Timing Offset").encode_utf16().collect();
                    let or = D2D_RECT_F {
                        left: ms.layout.offset_label_rect.left,
                        top: ms.layout.offset_label_rect.top + slide_y,
                        right: ms.layout.offset_label_rect.right,
                        bottom: ms.layout.offset_label_rect.bottom + slide_y,
                    };
                    self.d2d_ctx.DrawText(
                        &off_lbl,
                        &self.menu_row_fmt,
                        &or,
                        &sb,
                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                        DWRITE_MEASURING_MODE_NATURAL,
                    );
                    let pct = (ms.cfg.custom_bg_opacity * 100.0).round() as i32;
                    let bg_lbl_txt = if ms.lang == ResolvedLang::Zh {
                        format!("背景浓度 {pct}%")
                    } else {
                        format!("Opacity {pct}%")
                    };
                    let bg_lbl: Vec<u16> = bg_lbl_txt.encode_utf16().collect();
                    let br = D2D_RECT_F {
                        left: ms.layout.bg_opacity_label_rect.left,
                        top: ms.layout.bg_opacity_label_rect.top + slide_y,
                        right: ms.layout.bg_opacity_label_rect.right,
                        bottom: ms.layout.bg_opacity_label_rect.bottom + slide_y,
                    };
                    self.d2d_ctx.DrawText(
                        &bg_lbl,
                        &self.menu_row_fmt,
                        &br,
                        &sb,
                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                        DWRITE_MEASURING_MODE_NATURAL,
                    );
                }

                // Crisp solid dividers
                let div_col = if ms.is_light_theme {
                    D2D1_COLOR_F { r: 0.85, g: 0.87, b: 0.91, a: 1.0 }
                } else {
                    D2D1_COLOR_F { r: 0.16, g: 0.18, b: 0.25, a: 1.0 }
                };
                if let Ok(db) = self.d2d_rt.CreateSolidColorBrush(&div_col, None) {
                    for &dy in &ms.layout.dividers {
                        self.d2d_ctx.DrawLine(
                            D2D_POINT_2F { x: pr.left + 12.0 * s, y: dy + slide_y },
                            D2D_POINT_2F { x: pr.right - 12.0 * s, y: dy + slide_y },
                            &db,
                            1.0 * s,
                            None,
                        );
                    }
                }

                // Render all interactive chips & rows (100% opaque surfaces)
                for chip in &ms.layout.chips {
                    let cr = RectF::new(
                        chip.rect.left,
                        chip.rect.top + slide_y,
                        chip.rect.right,
                        chip.rect.bottom + slide_y,
                    );
                    let is_hovered = ms.hovered == Some(chip.hit);
                    let is_selected = match chip.hit {
                        MenuHit::Mode(m) => ms.cfg.layout_mode == m,
                        MenuHit::Style(st) => ms.cfg.spectrum_enabled && ms.cfg.optical_style == st,
                        MenuHit::ToggleSpectrum => ms.cfg.spectrum_enabled,
                        MenuHit::ToggleMirror => ms.cfg.spectrum_mirror,
                        MenuHit::ToggleWindowPulse => ms.cfg.window_pulse,
                        MenuHit::Theme(th) => ms.cfg.color_theme == th,
                        MenuHit::Lyrics(lm) => ms.cfg.lyrics_mode == lm,
                        MenuHit::ToggleTranslation => ms.cfg.show_lyric_translation,
                        MenuHit::BgOff => !ms.cfg.custom_bg_enabled,
                        MenuHit::BgSample => ms.cfg.custom_bg_enabled && ms.cfg.custom_bg_path.is_empty(),
                        MenuHit::BgPickFile => ms.cfg.custom_bg_enabled && !ms.cfg.custom_bg_path.is_empty(),
                        MenuHit::Dock(d) => ms.cfg.dock_alignment == d,
                        MenuHit::ToggleHideFullscreen => ms.cfg.hide_in_fullscreen,
                        MenuHit::ToggleDrawer => ms.cfg.inline_drawer_open,
                        MenuHit::ToggleAutoStart => ms.cfg.auto_start,
                        MenuHit::CheckUpdate => ms.update_available_ver.is_some(),
                        _ => false,
                    };
                    let is_row = false;
                    let is_exit = matches!(chip.hit, MenuHit::Exit);

                    let chip_rr = D2D1_ROUNDED_RECT {
                        rect: to_d2d_rect(cr),
                        radiusX: 6.0 * s,
                        radiusY: 6.0 * s,
                    };

                    let fill_col = if is_exit {
                        if is_hovered {
                            if ms.is_light_theme {
                                D2D1_COLOR_F { r: 0.96, g: 0.85, b: 0.86, a: 1.0 }
                            } else {
                                D2D1_COLOR_F { r: 0.28, g: 0.11, b: 0.14, a: 1.0 }
                            }
                        } else if ms.is_light_theme {
                            D2D1_COLOR_F { r: 0.94, g: 0.95, b: 0.97, a: 1.0 }
                        } else {
                            D2D1_COLOR_F { r: 0.115, g: 0.125, b: 0.175, a: 1.0 }
                        }
                    } else if is_selected && !is_row {
                        if ms.is_light_theme {
                            D2D1_COLOR_F {
                                r: 0.86 + ms.palette.primary.r * 0.10,
                                g: 0.88 + ms.palette.primary.g * 0.10,
                                b: 0.92 + ms.palette.primary.b * 0.08,
                                a: 1.0,
                            }
                        } else {
                            D2D1_COLOR_F {
                                r: 0.12 + ms.palette.primary.r * 0.18,
                                g: 0.13 + ms.palette.primary.g * 0.18,
                                b: 0.18 + ms.palette.primary.b * 0.20,
                                a: 1.0,
                            }
                        }
                    } else if is_hovered {
                        if ms.is_light_theme {
                            D2D1_COLOR_F { r: 0.88, g: 0.90, b: 0.94, a: 1.0 }
                        } else {
                            D2D1_COLOR_F { r: 0.17, g: 0.19, b: 0.26, a: 1.0 }
                        }
                    } else if is_row {
                        if ms.is_light_theme {
                            D2D1_COLOR_F { r: 0.935, g: 0.945, b: 0.968, a: 1.0 }
                        } else {
                            D2D1_COLOR_F { r: 0.105, g: 0.115, b: 0.165, a: 1.0 }
                        }
                    } else if ms.is_light_theme {
                        D2D1_COLOR_F { r: 0.91, g: 0.925, b: 0.955, a: 1.0 }
                    } else {
                        D2D1_COLOR_F { r: 0.125, g: 0.138, b: 0.195, a: 1.0 }
                    };

                    if let Ok(fb) = self.d2d_rt.CreateSolidColorBrush(&fill_col, None) {
                        self.d2d_ctx.FillRoundedRectangle(&chip_rr, &fb);
                    }

                    if is_selected && !is_row {
                        if let Ok(grad) = self.create_linear_brush(
                            D2D_POINT_2F { x: cr.left, y: cr.top },
                            D2D_POINT_2F { x: cr.right, y: cr.bottom },
                            col_a(ms.palette.primary, 0.95),
                            col_a(ms.palette.highlight, 0.95),
                        ) {
                            self.d2d_ctx.DrawRoundedRectangle(&chip_rr, &grad, 1.15 * s, None);
                        }
                    } else {
                        let border_col = if is_hovered {
                            col_a(ms.palette.highlight, 0.55)
                        } else if ms.is_light_theme {
                            D2D1_COLOR_F { r: 0.82, g: 0.85, b: 0.90, a: 1.0 }
                        } else {
                            D2D1_COLOR_F { r: 0.19, g: 0.21, b: 0.29, a: 1.0 }
                        };
                        if let Ok(bb) = self.d2d_rt.CreateSolidColorBrush(&border_col, None) {
                            self.d2d_ctx.DrawRoundedRectangle(&chip_rr, &bb, 0.85 * s, None);
                        }
                    }

                    let text_col = if is_exit && is_hovered {
                        if ms.is_light_theme {
                            D2D1_COLOR_F { r: 0.78, g: 0.15, b: 0.20, a: 1.0 }
                        } else {
                            D2D1_COLOR_F { r: 1.0, g: 0.52, b: 0.56, a: 1.0 }
                        }
                    } else if is_selected {
                        if ms.is_light_theme {
                            D2D1_COLOR_F { r: 0.06, g: 0.07, b: 0.10, a: 1.0 }
                        } else {
                            D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 }
                        }
                    } else if ms.is_light_theme {
                        D2D1_COLOR_F { r: 0.16, g: 0.18, b: 0.24, a: 1.0 }
                    } else {
                        D2D1_COLOR_F { r: 0.86, g: 0.89, b: 0.95, a: 1.0 }
                    };

                    if let MenuHit::Theme(theme) = chip.hit {
                        // Draw solid optical swatch dot on left of theme chip
                        let tp = OpticalPalette::preset(theme, ms.album_palette, ms.is_light_theme);
                        let dot_r = 4.5 * s;
                        let dot_cx = cr.left + 12.0 * s;
                        let dot_cy = (cr.top + cr.bottom) * 0.5;
                        let ell = D2D1_ELLIPSE {
                            point: D2D_POINT_2F { x: dot_cx, y: dot_cy },
                            radiusX: dot_r,
                            radiusY: dot_r,
                        };
                        if let Ok(dg) = self.create_linear_brush(
                            D2D_POINT_2F { x: dot_cx - dot_r, y: dot_cy - dot_r },
                            D2D_POINT_2F { x: dot_cx + dot_r, y: dot_cy + dot_r },
                            col_a(tp.primary, 1.0),
                            col_a(tp.secondary, 1.0),
                        ) {
                            self.d2d_ctx.FillEllipse(&ell, &dg);
                        }
                        if let Ok(tb) = self.d2d_rt.CreateSolidColorBrush(&text_col, None) {
                            let wide: Vec<u16> = chip.label.encode_utf16().collect();
                            let tr = D2D_RECT_F {
                                left: cr.left + 20.0 * s,
                                top: cr.top,
                                right: cr.right - 4.0 * s,
                                bottom: cr.bottom,
                            };
                            self.d2d_ctx.DrawText(
                                &wide,
                                &self.menu_item_fmt,
                                &tr,
                                &tb,
                                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                                DWRITE_MEASURING_MODE_NATURAL,
                            );
                        }
                    } else if is_row {
                        let has_checkbox = matches!(
                            chip.hit,
                            MenuHit::ToggleTranslation
                                | MenuHit::ToggleHideFullscreen
                                | MenuHit::ToggleDrawer
                                | MenuHit::ToggleAutoStart
                        );
                        let mut text_left = cr.left + 10.0 * s;
                        if has_checkbox {
                            let box_sz = 12.0 * s;
                            let bx = cr.left + 9.0 * s;
                            let by = cr.top + (cr.height() - box_sz) * 0.5;
                            let box_rr = D2D1_ROUNDED_RECT {
                                rect: D2D_RECT_F {
                                    left: bx,
                                    top: by,
                                    right: bx + box_sz,
                                    bottom: by + box_sz,
                                },
                                radiusX: 3.0 * s,
                                radiusY: 3.0 * s,
                            };
                            if is_selected {
                                if let Ok(cb) = self.d2d_rt.CreateSolidColorBrush(&col_a(ms.palette.primary, 1.0), None) {
                                    self.d2d_ctx.FillRoundedRectangle(&box_rr, &cb);
                                }
                                if let Ok(wb) = self.d2d_rt.CreateSolidColorBrush(
                                    &D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 },
                                    None,
                                ) {
                                    self.d2d_ctx.DrawLine(
                                        D2D_POINT_2F { x: bx + 2.6 * s, y: by + 6.2 * s },
                                        D2D_POINT_2F { x: bx + 5.0 * s, y: by + 8.8 * s },
                                        &wb,
                                        1.6 * s,
                                        Some(&self.round_stroke),
                                    );
                                    self.d2d_ctx.DrawLine(
                                        D2D_POINT_2F { x: bx + 5.0 * s, y: by + 8.8 * s },
                                        D2D_POINT_2F { x: bx + 9.4 * s, y: by + 3.4 * s },
                                        &wb,
                                        1.6 * s,
                                        Some(&self.round_stroke),
                                    );
                                }
                            } else {
                                let box_rim = if ms.is_light_theme {
                                    D2D1_COLOR_F { r: 0.65, g: 0.68, b: 0.75, a: 1.0 }
                                } else {
                                    D2D1_COLOR_F { r: 0.38, g: 0.42, b: 0.52, a: 1.0 }
                                };
                                if let Ok(cb) = self.d2d_rt.CreateSolidColorBrush(&box_rim, None) {
                                    self.d2d_ctx.DrawRoundedRectangle(&box_rr, &cb, 1.1 * s, None);
                                }
                            }
                            text_left = bx + box_sz + 8.0 * s;
                        }

                        if let Ok(tb) = self.d2d_rt.CreateSolidColorBrush(&text_col, None) {
                            let wide: Vec<u16> = chip.label.encode_utf16().collect();
                            let tr = D2D_RECT_F {
                                left: text_left,
                                top: cr.top,
                                right: cr.right - 8.0 * s,
                                bottom: cr.bottom,
                            };
                            self.d2d_ctx.DrawText(
                                &wide,
                                &self.menu_row_fmt,
                                &tr,
                                &tb,
                                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                                DWRITE_MEASURING_MODE_NATURAL,
                            );
                        }
                    } else {
                        let dyn_label: String;
                        let label_str = match chip.hit {
                            MenuHit::LyricOffsetReset => {
                                dyn_label = format!("{:+.1}s", ms.cfg.lyrics_offset_ms as f32 / 1000.0);
                                dyn_label.as_str()
                            }
                            MenuHit::SensitivityReset => {
                                dyn_label = format!("{:.1}x", ms.cfg.spectrum_sensitivity);
                                dyn_label.as_str()
                            }
                            MenuHit::CycleMonitor => {
                                dyn_label = format!(
                                    "{} {}/{}",
                                    tr(ms.lang, "屏幕", "Display"),
                                    ms.active_monitor_idx + 1,
                                    ms.monitor_count.max(1)
                                );
                                dyn_label.as_str()
                            }
                            MenuHit::CycleLanguage => ms.cfg.ui_language.chip_label(ms.lang),
                            MenuHit::CheckUpdate => {
                                if let Some(ver) = ms.update_available_ver {
                                    dyn_label = format!("{} {ver}", tr(ms.lang, "更新", "New"));
                                    dyn_label.as_str()
                                } else {
                                    chip.label
                                }
                            }
                            _ => chip.label,
                        };
                        if let Ok(tb) = self.d2d_rt.CreateSolidColorBrush(&text_col, None) {
                            let wide: Vec<u16> = label_str.encode_utf16().collect();
                            self.d2d_ctx.DrawText(
                                &wide,
                                &self.menu_item_fmt,
                                &to_d2d_rect(cr),
                                &tb,
                                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                                DWRITE_MEASURING_MODE_NATURAL,
                            );
                        }
                    }
                }

                let _ = self.d2d_ctx.EndDraw(None, None);
                let _ = overlay.swap_chain.Present(0, DXGI_PRESENT(0));
            }

            if let Some(ref main_bmp) = self.target_bitmap {
                self.d2d_ctx.SetTarget(main_bmp);
            }

            let was_visible = overlay.visible;
            let flags = if !was_visible {
                SWP_SHOWWINDOW
            } else {
                SWP_NOACTIVATE
            };
            let _ = SetWindowPos(
                overlay.hwnd,
                HWND_TOPMOST,
                ms.origin.0,
                ms.origin.1,
                win_w as i32,
                win_h as i32,
                flags,
            );
            if !was_visible && ms.set_foreground {
                let _ = SetForegroundWindow(overlay.hwnd);
            }
            overlay.visible = true;
            self.context_menu = Some(overlay);
        }
    }

    unsafe fn ensure_overlay_size(&self, overlay: &mut ToastOverlay, w: u32, h: u32) {
        if w != overlay.width || h != overlay.height || overlay.bitmap.is_none() {
            self.d2d_ctx.SetTarget(None);
            overlay.bitmap = None;
            if overlay
                .swap_chain
                .ResizeBuffers(2, w, h, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SWAP_CHAIN_FLAG(0))
                .is_ok()
            {
                overlay.width = w;
                overlay.height = h;
                if let Ok(surface) = overlay.swap_chain.GetBuffer::<IDXGISurface>(0) {
                    let props = D2D1_BITMAP_PROPERTIES1 {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                        },
                        dpiX: 96.0,
                        dpiY: 96.0,
                        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                        ..Default::default()
                    };
                    overlay.bitmap = self
                        .d2d_ctx
                        .CreateBitmapFromDxgiSurface(&surface, Some(&props))
                        .ok();
                    let _ = self.dcomp_device.Commit();
                }
            }
        }
    }

    unsafe fn render_floating_toast(
        &mut self,
        state: &RenderState<'_>,
        palette: &OpticalPalette,
        s: f32,
    ) -> i32 {
        let Some(ref mut toast) = self.toast else {
            return 0;
        };
        let Some(msg) = state.status_toast else {
            if toast.visible {
                let _ = ShowWindow(toast.hwnd, SW_HIDE);
                toast.visible = false;
            }
            return 0;
        };
        let alpha = state.toast_alpha.clamp(0.0, 1.0);
        if alpha <= 0.02 {
            if toast.visible {
                let _ = ShowWindow(toast.hwnd, SW_HIDE);
                toast.visible = false;
            }
            return 0;
        }

        let wide: Vec<u16> = msg.encode_utf16().collect();
        let text_w = if let Ok(tl) = self
            .dwrite_factory
            .CreateTextLayout(&wide, &self.toast_fmt, 400.0 * s, 32.0 * s)
        {
            let mut m = Default::default();
            if tl.GetMetrics(&mut m).is_ok() {
                m.width
            } else {
                90.0 * s
            }
        } else {
            90.0 * s
        };

        let toast_w = (text_w + 26.0 * s).clamp(74.0 * s, 260.0 * s).ceil() as u32;
        let toast_h = (26.0 * s).ceil() as u32;

        let mut overlay = self.toast.take().unwrap();
        self.ensure_overlay_size(&mut overlay, toast_w, toast_h);

        if let Some(ref bmp) = overlay.bitmap {
            self.d2d_ctx.SetTarget(bmp);
            self.d2d_ctx.BeginDraw();
            self.d2d_ctx.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));

            let pad = 1.5 * s;
            let rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: pad,
                    top: pad,
                    right: toast_w as f32 - pad,
                    bottom: toast_h as f32 - pad,
                },
                radiusX: (toast_h as f32 - pad * 2.0) * 0.5,
                radiusY: (toast_h as f32 - pad * 2.0) * 0.5,
            };

            let bg = if state.is_light_theme {
                D2D1_COLOR_F { r: 0.96, g: 0.97, b: 1.0, a: 0.92 * alpha }
            } else {
                D2D1_COLOR_F { r: 0.08, g: 0.10, b: 0.15, a: 0.88 * alpha }
            };
            if let Ok(b) = self.d2d_rt.CreateSolidColorBrush(&bg, None) {
                self.d2d_ctx.FillRoundedRectangle(&rr, &b);
            }
            if let Ok(rim) = self
                .d2d_rt
                .CreateSolidColorBrush(&col_a(palette.highlight, 0.72 * alpha), None)
            {
                self.d2d_ctx.DrawRoundedRectangle(&rr, &rim, 1.0 * s, None);
            }
            let fg = if state.is_light_theme {
                D2D1_COLOR_F { r: 0.09, g: 0.11, b: 0.15, a: 0.98 * alpha }
            } else {
                D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.98 * alpha }
            };
            if let Ok(tb) = self.d2d_rt.CreateSolidColorBrush(&fg, None) {
                self.d2d_ctx.DrawText(
                    &wide,
                    &self.toast_fmt,
                    &rr.rect,
                    &tb,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    DWRITE_MEASURING_MODE_NATURAL,
                );
            }

            let _ = self.d2d_ctx.EndDraw(None, None);
            let _ = overlay.swap_chain.Present(0, DXGI_PRESENT(0));
        }

        if let Some(ref main_bmp) = self.target_bitmap {
            self.d2d_ctx.SetTarget(main_bmp);
        }

        let (mx, my, mw, _) = state.main_win_rect;
        let (mon_l, mon_r) = state.monitor_bounds;
        let tx = (mx + (mw - toast_w as i32) / 2)
            .clamp(mon_l + 6, (mon_r - toast_w as i32 - 6).max(mon_l + 6));
        let ty = (my - toast_h as i32 - (6.0 * s).round() as i32).max(0);

        let flags = SWP_NOACTIVATE | if !overlay.visible { SWP_SHOWWINDOW } else { SET_WINDOW_POS_FLAGS(0) };
        let _ = SetWindowPos(overlay.hwnd, HWND_TOPMOST, tx, ty, toast_w as i32, toast_h as i32, flags);
        overlay.visible = true;
        self.toast = Some(overlay);
        toast_h as i32 + (6.0 * s).round() as i32
    }

    unsafe fn render_floating_lyrics(
        &mut self,
        state: &RenderState<'_>,
        palette: &OpticalPalette,
        toast_offset_y: i32,
        s: f32,
    ) {
        if self.lyrics_overlay.is_none() {
            return;
        }
        let lyr = if state.lyrics_mode == LyricsMode::FloatingAbove {
            state.lyric_frame
        } else {
            None
        };
        let Some(lyr) = lyr else {
            if let Some(ref mut lo) = self.lyrics_overlay {
                if lo.visible {
                    let _ = ShowWindow(lo.hwnd, SW_HIDE);
                    lo.visible = false;
                }
            }
            return;
        };

        let cur_combined = format_single_line_lyric(
            &lyr.current_text,
            lyr.current_trans.as_deref(),
            state.show_lyric_translation,
        );
        let prev_combined = lyr.prev_text.as_deref().map(|pt| {
            format_single_line_lyric(pt, lyr.prev_trans.as_deref(), state.show_lyric_translation)
        });

        let (mon_l, mon_r) = state.monitor_bounds;
        let max_win_w = ((mon_r - mon_l).max(640) as f32 * 0.74).clamp(240.0 * s, 880.0 * s);

        let cur_w = self.measure_lyric_width(&cur_combined, s);
        let prev_w = prev_combined
            .as_deref()
            .map(|p| self.measure_lyric_width(p, s))
            .unwrap_or(0.0);

        let win_w = (cur_w.max(prev_w) + 28.0 * s)
            .clamp(140.0 * s, max_win_w)
            .ceil() as u32;
        let win_h = (30.0 * s).ceil() as u32;

        let mut overlay = self.lyrics_overlay.take().unwrap();
        self.ensure_overlay_size(&mut overlay, win_w, win_h);

        if let Some(ref bmp) = overlay.bitmap {
            self.d2d_ctx.SetTarget(bmp);
            self.d2d_ctx.BeginDraw();
            self.d2d_ctx.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));

            let full_clip = D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: win_w as f32,
                bottom: win_h as f32,
            };
            self.d2d_ctx
                .PushAxisAlignedClip(&full_clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

            let anim_t = lyr.anim_t.clamp(0.0, 1.0);
            let slide_dist = 13.0 * s;

            // Outgoing lyric: slides upward and fades out smoothly
            if anim_t < 1.0 {
                if let Some(ref prev_line) = prev_combined {
                    let out_alpha = (1.0 - anim_t * 1.25).clamp(0.0, 1.0);
                    let out_dy = -slide_dist * ease_out_cubic(anim_t);
                    if out_alpha > 0.01 {
                        let prev_orig_len = lyr.prev_text.as_deref().map(|t| t.trim().len()).unwrap_or(0);
                        self.draw_single_floating_line(
                            prev_line,
                            prev_orig_len,
                            1.0,
                            out_dy,
                            out_alpha,
                            win_w as f32,
                            win_h as f32,
                            palette,
                            state.is_light_theme,
                            s,
                        );
                    }
                }
            }

            // Incoming / active lyric: pops upward from below with subtle spring ease
            let in_alpha = if anim_t < 1.0 {
                (anim_t * 1.45).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let in_dy = if anim_t < 1.0 {
                slide_dist * (1.0 - ease_out_back(anim_t))
            } else {
                0.0
            };
            self.draw_single_floating_line(
                &cur_combined,
                lyr.current_text.trim().len(),
                lyr.karaoke_progress,
                in_dy,
                in_alpha,
                win_w as f32,
                win_h as f32,
                palette,
                state.is_light_theme,
                s,
            );

            self.d2d_ctx.PopAxisAlignedClip();
            let _ = self.d2d_ctx.EndDraw(None, None);
            let _ = overlay.swap_chain.Present(0, DXGI_PRESENT(0));
        }

        if let Some(ref main_bmp) = self.target_bitmap {
            self.d2d_ctx.SetTarget(main_bmp);
        }

        let (mx, my, mw, _) = state.main_win_rect;
        let lx = (mx + (mw - win_w as i32) / 2)
            .clamp(mon_l + 6, (mon_r - win_w as i32 - 6).max(mon_l + 6));
        let ly = (my - win_h as i32 - (6.0 * s).round() as i32 - toast_offset_y).max(0);

        let flags = SWP_NOACTIVATE | if !overlay.visible { SWP_SHOWWINDOW } else { SET_WINDOW_POS_FLAGS(0) };
        let _ = SetWindowPos(overlay.hwnd, HWND_TOPMOST, lx, ly, win_w as i32, win_h as i32, flags);
        overlay.visible = true;
        self.lyrics_overlay = Some(overlay);
    }

    unsafe fn measure_lyric_width(&self, text: &str, s: f32) -> f32 {
        let wide: Vec<u16> = text.encode_utf16().collect();
        if wide.is_empty() {
            return 0.0;
        }
        if let Ok(tl) = self.dwrite_factory.CreateTextLayout(
            &wide,
            &self.lyric_main_fmt,
            4000.0 * s,
            26.0 * s,
        ) {
            let mut m = Default::default();
            if tl.GetMetrics(&mut m).is_ok() {
                return m.width;
            }
        }
        160.0 * s
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_single_floating_line(
        &self,
        text: &str,
        orig_byte_len: usize,
        karaoke_progress: f32,
        offset_y: f32,
        alpha: f32,
        win_w: f32,
        win_h: f32,
        palette: &OpticalPalette,
        is_light_theme: bool,
        s: f32,
    ) {
        let wide: Vec<u16> = text.encode_utf16().collect();
        if wide.is_empty() {
            return;
        }
        let text_w = self.measure_lyric_width(text, s);
        let orig_slice = text.get(..orig_byte_len.min(text.len())).unwrap_or(text);
        let orig_w = self.measure_lyric_width(orig_slice, s).min(text_w);
        let box_rect = RectF::new(8.0 * s, 2.0 * s, (win_w - 8.0 * s).max(16.0 * s), (win_h - 2.0 * s).max(16.0 * s));

        let shadow_col = D2D1_COLOR_F {
            r: 0.02,
            g: 0.02,
            b: 0.04,
            a: 0.78 * alpha,
        };
        let unsung_col = if is_light_theme {
            D2D1_COLOR_F { r: 0.16, g: 0.18, b: 0.24, a: 0.72 * alpha }
        } else {
            D2D1_COLOR_F { r: 0.92, g: 0.94, b: 0.98, a: 0.65 * alpha }
        };
        let sung_col = if is_light_theme {
            col_a(palette.primary, alpha)
        } else {
            D2D1_COLOR_F {
                r: (palette.highlight.r * 0.55 + 0.45).min(1.0),
                g: (palette.highlight.g * 0.55 + 0.45).min(1.0),
                b: (palette.highlight.b * 0.55 + 0.45).min(1.0),
                a: alpha,
            }
        };

        // If longer than max floating width, scroll in sync with karaoke playback position
        if text_w > box_rect.width() + 2.0 * s {
            if let Ok(layout) = self.dwrite_factory.CreateTextLayout(
                &wide,
                &self.lyric_main_fmt,
                10_000.0,
                box_rect.height().max(8.0),
            ) {
                let _ = layout.SetTextAlignment(
                    windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT_LEADING,
                );
                let mut m = Default::default();
                let measured_w = if layout.GetMetrics(&mut m).is_ok() {
                    m.width.max(text_w)
                } else {
                    text_w
                };
                let offset_x = compute_lyric_follow_scroll_x(
                    measured_w,
                    orig_w,
                    box_rect.width(),
                    karaoke_progress,
                    s,
                );
                let draw_x = box_rect.left + offset_x;
                let draw_y = box_rect.top + offset_y;

                self.d2d_ctx.PushAxisAlignedClip(
                    &to_d2d_rect(box_rect),
                    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                );
                if let Ok(sb) = self.d2d_rt.CreateSolidColorBrush(&shadow_col, None) {
                    for (dx, dy) in [(-0.9, 0.8), (0.9, 0.8), (0.0, 1.2)] {
                        self.d2d_ctx.DrawTextLayout(
                            D2D_POINT_2F {
                                x: draw_x + dx * s,
                                y: draw_y + dy * s,
                            },
                            &layout,
                            &sb,
                            D2D1_DRAW_TEXT_OPTIONS_CLIP,
                        );
                    }
                }
                if let Ok(ub) = self.d2d_rt.CreateSolidColorBrush(&unsung_col, None) {
                    self.d2d_ctx.DrawTextLayout(
                        D2D_POINT_2F { x: draw_x, y: draw_y },
                        &layout,
                        &ub,
                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    );
                }
                let sweep_right = (draw_x + orig_w * karaoke_progress.clamp(0.0, 1.0))
                    .min(box_rect.right);
                if sweep_right > box_rect.left + 0.5 {
                    let sweep_clip = D2D_RECT_F {
                        left: box_rect.left,
                        top: box_rect.top,
                        right: sweep_right,
                        bottom: box_rect.bottom,
                    };
                    self.d2d_ctx
                        .PushAxisAlignedClip(&sweep_clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                    if let Ok(hb) = self.d2d_rt.CreateSolidColorBrush(&sung_col, None) {
                        self.d2d_ctx.DrawTextLayout(
                            D2D_POINT_2F { x: draw_x, y: draw_y },
                            &layout,
                            &hb,
                            D2D1_DRAW_TEXT_OPTIONS_CLIP,
                        );
                    }
                    self.d2d_ctx.PopAxisAlignedClip();
                }
                self.d2d_ctx.PopAxisAlignedClip();
            }
            return;
        }

        let r = D2D_RECT_F {
            left: box_rect.left,
            top: box_rect.top + offset_y,
            right: box_rect.right,
            bottom: box_rect.bottom + offset_y,
        };

        // Soft optical shadow for contrast on any wallpaper
        if let Ok(sb) = self.d2d_rt.CreateSolidColorBrush(&shadow_col, None) {
            for (dx, dy) in [(-0.9, 0.8), (0.9, 0.8), (0.0, 1.2)] {
                let sr = D2D_RECT_F {
                    left: r.left + dx * s,
                    top: r.top + dy * s,
                    right: r.right + dx * s,
                    bottom: r.bottom + dy * s,
                };
                self.d2d_ctx.DrawText(
                    &wide,
                    &self.lyric_main_fmt,
                    &sr,
                    &sb,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    DWRITE_MEASURING_MODE_NATURAL,
                );
            }
        }

        // Pass 1: Unsung translucent single-line lyric
        if let Ok(ub) = self.d2d_rt.CreateSolidColorBrush(&unsung_col, None) {
            self.d2d_ctx.DrawText(
                &wide,
                &self.lyric_main_fmt,
                &r,
                &ub,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }

        // Pass 2: Word-by-word karaoke optical sweep across the original lyric portion
        let text_left = ((win_w - text_w) * 0.5).max(r.left);
        let sweep_right = (text_left + orig_w * karaoke_progress.clamp(0.0, 1.0)).min(r.right);
        if sweep_right > text_left + 1.0 {
            let sweep_clip = D2D_RECT_F {
                left: text_left,
                top: r.top,
                right: sweep_right,
                bottom: r.bottom,
            };
            self.d2d_ctx
                .PushAxisAlignedClip(&sweep_clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            if let Ok(hb) = self.d2d_rt.CreateSolidColorBrush(&sung_col, None) {
                self.d2d_ctx.DrawText(
                    &wide,
                    &self.lyric_main_fmt,
                    &r,
                    &hb,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    DWRITE_MEASURING_MODE_NATURAL,
                );
            }
            self.d2d_ctx.PopAxisAlignedClip();
        }
    }

    unsafe fn upload_bitmap(&self, bmp: &IconBitmap) -> Option<ID2D1Bitmap1> {
        if bmp.width == 0 || bmp.height == 0 {
            return None;
        }
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
            ..Default::default()
        };
        self.d2d_ctx
            .CreateBitmap(
                D2D_SIZE_U {
                    width: bmp.width,
                    height: bmp.height,
                },
                Some(bmp.pixels.as_ptr() as *const _),
                bmp.width * 4,
                &props,
            )
            .ok()
    }

    unsafe fn create_linear_brush(
        &self,
        start: D2D_POINT_2F,
        end: D2D_POINT_2F,
        c0: D2D1_COLOR_F,
        c1: D2D1_COLOR_F,
    ) -> Result<ID2D1LinearGradientBrush> {
        let stops = [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: c0,
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: c1,
            },
        ];
        let stop_col = self.d2d_rt.CreateGradientStopCollection(
            &stops,
            D2D1_GAMMA_2_2,
            D2D1_EXTEND_MODE_CLAMP,
        )?;
        let props = windows::Win32::Graphics::Direct2D::D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
            startPoint: start,
            endPoint: end,
        };
        self.d2d_rt
            .CreateLinearGradientBrush(&props, None, &stop_col)
    }
}

#[derive(Clone, Copy)]
enum TransportGlyph {
    Prev,
    Play,
    Pause,
    Next,
}

#[derive(Clone, Copy)]
enum MicroGlyph {
    Prism(bool),
    Mode,
    Drawer(usize),
    Collapse,
}

fn col_a(c: RgbColor, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: c.r,
        g: c.g,
        b: c.b,
        a: a.clamp(0.0, 1.0),
    }
}

fn lerp_rgb(a: RgbColor, b: RgbColor, t: f32) -> RgbColor {
    let t = t.clamp(0.0, 1.0);
    RgbColor::new(
        a.r + (b.r - a.r) * t,
        a.g + (b.g - a.g) * t,
        a.b + (b.b - a.b) * t,
    )
}

fn to_d2d_rect(r: RectF) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

unsafe fn create_d3d_device() -> Result<ID3D11Device> {
    let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
    let levels = [
        D3D_FEATURE_LEVEL_11_1,
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_0,
    ];
    let mut device: Option<ID3D11Device> = None;
    let hr = D3D11CreateDevice(
        None,
        D3D_DRIVER_TYPE_HARDWARE,
        None,
        flags,
        Some(&levels),
        D3D11_SDK_VERSION,
        Some(&mut device),
        None,
        None,
    );
    if hr.is_ok() {
        if let Some(d) = device {
            return Ok(d);
        }
    }
    let mut warp_device: Option<ID3D11Device> = None;
    D3D11CreateDevice(
        None,
        D3D_DRIVER_TYPE_WARP,
        None,
        flags,
        Some(&levels),
        D3D11_SDK_VERSION,
        Some(&mut warp_device),
        None,
        None,
    )?;
    Ok(warp_device.unwrap())
}

unsafe fn create_text_format(
    factory: &IDWriteFactory,
    size: f32,
    weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
) -> Result<IDWriteTextFormat> {
    let fmt = factory.CreateTextFormat(
        w!("Microsoft YaHei UI"),
        None,
        weight,
        DWRITE_FONT_STYLE_NORMAL,
        DWRITE_FONT_STRETCH_NORMAL,
        size,
        w!("zh-CN"),
    )?;
    fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
    fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
    Ok(fmt)
}

unsafe fn create_centered_badge_format(
    factory: &IDWriteFactory,
    size: f32,
) -> Result<IDWriteTextFormat> {
    let fmt = factory.CreateTextFormat(
        w!("Segoe UI"),
        None,
        DWRITE_FONT_WEIGHT_SEMI_BOLD,
        DWRITE_FONT_STYLE_NORMAL,
        DWRITE_FONT_STRETCH_NORMAL,
        size,
        w!("en-US"),
    )?;
    fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
    fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
    fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
    Ok(fmt)
}

unsafe fn build_triangle(
    factory: &ID2D1Factory1,
    p0: D2D_POINT_2F,
    p1: D2D_POINT_2F,
    p2: D2D_POINT_2F,
) -> Result<ID2D1PathGeometry> {
    let geom = factory.CreatePathGeometry()?;
    let sink = geom.Open()?;
    sink.BeginFigure(p0, D2D1_FIGURE_BEGIN_FILLED);
    sink.AddLines(&[p1, p2]);
    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
    sink.Close()?;
    Ok(geom.into())
}

unsafe fn build_open_spline(
    factory: &ID2D1Factory1,
    pts: &[D2D_POINT_2F],
) -> Result<ID2D1PathGeometry> {
    let geom = factory.CreatePathGeometry()?;
    let sink = geom.Open()?;
    if pts.len() >= 2 {
        sink.BeginFigure(pts[0], D2D1_FIGURE_BEGIN_HOLLOW);
        add_smooth_segments(&sink, pts);
        sink.EndFigure(D2D1_FIGURE_END_OPEN);
    }
    sink.Close()?;
    Ok(geom.into())
}

unsafe fn build_symmetric_wave_geometry(
    factory: &ID2D1Factory1,
    upper: &[D2D_POINT_2F],
    lower: &[D2D_POINT_2F],
) -> Result<ID2D1PathGeometry> {
    let geom = factory.CreatePathGeometry()?;
    let sink = geom.Open()?;
    if upper.len() >= 2 && lower.len() == upper.len() {
        sink.BeginFigure(upper[0], D2D1_FIGURE_BEGIN_FILLED);
        add_smooth_segments(&sink, upper);
        let rev_lower: Vec<D2D_POINT_2F> = lower.iter().copied().rev().collect();
        sink.AddLine(rev_lower[0]);
        add_smooth_segments(&sink, &rev_lower);
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
    }
    sink.Close()?;
    Ok(geom.into())
}

unsafe fn add_smooth_segments(
    sink: &windows::Win32::Graphics::Direct2D::ID2D1GeometrySink,
    pts: &[D2D_POINT_2F],
) {
    for i in 0..pts.len().saturating_sub(1) {
        let p0 = pts[i];
        let p1 = pts[i + 1];
        let mid_x = (p0.x + p1.x) * 0.5;
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: D2D_POINT_2F { x: mid_x, y: p0.y },
            point2: D2D_POINT_2F { x: mid_x, y: p1.y },
            point3: p1,
        });
    }
}

impl Drop for OpticalRenderer {
    fn drop(&mut self) {
        if let Some(toast) = self.toast.take() {
            unsafe {
                let _ = DestroyWindow(toast.hwnd);
            }
        }
        if let Some(lyr) = self.lyrics_overlay.take() {
            unsafe {
                let _ = DestroyWindow(lyr.hwnd);
            }
        }
        if let Some(menu) = self.context_menu.take() {
            unsafe {
                let _ = DestroyWindow(menu.hwnd);
            }
        }
    }
}

unsafe extern "system" fn toast_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

#[allow(clippy::too_many_arguments)]
unsafe fn create_floating_overlay(
    dxgi_factory: &IDXGIFactory2,
    dxgi_device: &IDXGIDevice,
    dcomp_device: &IDCompositionDevice,
    d2d_ctx: &ID2D1DeviceContext,
    cls: windows::core::PCWSTR,
    title: windows::core::PCWSTR,
    wnd_proc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
    ex_style: WINDOW_EX_STYLE,
    init_w: u32,
    init_h: u32,
) -> Result<ToastOverlay> {
    let hinstance = GetModuleHandleW(None).unwrap_or_default();
    let wc = WNDCLASSW {
        lpfnWndProc: Some(wnd_proc),
        hInstance: hinstance.into(),
        hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
        hbrBackground: HBRUSH::default(),
        lpszClassName: cls,
        ..Default::default()
    };
    RegisterClassW(&wc);

    let hwnd = CreateWindowExW(
        ex_style,
        cls,
        title,
        WS_POPUP,
        0,
        0,
        init_w as i32,
        init_h as i32,
        None,
        None,
        hinstance,
        None,
    )?;

    let sc_desc = DXGI_SWAP_CHAIN_DESC1 {
        Width: init_w,
        Height: init_h,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        Stereo: false.into(),
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 2,
        Scaling: DXGI_SCALING_STRETCH,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
        AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
        Flags: 0,
    };
    let swap_chain = dxgi_factory.CreateSwapChainForComposition(dxgi_device, &sc_desc, None)?;
    let dcomp_target = dcomp_device.CreateTargetForHwnd(hwnd, true)?;
    let dcomp_visual = dcomp_device.CreateVisual()?;
    dcomp_visual.SetContent(&swap_chain)?;
    dcomp_target.SetRoot(&dcomp_visual)?;
    dcomp_device.Commit()?;

    let surface: IDXGISurface = swap_chain.GetBuffer(0)?;
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
        ..Default::default()
    };
    let bitmap = d2d_ctx.CreateBitmapFromDxgiSurface(&surface, Some(&props)).ok();

    Ok(ToastOverlay {
        hwnd,
        width: init_w,
        height: init_h,
        swap_chain,
        bitmap,
        _dcomp_target: dcomp_target,
        _dcomp_visual: dcomp_visual,
        visible: false,
    })
}

const APP_ICON_PNG: &[u8] = include_bytes!("../../assets/lumen-bar.png");
const DEFAULT_BG_JPG: &[u8] = include_bytes!("../../assets/default-bg.jpg");

pub fn compute_cover_src_rect(img_w: f32, img_h: f32, dst_w: f32, dst_h: f32) -> D2D_RECT_F {
    let iw = img_w.max(1.0);
    let ih = img_h.max(1.0);
    let dw = dst_w.max(1.0);
    let dh = dst_h.max(1.0);
    let img_aspect = iw / ih;
    let dst_aspect = dw / dh;

    if dst_aspect >= img_aspect {
        let crop_h = (iw / dst_aspect).min(ih);
        let focus_y = if img_aspect < 2.2 { 0.38 } else { 0.50 };
        let top = ((ih - crop_h) * focus_y).clamp(0.0, (ih - crop_h).max(0.0));
        D2D_RECT_F {
            left: 0.0,
            top,
            right: iw,
            bottom: top + crop_h,
        }
    } else {
        let crop_w = (ih * dst_aspect).min(iw);
        let left = ((iw - crop_w) * 0.5).clamp(0.0, (iw - crop_w).max(0.0));
        D2D_RECT_F {
            left,
            top: 0.0,
            right: left + crop_w,
            bottom: ih,
        }
    }
}

#[cfg(test)]
pub fn compute_border_progress_endpoint(
    rect: RectF,
    radius: f32,
    progress: f32,
) -> (f32, f32) {
    let w = rect.width().max(2.0);
    let h = rect.height().max(2.0);
    let rad = radius.clamp(1.0, (w * 0.5).min(h * 0.5) - 0.5);
    let top_len = (w - 2.0 * rad).max(0.0);
    let side_len = (h - 2.0 * rad).max(0.0);
    let arc_len = 0.5 * PI * rad;
    let total = 2.0 * top_len + 2.0 * side_len + 4.0 * arc_len;
    let mut rem = progress.clamp(0.0, 1.0) * total;

    if rem <= top_len {
        return (rect.left + rad + rem, rect.top);
    }
    rem -= top_len;

    if rem <= arc_len {
        let ang = -PI * 0.5 + (rem / arc_len) * (PI * 0.5);
        let cx = rect.right - rad;
        let cy = rect.top + rad;
        return (cx + rad * ang.cos(), cy + rad * ang.sin());
    }
    rem -= arc_len;

    if rem <= side_len {
        return (rect.right, rect.top + rad + rem);
    }
    rem -= side_len;

    if rem <= arc_len {
        let ang = (rem / arc_len) * (PI * 0.5);
        let cx = rect.right - rad;
        let cy = rect.bottom - rad;
        return (cx + rad * ang.cos(), cy + rad * ang.sin());
    }
    rem -= arc_len;

    if rem <= top_len {
        return (rect.right - rad - rem, rect.bottom);
    }
    rem -= top_len;

    if rem <= arc_len {
        let ang = PI * 0.5 + (rem / arc_len) * (PI * 0.5);
        let cx = rect.left + rad;
        let cy = rect.bottom - rad;
        return (cx + rad * ang.cos(), cy + rad * ang.sin());
    }
    rem -= arc_len;

    if rem <= side_len {
        return (rect.left, rect.bottom - rad - rem);
    }
    rem -= side_len;

    let frac = (rem / arc_len).clamp(0.0, 1.0);
    let ang = PI + frac * (PI * 0.5);
    let cx = rect.left + rad;
    let cy = rect.top + rad;
    (cx + rad * ang.cos(), cy + rad * ang.sin())
}

unsafe fn build_border_progress_geometry(
    factory: &ID2D1Factory1,
    rect: RectF,
    radius: f32,
    progress: f32,
) -> Result<(ID2D1PathGeometry, D2D_POINT_2F)> {
    let w = rect.width().max(2.0);
    let h = rect.height().max(2.0);
    let rad = radius.clamp(1.0, (w * 0.5).min(h * 0.5) - 0.5);
    let top_len = (w - 2.0 * rad).max(0.0);
    let side_len = (h - 2.0 * rad).max(0.0);
    let arc_len = 0.5 * PI * rad;
    let total = 2.0 * top_len + 2.0 * side_len + 4.0 * arc_len;
    let mut rem = progress.clamp(0.0, 1.0) * total;

    let geom = factory.CreatePathGeometry()?;
    let sink = geom.Open()?;
    let start = D2D_POINT_2F {
        x: rect.left + rad,
        y: rect.top,
    };
    sink.BeginFigure(start, D2D1_FIGURE_BEGIN_HOLLOW);
    let last_pt;

    let push_arc = |pt: D2D_POINT_2F| {
        sink.AddArc(&D2D1_ARC_SEGMENT {
            point: pt,
            size: D2D_SIZE_F {
                width: rad,
                height: rad,
            },
            rotationAngle: 0.0,
            sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
            arcSize: D2D1_ARC_SIZE_SMALL,
        });
    };

    // 1. Top edge
    if rem <= top_len {
        last_pt = D2D_POINT_2F {
            x: rect.left + rad + rem,
            y: rect.top,
        };
        sink.AddLine(last_pt);
    } else {
        rem -= top_len;
        sink.AddLine(D2D_POINT_2F {
            x: rect.right - rad,
            y: rect.top,
        });

        // 2. Top-right arc
        if rem <= arc_len {
            let ang = -PI * 0.5 + (rem / arc_len) * (PI * 0.5);
            last_pt = D2D_POINT_2F {
                x: (rect.right - rad) + rad * ang.cos(),
                y: (rect.top + rad) + rad * ang.sin(),
            };
            push_arc(last_pt);
        } else {
            rem -= arc_len;
            push_arc(D2D_POINT_2F {
                x: rect.right,
                y: rect.top + rad,
            });

            // 3. Right edge
            if rem <= side_len {
                last_pt = D2D_POINT_2F {
                    x: rect.right,
                    y: rect.top + rad + rem,
                };
                sink.AddLine(last_pt);
            } else {
                rem -= side_len;
                sink.AddLine(D2D_POINT_2F {
                    x: rect.right,
                    y: rect.bottom - rad,
                });

                // 4. Bottom-right arc
                if rem <= arc_len {
                    let ang = (rem / arc_len) * (PI * 0.5);
                    last_pt = D2D_POINT_2F {
                        x: (rect.right - rad) + rad * ang.cos(),
                        y: (rect.bottom - rad) + rad * ang.sin(),
                    };
                    push_arc(last_pt);
                } else {
                    rem -= arc_len;
                    push_arc(D2D_POINT_2F {
                        x: rect.right - rad,
                        y: rect.bottom,
                    });

                    // 5. Bottom edge
                    if rem <= top_len {
                        last_pt = D2D_POINT_2F {
                            x: rect.right - rad - rem,
                            y: rect.bottom,
                        };
                        sink.AddLine(last_pt);
                    } else {
                        rem -= top_len;
                        sink.AddLine(D2D_POINT_2F {
                            x: rect.left + rad,
                            y: rect.bottom,
                        });

                        // 6. Bottom-left arc
                        if rem <= arc_len {
                            let ang = PI * 0.5 + (rem / arc_len) * (PI * 0.5);
                            last_pt = D2D_POINT_2F {
                                x: (rect.left + rad) + rad * ang.cos(),
                                y: (rect.bottom - rad) + rad * ang.sin(),
                            };
                            push_arc(last_pt);
                        } else {
                            rem -= arc_len;
                            push_arc(D2D_POINT_2F {
                                x: rect.left,
                                y: rect.bottom - rad,
                            });

                            // 7. Left edge
                            if rem <= side_len {
                                last_pt = D2D_POINT_2F {
                                    x: rect.left,
                                    y: rect.bottom - rad - rem,
                                };
                                sink.AddLine(last_pt);
                            } else {
                                rem -= side_len;
                                sink.AddLine(D2D_POINT_2F {
                                    x: rect.left,
                                    y: rect.top + rad,
                                });

                                // 8. Top-left arc
                                let frac = (rem / arc_len).clamp(0.0, 1.0);
                                let ang = PI + frac * (PI * 0.5);
                                last_pt = D2D_POINT_2F {
                                    x: (rect.left + rad) + rad * ang.cos(),
                                    y: (rect.top + rad) + rad * ang.sin(),
                                };
                                push_arc(last_pt);
                            }
                        }
                    }
                }
            }
        }
    }

    sink.EndFigure(if progress >= 0.996 {
        D2D1_FIGURE_END_CLOSED
    } else {
        D2D1_FIGURE_END_OPEN
    });
    sink.Close()?;
    Ok((geom.into(), last_pt))
}

unsafe fn decode_image_bytes_to_bitmap(
    renderer: &OpticalRenderer,
    bytes: &[u8],
    max_width: u32,
) -> Option<ID2D1Bitmap1> {
    if bytes.is_empty() {
        return None;
    }
    let wic: IWICImagingFactory =
        CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
    let com_stream = CreateStreamOnHGlobal(HGLOBAL::default(), true).ok()?;
    let mut written = 0u32;
    if com_stream
        .Write(bytes.as_ptr() as *const _, bytes.len() as u32, Some(&mut written))
        .is_err()
        || written == 0
    {
        return None;
    }
    let _ = com_stream.Seek(0, STREAM_SEEK_SET, None);
    let decoder = wic
        .CreateDecoderFromStream(&com_stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
        .ok()?;
    let frame = decoder.GetFrame(0).ok()?;
    let mut orig_w = 0u32;
    let mut orig_h = 0u32;
    frame.GetSize(&mut orig_w, &mut orig_h).ok()?;
    if orig_w == 0 || orig_h == 0 {
        return None;
    }

    let (target_w, target_h, source): (u32, u32, IWICBitmapSource) = if orig_w > max_width && max_width > 0 {
        let scaled_h = ((orig_h as f64 * max_width as f64) / orig_w as f64)
            .round()
            .max(1.0) as u32;
        let scaler = wic.CreateBitmapScaler().ok()?;
        scaler
            .Initialize(&frame, max_width, scaled_h, WICBitmapInterpolationModeFant)
            .ok()?;
        (max_width, scaled_h, scaler.cast::<IWICBitmapSource>().ok()?)
    } else {
        (orig_w, orig_h, frame.cast::<IWICBitmapSource>().ok()?)
    };

    let converter = wic.CreateFormatConverter().ok()?;
    converter
        .Initialize(
            &source,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )
        .ok()?;
    let stride = target_w * 4;
    let mut pixels = vec![0u8; (stride * target_h) as usize];
    converter
        .CopyPixels(std::ptr::null(), stride, &mut pixels)
        .ok()?;
    renderer.upload_bitmap(&IconBitmap {
        width: target_w,
        height: target_h,
        pixels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_crop_preserves_aspect_and_bounds() {
        let src = compute_cover_src_rect(1024.0, 210.0, 420.0, 40.0);
        assert!(src.left >= 0.0 && src.right <= 1024.0);
        assert!(src.top >= 0.0 && src.bottom <= 210.0);
        let src_ratio = (src.right - src.left) / (src.bottom - src.top);
        assert!((src_ratio - (420.0 / 40.0)).abs() < 0.05);
    }

    #[test]
    fn border_progress_endpoint_traces_rounded_rect_perimeter() {
        let r = RectF::new(0.0, 0.0, 200.0, 40.0);
        let (x0, y0) = compute_border_progress_endpoint(r, 8.0, 0.0);
        assert!((x0 - 8.0).abs() < 0.1 && (y0 - 0.0).abs() < 0.1);

        let (x_mid, y_mid) = compute_border_progress_endpoint(r, 8.0, 0.5);
        assert!((x_mid - 192.0).abs() < 1.0 && (y_mid - 40.0).abs() < 0.5);

        let (x_end, y_end) = compute_border_progress_endpoint(r, 8.0, 1.0);
        assert!((x_end - 8.0).abs() < 0.5 && (y_end - 0.0).abs() < 0.5);
    }

    #[test]
    fn lyric_follow_scroll_tracks_sung_position_and_bilingual_tail() {
        // Fits comfortably inside the viewport -> no horizontal scroll
        assert_eq!(compute_lyric_follow_scroll_x(160.0, 160.0, 200.0, 0.5, 1.0), 0.0);

        // Overflowing single-language line (400px in 200px viewport => overflow 200px)
        let s0 = compute_lyric_follow_scroll_x(400.0, 400.0, 200.0, 0.2, 1.0);
        let s1 = compute_lyric_follow_scroll_x(400.0, 400.0, 200.0, 0.5, 1.0);
        let s2 = compute_lyric_follow_scroll_x(400.0, 400.0, 200.0, 0.85, 1.0);
        let s3 = compute_lyric_follow_scroll_x(400.0, 400.0, 200.0, 1.0, 1.0);
        assert_eq!(s0, 0.0);
        assert!((s1 - (-96.0)).abs() < 1e-4);
        assert!(s2 <= s1 && s2 >= -200.0);
        assert_eq!(s3, -200.0);

        // Overflowing bilingual line (orig 260px, total 500px in 200px box => overflow 300px)
        let b_mid = compute_lyric_follow_scroll_x(500.0, 260.0, 200.0, 0.5, 1.0);
        let active_x_on_screen = 260.0 * 0.5 + b_mid;
        assert!(active_x_on_screen >= 200.0 * 0.27 && active_x_on_screen <= 200.0);
        let b_end = compute_lyric_follow_scroll_x(500.0, 260.0, 200.0, 1.0, 1.0);
        assert_eq!(b_end, -300.0);
    }

    #[test]
    fn window_pulse_toggle_gates_chrome_and_artwork_beat() {
        assert_eq!(compute_window_beat_pulse(false, false, 0.9, 0.8), 0.0);
        assert_eq!(compute_artwork_bass_pulse(false, false, 0.9), 0.0);

        assert_eq!(compute_window_beat_pulse(true, true, 0.9, 0.8), 0.0);
        assert_eq!(compute_artwork_bass_pulse(true, true, 0.9), 0.0);

        let chrome = compute_window_beat_pulse(true, false, 0.75, 0.50);
        let artwork = compute_artwork_bass_pulse(true, false, 0.75);
        assert!(chrome > 0.0 && chrome <= 1.0);
        assert!((artwork - 0.75).abs() < 1e-6);
    }
}

pub fn compute_window_beat_pulse(
    enabled: bool,
    is_silent: bool,
    bass_energy: f32,
    mid_energy: f32,
) -> f32 {
    if !enabled || is_silent {
        0.0
    } else {
        (bass_energy * 0.82 + mid_energy * 0.18)
            .clamp(0.0, 1.0)
            .powf(1.1)
    }
}

pub fn compute_artwork_bass_pulse(enabled: bool, is_silent: bool, bass_energy: f32) -> f32 {
    if !enabled || is_silent {
        0.0
    } else {
        bass_energy.clamp(0.0, 1.0)
    }
}

pub fn compute_lyric_follow_scroll_x(
    total_w: f32,
    orig_w: f32,
    box_w: f32,
    karaoke_progress: f32,
    dpi_scale: f32,
) -> f32 {
    let overflow = total_w - box_w;
    if overflow <= 4.0 * dpi_scale.max(0.5) || box_w <= 1.0 {
        return 0.0;
    }

    let p = karaoke_progress.clamp(0.0, 1.0);
    let eff_orig_w = orig_w.clamp(1.0, total_w);
    let sung_x = eff_orig_w * p;

    // Anchor currently sung original character around 52% of the visible box so upcoming words stay ahead
    let orig_follow = (sung_x - box_w * 0.52).max(0.0);

    // When a bilingual translation extends further right, glide toward the tail while keeping sung_x visible
    let target = if total_w > eff_orig_w + 4.0 * dpi_scale.max(0.5) {
        let full_follow = (total_w * p - box_w * 0.52).max(0.0);
        let base_cap = (sung_x - box_w * 0.28).max(0.0);
        let safe_cap = if p < 0.88 {
            base_cap
        } else {
            let tail_t = ((p - 0.88) / 0.12).clamp(0.0, 1.0);
            base_cap + (overflow - base_cap) * tail_t
        };
        orig_follow.max(full_follow.min(safe_cap))
    } else {
        orig_follow
    };

    -target.clamp(0.0, overflow)
}

// Keep unused imports suppressed cleanly if needed
#[allow(dead_code)]
fn _unused_radial(_: Option<ID2D1RadialGradientBrush>) {}
