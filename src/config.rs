use crate::i18n::{tr, ResolvedLang, UiLanguage};
use serde::{Deserialize, Deserializer, Serialize};
use std::fs;
use std::path::PathBuf;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ,
};

const RUN_KEY_PATH: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const AUTOSTART_VALUE_NAME: &str = "LumenBar";

pub const SPECTRUM_MIN_FREQ_DEFAULT_HZ: f32 = 30.0;
pub const SPECTRUM_MAX_FREQ_DEFAULT_HZ: f32 = 16_000.0;
pub const SPECTRUM_MIN_FREQ_LIMITS_HZ: (f32, f32) = (30.0, 1_000.0);
pub const SPECTRUM_MAX_FREQ_LIMITS_HZ: (f32, f32) = (2_000.0, 16_000.0);
pub const SPECTRUM_MIN_FREQ_STEP_HZ: f32 = 10.0;
pub const SPECTRUM_MAX_FREQ_STEP_HZ: f32 = 500.0;

/// Clamp and snap the lower analysis edge to the supported 10 Hz grid.
pub fn clamp_spectrum_min_freq(hz: f32) -> f32 {
    let v = if hz.is_finite() {
        hz
    } else {
        SPECTRUM_MIN_FREQ_DEFAULT_HZ
    };
    ((v.clamp(
        SPECTRUM_MIN_FREQ_LIMITS_HZ.0,
        SPECTRUM_MIN_FREQ_LIMITS_HZ.1,
    )) / SPECTRUM_MIN_FREQ_STEP_HZ)
        .round()
        * SPECTRUM_MIN_FREQ_STEP_HZ
}

/// Clamp and snap the upper analysis edge to the supported 500 Hz grid.
pub fn clamp_spectrum_max_freq(hz: f32) -> f32 {
    let v = if hz.is_finite() {
        hz
    } else {
        SPECTRUM_MAX_FREQ_DEFAULT_HZ
    };
    ((v.clamp(
        SPECTRUM_MAX_FREQ_LIMITS_HZ.0,
        SPECTRUM_MAX_FREQ_LIMITS_HZ.1,
    )) / SPECTRUM_MAX_FREQ_STEP_HZ)
        .round()
        * SPECTRUM_MAX_FREQ_STEP_HZ
}

/// Returns a valid `(min_hz, max_hz)` pair; defaults to 30 Hz–16 kHz on non-finite input.
pub fn normalize_spectrum_freq_bounds(min_hz: f32, max_hz: f32) -> (f32, f32) {
    let min = clamp_spectrum_min_freq(min_hz);
    let mut max = clamp_spectrum_max_freq(max_hz);
    if max < min + 500.0 {
        max = (min + 500.0).min(SPECTRUM_MAX_FREQ_LIMITS_HZ.1);
    }
    (min, max)
}

// ---------------------------------------------------------------------------
// v3 「孤峰山脉」 DSP architecture: Linear / Power / Punch
// ---------------------------------------------------------------------------

/// The three owner-approved lone-peak mapping algorithms:
/// `Linear` (fixed default EQ linear mountains), `Power` (default: shared P90
/// reference + floor/gamma lone-peak expansion), `Punch` (Power plus per-band
/// fast/slow envelope transient layer).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SpectrumAlgorithm {
    Linear,
    #[default]
    Power,
    Punch,
}

impl SpectrumAlgorithm {
    pub fn from_raw(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "linear" => Self::Linear,
            "punch" => Self::Punch,
            _ => Self::Power,
        }
    }

    #[allow(dead_code)]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Linear => "linear",
            Self::Power => "power",
            Self::Punch => "punch",
        }
    }

    pub fn code(self) -> u32 {
        match self {
            Self::Linear => 0,
            Self::Power => 1,
            Self::Punch => 2,
        }
    }

    pub fn from_code(code: u32) -> Self {
        match code {
            0 => Self::Linear,
            2 => Self::Punch,
            _ => Self::Power,
        }
    }

    #[allow(dead_code)]
    pub fn next(self) -> Self {
        match self {
            Self::Linear => Self::Power,
            Self::Power => Self::Punch,
            Self::Punch => Self::Linear,
        }
    }

    pub fn chip_label(self) -> &'static str {
        match self {
            Self::Linear => "Linear",
            Self::Power => "Power",
            Self::Punch => "Punch",
        }
    }

    pub fn label_i18n(self, lang: ResolvedLang) -> &'static str {
        match self {
            Self::Linear => tr(lang, "线性山脉 (Linear)", "Linear Mountains"),
            Self::Power => tr(lang, "幂次孤峰 (Power)", "Power Peaks"),
            Self::Punch => tr(lang, "瞬态爆发 (Punch)", "Punch Peaks"),
        }
    }
}

fn deserialize_spectrum_algorithm<'de, D>(deserializer: D) -> Result<SpectrumAlgorithm, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<String>::deserialize(deserializer)?;
    Ok(SpectrumAlgorithm::from_raw(raw.as_deref().unwrap_or("")))
}

pub const SPECTRUM_GAMMA_MIN: f32 = 0.6;
pub const SPECTRUM_GAMMA_MAX: f32 = 3.2;
pub const SPECTRUM_GAMMA_DEFAULT: f32 = 1.85;
pub const SPECTRUM_FLOOR_MIN: f32 = 0.0;
pub const SPECTRUM_FLOOR_MAX: f32 = 0.30;
pub const SPECTRUM_FLOOR_DEFAULT: f32 = 0.08;
pub const SPECTRUM_TILT_MIN: f32 = -3.0;
pub const SPECTRUM_TILT_MAX: f32 = 4.0;
pub const SPECTRUM_TILT_DEFAULT: f32 = 0.0;
pub const SPECTRUM_BASS_BOOST_MIN: f32 = 0.0;
pub const SPECTRUM_BASS_BOOST_MAX: f32 = 14.0;
pub const SPECTRUM_BASS_BOOST_DEFAULT: f32 = 7.0;
pub const SPECTRUM_RELEASE_MIN_MS: f32 = 30.0;
pub const SPECTRUM_RELEASE_MAX_MS: f32 = 220.0;
pub const SPECTRUM_RELEASE_DEFAULT_MS: f32 = 75.0;
pub const SPECTRUM_GAIN_MIN: f32 = 0.6;
pub const SPECTRUM_GAIN_MAX: f32 = 2.4;
pub const SPECTRUM_GAIN_DEFAULT: f32 = 1.25;

#[inline]
fn bounded_or_default(value: f32, default: f32, lo: f32, hi: f32) -> f32 {
    if value.is_finite() {
        value.clamp(lo, hi)
    } else {
        default
    }
}

/// Resolved v3 DSP mapping parameters (sanitized before entering the audio thread).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpectrumParams {
    pub algorithm: SpectrumAlgorithm,
    pub gamma: f32,
    pub floor: f32,
    pub tilt: f32,
    pub bass_boost: f32,
    pub release_ms: f32,
    pub gain: f32,
    pub smooth3tap: bool,
}

impl Default for SpectrumParams {
    fn default() -> Self {
        Self {
            algorithm: SpectrumAlgorithm::Power,
            gamma: SPECTRUM_GAMMA_DEFAULT,
            floor: SPECTRUM_FLOOR_DEFAULT,
            tilt: SPECTRUM_TILT_DEFAULT,
            bass_boost: SPECTRUM_BASS_BOOST_DEFAULT,
            release_ms: SPECTRUM_RELEASE_DEFAULT_MS,
            gain: SPECTRUM_GAIN_DEFAULT,
            smooth3tap: false,
        }
    }
}

impl SpectrumParams {
    /// Clamp every parameter into its supported range; non-finite numbers fall back to defaults.
    pub fn sanitize(mut self) -> Self {
        self.gamma = bounded_or_default(
            self.gamma,
            SPECTRUM_GAMMA_DEFAULT,
            SPECTRUM_GAMMA_MIN,
            SPECTRUM_GAMMA_MAX,
        );
        self.floor = bounded_or_default(
            self.floor,
            SPECTRUM_FLOOR_DEFAULT,
            SPECTRUM_FLOOR_MIN,
            SPECTRUM_FLOOR_MAX,
        );
        self.tilt = bounded_or_default(
            self.tilt,
            SPECTRUM_TILT_DEFAULT,
            SPECTRUM_TILT_MIN,
            SPECTRUM_TILT_MAX,
        );
        self.bass_boost = bounded_or_default(
            self.bass_boost,
            SPECTRUM_BASS_BOOST_DEFAULT,
            SPECTRUM_BASS_BOOST_MIN,
            SPECTRUM_BASS_BOOST_MAX,
        );
        self.release_ms = bounded_or_default(
            self.release_ms,
            SPECTRUM_RELEASE_DEFAULT_MS,
            SPECTRUM_RELEASE_MIN_MS,
            SPECTRUM_RELEASE_MAX_MS,
        );
        self.gain = bounded_or_default(
            self.gain,
            SPECTRUM_GAIN_DEFAULT,
            SPECTRUM_GAIN_MIN,
            SPECTRUM_GAIN_MAX,
        );
        self
    }
}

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
    SilkRibbons,
    StardustStream,
    ResonanceCore,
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
            Self::PulseLine => Self::SilkRibbons,
            Self::SilkRibbons => Self::StardustStream,
            Self::StardustStream => Self::ResonanceCore,
            Self::ResonanceCore => Self::PrismBars,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::PrismBars => Self::ResonanceCore,
            Self::AuroraWave => Self::PrismBars,
            Self::OpticalFilaments => Self::AuroraWave,
            Self::StardustMatrix => Self::OpticalFilaments,
            Self::LiquidGlassWave => Self::StardustMatrix,
            Self::PulseLine => Self::LiquidGlassWave,
            Self::SilkRibbons => Self::PulseLine,
            Self::StardustStream => Self::SilkRibbons,
            Self::ResonanceCore => Self::StardustStream,
        }
    }

    pub fn all() -> [OpticalStyle; 9] {
        [
            Self::PrismBars,
            Self::AuroraWave,
            Self::OpticalFilaments,
            Self::StardustMatrix,
            Self::LiquidGlassWave,
            Self::PulseLine,
            Self::SilkRibbons,
            Self::StardustStream,
            Self::ResonanceCore,
        ]
    }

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
            Self::SilkRibbons => tr(lang, "流光丝带", "Silk Ribbons"),
            Self::StardustStream => tr(lang, "星河粒子", "Stardust Stream"),
            Self::ResonanceCore => tr(lang, "谐振脉冲", "Resonance Core"),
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
pub enum LyricPhoneticMode {
    Off,
    #[default]
    Auto,
    Ruby,
    Romaji,
}

impl LyricPhoneticMode {
    pub fn next(self) -> Self {
        match self {
            Self::Auto => Self::Ruby,
            Self::Ruby => Self::Romaji,
            Self::Romaji => Self::Off,
            Self::Off => Self::Auto,
        }
    }

    pub fn is_enabled(self) -> bool {
        self != Self::Off
    }

    pub fn label_i18n(self, lang: ResolvedLang) -> &'static str {
        match self {
            Self::Off => tr(lang, "关闭注音", "Phonetics Off"),
            Self::Auto => tr(lang, "自动优选（假名/罗马音）", "Auto (Ruby / Romaji)"),
            Self::Ruby => tr(lang, "假名注音", "Kana Ruby"),
            Self::Romaji => tr(lang, "罗马音", "Romaji"),
        }
    }

    pub fn chip_label(self, lang: ResolvedLang) -> &'static str {
        match self {
            Self::Off => tr(lang, "注音关", "Ruby Off"),
            Self::Auto => tr(lang, "注音自动", "Ruby Auto"),
            Self::Ruby => tr(lang, "假名注音", "Kana Ruby"),
            Self::Romaji => tr(lang, "罗马音", "Romaji"),
        }
    }

    pub fn resolve<'a>(self, ruby: Option<&'a str>, romaji: Option<&'a str>) -> Option<&'a str> {
        let ruby = ruby.map(str::trim).filter(|s| !s.is_empty());
        let romaji = romaji.map(str::trim).filter(|s| !s.is_empty());
        match self {
            Self::Off => None,
            Self::Auto => ruby.or(romaji),
            Self::Ruby => ruby,
            Self::Romaji => romaji,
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
    pub lyric_phonetic_mode: LyricPhoneticMode,
    pub lyrics_offset_ms: i32,
    pub custom_bg_enabled: bool,
    pub custom_bg_path: String,
    pub custom_bg_opacity: f32,
    pub spectrum_enabled: bool,
    pub spectrum_sensitivity: f32,
    /// Lower edge of the 48-band ERB analysis span in Hz (30–1000, 10 Hz grid).
    pub spectrum_min_freq_hz: f32,
    /// Upper edge of the 48-band ERB analysis span in Hz (2000–16000, 500 Hz grid).
    pub spectrum_max_freq_hz: f32,
    /// v3 lone-peak mapping algorithm (`linear` | `power` | `punch`, default `power`).
    #[serde(default, deserialize_with = "deserialize_spectrum_algorithm")]
    pub spectrum_algorithm: SpectrumAlgorithm,
    pub spectrum_gamma: f32,
    pub spectrum_floor: f32,
    pub spectrum_tilt: f32,
    pub spectrum_bass_boost: f32,
    pub spectrum_release_ms: f32,
    pub spectrum_gain: f32,
    pub spectrum_smooth3tap: bool,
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
            lyric_phonetic_mode: LyricPhoneticMode::Auto,
            lyrics_offset_ms: 0,
            custom_bg_enabled: true,
            custom_bg_path: String::new(),
            custom_bg_opacity: 0.75,
            spectrum_enabled: true,
            spectrum_sensitivity: 1.0,
            spectrum_min_freq_hz: SPECTRUM_MIN_FREQ_DEFAULT_HZ,
            spectrum_max_freq_hz: SPECTRUM_MAX_FREQ_DEFAULT_HZ,
            spectrum_algorithm: SpectrumAlgorithm::Power,
            spectrum_gamma: SPECTRUM_GAMMA_DEFAULT,
            spectrum_floor: SPECTRUM_FLOOR_DEFAULT,
            spectrum_tilt: SPECTRUM_TILT_DEFAULT,
            spectrum_bass_boost: SPECTRUM_BASS_BOOST_DEFAULT,
            spectrum_release_ms: SPECTRUM_RELEASE_DEFAULT_MS,
            spectrum_gain: SPECTRUM_GAIN_DEFAULT,
            spectrum_smooth3tap: false,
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
    /// Resolved v3 mapping parameters for the DSP thread (already sanitized on load).
    pub fn spectrum_params(&self) -> SpectrumParams {
        SpectrumParams {
            algorithm: self.spectrum_algorithm,
            gamma: self.spectrum_gamma,
            floor: self.spectrum_floor,
            tilt: self.spectrum_tilt,
            bass_boost: self.spectrum_bass_boost,
            release_ms: self.spectrum_release_ms,
            gain: self.spectrum_gain,
            smooth3tap: self.spectrum_smooth3tap,
        }
    }

    pub fn set_spectrum_params(&mut self, p: SpectrumParams) {
        let p = p.sanitize();
        self.spectrum_algorithm = p.algorithm;
        self.spectrum_gamma = p.gamma;
        self.spectrum_floor = p.floor;
        self.spectrum_tilt = p.tilt;
        self.spectrum_bass_boost = p.bass_boost;
        self.spectrum_release_ms = p.release_ms;
        self.spectrum_gain = p.gain;
        self.spectrum_smooth3tap = p.smooth3tap;
    }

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
                let (min_hz, max_hz) = normalize_spectrum_freq_bounds(
                    cfg.spectrum_min_freq_hz,
                    cfg.spectrum_max_freq_hz,
                );
                cfg.spectrum_min_freq_hz = min_hz;
                cfg.spectrum_max_freq_hz = max_hz;
                let params = cfg.spectrum_params().sanitize();
                cfg.set_spectrum_params(params);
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

#[cfg(test)]
mod tests {
    use super::{AppConfig, LyricPhoneticMode, OpticalStyle, SpectrumAlgorithm, SpectrumParams};

    #[test]
    fn optical_style_cycle_is_bijective_and_complete() {
        let all = OpticalStyle::all();
        assert_eq!(all.len(), 9);

        for &st in &all {
            assert_eq!(st.next().prev(), st);
            assert_eq!(st.prev().next(), st);
        }

        let start = all[0];
        let mut cur = start;
        let mut visited = Vec::with_capacity(all.len());
        for _ in 0..all.len() {
            assert!(!visited.contains(&cur), "duplicate style in cycle: {cur:?}");
            visited.push(cur);
            cur = cur.next();
        }
        assert_eq!(visited.len(), 9);
        assert_eq!(cur, start);
    }

    #[test]
    fn lyric_phonetic_mode_cycle_and_resolution() {
        let mut m = LyricPhoneticMode::Auto;
        m = m.next();
        assert_eq!(m, LyricPhoneticMode::Ruby);
        m = m.next();
        assert_eq!(m, LyricPhoneticMode::Romaji);
        m = m.next();
        assert_eq!(m, LyricPhoneticMode::Off);
        assert!(!m.is_enabled());
        m = m.next();
        assert_eq!(m, LyricPhoneticMode::Auto);
        assert!(m.is_enabled());

        assert_eq!(
            LyricPhoneticMode::Auto.resolve(Some("さくら"), Some("sakura")),
            Some("さくら")
        );
        assert_eq!(
            LyricPhoneticMode::Auto.resolve(None, Some("sakura")),
            Some("sakura")
        );
        assert_eq!(
            LyricPhoneticMode::Ruby.resolve(None, Some("sakura")),
            None
        );
        assert_eq!(
            LyricPhoneticMode::Romaji.resolve(Some("さくら"), Some("sakura")),
            Some("sakura")
        );
        assert_eq!(
            LyricPhoneticMode::Off.resolve(Some("さくら"), Some("sakura")),
            None
        );

        let cfg: AppConfig = serde_json::from_str(r#"{"show_lyric_translation":false}"#).unwrap();
        assert!(!cfg.show_lyric_translation);
        assert_eq!(cfg.lyric_phonetic_mode, LyricPhoneticMode::Auto);
    }

    #[test]
    fn v3_algorithm_config_defaults_sanitizes_and_roundtrips() {
        let cfg: AppConfig = serde_json::from_str(r#"{"spectrum_sensitivity":1.1}"#).unwrap();
        assert_eq!(cfg.spectrum_algorithm, SpectrumAlgorithm::Power);
        assert!((cfg.spectrum_gamma - 1.85).abs() < 1e-9);
        assert!((cfg.spectrum_floor - 0.08).abs() < 1e-9);
        assert!((cfg.spectrum_tilt - 0.0).abs() < 1e-9);
        assert!((cfg.spectrum_bass_boost - 7.0).abs() < 1e-9);
        assert!((cfg.spectrum_release_ms - 75.0).abs() < 1e-9);
        assert!((cfg.spectrum_gain - 1.25).abs() < 1e-9);
        assert!(!cfg.spectrum_smooth3tap);

        let linear: AppConfig = serde_json::from_str(r#"{"spectrum_algorithm":"linear"}"#).unwrap();
        assert_eq!(linear.spectrum_algorithm, SpectrumAlgorithm::Linear);
        let punch: AppConfig = serde_json::from_str(r#"{"spectrum_algorithm":"punch"}"#).unwrap();
        assert_eq!(punch.spectrum_algorithm, SpectrumAlgorithm::Punch);
        let bogus: AppConfig = serde_json::from_str(r#"{"spectrum_algorithm":"bogus"}"#).unwrap();
        assert_eq!(bogus.spectrum_algorithm, SpectrumAlgorithm::Power);
        let null_alg: AppConfig =
            serde_json::from_str(r#"{"spectrum_algorithm":null}"#).unwrap();
        assert_eq!(null_alg.spectrum_algorithm, SpectrumAlgorithm::Power);

        for alg in [
            SpectrumAlgorithm::Linear,
            SpectrumAlgorithm::Power,
            SpectrumAlgorithm::Punch,
        ] {
            assert_eq!(SpectrumAlgorithm::from_raw(alg.as_str()), alg);
            assert_eq!(SpectrumAlgorithm::from_code(alg.code()), alg);
            assert_eq!(alg.next().next().next(), alg);
        }
        assert_eq!(SpectrumAlgorithm::from_raw(" LINEAR "), SpectrumAlgorithm::Linear);

        let dirty = SpectrumParams {
            algorithm: SpectrumAlgorithm::Punch,
            gamma: 99.0,
            floor: -5.0,
            tilt: 99.0,
            bass_boost: 99.0,
            release_ms: 999.0,
            gain: 0.01,
            smooth3tap: true,
        }
        .sanitize();
        assert_eq!(dirty.algorithm, SpectrumAlgorithm::Punch);
        assert!((dirty.gamma - 3.2).abs() < 1e-6);
        assert_eq!(dirty.floor, 0.0);
        assert!((dirty.tilt - 4.0).abs() < 1e-6);
        assert!((dirty.bass_boost - 14.0).abs() < 1e-6);
        assert!((dirty.release_ms - 220.0).abs() < 1e-6);
        assert!((dirty.gain - 0.6).abs() < 1e-6);
        assert!(dirty.smooth3tap);

        let nan = SpectrumParams {
            gamma: f32::NAN,
            floor: f32::INFINITY,
            tilt: f32::NEG_INFINITY,
            bass_boost: f32::NAN,
            release_ms: f32::NAN,
            gain: f32::INFINITY,
            ..SpectrumParams::default()
        }
        .sanitize();
        assert!((nan.gamma - 1.85).abs() < 1e-6);
        assert!((nan.floor - 0.08).abs() < 1e-6);
        assert!((nan.tilt - 0.0).abs() < 1e-6);
        assert!((nan.bass_boost - 7.0).abs() < 1e-6);
        assert!((nan.release_ms - 75.0).abs() < 1e-6);
        assert!((nan.gain - 1.25).abs() < 1e-6);
    }

    #[test]
    fn spectrum_frequency_bounds_clamp_and_snap() {
        use super::{
            clamp_spectrum_max_freq, clamp_spectrum_min_freq, normalize_spectrum_freq_bounds,
        };
        assert_eq!(clamp_spectrum_min_freq(5.0), 30.0);
        assert_eq!(clamp_spectrum_min_freq(73.2), 70.0);
        assert_eq!(clamp_spectrum_min_freq(5_000.0), 1_000.0);
        assert_eq!(clamp_spectrum_min_freq(f32::NAN), 30.0);
        assert_eq!(clamp_spectrum_max_freq(500.0), 2_000.0);
        assert_eq!(clamp_spectrum_max_freq(4_321.0), 4_500.0);
        assert_eq!(clamp_spectrum_max_freq(99_000.0), 16_000.0);
        assert_eq!(clamp_spectrum_max_freq(f32::INFINITY), 16_000.0);
        assert_eq!(
            normalize_spectrum_freq_bounds(f32::NAN, f32::NEG_INFINITY),
            (30.0, 16_000.0)
        );
        // New optional fields must deserialize from legacy config JSON and default cleanly.
        let cfg: AppConfig = serde_json::from_str(r#"{"spectrum_sensitivity":1.1}"#).unwrap();
        assert_eq!(cfg.spectrum_min_freq_hz, 30.0);
        assert_eq!(cfg.spectrum_max_freq_hz, 16_000.0);
    }
}
