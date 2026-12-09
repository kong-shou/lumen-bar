<div align="center">
  <img src="assets/lumen-bar.png" width="96" height="96" alt="LumenBar Icon" />
  <h1>LumenBar</h1>
  <p><strong>Ultra-lightweight Windows 11 taskbar optical audio spectrum &amp; media strip</strong></p>
  <p>
    <img src="https://img.shields.io/badge/OS-Windows%2011-0078D4?style=flat-square&logo=windows11&logoColor=white" alt="Windows 11" />
    <img src="https://img.shields.io/badge/Rust-2021-DEA584?style=flat-square&logo=rust&logoColor=white" alt="Rust" />
    <img src="https://img.shields.io/badge/Render-Direct2D%20%2B%20DComp-6C5CE7?style=flat-square" alt="Direct2D + DirectComposition" />
    <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-green?style=flat-square" alt="MIT License" /></a>
  </p>
  <p><a href="README.md">简体中文</a> · English</p>
</div>

<!-- Preview placeholder: uncomment after adding screenshots or a GIF (e.g. docs/preview.gif)
![LumenBar Preview](docs/preview.gif)
-->

LumenBar is a native Windows desktop tool built purely in **Rust** with **Win32, Direct3D 11, Direct2D 1, and DirectComposition**. It docks cleanly inside the left blank region of the Windows 11 taskbar to render real-time audio spectrum visuals, per-app volume pills, SMTC media controls, and synchronized single-line scrolling lyrics.

---

## Features

- **Native Taskbar Integration**
  - Detects the left blank bounds of `Shell_TrayWnd` via UI Automation, adapts to DPI scaling and light/dark taskbar themes, and hides automatically when fullscreen apps are active.
- **3 Layout Modes with Morph Transitions**
  - **Standard**: Full strip with album art, track info, 48-band spectrum, controls, and audio source drawer trigger.
  - **OpticalFocus**: Highlights album art and the spectrum stage at rest, smoothly revealing controls on hover or track change.
  - **Compact**: Minimal taskbar footprint that reuses the title slot when inline lyrics are enabled.
- **4 Optical Spectrum Styles & 4 Color Themes**
  - Styles: **PrismBars**, **AuroraWave**, **OpticalFilaments**, and **StardustMatrix**.
  - Themes: **AutoAlbum** (adaptive album art palette), **StarlightGold**, **AuroraPrism**, and **AmberGlass**, paired with a beat-reactive outer halo and rim.
- **Per-App Audio Source Drawer**
  - Computes 48 frequency bands via WASAPI Loopback + 2048-pt FFT (`rustfft`) and enumerates active audio sessions (`IAudioSessionManager2`) with hysteresis and hover-locked ordering to eliminate jitter.
  - Scroll over any session pill to adjust volume (`±5%`) or click to mute/unmute.
- **NetEase Cloud Music Single-Line Bilingual Lyrics**
  - Combines WinRT SMTC playback tracking with local NetEase queue matching (`playingList`), remote fallback lookup, and disk caching.
  - Switchable between **Off**, **InlineSubtitle** (inside the strip), and **FloatingAbove** (click-through overlay above the bar), with quick `-0.5s` / `0.0s` / `+0.5s` timeline nudges.
- **Zero WebView / Zero Runtime Bloat**
  - Uses pure GPU Direct2D rendering and a custom opaque Direct2D control menu; standalone release binary is ~1.8 MB.

---

## Quick Start

### Option 1: Download Prebuilt Binary

1. Download `lumen-bar-windows-x64.zip` from [Releases](../../releases).
2. Extract it anywhere and run `lumen-bar.exe`.
3. Right-click the strip or system tray icon to customize layout mode, optical style, theme, lyrics mode, or toggle Windows autostart.

### Option 2: Build from Source

**Requirements:**
- Windows 10 / Windows 11
- [Rust toolchain](https://rustup.rs/) (MSVC target)
- Visual Studio Build Tools with Windows 10/11 SDK (`rc.exe` for compiling `assets/lumen-bar.rc`)

```powershell
git clone https://github.com/<your-username>/lumen-bar.git
cd lumen-bar

cargo test --locked
cargo build --release --locked
.\target\release\lumen-bar.exe --smoke-test
```

---

## Controls

| Target / Gesture | Action | Behavior |
| --- | --- | --- |
| Album Art / Mode Button | Left Click | Cycle layout mode (`Standard` → `OpticalFocus` → `Compact`) |
| Spectrum / Style Button | Left Click / Scroll | Cycle 4 optical spectrum styles |
| Media Buttons | Left Click | Previous / Play-Pause / Next via SMTC |
| Drawer Button / Tray Icon | Left Click | Toggle inline audio source drawer |
| Audio Source Pill | Left Click | Mute / unmute process audio session |
| Audio Source Pill | Mouse Wheel | Adjust process volume (`±5%`) |
| Theme Dot | Left Click | Select color theme |
| Strip / Tray Icon | Right Click | Toggle custom opaque Direct2D control menu |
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
