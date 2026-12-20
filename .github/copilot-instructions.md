# Copilot Instructions for cutv_rust

## Migration: cutv.py → Rust

`cutv.py` (repo root) is the Python reference implementation. When behavior is ambiguous, treat it as the source of truth.

**Migration rules (non-negotiable):**
- **Performance-first always** — offload everything heavy to `thread::spawn`; never block the GPUI main thread / frame loop. Prefer `Arc<AtomicBool>` over `Mutex` for signals. Use bounded channels (`sync_channel`) to apply back-pressure on frame producers.
- **Debug logging always** — every meaningful state transition gets a `log::debug!`. The logger defaults to `DEBUG` level (set in `main.rs`); override with `RUST_LOG=info` for silence. New code must follow the same pattern: `debug!("seek → {:.3}s", t)`, `debug!("cut [{:.3} → {:.3}]", in_t, out_t)`, etc.
- **Compact and minimalistic UI** — no dialogs (the Python version used `messagebox`; Rust uses the status bar instead). Keep the layout tight: same rows as the Python version (video → timeline → timecode row → transport row → edit row → status bar). No tooltips, no menus, no settings panels.

**Feature parity checklist (already done):**
- [x] Auto-open most recently modified video in cwd (no-arg mode)
- [x] Keyboard shortcuts: `Space`, `←/→` ±5 s, `,/.` ±1 frame, `I`/`O`, `M`, `Enter`
- [x] Transport buttons: `|◀ ◀◀ ◀1f ▶ 1f▶ ▶▶ ▶|`
- [x] `[ Set IN` / `Set OUT ]` / `◀ From Start` / `To End ▶`
- [x] Timeline drag handles for IN, OUT, and playhead
- [x] 24 timeline thumbnails generated in background
- [x] Codec-aware re-encoding via `encode_args()`
- [x] Audio playback via `cpal` (audio clock is master), part of `player.rs`

---

## What This Project Is

**CUTV** is a desktop GUI video trimming tool built with Rust. The user loads a video, sets IN/OUT point markers on a timeline, and cuts the selected region to a new file. All media operations (decoding, encoding, metadata) are delegated to `ffmpeg`/`ffprobe` — the app itself handles the UI, playback sync, and process orchestration.

## Build & Run Commands

```sh
# Debug build & run (pass a video file as argument)
cargo run -- path/to/video.mp4

# Release build
cargo build --release

# Run tests (no tests currently in the project)
cargo test
```

`ffmpeg` and `ffprobe` must be installed and available in `PATH` for the app to function.

## Architecture

### Module Roles

UI is GPUI 0.3 (Zed's framework); all media work is in-process via `ffmpeg-next` (no `ffmpeg`/`ffprobe` subprocesses, no GStreamer). See `FILE_INDEX.md` and `CLAUDE.md` for full detail.

| Module | Responsibility |
|--------|----------------|
| `main.rs` | Entry point: arg parsing, `probe::probe_video()`, window size (restored from settings), opens the GPUI window with `CutvApp` |
| `app.rs` | GPUI view `CutvApp`: all UI state, side-panel layout, frame loop (`tick()` every 8 ms polls `Player`), timeline/crop interaction, export dispatch |
| `player.rs` | `Player`: ffmpeg-next decode thread (commands over a channel, seek epochs for `is_seeking()`), BGRA frames via swscale, `cpal` audio as master clock |
| `proxy.rs` | `spawn_proxy()`: background 720p short-GOP scrub proxy (`cutv_proxy_v2_*`), swapped into `Player` when ready |
| `thumbs.rs` | `spawn_thumbs()`: timeline thumbnail strip as BGRA buffers |
| `export.rs` / `gif.rs` | Video cut (codec-family matching, NVENC first, normalize option) and GIF export via gifski; both support cancel |
| `probe.rs` | `probe_video()`, `nvenc_available()`, `atempo_chain()`, `start_offset()`, `stream_rates()` |
| `settings.rs` | Persisted settings in `%APPDATA%\cutv\settings.json` |
| `crop.rs`, `util.rs`, `updater.rs` | Crop geometry, helpers (`fmt_tc`, `parse_tc`, `Waker`), self-updater |

### Data Flow

1. `main.rs` probes the file → creates `CutvApp`
2. `Player` decodes on its own thread; `tick()` pulls the newest BGRA frame and wraps it in a `RenderImage` (freeing the previous one with `cx.drop_image`)
3. The scrub proxy and thumbnails build in background threads and wake the UI through a `util::Waker` callback
4. Exports run on a background thread against the **original source**, reporting progress through `Arc<Mutex<f32>>` and a result slot polled by `tick()`

### Concurrency Model

- **`Arc<AtomicBool>`** for stop/cancel signals; **`Arc<Mutex<T>>`** for results/progress from background threads
- Bounded queues between the decode thread and the UI so the newest frame wins
- Never block the GPUI main thread: all decode/encode/IO runs in `thread::spawn`

## Key Conventions

### Output File Naming
Default template `{stem}_{kind}_{ts}` (editable in the Export section), next to the source unless an output folder is set; existing files are never overwritten.

### State in `CutvApp`
- Time positions (`in_t`, `out_t`, player position) are **seconds as `f64`**, zero-based (export shifts by the container start offset)
- Status messages go to the status bar; export results also show as toasts

### Windows-Specific Code
`main.rs` sets `#![windows_subsystem = "windows"]` so standalone launches have no console window.

### Supported Input Formats
`mp4`, `mov`, `avi`, `mkv`, `webm`

### Error Handling
- `anyhow::Result` used for propagating errors in entry point and probe functions
- Non-critical failures (ffprobe stderr, missing audio device) use `log::warn!` and degrade gracefully
- Cut validation errors (e.g., IN/OUT too close) are shown in the status bar without panicking
