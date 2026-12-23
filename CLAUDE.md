# _CLAUDE.md — General Session Rules

General-purpose session rules, independent of any specific project or tech stack. Copy this into any project's `CLAUDE.md` as a base.

---

## ⚡ START EVERY SESSION HERE

Before writing any code or reading any source file, always do this first:

1. **Ask the user to provide `PLAN.md`, `PHASES.md`, and `FILE_INDEX.md`** if they are not already in context. Do not proceed until at least `FILE_INDEX.md` is available.
2. Read `FILE_INDEX.md` (repo root) — it maps every file to its purpose and tags. Use it to find the exact file you need without scanning the tree.
3. Read `CLAUDE.md` in full.

**Do not scan directories or read source files until you have identified the target files via `FILE_INDEX.md`.**

---

## Token efficiency — CRITICAL

Every file read and every output costs money. Minimize both aggressively.

- **Read only what you need.** Use `FILE_INDEX.md` to identify the exact file before opening anything. Never open a file speculatively.
- **Read only the relevant section.** Use `view_range` when you need one function or block, not the whole file.
- **No unnecessary confirmations.** Don't summarize what you're about to do before doing it. Don't recap what you just did after doing it. Act, then move on.
- **No padding.** No filler phrases ("Great question!", "Sure, I'll help with that", "Here's what I did"). Responses should contain only information the user needs.
- **Prefer targeted edits.** Use `str_replace` on the specific lines that change. Never rewrite a whole file to change a few lines.
- **One read per file per task.** Read a file once, make all needed changes, move on. Don't re-read files you already have in context.

---

## Session saves — CRITICAL

**The user's PC crashes unpredictably, anywhere between 10 minutes and 1 hour into a session.**

- After every logical unit of work: finish the change → `git commit` → update `commits.md`.
- A "logical unit" is: one file created, one feature completed, one test passing, one doc updated.
- Never leave more than one uncommitted logical change in the working tree.
- Every commit gets its own entry prepended to `commits.md` (format below).

---

## Logging rules

**Every function, endpoint, event handler, service call, and error path must be logged.**

Log at:
- Entry point (params/body — never credentials)
- Service/handler entry
- DB or external API queries
- Branch decisions
- Exception raises
- Significant state transitions

**Never log passwords, PINs, or raw tokens of any kind.**

Use appropriate log levels:
- `debug` — fine-grained flow
- `info` — significant events
- `warning` — recoverable anomalies
- `error` — failures

---

## Key workflow rules

### commits.md rule
After every commit, **prepend** a new entry to `commits.md`:
```
### `<short-hash>` · <YYYY-MM-DD> · <commit subject>
- `affected/file1`
- `affected/file2`
```
`commits.md` itself gets its own commit: `docs: update commits.md`.

### Commit granularity
Every distinguishable change gets its own commit. Never bundle unrelated changes. If you need "and" in the commit message, it should be two commits.

### Straggler sweep
After any rename, removal, or refactor — grep for old references across all code and doc files before committing.

### Planning doc sync
When any change affects design, behaviour, schema, or architecture — update the relevant planning docs in the same task:
- `PLAN.md` — tech stack, modules, API endpoints, DB schema
- `PHASES.md` — per-phase task lists
- `FILE_INDEX.md` — file system index (update when files are added, moved, or removed)

All planning docs must stay consistent with each other at all times.

---

## Reference documents (adapt per project)
- `FILE_INDEX.md` — **file system index with tags and descriptions — read this first**
- `PLAN.md` — full tech stack, API endpoints, schema
- `PHASES.md` — detailed per-phase tasks and done criteria
- `commits.md` — commit log (prepend after every commit)

---

# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Project overview

CUTV is a lightweight video trimming/cutting GUI for Windows. This repo (`src/`) is a Rust app: a **GPUI** UI (`gpui` + `gpui_platform` 0.3, from Zed) over an in-process **`ffmpeg-next`** decode thread with **`cpal`** audio output (`src/player.rs`). It is a single-window app with a side-panel layout: load a video, scrub a timeline with thumbnails, set IN/OUT points, crop, change speed, and export a trimmed cut or a GIF. Final export (`export.rs`'s `cut_video`), the scrub proxy, thumbnails, probing and GIF frame extraction all run in-process through the same FFmpeg libraries (libavformat/libavcodec/libavfilter); no `ffmpeg`/`ffprobe` binary on `PATH` is needed at runtime. GIF quantization/encoding goes through `gifski`.

There is no Python version in this repo anymore (the original `cutv.py` prototype was removed). A more advanced Python reference implementation lives outside this repo at `C:\cli_tools\scripts\py\cutv\cutv.py`; it can be consulted for feature ideas but is not part of this project's build. See `PLAN.md`/`PHASES.md` for the current roadmap.

## Commands

- Requires **stable Rust >= 1.100** (gpui-macros 0.3 fails on older compilers such as 1.99).
- Build: `cargo build` (debug), `cargo build --release`
- **Run: `cargo run --release -- <path/to/video.mp4>` — the `--release` is not optional for actually testing playback.** A debug build runs the per-frame work (swscale to BGRA, the `RenderImage` upload in `app.rs`'s `bgra_image`/frame path, and the decoder itself) many times slower than an optimized one, so playback will feel broken regardless of how the decode thread is tuned. (`cargo run` with a video file in cwd, no arg, auto-opens the most recently modified `.mp4/.mov/.avi/.mkv/.webm`.)
- Check/lint: `cargo check`, `cargo clippy`
- Tests: a few unit tests (`cargo test --bin cutv_rust`); real exports are checked with `examples/format_check.rs` and `examples/bitrate_check.rs`.
- Logging defaults to `debug` level (see `main.rs`) and also goes to a per-session file in `%LOCALAPPDATA%\cutv\logs\` (newest 10 kept, 20 MB cap each; panics are logged with a backtrace); override with `RUST_LOG=info cargo run --release -- ...` for quieter output, or `RUST_LOG=trace` for per-frame present/drop logs in `player.rs`/`app.rs`. `CUTV_NO_UPDATE=1` skips the update check.
- **Environment setup (FFmpeg dev libs, required to build at all):** FFmpeg comes from vcpkg and is linked by `ffmpeg-sys-next` via pkg-config. See `PLAN.md`'s "Tech stack" section for the exact setup. Summary: `C:\vcpkg\bootstrap-vcpkg.bat`, then `C:\vcpkg\vcpkg.exe install "ffmpeg[avcodec,avdevice,avfilter,avformat,swresample,swscale,nvcodec,x264,x265,vpx,aom,opus,vorbis,gpl]:x64-windows"`. `.cargo/config.toml` sets `PKG_CONFIG`/`PKG_CONFIG_PATH` for the build itself. At **runtime** vcpkg's `bin` dir (`C:\vcpkg\installed\x64-windows\bin`) must be on `PATH` so the FFmpeg DLLs are found. GStreamer and `GST_PLUGIN_PATH` are no longer needed (the unused `vcpkg-overlay/gstreamer` port is kept in the tree for history only).

## Architecture (Rust, `src/`)

- `main.rs` — entry point. Resolves the target video path (CLI arg, newest video in cwd, or file picker), sets up logging (stderr + per-session file in `%LOCALAPPDATA%\cutv\logs\`), installs the panic hook, shows startup errors in a message box, builds the GPUI application/window (`gpui_platform`), and hands off to `app::CutvApp`.
- `app.rs` — `CutvApp`, the GPUI root view that owns all playback/UI state. Side-panel layout: left column (video surface, zoomable timeline with thumbnails and draggable IN/OUT markers, timecodes, transport) plus a right panel (Trim, Speed, Crop, Export, GIF options, CUT/GIF buttons with live size estimates, export list). Frames from `Player` are converted to BGRA `gpui::RenderImage`s and painted in a canvas. Handles keyboard shortcuts, overlays (shortcut help, recent menu, toasts), drag-and-drop and the file picker. Timeline-drag scrubbing and held frame-stepping gate repeat seeks on `Player::is_seeking()`. Exports run on background threads against the **original source** (never the proxy), named `<stem>_cut_<timestamp>.<ext>` / `<stem>_gif_<timestamp>.gif`.
- `player.rs` — `Player`: an `ffmpeg-next` decode thread (demux + decode + swscale to BGRA, capped at 1920x1080) plus a `cpal` audio output fed through a libavfilter graph (speed/pitch). API: play/pause/seek (always frame-exact)/step_frames/set_mute/set_speed/set_keep_pitch/poll/is_seeking. The audio clock is master during playback. One-slot newest-wins frame hand-off to the UI.
- `proxy.rs` — `spawn_proxy()` background-transcodes the source into a 720p short-GOP (every 8th frame a keyframe) scrub proxy (`cutv_proxy_v3_*`, content-hash cached, swept on exit), NVENC first with a CPU fallback. This is what makes seeking both fast and frame-exact; `app.rs` swaps `Player` over to it once ready.
- `thumbs.rs` — `spawn_thumbs` generates the timeline thumbnail strip asynchronously via in-process `ffmpeg-next` frame grabs, independent of the player.
- `probe.rs` — `probe_video` (duration/fps/size via libavformat), `nvenc_available` (cached), stream-rate and start-offset helpers, and `atempo_chain` for audio speed filters. Codec passthrough mapping for exports lives with the export code.
- `export.rs` — `cut_video()` and `ExportOpts`: in-process trim + encode of the final cut (codec/container/audio picked in `ExportOpts`, default H.264/AAC mp4, NVENC when available; `cut_audio()` for sound only; speed, crop, fps/bitrate/resolution overrides).
- `formats.rs` — export format choices and `resolve()`, the one place deciding which codec/container/audio combination is really written.
- `gif.rs` — GIF export: frames decoded/filtered in-process, quantized and encoded with `gifski`; `GifOpts` (width/fps/quality/fast/loop).
- `crop.rs` — crop rectangle geometry (source-pixel coordinates) and its GPUI paint/cursor helpers.
- `shell.rs` — per-user Explorer "Insta-cut with CutV" entry (reg.exe, HKCU), toggled from the setup checklist.
- `settings.rs` — persistent user settings (`%APPDATA%\cutv\settings.json`: export/GIF options, recent files, panel state).
- `updater.rs` — in-app auto-updater (GitHub release `latest.json`, Ed25519-verified installer).
- `util.rs` — `fmt_tc`/`fmt_speed` formatting helpers and the `Waker` callback type background modules use to request a UI repaint.

**Architecture history:** this went through four prior approaches before the current one: an ffmpeg-pipe proxy-transcode player, embedded libmpv, a first hand-rolled `ffmpeg-next` decoder, then GStreamer `playbin` + egui. Phase 15 moved to GPUI and revived the `ffmpeg-next` decoder (Approach 5, now backed by the scrub proxy and a proper audio clock). See `PLAN.md`'s "Architecture decision" section for the full why-we-moved-on story on each; it is worth reading before touching `player.rs` so an already-tried-and-rejected approach is not re-proposed.
