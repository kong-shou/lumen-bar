pub mod capture;
pub mod sessions;

use parking_lot::Mutex;
use std::sync::mpsc::Sender;
use std::sync::Arc;

pub const NUM_BANDS: usize = 48;
pub const HISTORY_FRAMES: usize = 4;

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
pub type SharedSessions = Arc<Mutex<Vec<AudioSessionInfo>>>;

pub fn start_audio_engine() -> (SharedSpectrum, SharedSessions, Sender<SessionCommand>) {
    let spectrum = Arc::new(Mutex::new(SpectrumSnapshot::default()));
    let sessions = Arc::new(Mutex::new(Vec::new()));

    capture::spawn_loopback_thread(Arc::clone(&spectrum));
    let cmd_tx = sessions::spawn_sessions_thread(Arc::clone(&sessions));

    (spectrum, sessions, cmd_tx)
}
