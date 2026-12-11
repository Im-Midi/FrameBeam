<div align="center">

<img src="docs/logo.png" width="112" alt="FrameBeam Player Logo" />

# FrameBeam Player (帧光播放器)

**Ultra-small (`756.5 KB`), instant-start (`< 15 ms`) open-source Windows media player written in pure Rust + native Win32/GDI+/Media Foundation/WASAPI — KMPlayer-class controls meet built-in Pause-to-Annotate teaching tools.**

[![License: MIT](https://img.shields.io/badge/License-MIT-E84A92.svg)](./LICENSE)
[![Platform](https://img.shields.io/badge/Platform-Windows%2010%20%2F%2011%20(x64)-FF905C.svg)](#download)
[![Stack](https://img.shields.io/badge/Pure%20Rust-Win32%20%2B%20GDI%2B%20%2B%20WASAPI-7B68EE.svg)](#build-from-source)
[![中文文档](https://img.shields.io/badge/文档-简体中文-2B2A28.svg)](./README.md)

[Download Installer `FrameBeamSetup.exe`](https://github.com/Im-Midi/FrameBeam/releases/latest) · [Download Portable `FrameBeam-Portable.exe`](https://github.com/Im-Midi/FrameBeam/releases/latest) · [中文说明](./README.md)

</div>

<p align="center">
  <img src="docs/hero-banner.png" alt="FrameBeam Player Hero Banner" width="100%" />
</p>

---

## Highlights

- **Tiny Footprint & Instant Launch**: Single native `FrameBeam-Portable.exe` (`756.5 KB`) and self-contained Aurora-Pearl single-file installer `FrameBeamSetup.exe` (`954.5 KB`). Zero Electron, zero WebView, zero bundled DLLs, zero ads, zero UAC prompts. Cold start `< 15 ms`.
- **Dual-Engine Universal Codec Support (45+ Formats)**:
  - **Tier 1 (Hardware GPU)**: Native Windows Media Foundation (`IMFSourceReader`) for `MP4`, `MOV`, `MKV`, `AVI`, `WMV`, `MP3`, `AAC`, `FLAC`, `WAV`.
  - **Tier 2 (Zero-Reencode Fallback)**: Automatic `ffmpeg`/`ffprobe` raw-pipe (`BGRA + 48kHz f32le`) playback for `FLV`, `RMVB`, `RM`, `TS`, `M2TS`, `VOB`, `WebM`, `OGV`, `3GP`, `DivX`, `Opus`, `APE`, etc.
- **KMPlayer-Class Controls**:
  - Window size presets (`1`–`5`), Aspect Ratio (`F9`), 90° Rotate (`Ctrl+R`), H/V Mirror (`Ctrl+H` / `Ctrl+V`), Pan & Scan (`+`/`-`/`0`), real-time Color EQ (Brightness / Contrast / Saturation).
  - WASAPI Audio DSP with **0%–300% soft-limited volume boost**, channel routing (Stereo / Left / Right / Mono), EQ presets (Flat / ClearVoice / BassBoost), and multi-track audio switching.
  - Subtitles (`SRT/VTT/ASS/SSA/LRC`) with automatic **UTF-8 / UTF-16 / GBK (`CP936`)** detection, embedded MKV/MP4 extraction, offset sync (`[`/`]`), and size scaling.
  - `Tab` Technical Media Info OSD, `F3` natural-sorted Playlist Drawer, `F5/F6/F7` A-B loop, `P` bookmarks, resume memory, `Ctrl+U` URL streaming, full native Win32 context menu.
- **Pause-to-Annotate Teaching Suite**:
  - Pause any frame (`Space`) and press `B` to annotate directly on top of the frame with **12 tools**: Freehand Pen, Highlighter, Arrow, Line, Rectangle, 1:1 Square, 1:1 Circle/Shift-Ellipse, IME Text Box, Real-Pixel Mosaic, Step Numbers (`①②③`), Spotlight, and 8-handle Crop.
  - Export with **9 gradient backdrops**, soft shadows, and watermark to lossless PNG (`Ctrl+S`) or Windows clipboard (`Ctrl+C`).
- **One-Click Default Player Registration**:
  - Installer explicitly asks whether to set **FrameBeam Player** as the default player for 38+ media formats (per-user `HKCU`, no admin elevation required) with clean uninstall support.

---

## Screenshots

| Main Player · Technical OSD (`Tab`) & Playlist Drawer (`F3`) | Pause-to-Annotate (`Space` → `B`) · 12 Tools |
| :---: | :---: |
| <img src="docs/player-osd-playlist.png" alt="Player OSD and Playlist" /> | <img src="docs/player-annotating.png" alt="Pause to Annotate" /> |

| Exported Gradient Card (`Ctrl+S` / `Ctrl+C`) | Aurora-Pearl Installer & Default Player Prompt |
| :---: | :---: |
| <img src="docs/player-exported.png" alt="Exported Teaching Card" /> | <img src="docs/setup-choice.png" alt="Setup Default Choice" /> |

---

## Download

Grab the latest prebuilt Windows 10/11 (x64) binaries from [GitHub Releases](https://github.com/Im-Midi/FrameBeam/releases/latest):
- **`FrameBeamSetup.exe`** (`954.5 KB`) — Recommended self-contained installer with optional default-player association.
- **`FrameBeam-Portable.exe`** (`756.5 KB`) — Single-file portable executable, drop and run anywhere.

---

## Build From Source

Requires Windows 10/11 (x64), Rust `1.74+` (`x86_64-pc-windows-msvc`), and Windows SDK / MSVC Build Tools.

```powershell
git clone https://github.com/Im-Midi/FrameBeam.git
cd FrameBeam
.\build-release.ps1
```

---

## License

Licensed under the [MIT License](./LICENSE).
