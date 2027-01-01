/* ══════════════════════════════════════════════════════════════
   LumenBar · 介绍页脚本
   - 频谱引擎：模拟 48 频段 + 节拍包络，六种光学样式各一套画法
   - 装置：任务栏光条、右键面板、音源抽屉、歌词扫光
   ══════════════════════════════════════════════════════════════ */
(() => {
  'use strict';

  const $  = (s, r = document) => r.querySelector(s);
  const $$ = (s, r = document) => Array.from(r.querySelectorAll(s));
  const reduce = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
  const clamp = (v, a, b) => Math.min(b, Math.max(a, v));
  const rgba = (c, a = 1) => `rgba(${c[0]},${c[1]},${c[2]},${a})`;

  /* ────────────────────────── 状态 ────────────────────────── */

  const S = {
    layout: 'standard',
    style: 'prism',
    pal: 'gold',
    lyric: 'floating',
    gain: 1,
    spectrum: true,
    mirror: true,
    pulse: true,
    light: false,
    playing: true
  };

  const STYLES = [
    { id: 'prism',     name: '棱镜光柱', en: 'Prism',     desc: '实心光柱从底部长出来，峰值点单独浮在柱尖上。' },
    { id: 'aurora',    name: '极光双波', en: 'Aurora',    desc: '两条相位相反的波，一条填色，一条描边。' },
    { id: 'filaments', name: '光子丝弦', en: 'Filaments', desc: '极细的弦上下对称，亮暗随频段走。' },
    { id: 'stardust',  name: '星尘光阵', en: 'Stardust',  desc: '点阵代替柱状，能量落在点的半径上。' },
    { id: 'liquid',    name: '液态玻璃', en: 'Liquid',    desc: '三层半透明波叠出玻璃厚度，顶缘一道高光。' },
    { id: 'pulse',     name: '星轨脉冲', en: 'Pulse',     desc: '一条中轴线，能量从线上长出来，光点沿轨滑行。' }
  ];

  const PALS = {
    gold:   { name: '星夜流金', p: [124, 155, 255], s: [185, 140, 255], h: [255, 201, 120] },
    aurora: { name: '极光棱镜', p: [34, 224, 240],  s: [122, 133, 255], h: [156, 255, 214] },
    amber:  { name: '琥珀暖光', p: [255, 148, 71],  s: [250, 92, 148],  h: [255, 230, 158] },
    album:  { name: '封面动态取色', p: [150, 120, 255], s: [212, 116, 190], h: [255, 196, 150] }
  };

  const curStyle = () => STYLES.find(s => s.id === S.style) || STYLES[0];

  function pal() {
    const base = PALS[S.pal] || PALS.gold;
    if (S.pal !== 'album') return base;
    const t = performance.now() / 1000;
    const hue = (t * 18) % 360;
    const hsl = (h, s, l) => {
      const a = (s / 100) * Math.min(l / 100, 1 - l / 100);
      const f = n => {
        const k = (n + h / 30) % 12;
        const c = l / 100 - a * Math.max(-1, Math.min(k - 3, 9 - k, 1));
        return Math.round(255 * c);
      };
      return [f(0), f(8), f(4)];
    };
    return { name: base.name, p: hsl(hue, 72, 68), s: hsl((hue + 42) % 360, 66, 70), h: hsl((hue + 168) % 360, 88, 74) };
  }

  /* ────────────────────────── 声音模型 ────────────────────────── */

  const BANDS = 48;
  const audio = (() => {
    const v = new Float32Array(BANDS).fill(0.18);
    let t = 0, beat = 0;

    return {
      step(dt, gain) {
        t += dt;
        const beatDur = 60 / 96;
        const ph = (t % beatDur) / beatDur;
        const kick = Math.pow(1 - ph, 3.4);
        beat = beat * 0.84 + kick * 0.16;

        for (let i = 0; i < BANDS; i++) {
          const x = i / (BANDS - 1);
          const base = 0.26 + 0.42 * Math.exp(-x * 2.7);
          const f1 = 0.34 * Math.exp(-Math.pow((x - 0.16 - 0.05 * Math.sin(t * 0.68)) * 7.0, 2));
          const f2 = 0.25 * Math.exp(-Math.pow((x - 0.45 - 0.09 * Math.cos(t * 0.51)) * 9.5, 2));
          const f3 = 0.17 * Math.exp(-Math.pow((x - 0.79 + 0.06 * Math.sin(t * 0.43)) * 12.0, 2));
          const wob = Math.sin(t * (2.1 + x * 6.4) + i * 0.66) * 0.055;
          const jit = (Math.random() - 0.5) * 0.085;
          const low = kick * (0.5 * Math.exp(-x * 3.2));
          const target = clamp((base + f1 + f2 + f3 + wob + jit + low) * gain, 0, 1.35);
          const k = Math.min(1, dt * (15 - x * 6));
          v[i] += (target - v[i]) * k;
        }
        return { bands: v, beat, t };
      }
    };
  })();

  /* ────────────────────────── 六种画笔 ────────────────────────── */

  function smoothPath(ctx, pts, tension = 0.35) {
    ctx.beginPath();
    ctx.moveTo(pts[0][0], pts[0][1]);
    for (let i = 0; i < pts.length - 1; i++) {
      const p0 = pts[i - 1] || pts[i];
      const p1 = pts[i];
      const p2 = pts[i + 1];
      const p3 = pts[i + 2] || p2;
      const c1x = p1[0] + (p2[0] - p0[0]) * tension / 3;
      const c1y = p1[1] + (p2[1] - p0[1]) * tension / 3;
      const c2x = p2[0] - (p3[0] - p1[0]) * tension / 3;
      const c2y = p2[1] - (p3[1] - p1[1]) * tension / 3;
      ctx.bezierCurveTo(c1x, c1y, c2x, c2y, p2[0], p2[1]);
    }
  }

  function wavePoints(bands, w, h, amp, offset = 0) {
    const n = bands.length;
    const pts = [];
    for (let i = 0; i < n; i++) {
      const x = (i / (n - 1)) * w;
      const b = bands[i] * amp;
      pts.push([x, h - offset - b * h]);
    }
    return pts;
  }

  const PAINT = {
    prism(ctx, w, h, bands, p, o) {
      const n = bands.length, gap = w / n;
      const bw = Math.max(1.2, gap * 0.52);
      const pad = o.mirror ? h * 0.17 : 0;
      const baseH = h - pad;
      const g = ctx.createLinearGradient(0, baseH, 0, 0);
      g.addColorStop(0, rgba(p.p, 1));
      g.addColorStop(0.55, rgba(p.s, 1));
      g.addColorStop(1, rgba(p.h, 1));

      for (let i = 0; i < n; i++) {
        const b = clamp(bands[i], 0.02, 1.3);
        const bh = Math.max(1.5, b * baseH * 0.94);
        const x = i * gap + (gap - bw) / 2;
        ctx.fillStyle = g;
        ctx.globalAlpha = 0.72 + 0.28 * (i / n);
        ctx.beginPath();
        ctx.roundRect(x, baseH - bh, bw, bh, bw / 2);
        ctx.fill();

        if (o.mirror) {
          ctx.globalAlpha = 0.16;
          ctx.beginPath();
          ctx.roundRect(x, baseH + 1, bw, bh * 0.3, bw / 2);
          ctx.fill();
        }
        if (b > 0.34) {
          ctx.globalAlpha = 0.85;
          ctx.fillStyle = rgba(p.h, 0.9);
          ctx.beginPath();
          ctx.arc(x + bw / 2, baseH - bh - Math.max(2.4, h * 0.045), Math.max(0.7, bw * 0.22), 0, 7);
          ctx.fill();
          ctx.fillStyle = g;
        }
      }
      ctx.globalAlpha = 1;
    },

    aurora(ctx, w, h, bands, p, o) {
      const a = wavePoints(bands, w, h, 0.86, h * 0.06);
      const g = ctx.createLinearGradient(0, 0, 0, h);
      g.addColorStop(0, rgba(p.s, 0.72));
      g.addColorStop(0.6, rgba(p.p, 0.34));
      g.addColorStop(1, rgba(p.p, 0.02));

      smoothPath(ctx, a, 0.5);
      ctx.lineTo(w, h); ctx.lineTo(0, h); ctx.closePath();
      ctx.fillStyle = g; ctx.fill();

      ctx.lineWidth = Math.max(1, h * 0.012);
      ctx.strokeStyle = rgba(p.h, 0.9);
      smoothPath(ctx, a, 0.5); ctx.stroke();

      const rev = Array.from(bands).reverse().map(b => b * 0.72);
      const b2 = wavePoints(rev, w, h, 0.62, h * 0.2);
      smoothPath(ctx, b2, 0.5);
      ctx.strokeStyle = rgba(p.s, 0.55);
      ctx.lineWidth = Math.max(0.8, h * 0.008);
      ctx.stroke();

      if (o.mirror) {
        ctx.save();
        ctx.globalAlpha = 0.15;
        ctx.translate(0, h * 2);
        ctx.scale(1, -1);
        smoothPath(ctx, a, 0.5); ctx.fillStyle = rgba(p.p, 0.5); ctx.fill();
        ctx.restore();
      }
    },

    filaments(ctx, w, h, bands, p, o) {
      const n = bands.length, gap = w / n, cy = h / 2;
      for (let i = 0; i < n; i++) {
        const b = clamp(bands[i], 0.02, 1.3);
        const x = i * gap + gap / 2;
        const half = b * h * 0.46;
        const g = ctx.createLinearGradient(0, cy - half, 0, cy + half);
        g.addColorStop(0, rgba(p.h, 0.15));
        g.addColorStop(0.5, rgba(p.s, 0.95));
        g.addColorStop(1, rgba(p.p, 0.15));
        ctx.strokeStyle = g;
        ctx.lineWidth = Math.max(0.9, gap * 0.34);
        ctx.beginPath(); ctx.moveTo(x, cy - half); ctx.lineTo(x, cy + half); ctx.stroke();
        ctx.fillStyle = rgba(p.h, 0.55 + 0.45 * (b / 1.3));
        ctx.beginPath();
        ctx.arc(x, cy - half, Math.max(0.7, gap * 0.24), 0, 7); ctx.fill();
      }
      ctx.strokeStyle = rgba(p.s, 0.14);
      ctx.lineWidth = 1;
      ctx.beginPath(); ctx.moveTo(0, cy); ctx.lineTo(w, cy); ctx.stroke();
    },

    stardust(ctx, w, h, bands, p, o) {
      const cols = Math.min(24, bands.length);
      const rows = 4;
      const cw = w / cols, ch = h / rows;
      for (let r = 0; r < rows; r++) {
        for (let c = 0; c < cols; c++) {
          const idx = Math.floor((c / cols) * bands.length);
          const b = clamp(bands[idx] * (1 - Math.abs(r - 1.5) * 0.22), 0.02, 1.3);
          const rad = Math.max(0.6, (cw / 2) * 0.30 * (0.4 + b * 1.5));
          const x = c * cw + cw / 2, y = r * ch + ch / 2 + (1 - b) * ch * 0.16;
          ctx.fillStyle = r % 2 ? rgba(p.s, 0.28 + b * 0.6) : rgba(p.h, 0.3 + b * 0.65);
          ctx.beginPath(); ctx.arc(x, y, rad, 0, 7); ctx.fill();
          if (b > 0.72) {
            ctx.fillStyle = rgba([255, 255, 255], 0.35);
            ctx.beginPath(); ctx.arc(x, y, rad * 0.4, 0, 7); ctx.fill();
          }
        }
      }
    },

    liquid(ctx, w, h, bands, p, o) {
      const layers = [
        { amp: 0.5, off: h * 0.34, alpha: 0.26, col: p.p, lw: 1.4 },
        { amp: 0.66, off: h * 0.2, alpha: 0.4, col: p.s, lw: 1.8 },
        { amp: 0.82, off: h * 0.08, alpha: 0.62, col: p.h, lw: 2.2 }
      ];
      if (!o.mirror) layers.pop();
      layers.forEach((L, i) => {
        const pts = wavePoints(bands, w, h, L.amp, L.off);
        const g = ctx.createLinearGradient(0, 0, 0, h);
        g.addColorStop(0, rgba(L.col, L.alpha * 0.9));
        g.addColorStop(1, rgba(L.col, 0.02));
        smoothPath(ctx, pts, 0.55);
        ctx.lineTo(w, h); ctx.lineTo(0, h); ctx.closePath();
        ctx.fillStyle = g; ctx.fill();

        ctx.lineWidth = L.lw;
        ctx.strokeStyle = rgba(L.col, 0.55 + i * 0.14);
        smoothPath(ctx, pts, 0.55); ctx.stroke();
      });
      const spec = wavePoints(bands, w, h, 0.84, h * 0.13);
      ctx.strokeStyle = rgba([255, 255, 255], 0.5);
      ctx.lineWidth = 1;
      smoothPath(ctx, spec, 0.55); ctx.stroke();
    },

    pulse(ctx, w, h, bands, p, o) {
      const cy = h * 0.56;
      const n = bands.length, gap = w / n;
      ctx.strokeStyle = rgba(p.s, 0.3);
      ctx.lineWidth = 1;
      ctx.beginPath(); ctx.moveTo(0, cy); ctx.lineTo(w, cy); ctx.stroke();

      for (let i = 0; i < n; i++) {
        const b = clamp(bands[i], 0.02, 1.3);
        const x = i * gap + gap / 2;
        const hgt = b * h * (o.mirror ? 0.42 : 0.34);
        const g = ctx.createLinearGradient(0, cy - hgt, 0, cy + hgt * 0.4);
        g.addColorStop(0, rgba(p.h, 0.95));
        g.addColorStop(1, rgba(p.p, 0.15));
        ctx.strokeStyle = g;
        ctx.lineWidth = Math.max(0.9, gap * 0.3);
        ctx.beginPath(); ctx.moveTo(x, cy); ctx.lineTo(x, cy - hgt);
        ctx.moveTo(x, cy); ctx.lineTo(x, cy + hgt * 0.4); ctx.stroke();
      }

      const t = performance.now() / 1000;
      const cx = ((t * 0.19) % 1.25 - 0.12) * w;
      const trail = ctx.createLinearGradient(cx - w * 0.24, 0, cx, 0);
      trail.addColorStop(0, rgba(p.h, 0));
      trail.addColorStop(1, rgba(p.h, 0.85));
      ctx.strokeStyle = trail;
      ctx.lineWidth = 2;
      ctx.beginPath(); ctx.moveTo(Math.max(0, cx - w * 0.24), cy); ctx.lineTo(cx, cy); ctx.stroke();

      const gx = ctx.createRadialGradient(cx, cy, 0, cx, cy, Math.max(8, h * 0.16));
      gx.addColorStop(0, rgba([255, 255, 255], 0.95));
      gx.addColorStop(0.35, rgba(p.h, 0.7));
      gx.addColorStop(1, rgba(p.h, 0));
      ctx.fillStyle = gx;
      ctx.beginPath(); ctx.arc(cx, cy, Math.max(8, h * 0.16), 0, 7); ctx.fill();
    }
  };

  function paint(ctx, w, h, style, bands, p, o) {
    ctx.clearRect(0, 0, w, h);
    (PAINT[style] || PAINT.prism)(ctx, w, h, bands, p, o);
  }

  /* ────────────────────────── 画布管理 ────────────────────────── */

  const surfaces = [];
  function surface(canvas, styleGetter, opts = {}) {
    if (!canvas) return null;
    const ctx = canvas.getContext('2d');
    const item = { canvas, ctx, styleGetter, visible: true, w: 0, h: 0, dpr: 1, ...opts };
    surfaces.push(item);

    const fit = () => {
      const r = canvas.getBoundingClientRect();
      const dpr = clamp(window.devicePixelRatio || 1, 1, 2);
      const w = Math.max(1, Math.round(r.width)), h = Math.max(1, Math.round(r.height));
      if (w === item.w && h === item.h && dpr === item.dpr) return;
      item.w = w; item.h = h; item.dpr = dpr;
      canvas.width = Math.round(w * dpr);
      canvas.height = Math.round(h * dpr);
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    };
    fit();

    if ('ResizeObserver' in window) new ResizeObserver(fit).observe(canvas);
    else window.addEventListener('resize', fit);

    if ('IntersectionObserver' in window) {
      new IntersectionObserver(es => {
        es.forEach(e => { item.visible = e.isIntersecting; });
      }, { rootMargin: '120px' }).observe(canvas);
    }
    return item;
  }

  /* ────────────────────────── 元素引用 ────────────────────────── */

  const pill = $('#pill');
  const coverEl = $('.cover');
  const inlyric = $('#inlyric');
  const playIcon = $('#playIcon');
  const menu = $('#menu');
  const device = $('#device');
  const hero = $('#hero');
  const rim = $('.pill-rim');
  const wallBeam = $('.wall-beam');

  const pillSurface = surface($('#pillSpec'), () => S.style);
  const stageSurface = surface($('#vizStage'), () => S.style);

  /* 音量胶囊 */

  const CAPS = [
    { name: '网易云音乐', letter: '云', v: 78, muted: false },
    { name: 'Chrome',    letter: 'C', v: 42, muted: false },
    { name: '酷狗音乐',   letter: '酷', v: 64, muted: true },
    { name: '系统声音',   letter: '系', v: 96, muted: false }
  ];

  function buildCaps() {
    const host = $('#caps');
    host.innerHTML = '';
    CAPS.forEach((c, i) => {
      const el = document.createElement('div');
      el.className = 'cap' + (c.muted ? ' is-muted' : '');
      el.style.setProperty('--v', c.v + '%');
      el.tabIndex = 0;
      el.setAttribute('role', 'slider');
      el.setAttribute('aria-label', c.name + ' 音量');
      el.setAttribute('aria-valuemin', '0');
      el.setAttribute('aria-valuemax', '100');
      el.setAttribute('aria-valuenow', String(c.v));
      el.innerHTML = `
        <span class="cap-fill" aria-hidden="true"></span>
        <span class="cap-icon">${c.letter}</span>
        <span class="cap-name">${c.name}</span>
        <span class="cap-val">${c.v}%</span>
        <button class="cap-mute" type="button" aria-label="${c.name} 静音">
          <svg viewBox="0 0 12 12"><path d="M2 4.6v2.8h1.8L6.4 9.6V2.4L3.8 4.6z"/><path d="M8.4 4.5a2.2 2.2 0 0 1 0 3"/></svg>
        </button>`;

      const valEl = $('.cap-val', el);
      const sync = () => {
        el.style.setProperty('--v', c.v + '%');
        el.classList.toggle('is-muted', c.muted);
        valEl.textContent = c.muted ? '静音' : c.v + '%';
        el.setAttribute('aria-valuenow', String(c.v));
        $('#drawerFoot').textContent = c.muted
          ? c.name + ' 已静音 · 再点一下恢复'
          : c.name + ' · ' + c.v + '% · 拖动或滚轮继续调';
      };

      let dragging = false, moved = false, startX = 0;

      el.addEventListener('pointerdown', e => {
        if (e.target.closest('.cap-mute')) return;
        dragging = true; moved = false; startX = e.clientX;
        el.setPointerCapture(e.pointerId);
      });
      el.addEventListener('pointermove', e => {
        if (!dragging) return;
        if (Math.abs(e.clientX - startX) > 3) moved = true;
        if (!moved) return;
        const r = el.getBoundingClientRect();
        const pct = Math.round(clamp(((e.clientX - r.left) / r.width) * 100, 0, 100));
        c.v = pct;
        if (pct > 0) c.muted = false;
        sync();
      });
      el.addEventListener('pointerup', e => {
        if (dragging && !moved) {
          c.muted = !c.muted;
          sync();
        }
        dragging = false;
        el.releasePointerCapture?.(e.pointerId);
      });
      el.addEventListener('wheel', e => {
        e.preventDefault();
        c.v = Math.round(clamp(c.v + (e.deltaY > 0 ? -5 : 5), 0, 100));
        if (c.v > 0) c.muted = false;
        sync();
      }, { passive: false });
      $('.cap-mute', el).addEventListener('click', e => {
        e.stopPropagation();
        c.muted = !c.muted;
        sync();
      });
      el.addEventListener('keydown', e => {
        if (e.key === 'ArrowLeft' || e.key === 'ArrowRight') {
          e.preventDefault();
          c.v = Math.round(clamp(c.v + (e.key === 'ArrowRight' ? 5 : -5), 0, 100));
          if (c.v > 0) c.muted = false;
          sync();
        }
        if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); c.muted = !c.muted; sync(); }
      });

      host.appendChild(el);
      sync();
    });
  }

  /* ────────────────────────── 样式卡片 ────────────────────────── */

  function buildStyles() {
    const grid = $('#styleGrid');
    grid.innerHTML = '';
    STYLES.forEach((st, i) => {
      const card = document.createElement('button');
      card.type = 'button';
      card.className = 'style-card';
      card.dataset.style = st.id;
      card.setAttribute('aria-pressed', String(st.id === S.style));
      card.innerHTML = `
        <canvas class="sc-canvas"></canvas>
        <span class="sc-body">
          <span class="sc-name">${st.name}<em>${st.en}</em></span>
          <span class="sc-desc">${st.desc}</span>
        </span>`;
      card.addEventListener('click', () => setStyle(st.id));
      grid.appendChild(card);
      surface($('.sc-canvas', card), () => st.id, { small: true });
    });

    const chips = $('#specChips');
    chips.innerHTML = '';
    STYLES.forEach(st => {
      const b = document.createElement('button');
      b.type = 'button';
      b.className = 'chip';
      b.textContent = st.name;
      b.dataset.style = st.id;
      b.setAttribute('aria-pressed', String(st.id === S.style));
      b.addEventListener('click', () => setStyle(st.id));
      chips.appendChild(b);
    });
  }

  /* ────────────────────────── 交互与同步 ────────────────────────── */

  const LAYOUT_NAME = { standard: '标准平铺', optical: '光学主角', compact: '极简紧凑' };

  function setLayout(mode, quiet) {
    S.layout = mode;
    pill.dataset.layout = mode;
    $$('.wr').forEach(row => row.classList.toggle('is-active', row.dataset.layout === mode));
    $('#layoutName').textContent = LAYOUT_NAME[mode];
    $$('[data-layout]').forEach(b => {
      if (b.tagName === 'BUTTON') b.setAttribute('aria-pressed', String(b.dataset.layout === mode));
    });
  }

  function setStyle(id) {
    S.style = id;
    const st = curStyle();
    $('#vizName').textContent = st.name;
    $('#vizDesc').textContent = st.desc;
    $('#specName').textContent = st.name;
    $$('.style-card').forEach(c => c.setAttribute('aria-pressed', String(c.dataset.style === id)));
    $$('#specChips .chip').forEach(c => c.setAttribute('aria-pressed', String(c.dataset.style === id)));
    if (S.forceDraw) window.requestAnimationFrame(() => drawFrame(performance.now()));
  }

  function setPalette(key) {
    S.pal = key;
    const p = pal();
    $('#palName').textContent = p.name;
    $$('.dot').forEach(d => d.setAttribute('aria-pressed', String(d.dataset.pal === key)));
    if (key !== 'album') {
      const root = document.documentElement.style;
      root.setProperty('--blue', rgba(p.p));
      root.setProperty('--violet', rgba(p.s));
      root.setProperty('--gold', rgba(p.h));
    }
  }

  function setLyric(mode) {
    S.lyric = mode;
    const stage = $('#lyricStage');
    if (stage) stage.dataset.lyric = mode;
    if (device) device.dataset.lyric = mode;
    const cap = $('#lsCaption');
    if (cap) cap.textContent = {
      inline: '行内：歌词直接占用任务栏里的歌名位置',
      floating: '上方悬浮：桌面干净，歌词浮在任务栏之上',
      off: '关闭：只留一颗封面色块'
    }[mode];
    const names = { inline: '行内', floating: '悬浮', off: '关闭' };
    $('#lyricName').textContent = names[mode];
    $$('[data-lyric]').forEach(b => {
      if (b.tagName === 'BUTTON') b.setAttribute('aria-pressed', String(b.dataset.lyric === mode));
    });
    pill.classList.toggle('lyrics-on', mode === 'inline');
  }

  function applyToggles() {
    pill.classList.toggle('no-spec', !S.spectrum);
    pill.classList.toggle('no-pulse', !S.pulse);
    device.classList.toggle('light', S.light);
  }

  /* 控制面板 */

  let menuOpen = false;
  const menuLayer = () => document.getElementById('menuLayer');

  function openMenu() {
    if (menuOpen) return;
    menuOpen = true;
    const layer = menuLayer();
    layer.hidden = false;
    document.body.style.overflow = 'hidden';

    const arrow = $('#menuArrow');
    const mobile = window.matchMedia('(max-width: 860px)').matches;

    menu.removeAttribute('style');
    if (arrow) arrow.style.display = 'none';

    if (!mobile) {
      const pr = pill.getBoundingClientRect();
      const mw = menu.offsetWidth || 344;
      const vw = window.innerWidth;
      const left = Math.min(Math.max(12, pr.left - 24), vw - mw - 12);
      const maxH = Math.max(240, Math.min(pr.top - 26, 720));
      menu.style.maxHeight = maxH + 'px';
      menu.style.left = left + 'px';
      menu.style.top = Math.max(12, pr.top - menu.offsetHeight - 16) + 'px';

      if (arrow) {
        const panelBottom = parseFloat(menu.style.top) + menu.offsetHeight;
        arrow.style.display = 'block';
        arrow.style.left = Math.min(Math.max(left + 34, pr.left + 30), left + mw - 34) + 'px';
        arrow.style.top = panelBottom + 'px';
      }
    }

    const scrim = $('.menu-scrim', layer);
    if (GSAP_OK && !reduce) {
      gsap.fromTo(scrim, { opacity: 0 }, { opacity: 1, duration: 0.3, ease: 'power2.out' });
      gsap.fromTo(menu, { opacity: 0, scale: 0.96, y: 12, transformOrigin: '0% 100%' },
        { opacity: 1, scale: 1, y: 0, duration: 0.34, ease: 'power3.out' });
    }
    const first = menu.querySelector('button, a, input');
    if (first) setTimeout(() => first.focus({ preventScroll: true }), 60);
  }

  function closeMenu() {
    if (!menuOpen) return;
    menuOpen = false;
    document.body.style.overflow = '';

    if (GSAP_OK && !reduce) {
      const scrim = $('.menu-scrim', menuLayer());
      gsap.to(scrim, { opacity: 0, duration: 0.2, ease: 'power2.in' });
      gsap.to(menu, {
        opacity: 0, scale: 0.98, y: 6, duration: 0.2, ease: 'power2.in',
        onComplete() {
          const l = menuLayer(); if (l) l.hidden = true;
          gsap.set(menu, { clearProps: 'opacity,transform' });
          gsap.set(scrim, { clearProps: 'opacity' });
        }
      });
    } else {
      const l = menuLayer(); if (l) l.hidden = true;
    }
  }

  function wireMenu() {
    pill.addEventListener('contextmenu', e => {
      e.preventDefault();
      if (menuOpen) closeMenu(); else openMenu();
    });
    pill.addEventListener('keydown', e => {
      if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); menuOpen ? closeMenu() : openMenu(); }
    });

    document.addEventListener('pointerdown', e => {
      if (!menuOpen) return;
      if (menu.contains(e.target) || pill.contains(e.target)) return;
      closeMenu();
    });
    document.addEventListener('keydown', e => { if (e.key === 'Escape') closeMenu(); });
    window.addEventListener('scroll', () => { if (menuOpen && window.scrollY > 40) closeMenu(); }, { passive: true });

    $$('#segLayout button').forEach(b => b.addEventListener('click', () => setLayout(b.dataset.layout)));

    // 悬停「形态」里的三条宽度，首屏光条同步切过去
    $$('.wr').forEach(row => {
      row.addEventListener('pointerenter', () => setLayout(row.dataset.layout, true));
    });
    $$('#segLyric button, #segLyricDemo button').forEach(b => b.addEventListener('click', () => setLyric(b.dataset.lyric)));

    $('#tSpectrum').addEventListener('change', e => { S.spectrum = e.target.checked; applyToggles(); });
    $('#tMirror').addEventListener('change', e => { S.mirror = e.target.checked; });
    $('#tPulse').addEventListener('change', e => { S.pulse = e.target.checked; applyToggles(); });
    $('#tFullscreen').addEventListener('change', e => {
      $('#drawerFoot').textContent = e.target.checked ? '全屏与游戏时会自动避让隐藏' : '全屏时也保持可见';
    });
    $('#tTheme').addEventListener('change', e => { S.light = e.target.checked; applyToggles(); });

    const gain = $('#gain');
    gain.addEventListener('input', () => {
      S.gain = parseFloat(gain.value);
      $('#gainVal').textContent = S.gain.toFixed(2) + 'x';
    });

    const dots = $('#palDots');
    dots.innerHTML = '';
    Object.keys(PALS).forEach(k => {
      const b = document.createElement('button');
      b.type = 'button'; b.className = 'dot'; b.dataset.pal = k;
      b.setAttribute('aria-label', PALS[k].name);
      b.setAttribute('aria-pressed', String(k === S.pal));
      b.addEventListener('click', () => setPalette(k));
      dots.appendChild(b);
    });
  }

  /* 播放控件（装饰，但状态是真的） */

  function wireTransport() {
    pill.addEventListener('click', e => {
      const btn = e.target.closest('[data-act]');
      if (!btn) return;
      const act = btn.dataset.act;
      if (act === 'play') {
        S.playing = !S.playing;
        playIcon.innerHTML = S.playing
          ? '<path d="M6 3.6 12.2 8 6 12.4z"/>'
          : '<path d="M5.4 3.4h2.2v9.2H5.4zM8.6 3.4h2.2v9.2H8.6z"/>';
      }
      if (act === 'prev' || act === 'next') {
        const list = [
          ['夜航星', '不才 · 夜的第七章'],
          ['轨道电梯', '雾屿 · 低空飞行'],
          ['第七次日落', '薄荷汽水 · 夏日限定']
        ];
        const i = list.findIndex(t => t[0] === $('.ptitle').textContent);
        const nx = list[(i + (act === 'next' ? 1 : list.length - 1)) % list.length];
        $('.ptitle').textContent = nx[0];
        $('.psub').textContent = nx[1];
        if (GSAP_OK) gsap.fromTo('.pmeta', { opacity: 0.2, x: act === 'next' ? 8 : -8 }, { opacity: 1, x: 0, duration: 0.45, ease: 'power3.out' });
      }
      if (act === 'drawer') {
        openMenu();
      }
    });

    pill.addEventListener('mouseenter', () => {
      if (S.layout === 'optical') pill.classList.add('is-hover-expand');
    });
    pill.addEventListener('mouseleave', () => pill.classList.remove('is-hover-expand'));

    // 滚轮切换媒体应用
    $('.pmeta').addEventListener('wheel', e => {
      e.preventDefault();
      const list = [
        ['夜航星', '不才 · 夜的第七章'],
        ['轨道电梯', '雾屿 · 低空飞行'],
        ['第七次日落', '薄荷汽水 · 夏日限定']
      ];
      const i = list.findIndex(t => t[0] === $('.ptitle').textContent);
      const nx = list[(i + (e.deltaY > 0 ? 1 : list.length - 1)) % list.length];
      $('.ptitle').textContent = nx[0];
      $('.psub').textContent = nx[1];
    }, { passive: false });
  }

  /* ────────────────────────── 手势表 ────────────────────────── */

  const GESTURES = [
    ['专辑封面 / 模式按钮', '左键', '循环切换三种布局'],
    ['三柱图标', '左键', '开关频谱显示（关闭时图标带斜杠）'],
    ['频谱区域', '左键 · 滚轮', '在六种光学光谱之间切换'],
    ['播放控制按钮', '左键', '上一曲 / 播放暂停 / 下一曲'],
    ['播放信息板块', '滚轮', '在当前出声的媒体应用之间切换'],
    ['抽屉开关 / 托盘图标', '左键', '展开任务栏内的多音源抽屉'],
    ['音源胶囊', '点击 · 滑动 · 滚轮', '静音切换 / 拖动调音 / ±5% 微调'],
    ['配色圆点', '左键', '动态取色或预设光学主题'],
    ['主条 / 托盘图标', '右键', '打开实体光学控制面板'],
    ['主条任意位置', 'Alt + 左键拖动', '在任务栏空白区微调停靠位置']
  ];

  function buildGestures() {
    const ul = $('#gestureList');
    ul.innerHTML = GESTURES.map(([area, act, effect]) => {
      const keys = act.split(/\s*[·+]\s*/).map(k => k === '左键' || k === '右键'
        ? `<kbd>${k}</kbd>` : k === '滚轮' || k === '滑动' || k === '点击'
        ? `<kbd>${k}</kbd>` : `<b>${k}</b>`).join('<span style="color:#4a4f61">+</span>');
      return `<li><span class="g-area">${area}</span><span class="g-act">${keys}</span>
              <span class="g-effect">${effect}</span></li>`;
    }).join('');
  }

  /* ────────────────────────── 滚动动效 ────────────────────────── */

  const GSAP_OK = typeof window.gsap !== 'undefined';
  if (GSAP_OK && window.ScrollTrigger) gsap.registerPlugin(ScrollTrigger);

  function animate() {
    const skip = el => el.matches('.log li');
    const reveals = $$('.reveal').filter(el => !skip(el));
    gsap.set(reveals, { opacity: 0, y: 26 });

    reveals.forEach(el => {
      gsap.to(el, {
        opacity: 1, y: 0, duration: 0.85, ease: 'power3.out',
        scrollTrigger: { trigger: el, start: 'top 86%', once: true }
      });
    });

    // 数字：滚到位再数
    $$('[data-count]').forEach(el => {
      const target = parseFloat(el.dataset.count);
      const obj = { v: 0 };
      gsap.to(obj, {
        v: target, duration: 1.25, ease: 'power2.out',
        scrollTrigger: { trigger: el, start: 'top 88%', once: true },
        onUpdate() { el.textContent = Math.round(obj.v); }
      });
    });

    // 手势行：连线先出，节点后落
    gsap.fromTo('#gestures li',
      { opacity: 0, y: 18 },
      { opacity: 1, y: 0, duration: 0.6, ease: 'power2.out', stagger: 0.055,
        scrollTrigger: { trigger: '#gestures', start: 'top 78%', once: true } });

    gsap.fromTo('.log li',
      { opacity: 0, y: 20 },
      { opacity: 1, y: 0, duration: 0.7, ease: 'power3.out', stagger: 0.12,
        scrollTrigger: { trigger: '.log', start: 'top 80%', once: true } });

    gsap.fromTo('.style-card',
      { opacity: 0, y: 18 },
      { opacity: 1, y: 0, duration: 0.6, ease: 'power2.out', stagger: 0.06,
        scrollTrigger: { trigger: '#styleGrid', start: 'top 84%', once: true } });

    // 首屏：两层不同速率的景深 + 光带张开
    const heroTl = gsap.timeline({
      scrollTrigger: {
        trigger: '#hero', start: 'top top', end: '+=115%',
        pin: !window.matchMedia('(max-width: 860px)').matches, scrub: 0.5, anticipatePin: 1
      }
    });
    heroTl
      .to('.wall', { scale: 1.16, yPercent: 5, ease: 'none' }, 0)
      .to('.hero-title', { scale: 0.84, yPercent: -8, ease: 'none', transformOrigin: '50% 30%' }, 0)
      .to('.hero-inner .kicker, .hero-sub, .hero-cta', { y: -26, opacity: 0, ease: 'none', duration: 0.6 }, 0)
      .to(wallBeam, { scaleX: 2.2, opacity: 1, ease: 'none' }, 0)
      .to('#device', { y: 6, ease: 'none' }, 0);

    // 字幕：逐字亮起（滑动驱动）
    gsap.fromTo('.ls-float', { y: 18, opacity: 0.4 }, {
      y: 0, opacity: 1, ease: 'none',
      scrollTrigger: { trigger: '#lyricStage', start: 'top 78%', end: 'bottom 45%', scrub: true }
    });

    ScrollTrigger.refresh();
  }

  function staticReveal() {
    $$('.reveal').forEach(el => { el.style.opacity = 1; el.style.transform = 'none'; });
    $$('[data-count]').forEach(el => { el.textContent = el.dataset.count; });
    // 静态/无动画时把卡拉 OK 扫光停在半句上，画面不至于全暗
    $$('.ly-line, .wl-line, .inlyric').forEach(el => el.style.setProperty('--p', '46%'));
  }

  /* ────────────────────────── 主循环 ────────────────────────── */

  let last = performance.now();
  let progress = 0.28;
  const lyricText = '让光替声音说话';
  inlyric.textContent = lyricText;
  inlyric.dataset.text = lyricText;

  const lyricLines = $$('.ly-line');

  function drawFrame(now) {
    const dt = clamp((now - last) / 1000, 0, 0.05);
    last = now;

    const frame = audio.step(dt, S.gain);
    const p = pal();
    const o = { mirror: S.mirror, pulse: S.pulse, small: false };

    surfaces.forEach(s => {
      if (s.w < 2) return;
      if (!s.visible && !S.forceDraw) return;
      if (s.canvas.id === 'pillSpec' && !S.spectrum) return;
      paint(s.ctx, s.w, s.h, s.styleGetter(), frame.bands, p, o);
    });

    // 进度与流光
    progress = (progress + dt / 26) % 1;
    if (rim) rim.style.setProperty('--rim', Math.round(progress * 360) + 'deg');

    if (S.pulse) {
      pill.classList.toggle('beat', frame.beat > 0.55);
      device.classList.toggle('beat', frame.beat > 0.55);
      document.documentElement.style.setProperty('--beat', frame.beat.toFixed(3));
    } else {
      pill.classList.remove('beat');
      device.classList.remove('beat');
    }

    // 歌词扫光
    const wlLine = document.querySelector('.wl-line');
    if (S.lyric === 'inline' || S.lyric === 'floating') {
      const cyc = (now / 1000 / 9) % 1;
      const chars = lyricText.length;
      const pos = cyc < 0.72 ? (cyc / 0.72) : 1;
      const step = Math.min(1, pos * 1.06);
      const pct = (step * chars / chars) * 100;
      inlyric.style.setProperty('--p', pct.toFixed(1) + '%');
      lyricLines.forEach(el => el.style.setProperty('--p', pct.toFixed(1) + '%'));
      if (wlLine) wlLine.style.setProperty('--p', pct.toFixed(1) + '%');
    } else {
      const cyc = (now / 1000) % 10;
      const pct = clamp((cyc / 7) * 100, 0, 100);
      lyricLines.forEach(el => el.style.setProperty('--p', pct.toFixed(1) + '%'));
      if (wlLine) wlLine.style.setProperty('--p', pct.toFixed(1) + '%');
    }
  }

  function loop(now) {
    drawFrame(now);
    requestAnimationFrame(loop);
  }

  /* ────────────────────────── 启动 ────────────────────────── */

  function boot() {
    const staticMode = new URLSearchParams(location.search).get('static') === '1';

    buildStyles();
    buildCaps();
    buildGestures();
    wireMenu();
    wireTransport();

    setLayout('standard', true);
    setStyle('prism');
    setPalette('gold');
    setLyric('floating');
    applyToggles();

    if (reduce || staticMode) {
      staticReveal();
      S.forceDraw = true;
      surfaces.forEach(s => { s.visible = true; });
      drawFrame(performance.now());
      drawFrame(performance.now() + 40);
      $$('.ly-line, .wl-line, .inlyric').forEach(el => el.style.setProperty('--p', '46%'));
    } else {
      if (GSAP_OK && window.ScrollTrigger) animate();
      else staticReveal();
      requestAnimationFrame(loop);
    }

    // 导航吸附
    const nav = $('#nav');
    const onScroll = () => nav.classList.toggle('is-stuck', window.scrollY > 24);
    onScroll();
    window.addEventListener('scroll', onScroll, { passive: true });
  }

  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', boot);
  else boot();
})();
