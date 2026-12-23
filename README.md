<div align="center">

<img src="assets/icon-256.png" alt="CutV logo" width="128" height="128">

<h1>CutV</h1>

<p><strong>A video cutting tool tailored for every user.</strong></p>

<p>Trim videos in seconds: scrub, mark IN/OUT, cut.</p>

<p>A lightweight, keyboard-driven video cutter for Windows.<br>
Frame-accurate scrubbing, near-lossless cuts, GIF export, and it updates itself.</p>

<p>
  <a href="https://github.com/sb-gravity100/cutv_rust/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/sb-gravity100/cutv_rust?style=for-the-badge&color=4caf50&labelColor=161616&label=release"></a>
  <a href="https://github.com/sb-gravity100/cutv_rust/releases"><img alt="Downloads" src="https://img.shields.io/github/downloads/sb-gravity100/cutv_rust/total?style=for-the-badge&color=4caf50&labelColor=161616"></a>
  <img alt="Windows x64" src="https://img.shields.io/badge/Windows-x64-4caf50?style=for-the-badge&labelColor=161616&logo=windows&logoColor=white">
</p>

<p>
  <img alt="Rust" src="https://img.shields.io/badge/Rust-2024-CE422B?style=flat-square&logo=rust&logoColor=white">
  <img alt="GPUI" src="https://img.shields.io/badge/GPUI-UI-3b3f5c?style=flat-square">
  <img alt="FFmpeg" src="https://img.shields.io/badge/FFmpeg-playback%20%26%20export-007808?style=flat-square&logo=ffmpeg&logoColor=white">
  <img alt="gifski" src="https://img.shields.io/badge/gifski-GIF-6a4c93?style=flat-square">
</p>

<p>
  <a href="https://github.com/sb-gravity100/cutv_rust/releases/latest"><strong>Download</strong></a>
  &nbsp;·&nbsp;
  <a href="#features">Features</a>
  &nbsp;·&nbsp;
  <a href="#keyboard-shortcuts">Shortcuts</a>
  &nbsp;·&nbsp;
  <a href="#installing">Install</a>
  &nbsp;·&nbsp;
  <a href="#building-from-source">Build from source</a>
  &nbsp;·&nbsp;
  <a href="#releasing">Releasing</a>
</p>

</div>

---

## Features

| | |
|---|---|
| ✂️ **Frame-exact cuts** | Set IN/OUT anywhere, down to a single frame. Cuts keep the source's codec family at visually-lossless settings. |
| ⚡ **Instant scrubbing** | A short-GOP scrub proxy is built in the background, so dragging the timeline stays fast *and* exact. |
| 🎞️ **Thumbnail timeline** | A strip of thumbnails plus draggable IN/OUT markers. |
| 🟩 **NVENC acceleration** | Uses the GPU encoder when it's available and falls back to CPU when it isn't. |
| 🔲 **Crop** | Drag a crop box on the frame. It applies to both cuts and GIFs. |
| 🌀 **GIF export** | High-quality GIFs through [gifski](https://gif.ski)'s perceptual quantizer. |
| ⏩ **Variable speed** | Speed up or slow down the preview *and* the export, optionally keeping the pitch. |
| 🎛️ **Export overrides** | Optionally change the cut's frame rate, bitrate and resolution. By default they match the source. |
| 🎞️ **Formats** | H.264, HEVC, AV1 or VP9 in MP4, fragmented MP4, hybrid MP4 or MKV, with AAC, Opus, MP3, FLAC, AC-3 or PCM audio. Audio-only export too. |
| 🔄 **Auto-update** | Checks for new releases in the background. Updates are signature-verified and install in one click. |
| 🧩 **Make it yours** | A short checklist on first launch picks the tools and layout you want: side panel left, right or hidden, compact or roomy, and only the buttons you use. Change it any time in Preferences. |
| ⚡ **Insta-cut** | Right-click a video → *Insta-cut with CutV* for a small window: set IN/OUT, then **Save MP4** or **Save GIF**. One click opens the full editor if you need more. |
| 🖱️ **Explorer integration** | Optional *Cut with CutV* right-click entry and a `cutv` terminal command. |

## Keyboard shortcuts

| Key | Action |
|---|---|
| <kbd>Space</kbd> | Play / pause |
| <kbd>←</kbd> <kbd>→</kbd> | Back / forward 5 s (<kbd>Shift</kbd>: 1 s) |
| <kbd>,</kbd> <kbd>.</kbd> | Previous / next frame (hold to repeat) |
| <kbd>I</kbd> / <kbd>O</kbd> | Set IN / OUT at the hover line, else the playhead |
| <kbd>Shift</kbd>+<kbd>I</kbd> / <kbd>O</kbd> | Jump to IN / OUT |
| <kbd>Backspace</kbd> | Clear IN / OUT |
| <kbd>P</kbd> / <kbd>L</kbd> | Play IN → OUT once / loop it |
| <kbd>↑</kbd> <kbd>↓</kbd> / <kbd>M</kbd> | Volume / mute |
| <kbd>Enter</kbd> | Export the cut |
| <kbd>G</kbd> | Export a GIF |
| <kbd>Tab</kbd> | Show / hide the side panel |
| <kbd>Z</kbd> / <kbd>Shift</kbd>+<kbd>Z</kbd>, <kbd>Ctrl</kbd>+wheel | Zoom the timeline: fit / IN-OUT / free |
| <kbd>?</kbd> or <kbd>F1</kbd> | All shortcuts |

Shortcuts for tools you hide in the setup checklist are turned off, and the help overlay only lists what's on screen.

Cuts are saved next to the source as `<name>_cut_<timestamp>.<ext>`, and GIFs as `<name>_gif_<timestamp>.gif`.

## Installing

Grab **`cutv-setup-x.y.z.exe`** from the [latest release](https://github.com/sb-gravity100/cutv_rust/releases/latest). It installs per-user (no admin prompt) and offers:

- **Desktop shortcut**
- **Explorer context menu**: right-click a `.mp4` / `.mov` / `.avi` / `.mkv` / `.webm` → *Cut with CutV*
- **Add to PATH**: run `cutv video.mp4` from any terminal

> [!NOTE]
> The installer isn't code-signed yet, so Windows SmartScreen may show **"Windows protected your PC"** the first time you run it. Click **More info**, then **Run anyway**. Only do this for an installer you downloaded from this repo's [Releases](https://github.com/sb-gravity100/cutv_rust/releases) page.

After that, CutV keeps itself current: when a new release is out, an **Update & restart** button appears at the top right of the video.

The installer includes everything CutV needs (FFmpeg, the codecs and the Visual C++ runtime), so there's nothing else to set up.

## System requirements

- Windows 10 or 11, 64-bit
- Any GPU. NVIDIA GPUs speed up exports and the scrub preview (NVENC/NVDEC); everything else uses the CPU.

## Usage

```bash
cutv path/to/video.mp4
```

Run `cutv` with no argument to open the newest video in the current folder. If there isn't one, a file picker opens. The **Open** button inside the app also switches videos.

## Building from source

<details>
<summary><strong>Prerequisites</strong></summary>

- Rust stable 1.100 or newer (GPUI's macro crate needs a recent compiler)
- [vcpkg](https://vcpkg.io) at `C:\vcpkg` with FFmpeg:
  ```bash
  C:\vcpkg\vcpkg.exe install "ffmpeg[avcodec,avdevice,avfilter,avformat,swresample,swscale,nvcodec,x264,x265,vpx,aom,opus,vorbis,gpl]:x64-windows"
  ```
- vcpkg's `bin` folder (`C:\vcpkg\installed\x64-windows\bin`) on `PATH` so the FFmpeg DLLs are found at runtime (see `PLAN.md` → *Tech stack*). `.cargo/config.toml` already handles `pkg-config` for the build.

</details>

```bash
cargo run --release -- path/to/video.mp4
```

> [!NOTE]
> Always use `--release`. In a debug build the per-frame decode, BGRA conversion and image upload run many times slower, so playback stutters badly.

Logging defaults to `debug` and also goes to a per-session file in `%LOCALAPPDATA%\cutv\logs\` (newest 10 kept, 20 MB cap each). Crashes and startup errors are logged there and shown in a message box. Use `RUST_LOG=info` for quieter output or `RUST_LOG=trace` for per-frame timings. Set `CUTV_NO_UPDATE=1` to skip the update check.

## Releasing

Releases are built and published from a local PC (requires [Inno Setup](https://jrsoftware.org/isinfo.php), Node, `gh`, and the signing key at `~/.cutv/update-signing.pem`).

```bash
npm run bump -- patch
```

```bash
npm run release -- --notes-file notes.md
```

`bump` updates the version in `Cargo.toml` (its only source), commits and tags. `release` then builds the exe and the installer, Ed25519-signs the installer, writes `latest.json`, and publishes everything as a GitHub release, which installed copies pick up automatically. Add `--dry-run` to build without publishing.

## Troubleshooting

- **Something went wrong?** Preferences → App → **Open log folder**. Each session writes its own log to `%LOCALAPPDATA%\cutv\logs\` (newest 10 kept). Attach the newest one to a [bug report](https://github.com/sb-gravity100/cutv_rust/issues).
- **CutV crashed:** a message box shows where the details were saved.
- **"Windows protected your PC":** see the note under [Installing](#installing).

## Privacy

CutV works offline. The only network request is the update check against this repo's GitHub releases (turn it off in Preferences, or set `CUTV_NO_UPDATE=1`). No telemetry, no accounts.

## License

CutV is free software under the [GNU AGPL-3.0-or-later](LICENSE). It ships FFmpeg (GPL build), x264, x265, gifski and other open-source components; see [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

## How it works

```
┌────────────┐   ffmpeg-next decode + cpal   ┌──────────┐
│   video    │ ────────────────────────────▶ │ GPUI UI  │
└────────────┘                               └──────────┘
      │  background: scrub proxy · thumbnails     │ IN/OUT, crop, speed
      ▼                                           ▼
  short-GOP proxy (fast exact seeks)      ffmpeg-next export (from the ORIGINAL source)
```

Playback runs on an in-process FFmpeg decode thread with cpal audio, and exports always read the original file, never the proxy. The design history (the playback architectures tried so far and why each was replaced) is in [`PLAN.md`](PLAN.md).

<div align="center">
<sub>Built with Rust · GPUI · FFmpeg · gifski</sub>
</div>
