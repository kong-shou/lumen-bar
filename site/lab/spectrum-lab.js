/*
 * LumenBar Spectrum Lab — offline DSP engine for the v3 「孤峰山脉」 architecture.
 *
 * Mirrors the v3 mapping in src/audio/capture.rs in plain JS so the browser demo can
 * pre-compute the same track through the three owner-approved lone-peak algorithms:
 *   linear — fixed default EQ (Tilt 0 + Bass +7 dB shelf) + shared linear P90 reference
 *   power  — live Tilt/Bass → shared P90 reference → 0.30 compression → Floor/Gamma
 *   punch  — power + per-band fast/slow positive envelope transient layer
 *
 * No dependencies. Works from file:// and from Node (module.exports).
 */
(function (root) {
  'use strict';

  const PI = Math.PI;
  const NUM_BANDS = 48;
  const FFT_LOW_SIZE = 8192;
  const FFT_MAIN_SIZE = 4096;
  const FFT_FLUX_SIZE = 1024;
  const MIN_FREQ_HZ = 30.0;
  const MAX_FREQ_HZ = 16000.0;
  const BAND_HIST_LEN = 108;
  const REF_HIST_LEN = 512;
  const FLUX_HIST_LEN = 240;
  const BH_A0 = 0.35875, BH_A1 = 0.48829, BH_A2 = 0.14128, BH_A3 = 0.01168;
  const BUTTER4_Q1 = 0.541196100146197;
  const BUTTER4_Q2 = 1.3065629648763766;

  // ---- v3 「孤峰山脉」 mapping constants (mirror capture.rs / config.rs) ----
  const V3_PARAMS = Object.freeze({
    gamma: 1.85,
    floor: 0.08,
    tilt: 0.0,
    bassBoost: 7.0,
    releaseMs: 75.0,
    gain: 1.25,
    smooth3tap: false,
  });
  const BASS_FULL_HZ = 130.0;
  const BASS_FADE_HZ = 320.0;
  const TILT_REF_HZ = 32.0;
  const REF_PERCENTILE = 0.90;
  const LIN_REF_TARGET = 0.90;
  const POW_REF_TARGET = 1.00;
  const REF_POWER = 0.30;
  const SOFT_KNEE = 0.86;
  const SOFT_CAP = 0.92;
  const ABSOLUTE_CAP = 0.98;
  const LINEAR_GATE = 0.02;
  const LINEAR_SPAN = 0.98;
  const PUNCH_TRANS_SCALE = 2.4;
  const PUNCH_GAIN = 0.62;
  const PUNCH_GATE_SPAN = 0.32;
  const PEAK_HOLD_SECS = 0.140;

  const MODE_DEFS = [
    {
      id: 'linear',
      label: 'Linear',
      sub: '线性山脉',
      badge: '固定默认 EQ · 共享 P90',
      accent: '#5fc8ff',
      summary: '线性幅度 + 轻底噪门 · 干净诚实',
    },
    {
      id: 'power',
      label: 'Power',
      sub: '幂次孤峰',
      badge: '默认 · 孤峰山脉',
      accent: '#41e6c2',
      summary: 'Floor / Gamma 扩张 · 弱音贴地、强峰孤立',
    },
    {
      id: 'punch',
      label: 'Punch',
      sub: '瞬态爆发',
      badge: 'Power + 快慢包络瞬态',
      accent: '#f3d36b',
      summary: '逐带瞬态余量注入 · 拍点更炸、回落更脆',
    },
  ];

  function clamp(x, a, b) { return x < a ? a : (x > b ? b : x); }
  function clamp01(x) { return x < 0 ? 0 : (x > 1 ? 1 : x); }
  function smoothstep(e0, e1, x) {
    if (Math.abs(e1 - e0) < 1e-6) return x >= e1 ? 1.0 : 0.0;
    const t = clamp((x - e0) / (e1 - e0), 0, 1);
    return t * t * (3 - 2 * t);
  }
  function smooth01(x) {
    const t = clamp01(x);
    return t * t * (3 - 2 * t);
  }
  function softTop(u, knee, cap) {
    if (u <= knee) return Math.max(0, u);
    const span = Math.max(cap - knee, 1e-4);
    return knee + span * (1 - Math.exp(-(u - knee) / span));
  }
  function expAlpha(dt, tau) {
    if (tau <= 1e-5) return 1.0;
    return clamp(1 - Math.exp(-dt / tau), 0, 1);
  }
  function approach(prev, target, attackAlpha, releaseAlpha) {
    return prev + (target - prev) * (target > prev ? attackAlpha : releaseAlpha);
  }
  function hzToErb(hz) { return 21.4 * Math.log10(1 + 0.00437 * hz); }
  function erbToHz(e) { return (Math.pow(10, e / 21.4) - 1) / 0.00437; }
  function bassBoostMask(freqHz) {
    if (!(freqHz > BASS_FULL_HZ)) return 1.0;
    if (freqHz >= BASS_FADE_HZ) return 0.0;
    const t = (freqHz - BASS_FULL_HZ) / (BASS_FADE_HZ - BASS_FULL_HZ);
    return 0.5 * (1 + Math.cos(PI * t));
  }
  function eqGainLin(freqHz, tiltDbPerOct, bassBoostDb) {
    const oct = Math.log2(Math.max(freqHz, 1e-6) / TILT_REF_HZ);
    return Math.pow(10, (tiltDbPerOct * oct + bassBoostDb * bassBoostMask(freqHz)) / 20);
  }

  // In-place quickselect; returns k-th smallest (0-based) in scratch[0..n).
  function quickSelect(a, n, k) {
    let lo = 0, hi = n - 1;
    while (lo < hi) {
      const pivot = a[(lo + hi) >> 1];
      let i = lo, j = hi;
      while (i <= j) {
        while (a[i] < pivot) i++;
        while (a[j] > pivot) j--;
        if (i <= j) {
          const t = a[i]; a[i] = a[j]; a[j] = t;
          i++; j--;
        }
      }
      if (k <= j) hi = j;
      else if (k >= i) lo = i;
      else break;
    }
    return a[k];
  }
  function percentileRow(buf, offset, n, pct, scratch) {
    for (let i = 0; i < n; i++) scratch[i] = buf[offset + i];
    const idx = Math.round((n - 1) * clamp(pct, 0, 1));
    return quickSelect(scratch, n, clamp(idx, 0, n - 1));
  }
  function percentileInterpolated(buf, n, pct, scratch) {
    const work = scratch.subarray(0, n);
    work.set(buf.subarray(0, n));
    work.sort();
    const rank = Math.max(0, (n - 1) * clamp(pct, 0, 1));
    const r0 = Math.min(n - 1, Math.floor(rank));
    const r1 = Math.min(n - 1, r0 + 1);
    return work[r0] + (work[r1] - work[r0]) * (rank - r0);
  }

  // ---- FFT (iterative radix-2, in-place) ----
  class FFT {
    constructor(n) {
      this.n = n;
      const bits = Math.round(Math.log2(n));
      this.rev = new Uint32Array(n);
      for (let i = 0; i < n; i++) {
        let r = 0, x = i;
        for (let b = 0; b < bits; b++) { r = (r << 1) | (x & 1); x >>>= 1; }
        this.rev[i] = r;
      }
      this.cosT = new Float32Array(n >> 1);
      this.sinT = new Float32Array(n >> 1);
      for (let i = 0; i < (n >> 1); i++) {
        this.cosT[i] = Math.cos(2 * PI * i / n);
        this.sinT[i] = -Math.sin(2 * PI * i / n);
      }
      this.re = new Float32Array(n);
      this.im = new Float32Array(n);
    }
    run() {
      const n = this.n, re = this.re, im = this.im, rev = this.rev, cosT = this.cosT, sinT = this.sinT;
      for (let i = 0; i < n; i++) {
        const j = rev[i];
        if (j > i) {
          let t = re[i]; re[i] = re[j]; re[j] = t;
          t = im[i]; im[i] = im[j]; im[j] = t;
        }
      }
      for (let len = 2; len <= n; len <<= 1) {
        const half = len >> 1, step = n / len;
        for (let i = 0; i < n; i += len) {
          for (let j = 0; j < half; j++) {
            const tw = j * step;
            const c = cosT[tw], s = sinT[tw];
            const a = i + j, b = a + half;
            const tr = re[b] * c - im[b] * s;
            const ti = re[b] * s + im[b] * c;
            re[b] = re[a] - tr; im[b] = im[a] - ti;
            re[a] += tr; im[a] += ti;
          }
        }
      }
    }
  }

  // ---- Biquads / conditioning (f64 state, Direct Form II Transposed) ----
  class Biquad {
    constructor(b0, b1, b2, a1, a2) {
      this.b0 = b0; this.b1 = b1; this.b2 = b2; this.a1 = a1; this.a2 = a2;
      this.z1 = 0; this.z2 = 0;
    }
    static highpass(sr, cutoff, q) {
      const fc = clamp(cutoff, 5.0, sr * 0.45);
      const w0 = 2 * PI * fc / sr;
      const cosW = Math.cos(w0), alpha = Math.sin(w0) / (2 * Math.max(q, 0.1));
      const a0 = 1 + alpha;
      return new Biquad(((1 + cosW) * 0.5) / a0, -(1 + cosW) / a0, ((1 + cosW) * 0.5) / a0,
        (-2 * cosW) / a0, (1 - alpha) / a0);
    }
    static lowpass(sr, cutoff, q) {
      const fc = clamp(cutoff, 5.0, sr * 0.45);
      const w0 = 2 * PI * fc / sr;
      const cosW = Math.cos(w0), alpha = Math.sin(w0) / (2 * Math.max(q, 0.1));
      const a0 = 1 + alpha;
      return new Biquad(((1 - cosW) * 0.5) / a0, (1 - cosW) / a0, ((1 - cosW) * 0.5) / a0,
        (-2 * cosW) / a0, (1 - alpha) / a0);
    }
    process(x) {
      const y = this.b0 * x + this.z1;
      this.z1 = this.b1 * x - this.a1 * y + this.z2;
      this.z2 = this.b2 * x - this.a2 * y;
      return y;
    }
  }
  class Butter4 {
    constructor(sr, fc, lowpass) {
      if (lowpass) {
        this.s1 = Biquad.lowpass(sr, fc, BUTTER4_Q1);
        this.s2 = Biquad.lowpass(sr, fc, BUTTER4_Q2);
      } else {
        this.s1 = Biquad.highpass(sr, fc, BUTTER4_Q1);
        this.s2 = Biquad.highpass(sr, fc, BUTTER4_Q2);
      }
    }
    process(x) { return this.s2.process(this.s1.process(x)); }
  }
  class ChannelConditioner {
    constructor(sr) {
      this.dcR = Math.exp(-2 * PI * 7.64 / sr);
      this.px = 0; this.py = 0;
      this.hpf = new Butter4(sr, 30.0, false);
      this.lpf = new Butter4(sr, Math.min(16000.0, sr * 0.44), true);
    }
    process(x) {
      const d = x - this.px + this.dcR * this.py;
      this.px = x; this.py = d;
      return this.lpf.process(this.hpf.process(d));
    }
  }
  class KickBranch {
    constructor(sr, fLo, fHi, tau, theta, range) {
      this.hpf = new Butter4(sr, fLo, false);
      this.lpf = new Butter4(sr, Math.min(fHi, sr * 0.44), true);
      this.envSq = 0;
      this.envAlpha = 1 - Math.exp(-1 / (tau * sr));
      this.slowRef = 0.015;
      this.theta = theta;
      this.range = range;
    }
    step(x) {
      const bp = this.lpf.process(this.hpf.process(x));
      this.envSq += this.envAlpha * (bp * bp - this.envSq);
      return this.envSq;
    }
    contrast(peakSq, dt) {
      const e = Math.sqrt(peakSq);
      const tau = e > this.slowRef ? 0.90 : 0.30;
      this.slowRef += (e - this.slowRef) * expAlpha(dt, tau);
      const refV = Math.max(this.slowRef, 0.008);
      const dbRatio = 20 * Math.log10((e + 1e-6) / refV);
      const levelGate = smoothstep(0.004, 0.016, e);
      return clamp((dbRatio - this.theta) / this.range, 0, 1) * levelGate;
    }
  }

  function buildBandSpecs(sr) {
    const erbMin = hzToErb(MIN_FREQ_HZ);
    const erbMax = hzToErb(Math.max(Math.min(MAX_FREQ_HZ, sr * 0.5 * 0.94), MIN_FREQ_HZ + 200));
    const dfLow = sr / FFT_LOW_SIZE;
    const dfMain = sr / FFT_MAIN_SIZE;
    const halfLow = FFT_LOW_SIZE >> 1;
    const halfMain = FFT_MAIN_SIZE >> 1;
    const specs = [];
    for (let b = 0; b < NUM_BANDS; b++) {
      const e0 = erbMin + (b / NUM_BANDS) * (erbMax - erbMin);
      const e1 = erbMin + ((b + 1) / NUM_BANDS) * (erbMax - erbMin);
      const f0 = erbToHz(e0), f1 = erbToHz(e1);
      const centerHz = Math.sqrt(f0 * f1);

      const lowBinF0 = clamp(f0 / dfLow, 1.0, halfLow - 2);
      const lowBinF1 = clamp(f1 / dfLow, lowBinF0 + 0.1, halfLow - 1);
      const lowLo = Math.max(1, Math.floor(lowBinF0 - 0.5));
      const lowHi = Math.min(halfLow - 1, Math.ceil(lowBinF1 + 0.5));

      const mainBinF0 = clamp(f0 / dfMain, 1.0, halfMain - 2);
      const mainBinF1 = clamp(f1 / dfMain, mainBinF0 + 0.1, halfMain - 1);
      const mainLo = Math.max(1, Math.floor(mainBinF0 - 0.5));
      const mainHi = Math.min(halfMain - 1, Math.ceil(mainBinF1 + 0.5));

      const lowBlend = 1 - smoothstep(100.0, 220.0, centerHz);

      const isUhf = centerHz >= 8000.0;
      const floorMargin = isUhf ? 7.0 : 4.0;
      const gateWidth = isUhf ? 16.0 : 12.0;
      const spectralSubHF = centerHz >= 2000.0;
      const eqOct = Math.log2(Math.max(centerHz, 1e-6) / TILT_REF_HZ);
      const bassMask = bassBoostMask(centerHz);
      const eqFixed = eqGainLin(centerHz, 0.0, V3_PARAMS.bassBoost);

      specs.push({
        centerHz,
        lowLo, lowHi, lowBinF0, lowBinF1,
        mainLo, mainHi, mainBinF0, mainBinF1,
        lowBlend, floorMargin, gateWidth, spectralSubHF,
        eqOct, bassMask, eqFixed,
      });
    }
    return specs;
  }

  function makeWeights() {
    const winLow = new Float32Array(FFT_LOW_SIZE);
    let s2Low = 0;
    for (let i = 0; i < FFT_LOW_SIZE; i++) {
      const phi = 2 * PI * i / FFT_LOW_SIZE;
      const w = BH_A0 - BH_A1 * Math.cos(phi) + BH_A2 * Math.cos(2 * phi) - BH_A3 * Math.cos(3 * phi);
      winLow[i] = w; s2Low += w * w;
    }
    const winMain = new Float32Array(FFT_MAIN_SIZE);
    let s2Main = 0;
    for (let i = 0; i < FFT_MAIN_SIZE; i++) {
      const w = 0.5 * (1 - Math.cos(2 * PI * i / FFT_MAIN_SIZE));
      winMain[i] = w; s2Main += w * w;
    }
    const winFlux = new Float32Array(FFT_FLUX_SIZE);
    let s1Flux = 0;
    for (let i = 0; i < FFT_FLUX_SIZE; i++) {
      const w = 0.5 * (1 - Math.cos(2 * PI * i / FFT_FLUX_SIZE));
      winFlux[i] = w; s1Flux += w;
    }
    return {
      winLow, winMain, winFlux,
      normLowPow: 1 / (0.25 * FFT_LOW_SIZE * s2Low),
      normMainPow: 1 / (0.25 * FFT_MAIN_SIZE * s2Main),
      normFluxAmp: 2 / Math.max(s1Flux, 1),
    };
  }

  function computeStereoPower(fft, win, Lc, Rc, end, outPower) {
    const n = win.length;
    const re = fft.re, im = fft.im;
    const start = end - n;
    for (let i = 0; i < n; i++) {
      const idx = start + i;
      const w = win[i];
      if (idx >= 0) { re[i] = Lc[idx] * w; im[i] = Rc[idx] * w; }
      else { re[i] = 0; im[i] = 0; }
    }
    fft.run();
    const half = n >> 1;
    outPower[0] = 0.5 * (re[0] * re[0] + im[0] * im[0]);
    for (let k = 1; k < half; k++) {
      const a = re[k], b = im[k], c = re[n - k], d = im[n - k];
      outPower[k] = 0.25 * (a * a + b * b + c * c + d * d);
    }
  }

  /**
   * Generator: yields progress in [0,1]; returns the analysis result.
   * left/right: Float32Array-ish channels at `sr` (ideally 48000).
   */
  function* analyzeBuffer(left, right, sr) {
    const nSamples = Math.min(left.length, right.length);
    const hop = Math.round(sr / 60);
    const dt = hop / sr;
    const frames = Math.floor(nSamples / hop);
    const specs = buildBandSpecs(sr);
    const W = makeWeights();

    const fftLow = new FFT(FFT_LOW_SIZE);
    const fftMain = new FFT(FFT_MAIN_SIZE);
    const fftFlux = new FFT(FFT_FLUX_SIZE);
    const powerLow = new Float32Array(FFT_LOW_SIZE >> 1);
    const powerMain = new Float32Array(FFT_MAIN_SIZE >> 1);

    const dfFlux = sr / FFT_FLUX_SIZE;
    const fluxLo = clamp(Math.floor(40.0 / dfFlux), 1, (FFT_FLUX_SIZE >> 1) - 4);
    const fluxHi = clamp(Math.ceil(150.0 / dfFlux), fluxLo + 1, (FFT_FLUX_SIZE >> 1) - 2);

    // ---------- 1. Analysis-copy conditioning ----------
    const Lc = new Float32Array(nSamples);
    const Rc = new Float32Array(nSamples);
    {
      const condL = new ChannelConditioner(sr);
      const condR = new ChannelConditioner(sr);
      const chunk = 24000;
      for (let start = 0; start < nSamples; start += chunk) {
        const end = Math.min(nSamples, start + chunk);
        for (let i = start; i < end; i++) {
          let l = left[i], r = right[i];
          if (!Number.isFinite(l)) l = 0; else l = clamp(l, -2, 2);
          if (!Number.isFinite(r)) r = 0; else r = clamp(r, -2, 2);
          Lc[i] = condL.process(l);
          Rc[i] = condR.process(r);
        }
        yield 0.16 * (end / nSamples);
      }
    }

    // ---------- State ----------
    const bandHist = new Float32Array(NUM_BANDS * BAND_HIST_LEN).fill(-72.0);
    let bandHistPos = 0, bandHistCount = 0, bandHistTick = 0;
    const noiseDb = new Float32Array(NUM_BANDS).fill(-66.0);

    const refHist = new Float32Array(REF_HIST_LEN);
    let refHistPos = 0, refHistCount = 0;

    const bandDbArr = new Float32Array(NUM_BANDS);
    const rawAmpArr = new Float32Array(NUM_BANDS);
    const lCleanArr = new Float32Array(NUM_BANDS);
    const gateArr = new Float32Array(NUM_BANDS);

    const kickSub = new KickBranch(sr, 45.0, 95.0, 0.009, 2.0, 8.0);
    const kickPunch = new KickBranch(sr, 95.0, 180.0, 0.008, 2.5, 7.0);
    const kickClick = new KickBranch(sr, 2000.0, 5000.0, 0.003, 3.0, 8.0);
    const fluxPrevLog = new Float32Array(FFT_FLUX_SIZE >> 1);
    const fluxCurLog = new Float32Array(FFT_FLUX_SIZE >> 1);
    const fluxHist = new Float32Array(FLUX_HIST_LEN);
    let fluxHistPos = 0, fluxHistCount = 0;
    const kickState = { kFast: 0, kBody: 0, refractory: 0, armed: true };

    const scratchPct = new Float32Array(Math.max(BAND_HIST_LEN, REF_HIST_LEN));
    const refScratchA = new Float32Array(REF_HIST_LEN);

    // v3 envelopes (all algorithms updated every frame so switching is seamless).
    const envLin = new Float32Array(NUM_BANDS);
    const envFast = new Float32Array(NUM_BANDS);
    const envSlow = new Float32Array(NUM_BANDS);
    const envPow = new Float32Array(NUM_BANDS);
    const envPunch = new Float32Array(NUM_BANDS);
    const linVals = new Float32Array(NUM_BANDS);
    const powVals = new Float32Array(NUM_BANDS);
    const punchVals = new Float32Array(NUM_BANDS);

    // Per-mode output storage & independent peak caps.
    const modeOrder = ['linear', 'power', 'punch'];
    const modes = {};
    const modeState = {};
    const stats = {};
    for (const id of modeOrder) {
      modes[id] = {
        bands: new Float32Array(frames * NUM_BANDS),
        peaks: new Float32Array(frames * NUM_BANDS),
      };
      modeState[id] = {
        peaks: new Float32Array(NUM_BANDS),
        vel: new Float32Array(NUM_BANDS),
        hang: new Float32Array(NUM_BANDS),
      };
      stats[id] = {
        sum: 0, count: 0, pin90: 0, pin97: 0, gapSum: 0, gapSep: 0,
        clsSum: [0, 0, 0], hist: new Uint32Array(100), vals: 0,
      };
    }
    const kFastArr = new Float32Array(frames);
    const kBodyArr = new Float32Array(frames);

    // v3 defaults (fixed in the lab; mirrors config defaults).
    const p = V3_PARAMS;
    const rel = p.releaseMs / 1000;
    const gainScale = p.gain / 1.25;
    const invSpan = 1 / (1 - p.floor);
    const eqLiveArr = new Float32Array(NUM_BANDS);
    for (let b = 0; b < NUM_BANDS; b++) {
      eqLiveArr[b] = eqGainLin(specs[b].centerHz, p.tilt, p.bassBoost);
    }

    const aLinAtk = expAlpha(dt, 0.006);
    const aLinRel = expAlpha(dt, 0.085);
    const aFastAtk = expAlpha(dt, 0.006);
    const aFastRel = expAlpha(dt, Math.max(0.012, rel / 2.6));
    const aSlowAtk = expAlpha(dt, 0.140);
    const aSlowRel = expAlpha(dt, Math.max(0.180, rel * 2.8));
    const aPowAtk = expAlpha(dt, 0.007);
    const aPowRel = expAlpha(dt, Math.max(0.012, rel / 3.0));
    const aPunchAtk = expAlpha(dt, 0.004);
    const aPunchRel = expAlpha(dt, Math.max(0.010, rel / 4.2));

    function computePowerBands(end) {
      computeStereoPower(fftLow, W.winLow, Lc, Rc, end, powerLow);
      computeStereoPower(fftMain, W.winMain, Lc, Rc, end, powerMain);
      for (let b = 0; b < NUM_BANDS; b++) {
        const spec = specs[b];
        let pLow = 0;
        if (spec.lowBlend > 0) {
          let sum = 0;
          for (let k = spec.lowLo; k <= spec.lowHi; k++) {
            const kf = k;
            const u = Math.max(0, Math.min(kf + 0.5, spec.lowBinF1) - Math.max(kf - 0.5, spec.lowBinF0));
            if (u > 0) sum += u * powerLow[k];
          }
          pLow = sum * W.normLowPow;
        }
        let pMain = 0;
        if (spec.lowBlend < 1) {
          let sum = 0;
          for (let k = spec.mainLo; k <= spec.mainHi; k++) {
            const kf = k;
            const u = Math.max(0, Math.min(kf + 0.5, spec.mainBinF1) - Math.max(kf - 0.5, spec.mainBinF0));
            if (u > 0) sum += u * powerMain[k];
          }
          pMain = sum * W.normMainPow;
        }
        const bandPow = (1 - spec.lowBlend) * pMain + spec.lowBlend * pLow;
        const calDb = 10 * Math.log10(Math.max(0, bandPow) + 1e-12);
        bandDbArr[b] = calDb;
        rawAmpArr[b] = Math.sqrt(Math.max(0, bandPow));
      }
    }

    function computeSuperflux(end) {
      const n = FFT_FLUX_SIZE;
      const re = fftFlux.re, im = fftFlux.im, win = W.winFlux;
      const start = end - n;
      for (let i = 0; i < n; i++) {
        const idx = start + i;
        if (idx >= 0) { re[i] = Lc[idx] * win[i]; im[i] = Rc[idx] * win[i]; }
        else { re[i] = 0; im[i] = 0; }
      }
      fftFlux.run();
      const half = n >> 1;
      fluxCurLog[0] = 0;
      for (let k = 1; k < half; k++) {
        const a = re[k], b = im[k], c = re[n - k], d = im[n - k];
        const p = 0.25 * (a * a + b * b + c * c + d * d);
        const mag = Math.sqrt(p) * W.normFluxAmp;
        fluxCurLog[k] = Math.log(1 + 10 * mag);
      }
      let acc = 0, cnt = 0;
      for (let k = fluxLo; k <= fluxHi; k++) {
        const pm = Math.max(fluxPrevLog[k - 1], fluxPrevLog[k], fluxPrevLog[k + 1]);
        const diff = Math.max(0, fluxCurLog[k] - pm);
        acc += diff; cnt++;
      }
      fluxPrevLog.set(fluxCurLog);
      const fluxNow = cnt > 0 ? acc / cnt : 0;
      fluxHist[fluxHistPos] = fluxNow;
      fluxHistPos = (fluxHistPos + 1) % FLUX_HIST_LEN;
      if (fluxHistCount < FLUX_HIST_LEN) fluxHistCount++;
      const p95 = Math.max(percentileRow(fluxHist, 0, fluxHistCount, 0.95, scratchPct), 0.06);
      return clamp(fluxNow / p95, 0, 1);
    }

    function updateKick(cSub, cPunch, cClick, cFlux) {
      const clickGated = (cSub + cPunch) > 0.08 ? cClick : 0;
      const lowLead = Math.max(cSub, cPunch * 0.92);
      const kSum = clamp(0.68 * lowLead + 0.18 * cPunch + 0.24 * cFlux + 0.08 * clickGated, 0, 1);
      const kRaw = clamp(Math.max(0, kSum - 0.08) / 0.92, 0, 1);
      kickState.refractory = Math.max(0, kickState.refractory - dt);
      if (kRaw < 0.27) kickState.armed = true;
      let fastTarget;
      if (kickState.refractory <= 0 && kRaw >= 0.35 && kickState.armed) {
        kickState.refractory = 0.080;
        kickState.armed = false;
        fastTarget = kRaw;
      } else {
        fastTarget = kRaw * 0.85;
      }
      const decayedFast = kickState.kFast * Math.exp(-dt / 0.090);
      kickState.kFast = Math.max(fastTarget, decayedFast);
      const bodyTau = kRaw > kickState.kBody ? 0.012 : 0.165;
      kickState.kBody += (kRaw - kickState.kBody) * expAlpha(dt, bodyTau);
    }

    function finishMode(id, frame, values) {
      const st = modeState[id];
      const out = modes[id];
      const stat = stats[id];
      const off = frame * NUM_BANDS;
      for (let b = 0; b < NUM_BANDS; b++) {
        const spec = specs[b];
        const outVal = clamp(values[b], 0, ABSOLUTE_CAP);
        const bandVal = outVal < 0.002 ? 0 : outVal;
        out.bands[off + b] = bandVal;

        if (bandVal >= st.peaks[b]) {
          st.peaks[b] = bandVal;
          st.vel[b] = 0;
          st.hang[b] = PEAK_HOLD_SECS;
        } else if (st.hang[b] > 0) {
          st.hang[b] = Math.max(0, st.hang[b] - dt);
        } else {
          const grav = spec.centerHz < 180.0 ? 7.6 : 6.4;
          st.vel[b] = Math.min(st.vel[b] + grav * dt, 3.5);
          st.peaks[b] = Math.max(bandVal, st.peaks[b] - st.vel[b] * dt);
        }
        const pv = st.peaks[b];
        out.peaks[off + b] = pv;

        stat.sum += bandVal;
        stat.count++;
        if (bandVal > 0.90) stat.pin90++;
        if (bandVal > 0.97) stat.pin97++;
        stat.gapSum += (pv - bandVal);
        if (pv - bandVal > 0.025) stat.gapSep++;
        stat.clsSum[b < 6 ? 0 : (b < 28 ? 1 : 2)] += bandVal;
        stat.hist[Math.min(99, Math.max(0, Math.floor(bandVal * 100)))]++;
      }
    }

    // ---------- 2. Main frame loop ----------
    for (let f = 0; f < frames; f++) {
      const end = (f + 1) * hop;

      computePowerBands(end);

      // Shared P90 reference of per-frame peaks after the fixed default EQ.
      let framePeak = 0;
      for (let b = 0; b < NUM_BANDS; b++) {
        const pk = rawAmpArr[b] * specs[b].eqFixed;
        if (pk > framePeak) framePeak = pk;
      }
      refHist[refHistPos] = framePeak;
      refHistPos = (refHistPos + 1) % REF_HIST_LEN;
      if (refHistCount < REF_HIST_LEN) refHistCount++;
      let refPeak = percentileInterpolated(refHist, Math.max(1, refHistCount), REF_PERCENTILE, refScratchA);
      if (!(refPeak > 1e-7)) refPeak = framePeak > 1e-7 ? framePeak : 1.0;
      const linNorm = LIN_REF_TARGET / refPeak;
      const powNorm = POW_REF_TARGET / refPeak;

      // 1.8 s band history → P15 noise floor.
      for (let b = 0; b < NUM_BANDS; b++) {
        bandHist[b * BAND_HIST_LEN + bandHistPos] = bandDbArr[b];
      }
      bandHistPos = (bandHistPos + 1) % BAND_HIST_LEN;
      if (bandHistCount < BAND_HIST_LEN) bandHistCount++;
      bandHistTick = (bandHistTick + 1) & 0xff;
      if (bandHistTick % 4 === 0 || bandHistCount <= 8) {
        const n = bandHistCount;
        const noiseAlpha = expAlpha(dt * 4.0, 0.50);
        for (let b = 0; b < NUM_BANDS; b++) {
          if (n >= 12) {
            const p15 = clamp(percentileRow(bandHist, b * BAND_HIST_LEN, n, 0.15, scratchPct), -80.0, -45.0);
            noiseDb[b] += (p15 - noiseDb[b]) * noiseAlpha;
          }
        }
      }

      // Soft gate + HF spectral subtraction → cleaned linear amplitudes.
      for (let b = 0; b < NUM_BANDS; b++) {
        const spec = specs[b];
        const n = noiseDb[b];
        const lIn = bandDbArr[b];
        const fLevel = n + spec.floorMargin;
        const g = smoothstep(0, 1, (lIn - fLevel) / spec.gateWidth);
        gateArr[b] = g;
        let lClean;
        if (spec.spectralSubHF) {
          const qb = Math.pow(10, lIn * 0.1);
          const qn = Math.pow(10, n * 0.1);
          const qSub = Math.max(qb - 1.25 * qn, 0.03 * qn);
          lClean = 10 * Math.log10(qSub + 1e-12);
        } else {
          lClean = lIn;
        }
        lCleanArr[b] = lClean;
      }

      // v3 mapping for all three algorithms on identical analysis state.
      for (let b = 0; b < NUM_BANDS; b++) {
        const spec = specs[b];
        const a = Math.pow(10, lCleanArr[b] * 0.05) * gateArr[b];

        // Linear: fixed default EQ (Tilt 0 + Bass +7 dB) → shared linear P90 → 0.02 gate.
        const xLin = clamp((a * spec.eqFixed * linNorm - LINEAR_GATE) / LINEAR_SPAN, 0, 1);
        const xLinSoft = softTop(xLin, SOFT_KNEE, SOFT_CAP);
        const e1 = approach(envLin[b], xLinSoft, aLinAtk, aLinRel);
        envLin[b] = e1;
        linVals[b] = e1;

        // Power: live Tilt/Bass → shared P90 → 0.30 compression → Floor/Gamma → soft shoulder.
        const ampLin = Math.max(0, a * eqLiveArr[b] * powNorm * gainScale);
        const amp = Math.pow(ampLin, REF_POWER);
        const q = clamp((amp - p.floor) * invSpan, 0, 1);
        const baseVal = softTop(Math.pow(q, p.gamma), SOFT_KNEE, SOFT_CAP);

        const ef = approach(envFast[b], q, aFastAtk, aFastRel);
        envFast[b] = ef;
        const es = approach(envSlow[b], q, aSlowAtk, aSlowRel);
        envSlow[b] = es;
        const trans = Math.max(0, ef - es);
        const transBoost = Math.min(1, trans * PUNCH_TRANS_SCALE);

        const ep = approach(envPow[b], baseVal, aPowAtk, aPowRel);
        envPow[b] = ep;
        powVals[b] = ep;

        // Punch: positive fast/slow envelope difference injected into remaining headroom only.
        const punchGate = smooth01(baseVal / PUNCH_GATE_SPAN);
        const punchTarget = softTop(
          Math.min(1, baseVal + (1 - baseVal) * punchGate * transBoost * PUNCH_GAIN),
          SOFT_KNEE, SOFT_CAP
        );
        const eu = approach(envPunch[b], punchTarget, aPunchAtk, aPunchRel);
        envPunch[b] = eu;
        punchVals[b] = eu;
      }

      // Independent kick channel (time-domain 3-band + 1024 SuperFlux).
      let peakSubSq = 0, peakPunchSq = 0, peakClickSq = 0;
      const startS = f * hop;
      for (let i = startS; i < end; i++) {
        const cl = Lc[i], cr = Rc[i];
        const pInst = 0.5 * (cl * cl + cr * cr);
        const mono = 0.5 * (cl + cr);
        const kickIn = (mono * mono < 0.1 * pInst) ? cl : mono;
        const sSq = kickSub.step(kickIn); if (sSq > peakSubSq) peakSubSq = sSq;
        const pSq = kickPunch.step(kickIn); if (pSq > peakPunchSq) peakPunchSq = pSq;
        const cSq = kickClick.step(kickIn); if (cSq > peakClickSq) peakClickSq = cSq;
      }
      const cSub = kickSub.contrast(peakSubSq, dt);
      const cPunch = kickPunch.contrast(peakPunchSq, dt);
      const cClick = kickClick.contrast(peakClickSq, dt);
      const cFlux = computeSuperflux(end);
      updateKick(cSub, cPunch, cClick, cFlux);
      kFastArr[f] = kickState.kFast;
      kBodyArr[f] = kickState.kBody;

      finishMode('linear', f, linVals);
      finishMode('power', f, powVals);
      finishMode('punch', f, punchVals);

      if ((f & 31) === 0) {
        yield 0.16 + 0.84 * (f / frames);
      }
    }

    // ---------- 3. Finalize per-mode stats ----------
    const summary = {};
    for (const id of modeOrder) {
      const s = stats[id];
      const vals = s.count || 1;
      let cum = 0, p50 = 0, p90 = 0;
      for (let i = 0; i < 100; i++) {
        cum += s.hist[i];
        if (p50 === 0 && cum >= s.count * 0.50) p50 = (i + 0.5) / 100;
        if (p90 === 0 && cum >= s.count * 0.90) p90 = (i + 0.5) / 100;
      }
      summary[id] = {
        pin90: s.pin90 / vals,
        pin97: s.pin97 / vals,
        mean: s.sum / vals,
        p50, p90,
        capGap: s.gapSum / vals,
        gapSep: s.gapSep / vals,
        low: s.clsSum[0] / (Math.max(1, frames) * 6),
        mid: s.clsSum[1] / (Math.max(1, frames) * 20),
        high: s.clsSum[2] / (Math.max(1, frames) * 20),
      };
    }

    return {
      frameRate: sr / hop,
      frames,
      duration: frames * dt,
      sampleRate: sr,
      modes: {
        linear: { bands: modes.linear.bands, peaks: modes.linear.peaks, stats: summary.linear },
        power: { bands: modes.power.bands, peaks: modes.power.peaks, stats: summary.power },
        punch: { bands: modes.punch.bands, peaks: modes.punch.peaks, stats: summary.punch },
      },
      kFast: kFastArr,
      kBody: kBodyArr,
    };
  }

  root.SpectrumLabEngine = {
    NUM_BANDS,
    MODE_DEFS,
    analyzeBuffer,
    V3_PARAMS,
  };
  if (typeof module !== 'undefined' && module.exports) {
    module.exports = root.SpectrumLabEngine;
  }
})(typeof window !== 'undefined' ? window : globalThis);
