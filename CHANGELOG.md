# Changelog

All notable changes to **LumenBar** will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.3.0] - 2026-12-12

### Added
- **频谱显示开关 / Spectrum Display Toggle**: Added a persistent `spectrum_enabled` toggle controlled directly by left-clicking the 3-bar equalizer micro-button on the strip (replacing its style-switching action and showing a dimmed slashed OFF icon state) as well as the `频谱开关` / `Spectrum` chip in the optical right-click menu. Clicking or scrolling the spectrum canvas continues to cycle the 6 optical spectrum styles while enabled, and Compact mode automatically expands the text/lyric width when the spectrum is hidden.
- **窗口节奏闪动开关 / Window & Border Beat Pulse Toggle**: Added a persistent `window_pulse` option (`窗口闪动` / `Border Pulse`, enabled by default) in config and the optical right-click menu to toggle beat-reactive border, outer halo, progress bloom, and album-art pulsing while preserving a calm static rim.
- **全屏 / 游戏免打扰开关 / Fullscreen & Game Do-Not-Disturb Toggle**: Added a persistent `hide_in_fullscreen` option (`全屏 / 游戏免打扰` / `Hide in Fullscreen / Games`, enabled by default) so users can choose whether LumenBar auto-hides or remains visible during fullscreen apps and games.
- **滚轮切换媒体应用 / Mouse-Wheel Media App Switching**: Scrolling the mouse wheel over the playback info area (album art, track title/subtitle, transport buttons, or Optical Focus reveal capsule) cycles smoothly across all active Windows SMTC media apps with stable session ordering, pinned transport control, automatic fallback when a pinned app closes, and localized toast feedback.

### Fixed
- **歌词跟随播放进度同步滚动 / Playback-Synced Lyric Scrolling**: Replaced fixed-speed ping-pong marquee scrolling on inline taskbar lyrics (and overflowing floating lyrics) with horizontal scroll tracking tied directly to karaoke playback progress, keeping the currently sung phrase centered in view across fast, slow, and bilingual lines.
- **专辑封面同步延迟与错图修复 / Delayed & Mismatched SMTC Album Cover Updates**: Added byte-level FNV-1a thumbnail change detection with fast post-switch SMTC polling (`250ms` when missing or matching the previous track) plus `Arc::ptr_eq`-safe bitmap caching in the renderer so async cover updates never display a stale cover or skip updates on allocator reuse.
- **短曲与纯音乐进度条狂飙修复 / Short & Instrumental Track Progress Racing**: Removed KRC duration fabrication from opening credit timestamps (`parse_krc`), enforced authoritative duration precedence (SMTC / NetEase local `playingList` / UIA player bar duration over lyric-inferred fallbacks), and bumped `LYRICS_CACHE_VERSION = 2` to auto-heal previously cached `.krc` entries.

## [0.2.0] - 2026-12-09

### Added
- **Word-by-word Karaoke Lyrics**: Parsed word-level timing tags for both Kugou `.krc` and NetEase `yrc`, rendered with synchronized horizontal sweep highlighting across inline and floating lyrics.
- **Manual Lyric Reload & Candidate Switching**: Added a one-click `Reload / Alt` button in the right-click menu to skip cache and cycle across alternative online lyric sources.
- **2 New Optical Spectrum Styles & Detail Toggles**: Added **Liquid Glass Wave** and **Pulse Line** styles, a glass **Reflection** toggle, and **Gain / Sensitivity (`0.50x ~ 1.80x`)** control plus subtle standby breathing animation.
- **Seamless Audio Output Hot-Swap**: Automatically detects default audio endpoint changes (headphones, Bluetooth speakers, monitor audio) in both WASAPI loopback capture and per-app session enumeration with zero manual restart.
- **Left-Aligned Taskbar & Multi-Monitor Docking**: Added UIA detection for both centered and left-aligned Windows 11 taskbars, explicit **Auto / Dock Left / Dock Right** alignment modes, and `Shell_SecondaryTrayWnd` multi-monitor switching.
- **Bilingual UI (`Auto / 简体中文 / English`)**: Localized context menu, tray tooltip, and toasts following Windows system language or manual toggle.
- **Lightweight GitHub Update Checker**: Added an on-demand release checker querying `kong-shou/lumen-bar` latest release with one-click browser open when an update is available.
- **Custom Background & Border Progress** (included from post-v0.1 polish): Adapted panoramic `assets/default-bg.jpg`, local image picker, opacity control, Kugou `.krc` + universal online lyrics APIs, improved SMTC timeline sync, and clockwise optical border playback progress.
- **Direct Drag-Slider Volume Control on Audio Source Pills**: Left-drag horizontally (or click along the bottom slider track) on any audio source pill to adjust per-app volume smoothly with live fill wash, glowing slider thumb, and 25ms audio session response while preserving click-to-mute and mouse-wheel adjustment.

### Fixed
- **Manual Seek / Scrubbing Progress Synchronization**: Added UI Automation progress tracking and clock reconciliation (`src/media/uia_progress.rs`) so manually dragging the playback timeline in desktop players immediately snaps floating/inline lyrics and border progress to the new timestamp without snapping back on integer-second lag.

## [0.1.0] - 2026-12-09

### Added
- Native Windows 11 taskbar docking inside the left blank region (`Shell_TrayWnd`) with DPI scaling, light/dark theme adaptation, and fullscreen suppression.
- 3 layout modes (`Standard`, `OpticalFocus`, `Compact`) with smooth 280ms morph transitions and `Alt + Drag` horizontal offset adjustment.
- Real-time WASAPI Loopback 48-band FFT spectrum processor and 4 optical visual styles (`PrismBars`, `AuroraWave`, `OpticalFilaments`, `StardustMatrix`) rendered via Direct3D 11 + Direct2D 1 + DirectComposition.
- Beat-reactive outer halo and gradient rim plus 4 color themes (`AutoAlbum`, `StarlightGold`, `AuroraPrism`, `AmberGlass`).
- Inline audio source drawer (`IAudioSessionManager2`) with mute toggle, wheel volume adjustment, stable session ordering with hysteresis, and hover lock.
- WinRT SMTC media metadata, playback controls, and NetEase Cloud Music bilingual single-line scrolling lyrics (`Off`, `InlineSubtitle`, `FloatingAbove`) with `±0.5s` timeline offset adjustment and local cache.
- Custom opaque Direct2D optical context menu, Windows autostart toggle, and embedded minimalist starlight soundwave icon (`assets/lumen-bar.ico`).
