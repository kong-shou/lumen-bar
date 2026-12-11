<div align="center">
  <img src="assets/lumen-bar.png" width="96" height="96" alt="LumenBar Icon" />
  <h1>LumenBar</h1>
  <p><strong>Ultra-lightweight Windows 11 taskbar optical audio spectrum &amp; media strip</strong></p>
  <p>
    <img src="https://img.shields.io/badge/OS-Windows%2011-0078D4?style=flat-square&logo=windows11&logoColor=white" alt="Windows 11" />
    <img src="https://img.shields.io/badge/Rust-2021-DEA584?style=flat-square&logo=rust&logoColor=white" alt="Rust" />
    <img src="https://img.shields.io/badge/Render-Direct2D%20%2B%20DComp-6C5CE7?style=flat-square" alt="Direct2D + DirectComposition" />
    <a href="https://github.com/kong-shou/lumen-bar/releases"><img src="https://img.shields.io/github/v/release/kong-shou/lumen-bar?style=flat-square&color=FF6B9D" alt="Latest Release" /></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-green?style=flat-square" alt="MIT License" /></a>
  </p>
  <p><a href="README.md">简体中文</a> · English</p>
</div>

<!-- Preview placeholder: uncomment after adding screenshots or a GIF (e.g. docs/preview.gif)
![LumenBar Preview](docs/preview.gif)
-->

LumenBar is a native Windows desktop tool built purely in **Rust** with **Win32, Direct3D 11, Direct2D 1, and DirectComposition**. It docks cleanly inside blank regions of the Windows 11 taskbar to render real-time audio spectrum visuals, optical border playback progress, custom backgrounds, per-app volume pills, SMTC media controls, and synchronized word-by-word karaoke lyrics.

---

## Features

- **Native Taskbar Integration (Centered, Left-Aligned & Multi-Monitor)**
  - Detects available blank spans on both primary (`Shell_TrayWnd`) and secondary (`Shell_SecondaryTrayWnd`) monitors via UI Automation, supporting **Auto / Dock Left / Dock Right** alignment and monitor switching.
  - Adapts automatically to DPI scaling and light/dark taskbar themes, hiding when fullscreen apps are active.
- **3 Layout Modes with Smooth Morph Transitions**
  - **Standard**: Full strip with album art, track info, spectrum stage, transport controls, and audio source drawer trigger.
  - **OpticalFocus**: Showcases artwork and the spectrum stage at rest, smoothly revealing controls on hover or track changes.
  - **Compact**: Minimal footprint that reuses the title slot when inline lyrics are enabled.
- **6 Optical Spectrum Styles, Detail Controls & Border Progress**
  - Styles: **PrismBars**, **AuroraWave**, **OpticalFilaments**, **StardustMatrix**, **LiquidGlassWave**, and **PulseLine**.
  - Includes **Gain/Sensitivity (`0.50x ~ 1.80x`)**, toggleable **Glass Reflection** and **Border Pulse** (beat-reactive window/halo/art pulsing), standby breathing shimmer, and an optical **border progress beam** tracing clockwise along the rounded strip perimeter.
- **Custom Background Layer**
  - Includes a built-in adapted panoramic wallpaper (`assets/default-bg.jpg`), or lets you disable it or choose any local PNG/JPG/BMP/WebP image with adjustable opacity (`20% ~ 95%`).
- **Seamless Audio Hot-Swap & Per-App Source Drawer**
  - Monitors default output endpoint changes every `350ms` and rebinds WASAPI Loopback automatically when headphones, Bluetooth audio, or display speakers are switched.
  - Scroll over any app pill to adjust volume (`±5%`) or click to mute/unmute with hover-locked anti-jitter ordering.
- **Multi-Source Word Karaoke Lyrics & Candidate Reload**
  - Dedicated support for **NetEase Cloud Music** (`playingList` + YRC word timings + LRC) and **Kugou Music** (local `.krc` decryption + online metadata/duration lookup), plus universal online fallback across **NetEase / Kugou / LrcApi / LRCLIB** for any other media player.
  - Renders horizontal word-by-word karaoke sweep highlighting in both inline and floating modes, with **Reload / Alt** candidate switching and `±0.5s` timeline nudges.
- **Auto Bilingual UI & Lightweight Update Checker**
  - Automatically detects Windows UI language (`Auto / 简体中文 / English`, switchable in menu) and checks `kong-shou/lumen-bar` GitHub Releases on demand.

---

## Quick Start

### Option 1: Download Prebuilt Binary

1. Download `lumen-bar-windows-x64.zip` from [Releases](https://github.com/kong-shou/lumen-bar/releases).
2. Extract anywhere and run `lumen-bar.exe`.
3. Right-click the strip or system tray icon to open the opaque Direct2D control panel.

### Option 2: Build from Source

**Requirements:**
- Windows 10 / Windows 11
- [Rust toolchain](https://rustup.rs/) (MSVC target)
- Visual Studio Build Tools with Windows 10/11 SDK (`rc.exe` for compiling `assets/lumen-bar.rc`)

```powershell
git clone https://github.com/kong-shou/lumen-bar.git
cd lumen-bar

cargo test --locked
cargo build --release --locked
.\target\release\lumen-bar.exe --smoke-test
```

---

## Controls

| Target / Gesture | Action | Behavior |
| --- | --- | --- |
| Album Art / Mode Button | Left Click | Cycle layout mode (`Standard` → `Optical` → `Compact`) |
| Spectrum Toggle Button (3-bar icon) | Left Click | Show / hide optical spectrum visuals (slashed icon when off) |
| Spectrum Canvas | Left Click / Scroll | Cycle 6 optical spectrum styles (when spectrum is enabled) |
| Media Buttons | Left Click | Previous / Play-Pause / Next via SMTC |
| Playback Info (Art / Track / Controls) | Mouse Wheel | Switch active SMTC media app (e.g., NetEase / Kugou / Chrome) |
| Drawer Button / Tray Icon | Left Click | Toggle inline audio source drawer |
| Audio Source Pill | Left Click / Drag / Scroll | Toggle mute / Slide volume directly / Fine adjust (`±5%`) |
| Theme Dot | Left Click | Select color theme |
| Strip / Tray Icon | Right Click | Toggle opaque optical control menu |
| Strip Body | `Alt` + Left Drag | Fine-tune horizontal offset in the taskbar blank space |

---

## Configuration & Storage

- **Settings**: `%APPDATA%\LumenBar\config.json`
- **Lyrics Cache**: `%APPDATA%\LumenBar\lyrics_cache\`
- **Autostart Registry Key** (when enabled): `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\LumenBar`

---

## Changelog

See [CHANGELOG.md](CHANGELOG.md).

## License

Licensed under the [MIT License](LICENSE).
