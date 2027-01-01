use crate::audio::{
    SharedSpectrum, SharedSpectrumParams, SharedSpectrumRange, SpectrumSnapshot, HISTORY_FRAMES,
    NUM_BANDS,
};
use crate::config::{
    normalize_spectrum_freq_bounds, SpectrumAlgorithm, SpectrumParams, SPECTRUM_BASS_BOOST_DEFAULT,
    SPECTRUM_GAIN_DEFAULT,
};
use rustfft::{num_complex::Complex, Fft, FftPlanner};
use std::f32::consts::PI;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use windows::core::GUID;
use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDevice, IMMDeviceEnumerator,
    MMDeviceEnumerator, AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_LOOPBACK, WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
};
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED, STGM_READ,
};
use windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY;

const KSDATAFORMAT_SUBTYPE_PCM: GUID = GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: GUID =
    GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

const WAVE_FORMAT_PCM_TAG: u16 = 1;
const WAVE_FORMAT_IEEE_FLOAT_TAG: u16 = 3;
const WAVE_FORMAT_EXTENSIBLE_TAG: u16 = 0xFFFE;

// Dual-resolution FFT sizes + fast SuperFlux transient FFT
const FFT_LOW_SIZE: usize = 8192; // 170.7 ms @ 48 kHz, 5.86 Hz/bin (4-term Blackman-Harris, -92 dB)
const FFT_MAIN_SIZE: usize = 4096; // 85.3 ms @ 48 kHz, 11.72 Hz/bin (periodic Hann)
const FFT_FLUX_SIZE: usize = 1024; // 21.3 ms @ 48 kHz (SuperFlux 40..150 Hz)
const RING_CAP: usize = 16384; // Power-of-two >= 8192 for fast bitmask indexing
const RING_MASK: usize = RING_CAP - 1;

#[allow(dead_code)]
const MIN_FREQ_HZ: f32 = 30.0;
#[allow(dead_code)]
const MAX_FREQ_HZ: f32 = 16_000.0;

// 4-term Blackman-Harris (-92 dB sidelobes)
const BH_A0: f32 = 0.35875;
const BH_A1: f32 = 0.48829;
const BH_A2: f32 = 0.14128;
const BH_A3: f32 = 0.01168;

// 4th-order Butterworth cascaded biquad Q values
const BUTTER4_Q1: f64 = 0.541196100146197;
const BUTTER4_Q2: f64 = 1.3065629648763766;

// Rolling history lengths (zero-alloc fixed arrays)
const BAND_HIST_LEN: usize = 108; // ~1.8 s @ 60 fps (P15 noise floor / gate)
const REF_HIST_LEN: usize = 512; // ~8.5 s @ 60 fps (shared song P90 reference peak)
const FLUX_HIST_LEN: usize = 240; // ~4.0 s @ 60 fps (P95 SuperFlux normalization)

// Global silence gate: -62 dBFS (~0.0007943) sustained >= 120 ms
const SILENCE_RMS_THRESH: f32 = 0.0007943;
const SILENCE_HOLD_SECS: f32 = 0.120;

// ---- v3 「孤峰山脉 / Lone Peak Mountain Range」 architecture: Linear / Power / Punch ----
// Fixed bass-boost reference shelf (130 Hz full, cosine fade to 0 dB at 320 Hz).
const BASS_FULL_HZ: f32 = 130.0;
const BASS_FADE_HZ: f32 = 320.0;
// Tilt is measured in octaves relative to this anchor frequency.
const TILT_REF_HZ: f32 = 32.0;
// Shared P90 reference of per-frame peaks after the fixed default EQ. One scalar per track,
// never per-band AGC, so real inter-band level relationships stay truthful.
const REF_PERCENTILE: f32 = 0.90;
const LIN_REF_TARGET: f32 = 0.90;
const POW_REF_TARGET: f32 = 1.00;
const REF_POWER: f32 = 0.30; // gentle power compression before Floor/Gamma
const SOFT_KNEE: f32 = 0.86; // v3 soft shoulder: 0.86 -> 0.92
const SOFT_CAP: f32 = 0.92;
const ABSOLUTE_CAP: f32 = 0.98;
const LINEAR_GATE: f32 = 0.02;
const LINEAR_SPAN: f32 = 0.98;
const PUNCH_TRANS_SCALE: f32 = 2.4;
const PUNCH_GAIN: f32 = 0.62;
const PUNCH_GATE_SPAN: f32 = 0.32;
const PEAK_HOLD_SECS: f32 = 0.140;

// {a45c254e-df1c-4efd-8020-67d146a850e0}, pid 14
const PKEY_DEVICE_FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
    pid: 14,
};

#[inline]
fn exp_alpha(dt: f32, tau: f32) -> f32 {
    if tau <= 1e-5 {
        return 1.0;
    }
    (1.0 - (-dt / tau).exp()).clamp(0.0, 1.0)
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    if (edge1 - edge0).abs() < 1e-6 {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn soft_top(u: f32, knee: f32, cap: f32) -> f32 {
    if u <= knee {
        u.max(0.0)
    } else {
        let span = (cap - knee).max(1e-4);
        knee + span * (1.0 - (-(u - knee) / span).exp())
    }
}

#[inline]
fn hz_to_erb(hz: f32) -> f32 {
    21.4 * (1.0 + 0.00437 * hz).log10()
}

#[inline]
fn erb_to_hz(erb: f32) -> f32 {
    (10.0f32.powf(erb / 21.4) - 1.0) / 0.00437
}

fn percentile_of_slice(vals: &[f32], scratch: &mut [f32], pct: f32) -> f32 {
    let n = vals.len();
    if n == 0 {
        return 0.0;
    }
    let dst = &mut scratch[..n];
    dst.copy_from_slice(vals);
    dst.sort_unstable_by(|a, b| a.total_cmp(b));
    let idx = ((n.saturating_sub(1)) as f32 * pct.clamp(0.0, 1.0)).round() as usize;
    dst[idx.min(n - 1)]
}

/// Interpolated percentile matching the v3 reference (`rank = pct * (n - 1)`).
fn percentile_interpolated(vals: &[f32], scratch: &mut [f32], pct: f32) -> f32 {
    let n = vals.len();
    if n == 0 {
        return 0.0;
    }
    let dst = &mut scratch[..n];
    dst.copy_from_slice(vals);
    dst.sort_unstable_by(|a, b| a.total_cmp(b));
    let rank = ((n - 1) as f32 * pct.clamp(0.0, 1.0)).max(0.0);
    let r0 = (rank.floor() as usize).min(n - 1);
    let r1 = (r0 + 1).min(n - 1);
    dst[r0] + (dst[r1] - dst[r0]) * (rank - r0 as f32)
}

#[inline]
fn smooth01(x: f32) -> f32 {
    let t = x.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn approach(prev: f32, target: f32, attack_alpha: f32, release_alpha: f32) -> f32 {
    prev + (target - prev) * if target > prev { attack_alpha } else { release_alpha }
}

/// Smooth low shelf mask: 1.0 at <=130 Hz, cosine fade 130→320 Hz, 0 above 320 Hz.
#[inline]
fn bass_boost_mask(freq_hz: f32) -> f32 {
    if freq_hz <= BASS_FULL_HZ || freq_hz.is_nan() {
        return 1.0;
    }
    if freq_hz >= BASS_FADE_HZ {
        return 0.0;
    }
    let t = (freq_hz - BASS_FULL_HZ) / (BASS_FADE_HZ - BASS_FULL_HZ);
    0.5 * (1.0 + (PI * t).cos())
}

/// Composite linear EQ gain: `tilt` dB/oct relative to 32 Hz + `bass_boost` low shelf dB.
#[inline]
fn eq_gain_lin(freq_hz: f32, tilt_db_per_oct: f32, bass_boost_db: f32) -> f32 {
    let oct = (freq_hz.max(1e-6) / TILT_REF_HZ).log2();
    10.0f32.powf((tilt_db_per_oct * oct + bass_boost_db * bass_boost_mask(freq_hz)) / 20.0)
}

/// Optional 3-tap single-bar de-burring: interior [0.10, 0.80, 0.10], edges [0.90, 0.10].
fn smooth3tap(values: &[f32; NUM_BANDS]) -> [f32; NUM_BANDS] {
    let mut out = [0.0f32; NUM_BANDS];
    out[0] = values[0] * 0.9 + values[1] * 0.1;
    for b in 1..(NUM_BANDS - 1) {
        out[b] = values[b - 1] * 0.1 + values[b] * 0.8 + values[b + 1] * 0.1;
    }
    out[NUM_BANDS - 1] = values[NUM_BANDS - 1] * 0.9 + values[NUM_BANDS - 2] * 0.1;
    out
}

/// 1st-order DC blocker: y[n] = x[n] - x[n-1] + r * y[n-1] (~7.6 Hz @ 48 kHz).
#[derive(Clone, Copy)]
struct DcBlocker {
    r: f64,
    prev_x: f64,
    prev_y: f64,
}

impl DcBlocker {
    fn new(sample_rate: u32) -> Self {
        let sr = sample_rate.max(8_000) as f64;
        // Scale coefficient consistently with sample rate (~7.6 Hz cutoff; r = 0.999 @ 48 kHz)
        let r = (-2.0 * std::f64::consts::PI * 7.64 / sr).exp();
        Self {
            r,
            prev_x: 0.0,
            prev_y: 0.0,
        }
    }

    #[inline]
    fn process(&mut self, x: f64) -> f64 {
        let y = x - self.prev_x + self.r * self.prev_y;
        self.prev_x = x;
        self.prev_y = y;
        y
    }
}

/// Direct Form II Transposed 2nd-order biquad (f64 precision for low-frequency stability).
#[derive(Clone, Copy)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    fn highpass(sample_rate: u32, cutoff_hz: f64, q: f64) -> Self {
        let sr = sample_rate.max(8_000) as f64;
        let fc = cutoff_hz.clamp(5.0, sr * 0.45);
        let w0 = 2.0 * std::f64::consts::PI * fc / sr;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q.max(0.1));
        let a0 = 1.0 + alpha;
        Self {
            b0: ((1.0 + cos_w0) * 0.5) / a0,
            b1: (-(1.0 + cos_w0)) / a0,
            b2: ((1.0 + cos_w0) * 0.5) / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn lowpass(sample_rate: u32, cutoff_hz: f64, q: f64) -> Self {
        let sr = sample_rate.max(8_000) as f64;
        let fc = cutoff_hz.clamp(5.0, sr * 0.45);
        let w0 = 2.0 * std::f64::consts::PI * fc / sr;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q.max(0.1));
        let a0 = 1.0 + alpha;
        Self {
            b0: ((1.0 - cos_w0) * 0.5) / a0,
            b1: (1.0 - cos_w0) / a0,
            b2: ((1.0 - cos_w0) * 0.5) / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    #[inline]
    fn process(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

/// 4th-order Butterworth cascaded filter pair (Q = 0.5412, Q = 1.3066).
#[derive(Clone, Copy)]
struct Butterworth4 {
    s1: Biquad,
    s2: Biquad,
}

impl Butterworth4 {
    fn highpass(sr: u32, fc: f64) -> Self {
        Self {
            s1: Biquad::highpass(sr, fc, BUTTER4_Q1),
            s2: Biquad::highpass(sr, fc, BUTTER4_Q2),
        }
    }

    fn lowpass(sr: u32, fc: f64) -> Self {
        Self {
            s1: Biquad::lowpass(sr, fc, BUTTER4_Q1),
            s2: Biquad::lowpass(sr, fc, BUTTER4_Q2),
        }
    }

    #[inline]
    fn process(&mut self, x: f64) -> f64 {
        self.s2.process(self.s1.process(x))
    }
}

/// Per-channel audio conditioning chain: DC blocker -> 30 Hz 4th-order HPF -> 16 kHz 4th-order LPF.
#[derive(Clone, Copy)]
struct ChannelConditioner {
    dc: DcBlocker,
    hpf: Butterworth4,
    lpf: Butterworth4,
}

impl ChannelConditioner {
    fn new(sr: u32) -> Self {
        let lpf_cut = 16_000.0f64.min(sr.max(8_000) as f64 * 0.44);
        Self {
            dc: DcBlocker::new(sr),
            hpf: Butterworth4::highpass(sr, 30.0),
            lpf: Butterworth4::lowpass(sr, lpf_cut),
        }
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let d = self.dc.process(x as f64);
        let h = self.hpf.process(d);
        self.lpf.process(h) as f32
    }
}

/// Time-domain 4th-order Butterworth bandpass + fast peak-captured RMS envelope + asymmetric slow ref.
#[derive(Clone, Copy)]
struct KickBandBranch {
    hpf: Butterworth4,
    lpf: Butterworth4,
    env_sq: f64,
    env_alpha: f64,
    slow_ref: f32,
    theta_db: f32,
    range_db: f32,
}

impl KickBandBranch {
    fn new(sr: u32, f_lo: f64, f_hi: f64, env_tau_s: f64, theta_db: f32, range_db: f32) -> Self {
        let sr_f = sr.max(8_000) as f64;
        Self {
            hpf: Butterworth4::highpass(sr, f_lo),
            lpf: Butterworth4::lowpass(sr, f_hi.min(sr_f * 0.44)),
            env_sq: 0.0,
            env_alpha: 1.0 - (-1.0 / (env_tau_s * sr_f)).exp(),
            slow_ref: 0.015,
            theta_db,
            range_db,
        }
    }

    #[inline]
    fn step_sample(&mut self, x: f64) -> f64 {
        let bp = self.lpf.process(self.hpf.process(x));
        self.env_sq += self.env_alpha * (bp * bp - self.env_sq);
        self.env_sq
    }

    fn compute_contrast(&mut self, batch_peak_sq: f64, dt: f32) -> f32 {
        let e = batch_peak_sq.sqrt() as f32;
        // Asymmetric slow reference: slow up (0.90 s) so 30..80 ms kick spikes outrun it;
        // faster down (0.30 s) so quiet breaks re-arm the next beat cleanly.
        let tau = if e > self.slow_ref { 0.90 } else { 0.30 };
        self.slow_ref += (e - self.slow_ref) * exp_alpha(dt, tau);
        let ref_v = self.slow_ref.max(0.008);
        let db_ratio = 20.0 * ((e + 1e-6) / ref_v).log10();
        let level_gate = smoothstep(0.004, 0.016, e);
        ((db_ratio - self.theta_db) / self.range_db).clamp(0.0, 1.0) * level_gate
    }

    fn decay_silence(&mut self, dt: f32) {
        self.env_sq *= (-dt as f64 / 0.020).exp();
        self.slow_ref = (self.slow_ref * (-dt / 0.30).exp()).max(0.010);
    }
}

#[derive(Clone, Copy)]
struct BandSpec {
    #[allow(dead_code)]
    center_hz: f32,
    // 8192-point Blackman-Harris FFT range
    low_lo: usize,
    low_hi: usize,
    low_bin_f0: f32,
    low_bin_f1: f32,
    // 4096-point Hann FFT range
    main_lo: usize,
    main_hi: usize,
    main_bin_f0: f32,
    main_bin_f1: f32,
    // Crossfade weight: 1.0 below 100 Hz (8192), 0.0 above 220 Hz (4096)
    low_blend: f32,
    // v3 EQ geometry: octaves above 32 Hz, low-shelf mask, and the fixed default EQ gain.
    eq_oct: f32,
    bass_mask: f32,
    eq_fixed: f32,
    // Noise gate parameters (gate rises from F_b = N_b + floor_margin_db over gate_width_db)
    gate_width_db: f32,
    floor_margin_db: f32,
    spectral_sub_hf: bool,
    // Floating peak-cap / trail ballistics
    tau_trail: f32,
    peak_gravity: f32,
}

fn build_band_specs(sample_rate: u32, min_freq_hz: f32, max_freq_hz: f32) -> [BandSpec; NUM_BANDS] {
    let sr = sample_rate.max(8_000) as f32;
    let nyquist = sr * 0.5;
    let min_freq = min_freq_hz.clamp(1.0, nyquist * 0.5);
    let max_freq = max_freq_hz.min(nyquist * 0.94).max(min_freq + 200.0);
    let erb_min = hz_to_erb(min_freq);
    let erb_max = hz_to_erb(max_freq);

    let df_low = sr / FFT_LOW_SIZE as f32;
    let df_main = sr / FFT_MAIN_SIZE as f32;
    let half_low = FFT_LOW_SIZE / 2;
    let half_main = FFT_MAIN_SIZE / 2;

    let mut specs = [BandSpec {
        center_hz: 100.0,
        low_lo: 1,
        low_hi: 2,
        low_bin_f0: 1.0,
        low_bin_f1: 2.0,
        main_lo: 1,
        main_hi: 2,
        main_bin_f0: 1.0,
        main_bin_f1: 2.0,
        low_blend: 0.0,
        eq_oct: 0.0,
        bass_mask: 0.0,
        eq_fixed: 1.0,
        gate_width_db: 12.0,
        floor_margin_db: 4.0,
        spectral_sub_hf: false,
        tau_trail: 0.22,
        peak_gravity: 6.2,
    }; NUM_BANDS];

    for (b, spec) in specs.iter_mut().enumerate() {
        let e0 = erb_min + (b as f32 / NUM_BANDS as f32) * (erb_max - erb_min);
        let e1 = erb_min + ((b + 1) as f32 / NUM_BANDS as f32) * (erb_max - erb_min);
        let f0 = erb_to_hz(e0);
        let f1 = erb_to_hz(e1);
        let center_hz = (f0 * f1).sqrt();

        let low_bin_f0 = (f0 / df_low).clamp(1.0, (half_low - 2) as f32);
        let low_bin_f1 = (f1 / df_low).clamp(low_bin_f0 + 0.1, (half_low - 1) as f32);
        let low_lo = (low_bin_f0 - 0.5).floor().max(1.0) as usize;
        let low_hi = (low_bin_f1 + 0.5).ceil().min((half_low - 1) as f32) as usize;

        let main_bin_f0 = (f0 / df_main).clamp(1.0, (half_main - 2) as f32);
        let main_bin_f1 = (f1 / df_main).clamp(main_bin_f0 + 0.1, (half_main - 1) as f32);
        let main_lo = (main_bin_f0 - 0.5).floor().max(1.0) as usize;
        let main_hi = (main_bin_f1 + 0.5).ceil().min((half_main - 1) as f32) as usize;

        // Smooth 100..220 Hz power crossfade between 8192 Blackman-Harris and 4096 Hann
        let low_blend = 1.0 - smoothstep(100.0, 220.0, center_hz);

        // v3 「孤峰山脉」 EQ geometry: octaves relative to 32 Hz, +7 dB default bass shelf
        // (130 Hz full → cosine fade → 0 dB at 320 Hz) baked into the fixed default EQ.
        let eq_oct = (center_hz.max(1e-6) / TILT_REF_HZ).log2();
        let bass_mask = bass_boost_mask(center_hz);
        let eq_fixed = eq_gain_lin(center_hz, 0.0, SPECTRUM_BASS_BOOST_DEFAULT);

        // Tighter high-frequency gating above 8 kHz eliminates streaming/MP3 mosquito needles
        let is_uhf = center_hz >= 8_000.0;
        let gate_width_db = if is_uhf { 16.0 } else { 12.0 };
        let floor_margin_db = if is_uhf { 7.0 } else { 4.0 };
        let spectral_sub_hf = center_hz >= 2_000.0;

        let tau_trail = if center_hz < 180.0 { 0.180 } else { 0.210 };
        let peak_gravity = if center_hz < 180.0 { 7.6 } else { 6.4 };

        *spec = BandSpec {
            center_hz,
            low_lo,
            low_hi,
            low_bin_f0,
            low_bin_f1,
            main_lo,
            main_hi,
            main_bin_f0,
            main_bin_f1,
            low_blend,
            eq_oct,
            bass_mask,
            eq_fixed,
            gate_width_db,
            floor_margin_db,
            spectral_sub_hf,
            tau_trail,
            peak_gravity,
        };
    }

    specs
}

pub struct SpectrumProcessor {
    fft_low: Arc<dyn Fft<f32>>,
    fft_main: Arc<dyn Fft<f32>>,
    fft_flux: Arc<dyn Fft<f32>>,
    win_low: Vec<f32>,
    win_main: Vec<f32>,
    win_flux: Vec<f32>,
    norm_low_pow: f32,
    norm_main_pow: f32,
    norm_flux_amp: f32,
    ring_l: Vec<f32>,
    ring_r: Vec<f32>,
    ring_pos: usize,
    scratch_low: Vec<Complex<f32>>,
    scratch_main: Vec<Complex<f32>>,
    scratch_flux: Vec<Complex<f32>>,
    power_low: Vec<f32>,
    power_main: Vec<f32>,
    flux_prev_log: Vec<f32>,
    flux_lo_bin: usize,
    flux_hi_bin: usize,
    band_specs: [BandSpec; NUM_BANDS],
    sample_rate: u32,
    min_freq_hz: f32,
    max_freq_hz: f32,

    // Pipeline 1: stereo audio pre-conditioning (analysis copy only)
    cond_l: ChannelConditioner,
    cond_r: ChannelConditioner,

    // v3 mapping parameters (sanitized, hot-swappable) + shared P90 reference history
    params: SpectrumParams,
    ref_hist: [f32; REF_HIST_LEN],
    ref_hist_pos: usize,
    ref_hist_count: usize,
    #[allow(dead_code)]
    last_ref_peak: f32,

    // Pipeline 1 statistics: per-band noise floor (P15, 1.8 s) + last calibrated dB
    band_hist: [[f32; BAND_HIST_LEN]; NUM_BANDS],
    band_hist_pos: usize,
    band_hist_count: usize,
    band_hist_tick: u8,
    noise_db: [f32; NUM_BANDS],
    last_calibrated_db: [f32; NUM_BANDS],

    // v3 envelopes (updated every frame for all algorithms so live switching is seamless)
    env_lin: [f32; NUM_BANDS],
    env_fast: [f32; NUM_BANDS],
    env_slow: [f32; NUM_BANDS],
    env_pow: [f32; NUM_BANDS],
    env_punch: [f32; NUM_BANDS],

    // Pipeline 3: independent low-frequency kick impact channel (K_fast, K_body)
    kick_sub: KickBandBranch,
    kick_punch: KickBandBranch,
    kick_click: KickBandBranch,
    flux_hist: [f32; FLUX_HIST_LEN],
    flux_hist_pos: usize,
    flux_hist_count: usize,
    k_fast: f32,
    k_body: f32,
    beat_refractory: f32,
    beat_armed: bool,

    // Global 20 ms RMS silence gate
    rms_20ms_sq: f32,
    silence_hold_secs: f32,
    silence_gate_gain: f32,
    silence_secs: f32,

    // Output state
    bands: [f32; NUM_BANDS],
    peaks: [f32; NUM_BANDS],
    peak_vel: [f32; NUM_BANDS],
    peak_hang: [f32; NUM_BANDS],
    trails: [f32; NUM_BANDS],
    history: [[f32; NUM_BANDS]; HISTORY_FRAMES],
    pub device_id: String,
    pub device_name: String,
}

impl SpectrumProcessor {
    #[allow(dead_code)]
    pub fn new(sample_rate: u32) -> Self {
        Self::new_with_range(sample_rate, MIN_FREQ_HZ, MAX_FREQ_HZ)
    }

    #[allow(dead_code)]
    pub fn new_with_params(sample_rate: u32, params: SpectrumParams) -> Self {
        Self::new_with_range_and_params(sample_rate, MIN_FREQ_HZ, MAX_FREQ_HZ, params)
    }

    /// Create a processor whose 48 uniform-ERB bands span `[min_freq_hz, max_freq_hz]`.
    /// Bounds are clamped/snapped by `normalize_spectrum_freq_bounds` (30–1000 Hz low edge,
    /// 2000–16000 Hz high edge).
    #[allow(dead_code)]
    pub fn new_with_range(sample_rate: u32, min_freq_hz: f32, max_freq_hz: f32) -> Self {
        Self::new_with_range_and_params(
            sample_rate,
            min_freq_hz,
            max_freq_hz,
            SpectrumParams::default(),
        )
    }

    pub fn new_with_range_and_params(
        sample_rate: u32,
        min_freq_hz: f32,
        max_freq_hz: f32,
        params: SpectrumParams,
    ) -> Self {
        let sr = sample_rate.max(8_000);
        let (min_freq_hz, max_freq_hz) = normalize_spectrum_freq_bounds(min_freq_hz, max_freq_hz);
        let params = params.sanitize();
        let mut planner = FftPlanner::<f32>::new();
        let fft_low = planner.plan_fft_forward(FFT_LOW_SIZE);
        let fft_main = planner.plan_fft_forward(FFT_MAIN_SIZE);
        let fft_flux = planner.plan_fft_forward(FFT_FLUX_SIZE);

        // 4-term Blackman-Harris window for 8192-point low-frequency FFT
        let win_low: Vec<f32> = (0..FFT_LOW_SIZE)
            .map(|i| {
                let phi = (2.0 * PI * i as f32) / FFT_LOW_SIZE as f32;
                BH_A0 - BH_A1 * phi.cos() + BH_A2 * (2.0 * phi).cos() - BH_A3 * (3.0 * phi).cos()
            })
            .collect();
        let s2_low: f32 = win_low.iter().map(|&w| w * w).sum();
        let norm_low_pow = 1.0 / (0.25 * FFT_LOW_SIZE as f32 * s2_low);

        // Periodic Hann window for 4096-point main FFT
        let win_main: Vec<f32> = (0..FFT_MAIN_SIZE)
            .map(|i| {
                let phi = (2.0 * PI * i as f32) / FFT_MAIN_SIZE as f32;
                0.5 * (1.0 - phi.cos())
            })
            .collect();
        let s2_main: f32 = win_main.iter().map(|&w| w * w).sum();
        let norm_main_pow = 1.0 / (0.25 * FFT_MAIN_SIZE as f32 * s2_main);

        // Periodic Hann window for 1024-point SuperFlux FFT
        let win_flux: Vec<f32> = (0..FFT_FLUX_SIZE)
            .map(|i| {
                let phi = (2.0 * PI * i as f32) / FFT_FLUX_SIZE as f32;
                0.5 * (1.0 - phi.cos())
            })
            .collect();
        let s1_flux: f32 = win_flux.iter().sum();
        let norm_flux_amp = 2.0 / s1_flux.max(1.0);

        let df_flux = sr as f32 / FFT_FLUX_SIZE as f32;
        let flux_lo_bin = ((40.0 / df_flux).floor() as usize).clamp(1, FFT_FLUX_SIZE / 2 - 4);
        let flux_hi_bin = ((150.0 / df_flux).ceil() as usize).clamp(flux_lo_bin + 1, FFT_FLUX_SIZE / 2 - 2);

        Self {
            fft_low,
            fft_main,
            fft_flux,
            win_low,
            win_main,
            win_flux,
            norm_low_pow,
            norm_main_pow,
            norm_flux_amp,
            ring_l: vec![0.0; RING_CAP],
            ring_r: vec![0.0; RING_CAP],
            ring_pos: 0,
            scratch_low: vec![Complex::new(0.0, 0.0); FFT_LOW_SIZE],
            scratch_main: vec![Complex::new(0.0, 0.0); FFT_MAIN_SIZE],
            scratch_flux: vec![Complex::new(0.0, 0.0); FFT_FLUX_SIZE],
            power_low: vec![0.0; FFT_LOW_SIZE / 2],
            power_main: vec![0.0; FFT_MAIN_SIZE / 2],
            flux_prev_log: vec![0.0; FFT_FLUX_SIZE / 2],
            flux_lo_bin,
            flux_hi_bin,
            band_specs: build_band_specs(sr, min_freq_hz, max_freq_hz),
            sample_rate: sr,
            min_freq_hz,
            max_freq_hz,
            cond_l: ChannelConditioner::new(sr),
            cond_r: ChannelConditioner::new(sr),
            params,
            ref_hist: [0.0; REF_HIST_LEN],
            ref_hist_pos: 0,
            ref_hist_count: 0,
            last_ref_peak: 1.0,
            band_hist: [[-72.0; BAND_HIST_LEN]; NUM_BANDS],
            band_hist_pos: 0,
            band_hist_count: 0,
            band_hist_tick: 0,
            noise_db: [-66.0; NUM_BANDS],
            last_calibrated_db: [-120.0; NUM_BANDS],
            env_lin: [0.0; NUM_BANDS],
            env_fast: [0.0; NUM_BANDS],
            env_slow: [0.0; NUM_BANDS],
            env_pow: [0.0; NUM_BANDS],
            env_punch: [0.0; NUM_BANDS],
            kick_sub: KickBandBranch::new(sr, 45.0, 95.0, 0.009, 2.0, 8.0),
            kick_punch: KickBandBranch::new(sr, 95.0, 180.0, 0.008, 2.5, 7.0),
            kick_click: KickBandBranch::new(sr, 2_000.0, 5_000.0, 0.003, 3.0, 8.0),
            flux_hist: [0.0; FLUX_HIST_LEN],
            flux_hist_pos: 0,
            flux_hist_count: 0,
            k_fast: 0.0,
            k_body: 0.0,
            beat_refractory: 0.0,
            beat_armed: true,
            rms_20ms_sq: 0.0,
            silence_hold_secs: SILENCE_HOLD_SECS,
            silence_gate_gain: 0.0,
            silence_secs: 2.5,
            bands: [0.0; NUM_BANDS],
            peaks: [0.0; NUM_BANDS],
            peak_vel: [0.0; NUM_BANDS],
            peak_hang: [0.0; NUM_BANDS],
            trails: [0.0; NUM_BANDS],
            history: [[0.0; NUM_BANDS]; HISTORY_FRAMES],
            device_id: String::new(),
            device_name: "默认输出设备".to_string(),
        }
    }

    #[allow(dead_code)]
    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        let sr = sample_rate.max(8_000);
        if sr != self.sample_rate {
            self.sample_rate = sr;
            self.band_specs = build_band_specs(sr, self.min_freq_hz, self.max_freq_hz);
            self.cond_l = ChannelConditioner::new(sr);
            self.cond_r = ChannelConditioner::new(sr);
            self.kick_sub = KickBandBranch::new(sr, 45.0, 95.0, 0.009, 2.0, 8.0);
            self.kick_punch = KickBandBranch::new(sr, 95.0, 180.0, 0.008, 2.5, 7.0);
            self.kick_click = KickBandBranch::new(sr, 2_000.0, 5_000.0, 0.003, 3.0, 8.0);
            let df_flux = sr as f32 / FFT_FLUX_SIZE as f32;
            self.flux_lo_bin = ((40.0 / df_flux).floor() as usize).clamp(1, FFT_FLUX_SIZE / 2 - 4);
            self.flux_hi_bin = ((150.0 / df_flux).ceil() as usize)
                .clamp(self.flux_lo_bin + 1, FFT_FLUX_SIZE / 2 - 2);
        }
    }

    /// Current normalized analysis span `(min_hz, max_hz)`.
    pub fn frequency_range(&self) -> (f32, f32) {
        (self.min_freq_hz, self.max_freq_hz)
    }

    #[allow(dead_code)]
    pub fn params(&self) -> SpectrumParams {
        self.params
    }

    /// Hot-swap v3 mapping parameters; returns the sanitized parameters actually applied.
    #[allow(dead_code)]
    pub fn set_params(&mut self, params: SpectrumParams) -> SpectrumParams {
        self.params = params.sanitize();
        self.params
    }

    /// Re-span the 48 ERB bands live. Returns `true` when the span actually changed and
    /// the band statistics/output were reset for a clean settle.
    pub fn set_frequency_range(&mut self, min_freq_hz: f32, max_freq_hz: f32) -> bool {
        let (min_hz, max_hz) = normalize_spectrum_freq_bounds(min_freq_hz, max_freq_hz);
        if (min_hz - self.min_freq_hz).abs() < 0.01 && (max_hz - self.max_freq_hz).abs() < 0.01 {
            return false;
        }
        self.min_freq_hz = min_hz;
        self.max_freq_hz = max_hz;
        self.band_specs = build_band_specs(self.sample_rate, min_hz, max_hz);
        self.reset_analysis_state();
        true
    }

    /// Clears band-dependent history and displayed state after a live band-range change.
    fn reset_analysis_state(&mut self) {
        self.band_hist = [[-72.0; BAND_HIST_LEN]; NUM_BANDS];
        self.band_hist_pos = 0;
        self.band_hist_count = 0;
        self.band_hist_tick = 0;
        self.noise_db = [-66.0; NUM_BANDS];
        self.last_calibrated_db = [-120.0; NUM_BANDS];
        self.ref_hist = [0.0; REF_HIST_LEN];
        self.ref_hist_pos = 0;
        self.ref_hist_count = 0;
        self.last_ref_peak = 1.0;
        self.env_lin = [0.0; NUM_BANDS];
        self.env_fast = [0.0; NUM_BANDS];
        self.env_slow = [0.0; NUM_BANDS];
        self.env_pow = [0.0; NUM_BANDS];
        self.env_punch = [0.0; NUM_BANDS];
        self.flux_prev_log.fill(0.0);
        self.flux_hist = [0.0; FLUX_HIST_LEN];
        self.flux_hist_pos = 0;
        self.flux_hist_count = 0;
        self.k_fast = 0.0;
        self.k_body = 0.0;
        self.beat_refractory = 0.0;
        self.beat_armed = true;
        self.bands = [0.0; NUM_BANDS];
        self.peaks = [0.0; NUM_BANDS];
        self.peak_vel = [0.0; NUM_BANDS];
        self.peak_hang = [0.0; NUM_BANDS];
        self.trails = [0.0; NUM_BANDS];
        self.history = [[0.0; NUM_BANDS]; HISTORY_FRAMES];
    }

    /// Push mono PCM samples (-1.0..1.0) into the ring buffer and update the spectrum.
    #[allow(dead_code)]
    pub fn push_samples(&mut self, samples: &[f32]) -> bool {
        self.push_stereo_samples_with_rms(samples, samples).0
    }

    #[allow(dead_code)]
    pub fn push_samples_with_rms(&mut self, samples: &[f32]) -> (bool, f32) {
        self.push_stereo_samples_with_rms(samples, samples)
    }

    /// Push stereo PCM channels (-1.0..1.0). Power-domain stereo merge avoids L/R phase cancellation.
    pub fn push_stereo_samples_with_rms(&mut self, left: &[f32], right: &[f32]) -> (bool, f32) {
        let len = left.len().min(right.len());
        if len == 0 {
            return (false, 0.0);
        }
        let dt_raw = len as f32 / self.sample_rate as f32;
        let dt = dt_raw.clamp(0.004, 0.033);
        let rms_alpha = 1.0 - (-1.0 / (0.020 * self.sample_rate as f32)).exp();

        let mut energy_acc = 0.0f32;
        let mut peak_sub_sq = 0.0f64;
        let mut peak_punch_sq = 0.0f64;
        let mut peak_click_sq = 0.0f64;

        for i in 0..len {
            let sl = if left[i].is_finite() {
                left[i].clamp(-2.0, 2.0)
            } else {
                0.0
            };
            let sr_s = if right[i].is_finite() {
                right[i].clamp(-2.0, 2.0)
            } else {
                0.0
            };

            let cl = self.cond_l.process(sl);
            let cr = self.cond_r.process(sr_s);
            self.ring_l[self.ring_pos] = cl;
            self.ring_r[self.ring_pos] = cr;
            self.ring_pos = (self.ring_pos + 1) & RING_MASK;

            let p_inst = 0.5 * (cl * cl + cr * cr);
            energy_acc += p_inst;
            self.rms_20ms_sq += rms_alpha * (p_inst - self.rms_20ms_sq);

            // Independent time-domain kick branches (never go through 4096/8192 FFT or slow AGC).
            // Kick drums sit center-mono; fall back to energy-preserving mix if L/R are anti-phase.
            let mono_sum = 0.5 * (cl as f64 + cr as f64);
            let kick_in = if mono_sum * mono_sum < 0.1 * (p_inst as f64) {
                cl as f64
            } else {
                mono_sum
            };
            let s_sq = self.kick_sub.step_sample(kick_in);
            let p_sq = self.kick_punch.step_sample(kick_in);
            let c_sq = self.kick_click.step_sample(kick_in);
            if s_sq > peak_sub_sq {
                peak_sub_sq = s_sq;
            }
            if p_sq > peak_punch_sq {
                peak_punch_sq = p_sq;
            }
            if c_sq > peak_click_sq {
                peak_click_sq = c_sq;
            }
        }

        let rms = (energy_acc / len as f32).sqrt();
        let rms_20ms = self.rms_20ms_sq.sqrt();

        // Global silence gate: -62 dBFS sustained >= 120 ms smoothly returns display to strict 0
        if rms_20ms < SILENCE_RMS_THRESH && rms < SILENCE_RMS_THRESH {
            self.silence_hold_secs = (self.silence_hold_secs + dt_raw).min(10.0);
            if self.silence_hold_secs >= SILENCE_HOLD_SECS {
                self.silence_secs = (self.silence_secs + dt_raw).min(30.0);
                self.decay_step(dt, rms);
                return (false, rms);
            }
        } else {
            self.silence_hold_secs = 0.0;
            self.silence_secs = 0.0;
        }

        // Smoothly re-open silence gate on audio resumption
        self.silence_gate_gain += (1.0 - self.silence_gate_gain) * exp_alpha(dt, 0.015);

        // Compute independent kick impact (time-domain 3-band + 1024-pt SuperFlux)
        let c_sub = self.kick_sub.compute_contrast(peak_sub_sq, dt);
        let c_punch = self.kick_punch.compute_contrast(peak_punch_sq, dt);
        let c_click = self.kick_click.compute_contrast(peak_click_sq, dt);
        let c_flux = self.compute_superflux();
        self.update_kick_impact(c_sub, c_punch, c_click, c_flux, dt);

        // Compute main 48-band dual-resolution ERB spectrum
        self.compute_dual_fft_bands(dt);
        (true, rms)
    }

    /// Advance zero-padded silence when WASAPI delivers no packets for >25 ms (e.g. paused).
    #[allow(dead_code)]
    pub fn step_silence(&mut self) {
        self.step_silence_with_dt(0.016667);
    }

    pub fn step_silence_with_dt(&mut self, dt_raw: f32) {
        let dt = dt_raw.clamp(0.004, 0.033);
        // Zero-pad ring buffer so stale tail frames never freeze inside FFT windows
        let zero_samples = ((self.sample_rate as f32 * dt).round() as usize).min(2048);
        for _ in 0..zero_samples {
            self.ring_l[self.ring_pos] = 0.0;
            self.ring_r[self.ring_pos] = 0.0;
            self.ring_pos = (self.ring_pos + 1) & RING_MASK;
        }
        self.rms_20ms_sq *= (-dt / 0.020).exp();
        self.silence_hold_secs = (self.silence_hold_secs + dt_raw).min(10.0);
        self.silence_secs = (self.silence_secs + dt_raw).min(30.0);
        self.decay_step(dt, 0.0);
    }

    pub fn is_fully_settled_silent(&self) -> bool {
        self.silence_secs > 2.0
            && self.k_fast == 0.0
            && self.k_body == 0.0
            && self.bands.iter().all(|&v| v == 0.0)
            && self.peaks.iter().all(|&v| v == 0.0)
            && self.trails.iter().all(|&v| v == 0.0)
            && self.history[HISTORY_FRAMES - 1].iter().all(|&v| v == 0.0)
    }

    fn decay_step(&mut self, dt: f32, rms: f32) {
        // Release to strict 0 within ~280 ms after silence gate engages
        self.silence_gate_gain *= (-dt / 0.045).exp();
        let band_mul = (-dt / 0.052).exp();
        let env_mul = (-dt / 0.052).exp();
        let trail_mul = (-dt / 0.110).exp();
        for i in 0..NUM_BANDS {
            self.bands[i] *= band_mul;
            if self.bands[i] < 0.002 {
                self.bands[i] = 0.0;
            }
            self.env_lin[i] *= env_mul;
            self.env_fast[i] *= env_mul;
            self.env_slow[i] *= env_mul;
            self.env_pow[i] *= env_mul;
            self.env_punch[i] *= env_mul;
            if self.env_lin[i] < 0.0005 {
                self.env_lin[i] = 0.0;
            }
            if self.env_fast[i] < 0.0005 {
                self.env_fast[i] = 0.0;
            }
            if self.env_slow[i] < 0.0005 {
                self.env_slow[i] = 0.0;
            }
            if self.env_pow[i] < 0.0005 {
                self.env_pow[i] = 0.0;
            }
            if self.env_punch[i] < 0.0005 {
                self.env_punch[i] = 0.0;
            }
            if self.peak_hang[i] > 0.0 {
                self.peak_hang[i] = (self.peak_hang[i] - dt).max(0.0);
            } else {
                self.peak_vel[i] = (self.peak_vel[i] + 7.2 * dt).min(3.8);
                self.peaks[i] = (self.peaks[i] - self.peak_vel[i] * dt).max(self.bands[i]);
            }
            if self.peaks[i] <= 0.002 {
                self.peaks[i] = 0.0;
                self.peak_vel[i] = 0.0;
                self.peak_hang[i] = 0.0;
            }
            self.trails[i] *= trail_mul;
            if self.trails[i] < 0.002 {
                self.trails[i] = 0.0;
            }
        }
        self.kick_sub.decay_silence(dt);
        self.kick_punch.decay_silence(dt);
        self.kick_click.decay_silence(dt);
        self.k_fast *= (-dt / 0.065).exp();
        self.k_body *= (-dt / 0.095).exp();
        if self.k_fast < 0.002 {
            self.k_fast = 0.0;
        }
        if self.k_body < 0.002 {
            self.k_body = 0.0;
        }
        self.beat_refractory = (self.beat_refractory - dt).max(0.0);
        self.beat_armed = true;
        // Clear the shared P90 reference during a real pause so the next segment/track
        // re-anchors to its own P90 instead of a stale loud passage.
        self.ref_hist = [0.0; REF_HIST_LEN];
        self.ref_hist_pos = 0;
        self.ref_hist_count = 0;
        self.last_ref_peak = 1.0;
        self.push_history();
        let _ = rms;
    }

    /// Single-FFT stereo power spectrum: pack Z[n] = L[n] + i*R[n], then
    /// P_k = (|X_L[k]|^2 + |X_R[k]|^2) / 2 = (|Z[k]|^2 + |Z[N-k]|^2) / 4.
    fn compute_stereo_power_fft(
        fft: &Arc<dyn Fft<f32>>,
        window: &[f32],
        ring_l: &[f32],
        ring_r: &[f32],
        ring_pos: usize,
        scratch: &mut [Complex<f32>],
        out_power: &mut [f32],
    ) {
        let n = window.len();
        let start = ring_pos.wrapping_sub(n) & RING_MASK;
        for i in 0..n {
            let idx = (start + i) & RING_MASK;
            let w = window[i];
            scratch[i] = Complex::new(ring_l[idx] * w, ring_r[idx] * w);
        }
        fft.process(scratch);

        let half = n / 2;
        out_power[0] = 0.5 * scratch[0].norm_sqr();
        for k in 1..half {
            out_power[k] = 0.25 * (scratch[k].norm_sqr() + scratch[n - k].norm_sqr());
        }
    }

    /// 1024-point Hann SuperFlux over 40..150 Hz with 3-bin frequency max-filter.
    fn compute_superflux(&mut self) -> f32 {
        let n = FFT_FLUX_SIZE;
        let start = self.ring_pos.wrapping_sub(n) & RING_MASK;
        for i in 0..n {
            let idx = (start + i) & RING_MASK;
            let w = self.win_flux[i];
            self.scratch_flux[i] = Complex::new(self.ring_l[idx] * w, self.ring_r[idx] * w);
        }
        self.fft_flux.process(&mut self.scratch_flux);

        let half = n / 2;
        let mut cur_log = [0.0f32; FFT_FLUX_SIZE / 2];
        for k in 1..half {
            let p = 0.25 * (self.scratch_flux[k].norm_sqr() + self.scratch_flux[n - k].norm_sqr());
            let mag = p.sqrt() * self.norm_flux_amp;
            cur_log[k] = (1.0 + 10.0 * mag).ln();
        }

        // SuperFlux: compare against 3-bin max of previous frame to suppress vibrato / bass slides
        let mut flux_acc = 0.0f32;
        let mut flux_cnt = 0.0f32;
        for k in self.flux_lo_bin..=self.flux_hi_bin {
            let prev_max = self.flux_prev_log[k - 1]
                .max(self.flux_prev_log[k])
                .max(self.flux_prev_log[k + 1]);
            let diff = (cur_log[k] - prev_max).max(0.0);
            flux_acc += diff;
            flux_cnt += 1.0;
        }
        self.flux_prev_log.copy_from_slice(&cur_log);

        let flux_now = if flux_cnt > 0.0 {
            flux_acc / flux_cnt
        } else {
            0.0
        };

        self.flux_hist[self.flux_hist_pos] = flux_now;
        self.flux_hist_pos = (self.flux_hist_pos + 1) % FLUX_HIST_LEN;
        if self.flux_hist_count < FLUX_HIST_LEN {
            self.flux_hist_count += 1;
        }

        let mut scratch = [0.0f32; FLUX_HIST_LEN];
        let p95 = percentile_of_slice(&self.flux_hist[..self.flux_hist_count], &mut scratch, 0.95)
            .max(0.06);
        (flux_now / p95).clamp(0.0, 1.0)
    }

    fn update_kick_impact(
        &mut self,
        c_sub: f32,
        c_punch: f32,
        c_click: f32,
        c_flux: f32,
        dt: f32,
    ) {
        // Gate click branch by actual low-end presence so 2-5 kHz solo transients never fake-pulse.
        // Use dominant low-branch fusion so deep 60 Hz sub-kicks AND 110 Hz punch kicks both hit hard.
        let click_gated = if c_sub + c_punch > 0.08 { c_click } else { 0.0 };
        let low_lead = c_sub.max(c_punch * 0.92);
        let k_sum = (0.68 * low_lead + 0.18 * c_punch + 0.24 * c_flux + 0.08 * click_gated)
            .clamp(0.0, 1.0);
        let k_raw = ((k_sum - 0.08).max(0.0) / 0.92).clamp(0.0, 1.0);

        // Refractory hysteresis prevents rapid double-trigger flutter at high BPM
        self.beat_refractory = (self.beat_refractory - dt).max(0.0);
        if k_raw < 0.27 {
            self.beat_armed = true;
        }
        let fast_target = if self.beat_refractory <= 0.0 && k_raw >= 0.35 && self.beat_armed {
            self.beat_refractory = 0.080; // 80 ms refractory covers up to 220 BPM cleanly
            self.beat_armed = false;
            k_raw
        } else {
            k_raw * 0.85
        };

        // K_fast: 1-frame snap attack, ~90 ms decay (glow / halo / crisp beat flash)
        let decayed_fast = self.k_fast * (-dt / 0.090).exp();
        self.k_fast = fast_target.max(decayed_fast) * self.silence_gate_gain;

        // K_body: 12 ms muscular attack, 165 ms release (low-band physical weight)
        let body_tau = if k_raw > self.k_body { 0.012 } else { 0.165 };
        self.k_body = (self.k_body + (k_raw - self.k_body) * exp_alpha(dt, body_tau))
            * self.silence_gate_gain;
    }

    fn compute_dual_fft_bands(&mut self, dt: f32) {
        // 1. Dual-resolution stereo-power FFTs (8192 Blackman-Harris + 4096 periodic Hann)
        Self::compute_stereo_power_fft(
            &self.fft_low,
            &self.win_low,
            &self.ring_l,
            &self.ring_r,
            self.ring_pos,
            &mut self.scratch_low,
            &mut self.power_low,
        );
        Self::compute_stereo_power_fft(
            &self.fft_main,
            &self.win_main,
            &self.ring_l,
            &self.ring_r,
            self.ring_pos,
            &mut self.scratch_main,
            &mut self.power_main,
        );

        // 2. ERB 48-band Parseval power aggregation + 100..220 Hz crossover.
        //    Each band's calibrated power yields a coherent linear amplitude (full-scale sine ≈ 1.0)
        //    used by the v3 lone-peak mapping; the per-frame peak after the fixed default EQ feeds
        //    the single shared P90 song reference.
        let mut band_db = [-120.0f32; NUM_BANDS];
        let mut frame_peak = 0.0f32;
        for (b, spec) in self.band_specs.iter().enumerate() {
            let p_low = if spec.low_blend > 0.0 {
                let mut sum_p = 0.0f32;
                for k in spec.low_lo..=spec.low_hi {
                    let kf = k as f32;
                    let u = ((kf + 0.5).min(spec.low_bin_f1) - (kf - 0.5).max(spec.low_bin_f0))
                        .max(0.0);
                    if u > 0.0 {
                        sum_p += u * self.power_low[k];
                    }
                }
                sum_p * self.norm_low_pow
            } else {
                0.0
            };

            let p_main = if spec.low_blend < 1.0 {
                let mut sum_p = 0.0f32;
                for k in spec.main_lo..=spec.main_hi {
                    let kf = k as f32;
                    let u = ((kf + 0.5).min(spec.main_bin_f1) - (kf - 0.5).max(spec.main_bin_f0))
                        .max(0.0);
                    if u > 0.0 {
                        sum_p += u * self.power_main[k];
                    }
                }
                sum_p * self.norm_main_pow
            } else {
                0.0
            };

            let band_pow = (1.0 - spec.low_blend) * p_main + spec.low_blend * p_low;
            let cal_db = 10.0 * (band_pow + 1e-12).log10();
            let amp = (band_pow.max(0.0)).sqrt();
            self.last_calibrated_db[b] = cal_db;
            band_db[b] = cal_db;
            let p = amp * spec.eq_fixed;
            if p > frame_peak {
                frame_peak = p;
            }
        }

        // 2b. Shared P90 reference of per-frame peaks after the fixed default EQ
        //     (Tilt 0 + Bass +7 dB low shelf). One global scalar per track, never per-band AGC.
        self.ref_hist[self.ref_hist_pos] = frame_peak;
        self.ref_hist_pos = (self.ref_hist_pos + 1) % REF_HIST_LEN;
        if self.ref_hist_count < REF_HIST_LEN {
            self.ref_hist_count += 1;
        }
        let ref_peak = {
            let n = self.ref_hist_count.max(1);
            let mut scratch = [0.0f32; REF_HIST_LEN];
            let p90 = percentile_interpolated(&self.ref_hist[..n], &mut scratch, REF_PERCENTILE);
            if p90 > 1e-7 {
                p90
            } else if frame_peak > 1e-7 {
                frame_peak
            } else {
                1.0
            }
        };
        self.last_ref_peak = ref_peak;
        let lin_norm = LIN_REF_TARGET / ref_peak;
        let pow_norm = POW_REF_TARGET / ref_peak;

        // 3. Per-band 1.8 s ring history -> P15 noise floor (N_b), smoothed every 4 frames.
        for b in 0..NUM_BANDS {
            self.band_hist[b][self.band_hist_pos] = band_db[b];
        }
        self.band_hist_pos = (self.band_hist_pos + 1) % BAND_HIST_LEN;
        if self.band_hist_count < BAND_HIST_LEN {
            self.band_hist_count += 1;
        }

        self.band_hist_tick = self.band_hist_tick.wrapping_add(1);
        if self.band_hist_tick % 4 == 0 || self.band_hist_count <= 8 {
            let mut scratch = [0.0f32; BAND_HIST_LEN];
            let n = self.band_hist_count;
            let noise_alpha = exp_alpha(dt * 4.0, 0.50);
            for b in 0..NUM_BANDS {
                if n >= 12 {
                    let p15 = percentile_of_slice(&self.band_hist[b][..n], &mut scratch, 0.15)
                        .clamp(-80.0, -45.0);
                    self.noise_db[b] += (p15 - self.noise_db[b]) * noise_alpha;
                }
            }
        }

        // 4. v3 ballistic coefficients (identical to the v3 Lone Peak architecture).
        let p = self.params;
        let rel = p.release_ms / 1000.0;
        let a_lin_atk = exp_alpha(dt, 0.006);
        let a_lin_rel = exp_alpha(dt, 0.085);
        let a_fast_atk = exp_alpha(dt, 0.006);
        let a_fast_rel = exp_alpha(dt, (rel / 2.6).max(0.012));
        let a_slow_atk = exp_alpha(dt, 0.140);
        let a_slow_rel = exp_alpha(dt, (rel * 2.8).max(0.180));
        let a_pow_atk = exp_alpha(dt, 0.007);
        let a_pow_rel = exp_alpha(dt, (rel / 3.0).max(0.012));
        let a_punch_atk = exp_alpha(dt, 0.004);
        let a_punch_rel = exp_alpha(dt, (rel / 4.2).max(0.010));
        let gain_scale = p.gain / SPECTRUM_GAIN_DEFAULT;
        let inv_span = 1.0 / (1.0 - p.floor);

        // 5. Soft noise gate + HF power-domain spectral subtraction + v3 孤峰山脉 mapping.
        //    All three algorithms update their envelopes every frame so live algorithm switching
        //    is seamless; Linear ignores the live tuning sliders by design.
        let mut selected = [0.0f32; NUM_BANDS];
        for b in 0..NUM_BANDS {
            let spec = self.band_specs[b];
            let n_b = self.noise_db[b];
            let l_in = band_db[b];
            let f_b = n_b + spec.floor_margin_db;

            // Soft gate opens from F_b over gate_width_db (tighter above 8 kHz).
            let g_b = smoothstep(0.0, 1.0, (l_in - f_b) / spec.gate_width_db);

            // Power-domain spectral subtraction ONLY on >= 2 kHz (preserves musical bass)
            let l_clean = if spec.spectral_sub_hf {
                let q_b = 10.0f32.powf(l_in * 0.1);
                let q_n = 10.0f32.powf(n_b * 0.1);
                let q_sub = (q_b - 1.25 * q_n).max(0.03 * q_n);
                10.0 * (q_sub + 1e-12).log10()
            } else {
                l_in
            };
            let a = 10.0f32.powf(l_clean * 0.05) * g_b;

            // Linear / Linear AE: fixed default EQ (Tilt 0 + Bass +7 dB) → shared linear P90
            // reference → 0.02 gate → 0.86–0.92 soft shoulder.
            let x_lin =
                ((a * spec.eq_fixed * lin_norm - LINEAR_GATE) / LINEAR_SPAN).clamp(0.0, 1.0);
            let x_lin = soft_top(x_lin, SOFT_KNEE, SOFT_CAP);
            let e1 = approach(self.env_lin[b], x_lin, a_lin_atk, a_lin_rel);
            self.env_lin[b] = e1;

            // Power / Power Peaks: live Tilt + Bass Boost → shared P90 reference → 0.30 power
            // compression → Floor / Gamma → 0.86–0.92 soft shoulder.
            let eq_live =
                10.0f32.powf((p.tilt * spec.eq_oct + p.bass_boost * spec.bass_mask) / 20.0);
            let amp_lin = (a * eq_live * pow_norm * gain_scale).max(0.0);
            let amp = amp_lin.powf(REF_POWER);
            let q = ((amp - p.floor) * inv_span).clamp(0.0, 1.0);
            let base_val = soft_top(q.powf(p.gamma), SOFT_KNEE, SOFT_CAP);

            // Punch: per-band fast/slow positive envelope difference injected only into remaining
            // headroom, gated by already-meaningful power peaks so floor bands stay grounded.
            let ef = approach(self.env_fast[b], q, a_fast_atk, a_fast_rel);
            self.env_fast[b] = ef;
            let es = approach(self.env_slow[b], q, a_slow_atk, a_slow_rel);
            self.env_slow[b] = es;
            let trans = (ef - es).max(0.0);
            let trans_boost = (trans * PUNCH_TRANS_SCALE).min(1.0);

            let ep = approach(self.env_pow[b], base_val, a_pow_atk, a_pow_rel);
            self.env_pow[b] = ep;

            let punch_gate = smooth01(base_val / PUNCH_GATE_SPAN);
            let punch_target = soft_top(
                (base_val + (1.0 - base_val) * punch_gate * trans_boost * PUNCH_GAIN).min(1.0),
                SOFT_KNEE,
                SOFT_CAP,
            );
            let eu = approach(self.env_punch[b], punch_target, a_punch_atk, a_punch_rel);
            self.env_punch[b] = eu;

            selected[b] = match p.algorithm {
                SpectrumAlgorithm::Linear => e1,
                SpectrumAlgorithm::Power => ep,
                SpectrumAlgorithm::Punch => eu,
            };
        }

        // 6. Optional 3-tap single-bar de-burring ([0.10, 0.80, 0.10]).
        let selected = if p.smooth3tap {
            smooth3tap(&selected)
        } else {
            selected
        };

        // 7. Silence gate + absolute safety cap + independent floating peak caps / trails.
        for b in 0..NUM_BANDS {
            let spec = self.band_specs[b];
            let out_val = (selected[b] * self.silence_gate_gain).clamp(0.0, ABSOLUTE_CAP);
            self.bands[b] = if out_val < 0.002 { 0.0 } else { out_val };

            if self.bands[b] >= self.peaks[b] {
                self.peaks[b] = self.bands[b];
                self.peak_vel[b] = 0.0;
                self.peak_hang[b] = PEAK_HOLD_SECS;
            } else if self.peak_hang[b] > 0.0 {
                self.peak_hang[b] = (self.peak_hang[b] - dt).max(0.0);
            } else {
                self.peak_vel[b] = (self.peak_vel[b] + spec.peak_gravity * dt).min(3.5);
                self.peaks[b] = (self.peaks[b] - self.peak_vel[b] * dt).max(self.bands[b]);
            }

            if self.bands[b] > self.trails[b] {
                self.trails[b] = self.bands[b];
            } else {
                let trail_mul = (-dt / spec.tau_trail).exp();
                self.trails[b] = (self.trails[b] * trail_mul).max(self.bands[b]);
            }
        }

        self.push_history();
    }

    fn push_history(&mut self) {
        for i in (1..HISTORY_FRAMES).rev() {
            self.history[i] = self.history[i - 1];
        }
        self.history[0] = self.bands;
    }

    #[allow(dead_code)]
    pub fn snapshot(&self, rms: f32) -> SpectrumSnapshot {
        let mut out = SpectrumSnapshot::default();
        self.write_snapshot_into(rms, &mut out);
        out
    }

    pub fn write_snapshot_into(&self, rms: f32, dst: &mut SpectrumSnapshot) {
        let bass = compute_bass_energy(&self.bands);
        let mid = average_slice(&self.bands[8..28]);
        let treble = average_slice(&self.bands[28..NUM_BANDS]);
        let is_silent = self.silence_secs > 1.75 && bass < 0.015 && mid < 0.015;
        dst.bands = self.bands;
        dst.peaks = self.peaks;
        dst.trails = self.trails;
        dst.history = self.history;
        dst.bass_energy = bass;
        dst.bass_pulse = self.k_fast.clamp(0.0, 1.0);
        dst.mid_energy = mid;
        dst.treble_energy = treble;
        dst.rms = rms;
        dst.is_silent = is_silent;
        dst.sample_rate = self.sample_rate;
        if dst.device_id != self.device_id {
            dst.device_id = self.device_id.clone();
        }
        if dst.device_name != self.device_name {
            dst.device_name = self.device_name.clone();
        }
    }
}

fn compute_bass_energy(bands: &[f32; NUM_BANDS]) -> f32 {
    // ERB bands 0..6 cover ~30..205 Hz (sub-bass + kick body + punch).
    let slice = &bands[0..6];
    let rms = (slice.iter().map(|&v| v * v).sum::<f32>() / slice.len() as f32).sqrt();
    let max = slice.iter().copied().fold(0.0f32, f32::max);
    (rms * 0.60 + max * 0.40).clamp(0.0, 1.0)
}

fn average_slice(s: &[f32]) -> f32 {
    if s.is_empty() {
        return 0.0;
    }
    s.iter().sum::<f32>() / s.len() as f32
}

#[derive(Clone, Copy)]
enum SampleFormat {
    Float32,
    Pcm16,
    Unsupported,
}

unsafe fn detect_format(fmt: *const WAVEFORMATEX) -> (SampleFormat, u16, u32) {
    let wfx = &*fmt;
    let channels = wfx.nChannels.max(1);
    let sample_rate = wfx.nSamplesPerSec.max(8_000);
    let tag = wfx.wFormatTag;
    let bits = wfx.wBitsPerSample;

    let sample_fmt = if tag == WAVE_FORMAT_IEEE_FLOAT_TAG && bits == 32 {
        SampleFormat::Float32
    } else if tag == WAVE_FORMAT_PCM_TAG && bits == 16 {
        SampleFormat::Pcm16
    } else if tag == WAVE_FORMAT_EXTENSIBLE_TAG && wfx.cbSize as usize >= 22 {
        let ext = &*(fmt as *const WAVEFORMATEXTENSIBLE);
        let sub = ext.SubFormat;
        if sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT && bits == 32 {
            SampleFormat::Float32
        } else if sub == KSDATAFORMAT_SUBTYPE_PCM && bits == 16 {
            SampleFormat::Pcm16
        } else {
            SampleFormat::Unsupported
        }
    } else {
        SampleFormat::Unsupported
    };

    (sample_fmt, channels, sample_rate)
}

unsafe fn query_device_id(device: &IMMDevice) -> String {
    if let Ok(pwstr) = device.GetId() {
        let s = pwstr.to_string().unwrap_or_default();
        CoTaskMemFree(Some(pwstr.0 as *const _));
        return s;
    }
    String::new()
}

unsafe fn query_device_friendly_name(device: &IMMDevice) -> String {
    if let Ok(store) = device.OpenPropertyStore(STGM_READ) {
        if let Ok(prop) = store.GetValue(&PKEY_DEVICE_FRIENDLY_NAME) {
            if let Ok(pwstr) = PropVariantToStringAlloc(&prop) {
                let s = pwstr.to_string().unwrap_or_default();
                CoTaskMemFree(Some(pwstr.0 as *const _));
                if !s.trim().is_empty() {
                    return s;
                }
            }
        }
    }
    "默认音频设备".to_string()
}

pub fn spawn_loopback_thread(
    shared: SharedSpectrum,
    range: SharedSpectrumRange,
    params: SharedSpectrumParams,
) {
    thread::Builder::new()
        .name("lumen-wasapi-loopback".to_string())
        .spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            loop {
                let res = run_capture_session(&shared, &range, &params);
                if let Err(err) = res {
                    let _ = err;
                }
                thread::sleep(Duration::from_millis(120));
            }
        })
        .ok();
}

unsafe fn run_capture_session(
    shared: &SharedSpectrum,
    range: &SharedSpectrumRange,
    params: &SharedSpectrumParams,
) -> windows::core::Result<()> {
    let enumerator: IMMDeviceEnumerator =
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
    let active_id = query_device_id(&device);
    let device_name = query_device_friendly_name(&device);

    let audio_client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
    let mix_fmt_ptr = audio_client.GetMixFormat()?;
    if mix_fmt_ptr.is_null() {
        return Ok(());
    }
    let (sample_fmt, channels, sample_rate) = detect_format(mix_fmt_ptr);

    // 40ms buffer in 100-ns units
    let buffer_duration = 400_000i64;
    let init_res = audio_client.Initialize(
        AUDCLNT_SHAREMODE_SHARED,
        AUDCLNT_STREAMFLAGS_LOOPBACK,
        buffer_duration,
        0,
        mix_fmt_ptr,
        None,
    );
    CoTaskMemFree(Some(mix_fmt_ptr as *const _));
    init_res?;

    let capture_client: IAudioCaptureClient = audio_client.GetService()?;
    audio_client.Start()?;

    let (mut cur_min_hz, mut cur_max_hz) = range.get();
    let mut cur_params = params.get();
    let mut processor = SpectrumProcessor::new_with_range_and_params(
        sample_rate,
        cur_min_hz,
        cur_max_hz,
        cur_params,
    );
    let (norm_min, norm_max) = processor.frequency_range();
    cur_min_hz = norm_min;
    cur_max_hz = norm_max;
    processor.device_id = active_id.clone();
    processor.device_name = device_name;
    {
        let mut guard = shared.lock();
        processor.write_snapshot_into(0.0, &mut guard);
    }
    let mut left_buf = Vec::<f32>::with_capacity(4096);
    let mut right_buf = Vec::<f32>::with_capacity(4096);
    let mut last_packet_at = Instant::now();
    let mut last_device_check = Instant::now();
    let mut silent_published = false;

    loop {
        // Apply live frequency-span / v3 mapping edits from the context menu without restarting.
        let (want_min_hz, want_max_hz) = range.get();
        if (want_min_hz - cur_min_hz).abs() > 0.01 || (want_max_hz - cur_max_hz).abs() > 0.01 {
            processor.set_frequency_range(want_min_hz, want_max_hz);
            let (norm_min, norm_max) = processor.frequency_range();
            cur_min_hz = norm_min;
            cur_max_hz = norm_max;
            let mut guard = shared.lock();
            processor.write_snapshot_into(0.0, &mut guard);
            silent_published = false;
        }
        let want_params = params.get();
        if want_params != cur_params {
            cur_params = processor.set_params(want_params);
        }
        let mut packet_len = match capture_client.GetNextPacketSize() {
            Ok(len) => len,
            Err(e) => {
                if e.code() == AUDCLNT_E_DEVICE_INVALIDATED {
                    let _ = audio_client.Stop();
                    return Err(e);
                }
                return Err(e);
            }
        };

        left_buf.clear();
        right_buf.clear();
        while packet_len > 0 {
            let mut data_ptr: *mut u8 = std::ptr::null_mut();
            let mut num_frames = 0u32;
            let mut flags = 0u32;

            let hr = capture_client.GetBuffer(
                &mut data_ptr,
                &mut num_frames,
                &mut flags,
                None,
                None,
            );
            if let Err(e) = hr {
                let _ = audio_client.Stop();
                return Err(e);
            }

            let is_silent_flag = (flags & 0x2) != 0; // AUDCLNT_BUFFERFLAGS_SILENT
            if num_frames > 0 && !data_ptr.is_null() && !is_silent_flag {
                let ch = channels as usize;
                match sample_fmt {
                    SampleFormat::Float32 => {
                        let slice = std::slice::from_raw_parts(
                            data_ptr as *const f32,
                            num_frames as usize * ch,
                        );
                        if ch == 2 {
                            for frame in slice.chunks_exact(2) {
                                left_buf.push(frame[0]);
                                right_buf.push(frame[1]);
                            }
                        } else if ch == 1 {
                            for &s in slice {
                                left_buf.push(s);
                                right_buf.push(s);
                            }
                        } else {
                            // Fold multi-channel (5.1/7.1) into stereo L/R preserving power
                            for frame in slice.chunks_exact(ch) {
                                let mut l = frame[0];
                                let mut r = frame[1];
                                if ch >= 3 {
                                    let c = frame[2] * 0.7071;
                                    l += c;
                                    r += c;
                                }
                                if ch >= 6 {
                                    l += frame[4] * 0.7071;
                                    r += frame[5] * 0.7071;
                                }
                                left_buf.push(l);
                                right_buf.push(r);
                            }
                        }
                    }
                    SampleFormat::Pcm16 => {
                        let slice = std::slice::from_raw_parts(
                            data_ptr as *const i16,
                            num_frames as usize * ch,
                        );
                        if ch == 2 {
                            for frame in slice.chunks_exact(2) {
                                left_buf.push(frame[0] as f32 / 32768.0);
                                right_buf.push(frame[1] as f32 / 32768.0);
                            }
                        } else {
                            let inv = 1.0 / (ch as f32 * 32768.0);
                            for frame in slice.chunks_exact(ch) {
                                let sum: f32 = frame.iter().map(|&v| v as f32).sum();
                                let m = sum * inv;
                                left_buf.push(m);
                                right_buf.push(m);
                            }
                        }
                    }
                    SampleFormat::Unsupported => {}
                }
            }

            let _ = capture_client.ReleaseBuffer(num_frames);
            packet_len = capture_client.GetNextPacketSize().unwrap_or(0);
        }

        let got_audio = !left_buf.is_empty();
        if got_audio {
            let (audible, rms) = processor.push_stereo_samples_with_rms(&left_buf, &right_buf);
            if audible || !processor.is_fully_settled_silent() {
                let mut guard = shared.lock();
                processor.write_snapshot_into(rms, &mut guard);
                silent_published = false;
            } else if !silent_published {
                let mut guard = shared.lock();
                processor.write_snapshot_into(0.0, &mut guard);
                silent_published = true;
            }
            last_packet_at = Instant::now();
        } else if last_packet_at.elapsed() >= Duration::from_millis(25) {
            let elapsed_s = last_packet_at.elapsed().as_secs_f32();
            if !processor.is_fully_settled_silent() {
                processor.step_silence_with_dt(elapsed_s);
                let mut guard = shared.lock();
                processor.write_snapshot_into(0.0, &mut guard);
                silent_published = false;
            } else if !silent_published {
                let mut guard = shared.lock();
                processor.write_snapshot_into(0.0, &mut guard);
                silent_published = true;
            }
            last_packet_at = Instant::now();
        }

        // Seamlessly detect default audio output hot-swap (headphones / Bluetooth / monitor audio)
        if !active_id.is_empty() && last_device_check.elapsed() >= Duration::from_millis(1000) {
            last_device_check = Instant::now();
            if let Ok(cur_dev) = enumerator.GetDefaultAudioEndpoint(eRender, eConsole) {
                let cur_id = query_device_id(&cur_dev);
                if !cur_id.is_empty() && cur_id != active_id {
                    let _ = audio_client.Stop();
                    return Ok(());
                }
            }
        }
        let sleep_ms = if silent_published { 40 } else { 8 };
        thread::sleep(Duration::from_millis(sleep_ms));
    }
    #[allow(unreachable_code)]
    {
        CoUninitialize();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spectrum_processor_detects_sine_peak_and_decays_to_silence() {
        let sr = 48_000;
        let mut proc = SpectrumProcessor::new(sr);
        let mut sine_low = Vec::with_capacity(8192);
        for i in 0..8192 {
            let t = i as f32 / sr as f32;
            sine_low.push((2.0 * PI * 440.0 * t).sin() * 0.5);
        }
        for chunk in sine_low.chunks(800) {
            proc.push_samples(chunk);
        }
        let snap_low = proc.snapshot(0.35);
        assert!(!snap_low.is_silent);
        let peak_bin_low = snap_low
            .bands
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
            .unwrap()
            .0;

        let mut proc_high = SpectrumProcessor::new(sr);
        let mut sine_high = Vec::with_capacity(8192);
        for i in 0..8192 {
            let t = i as f32 / sr as f32;
            sine_high.push((2.0 * PI * 3200.0 * t).sin() * 0.5);
        }
        for chunk in sine_high.chunks(800) {
            proc_high.push_samples(chunk);
        }
        let snap_high = proc_high.snapshot(0.35);
        let peak_bin_high = snap_high
            .bands
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
            .unwrap()
            .0;

        assert!(
            peak_bin_high > peak_bin_low + 8,
            "3200Hz bin ({peak_bin_high}) should be significantly higher than 440Hz bin ({peak_bin_low})"
        );

        for _ in 0..140 {
            proc.step_silence();
        }
        let silent_snap = proc.snapshot(0.0);
        assert!(silent_snap.is_silent);
        assert!(silent_snap.bands.iter().all(|&b| b == 0.0));
        assert_eq!(silent_snap.bass_pulse, 0.0);
    }

    #[test]
    fn dual_fft_calibration_reads_0db_for_full_scale_100hz_and_1khz_sines() {
        let sr = 48_000usize;
        // Feed 16384 samples (> 8192 window + filter settling) of full-scale sine
        for &(freq, label) in &[(92.0f32, "100Hz-band"), (1050.0f32, "1kHz-band")] {
            let mut proc = SpectrumProcessor::new(sr as u32);
            let mut buf = Vec::with_capacity(16384);
            for i in 0..16384 {
                let t = i as f32 / sr as f32;
                buf.push((2.0 * PI * freq * t).sin());
            }
            for chunk in buf.chunks(800) {
                proc.push_samples(chunk);
            }
            let max_db = proc
                .last_calibrated_db
                .iter()
                .copied()
                .fold(-120.0f32, f32::max);
            assert!(
                max_db.abs() <= 0.5,
                "{label} ({freq}Hz) full-scale sine should calibrate to 0 dB +/- 0.5 dB, got {max_db:.3} dB"
            );
        }
    }

    #[test]
    fn stereo_antiphase_signal_does_not_cancel_out() {
        let sr = 48_000usize;
        let mut proc = SpectrumProcessor::new(sr as u32);
        let mut left = Vec::with_capacity(8192);
        let mut right = Vec::with_capacity(8192);
        for i in 0..8192 {
            let t = i as f32 / sr as f32;
            let v = (2.0 * PI * 440.0 * t).sin() * 0.7;
            left.push(v);
            right.push(-v);
        }
        for c in (0..8192).step_by(800) {
            let e = (c + 800).min(8192);
            proc.push_stereo_samples_with_rms(&left[c..e], &right[c..e]);
        }
        let snap = proc.snapshot(0.5);
        let peak = snap.bands.iter().copied().fold(0.0f32, f32::max);
        assert!(
            peak >= 0.70,
            "anti-phase stereo 440 Hz should preserve full power via stereo FFT merge, got {peak:.3}"
        );
    }

    #[test]
    fn custom_frequency_range_rebuilds_erb_bands_and_clamps() {
        let sr = 48_000u32;
        let proc = SpectrumProcessor::new_with_range(sr, 300.0, 6_000.0);
        assert_eq!(proc.frequency_range(), (300.0, 6_000.0));
        let project = |erb: f32| erb_to_hz(erb);
        let e0 = hz_to_erb(300.0);
        let e1 = hz_to_erb(6_000.0);
        let expect_first_center = project(e0 + 0.5 * (e1 - e0) / NUM_BANDS as f32);
        let expect_last_center = project(e1 - 0.5 * (e1 - e0) / NUM_BANDS as f32);
        assert!((proc.band_specs[0].center_hz - expect_first_center).abs() < 1.0);
        assert!((proc.band_specs[NUM_BANDS - 1].center_hz - expect_last_center).abs() < 8.0);
        assert!(proc.band_specs[0].center_hz >= 300.0);
        assert!(proc.band_specs[NUM_BANDS - 1].center_hz <= 6_000.0);

        // Out-of-range inputs snap to the supported defaults/limits.
        let mut clamped = SpectrumProcessor::new_with_range(sr, 5.0, 99_000.0);
        assert_eq!(clamped.frequency_range(), (30.0, 16_000.0));
        assert!(clamped.set_frequency_range(500.0, 4_000.0));
        assert_eq!(clamped.frequency_range(), (500.0, 4_000.0));
        assert!(clamped.band_specs[0].center_hz >= 500.0);
        assert!(clamped.band_specs[NUM_BANDS - 1].center_hz <= 4_000.0);
        assert!(!clamped.set_frequency_range(500.0, 4_000.0));
        assert_eq!(clamped.frequency_range(), (500.0, 4_000.0));
    }

    #[test]
    fn custom_range_keeps_in_band_tone_and_suppresses_out_of_band_tone() {
        let sr = 48_000usize;
        let make_tone = |freq: f32, n: usize| -> Vec<f32> {
            (0..n)
                .map(|i| (2.0 * PI * freq * i as f32 / sr as f32).sin() * 0.5)
                .collect()
        };
        let mut inside = SpectrumProcessor::new_with_range(sr as u32, 500.0, 8_000.0);
        for chunk in make_tone(2_000.0, 16_384).chunks(800) {
            inside.push_samples(chunk);
        }
        let peak_inside = inside
            .snapshot(0.35)
            .bands
            .iter()
            .copied()
            .fold(0.0f32, f32::max);

        let mut outside = SpectrumProcessor::new_with_range(sr as u32, 500.0, 8_000.0);
        for chunk in make_tone(200.0, 16_384).chunks(800) {
            outside.push_samples(chunk);
        }
        let peak_outside = outside
            .snapshot(0.35)
            .bands
            .iter()
            .copied()
            .fold(0.0f32, f32::max);
        assert!(
            peak_inside >= 0.65,
            "2 kHz tone inside the 500 Hz–8 kHz span should display strongly, got {peak_inside:.3}"
        );
        assert!(
            peak_outside <= 0.30 && peak_outside + 0.25 < peak_inside,
            "200 Hz tone below the 500 Hz low cut should be strongly attenuated: inside={peak_inside:.3}, outside={peak_outside:.3}"
        );
    }

    #[test]
    fn pause_silence_gate_recovers_to_zero_within_300ms() {
        let sr = 48_000usize;
        let mut proc = SpectrumProcessor::new(sr as u32);
        for c in 0..20usize {
            let mut buf = Vec::with_capacity(800);
            for k in 0..800 {
                let t = (c * 800 + k) as f32 / sr as f32;
                buf.push((2.0 * PI * 90.0 * t).sin() * 0.6 + (2.0 * PI * 1000.0 * t).sin() * 0.4);
            }
            proc.push_samples(&buf);
        }
        assert!(proc.snapshot(0.5).bands.iter().copied().fold(0.0f32, f32::max) > 0.5);

        // Simulate 300 ms of pause (18 frames @ 16.67 ms)
        for _ in 0..18 {
            proc.step_silence();
        }
        let after_pause = proc.snapshot(0.0);
        let max_band = after_pause.bands.iter().copied().fold(0.0f32, f32::max);
        assert!(
            max_band < 0.05 && after_pause.bass_pulse < 0.05,
            "expected near-zero display within 300 ms of pause: max_band={max_band:.3}, bass_pulse={:.3}",
            after_pause.bass_pulse
        );
    }

    #[test]
    fn high_bpm_bass_tracks_beats_without_pinning_full() {
        // 200 BPM four-on-the-floor (300 ms/beat) with dense continuous bassline + 62 Hz kick
        let sr = 48_000usize;
        let beat_len = (sr as f32 * 0.300) as usize;
        let total_beats = 14usize;
        let chunk_len = 800usize; // 60 fps hop
        let mut proc = SpectrumProcessor::new(sr as u32);

        let mut beat_peaks = Vec::new();
        let mut beat_troughs = Vec::new();
        let mut pulse_peaks = Vec::new();
        let mut pulse_troughs = Vec::new();

        for beat in 0..total_beats {
            let mut max_bass_band = 0.0f32;
            let mut min_bass_band = 1.0f32;
            let mut max_pulse = 0.0f32;
            let mut min_pulse = 1.0f32;

            let mut offset = 0usize;
            while offset < beat_len {
                let n = (beat_len - offset).min(chunk_len);
                let mut buf = Vec::with_capacity(n);
                for k in 0..n {
                    let s_idx = beat * beat_len + offset + k;
                    let t = s_idx as f32 / sr as f32;
                    let t_in_beat = (offset + k) as f32 / sr as f32;
                    let bassline = (2.0 * PI * 90.0 * t).sin() * 0.24;
                    let mid_bed = (2.0 * PI * 520.0 * t).sin() * 0.14
                        + (2.0 * PI * 2400.0 * t).sin() * 0.08;
                    let kick_env = (-t_in_beat / 0.032).exp();
                    let kick = (2.0 * PI * (56.0 + 48.0 * (-t_in_beat / 0.015).exp()) * t_in_beat)
                        .sin()
                        * 0.65
                        * kick_env;
                    buf.push((bassline + mid_bed + kick).clamp(-1.0, 1.0));
                }
                proc.push_samples(&buf);
                let snap = proc.snapshot(0.35);
                let bass_band_peak = snap.bands[0..6].iter().copied().fold(0.0f32, f32::max);
                if beat >= 6 {
                    max_bass_band = max_bass_band.max(bass_band_peak);
                    min_bass_band = min_bass_band.min(bass_band_peak);
                    max_pulse = max_pulse.max(snap.bass_pulse);
                    min_pulse = min_pulse.min(snap.bass_pulse);
                }
                offset += n;
            }
            if beat >= 6 {
                beat_peaks.push(max_bass_band);
                beat_troughs.push(min_bass_band);
                pulse_peaks.push(max_pulse);
                pulse_troughs.push(min_pulse);
            }
        }

        let avg_peak = beat_peaks.iter().sum::<f32>() / beat_peaks.len() as f32;
        let avg_trough = beat_troughs.iter().sum::<f32>() / beat_troughs.len() as f32;
        let avg_pulse_peak = pulse_peaks.iter().sum::<f32>() / pulse_peaks.len() as f32;
        let avg_pulse_trough = pulse_troughs.iter().sum::<f32>() / pulse_troughs.len() as f32;

        assert!(
            avg_peak >= 0.80 && avg_peak <= 0.93,
            "200 BPM kick peak should hit the v3 0.86–0.92 soft shoulder, got {avg_peak:.3}"
        );
        assert!(
            avg_trough <= 0.88 && (avg_peak - avg_trough) >= 0.05,
            "200 BPM loudness-war bass must not pin into a flat cap in v3: peak={avg_peak:.3}, trough={avg_trough:.3}"
        );
        assert!(
            avg_pulse_peak >= 0.50 && avg_pulse_trough <= 0.30,
            "200 BPM bass_pulse must thump sharply and recover cleanly: peak={avg_pulse_peak:.3}, trough={avg_pulse_trough:.3}"
        );
    }

    #[test]
    fn bass_pulse_rejects_high_frequency_only_transients() {
        let sr = 48_000usize;
        let mut proc = SpectrumProcessor::new(sr as u32);
        let mut max_pulse = 0.0f32;
        for chunk_idx in 0..48 {
            let mut buf = Vec::with_capacity(800);
            let burst = if chunk_idx % 8 < 2 { 0.65 } else { 0.05 };
            for k in 0..800 {
                let t = (chunk_idx * 800 + k) as f32 / sr as f32;
                buf.push((2.0 * PI * 2800.0 * t).sin() * burst);
            }
            proc.push_samples(&buf);
            let snap = proc.snapshot(0.30);
            max_pulse = max_pulse.max(snap.bass_pulse);
        }
        assert!(
            max_pulse < 0.12,
            "2800Hz-only transient bursts must not trigger fake bass_pulse, got {max_pulse:.3}"
        );
    }

    #[test]
    fn spectral_denoiser_silences_broadband_noise_floor_while_keeping_peaks() {
        // Real musical tone (700 Hz) + continuous broadband white hiss (-26 dB) ->
        // after 1.5 s settling, per-band P15 noise floor + HF spectral subtraction gates off-tone
        // hiss cleanly near zero while the real musical peak stands tall.
        let sr = 48_000usize;
        let mut proc = SpectrumProcessor::new(sr as u32);
        let mut rng: u32 = 0x1234_5678;
        for c in 0..100usize {
            let mut buf = Vec::with_capacity(800);
            for k in 0..800 {
                rng ^= rng << 13;
                rng ^= rng >> 17;
                rng ^= rng << 5;
                let white = ((rng as f32 / u32::MAX as f32) * 2.0 - 1.0) * 0.03;
                let t = (c * 800 + k) as f32 / sr as f32;
                let tone = (2.0 * PI * 700.0 * t).sin() * 0.55;
                buf.push((tone + white).clamp(-1.0, 1.0));
            }
            proc.push_samples(&buf);
        }
        let snap = proc.snapshot(0.40);
        let (peak_idx, &peak_val) = snap
            .bands
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
            .unwrap();
        let off_band_avg: f32 = snap
            .bands
            .iter()
            .enumerate()
            .filter(|(idx, _)| idx.abs_diff(peak_idx) >= 5)
            .map(|(_, &v)| v)
            .sum::<f32>()
            / (NUM_BANDS.saturating_sub(9)) as f32;

        assert!(
            peak_val >= 0.65,
            "musical peak should remain tall after denoising, got {peak_val:.3}"
        );
        assert!(
            off_band_avg <= 0.05,
            "broadband hiss floor away from musical peak should be cleanly gated (<=0.05), got {off_band_avg:.3}"
        );
    }

    fn diag_hash_noise(n: u32) -> f32 {
        let mut x = n.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
        x = ((x >> ((x >> 28) + 4)) ^ x).wrapping_mul(277_803_737);
        x = (x >> 22) ^ x;
        (x as f32 / u32::MAX as f32) * 2.0 - 1.0
    }

    /// Gentle acoustic/piano-like phrase: soft plucked decaying harmonic notes with real
    /// silence between notes and no broadband filler — the control for light-music aesthetics.
    fn light_acoustic_sample(sr: usize, idx: usize) -> f32 {
        let t = idx as f32 / sr as f32;
        let note_len = 0.75f32;
        let note_pos = t / note_len;
        let note_idx = note_pos.floor() as usize;
        let tn = (note_pos - note_idx as f32) * note_len;
        let notes = [220.0f32, 329.63, 440.0, 523.25, 392.0, 261.63, 349.23, 293.66];
        let f0 = notes[note_idx % notes.len()];
        let attack = (tn / 0.008).min(1.0);
        let env = attack * (-tn / 0.30).exp();
        let mut s = 0.0f32;
        for k in 1..=7u32 {
            let kf = k as f32;
            s += (2.0 * PI * f0 * kf * t).sin() * env / kf.powf(1.6);
        }
        s *= 0.42;
        // A soft sustained pad an octave below gives the lower mids some body.
        s += (2.0 * PI * 110.0 * t).sin() * 0.045;
        s
    }

    /// Light acoustic/piano control: soft notes with real gaps must still hit expressive
    /// heights, stay clean in empty bands, and never saturate under the new mapping.
    #[test]
    fn light_acoustic_phrase_stays_expressive_and_clean() {
        let sr = 48_000usize;
        let chunk = 800usize;
        let total_chunks = 60 * 20;
        let mut proc = SpectrumProcessor::new(sr as u32);
        let mut buf = Vec::with_capacity(chunk);
        let mut frames = 0.0f32;
        let mut band_sum = [0.0f32; NUM_BANDS];
        let mut band_peak = [0.0f32; NUM_BANDS];
        let mut pin_frac = 0.0f32;
        let mut active_frames_peak = 0.0f32;
        let mut gap_sum = 0.0f32;
        for c in 0..total_chunks {
            buf.clear();
            for k in 0..chunk {
                buf.push(light_acoustic_sample(sr, c * chunk + k));
            }
            proc.push_samples(&buf);
            if c >= 60 * 10 {
                let snap = proc.snapshot(0.20);
                frames += 1.0;
                let mut frame_max = 0.0f32;
                for b in 0..NUM_BANDS {
                    band_sum[b] += snap.bands[b];
                    band_peak[b] = band_peak[b].max(snap.bands[b]);
                    frame_max = frame_max.max(snap.bands[b]);
                    if snap.bands[b] > 0.9 {
                        pin_frac += 1.0;
                    }
                    gap_sum += snap.peaks[b] - snap.bands[b];
                }
                active_frames_peak += frame_max;
            }
        }
        println!(
            "DIAG light: pin_frac(>0.9)={:.4} mean_band={:.3} mean_frame_peak={:.3} max={:.3} mean_cap_gap={:.4}",
            pin_frac / (frames * NUM_BANDS as f32),
            band_sum.iter().sum::<f32>() / (frames * NUM_BANDS as f32),
            active_frames_peak / frames,
            band_peak.iter().copied().fold(0.0f32, f32::max),
            gap_sum / (frames * NUM_BANDS as f32)
        );
        print!("DIAG light mean bands:");
        for b in 0..NUM_BANDS {
            if b % 6 == 0 {
                print!("  [{b:2}]");
            }
            print!(" {:.2}", band_sum[b] / frames);
        }
        println!();
        print!("DIAG light peak bands:");
        for b in 0..NUM_BANDS {
            if b % 6 == 0 {
                print!("  [{b:2}]");
            }
            print!(" {:.2}", band_peak[b]);
        }
        println!();
        let total = frames * NUM_BANDS as f32;
        let mean_band = band_sum.iter().sum::<f32>() / total;
        let mean_frame_peak = active_frames_peak / frames;
        let max_occ = band_peak.iter().copied().fold(0.0f32, f32::max);
        let mean_cap_gap = gap_sum / total;
        let quiet_air_mean = band_sum[42..48].iter().sum::<f32>() / (6.0 * frames);
        assert!(
            (0.55..=0.90).contains(&mean_frame_peak) && (0.80..=0.97).contains(&max_occ),
            "light acoustic phrase should stay expressive under v3: mean peak={mean_frame_peak:.3}, max={max_occ:.3}"
        );
        assert!(
            pin_frac / total <= 0.03,
            "light acoustic phrase must not saturate: >0.90 share={:.3}",
            pin_frac / total
        );
        assert!(
            (0.03..=0.20).contains(&mean_band),
            "light acoustic mean occupancy should leave generous negative space (v3), got {mean_band:.3}"
        );
        assert!(
            quiet_air_mean <= 0.06,
            "empty upper-air bands should stay visually clean, got {quiet_air_mean:.3}"
        );
        assert!(
            mean_cap_gap >= 0.010,
            "floating peak caps should remain readable on light phrases, got {mean_cap_gap:.3}"
        );
    }

    /// Dense, loud, soft-clipped 188 BPM electronic/rock hybrid master:
    /// four-on-the-floor kick + snare + eighth-note hats + continuous saw bass + sustained chords.
    fn dense_master_sample(sr: usize, idx: usize) -> f32 {
        let t = idx as f32 / sr as f32;
        let beat_len = 60.0 / 188.0;
        let beat_pos = t / beat_len;
        let beat_idx = beat_pos.floor() as u32;
        let tb = (beat_pos - beat_idx as f32) * beat_len;

        // Kick every beat (pitch sweep 45 -> 185 Hz).
        let kick_f_off = 140.0 * 0.018 * (1.0 - (-tb / 0.018).exp());
        let kick_ph = 2.0 * PI * (45.0 * tb + kick_f_off);
        let kick = kick_ph.sin() * 0.85 * (-tb / 0.085).exp();

        // Snare on beats 2 & 4.
        let snare_gate = if beat_idx % 4 == 1 || beat_idx % 4 == 3 { 1.0 } else { 0.0 };
        let snare = if snare_gate > 0.0 {
            let n = diag_hash_noise(idx as u32);
            let n_prev = diag_hash_noise(idx.wrapping_sub(1) as u32);
            ((n - n_prev) * 0.5 * 0.35 + (2.0 * PI * 190.0 * tb).sin() * 0.22) * (-tb / 0.070).exp()
        } else {
            0.0
        };

        // Eighth-note hi-hat (high-passed noise).
        let eighth_len = beat_len * 0.5;
        let th = t % eighth_len;
        let n_hat = diag_hash_noise((idx as u32).wrapping_mul(3).wrapping_add(17));
        let n_hat_prev = diag_hash_noise(((idx as u32).wrapping_sub(1)).wrapping_mul(3).wrapping_add(17));
        let hats = (n_hat - n_hat_prev) * 0.09 * (-th / 0.025).exp();

        // Continuous detuned saw bass around 55 Hz + fifth.
        let mut bass = 0.0f32;
        for k in 1..=14u32 {
            let kf = k as f32;
            bass += (2.0 * PI * 55.0 * kf * t).sin() / kf;
            bass += (2.0 * PI * 82.41 * kf * t).sin() / kf * 0.6;
        }
        // Classic EDM sidechain pump on the bass bed.
        bass *= 0.085 * (0.88 + 0.12 * (-tb / 0.075).exp());

        // Sustained supersaw chord (A minor-ish: 220, 277.18, 329.63 + octaves) with slow swell.
        let mut chord = 0.0f32;
        for f in [220.0f32, 277.18, 329.63, 440.0, 554.37, 659.25] {
            for k in 1..=5u32 {
                let kf = k as f32;
                for det in [-0.4f32, 0.0, 0.4] {
                    chord += (2.0 * PI * (f + det) * kf * t + det).sin() / kf;
                }
            }
        }
        // Beat-synchronous chord pump + slow swell (typical sidechained EDM synth wall).
        chord *= 0.016 * (0.8 + 0.2 * (2.0 * PI * 0.7 * t).sin())
            * (0.85 + 0.15 * (-tb / 0.085).exp());

        // Continuous distorted-guitar / cymbal wall: broadband noise fills every ERB band.
        let wall_raw = diag_hash_noise((idx as u32).wrapping_mul(7).wrapping_add(91));
        let wall_prev = diag_hash_noise(((idx as u32).wrapping_sub(1)).wrapping_mul(7).wrapping_add(91));
        let wall = wall_raw * 0.40 - (wall_raw - wall_prev) * 0.12;

        // Dense compressor / soft-clip master.
        let mix = kick * 0.95 + snare + hats + bass + chord + wall;
        (mix * 1.55).tanh() * 0.95
    }

    /// 188 BPM dense, loud, soft-clipped electronic/rock hybrid master. The old per-band
    /// self-normalizing AGC pinned every band around 0.82-0.97; the shared-contour ×
    /// breathing map must keep a real contour, clean peaks and per-beat movement.
    #[test]
    fn dense_loud_master_keeps_contour_and_beat_breathing() {
        let sr = 48_000usize;
        let chunk = 800usize;
        let total_chunks = 60 * 20; // 20 s @ 60 fps
        let bpm = 188.0f32;
        let beat_len = 60.0 / bpm;
        let mut proc = SpectrumProcessor::new(sr as u32);
        let mut buf = Vec::with_capacity(chunk);
        let mut pin90 = 0.0f32;
        let mut pin80 = 0.0f32;
        let mut pin97 = 0.0f32;
        let mut frames = 0.0f32;
        let mut band_sum = [0.0f32; NUM_BANDS];
        let mut band_peak = [0.0f32; NUM_BANDS];
        let mut all_vals: Vec<f32> = Vec::new();
        let mut cap_gap_sum = 0.0f32;
        let mut cap_gap_frames = 0.0f32;
        let mut class_sum = [0.0f32; 3];
        let mut beats: std::collections::BTreeMap<usize, Vec<[f32; 5]>> =
            std::collections::BTreeMap::new();
        let mut peak_global = 0.0f32;
        let mut crest_num = 0.0f32;
        for c in 0..total_chunks {
            buf.clear();
            for k in 0..chunk {
                let idx = c * chunk + k;
                let s = dense_master_sample(sr, idx);
                peak_global = peak_global.max(s.abs());
                crest_num += s * s;
                buf.push(s);
            }
            proc.push_samples(&buf);
            if c >= 60 * 10 {
                let snap = proc.snapshot(0.35);
                frames += 1.0;
                for b in 0..NUM_BANDS {
                    band_sum[b] += snap.bands[b];
                    band_peak[b] = band_peak[b].max(snap.bands[b]);
                    if snap.bands[b] > 0.9 {
                        pin90 += 1.0;
                    }
                    if snap.bands[b] > 0.8 {
                        pin80 += 1.0;
                    }
                    if snap.bands[b] > 0.97 {
                        pin97 += 1.0;
                    }
                    all_vals.push(snap.bands[b]);
                    let gap = snap.peaks[b] - snap.bands[b];
                    cap_gap_sum += gap;
                    if gap > 0.025 {
                        cap_gap_frames += 1.0;
                    }
                }
                let low_mean = average_slice(&snap.bands[0..6]);
                let mid_mean = average_slice(&snap.bands[8..28]);
                let high_mean = average_slice(&snap.bands[28..48]);
                class_sum[0] += low_mean;
                class_sum[1] += mid_mean;
                class_sum[2] += high_mean;
                let low_max = snap.bands[0..6].iter().copied().fold(0.0f32, f32::max);
                let beat_idx = (c as f32 / 60.0 / beat_len) as usize;
                beats.entry(beat_idx).or_default().push([
                    low_mean,
                    mid_mean,
                    high_mean,
                    low_max,
                    snap.bass_pulse,
                ]);
            }
        }
        let rms = (crest_num / (total_chunks * chunk) as f32).sqrt();
        all_vals.sort_by(|a, b| a.total_cmp(b));
        let pct = |p: f32| all_vals[((all_vals.len() - 1) as f32 * p) as usize];
        let total_band_frames = frames * NUM_BANDS as f32;
        println!(
            "DIAG dense master: raw_rms={rms:.3} raw_peak={peak_global:.3} crest_db={:.1}",
            20.0 * (peak_global / rms).log10()
        );
        println!(
            "DIAG pin90={:.3} pin97={:.4} pin80={:.3} mean_band={:.3} max_occ={:.3} p10={:.3} p50={:.3} p90={:.3} p99={:.3}",
            pin90 / total_band_frames,
            pin97 / total_band_frames,
            pin80 / total_band_frames,
            band_sum.iter().sum::<f32>() / total_band_frames,
            band_peak.iter().copied().fold(0.0f32, f32::max)
            , pct(0.10), pct(0.50), pct(0.90), pct(0.99)
        );
        println!(
            "DIAG class means: low={:.3} mid={:.3} high={:.3}  cap_gap_mean={:.4} gap>0.025_frac={:.3}",
            class_sum[0] / frames,
            class_sum[1] / frames,
            class_sum[2] / frames,
            cap_gap_sum / total_band_frames,
            cap_gap_frames / total_band_frames
        );
        let mut exc = [0.0f32; 5];
        let mut cnt = 0.0f32;
        let mut min_low = 1.0f32;
        let mut low_max_trough_sum = 0.0f32;
        let mut pulse_peak_sum = 0.0f32;
        let mut pulse_trough_sum = 0.0f32;
        for rows in beats.values() {
            if rows.len() < 12 {
                continue;
            }
            for k in 0..5 {
                let mut mx = 0.0f32;
                let mut mn = 1.0f32;
                for row in rows {
                    mx = mx.max(row[k]);
                    mn = mn.min(row[k]);
                }
                exc[k] += mx - mn;
            }
            let mn = rows.iter().map(|r| r[3]).fold(1.0f32, f32::min);
            let pulse_mx = rows.iter().map(|r| r[4]).fold(0.0f32, f32::max);
            let pulse_mn = rows.iter().map(|r| r[4]).fold(1.0f32, f32::min);
            min_low = min_low.min(mn);
            low_max_trough_sum += mn;
            pulse_peak_sum += pulse_mx;
            pulse_trough_sum += pulse_mn;
            cnt += 1.0;
        }
        println!(
            "DIAG per-beat excursion ({} beats): low_mean={:.3} mid_mean={:.3} high_mean={:.3} low_max={:.3} pulse={:.3}  min_low_max={:.3}",
            cnt, exc[0]/cnt, exc[1]/cnt, exc[2]/cnt, exc[3]/cnt, exc[4]/cnt, min_low
        );
        print!("DIAG mean bands:");
        for b in 0..NUM_BANDS {
            if b % 6 == 0 {
                print!("  [{b:2}]");
            }
            print!(" {:.2}", band_sum[b] / frames);
        }
        println!();
        print!("DIAG peak bands:");
        for b in 0..NUM_BANDS {
            if b % 6 == 0 {
                print!("  [{b:2}]");
            }
            print!(" {:.2}", band_peak[b]);
        }
        println!();

        let mean_band = band_sum.iter().sum::<f32>() / total_band_frames;
        let max_occ = band_peak.iter().copied().fold(0.0f32, f32::max);
        let low_mean = class_sum[0] / frames;
        let mid_mean = class_sum[1] / frames;
        let high_mean = class_sum[2] / frames;
        let cap_gap_mean = cap_gap_sum / total_band_frames;
        assert!(
            pin90 / total_band_frames <= 0.05 && pin97 / total_band_frames <= 0.005,
            "dense master must not pin at the top: >0.90 share={:.3}, >0.97 share={:.4}",
            pin90 / total_band_frames, pin97 / total_band_frames
        );
        assert!(
            (0.12..=0.34).contains(&mean_band),
            "v3 lone-peak dense master should leave deep valleys (mean 0.12–0.34), got {mean_band:.3}"
        );
        assert!(
            pct(0.50) <= 0.35
                && (0.20..=0.55).contains(&pct(0.90))
                && pct(0.99) <= 0.93
                && (pct(0.90) - pct(0.50)) >= 0.05
                && (pct(0.99) - pct(0.90)) >= 0.25,
            "v3 dense master must keep valleys grounded and isolate tall peaks: p50={:.3}, p90={:.3}, p99={:.3}",
            pct(0.50), pct(0.90), pct(0.99)
        );
        assert!(
            max_occ >= 0.80 && max_occ <= 0.93,
            "lone peak should reach the 0.86–0.92 soft-shoulder band, got max={max_occ:.3}"
        );
        assert!(
            low_mean >= mid_mean + 0.08,
            "shared P90 reference + bass shelf must keep low end weightier than mids: low={low_mean:.3}, mid={mid_mean:.3}, high={high_mean:.3}"
        );
        assert!(
            exc[0] / cnt >= 0.20 && exc[1] / cnt >= 0.015 && exc[2] / cnt >= 0.015,
            "dense master must still breathe every beat: low={:.3}, mid={:.3}, high={:.3}",
            exc[0] / cnt, exc[1] / cnt, exc[2] / cnt
        );
        assert!(
            pulse_peak_sum / cnt >= 0.50
                && pulse_trough_sum / cnt <= 0.30
                && low_max_trough_sum / cnt <= 0.68,
            "bass pulse / low bands must recover between kicks: pulse peak={:.3}, trough={:.3}, low trough={:.3}",
            pulse_peak_sum / cnt, pulse_trough_sum / cnt, low_max_trough_sum / cnt
        );
        assert!(
            cap_gap_mean >= 0.025 && cap_gap_frames / total_band_frames >= 0.30,
            "floating peak caps must separate from bar tops: mean gap={cap_gap_mean:.3}, separated share={:.3}",
            cap_gap_frames / total_band_frames
        );
        let _ = &proc;
    }

    // -----------------------------------------------------------------------
    // v3 「孤峰山脉」 Linear / Power / Punch tests
    // -----------------------------------------------------------------------

    fn v3_params(algorithm: SpectrumAlgorithm) -> SpectrumParams {
        SpectrumParams {
            algorithm,
            ..SpectrumParams::default()
        }
    }

    fn feed_v3_sine(
        proc: &mut SpectrumProcessor,
        sr: usize,
        freq: f32,
        amp: f32,
        samples: usize,
    ) {
        let mut buf = Vec::with_capacity(800);
        let mut offset = 0usize;
        while offset < samples {
            let n = (samples - offset).min(800);
            buf.clear();
            for k in 0..n {
                let t = (offset + k) as f32 / sr as f32;
                buf.push((2.0 * PI * freq * t).sin() * amp);
            }
            proc.push_stereo_samples_with_rms(&buf, &buf);
            offset += n;
        }
    }

    fn v3_band_peak_in_range(proc: &SpectrumProcessor, lo_hz: f32, hi_hz: f32) -> f32 {
        let mut peak = 0.0f32;
        for (b, &v) in proc.bands.iter().enumerate() {
            let fc = proc.band_specs[b].center_hz;
            if fc >= lo_hz && fc <= hi_hz {
                peak = peak.max(v);
            }
        }
        peak
    }

    fn assert_v3_legal(proc: &SpectrumProcessor, label: &str) {
        for (b, &v) in proc.bands.iter().enumerate() {
            assert!(
                v.is_finite() && (0.0..=ABSOLUTE_CAP + 1e-6).contains(&v),
                "{label}: band {b} out of legal range: {v}"
            );
        }
        for &v in &proc.peaks {
            assert!(v.is_finite() && (0.0..=ABSOLUTE_CAP + 1e-6).contains(&v), "{label}: illegal peak {v}");
        }
    }

    #[test]
    fn v3_linear_uses_fixed_default_eq_and_shared_p90() {
        let mut a = SpectrumProcessor::new_with_params(48_000, v3_params(SpectrumAlgorithm::Linear));
        let mut b = SpectrumProcessor::new_with_params(
            48_000,
            SpectrumParams {
                algorithm: SpectrumAlgorithm::Linear,
                gamma: 0.7,
                floor: 0.25,
                tilt: 3.5,
                bass_boost: 1.0,
                release_ms: 200.0,
                gain: 2.2,
                smooth3tap: false,
            },
        );
        let sr = 48_000usize;
        let signal = |idx: usize| -> f32 {
            let t = idx as f32 / sr as f32;
            let tb = t % 0.5;
            let kick = (2.0 * PI * (55.0 + 40.0 * (-tb / 0.03).exp()) * tb).sin()
                * 0.75
                * (-tb / 0.12).exp();
            kick + (2.0 * PI * 880.0 * t).sin() * 0.05
        };
        for c in 0..120 {
            let mut buf = Vec::with_capacity(800);
            for k in 0..800 {
                buf.push(signal(c * 800 + k).clamp(-1.0, 1.0));
            }
            a.push_samples(&buf);
            b.push_samples(&buf);
        }
        assert_eq!(a.bands, b.bands, "linear must ignore live tuning sliders");
        assert_eq!(a.peaks, b.peaks);
        assert!((a.last_ref_peak - b.last_ref_peak).abs() < 1e-6);
        assert_v3_legal(&a, "linear");

        // A lone full-scale 92 Hz sine under the fixed +7 dB shelf lands in the 0.86–0.92 band.
        let mut lone = SpectrumProcessor::new_with_params(48_000, v3_params(SpectrumAlgorithm::Linear));
        feed_v3_sine(&mut lone, sr, 92.0, 1.0, 16_384);
        let peak = lone.bands.iter().copied().fold(0.0f32, f32::max);
        assert!(
            (0.86..=0.92).contains(&peak),
            "linear lone low peak should sit inside the 0.86–0.92 soft shoulder, got {peak:.3}"
        );
    }

    fn v3_kick_with_weak_valley(sr: usize, idx: usize) -> f32 {
        let t = idx as f32 / sr as f32;
        let tb = t % 0.5;
        let env = (tb / 0.0015).min(1.0) * (-tb / 0.085).exp();
        let kick = (2.0 * PI * (55.0 + 50.0 * (1.0 - (-tb / 0.025).exp())) * tb).sin()
            * 0.78
            * env;
        let weak = (2.0 * PI * 4200.0 * t).sin() * 0.035 + (2.0 * PI * 8200.0 * t).sin() * 0.02;
        kick + weak
    }

    #[test]
    fn v3_three_algorithms_keep_low_peak_over_weak_valley() {
        let sr = 48_000usize;
        for algorithm in [
            SpectrumAlgorithm::Linear,
            SpectrumAlgorithm::Power,
            SpectrumAlgorithm::Punch,
        ] {
            let label = algorithm.as_str();
            let mut proc = SpectrumProcessor::new_with_params(48_000, v3_params(algorithm));
            let mut low_peak = 0.0f32;
            let mut valley_peak = 0.0f32;
            let mut valley_sum = 0.0f32;
            let mut valley_count = 0usize;
            for c in 0..240 {
                let mut buf = Vec::with_capacity(800);
                for k in 0..800 {
                    buf.push(v3_kick_with_weak_valley(sr, c * 800 + k).clamp(-1.0, 1.0));
                }
                proc.push_samples(&buf);
                if c >= 60 {
                    for (b, &v) in proc.bands.iter().enumerate() {
                        let fc = proc.band_specs[b].center_hz;
                        if fc <= 250.0 {
                            low_peak = low_peak.max(v);
                        } else if fc >= 5_000.0 {
                            valley_peak = valley_peak.max(v);
                            valley_sum += v;
                            valley_count += 1;
                        }
                    }
                }
            }
            assert_v3_legal(&proc, label);
            let valley_mean = valley_sum / valley_count.max(1) as f32;
            println!(
                "DIAG v3 {label}: low_peak={low_peak:.3} valley_peak={valley_peak:.3} valley_mean={valley_mean:.3}"
            );
            assert!(
                low_peak >= 0.55,
                "{label}: low kick/bass peak should dominate, got {low_peak:.3}"
            );
            assert!(
                low_peak >= valley_peak * 2.0 && valley_mean <= 0.18,
                "{label}: weak high valley should stay low: low={low_peak:.3}, valley_peak={valley_peak:.3}, valley_mean={valley_mean:.3}"
            );
        }
    }

    fn v3_transient_program(sr: usize, idx: usize) -> f32 {
        let t = idx as f32 / sr as f32;
        let phase = t % 0.5;
        if phase < 0.11 {
            let tb = phase;
            (2.0 * PI * 62.0 * tb).sin() * 0.55 * (tb / 0.001).min(1.0) * (-tb / 0.06).exp()
        } else {
            (2.0 * PI * 330.0 * t).sin() * 0.18 + (2.0 * PI * 990.0 * t).sin() * 0.06
        }
    }

    #[test]
    fn v3_punch_adds_transient_layer_and_release_ms_controls_fall() {
        let sr = 48_000usize;
        let mut power =
            SpectrumProcessor::new_with_params(48_000, v3_params(SpectrumAlgorithm::Power));
        let mut punch =
            SpectrumProcessor::new_with_params(48_000, v3_params(SpectrumAlgorithm::Punch));
        let mut power_sum = 0.0f32;
        let mut punch_sum = 0.0f32;
        let mut power_peak = 0.0f32;
        let mut punch_peak = 0.0f32;
        let mut power_frames = Vec::new();
        let mut punch_frames = Vec::new();
        for c in 0..360 {
            let mut buf = Vec::with_capacity(800);
            for k in 0..800 {
                buf.push(v3_transient_program(sr, c * 800 + k).clamp(-1.0, 1.0));
            }
            power.push_samples(&buf);
            punch.push_samples(&buf);
            if c >= 60 {
                let pv = power.bands.iter().copied().fold(0.0f32, f32::max);
                let uv = punch.bands.iter().copied().fold(0.0f32, f32::max);
                power_peak = power_peak.max(pv);
                punch_peak = punch_peak.max(uv);
                power_sum += pv;
                punch_sum += uv;
                power_frames.push(pv);
                punch_frames.push(uv);
            }
        }
        assert_v3_legal(&power, "power");
        assert_v3_legal(&punch, "punch");
        let frame_count = power_frames.len();
        let p_mean = power_sum / frame_count as f32;
        let u_mean = punch_sum / frame_count as f32;
        power_frames.sort_by(|a, b| a.total_cmp(b));
        punch_frames.sort_by(|a, b| a.total_cmp(b));
        let p90_idx = ((frame_count - 1) as f32 * 0.90) as usize;
        let p90_power = power_frames[p90_idx];
        let p90_punch = punch_frames[p90_idx];
        println!(
            "DIAG v3 power/punch peaks={power_peak:.3}/{punch_peak:.3} p90={p90_power:.3}/{p90_punch:.3} means={p_mean:.3}/{u_mean:.3}"
        );
        assert!(
            punch_peak >= power_peak - 0.01,
            "punch should stay within the same soft-capped peak band: power={power_peak:.3}, punch={punch_peak:.3}"
        );
        assert!(
            p90_punch >= p90_power - 0.003,
            "punch upper envelope should stay at least level with power: power={p90_power:.3}, punch={p90_punch:.3}"
        );
        assert!(
            u_mean > p_mean + 0.01,
            "punch transient layer should visibly lift the envelope mean: power={p_mean:.3}, punch={u_mean:.3}"
        );

        // release_ms controls the falling ballistic: after a strong 55 Hz tone switches to a
        // quiet bed, release=30 ms must drop noticeably faster than release=220 ms.
        let mut fast = SpectrumProcessor::new_with_params(
            48_000,
            SpectrumParams {
                algorithm: SpectrumAlgorithm::Power,
                release_ms: 30.0,
                ..SpectrumParams::default()
            },
        );
        let mut slow = SpectrumProcessor::new_with_params(
            48_000,
            SpectrumParams {
                algorithm: SpectrumAlgorithm::Power,
                release_ms: 220.0,
                ..SpectrumParams::default()
            },
        );
        for c in 0..68 {
            let amp = if c < 60 { 0.7 } else { 0.01 };
            let mut buf = Vec::with_capacity(800);
            for k in 0..800 {
                let t = (c * 800 + k) as f32 / sr as f32;
                buf.push((2.0 * PI * 55.0 * t).sin() * amp);
            }
            fast.push_samples(&buf);
            slow.push_samples(&buf);
        }
        let fast_low = v3_band_peak_in_range(&fast, 30.0, 250.0);
        let slow_low = v3_band_peak_in_range(&slow, 30.0, 250.0);
        println!("DIAG v3 release fast={fast_low:.3} slow={slow_low:.3}");
        assert!(
            fast_low < slow_low * 0.6 && slow_low > 0.05,
            "release_ms must control falling ballistic: fast={fast_low:.3}, slow={slow_low:.3}"
        );
    }

    #[test]
    fn v3_light_music_does_not_fabricate_fake_bass() {
        let sr = 48_000usize;
        let notes = [440.0f32, 659.25, 880.0, 1318.5, 587.33, 783.99];
        let signal = move |idx: usize| -> f32 {
            let t = idx as f32 / sr as f32;
            let note_len = 0.75f32;
            let note_idx = (t / note_len).floor() as usize;
            let tn = t - note_idx as f32 * note_len;
            let f = notes[note_idx % notes.len()];
            let attack = (tn / 0.012).min(1.0);
            let env = attack * (-tn / 0.38).exp();
            let mut v = 0.0f32;
            for k in 1..=4u32 {
                let kf = k as f32;
                v += (2.0 * PI * f * kf * t).sin() * env / kf.powf(1.5);
            }
            v * 0.24 + (2.0 * PI * 1760.0 * t).sin() * 0.012
        };
        for algorithm in [
            SpectrumAlgorithm::Linear,
            SpectrumAlgorithm::Power,
            SpectrumAlgorithm::Punch,
        ] {
            let label = algorithm.as_str();
            let mut proc = SpectrumProcessor::new_with_params(48_000, v3_params(algorithm));
            let mut low_peak = 0.0f32;
            let mut low_sum = 0.0f32;
            let mut low_count = 0usize;
            let mut mid_peak = 0.0f32;
            for c in 0..300 {
                let mut buf = Vec::with_capacity(800);
                for k in 0..800 {
                    buf.push(signal(c * 800 + k).clamp(-1.0, 1.0));
                }
                proc.push_samples(&buf);
                if c >= 90 {
                    low_peak = low_peak.max(v3_band_peak_in_range(&proc, 30.0, 250.0));
                    mid_peak = mid_peak.max(v3_band_peak_in_range(&proc, 350.0, 1_800.0));
                    for (b, &v) in proc.bands.iter().enumerate() {
                        if proc.band_specs[b].center_hz <= 250.0 {
                            low_sum += v;
                            low_count += 1;
                        }
                    }
                }
            }
            let low_mean = low_sum / low_count.max(1) as f32;
            println!(
                "DIAG v3 light {label}: low_peak={low_peak:.4} low_mean={low_mean:.4} mid_peak={mid_peak:.3}"
            );
            assert_v3_legal(&proc, label);
            assert!(
                low_peak < 0.05 && low_mean < 0.01,
                "{label}: light music must not fabricate low bass: low_peak={low_peak:.4}, low_mean={low_mean:.4}"
            );
            assert!(
                mid_peak >= 0.35,
                "{label}: real mid notes must remain visible, got {mid_peak:.3}"
            );
        }
    }

    #[test]
    fn v3_pause_silence_gate_recovers_to_strict_zero_for_all_algorithms() {
        let sr = 48_000usize;
        for algorithm in [
            SpectrumAlgorithm::Linear,
            SpectrumAlgorithm::Power,
            SpectrumAlgorithm::Punch,
        ] {
            let label = algorithm.as_str();
            let mut proc = SpectrumProcessor::new_with_params(48_000, v3_params(algorithm));
            for c in 0..20usize {
                let mut buf = Vec::with_capacity(800);
                for k in 0..800 {
                    let t = (c * 800 + k) as f32 / sr as f32;
                    buf.push(
                        (2.0 * PI * 90.0 * t).sin() * 0.6
                            + (2.0 * PI * 1000.0 * t).sin() * 0.4,
                    );
                }
                proc.push_samples(&buf);
            }
            assert!(
                proc.bands.iter().copied().fold(0.0f32, f32::max) > 0.5,
                "{label}: active signal should be visible"
            );
            for _ in 0..18 {
                proc.step_silence();
            }
            let max_band = proc.bands.iter().copied().fold(0.0f32, f32::max);
            let pulse = proc.k_fast;
            assert!(
                max_band < 0.05 && pulse < 0.05,
                "{label}: expected near-zero display within 300 ms of pause: max_band={max_band:.3}, pulse={pulse:.3}"
            );
            for _ in 0..150 {
                proc.step_silence();
            }
            assert!(
                proc.is_fully_settled_silent(),
                "{label}: expected fully settled silent state"
            );
            assert!(proc.bands.iter().all(|&v| v == 0.0));
            assert!(proc.peaks.iter().all(|&v| v == 0.0));
            assert_eq!(proc.k_fast, 0.0);
            assert_eq!(proc.k_body, 0.0);
        }
    }

    #[test]
    fn v3_smooth3tap_matches_weights_and_processor_toggle() {
        let mut v = [0.0f32; NUM_BANDS];
        v[10] = 1.0;
        v[20] = 0.25;
        v[21] = 0.6;
        let out = smooth3tap(&v);
        assert!((out[0] - (v[0] * 0.9 + v[1] * 0.1)).abs() < 1e-7);
        for b in 1..NUM_BANDS - 1 {
            let expect = v[b - 1] * 0.1 + v[b] * 0.8 + v[b + 1] * 0.1;
            assert!((out[b] - expect).abs() < 1e-7, "band {b}");
        }
        assert!(
            (out[NUM_BANDS - 1] - (v[NUM_BANDS - 1] * 0.9 + v[NUM_BANDS - 2] * 0.1)).abs()
                < 1e-7
        );
        assert!((out[10] - 0.8).abs() < 1e-7);
        assert!((out[9] - 0.1).abs() < 1e-7);
        assert!((out[11] - 0.1).abs() < 1e-7);

        let sr = 48_000usize;
        let mut off =
            SpectrumProcessor::new_with_params(48_000, v3_params(SpectrumAlgorithm::Power));
        let mut on = SpectrumProcessor::new_with_params(
            48_000,
            SpectrumParams {
                smooth3tap: true,
                ..v3_params(SpectrumAlgorithm::Power)
            },
        );
        let mut max_diff = 0.0f32;
        for c in 0..120 {
            let mut buf = Vec::with_capacity(800);
            for k in 0..800 {
                buf.push(v3_kick_with_weak_valley(sr, c * 800 + k).clamp(-1.0, 1.0));
            }
            off.push_samples(&buf);
            on.push_samples(&buf);
            if c >= 80 {
                for b in 0..NUM_BANDS {
                    max_diff = max_diff.max((off.bands[b] - on.bands[b]).abs());
                }
            }
        }
        assert_v3_legal(&on, "smooth3tap");
        assert!(max_diff > 0.0001, "smooth3tap toggle must alter mapped bars");
        assert!(max_diff <= 0.31, "3-tap must stay local and light, got {max_diff:.3}");
    }

    #[test]
    fn v3_hot_update_params_are_clamped_and_switch_algorithms() {
        let dirty = SpectrumParams {
            algorithm: SpectrumAlgorithm::Punch,
            gamma: 99.0,
            floor: -5.0,
            tilt: 99.0,
            bass_boost: 99.0,
            release_ms: 999.0,
            gain: 0.01,
            smooth3tap: true,
        };
        let mut proc = SpectrumProcessor::new(48_000);
        assert_eq!(proc.params().algorithm, SpectrumAlgorithm::Power);
        let applied = proc.set_params(dirty);
        assert_eq!(applied.algorithm, SpectrumAlgorithm::Punch);
        assert!((applied.gamma - 3.2).abs() < 1e-6);
        assert_eq!(applied.floor, 0.0);
        assert!((applied.tilt - 4.0).abs() < 1e-6);
        assert!((applied.bass_boost - 14.0).abs() < 1e-6);
        assert!((applied.release_ms - 220.0).abs() < 1e-6);
        assert!((applied.gain - 0.6).abs() < 1e-6);
        assert!(applied.smooth3tap);

        // Hot-switching algorithms mid-stream produces legal output immediately (all envelopes
        // are updated every frame).
        let sr = 48_000usize;
        let mut proc = SpectrumProcessor::new(48_000);
        for c in 0..160 {
            if c == 100 {
                proc.set_params(v3_params(SpectrumAlgorithm::Punch));
            }
            let mut buf = Vec::with_capacity(800);
            for k in 0..800 {
                buf.push(v3_transient_program(sr, c * 800 + k).clamp(-1.0, 1.0));
            }
            proc.push_samples(&buf);
            if c >= 100 {
                assert_v3_legal(&proc, "hot-switch punch");
            }
        }
        let mut linear = SpectrumProcessor::new(48_000);
        linear.set_params(v3_params(SpectrumAlgorithm::Linear));
        for c in 0..90 {
            let mut buf = Vec::with_capacity(800);
            for k in 0..800 {
                buf.push(v3_transient_program(sr, c * 800 + k).clamp(-1.0, 1.0));
            }
            linear.push_samples(&buf);
        }
        assert_v3_legal(&linear, "hot-switch linear");
    }
}
