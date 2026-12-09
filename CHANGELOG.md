# Changelog

All notable changes to **LumenBar** will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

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
