use crate::audio::{SharedSpectrum, SpectrumSnapshot, HISTORY_FRAMES, NUM_BANDS};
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

const FFT_SIZE: usize = 2048;
const MIN_FREQ_HZ: f32 = 28.0;
const MAX_FREQ_HZ: f32 = 16_000.0;
const WAVE_FORMAT_PCM_TAG: u16 = 1;
const WAVE_FORMAT_IEEE_FLOAT_TAG: u16 = 3;
const WAVE_FORMAT_EXTENSIBLE_TAG: u16 = 0xFFFE;

// {a45c254e-df1c-4efd-8020-67d146a850e0}, pid 14
const PKEY_DEVICE_FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
    pid: 14,
};

pub struct SpectrumProcessor {
    fft: Arc<dyn Fft<f32>>,
    hann_window: Vec<f32>,
    ring_buf: Vec<f32>,
    ring_pos: usize,
    fft_scratch: Vec<Complex<f32>>,
    magnitudes: Vec<f32>,
    sample_rate: u32,
    bands: [f32; NUM_BANDS],
    peaks: [f32; NUM_BANDS],
    peak_vel: [f32; NUM_BANDS],
    trails: [f32; NUM_BANDS],
    history: [[f32; NUM_BANDS]; HISTORY_FRAMES],
    agc_envelope: f32,
    silence_frames: u32,
    pub device_id: String,
    pub device_name: String,
}

impl SpectrumProcessor {
    pub fn new(sample_rate: u32) -> Self {
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(FFT_SIZE);
        let hann_window: Vec<f32> = (0..FFT_SIZE)
            .map(|i| {
                let phase = (2.0 * PI * i as f32) / (FFT_SIZE as f32 - 1.0);
                0.5 * (1.0 - phase.cos())
            })
            .collect();
        Self {
            fft,
            hann_window,
            ring_buf: vec![0.0; FFT_SIZE],
            ring_pos: 0,
            fft_scratch: vec![Complex::new(0.0, 0.0); FFT_SIZE],
            magnitudes: vec![0.0; FFT_SIZE / 2],
            sample_rate: sample_rate.max(8_000),
            bands: [0.0; NUM_BANDS],
            peaks: [0.0; NUM_BANDS],
            peak_vel: [0.0; NUM_BANDS],
            trails: [0.0; NUM_BANDS],
            history: [[0.0; NUM_BANDS]; HISTORY_FRAMES],
            agc_envelope: 0.25,
            silence_frames: 150,
            device_id: String::new(),
            device_name: "默认输出设备".to_string(),
        }
    }

    #[allow(dead_code)]
    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        self.sample_rate = sample_rate.max(8_000);
    }

    /// Push mono PCM samples (-1.0..1.0) into the ring buffer and update the FFT spectrum.
    pub fn push_samples(&mut self, samples: &[f32]) -> bool {
        if samples.is_empty() {
            return false;
        }
        let mut energy_acc = 0.0f32;
        for &s in samples {
            let clamped = if s.is_finite() {
                s.clamp(-2.0, 2.0)
            } else {
                0.0
            };
            self.ring_buf[self.ring_pos] = clamped;
            self.ring_pos = (self.ring_pos + 1) % FFT_SIZE;
            energy_acc += clamped * clamped;
        }

        let rms = (energy_acc / samples.len() as f32).sqrt();
        if rms < 0.00025 {
            self.silence_frames = self.silence_frames.saturating_add(1);
            self.decay_step(rms);
            return false;
        }

        self.silence_frames = 0;
        self.compute_fft_bands(rms);
        true
    }

    /// Advance smooth decay when WASAPI delivers zero packets during silence.
    pub fn step_silence(&mut self) {
        self.silence_frames = self.silence_frames.saturating_add(1);
        self.decay_step(0.0);
    }

    fn decay_step(&mut self, rms: f32) {
        for i in 0..NUM_BANDS {
            self.bands[i] *= 0.84;
            if self.bands[i] < 0.001 {
                self.bands[i] = 0.0;
            }
            self.peak_vel[i] += 0.0018;
            self.peaks[i] = (self.peaks[i] - self.peak_vel[i]).max(self.bands[i]);
            if self.peaks[i] <= 0.001 {
                self.peaks[i] = 0.0;
                self.peak_vel[i] = 0.0;
            }
            self.trails[i] *= 0.91;
            if self.trails[i] < 0.001 {
                self.trails[i] = 0.0;
            }
        }
        self.push_history();
        self.agc_envelope = (self.agc_envelope * 0.992).max(0.12);
        let _ = rms;
    }

    fn compute_fft_bands(&mut self, rms: f32) {
        for i in 0..FFT_SIZE {
            let idx = (self.ring_pos + i) % FFT_SIZE;
            self.fft_scratch[i] = Complex::new(self.ring_buf[idx] * self.hann_window[i], 0.0);
        }
        self.fft.process(&mut self.fft_scratch);

        // Hann window coherent gain compensation (2.0 / FFT_SIZE)
        let norm = 2.0 / FFT_SIZE as f32;
        let half = FFT_SIZE / 2;
        for bin in 0..half {
            self.magnitudes[bin] = self.fft_scratch[bin].norm() * norm;
        }

        let nyquist = (self.sample_rate as f32) * 0.5;
        let max_freq = MAX_FREQ_HZ.min(nyquist * 0.95).max(MIN_FREQ_HZ + 200.0);
        let freq_per_bin = self.sample_rate as f32 / FFT_SIZE as f32;

        let mut raw_bands = [0.0f32; NUM_BANDS];
        let mut frame_peak = 0.001f32;

        for b in 0..NUM_BANDS {
            let t0 = b as f32 / NUM_BANDS as f32;
            let t1 = (b + 1) as f32 / NUM_BANDS as f32;
            let f0 = MIN_FREQ_HZ * (max_freq / MIN_FREQ_HZ).powf(t0);
            let f1 = MIN_FREQ_HZ * (max_freq / MIN_FREQ_HZ).powf(t1);

            let bin_f0 = (f0 / freq_per_bin).clamp(1.0, (half - 2) as f32);
            let bin_f1 = (f1 / freq_per_bin).clamp(bin_f0 + 0.2, (half - 1) as f32);

            let lo = bin_f0.floor() as usize;
            let hi = bin_f1.ceil() as usize;

            let mag = if hi <= lo + 1 {
                // Sub-bin linear interpolation for tight low-frequency spacing
                let frac = bin_f0 - lo as f32;
                let m0 = self.magnitudes[lo];
                let m1 = self.magnitudes[(lo + 1).min(half - 1)];
                m0 + (m1 - m0) * frac
            } else {
                // Blend RMS and max inside the logarithmic band for crisp transients
                let mut sum_sq = 0.0f32;
                let mut max_m = 0.0f32;
                let count = (hi - lo).max(1) as f32;
                for k in lo..hi {
                    let m = self.magnitudes[k];
                    sum_sq += m * m;
                    if m > max_m {
                        max_m = m;
                    }
                }
                let band_rms = (sum_sq / count).sqrt();
                band_rms * 0.6 + max_m * 0.4
            };

            // Perceptual spectral tilt: gently tame sub-bass boom, boost mid/treble air
            let center_f = (f0 * f1).sqrt();
            let tilt = if center_f < 100.0 {
                0.72 + 0.28 * (center_f / 100.0)
            } else {
                1.0 + 0.42 * (center_f / 100.0).log10().clamp(0.0, 2.2)
            };

            let weighted = mag * tilt;
            raw_bands[b] = weighted;
            if weighted > frame_peak {
                frame_peak = weighted;
            }
        }

        // Soft AGC envelope: adapts quickly upward, slowly downward
        if frame_peak > self.agc_envelope {
            self.agc_envelope += (frame_peak - self.agc_envelope) * 0.22;
        } else {
            self.agc_envelope += (frame_peak - self.agc_envelope) * 0.015;
        }
        let agc_ref = self.agc_envelope.max(0.012);

        for b in 0..NUM_BANDS {
            let ratio = (raw_bands[b] / agc_ref).clamp(0.0, 2.5);
            // Smooth logarithmic compression into [0..1]
            let db_val = (1.0 + ratio * 16.0).ln() / (1.0 + 16.0f32).ln();
            let target = db_val.clamp(0.0, 1.0).powf(0.92);

            let prev = self.bands[b];
            if target > prev {
                self.bands[b] = prev + (target - prev) * 0.52;
            } else {
                self.bands[b] = prev + (target - prev) * 0.16;
            }

            if self.bands[b] >= self.peaks[b] {
                self.peaks[b] = self.bands[b];
                self.peak_vel[b] = 0.0;
            } else {
                self.peak_vel[b] += 0.0014;
                self.peaks[b] = (self.peaks[b] - self.peak_vel[b]).max(self.bands[b]);
            }

            if self.bands[b] > self.trails[b] {
                self.trails[b] = self.bands[b];
            } else {
                self.trails[b] = (self.trails[b] * 0.945).max(self.bands[b]);
            }
        }

        self.push_history();
        let _ = rms;
    }

    fn push_history(&mut self) {
        for i in (1..HISTORY_FRAMES).rev() {
            self.history[i] = self.history[i - 1];
        }
        self.history[0] = self.bands;
    }

    pub fn snapshot(&self, rms: f32) -> SpectrumSnapshot {
        let bass = average_slice(&self.bands[0..8]);
        let mid = average_slice(&self.bands[8..26]);
        let treble = average_slice(&self.bands[26..NUM_BANDS]);
        let is_silent = self.silence_frames > 110 && bass < 0.015 && mid < 0.015;
        SpectrumSnapshot {
            bands: self.bands,
            peaks: self.peaks,
            trails: self.trails,
            history: self.history,
            bass_energy: bass,
            mid_energy: mid,
            treble_energy: treble,
            rms,
            is_silent,
            sample_rate: self.sample_rate,
            device_id: self.device_id.clone(),
            device_name: self.device_name.clone(),
        }
    }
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
    } else if tag == WAVE_FORMAT_EXTENSIBLE_TAG
        && wfx.cbSize as usize >= 22
    {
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

pub fn spawn_loopback_thread(shared: SharedSpectrum) {
    thread::Builder::new()
        .name("lumen-wasapi-loopback".to_string())
        .spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            loop {
                let res = run_capture_session(&shared);
                if let Err(err) = res {
                    let _ = err;
                }
                thread::sleep(Duration::from_millis(120));
            }
        })
        .ok();
}

unsafe fn run_capture_session(shared: &SharedSpectrum) -> windows::core::Result<()> {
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

    let mut processor = SpectrumProcessor::new(sample_rate);
    processor.device_id = active_id.clone();
    processor.device_name = device_name;
    let mut mono_buf = Vec::<f32>::with_capacity(4096);
    let mut last_packet_at = Instant::now();
    let mut last_device_check = Instant::now();

    loop {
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

        let mut got_audio = false;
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

            mono_buf.clear();
            let is_silent_flag = (flags & 0x2) != 0; // AUDCLNT_BUFFERFLAGS_SILENT
            if num_frames > 0 && !data_ptr.is_null() && !is_silent_flag {
                let ch = channels as usize;
                match sample_fmt {
                    SampleFormat::Float32 => {
                        let slice = std::slice::from_raw_parts(
                            data_ptr as *const f32,
                            num_frames as usize * ch,
                        );
                        for frame in slice.chunks_exact(ch) {
                            let sum: f32 = frame.iter().copied().sum();
                            mono_buf.push(sum / ch as f32);
                        }
                    }
                    SampleFormat::Pcm16 => {
                        let slice = std::slice::from_raw_parts(
                            data_ptr as *const i16,
                            num_frames as usize * ch,
                        );
                        for frame in slice.chunks_exact(ch) {
                            let sum: f32 = frame.iter().map(|&v| v as f32 / 32768.0).sum();
                            mono_buf.push(sum / ch as f32);
                        }
                    }
                    SampleFormat::Unsupported => {}
                }
            }

            let _ = capture_client.ReleaseBuffer(num_frames);

            if !mono_buf.is_empty() {
                let rms = (mono_buf.iter().map(|v| v * v).sum::<f32>()
                    / mono_buf.len() as f32)
                    .sqrt();
                processor.push_samples(&mono_buf);
                *shared.lock() = processor.snapshot(rms);
                got_audio = true;
                last_packet_at = Instant::now();
            }

            packet_len = capture_client.GetNextPacketSize().unwrap_or(0);
        }

        if !got_audio && last_packet_at.elapsed() >= Duration::from_millis(16) {
            processor.step_silence();
            *shared.lock() = processor.snapshot(0.0);
            last_packet_at = Instant::now();
        }

        // Seamlessly detect default audio output hot-swap (headphones / Bluetooth / monitor audio)
        if !active_id.is_empty() && last_device_check.elapsed() >= Duration::from_millis(350) {
            last_device_check = Instant::now();
            if let Ok(cur_dev) = enumerator.GetDefaultAudioEndpoint(eRender, eConsole) {
                let cur_id = query_device_id(&cur_dev);
                if !cur_id.is_empty() && cur_id != active_id {
                    let _ = audio_client.Stop();
                    return Ok(());
                }
            }
        }
        thread::sleep(Duration::from_millis(10));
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
        let mut sine_low = Vec::with_capacity(4096);
        for i in 0..4096 {
            let t = i as f32 / sr as f32;
            sine_low.push((2.0 * PI * 440.0 * t).sin() * 0.5);
        }
        for chunk in sine_low.chunks(512) {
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
        let mut sine_high = Vec::with_capacity(4096);
        for i in 0..4096 {
            let t = i as f32 / sr as f32;
            sine_high.push((2.0 * PI * 3200.0 * t).sin() * 0.5);
        }
        for chunk in sine_high.chunks(512) {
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
        assert!(silent_snap.bands.iter().all(|&b| b < 0.01));
    }
}
