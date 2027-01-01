pub mod capture;
pub mod sessions;

use crate::config::SpectrumParams;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;

pub const NUM_BANDS: usize = 48;
pub const HISTORY_FRAMES: usize = 4;

/// Hint to the background audio-sessions thread:
/// 0 = drawer closed & SMTC active (low frequency, no window titles)
/// 1 = drawer closed & SMTC inactive (needs window titles for fallback display)
/// 2 = inline drawer open (responsive peak/volume updates)
pub const SESSION_POLL_BACKGROUND: u8 = 0;
pub const SESSION_POLL_FALLBACK_TITLES: u8 = 1;
pub const SESSION_POLL_DRAWER_OPEN: u8 = 2;

#[derive(Debug, Clone)]
pub struct IconBitmap {
    pub width: u32,
    pub height: u32,
    /// Premultiplied BGRA32 pixels
    pub pixels: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct SpectrumSnapshot {
    pub bands: [f32; NUM_BANDS],
    pub peaks: [f32; NUM_BANDS],
    pub trails: [f32; NUM_BANDS],
    pub history: [[f32; NUM_BANDS]; HISTORY_FRAMES],
    pub bass_energy: f32,
    pub bass_pulse: f32,
    pub mid_energy: f32,
    #[allow(dead_code)]
    pub treble_energy: f32,
    #[allow(dead_code)]
    pub rms: f32,
    pub is_silent: bool,
    pub sample_rate: u32,
    pub device_id: String,
    pub device_name: String,
}

impl Default for SpectrumSnapshot {
    fn default() -> Self {
        Self {
            bands: [0.0; NUM_BANDS],
            peaks: [0.0; NUM_BANDS],
            trails: [0.0; NUM_BANDS],
            history: [[0.0; NUM_BANDS]; HISTORY_FRAMES],
            bass_energy: 0.0,
            bass_pulse: 0.0,
            mid_energy: 0.0,
            treble_energy: 0.0,
            rms: 0.0,
            is_silent: true,
            sample_rate: 48_000,
            device_id: String::new(),
            device_name: "默认输出设备".to_string(),
        }
    }
}

impl SpectrumSnapshot {
    /// Copies fields in-place, reusing heap capacity of `device_id` and `device_name`.
    pub fn copy_from(&mut self, src: &SpectrumSnapshot) {
        self.bands = src.bands;
        self.peaks = src.peaks;
        self.trails = src.trails;
        self.history = src.history;
        self.bass_energy = src.bass_energy;
        self.bass_pulse = src.bass_pulse;
        self.mid_energy = src.mid_energy;
        self.treble_energy = src.treble_energy;
        self.rms = src.rms;
        self.is_silent = src.is_silent;
        self.sample_rate = src.sample_rate;
        if self.device_id != src.device_id {
            self.device_id.clone_from(&src.device_id);
        }
        if self.device_name != src.device_name {
            self.device_name.clone_from(&src.device_name);
        }
    }
}

#[derive(Debug, Clone)]
pub struct AudioSessionInfo {
    pub pid: u32,
    pub app_name: String,
    pub window_title: String,
    pub peak: f32,
    pub volume: f32,
    pub muted: bool,
    pub first_seen_seq: u64,
    pub recently_active: bool,
    pub icon_bgra: Option<Arc<IconBitmap>>,
}

#[derive(Debug, Clone)]
pub enum SessionCommand {
    AdjustVolume { pid: u32, delta: f32 },
    SetVolume { pid: u32, volume: f32 },
    ToggleMute { pid: u32 },
}

pub type SharedSpectrum = Arc<Mutex<SpectrumSnapshot>>;
pub type SharedSessions = Arc<Mutex<Arc<Vec<AudioSessionInfo>>>>;
pub type SharedSessionPollMode = Arc<AtomicU8>;
pub type SharedSpectrumRange = Arc<SpectrumRangeConfig>;

/// Lock-free live band-range settings shared between the UI thread (writer) and the
/// WASAPI loopback thread (reader). Floats are stored as bit patterns.
#[derive(Debug)]
pub struct SpectrumRangeConfig {
    min_bits: AtomicU32,
    max_bits: AtomicU32,
}

impl SpectrumRangeConfig {
    pub fn new(min_hz: f32, max_hz: f32) -> Self {
        Self {
            min_bits: AtomicU32::new(min_hz.to_bits()),
            max_bits: AtomicU32::new(max_hz.to_bits()),
        }
    }

    pub fn set(&self, min_hz: f32, max_hz: f32) {
        self.min_bits.store(min_hz.to_bits(), Ordering::Relaxed);
        self.max_bits.store(max_hz.to_bits(), Ordering::Relaxed);
    }

    pub fn get(&self) -> (f32, f32) {
        (
            f32::from_bits(self.min_bits.load(Ordering::Relaxed)),
            f32::from_bits(self.max_bits.load(Ordering::Relaxed)),
        )
    }
}

pub type SharedSpectrumParams = Arc<SpectrumParamsConfig>;

/// Lock-free live v3 DSP parameter bridge (UI thread writer → WASAPI capture thread reader).
#[derive(Debug)]
pub struct SpectrumParamsConfig {
    algorithm: AtomicU32,
    gamma_bits: AtomicU32,
    floor_bits: AtomicU32,
    tilt_bits: AtomicU32,
    bass_boost_bits: AtomicU32,
    release_ms_bits: AtomicU32,
    gain_bits: AtomicU32,
    smooth3tap: AtomicBool,
}

impl SpectrumParamsConfig {
    pub fn new(params: SpectrumParams) -> Self {
        let params = params.sanitize();
        Self {
            algorithm: AtomicU32::new(params.algorithm.code()),
            gamma_bits: AtomicU32::new(params.gamma.to_bits()),
            floor_bits: AtomicU32::new(params.floor.to_bits()),
            tilt_bits: AtomicU32::new(params.tilt.to_bits()),
            bass_boost_bits: AtomicU32::new(params.bass_boost.to_bits()),
            release_ms_bits: AtomicU32::new(params.release_ms.to_bits()),
            gain_bits: AtomicU32::new(params.gain.to_bits()),
            smooth3tap: AtomicBool::new(params.smooth3tap),
        }
    }

    pub fn set(&self, params: SpectrumParams) {
        let params = params.sanitize();
        self.algorithm
            .store(params.algorithm.code(), Ordering::Relaxed);
        self.gamma_bits
            .store(params.gamma.to_bits(), Ordering::Relaxed);
        self.floor_bits
            .store(params.floor.to_bits(), Ordering::Relaxed);
        self.tilt_bits
            .store(params.tilt.to_bits(), Ordering::Relaxed);
        self.bass_boost_bits
            .store(params.bass_boost.to_bits(), Ordering::Relaxed);
        self.release_ms_bits
            .store(params.release_ms.to_bits(), Ordering::Relaxed);
        self.gain_bits
            .store(params.gain.to_bits(), Ordering::Relaxed);
        self.smooth3tap.store(params.smooth3tap, Ordering::Relaxed);
    }

    pub fn get(&self) -> SpectrumParams {
        SpectrumParams {
            algorithm: crate::config::SpectrumAlgorithm::from_code(
                self.algorithm.load(Ordering::Relaxed),
            ),
            gamma: f32::from_bits(self.gamma_bits.load(Ordering::Relaxed)),
            floor: f32::from_bits(self.floor_bits.load(Ordering::Relaxed)),
            tilt: f32::from_bits(self.tilt_bits.load(Ordering::Relaxed)),
            bass_boost: f32::from_bits(self.bass_boost_bits.load(Ordering::Relaxed)),
            release_ms: f32::from_bits(self.release_ms_bits.load(Ordering::Relaxed)),
            gain: f32::from_bits(self.gain_bits.load(Ordering::Relaxed)),
            smooth3tap: self.smooth3tap.load(Ordering::Relaxed),
        }
        .sanitize()
    }
}

pub fn start_audio_engine() -> (
    SharedSpectrum,
    SharedSessions,
    Sender<SessionCommand>,
    SharedSessionPollMode,
    SharedSpectrumRange,
    SharedSpectrumParams,
) {
    let spectrum = Arc::new(Mutex::new(SpectrumSnapshot::default()));
    let sessions = Arc::new(Mutex::new(Arc::new(Vec::new())));
    let poll_mode = Arc::new(AtomicU8::new(SESSION_POLL_FALLBACK_TITLES));
    let range = Arc::new(SpectrumRangeConfig::new(30.0, 16_000.0));
    let params = Arc::new(SpectrumParamsConfig::new(SpectrumParams::default()));

    capture::spawn_loopback_thread(
        Arc::clone(&spectrum),
        Arc::clone(&range),
        Arc::clone(&params),
    );
    let cmd_tx = sessions::spawn_sessions_thread(Arc::clone(&sessions), Arc::clone(&poll_mode));

    (spectrum, sessions, cmd_tx, poll_mode, range, params)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SpectrumAlgorithm;

    #[test]
    fn params_bridge_roundtrips_and_clamps_live_updates() {
        let bridge = SpectrumParamsConfig::new(SpectrumParams::default());
        let p = bridge.get();
        assert_eq!(p.algorithm, SpectrumAlgorithm::Power);
        assert!((p.gamma - 1.85).abs() < 1e-6);
        assert!((p.bass_boost - 7.0).abs() < 1e-6);

        bridge.set(SpectrumParams {
            algorithm: SpectrumAlgorithm::Punch,
            gamma: 99.0,
            floor: -1.0,
            tilt: 99.0,
            bass_boost: 99.0,
            release_ms: 999.0,
            gain: 99.0,
            smooth3tap: true,
        });
        let q = bridge.get();
        assert_eq!(q.algorithm, SpectrumAlgorithm::Punch);
        assert!((q.gamma - 3.2).abs() < 1e-6);
        assert_eq!(q.floor, 0.0);
        assert!((q.tilt - 4.0).abs() < 1e-6);
        assert!((q.bass_boost - 14.0).abs() < 1e-6);
        assert!((q.release_ms - 220.0).abs() < 1e-6);
        assert!((q.gain - 2.4).abs() < 1e-6);
        assert!(q.smooth3tap);
    }
}
