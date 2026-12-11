use crate::i18n::{tr, ResolvedLang, UiLanguage};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ,
};

const RUN_KEY_PATH: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const AUTOSTART_VALUE_NAME: &str = "LumenBar";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum LayoutMode {
    #[default]
    Standard,
    OpticalFocus,
    Compact,
}

impl LayoutMode {
    #[allow(dead_code)]
    pub fn next(self) -> Self {
        match self {
            Self::Standard => Self::OpticalFocus,
            Self::OpticalFocus => Self::Compact,
            Self::Compact => Self::Standard,
        }
    }

    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        self.label_i18n(ResolvedLang::Zh)
    }

    pub fn label_i18n(self, lang: ResolvedLang) -> &'static str {
        match self {
            Self::Standard => tr(lang, "标准平铺", "Standard"),
            Self::OpticalFocus => tr(lang, "光学主角", "Optical"),
            Self::Compact => tr(lang, "极简紧凑", "Compact"),
        }
    }

    #[allow(dead_code)]
    pub fn short_label(self) -> &'static str {
        match self {
            Self::Standard => "标准",
            Self::OpticalFocus => "光学",
            Self::Compact => "紧凑",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum OpticalStyle {
    #[default]
    PrismBars,
    AuroraWave,
    OpticalFilaments,
    StardustMatrix,
    LiquidGlassWave,
    PulseLine,
}

impl OpticalStyle {
    #[allow(dead_code)]
    pub fn next(self) -> Self {
        match self {
            Self::PrismBars => Self::AuroraWave,
            Self::AuroraWave => Self::OpticalFilaments,
            Self::OpticalFilaments => Self::StardustMatrix,
            Self::StardustMatrix => Self::LiquidGlassWave,
            Self::LiquidGlassWave => Self::PulseLine,
            Self::PulseLine => Self::PrismBars,
        }
    }

    #[allow(dead_code)]
    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        self.label_i18n(ResolvedLang::Zh)
    }

    pub fn label_i18n(self, lang: ResolvedLang) -> &'static str {
        match self {
            Self::PrismBars => tr(lang, "棱镜光柱", "Prism"),
            Self::AuroraWave => tr(lang, "极光双波", "Aurora"),
            Self::OpticalFilaments => tr(lang, "光子丝弦", "Filaments"),
            Self::StardustMatrix => tr(lang, "星尘光阵", "Stardust"),
            Self::LiquidGlassWave => tr(lang, "液态玻璃", "Liquid"),
            Self::PulseLine => tr(lang, "星轨脉冲", "Pulse"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ColorTheme {
    #[default]
    AutoAlbum,
    StarlightGold,
    AuroraPrism,
    AmberGlass,
}

impl ColorTheme {
    #[allow(dead_code)]
    pub fn next(self) -> Self {
        match self {
            Self::AutoAlbum => Self::StarlightGold,
            Self::StarlightGold => Self::AuroraPrism,
            Self::AuroraPrism => Self::AmberGlass,
            Self::AmberGlass => Self::AutoAlbum,
        }
    }

    #[allow(dead_code)]
    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        self.label_i18n(ResolvedLang::Zh)
    }

    pub fn label_i18n(self, lang: ResolvedLang) -> &'static str {
        match self {
            Self::AutoAlbum => tr(lang, "封面动态取色", "Auto Album"),
            Self::StarlightGold => tr(lang, "星夜流金", "Starlight Gold"),
            Self::AuroraPrism => tr(lang, "极光棱镜", "Aurora Prism"),
            Self::AmberGlass => tr(lang, "琥珀暖光", "Amber Glass"),
        }
    }

    #[allow(dead_code)]
    pub fn short_label(self) -> &'static str {
        match self {
            Self::AutoAlbum => "自动",
            Self::StarlightGold => "星金",
            Self::AuroraPrism => "极光",
            Self::AmberGlass => "琥珀",
        }
    }

    pub fn all() -> [ColorTheme; 4] {
        [
            ColorTheme::AutoAlbum,
            ColorTheme::StarlightGold,
            ColorTheme::AuroraPrism,
            ColorTheme::AmberGlass,
        ]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum LyricsMode {
    Off,
    #[default]
    InlineSubtitle,
    FloatingAbove,
}

impl LyricsMode {
    #[allow(dead_code)]
    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::InlineSubtitle,
            Self::InlineSubtitle => Self::FloatingAbove,
            Self::FloatingAbove => Self::Off,
        }
    }

    #[allow(dead_code)]
    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        self.label_i18n(ResolvedLang::Zh)
    }

    pub fn label_i18n(self, lang: ResolvedLang) -> &'static str {
        match self {
            Self::Off => tr(lang, "不显示歌词", "Lyrics Off"),
            Self::InlineSubtitle => tr(lang, "任务栏内歌词", "Inline Lyrics"),
            Self::FloatingAbove => tr(lang, "上方悬浮歌词", "Floating Lyrics"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum DockAlignment {
    #[default]
    Auto,
    LeftBlank,
    RightBlank,
}

impl DockAlignment {
    #[allow(dead_code)]
    pub fn next(self) -> Self {
        match self {
            Self::Auto => Self::LeftBlank,
            Self::LeftBlank => Self::RightBlank,
            Self::RightBlank => Self::Auto,
        }
    }

    pub fn label_i18n(self, lang: ResolvedLang) -> &'static str {
        match self {
            Self::Auto => tr(lang, "自动停靠", "Dock Auto"),
            Self::LeftBlank => tr(lang, "左侧空白", "Dock Left"),
            Self::RightBlank => tr(lang, "右侧空白", "Dock Right"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub layout_mode: LayoutMode,
    pub optical_style: OpticalStyle,
    pub color_theme: ColorTheme,
    pub lyrics_mode: LyricsMode,
    pub show_lyric_translation: bool,
    pub lyrics_offset_ms: i32,
    pub custom_bg_enabled: bool,
    pub custom_bg_path: String,
    pub custom_bg_opacity: f32,
    pub spectrum_enabled: bool,
    pub spectrum_sensitivity: f32,
    pub spectrum_mirror: bool,
    pub window_pulse: bool,
    pub dock_alignment: DockAlignment,
    pub target_monitor: usize,
    pub ui_language: UiLanguage,
    pub inline_drawer_open: bool,
    pub horizontal_offset: i32,
    pub auto_start: bool,
    pub hide_in_fullscreen: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            layout_mode: LayoutMode::Standard,
            optical_style: OpticalStyle::PrismBars,
            color_theme: ColorTheme::AutoAlbum,
            lyrics_mode: LyricsMode::InlineSubtitle,
            show_lyric_translation: true,
            lyrics_offset_ms: 0,
            custom_bg_enabled: true,
            custom_bg_path: String::new(),
            custom_bg_opacity: 0.75,
            spectrum_enabled: true,
            spectrum_sensitivity: 1.0,
            spectrum_mirror: true,
            window_pulse: true,
            dock_alignment: DockAlignment::Auto,
            target_monitor: 0,
            ui_language: UiLanguage::Auto,
            inline_drawer_open: false,
            horizontal_offset: 0,
            auto_start: false,
            hide_in_fullscreen: true,
        }
    }
}

impl AppConfig {
    pub fn config_path() -> PathBuf {
        if let Ok(appdata) = std::env::var("APPDATA") {
            let dir = PathBuf::from(appdata).join("LumenBar");
            return dir.join("config.json");
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(parent) = exe.parent() {
                return parent.join("lumen-bar-config.json");
            }
        }
        PathBuf::from("lumen-bar-config.json")
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(mut cfg) = serde_json::from_str::<AppConfig>(&raw) {
                cfg.custom_bg_opacity = cfg.custom_bg_opacity.clamp(0.20, 0.95);
                cfg.spectrum_sensitivity = cfg.spectrum_sensitivity.clamp(0.50, 1.80);
                cfg.auto_start = is_autostart_enabled();
                return cfg;
            }
        }
        let mut cfg = Self::default();
        cfg.auto_start = is_autostart_enabled();
        cfg
    }

    pub fn save(&self) {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(&path, json);
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn is_autostart_enabled() -> bool {
    unsafe {
        let subkey = to_wide_null(RUN_KEY_PATH);
        let value_name = to_wide_null(AUTOSTART_VALUE_NAME);
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        )
        .is_err()
        {
            return false;
        }
        let mut data_type = windows::Win32::System::Registry::REG_VALUE_TYPE(0);
        let mut size = 0u32;
        let res = RegQueryValueExW(
            hkey,
            PCWSTR(value_name.as_ptr()),
            None,
            Some(&mut data_type),
            None,
            Some(&mut size),
        );
        let _ = RegCloseKey(hkey);
        res.is_ok() && size > 0
    }
}

pub fn set_autostart(enabled: bool) -> bool {
    unsafe {
        let subkey = to_wide_null(RUN_KEY_PATH);
        let value_name = to_wide_null(AUTOSTART_VALUE_NAME);
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_WRITE,
            &mut hkey,
        )
        .is_err()
        {
            return false;
        }
        let ok = if enabled {
            if let Ok(exe) = std::env::current_exe() {
                let quoted = format!("\"{}\"", exe.to_string_lossy());
                let wide = to_wide_null(&quoted);
                let byte_len = (wide.len() * 2) as u32;
                let ptr = wide.as_ptr() as *const u8;
                let slice = std::slice::from_raw_parts(ptr, byte_len as usize);
                RegSetValueExW(hkey, PCWSTR(value_name.as_ptr()), 0, REG_SZ, Some(slice)).is_ok()
            } else {
                false
            }
        } else {
            let res = RegDeleteValueW(hkey, PCWSTR(value_name.as_ptr()));
            // Succeeds if deleted or already absent
            let _ = PWSTR::null();
            res.is_ok() || res.0 == 2
        };
        let _ = RegCloseKey(hkey);
        ok
    }
}
