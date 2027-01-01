/* LumenBar Spectrum Lab — UI, playback & canvas rendering. */
(function () {
  'use strict';

  const engine = window.SpectrumLabEngine;
  const MODE_DEFS = engine.MODE_DEFS;
  const $ = (sel) => document.querySelector(sel);

  const dropzone = $('#dropzone');
  const dzInner = $('#dzInner');
  const dzError = $('#dzError');
  const pickBtn = $('#pickBtn');
  const fileInput = $('#fileInput');
  const progressWrap = $('#progressWrap');
  const progressLabel = $('#progressLabel');
  const progressPct = $('#progressPct');
  const progressFill = $('#progressFill');

  const playerCard = $('#playerCard');
  const trackName = $('#trackName');
  const trackMeta = $('#trackMeta');
  const playBtn = $('#playBtn');
  const restartBtn = $('#restartBtn');
  const loopBtn = $('#loopBtn');
  const seek = $('#seek');
  const timeLabel = $('#timeLabel');
  const volume = $('#volume');
  const replaceBtn = $('#replaceBtn');

  const tabsEl = $('#modeTabs');
  const liveStats = $('#liveStats');
  const canvas = $('#viz');
  const ctx = canvas.getContext('2d');
  const modeBadge = $('#modeBadge');
  const vizHint = $('#vizHint');
  const detailEl = $('#modeDetail');

  const compareCard = $('#compareCard');
  const statRows = $('#statRows');
  const statNote = $('#statNote');

  const dragOverlay = $('#dragOverlay');
  const toastEl = $('#toast');

  // ------------------------------------------------------------------
  // Static copy: what each direction does, why it looks the way it does.
  // ------------------------------------------------------------------
  const DETAILS = {
    linear: {
      title: 'Linear · 线性山脉（v3 固定默认 EQ）',
      paragraphs: [
        '<b>定位：</b>v3「孤峰山脉」架构里最克制的对照：不做幂次压缩、不吃实时调参，只把真实线性幅度按全曲共享的 P90 参考摆到同一条标尺上，保留干净诚实的山形。',
        '<b>做法：</b>分析拷贝经 DC blocker → 30 Hz 高通 → 16 kHz 低通，8192 点 Blackman-Harris + 4096 点 Hann 双分辨率立体声功率 FFT 合成 48 段 ERB；固定默认 EQ（Tilt 0 dB/oct + Bass Boost +7 dB 低架：≤130 Hz 满额，130–320 Hz 余弦过渡到 0 dB）。全曲只留一个共享 P90 参考（每帧固定 EQ 后峰值的 90 百分位），归一化到 0.90 后减去 0.02 轻底噪门，再过 0.86→0.92 软肩。',
        '<b>观感：</b>低音是厚重的基座山脉，中高频按真实能量自然递降；电子、摇滚等密集曲目也不会出现旧 v2 S×D 的规律性“整排呼吸”，而是干净、可长期观看的静态山形。',
      ],
      formula:
        '<span class="cm">// 固定默认 EQ：Tilt 0 + Bass +7 dB 低架（130→320 Hz 余弦）</span>\n' +
        'a_b   = √band_power_b · gate_b              <span class="cm">// 0 dB 标定满幅正弦 ≈ 1.0</span>\n' +
        'ref   = P90_frames( max_b(a_b · eq_fixed_b) )\n' +
        'x_b   = clamp((a_b · eq_fixed_b · 0.90 / ref − 0.02) / 0.98, 0, 1)\n' +
        '<span class="hl">out_b = softTop(x_b, 0.86, 0.92)</span>\n' +
        '<span class="cm">// attack 6 ms / release 85 ms；独立峰值帽 140 ms 悬停</span>',
      refs: [
        ['After Effects Audio Spectrum', 'https://github.com/storytold/effectcraft/pull/319'],
        ['audioMotion-analyzer', 'https://github.com/hvianna/audioMotion-analyzer'],
      ],
    },
    power: {
      title: 'Power · 幂次孤峰（v3 默认架构）',
      paragraphs: [
        '<b>核心：</b>先用共享 P90 参考把整首歌锚定到同一把尺上，再对每个频带做 <code>0.30</code> 幂轻压缩 → <code>Floor</code> 削平 → <code>Gamma</code> 幂扩张。弱音被 Floor 压到贴近 0 的镜面，只有真正响的乐器/频带才能沿着 Gamma 曲线冲成一座座孤立的 0.86–0.92 高峰。',
        '<b>为什么不会顶满：</b>没有逐带自归一，参考是全曲共享的单标量；+7 dB 低架把底鼓与贝斯重新托成最高峰，而中高频按真实电平差被 Gamma 拉开。默认参数：Gamma 1.85、Floor 0.08、Tilt 0 dB/oct、Bass Boost +7 dB、Release 75 ms、Gain 1.25。',
        '<b>动态：</b>envelope attack 7 ms，release 由 <code>release_ms / 3</code> 控制（默认 τ≈25 ms，约 75 ms 回落 95%）；P15 噪声门 + ≥2 kHz 功率谱减 + 独立底鼓/超通量通道继续负责干净空带与 chrome 律动。',
      ],
      formula:
        '<span class="cm">// 实时均衡：Tilt（dB/oct，相对 32 Hz） + Bass Boost 低架</span>\n' +
        'eq_b     = 10^((tilt·oct_b + bassBoost·mask_b) / 20)\n' +
        'amp_lin  = max(0, a_b · eq_b · 1.0 / ref) · (gain / 1.25)\n' +
        'amp      = amp_lin^0.30                    <span class="cm">// 轻压缩，保住中高频峰</span>\n' +
        'q_b      = clamp((amp − floor) / (1 − floor), 0, 1)\n' +
        '<span class="hl">out_b    = softTop(q_b^gamma, 0.86, 0.92)</span>\n' +
        '<span class="cm">// attack τ=7 ms · release τ=max(12 ms, release_ms/3)</span>',
      refs: [
        ['audioMotion-analyzer', 'https://github.com/hvianna/audioMotion-analyzer'],
        ['CAVA', 'https://github.com/karlstav/cava'],
        ['EBU Tech 3342', 'https://tech.ebu.ch/docs/tech/tech3342.pdf'],
      ],
    },
    punch: {
      title: 'Punch · 瞬态爆发（Power + 快慢包络瞬态层）',
      paragraphs: [
        '<b>做法：</b>在 Power 映射之上，为每个频带维护快（τ 6 ms 攻 / ≈29 ms 放）与慢（τ 140 ms 攻 / ≥180 ms 放）两条包络，取正差分 <code>(E_fast − E_slow)⁺ × 2.4</code> 作为瞬态强度；只向已经具备真实能量的频带（<code>smooth01(base / 0.32)</code>）注入剩余余量，再以 4 ms 快攻和更干脆的 release（<code>release_ms / 4.2</code>）回落。',
        '<b>观感：</b>拍点、鼓皮、拨弦起音像从山谷里弹出的尖峰，但弱音谷底仍被 Floor 压住；比 Power 平均更高、峰值帽分离更明显（同一首歌的帽柱平均距离通常更大），回落更快、更炸裂。',
      ],
      formula:
        '<span class="cm">// Power 基底 base_b（见 Power 公式）</span>\n' +
        'E_fast ← approach(q_b, τ_atk=6 ms, τ_rel=max(12 ms, release_ms/2.6))\n' +
        'E_slow ← approach(q_b, τ_atk=140 ms, τ_rel=max(180 ms, release_ms×2.8))\n' +
        'trans  = min(1, (E_fast − E_slow)⁺ × 2.4)\n' +
        'gate   = smooth01(base_b / 0.32)\n' +
        'target = softTop(min(1, base_b + (1 − base_b)·gate·trans·0.62), 0.86, 0.92)\n' +
        '<span class="hl">out_b  = approach(target, τ_atk=4 ms, τ_rel=max(10 ms, release_ms/4.2))</span>',
      refs: [
        ['After Effects Audio Spectrum', 'https://github.com/storytold/effectcraft/pull/319'],
        ['EBU Tech 3342', 'https://tech.ebu.ch/docs/tech/tech3342.pdf'],
      ],
    },
  };

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------
  let audioCtx = null;
  let gainNode = null;
  let decodedBuffer = null;
  let sourceNode = null;
  let analysis = null;       // result from SpectrumLabEngine.analyzeBuffer
  let currentMode = 'power';
  let isPlaying = false;
  let loopOn = true;
  let startedAt = 0;
  let startOffset = 0;
  let pauseOffset = 0;
  let seeking = false;
  let loadToken = 0;
  let toastTimer = 0;
  let lastLiveUpdate = 0;
  let lastProgress = 0;
  let initialSeekParam = null;

  function fmtTime(sec) {
    sec = Math.max(0, sec || 0);
    const total = Math.floor(sec);
    const m = Math.floor(total / 60);
    const s = total % 60;
    return m + ':' + String(s).padStart(2, '0');
  }

  function showToast(msg) {
    toastEl.textContent = msg;
    toastEl.classList.add('show');
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => toastEl.classList.remove('show'), 3200);
  }

  // ------------------------------------------------------------------
  // Mode tabs & detail panel
  // ------------------------------------------------------------------
  function renderTabs() {
    tabsEl.innerHTML = '';
    for (const m of MODE_DEFS) {
      const b = document.createElement('button');
      b.type = 'button';
      b.className = 'mode-tab';
      b.dataset.mode = m.id;
      b.style.setProperty('--accent', m.accent);
      b.innerHTML =
        '<span class="tab-badge">' + m.badge + '</span>' +
        '<span class="tab-title">' + m.label + ' · ' + m.sub + '</span>' +
        '<span class="tab-sub">' + m.summary + '</span>' +
        '<span class="tab-stats" data-stat="' + m.id + '">等待分析</span>';
      b.addEventListener('click', () => setMode(m.id));
      tabsEl.appendChild(b);
    }
  }

  function setMode(id) {
    currentMode = id;
    const def = MODE_DEFS.find((m) => m.id === id) || MODE_DEFS[1];
    tabsEl.querySelectorAll('.mode-tab').forEach((el) => {
      el.classList.toggle('active', el.dataset.mode === id);
    });
    if (statRows) {
      statRows.querySelectorAll('.stat-row').forEach((row) => {
        row.classList.toggle('current', row.dataset.mode === id);
      });
    }
    modeBadge.textContent = def.label + ' · ' + def.sub;
    modeBadge.style.color = def.accent;
    modeBadge.style.borderColor = def.accent + '55';
    renderDetail(def);
  }

  function renderDetail(def) {
    const d = DETAILS[def.id];
    const refs = d.refs.length
      ? '<div class="ref-links">' + d.refs.map(([t, u]) =>
          '<a href="' + u + '" target="_blank" rel="noopener noreferrer">' + t + ' ↗</a>').join('') + '</div>'
      : '';
    detailEl.innerHTML =
      '<div class="detail-text">' +
        '<h2>' + d.title + '</h2>' +
        d.paragraphs.map((p) => '<p>' + p + '</p>').join('') +
      '</div>' +
      '<div class="detail-formula">' +
        '<div class="formula-title">本实验室里的实现</div>' +
        '<div class="formula-code">' + d.formula + '</div>' +
        refs +
      '</div>';
  }

  // ------------------------------------------------------------------
  // Audio / playback
  // ------------------------------------------------------------------
  function ensureAudio() {
    if (!audioCtx) {
      const AC = window.AudioContext || window.webkitAudioContext;
      try {
        audioCtx = new AC({ sampleRate: 48000, latencyHint: 'playback' });
      } catch (e) {
        audioCtx = new AC();
      }
      gainNode = audioCtx.createGain();
      gainNode.gain.value = Number(volume.value) / 100;
      gainNode.connect(audioCtx.destination);
    }
    return audioCtx;
  }

  function stopSource() {
    if (sourceNode) {
      try { sourceNode.onended = null; sourceNode.stop(); } catch (e) { /* already stopped */ }
      try { sourceNode.disconnect(); } catch (e) { /* noop */ }
      sourceNode = null;
    }
  }

  function currentPosition() {
    if (!analysis || !decodedBuffer) return 0;
    const dur = decodedBuffer.duration;
    if (!isPlaying) return Math.min(pauseOffset, dur);
    const raw = startOffset + (audioCtx.currentTime - startedAt);
    return loopOn ? (raw % dur) : Math.min(raw, dur);
  }

  function updatePlayButton() {
    playBtn.textContent = isPlaying ? '❚❚' : '▶';
    playBtn.title = isPlaying ? '暂停' : '播放';
  }

  function startAt(offset) {
    if (!analysis || !decodedBuffer) return;
    stopSource();
    const ac = ensureAudio();
    const dur = decodedBuffer.duration;
    const off = Math.max(0, Math.min(offset, Math.max(0, dur - 0.02)));
    const src = ac.createBufferSource();
    src.buffer = decodedBuffer;
    src.connect(gainNode);
    src.loop = loopOn;
    src.onended = () => {
      if (sourceNode === src) {
        sourceNode = null;
        isPlaying = false;
        pauseOffset = dur;
        updatePlayButton();
      }
    };
    src.start(0, off);
    sourceNode = src;
    startedAt = ac.currentTime;
    startOffset = off;
    pauseOffset = off;
    isPlaying = true;
    updatePlayButton();
  }

  function play() {
    if (!analysis || !decodedBuffer) return;
    const ac = ensureAudio();
    if (ac.state === 'suspended') ac.resume().catch(() => {});
    if (isPlaying) return;
    const dur = decodedBuffer.duration;
    let off = pauseOffset;
    if (off >= dur - 0.05) off = 0;
    startAt(off);
  }

  function pause() {
    if (!isPlaying) return;
    pauseOffset = currentPosition();
    stopSource();
    isPlaying = false;
    updatePlayButton();
  }

  function togglePlay() {
    if (isPlaying) pause(); else play();
  }

  function seekTo(pos) {
    if (!analysis || !decodedBuffer) return;
    const dur = decodedBuffer.duration;
    const target = Math.max(0, Math.min(dur - 0.02, pos));
    if (isPlaying) startAt(target);
    else pauseOffset = target;
  }

  function tryAutoplay() {
    if (!analysis) return;
    try {
      const ac = ensureAudio();
      ac.resume().then(() => {
        if (analysis && ac.state === 'running' && !isPlaying) play();
      }).catch(() => {});
    } catch (e) { /* user can press play */ }
  }

  playBtn.addEventListener('click', togglePlay);
  restartBtn.addEventListener('click', () => {
    if (!analysis) return;
    if (isPlaying) startAt(0); else { pauseOffset = 0; }
  });
  loopBtn.addEventListener('click', () => {
    loopOn = !loopOn;
    loopBtn.classList.toggle('on', loopOn);
    loopBtn.textContent = loopOn ? '循环' : '单次';
    if (sourceNode) sourceNode.loop = loopOn;
  });
  volume.addEventListener('input', () => {
    if (gainNode) gainNode.gain.value = Number(volume.value) / 100;
  });
  seek.addEventListener('input', () => {
    seeking = true;
    if (decodedBuffer) {
      const dur = decodedBuffer.duration;
      const pos = (Number(seek.value) / 1000) * dur;
      timeLabel.textContent = fmtTime(pos) + ' / ' + fmtTime(dur);
      if (!isPlaying) pauseOffset = pos;
    }
  });
  seek.addEventListener('change', () => {
    seeking = false;
    if (decodedBuffer) seekTo((Number(seek.value) / 1000) * decodedBuffer.duration);
  });
  window.addEventListener('keydown', (e) => {
    if (e.code === 'Space' && analysis && !['INPUT', 'TEXTAREA', 'BUTTON'].includes(document.activeElement && document.activeElement.tagName)) {
      e.preventDefault();
      togglePlay();
    }
  });

  // ------------------------------------------------------------------
  // File loading
  // ------------------------------------------------------------------
  pickBtn.addEventListener('click', () => fileInput.click());
  replaceBtn.addEventListener('click', () => fileInput.click());
  fileInput.addEventListener('change', () => {
    const f = fileInput.files && fileInput.files[0];
    fileInput.value = '';
    if (f) loadFile(f);
  });

  function hasFiles(e) {
    if (!e.dataTransfer) return false;
    const types = e.dataTransfer.types;
    if (!types) return false;
    return Array.from(types).indexOf('Files') !== -1;
  }
  let dragDepth = 0;
  window.addEventListener('dragenter', (e) => {
    if (!hasFiles(e)) return;
    e.preventDefault();
    dragDepth++;
    dragOverlay.classList.add('show');
  });
  window.addEventListener('dragover', (e) => {
    if (!hasFiles(e)) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = 'copy';
  });
  window.addEventListener('dragleave', (e) => {
    if (!hasFiles(e)) return;
    dragDepth = Math.max(0, dragDepth - 1);
    if (dragDepth === 0) dragOverlay.classList.remove('show');
  });
  window.addEventListener('drop', (e) => {
    if (!hasFiles(e)) return;
    e.preventDefault();
    dragDepth = 0;
    dragOverlay.classList.remove('show');
    const f = e.dataTransfer.files && e.dataTransfer.files[0];
    if (!f) return;
    if (f.type && !f.type.startsWith('audio') && !/\.(mp3|flac|wav|ogg|m4a|aac|opus|webm)$/i.test(f.name)) {
      showToast('这看起来不是音频文件，请拖入 MP3 / FLAC / WAV / M4A / OGG');
      return;
    }
    loadFile(f);
  });

  function setProgress(pct) {
    lastProgress = pct;
    progressFill.style.width = pct + '%';
    progressPct.textContent = pct + '%';
  }

  function resetForLoad() {
    if (isPlaying) pause();
    stopSource();
    isPlaying = false;
    analysis = null;
    decodedBuffer = null;
    pauseOffset = 0;
    startOffset = 0;
    updatePlayButton();
    playerCard.hidden = true;
    compareCard.hidden = true;
    dzError.hidden = true;
    dropzone.hidden = false;
    dropzone.style.display = '';
    dzInner.hidden = true;
    progressWrap.hidden = false;
    progressLabel.textContent = '解码音频…';
    setProgress(0);
    vizHint.classList.remove('hidden');
    vizHint.textContent = '正在解码音频…';
    modeBadge.textContent = '准备中…';
    modeBadge.style.color = '';
    modeBadge.style.borderColor = '';
  }

  function showLoadError(err, token) {
    if (token !== loadToken) return;
    progressWrap.hidden = true;
    dzInner.hidden = false;
    dzError.hidden = false;
    dzError.textContent = (err && err.message) ? err.message : String(err);
    vizHint.classList.remove('hidden');
    vizHint.textContent = '拖入音乐文件 · 这里会实时显示 48 段 ERB 频谱';
    modeBadge.textContent = 'Power · 幂次孤峰';
    modeBadge.style.color = '';
    modeBadge.style.borderColor = '';
    showToast(dzError.textContent);
  }

  async function runAnalysis(decoded, title, metaNote, token) {
    decodedBuffer = decoded;
    const sr = decoded.sampleRate;
    const left = decoded.getChannelData(0);
    const right = decoded.numberOfChannels > 1 ? decoded.getChannelData(1) : left;

    progressLabel.textContent = '分析频谱 · Linear / Power / Punch 孤峰山脉…';
    vizHint.textContent = '正在分析频谱…';
    const t0 = performance.now();
    const gen = engine.analyzeBuffer(left, right, sr);
    let result = null;
    await new Promise((resolve, reject) => {
      function step() {
        if (token !== loadToken) { resolve(); return; }
        const budget = performance.now();
        try {
          while (performance.now() - budget < 13) {
            const r = gen.next();
            if (r.done) { result = r.value; resolve(); return; }
            setProgress(Math.round(r.value * 100));
          }
        } catch (err) { reject(err); return; }
        requestAnimationFrame(step);
      }
      step();
    });
    if (token !== loadToken) return;
    if (!result) throw new Error('分析被中断');
    const elapsed = (performance.now() - t0) / 1000;

    analysis = result;
    progressWrap.hidden = true;
    dropzone.style.display = 'none';
    dzInner.hidden = false;
    playerCard.hidden = false;
    trackName.textContent = title;
    trackMeta.textContent =
      fmtTime(decoded.duration) + ' · ' + (sr / 1000).toFixed(1) + ' kHz · ' +
      (decoded.numberOfChannels > 1 ? '立体声' : '单声道') +
      ' · 分析 ' + elapsed.toFixed(1) + ' s' + (metaNote ? ' · ' + metaNote : '');
    vizHint.classList.add('hidden');
    applyAnalysis(result);
    setMode(currentMode);
    pauseOffset = 0;
    updatePlayButton();
    if (initialSeekParam !== null) {
      pauseOffset = Math.max(0, Math.min(decoded.duration - 0.05, initialSeekParam));
      initialSeekParam = null;
      updatePlayButton();
      return;
    }
    tryAutoplay();
  }

  async function loadFile(file) {
    if (!file) return;
    const token = ++loadToken;
    resetForLoad();
    try {
      const ac = ensureAudio();
      if (ac.state === 'suspended') ac.resume().catch(() => {});
      const ab = await file.arrayBuffer();
      if (token !== loadToken) return;
      let decoded;
      try {
        decoded = await ac.decodeAudioData(ab);
      } catch (e) {
        throw new Error('这个文件无法被浏览器解码（可能是编码不受支持，试试转成 WAV / MP3 / FLAC）');
      }
      if (token !== loadToken) return;
      await runAnalysis(decoded, file.name.replace(/\.[^.]+$/, ''), '', token);
    } catch (err) {
      showLoadError(err, token);
    }
  }

  // ------------------------------------------------------------------
  // Built-in synthetic demo tracks (no file needed)
  // ------------------------------------------------------------------
  function hashNoise(n) {
    let x = (Math.imul(n >>> 0, 747796405) + 2891336453) >>> 0;
    x = Math.imul((x ^ (x >>> ((x >>> 28) + 4))) >>> 0, 277803737) >>> 0;
    x = (x ^ (x >>> 22)) >>> 0;
    return (x / 4294967295) * 2 - 1;
  }

  function makeDemoBuffer(kind) {
    const ac = ensureAudio();
    const sr = ac.sampleRate;
    const dur = 18;
    const n = Math.floor(sr * dur);
    const buf = ac.createBuffer(2, n, sr);
    const L = buf.getChannelData(0);
    const R = buf.getChannelData(1);
    if (kind === 'dense') {
      const beatLen = 60 / 188;
      for (let i = 0; i < n; i++) {
        const t = i / sr;
        const beatPos = t / beatLen;
        const beatIdx = Math.floor(beatPos);
        const tb = (beatPos - beatIdx) * beatLen;
        const kF = 140 * 0.018 * (1 - Math.exp(-tb / 0.018));
        const kick = Math.sin(2 * Math.PI * (45 * tb + kF)) * 0.85 * Math.exp(-tb / 0.085);
        let snare = 0;
        if (beatIdx % 4 === 1 || beatIdx % 4 === 3) {
          const a = hashNoise(i), b = hashNoise(i - 1);
          snare = ((a - b) * 0.175 + Math.sin(2 * Math.PI * 190 * tb) * 0.22) * Math.exp(-tb / 0.070);
        }
        const eighth = beatLen * 0.5;
        const th = t % eighth;
        const hats = (hashNoise(i * 3 + 17) - hashNoise((i - 1) * 3 + 17)) * 0.09 * Math.exp(-th / 0.025);
        let bass = 0;
        for (let k = 1; k <= 7; k++) {
          bass += Math.sin(2 * Math.PI * 55 * k * t) / k + Math.sin(2 * Math.PI * 82.41 * k * t) / k * 0.6;
        }
        bass *= 0.16 * (0.88 + 0.12 * Math.exp(-tb / 0.075));
        let chord = 0;
        for (const f of [220, 277.18, 329.63, 440]) {
          for (let k = 1; k <= 3; k++) {
            chord += Math.sin(2 * Math.PI * f * k * t + f) / k;
            chord += Math.sin(2 * Math.PI * (f + 0.5) * k * t) / k;
          }
        }
        chord *= 0.030 * (0.8 + 0.2 * Math.sin(2 * Math.PI * 0.7 * t)) * (0.85 + 0.15 * Math.exp(-tb / 0.085));
        const w = hashNoise(i * 7 + 91), wp = hashNoise((i - 1) * 7 + 91);
        const wall = w * 0.40 - (w - wp) * 0.12;
        const mix = kick * 0.95 + snare + hats + bass + chord + wall;
        const s = Math.tanh(mix * 1.55) * 0.95;
        L[i] = s; R[i] = s;
      }
    } else {
      const noteLen = 0.75;
      const notes = [220, 329.63, 440, 523.25, 392, 261.63, 349.23, 293.66];
      for (let i = 0; i < n; i++) {
        const t = i / sr;
        const notePos = t / noteLen;
        const noteIdx = Math.floor(notePos);
        const tn = (notePos - noteIdx) * noteLen;
        const f0 = notes[noteIdx % notes.length];
        const env = Math.min(tn / 0.008, 1) * Math.exp(-tn / 0.30);
        let s = 0;
        for (let k = 1; k <= 5; k++) s += Math.sin(2 * Math.PI * f0 * k * t) * env / Math.pow(k, 1.6);
        s = s * 0.42 + Math.sin(2 * Math.PI * 110 * t) * 0.045;
        L[i] = s * 0.9; R[i] = s;
      }
    }
    return buf;
  }

  async function loadDemo(kind) {
    const token = ++loadToken;
    resetForLoad();
    progressLabel.textContent = '生成内置示例…';
    try {
      const ac = ensureAudio();
      if (ac.state === 'suspended') ac.resume().catch(() => {});
      await new Promise((r) => setTimeout(r, 30));
      if (token !== loadToken) return;
      const buf = makeDemoBuffer(kind === 'light' ? 'light' : 'dense');
      const title = kind === 'light'
        ? '内置示例 · 轻音乐（拨弦与长音）'
        : '内置示例 · 密集电子 / 摇滚 188 BPM';
      await runAnalysis(buf, title, '浏览器内合成示例', token);
    } catch (err) {
      showLoadError(err, token);
    }
  }

  document.querySelectorAll('[data-demo]').forEach((btn) => {
    btn.addEventListener('click', () => loadDemo(btn.dataset.demo));
  });

  // ------------------------------------------------------------------
  // Post-analysis summaries
  // ------------------------------------------------------------------
  function applyAnalysis(result) {
    for (const m of MODE_DEFS) {
      const s = result.modes[m.id].stats;
      const el = tabsEl.querySelector('[data-stat="' + m.id + '"]');
      if (el) {
        el.innerHTML = '顶格 <b>' + (s.pin90 * 100).toFixed(1) + '%</b> · 均高 <b>' + s.mean.toFixed(2) + '</b>';
      }
    }

    const fmtPct = (x) => (x * 100).toFixed(1) + '%';
    statRows.innerHTML = MODE_DEFS.map((m) => {
      const s = result.modes[m.id].stats;
      return '<div class="stat-row" data-mode="' + m.id + '" style="--accent:' + m.accent + '">' +
        '<div class="m"><span class="dot"></span><div><b>' + m.label + ' · ' + m.sub + '</b><small> ' + m.badge + '</small></div></div>' +
        '<div class="v' + (s.pin90 < 0.03 ? ' good' : '') + '">' + fmtPct(s.pin90) + '</div>' +
        '<div class="v">' + s.mean.toFixed(3) + '</div>' +
        '<div class="v">' + s.p50.toFixed(2) + '</div>' +
        '<div class="v">' + s.p90.toFixed(2) + '</div>' +
        '<div class="v">' + s.capGap.toFixed(3) + '</div>' +
      '</div>';
    }).join('');
    statRows.querySelectorAll('.stat-row').forEach((row) => {
      row.addEventListener('click', () => setMode(row.dataset.mode));
    });

    const li = result.modes.linear.stats;
    const po = result.modes.power.stats;
    const pu = result.modes.punch.stats;
    statNote.innerHTML =
      'v3 孤峰山脉：<b>Linear</b> 顶格率 ' + fmtPct(li.pin90) + '、均高 ' + li.mean.toFixed(3) + '（固定默认 EQ 的克制山形）；' +
      '<b>Power</b>（默认）顶格率 ' + fmtPct(po.pin90) + '、均高 ' + po.mean.toFixed(3) +
      '、帽柱平均距离 ' + po.capGap.toFixed(3) + '（弱音贴地、强峰孤立）；' +
      '<b>Punch</b> 顶格率 ' + fmtPct(pu.pin90) + '、均高 ' + pu.mean.toFixed(3) +
      '、帽柱平均距离 ' + pu.capGap.toFixed(3) + '（拍点瞬态更突出）。' +
      '提示：数据是整曲平均，实际观感请边听边点上方标签在同一秒来回切换。';
    compareCard.hidden = false;
    statRows.querySelectorAll('.stat-row').forEach((row) => {
      row.classList.toggle('current', row.dataset.mode === currentMode);
    });
  }

  // ------------------------------------------------------------------
  // Canvas rendering
  // ------------------------------------------------------------------
  const N_BANDS = 48;

  function fitCanvas() {
    const rect = canvas.getBoundingClientRect();
    const w = Math.max(220, rect.width);
    const h = Math.max(160, rect.height);
    const dpr = Math.min(window.devicePixelRatio || 1, 2.5);
    const pw = Math.round(w * dpr), ph = Math.round(h * dpr);
    if (canvas.width !== pw || canvas.height !== ph) {
      canvas.width = pw;
      canvas.height = ph;
    }
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    return { w, h };
  }

  function barPath(x, y, w, h, r) {
    r = Math.max(0, Math.min(r, w / 2, h));
    ctx.beginPath();
    ctx.moveTo(x, y + h);
    ctx.lineTo(x, y + r);
    ctx.quadraticCurveTo(x, y, x + r, y);
    ctx.lineTo(x + w - r, y);
    ctx.quadraticCurveTo(x + w, y, x + w, y + r);
    ctx.lineTo(x + w, y + h);
    ctx.closePath();
  }

  function draw(nowMs) {
    requestAnimationFrame(draw);
    const dims = fitCanvas();
    const W = dims.w, H = dims.h;
    ctx.clearRect(0, 0, W, H);

    const time = nowMs / 1000;
    const padX = Math.max(16, W * 0.025);
    const topPad = 46;
    const bottomZone = Math.max(30, H * 0.12);
    const baseY = H - bottomZone;
    const plotH = baseY - topPad;
    const n = N_BANDS;
    const slot = (W - padX * 2) / n;
    const gap = Math.max(2.2, Math.min(5.5, slot * 0.28));
    const barW = Math.max(2, slot - gap);
    const radius = Math.min(barW / 2, 4.2 * Math.min(1, slot / 9));

    // Baseline
    ctx.save();
    ctx.strokeStyle = 'rgba(150,185,220,0.14)';
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.moveTo(padX, baseY + 0.5);
    ctx.lineTo(W - padX, baseY + 0.5);
    ctx.stroke();
    ctx.restore();

    if (!analysis) {
      // Idle breathing demo bars
      const grad = ctx.createLinearGradient(0, baseY, 0, topPad);
      grad.addColorStop(0, 'rgba(26,175,168,0.34)');
      grad.addColorStop(0.6, 'rgba(65,230,194,0.30)');
      grad.addColorStop(1, 'rgba(243,242,156,0.26)');
      ctx.fillStyle = grad;
      for (let i = 0; i < n; i++) {
        const v = 0.06 + 0.045 * (0.5 + 0.5 * Math.sin(time * 1.15 + i * 0.34)) + 0.018 * Math.sin(time * 0.63 + i * 0.9);
        const h = v * plotH;
        const x = padX + i * slot + (slot - barW) / 2;
        barPath(x, baseY - h, barW, h, radius);
        ctx.fill();
      }
      liveStats.textContent = '等待音乐…';
      return;
    }

    const mode = analysis.modes[currentMode];
    const fr = analysis.frameRate || 60;
    const pos = currentPosition();
    const frames = analysis.frames;
    let fidx = pos * fr;
    if (fidx < 0) fidx = 0;
    if (fidx > frames - 1) fidx = frames - 1;
    const f0 = Math.floor(fidx);
    const f1 = Math.min(frames - 1, f0 + 1);
    const mix = fidx - f0;
    const off0 = f0 * N_BANDS, off1 = f1 * N_BANDS;
    const kFast = analysis.kFast[f0] * (1 - mix) + analysis.kFast[f1] * mix;
    const kBody = analysis.kBody[f0] * (1 - mix) + analysis.kBody[f1] * mix;

    // Beat glow wash behind the whole strip
    ctx.save();
    const wash = ctx.createRadialGradient(W * 0.5, baseY, 8, W * 0.5, baseY, Math.max(W * 0.62, H * 1.1));
    wash.addColorStop(0, 'rgba(65,230,194,' + (0.055 + 0.16 * kFast).toFixed(3) + ')');
    wash.addColorStop(0.55, 'rgba(65,230,194,' + (0.02 + 0.05 * kFast).toFixed(3) + ')');
    wash.addColorStop(1, 'rgba(65,230,194,0)');
    ctx.fillStyle = wash;
    ctx.fillRect(0, 0, W, H);
    ctx.restore();

    // Reflection under the baseline
    const refGrad = ctx.createLinearGradient(0, baseY + 2, 0, baseY + bottomZone);
    refGrad.addColorStop(0, 'rgba(63,225,196,0.22)');
    refGrad.addColorStop(1, 'rgba(63,225,196,0)');
    ctx.save();
    ctx.fillStyle = refGrad;
    for (let i = 0; i < n; i++) {
      let v = mode.bands[off0 + i] * (1 - mix) + mode.bands[off1 + i] * mix;
      const h2 = Math.min(v * plotH * 0.20, bottomZone - 5);
      if (h2 > 0.8) {
        const x = padX + i * slot + (slot - barW) / 2;
        ctx.fillRect(x, baseY + 2.5, barW, h2);
      }
    }
    ctx.restore();

    // Bars
    const barGrad = ctx.createLinearGradient(0, baseY, 0, topPad);
    barGrad.addColorStop(0.0, '#149d99');
    barGrad.addColorStop(0.30, '#23c9b1');
    barGrad.addColorStop(0.62, '#5be6c0');
    barGrad.addColorStop(0.86, '#c2f0a2');
    barGrad.addColorStop(1.0, '#f5f39a');
    ctx.save();
    ctx.fillStyle = barGrad;
    for (let i = 0; i < n; i++) {
      let v = mode.bands[off0 + i] * (1 - mix) + mode.bands[off1 + i] * mix;
      v = Math.max(0, Math.min(1, v));
      if (v <= 0.004) continue;
      const h = v * plotH;
      const x = padX + i * slot + (slot - barW) / 2;
      barPath(x, baseY - h, barW, h, radius);
      ctx.fill();
    }
    ctx.restore();

    // Floating peak caps
    ctx.save();
    ctx.fillStyle = 'rgba(250,244,178,0.95)';
    ctx.shadowColor = 'rgba(250,244,178,0.55)';
    ctx.shadowBlur = 6;
    for (let i = 0; i < n; i++) {
      const b = mode.bands[off0 + i] * (1 - mix) + mode.bands[off1 + i] * mix;
      const p = mode.peaks[off0 + i] * (1 - mix) + mode.peaks[off1 + i] * mix;
      if (p > b + 0.02) {
        const y = baseY - Math.min(1, p) * plotH - 9;
        const x = padX + i * slot + (slot - barW) / 2;
        barPath(x, y, barW, 2.6, 1.3);
        ctx.fill();
      }
    }
    ctx.restore();

    // Live readout (throttled)
    if (nowMs - lastLiveUpdate > 110) {
      lastLiveUpdate = nowMs;
      let maxV = 0, sum = 0, gapSum = 0;
      for (let i = 0; i < n; i++) {
        const b = mode.bands[off0 + i] * (1 - mix) + mode.bands[off1 + i] * mix;
        const p = mode.peaks[off0 + i] * (1 - mix) + mode.peaks[off1 + i] * mix;
        if (b > maxV) maxV = b;
        sum += b;
        gapSum += Math.max(0, p - b);
      }
      liveStats.innerHTML = '本帧 峰 <b>' + maxV.toFixed(2) + '</b> · 均高 <b>' + (sum / n).toFixed(2) +
        '</b> · 帽距 <b>' + (gapSum / n).toFixed(2) + '</b> · 脉冲 <b>' + kFast.toFixed(2) + '</b>';
    }
  }

  // Transport bar sync (seek slider + time label)
  function syncTransport() {
    if (decodedBuffer && !seeking) {
      const dur = decodedBuffer.duration;
      const pos = currentPosition();
      seek.value = String(Math.round(dur > 0 ? Math.min(1, pos / dur) * 1000 : 0));
      timeLabel.textContent = fmtTime(pos) + ' / ' + fmtTime(dur);
    }
    requestAnimationFrame(syncTransport);
  }

  // ------------------------------------------------------------------
  // Boot
  // ------------------------------------------------------------------
  renderTabs();
  setMode('power');
  const qp = new URLSearchParams(location.search);
  const qm = qp.get('mode');
  if (qm && MODE_DEFS.some((m) => m.id === qm)) setMode(qm);
  const qt = parseFloat(qp.get('t'));
  if (Number.isFinite(qt)) initialSeekParam = qt;
  if (qp.get('demo')) {
    setTimeout(() => loadDemo(qp.get('demo') === 'light' ? 'light' : 'dense'), 60);
  }
  requestAnimationFrame(draw);
  requestAnimationFrame(syncTransport);
})();
