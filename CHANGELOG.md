# Changelog

All notable changes to **LumenBar** will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.0] - 2026-12-09

### Added
- Native Windows 11 taskbar docking inside the left blank region (`Shell_TrayWnd`) with DPI scaling, light/dark theme adaptation, and fullscreen suppression.
- 3 layout modes (`Standard`, `OpticalFocus`, `Compact`) with smooth 280ms morph transitions and `Alt + Drag` horizontal offset adjustment.
- Real-time WASAPI Loopback 48-band FFT spectrum processor and 4 optical visual styles (`PrismBars`, `AuroraWave`, `OpticalFilaments`, `StardustMatrix`) rendered via Direct3D 11 + Direct2D 1 + DirectComposition.
- Beat-reactive outer halo and gradient rim plus 4 color themes (`AutoAlbum`, `StarlightGold`, `AuroraPrism`, `AmberGlass`).
- Inline audio source drawer (`IAudioSessionManager2`) with mute toggle, wheel volume adjustment, stable session ordering with hysteresis, and hover lock.
- WinRT SMTC media metadata, playback controls, and NetEase Cloud Music bilingual single-line scrolling lyrics (`Off`, `InlineSubtitle`, `FloatingAbove`) with `±0.5s` timeline offset adjustment and local cache.
- Custom opaque Direct2D optical context menu, Windows autostart toggle, and embedded minimalist starlight soundwave icon (`assets/lumen-bar.ico`).
