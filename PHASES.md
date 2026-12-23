# PHASES.md

Per-phase task lists and done criteria. Check off as completed; keep in sync with `PLAN.md`/`FILE_INDEX.md`.

## Phase 0 — libmpv embedding spike (DONE 2026-08-25)

Goal: prove mpv can render into a child window inside the eframe window before committing to ripping out `video.rs`/`audio.rs`.

- [x] Confirm a libmpv build is available on this machine: `C:\cli_tools\scripts\py\cutv\libmpv-2.dll` (no MSVC import lib ships with it).
- [x] Load libmpv at **runtime** instead of link-time: `libmpv2`/`libmpv-rs` require an MSVC import lib that doesn't exist for this DLL, so `src/bin/mpv_spike.rs` uses `LoadLibraryW`/`GetProcAddress` on `mpv_create`/`mpv_initialize`/`mpv_set_option_string`/`mpv_command_string`/`mpv_terminate_destroy` — the same approach `python-mpv` takes via `ctypes`. This is the pattern `player.rs` will use in Phase 1.
- [x] Create a native Win32 **child** window (not just a top-level one) and hand its HWND to mpv via the `wid` option — proven with a real WS_CHILD window, not simulated.
- [x] Confirm playback renders correctly inside the child region only (a bottom "controls" strip painted separately stayed untouched by mpv), and that resizing the parent (`WM_SIZE` → `SetWindowPos` on the child) correctly repositions/resizes the embedded video. Confirmed working by the user.
- [ ] Still open for Phase 1: get the raw HWND of the *actual* eframe/winit window (this spike used a hand-rolled Win32 window standing in for it) via `raw-window-handle`, and confirm mpv's child window doesn't fight eframe/glutin's own GL surface/repaint loop.
- **Result:** spike succeeded — proceeding to Phase 1. `src/bin/mpv_spike.rs` stays in the tree as a reference/regression check for the embedding technique; not part of the shipped app (not wired into `main.rs`).
- **Open question carried to Phase 1:** how to distribute `libmpv-2.dll` with the real app (bundle vs. require a local mpv/libmpv install vs. read a configurable path) — not decided yet, spike currently points at the external reference project's copy.

## Phase 1 — player.rs migration to libmpv (depends on Phase 0) (SUPERSEDED 2026-09-19 — see Phase 1b)

Completed and runtime-verified, but the libmpv approach itself was dropped after this phase — see Phase 1b below and `PLAN.md`'s "Architecture decision" for why. `src/player.rs`'s libmpv code stays in the tree as a reference until Phase 1b's rewrite replaces it.

- [x] Write `player.rs`: `Player::new(parent_hwnd, rect, path)`, `play()`, `pause()`, `seek(t)`, `step_frames(n)`, `set_mute(bool)`, `set_rect(...)`, `poll()` (polls `time-pos`/`duration`/`pause` each frame rather than an observer channel — simpler given egui's own per-frame `update()` tick already drives polling).
- [x] Wire `app.rs` to `player.rs` instead of `video.rs`/`audio.rs` — playback controls, timeline scrubbing all go through `Player`; thumbnails extracted to `thumbs.rs` (ffmpeg single-frame extraction, independent of the player). Real app window HWND resolved via `raw-window-handle`'s `frame.window_handle()` (the Phase 0 open item — spike used a hand-rolled stand-in window).
- [x] Remove `video.rs`, `audio.rs`.
- [x] Update `FILE_INDEX.md`, `PLAN.md`.
- [x] Runtime-verified 2026-09-19 against `sample.mp4` (2340x1080): mpv's embedded child window renders correctly on top of eframe/glutin's GL surface with no z-order/repaint conflicts, letterboxing/resizing is correct, thumbnails and audio work. Confirmed via screenshots — see below for a bug found during this pass.

**Bugs found during runtime verification, all fixed 2026-09-19:**

1. **Autoplay on load.** The video started playing immediately after `Player::new()` even though `Player.paused` was initialized `true` and `set_opt("pause", "yes")` was set before `mpv_initialize`. Root cause: that option only sets mpv's state at `mpv_initialize` time, and doesn't survive the subsequent `loadfile` command, which starts playing the newly loaded file regardless — `pause` only "sticks" once the file has actually finished loading, but `loadfile` is asynchronous. Fix: `Player` now tracks `pending_pause` and force-issues `set pause yes` in `poll()` the first time `duration` becomes known (i.e. once the file has actually loaded).
2. **Play/Pause button flicker during held frame-step.** `frame-step`/`frame-back-step` briefly unpause mpv internally to render the stepped frame, then re-pause. `poll()` used to read mpv's live `pause` property every frame (egui repaints far more often than the hold-repeat rate), catching that transient unpaused window and flickering the button. Fix: `paused` is now tracked authoritatively on the Rust side (`play()`/`pause()`/`step_frames()`), and `poll()` no longer reads back mpv's `pause` property at all — safe since mpv's OSC/input bindings are disabled, so nothing else can change it out from under us.
3. **Backward frame-step (`,` / "◀ 1f") was slow and built up a lag backlog when held.** mpv's `frame-back-step` is documented as much slower than `frame-step` (it seeks to *before* the target and steps forward frame-by-frame to land exactly right, rather than seeking straight there). Held-repeat issued a new step every ~83ms regardless of whether the previous one had finished — since `mpv_command_string` is fire-and-forget with no completion signal, repeats queued up faster than mpv could finish them, and stepping kept "catching up" well after the key was released. Fix: backward stepping now issues a precise `seek {t} absolute exact` to `position - n/fps` instead of `frame-back-step` (reaches the same frame without the redundant forward-stepping), and the hold-repeat loop gates on mpv's `seeking` property (`Player::is_seeking()`) — skipping a repeat until the previous one has actually landed — instead of assuming a fixed interval.
4. **Frame-step audio blip.** The same brief internal unpause from (2) let a blip of audio through during stepping even when not muted. Fix: `step_frames()` now force-mutes before stepping; `play()` restores the caller's real mute preference (tracked as `Player.want_mute`, set via `set_mute()`) when actual playback resumes.

Verified via debug logging (`step_frames n=... pos=...` / `frame hold: skip repeat, still seeking`, both now permanent `debug!` logs) rather than screenshots for the last two fixes — direction and cadence are correct in both directions near the start of the file, and the seeking-gate correctly suppresses a repeat mid-seek instead of queuing. Not yet re-verified visually/interactively after these four fixes (automated window-focus scripting hit Windows' `SetForegroundWindow` focus-stealing restriction mid-session) — worth a manual pass.

## Phase 1b — drop libmpv for a Rust-native persistent decoder (SUPERSEDED 2026-09-19, same day — see Phase 1c)

Goal was a hand-rolled `ffmpeg-next` decode thread. Built and largely worked (correct direction/cadence for frame stepping, a real precise-seek-via-keyframe implementation, backlog-avoidance gating) but after real regressions (black screen on load, an under-thought resolution cap, a hard freeze on seek once NVDEC was wired in via raw FFI) the call was made to stop reimplementing a video player by hand and use a mature pipeline library instead — see `PLAN.md`'s "Architecture decision" for the full reasoning. `ffmpeg-next` was removed as a dependency.

## Phase 1c — GStreamer `playbin` (depends on Phase 1b) (DONE 2026-09-19)

- [x] Build toolchain: vcpkg GStreamer (`vcpkg install "gstreamer[plugins-base,plugins-good,plugins-bad,libav]:x64-windows"`, ~5 min — the `nvcodec` feature fails to build, a vcpkg port bug, not included), `.cargo/config.toml` pointing `PKG_CONFIG_PATH`/`PKG_CONFIG` at it. `GST_PLUGIN_PATH` + vcpkg `bin` on `PATH` set as persistent user env vars for runtime DLL/plugin discovery.
- [x] Rewrote `player.rs`: `Player` wraps a `playbin` pipeline + `appsink` (via a GPU `d3d11upload!d3d11convert!...!d3d11download` colorspace-conversion bin — see below for why not plain `videoconvert`). Same public API shape as before (`play`/`pause`/`seek`/`step_frames`/`set_mute`/`poll`), so `app.rs` needed minimal changes. Audio is playbin's own default sink — `audio.rs` deleted, no replacement needed.
- [x] `seek` uses `SeekFlags::ACCURATE` (frame-exact). Originally paired with a `seek_fast`/`SeekFlags::KEY_UNIT` variant for cheap continuous timeline-drag scrubbing — **removed in Phase 1d** once the scrub proxy made exact seeks cheap enough that the accuracy/speed tradeoff wasn't needed at all.
- [x] Removed `video.rs`/`audio.rs` (the `ffmpeg-next` versions) entirely; `mod video`/`mod audio` dropped from `main.rs`.
- [x] **The low-FPS investigation** (~9fps → 30fps): see `PLAN.md`'s dedicated section. Two real, separate fixes: (1) swap CPU `videoconvert` for GPU `d3d11convert` as the primary path (with `videoconvert` as fallback), and (2) **use `cargo build --release`** — the debug build's unoptimized `ColorImage::from_rgb` alone cost ~96ms/frame, capping playback at ~9fps regardless of how fast the pipeline was.
- [x] **ORC fix (same day, follow-up):** root-caused why `videoconvert` needed the D3D11 workaround at all — this vcpkg GStreamer build has ORC (its SIMD codegen library) disabled (a real upstream vcpkg port limitation: vcpkg's own `orc` port is unrelated Apache ORC, a name collision). Added `vcpkg-overlay/gstreamer/` — a local overlay port (copy of upstream + one line changed to `-Dorc=enabled`, pre-vendoring ORC 0.4.42's official tarball into `subprojects/orc` since `vcpkg_configure_meson` always blocks the wrap file's git-fetch). `videoconvert` alone now measures ~175fps (was 8.85fps) — the D3D11 path stays primary (still faster, ~640fps, and offloads the CPU) but the fallback is now genuinely solid instead of just "won't hang."
- [x] Detailed `trace!`/`debug!` timing instrumentation left in `player.rs`/`app.rs` (gated behind `RUST_LOG=trace` for per-frame numbers, `RUST_LOG=debug` for sparse events like `measured_fps`) — reusable if a future perf regression needs the same kind of investigation.
- [x] Update `FILE_INDEX.md`, `PLAN.md`, `CLAUDE.md`, `commits.md`.
- [x] Re-verified end-to-end interactively by the user after the D3D11 + release-build + ORC fixes — confirmed steady 30/60fps playback.

## Phase 1d — scrub proxy for fast + accurate seeking (depends on Phase 1c) (DONE 2026-09-19)

Playback was fast; seeking still wasn't ("takes maybe 500ms+", "+1/-1 frame doesn't work", "dragging doesn't really update playback"). Root cause and fix: see `PLAN.md`'s "The scrub proxy" section for the full investigation. Summary:

- [x] `proxy.rs` (new): `spawn_proxy()` background-transcodes the source into a short-GOP (`-g 8 -keyint_min 8`) proxy on load, NVENC first with libx264 `ultrafast` fallback. `app.rs`'s `update()` swaps `Player` over to it once ready (preserving position/play state); `do_cut()` keeps using the original file.
- [x] Fixed the actual seek-thrashing bug (not just held-repeat, but *every* fresh press too — `service_frame_hold`'s initial-press branch bypassed the `is_seeking()` gate entirely) and applied the same gate to timeline-drag seeking (`ui_timeline`), which weren't gated at all before and could fire 11+ seeks/sec with only 1 ever landing.
- [x] Fixed frame 0 never rendering on load (and the picture looking frozen after any paused-state seek): `appsink` delivers a **preroll** buffer while `PAUSED`, not a regular **sample** — `Player::poll()` only ever called `try_pull_sample()`, silently missing every paused-state frame. Now tries `try_pull_preroll()` first.
- [x] Fixed `seek()` failing right after the proxy swap ("Failed to seek"): a freshly-constructed `Player`'s pipeline hasn't finished prerolling when `set_state(Paused)` returns (async). `Player::new()` now blocks on `pipeline.state(timeout)` until preroll actually completes.
- [x] **Removed `seek_fast`/`KEY_UNIT` entirely** per explicit direction ("do not use fast seek at all") — with the proxy's short GOP, an exact seek is cheap enough that there's no reason to trade accuracy for speed. Every seek in the app is now frame-exact.
- [x] Confirmed working end-to-end by the user against both `sample_60fps.mp4` (long-GOP test case) and the usual `sample.mp4`.
- [x] Update `FILE_INDEX.md`, `PLAN.md`, `commits.md`.

## Phase 2 — cut progress bar (DONE 2026-09-19)

- [x] Convert `do_cut`'s ffmpeg export call from blocking `.output()` to `Stdio::piped()` with a stdout line reader parsing `out_time_us=`/`out_time_ms=`, draining stderr in parallel on its own thread to avoid a pipe deadlock.
- [x] Progress state (`cut_progress_shared: Arc<Mutex<f32>>`, synced into `CutvApp::cut_progress` each frame) drives the existing thin `Rect` fill in the status bar (`ui_progress`, already wired — it just never had anything but 0.0 writing to it before).
- [x] **Bug found and fixed along the way:** `do_cut`'s output path was landing at the filesystem root instead of the source's directory for a bare relative filename (`Path::parent()` returns `Some("")`, not `None`, for a path with no directory component — the old `unwrap_or(".")` fallback never triggered). Fixed via `PathBuf::join` instead of manual string formatting.
- [x] Confirmed working by the user.

## Phase 3 — crop tool (DONE 2026-09-19)

- [x] `crop.rs`: resizable/movable crop rect drawn directly over the video texture in egui (no native overlay window needed — GStreamer's frames render as an egui texture, not a native child window). Stored in source-pixel coords, converted to/from canvas coords via `to_canvas`/`canvas_to_source_delta`. 8 drag handles (N/S/E/W + 4 corners) via `hit_test`/`apply_drag`, plus drag-to-move from inside the rect.
- [x] `CROP` toggle button in the edit row (existing `cbtn` helper) — click toggles the editing overlay, right-click clears the crop entirely. A default centered 80% rect appears the first time crop mode is turned on.
- [x] Baked `-vf crop=w:h:x:y` into `do_cut` whenever a crop is set (independent of whether the overlay is currently shown — only clearing it removes the filter). GIF export (Phase 4) still needs the same treatment once that lands.
- [x] Confirmed working by the user (handles resize/move correctly, right-click clears, cropped CUT output dimensions match).

## Phase 4 — GIF export (DONE 2026-09-19)

Original plan was ffmpeg's two-pass `palettegen`/`paletteuse`; redirected mid-phase to the `gifski` crate (https://github.com/imageoptim/gifski) per explicit direction — better quality/byte via its perceptual quantizer, and it's a Rust library rather than a second ffmpeg shell-out. See `PLAN.md`'s "GIF export design" for the full pipeline.

- [x] `gif.rs` (new): `spawn_gif_export()` — ffmpeg extracts the IN→OUT range as raw RGBA frames (`-vf crop=...,scale=W:H:flags=lanczos,fps=10`, crop/scale/fps all in one pass, 640px-wide cap, from the **original source**, not the scrub proxy), fed to a `gifski::Collector` on one thread while a `gifski::Writer` writes the `.gif` on another (required — `gifski::new()`'s collector blocks once its queue fills until the writer is actively draining it).
- [x] Respects `self.crop_rect` (same `to_vf()` used by `do_cut`) and the current IN/OUT selection.
- [x] Progress reporting reuses `do_cut`'s existing `cut_progress_shared: Arc<Mutex<f32>>` bar (CUT and GIF export are mutually exclusive single actions, so no new UI/progress-bar code was needed) via a small `ProgressReporter` impl.
- [x] `GIF` button (already stubbed in the edit row) + `G` keyboard shortcut, both wired to `do_gif()`.
- [x] `cargo build --release` clean, `cargo clippy --release` clean (only pre-existing style lints elsewhere in the tree).
- [x] Verified via a throwaway `src/bin/gif_test.rs` (written, run, deleted — not committed) calling `spawn_gif_export` directly: no-crop export produced a valid 640×360 `GIF89a` file; an 800×600 crop produced a valid 640×480 file (aspect correctly preserved, confirming the crop→scale dimension math).
- [x] Update `FILE_INDEX.md`, `PLAN.md`.

## Phase 5 — NVENC/GPU encode (DONE 2026-09-19)

Note: `do_cut`'s final export shells out to `ffmpeg.exe`/`ffprobe.exe` on `PATH` — entirely separate from GStreamer (used only for playback decode). This phase is about the `PATH` ffmpeg's NVENC support.

- [x] `probe::nvenc_available()` — cached (`OnceLock<bool>`, shells out at most once per process), checks `ffmpeg -hide_banner -encoders` for `h264_nvenc`.
- [x] `probe::encode_args` picks `h264_nvenc`/`hevc_nvenc` (via `nvenc_extra`, a shared rate-control preset — VBR, `-cq 18`, spatial/temporal AQ, 32-frame lookahead) when NVENC is available, falling through to CPU `libx264`/`libx265` (`cpu_h26x_extra`) otherwise; vp9/vp8/av1/mpeg4/mpeg2video/prores are unaffected by NVENC either way (NVENC only covers h264/hevc). Mirrors the external Python reference's `_encode_args`/`_NVENC_OPTS`.
- [x] **Follow-up (same day): output bitrate now matches the source.** Originally both NVENC (`-cq 18 -b:v 0`) and CPU (`-crf 18`) paths were pure constant-quality — output size/bitrate could drift arbitrarily far from the source depending on content complexity. `source_video_bitrate_kbps()` reads the video stream's (or, failing that, the container's overall) `bit_rate` from ffprobe; `bitrate_args()` turns it into `-b:v <src>k -maxrate <src*1.5>k -bufsize <src*2>k` (VBV headroom around the target, not a hard cap) fed into both `nvenc_extra` (alongside `-cq 18`, NVENC's "capped quality" hybrid mode) and `cpu_h26x_extra` (replacing `-crf` outright — libx264/libx265 don't mix `-crf` with an explicit `-b:v` the way NVENC's CQ mode does). vp9/vp8/av1 keep their `-crf` but get the source bitrate as an `-b:v` soft cap too (libvpx's "constrained quality" mode) instead of the previous unconstrained `-b:v 0`. When the source bitrate can't be determined at all (rare — very old/exotic containers), all paths fall back to their previous quality-only behavior.
- [x] Verified via a throwaway `src/bin/probe_test.rs` (written, run, deleted — not committed): `sample.mp4`'s video stream reports `bit_rate=1893018` (1893kbps); `encode_args("sample.mp4")` correctly produced `-b:v 1893k -maxrate 2839k -bufsize 3786k` alongside `h264_nvenc`/`-cq 18`.
- [x] `cargo build --release` and `cargo clippy --release` both clean.
- [x] Update `FILE_INDEX.md`, `PLAN.md`.

## Phase 6 — polish: app icon, Open button, OS integration (DONE 2026-09-19)

- [x] `assets/icon.ico`/`assets/icon-256.png` (new, generated via a throwaway Pillow script, not part of the build): a dark rounded-square badge with a white play triangle and green/red IN/OUT brackets either side, echoing the app's own timeline marker colors (`C_IN`/`C_OUT` in `app.rs`).
- [x] Runtime window/taskbar icon: `main.rs` loads `assets/icon-256.png` via `eframe::icon_data::from_png_bytes` (already an eframe helper — no new dependency) and sets it via `ViewportBuilder::with_icon`.
- [x] `.exe`'s own icon (Explorer/taskbar-before-launch/context-menu default icon): `build.rs` (new) + `winres` build-dependency embed `assets/icon.ico` as a Windows PE resource.
- [x] `Open` button (`📂 Open`, edit row, next to `CROP`): native file picker via the `rfd` crate (new dependency — plain Win32 common dialog on Windows, no extra runtime deps), `open_video()` → `load_video()`. `load_video()` re-initializes everything `CutvApp::new()` does (probe, `Player`, scrub proxy, thumbnails, IN/OUT/crop/status reset, window title) in place, and explicitly deletes the *previous* proxy's temp file (only the proxy active at `Drop` time gets cleaned up automatically otherwise).
- [x] Drag & drop: dropping a video file anywhere on the window calls the same `load_video()` path as `Open` — no new dependency, egui/winit deliver dropped-file paths natively (`ctx.input(|i| i.raw.dropped_files)`, enabled by default on Windows). A full-window dark overlay with a green border and "Drop video to open" (`ctx.input(|i| i.raw.hovered_files)`, drawn on egui's `Order::Foreground` layer) gives live feedback while a file is being dragged over the window, before it's dropped.
- [x] `Cut with CUTV` Explorer context-menu entry: registered under `HKCU\Software\Classes\SystemFileAssociations\video\shell\...` first (PerceivedType-based, meant to cover every video extension in one place) — **didn't show up in the actual right-click menu** on this Windows 10 (build 19045) machine despite the registry being correctly merged into `HKCR` (confirmed via `reg query`/`Get-ChildItem`); the PerceivedType-level verb location is a known-unreliable one on some Windows 10 configurations (surfaces in "Open with" but not the main menu). Fixed by registering the same verb directly per-extension instead (`HKCU\...\SystemFileAssociations\.mp4\shell\CutWithCUTV`, `.mov`, `.avi`, `.mkv`, `.webm`) — confirmed visually by the user after an Explorer restart (`Stop-Process -Name explorer -Force` + relaunch, needed to pick up the new registry keys). Outside the repo, not tracked by git.
- [x] **Follow-up: suppress the console window on a standalone launch.** Once the context-menu entry worked, running it that way (or double-clicking, or via drag-a-file-onto-the-exe) popped up a console window alongside the app — the default for a Rust binary (`console` subsystem). Fixed with `#![windows_subsystem = "windows"]` in `main.rs`. This only changes behavior when there's no console to attach to; launching via `cargo run`/`cutv.bat` from an already-open terminal still inherits that terminal's stdout/stderr, so `RUST_LOG`/`debug!` logging during development is unaffected — verified by re-running via `cargo run --release` after the change and confirming log output still appeared.
- [x] **Explorer integration (outside the repo, not tracked by git):** `HKCU\Software\Classes\SystemFileAssociations\video\shell\CutWithCUTV` registered (no admin needed, user-scoped, reversible) — adds "Cut with CUTV" to the right-click context menu for any file Windows already classifies as a video (covers mp4/mov/avi/mkv/webm by default). `C:\cli_tools\scripts\cutv.bat` (the `cutv` command on `PATH`, outside the repo) repointed from the Python reference (`cutv.py`) to this Rust build's release exe — the Rust version now has full feature parity-plus (GIF export, crop, NVENC, bitrate matching) and is the one meant to be used day to day.
  - **Superseded (2026-10-06):** the hand-made registry keys were removed. The context-menu entry is now an optional installer task in `installer/cutv.iss`, pointing at the installed exe.
- [x] `cargo build --release` and `cargo clippy --release` both clean; app launched and verified (both via `cargo run --release` and via the repointed `cutv.bat`) to load `sample.mp4` correctly with the new icon/button in place.
- [x] Update `FILE_INDEX.md`, `PLAN.md`.

## Phase 7 — scrub proxy: content-hash caching + exit-time cleanup (DONE 2026-09-19)

- [x] `proxy.rs`: `video_cache_key()` hashes file length + up to 1MiB sampled from each end (bounded I/O, not a full-file hash) to name proxies `cutv_proxy_<key>.mp4` instead of `cutv_proxy_<pid>.mp4` — same video content reuses an existing proxy regardless of filename/path, including one left by a crashed previous session.
- [x] `spawn_proxy()` checks for an existing proxy file before transcoding (cache hit → reused instantly, no ffmpeg run at all); transcodes to a `.mp4.tmp` sibling and `rename()`s into place only on success, so an interrupted transcode never leaves a corrupt file mistaken for a valid cache entry. Needed an explicit `-f mp4` on the ffmpeg command — the `.tmp` extension broke ffmpeg's container-format auto-detection (found and fixed during manual verification below).
- [x] `load_video()` no longer deletes the outgoing video's proxy on switch — left on disk for reuse. `cleanup_all_proxies()` (new) sweeps every `cutv_proxy_*` file in the temp dir; wired into `CutvApp`'s `Drop`, replacing the old single-file removal there.
- [x] Manually verified end-to-end: transcoded a fresh proxy for `sample.mp4`, `taskkill`'d the process (simulating a crash — skips `Drop`) and confirmed the proxy file survived; relaunched against the same file and confirmed an instant cache hit (`reusing cached proxy for ...`, no transcode) instead of a re-transcode.
- [x] `cargo build --release` and `cargo clippy --release` clean (no new lints in `proxy.rs`).
- [x] Update `FILE_INDEX.md`, `PLAN.md`.

## Phase 8 — variable playback/export speed (DONE 2026-09-25)

- [x] `player.rs`: `Player::set_speed(rate)` — a GStreamer rate-seek at the current position (`SeekType::Set`/`SeekType::End`, `rate` != 1.0; playbin has no plain settable "speed" property, this is the only mechanism), clamped to 0.1x-10x.
- [x] `player.rs`: `Player::set_keep_pitch(bool)` — a rate-seek alone resamples audio along with video (pitch shifts with speed, tape/vinyl-style); toggles playbin's `audio-filter` slot between `scaletempo` (WSOLA time-stretch, pitch held constant) and `identity` (no-op passthrough, pitch shifts).
- [x] `app.rs`: `speed: f64` + `keep_pitch: bool` drive both live preview (`Player::set_speed`/`set_keep_pitch`) and the CUT export filters — one control for both, no separate preview-only/export-only setting. UI is a popup (`egui::popup_below_widget`) opened from the `{speed}×` button in the edit row: a logarithmic slider (0.1x-10x), a "Keep pitch" checkbox, a "Reset to 1×" button. (Replaced an earlier cycling-button-through-presets design, changed mid-implementation per explicit direction before it shipped.) Both reset on a new video load (like in/out and crop); reapplied across the scrub-proxy swap.
- [x] `do_cut()`: `-vf setpts=PTS/speed` (chained with crop's `-vf` when both are set). Audio depends on `keep_pitch`: `-af atempo=...` (pitch held constant) or `-af asetrate=<src_rate*speed>,aresample=<src_rate>` (pitch shifts, matching the preview's `identity`/`scaletempo` split) — either skipped when the source has no audio stream (ffmpeg errors if `-af` targets a stream that doesn't exist). `probe.rs` gained `has_audio_stream()`, `atempo_chain()` (ffmpeg's `atempo` only accepts a 0.5-2.0 rate per stage, so this chains stages for the app's full 0.1x-10x range), and `audio_sample_rate()`.
- [x] `do_gif()`/`gif.rs`: same `setpts` treatment (no audio in GIF output, so `keep_pitch` doesn't apply); `spawn_gif_export` takes a `speed` param and adjusts `total_frames` (progress-bar denominator) to the post-speed output duration, not the source segment's.
- [x] **Bug found and fixed during verification:** both `do_cut` and `do_gif` had `-t <segment duration>` placed *after* `-i` (an output-duration bound) rather than before it (an input-duration bound). At 1x these are equivalent, which is why it was never noticed — but with a `setpts` speed change they diverge: as an output bound, ffmpeg reads *more or less* source than the intended segment to fill that output duration, silently producing the wrong result. Verified via direct ffmpeg reproduction against `sample.mp4`: before the fix, a 2s-segment/2x-speed cut produced a 2.0s output (wrong — it re-read ~4s of source); after moving `-t` before `-i`, the same command produced a 0.997s output (correct), and a 2s/0.5x cut produced 3.967s (correct, doubled).
- [x] **Regression found and fixed during runtime verification (real user file, 1920x1080@60fps, 22.75min, 3.4GB):** `player.rs`'s appsink had no `max-buffers`/`drop` cap (default is unbounded) — poll()'s own doc comment assumed "appsink drops old ones for us", but nothing enforced it. At 1x, push/poll cadence stayed close enough that this never surfaced; `set_speed()` (rate > 1) pushes frames faster than poll() (once per UI frame) can necessarily drain, and each queued raw RGB frame at this resolution is large — the observed symptom was unbounded RAM growth and the app becoming unresponsive during playback after raising speed on a large file. Fixed by adding `max-buffers=1 drop=true` to both the D3D11 and CPU-fallback appsink bin descriptions. Confirmed fixed by the user against the exact file that triggered it.
- [x] `cargo build --release` clean (only pre-existing unrelated `f32`-cast warnings in `app.rs`/`crop.rs`).
- [x] Update `FILE_INDEX.md`, `PLAN.md`, `commits.md`.

## Phase 9 — `do_cut` export via `ffmpeg-next`, in-process (DONE 2026-09-27)

Goal: replace `do_cut`'s spawned `ffmpeg` CLI subprocess with an in-process demux→decode→filter→encode→mux pipeline via the `ffmpeg-next` crate. See `PLAN.md`'s "The ffmpeg-next export path" for why this doesn't repeat Approach 3's mistake (playback decode vs. one-shot export, NVENC encode doesn't need `hw_frames_ctx` FFI, filter graphs built from the same filter-spec strings the CLI path already used) — and for the real bugs found during verification, summarized here.

- [x] `Cargo.toml`: added `ffmpeg-next = "9.0.0"`. Builds against the existing vcpkg FFmpeg 9.0.1 install (left over, harmless, from the Approach 3 `ffmpeg-next` decoder attempt — same `lib/pkgconfig` dir `.cargo/config.toml` already points at for GStreamer has `libavcodec.pc`/etc.), so no build-config changes were needed at this step.
- [x] `src/export.rs` (new): `cut_video(src_path, out_path, in_t, out_t, crop, speed, keep_pitch, on_progress)`. Demuxes with `format::input`, decodes video/audio via `codec::context::Context::from_parameters(...).decoder()`, routes frames through an `ffmpeg::filter::Graph` built from the same filter-spec strings the old CLI path used (`CropRect::to_vf()`'s `crop=w:h:x:y`, `setpts=...*PTS` for speed, `probe::atempo_chain()`'s `atempo=...` chain or `asetrate=...,aresample=...` for pitch-shifting speed), encodes with `codec::encoder::video()`/`audio()` (codec/option selection ported from the CLI-era `probe::encode_args`'s NVENC/CPU codec-family matching — that function and its helpers were deleted from `probe.rs` once nothing else called them, since `export.rs` needed its own `Dictionary`-option-based version anyway, not the CLI-flag-string one), muxes with `format::output` (`write_header`/`write_trailer`, `pkt.rescale_ts` between decoder/encoder/muxer time bases on every packet). Progress reported via an `on_progress: impl FnMut(f32)` callback instead of parsing `ffmpeg -progress pipe:1` stdout lines.
- [x] `app.rs`'s `do_cut()`: replaced the CLI-arg-building + `Command::new("ffmpeg")` + stdout/stderr-draining-thread block with a direct call to `export::cut_video`, keeping the `CutResult`/`cut_progress_shared` interface identical (no UI code changed).
- [x] `probe.rs`, `proxy.rs`, `thumbs.rs`, `gif.rs` unchanged — still shell out to `ffmpeg`/`ffprobe` on `PATH` for their own metadata/transcode/frame-extraction needs. `ffmpeg`/`ffprobe` on `PATH` remains a required runtime dependency regardless of this change.
- [x] **Five real bugs found and fixed during verification**, via a throwaway `src/bin/export_test.rs` (written, run, deleted — same convention as `gif_test.rs`/`probe_test.rs`) calling `export::cut_video` directly against `sample.mp4`, `sample_60fps.mp4`, and a generated WebM/VP9/Opus source, output correctness checked with `ffprobe` after each fix (not just "did it exit 0") — full root-cause detail in `PLAN.md`'s "The ffmpeg-next export path":
  1. A **segfault** as soon as `atempo` was in the audio filter chain, from a broken `ffmpeg-next`/FFmpeg-9 channel-layout option mismatch in the abuffersink's struct-based setters — fixed by moving that conversion into an explicit text `aformat=...` filter stage instead.
  2. **AAC encoder errors** ("frame_size (1024) was not respected") from not rechunking filtered audio into the encoder's required fixed frame size — fixed with an `asetnsamples=n=<frame_size>:p=0` filter stage.
  3. **`libx264`/`libx265`/`libvpx`/`libaom`/`libopus`/`libvorbis` all unregistered** in the linked FFmpeg build (a *different* FFmpeg build from the `ffmpeg`/`ffprobe` binaries on `PATH` — see below) — CPU-fallback encode would have failed outright for h264/hevc/vp8/vp9/av1/webm sources whenever NVENC wasn't available or applicable. Confirmed with the user before fixing, since the fix (below) is an environment change, not a code change.
  4. **Wrong container duration on a real WebM/Opus source** (a 2s cut reported ~96s) from `pkt.rescale_ts` using the input stream's time_base instead of the encoder's own configured one — coincided for MP4 (masking it), diverged for WebM/Matroska. Fixed in both the video and audio packet-draining paths.
  5. The audio filter graph's `abuffer` source had the same class of time_base mismatch (`decoder.time_base()` vs. the stream's), the proximate cause of `libopus` logging "Queue input is backward in time" nonstop on the WebM-source test before the fix.
- [x] **Environment fix for bug 3, confirmed with the user first:** rebuilt the vcpkg `ffmpeg` port (`x264,x265,vpx,aom,opus,vorbis,gpl` added to the feature set — see `PLAN.md`'s updated install command) — a ~28 min build that also forced a GStreamer rebuild against the updated FFmpeg libs (a mechanical consequence of the shared dependency, not a separate decision). Re-verified after: all previously-missing encoders registered, all test cases pass, and the main app (`cutv_rust`) still builds and launches cleanly (GL/eframe init, scrub-proxy background transcode) against the rebuilt GStreamer — full interactive playback wasn't visually re-verified (no way to view the window from this session), but nothing in the playback path (`player.rs`) was touched by this phase, only relinked.
- [x] `cargo build --release` and `cargo clippy --release` both clean for `export.rs` (only pre-existing unrelated lints elsewhere in the tree, same as prior phases).
- [x] Update `FILE_INDEX.md`, `PLAN.md`, `commits.md`.

## Phase 10 — probe/proxy/thumbs/gif via `ffmpeg-next`, in-process (DONE 2026-09-27)

Goal: with Phase 9 proving the approach out, finish the job — port the remaining `ffmpeg`/`ffprobe` CLI call sites the same way, so the app has no runtime dependency on either binary at all. See `PLAN.md`'s "The ffmpeg-next export path"'s Phase 10 subsection for full detail.

- [x] `probe.rs`: `probe_video` rebuilt on `format::input` + stream inspection (`stream.rate()` for fps, `ictx.duration()`/`stream.duration()` for duration, a decoder opened just for `.width()`/`.height()` since `codec::Parameters` doesn't expose them directly in this crate version) instead of parsing `ffprobe`'s JSON. `nvenc_available()` rebuilt on `ffmpeg_next::encoder::find_by_name("h264_nvenc")` instead of shelling `ffmpeg -encoders` and grepping its stdout — checks the *linked* library's registered encoders, which is the one that actually matters for `export.rs`'s/`proxy.rs`'s encoder selection (these can in principle differ from the `PATH` binary's, per Phase 9's bug 3).
- [x] `proxy.rs`: `spawn_proxy`'s transcode is now in-process — structurally a simplified `export.rs` (no crop/speed/trim, fixed encoder settings, NVENC h264 preset p1/cq23 or libx264 ultrafast/crf20, `gop=8`/`keyint_min=8`/`sc_threshold=0`, audio always AAC 160k) reusing Phase 9's bug-avoidance patterns directly. `format::output_as(path, "mp4")` forces the mp4 muxer for the `.tmp`-extension output path, same reason the CLI-era command needed an explicit `-f mp4`.
- [x] `thumbs.rs`: `spawn_thumbs`'s per-timestamp frame grabs are now in-process — seek + decode forward to each target timestamp, then `software::scaling::Context` (swscale) directly for the 72×44 RGB24 resize (no filter graph needed for a plain resize+format-convert).
- [x] `gif.rs`: `spawn_gif_export`'s frame extraction is now in-process — decode + the same crop/setpts/scale/fps filter-graph shape `export.rs`'s video pipe uses, plus a trailing `format=rgba` stage (gifski needs packed RGBA8 — an explicit filter stage, same reasoning as Phase 9's `aformat` fix, rather than a struct-based buffersink pixel-format setter). Feeds the *existing* `gifski::Collector`/`Writer` thread pair unchanged — only where the frames come from changed.
- [x] **None of Phase 9's four bugs recurred** — verified specifically by re-running `proxy.rs`'s transcode against the same generated WebM/VP9/Opus source that had exposed the time_base bugs in `export.rs` (bug 4/5): came back clean, correct duration, no "backward in time" spam. Applying the patterns proactively (rather than discovering them again the hard way) worked.
- [x] `probe::probe_video`'s and `probe::nvenc_available()`'s CLI-arg-string era is now fully gone — with it, `probe.rs`'s `ffprobe()` JSON-parsing function, the `serde_json` dependency (`Cargo.toml`, nothing else in the tree used it), and `util::parse_fps` (only ever used to parse `ffprobe`'s `"num/den"` string) — all genuinely dead, removed. `rodio` (`Cargo.toml`) remains unused but untouched — vestigial from a different, earlier era (pre-GStreamer audio player), not a consequence of this phase.
- [x] Verified via a throwaway `src/bin/ports_test.rs` (written, run, deleted — not committed) calling `probe::probe_video`, `proxy::spawn_proxy` (both `sample.mp4` and a generated WebM/VP9/Opus source), `thumbs::spawn_thumbs`, and `gif::spawn_gif_export` (no-crop, and crop+2x-speed) directly against real files. Output correctness checked with `ffprobe`, not just "did it exit 0" — including confirming the proxy's actual keyframe spacing (`ffprobe`'s packet flags: `K` exactly every 8 packets, matching `PROXY_GOP`) and valid `GIF89a` headers at the expected dimensions on the GIF outputs.
- [x] Confirmed zero remaining `Command::new("ffmpeg"/"ffprobe")` call sites anywhere in `src/` — the app no longer has any runtime dependency on either binary.
- [x] `cargo build --release` and `cargo clippy --release` both clean for all four ported files (two clippy nits fixed: `chunks_exact` → `as_chunks` in `gif.rs`, a collapsible `if`/`if let` in `proxy.rs` via a let-chain).
- [x] Update `FILE_INDEX.md`, `PLAN.md`, `commits.md`.

## Phase 11 — fast AV1 export (target v0.1.5, 2026-10-12)

Goal: a 4.5 s 1080p30 AV1 cut took 2m36s (~1 fps) in `cutv.log` — `video_enc_spec` mapped AV1 to `libaom-av1` with no speed options (default `cpu-used=1`, single-threaded). RTX 3050 has no AV1 NVENC; the linked vcpkg FFmpeg has only `libaom` for AV1 (no `libsvtav1`). See `PLAN.md`'s "AV1 export speed".

- [x] `export.rs`: `libvpx_opts()` — `cpu-used=8` (AV1) / `4` (VP9), `row-mt=1`, `threads=<available_parallelism>`, plus existing CRF/bitrate opts.
- [x] Verified with a throwaway `export_test` bin (deleted) on a generated 1080p30 AV1 source: 4.5 s cut took 14.4 s (~9 fps, ~11x faster than the logged 156 s); output valid AV1 1920x1080 + AAC, 4.51 s.
- [x] Version bump left to the separate release commit (repo convention: `chore: release vX`).

## Phase 12 — friendlier export settings + normalize codecs (target v0.1.6, 2026-10-13)

Goal: the "⚙ Export" popup was a tiny 10-11 px panel hanging off the bottom-right edit row. Replace it with a centered, larger-text "Export settings" window, and add a **Normalize codecs** option (checked by default). See `PLAN.md`'s "Normalize codecs".

- [x] `export.rs`: `ExportOpts.normalize` (manual `Default`, `true`). When set: video forced to H.264 (NVENC else libx264) with `yuv420p` output (inserted `format=yuv420p` filter + encoder pix_fmt), audio AAC (existing mp4 rule); source bitrate is not carried over when the source codec isn't H.264 (quality mode instead).
- [x] `app.rs`: `do_cut` output extension `.mp4` when normalizing; `export_open` flag; `ui_export_popup` -> centered `egui::Window` with 15 px text: Compatibility (Normalize codecs checkbox + explanation), Video (Resolution / Framerate / Bitrate as combos + Automatic/Custom), Reset + Done buttons.
- [x] Verify with a throwaway `export_test` bin (AV1 1080p source -> normalize -> ffprobe shows h264/yuv420p + aac in .mp4; also a normalize=false cut), delete it. Result: AV1 1080p and 10-bit HEVC/MKV sources both normalize to h264/yuv420p + aac in .mp4. (Unchecked + 10-bit HEVC fails on hevc_nvenc, which rejects yuv420p10le — a pre-existing limitation normalize sidesteps.)
- [x] `FILE_INDEX.md` (export.rs/app.rs descriptions), `commits.md`.

## Phase 13 — crop box interactivity (target v0.1.6, 2026-10-13)

Bug: crop handles sometimes can't be grabbed. Cause: `ui_crop_overlay` hit-tested at `drag_started()`, which egui fires only after the pointer has moved past a drag threshold, so `interact_pointer_pos()` is already several px away from the press point and often outside the 10 px handle zone (worst on thin edges).

- [x] `app.rs`: hit-test at the **press origin** (`pointer.press_origin()`), not the post-threshold position.
- [x] `crop.rs`: larger hit zone (14 px), shrunk automatically on small crops so the body stays grabbable; visible handles larger, with hover/active highlight.
- [x] `FILE_INDEX.md` unchanged (no files added); `commits.md`.

## Phase 14 — code review bug fixes (target v0.1.7, 2026-12-20)

Whole-codebase review findings:

- [x] `app.rs`: error status truncation `&msg[..80]` panics when byte 80 falls inside a multi-byte UTF-8 char (non-ASCII paths/ffmpeg messages) — truncate by chars.
- [x] `player.rs`: `seek()` used `seek_simple`, which resets the playback rate to 1.0 — any seek/step after `set_speed` silently dropped preview speed. Store the rate and seek with it.
- [x] `app.rs`: global shortcuts (Space/I/O/M/G/Enter/,/.) fired while typing in the Export window's bitrate field — skip them when egui wants keyboard input.
- [x] `app.rs`: Enter/G/CUT/GIF during a running export started a second concurrent export sharing one progress bar — ignore new exports while one is busy.
- [x] `FILE_INDEX.md` unchanged (no files added); `commits.md`.
- [x] `export.rs`/`gif.rs`: IN/OUT (from GStreamer, zero-based) were compared against raw libav pts, which include the container's start offset — cuts on MPEG-TS/some MKV sources landed late by that offset. Shift IN/OUT by the earliest audio/video stream `start_time` (`probe::start_offset`) before seeking/trimming.

## Phase 15 — GPUI UI + ffmpeg-next playback, GStreamer removed (target v0.2.0, 2026-12-20)

See PLAN.md "Migration to GPUI + ffmpeg-next playback".

- [x] 15a `Waker` callback replaces `egui::Context` in `proxy.rs`/`thumbs.rs`/`gif.rs`/`updater.rs`.
- [x] 15b `player.rs` rewritten on `ffmpeg-next` + `cpal` with the same public API (`DecodedFrame` becomes BGRA); GStreamer deps removed.
- [x] 15c `main.rs`/`app.rs`/`crop.rs` ported to GPUI: video surface, timeline + thumbnails + IN/OUT drag, transport/edit rows, status bar, export popup, speed popup, crop overlay, drag-and-drop, file picker, all keyboard shortcuts.
  - Differences from the egui build: the Export modal uses option chips instead of combo boxes, and bitrate is a ±500 kbps stepper (GPUI has no built-in text field); no hover tooltips; the speed popup opens above the edit row; `TXT_DIM` is lighter (0x8a8a8a) for legibility. Frames arrive as BGRA from the ffmpeg-next player (15b) and go straight into a `RenderImage`.
  - Launch-checked with `cargo run --release -- sample.mp4` (window opens, thumbnails load, timeline scrub seeks, no panics). Playback/export not exercised by hand yet (15d).
- [ ] 15d Integrate, `cargo build --release`, manual playback/seek/step/export check on a sample video. Partly checked: SB verified playback, scrub and speed by hand; exports, GIF and audio sync are not yet checked, so this stays unticked.
- [x] 15e Docs: CLAUDE.md, FILE_INDEX.md, README.md, `.cargo/config.toml` comments, installer notes (no GStreamer runtime). `vcpkg-overlay/gstreamer` is kept but marked unused in FILE_INDEX.md.

## Phase 16 — side-panel layout + QoL (target v0.3.0, 2026-12-20)

Layout (SB chose "side panel"):
- [x] 16a Left column: video, then timeline + thumbnails, then transport row. Right panel (fixed ~300 px, collapsible with Tab): sections **Trim** (IN/OUT timecodes, set/jump/clear, duration), **Speed** (log slider, keep pitch, reset), **Crop** (toggle, W×H readout, aspect presets, reset), **Export** (normalize, resolution, framerate, bitrate — replaces the modal), then big CUT / GIF buttons. Status bar along the bottom. No popups.

QoL picked by SB:
- [x] 16b Hover tooltips on every control, showing its shortcut; `?` / F1 overlay listing all shortcuts.
- [x] 16c Remember settings between runs (`%APPDATA%\cutv\settings.json`): export options, speed, keep pitch, mute, volume, panel collapsed, window size.
- [x] 16d Recent files (last 10, in the Open ▾ menu; empty-state screen skipped — the app never runs without a video) + "Show in folder" after an export finishes.
- [x] 16e Trim helpers: jump to IN/OUT (Shift+I / Shift+O), play IN→OUT only (P), loop the range (L), ±1 s / ±5 s nudges (Shift/Ctrl+←→), volume slider (↑/↓).

QoL brainstormed by Claude (included; SB can strike any):
- [x] 16f Click a timecode to type an exact time (needs a minimal text field: GPUI has none built in, so a small custom one).
- [x] 16g Crop aspect-ratio presets (free, 16:9, 9:16, 1:1, 4:3) and Shift-drag to keep the ratio.
- [x] 16h Export history (single export at a time kept; no multi-job queue): exports listed in the panel with progress, cancel and "show in folder".
- [x] 16i Output naming: editable filename template (`{stem}_cut_{ts}`) and an output folder picker (default: next to the source).
- [x] 16j Timeline zoom (Ctrl+wheel) and hover preview of the thumbnail under the cursor.
- [x] 16k Toast notifications for export done/failed instead of only the status bar.
- [x] 16l Estimated output size and duration shown under the Export section.
- [x] 16m Clear-IN/OUT (Backspace) and a warning before quitting while an export is running.

Before starting: 15d (export, GIF and audio-sync check of the merged GPUI + ffmpeg-next build; playback/scrub/speed already checked) is still open.

## Phase 17 — scrub latency, high-speed playback, GIF settings (target v0.3.1, 2026-12-20)

SB's report after first hands-on run of v0.3.0 (Phase 15 + 16 merged):
- [x] 17a Scrubbing feels slow even on the gop=8 proxy. Measure seek-to-frame time per scrub step (`RUST_LOG=debug`) and fix the cause (candidates: proxy at full 2340x1080 source res, full-res swscale to BGRA every frame, scrub gating waits on full decode, per-frame `RenderImage` upload). Target: scrub steps land in under ~50 ms on the proxy.
- [x] 17b Playback lags at higher speeds. At N× the decoder must do N× the work; skip presenting frames the clock has passed, drop non-reference decode where possible (`skip_frame`), and decode the proxy (not the source) during playback. Target: smooth 4× on the sample.
- [x] 17c GIF settings in the side panel's Export section: width (or scale %), fps, quality (gifski 1–100), fast mode, loop on/off. Saved in settings.json. Size estimate covers GIFs.
  - Done: see PLAN.md "Scrub and high-speed playback perf (Phase 17)". Proxy seek p50 39→13 ms, drag 20→59 landed seeks/s, 4x presents 55 fps (was 1).
- [x] 17d Expected output size for BOTH the video export and the GIF, shown at the same time next to the CUT and GIF buttons, updating live with IN/OUT, crop, speed and export/GIF settings. Video estimate: with normalize/re-encode and no custom bitrate, use the encoder target (typical bits-per-pixel of the chosen codec/CRF at output res/fps) instead of only the source average bitrate; labelled "~". GIF estimate: width×height×fps×duration × quality factor, calibrated against real GIF exports of sample.mp4.
- [x] 17e Scrub proxy build is still too slow for SB (~31 s for the 296 s sample). Measure decode vs scale vs encode time. Candidates: hardware decode (d3d11va/cuda via ffmpeg-next hw device), NVENC p1/fastest preset, GPU or fast-bilinear scaling, more decode threads; build in time-ordered chunks so the start of the video is scrubbable first. Target: at least 3x faster.
- [x] 17f Thumbnail strip is too slow. Seek to the nearest keyframe and decode only that frame (no decode-forward), `skip_frame=nonkey`, parallel workers, show each thumb as it lands. Target: the full strip in under ~1 s on the sample.
  - Done 2026-12-21: proxy 20.5 s → 11.7 s on sample.mp4 (1.75x; CPU decode-bound, 3x not reached — HW decode measured slower here), thumbs 11.8 s → 0.08–0.10 s. Numbers in PLAN.md Phase 17.
- [x] 17g Side-panel sections (Trim, Speed, Crop, Export, GIF, export list) are foldable: click the header (chevron ▸/▾) to collapse or expand; fold state is saved in settings.json.
- [x] 17h Timeline thumbnails and the hover preview keep the source aspect ratio (were stretched to a fixed 72x44); thumbs are 96 px tall, width by aspect.
- [x] 17i CUT and GIF buttons (with their size estimates) are pinned to the bottom of the side panel; only the sections above them scroll.
- [x] 17j No emoji or symbol glyphs in the UI (✂ 📂 ◀ ▶ ⏸ ▸ ▾ ⚙ etc.). Custom SVG icons in `assets/icons/`, loaded through GPUI's asset source and drawn with `svg()` tinted by the text colour, so they look the same on every machine.

## Phase 18 — instant scrub, timeline zoom UX, long / 4K files (target v0.4.0, 2026-12-21)

- [x] 18a (done: `src/filmstrip.rs`, measured on sample.mp4 — see PLAN.md "Instant filmstrip scrub") Instant filmstrip cache: a background pass keeps small frames (about 320 px wide, every ~0.5 s, or every keyframe) in RAM. While the timeline is dragged, the nearest cached frame shows immediately with zero decode; the exact frame is decoded when the drag pauses or ends. Memory is capped (e.g. 256 MB) with spacing chosen from duration. Filled from the proxy once ready, from keyframes before that.
- [x] 18b Timeline zoom UX: visible zoom out / in buttons and a zoom slider next to the timeline; "zoom to IN-OUT" and "fit" buttons (also Z / Shift+Z); a minimap strip above the timeline showing the full duration with the visible window as a draggable box.
- [x] 18c (segments 10 s then 60 s each, player routes per segment; filmstrip refines per built segment; partial builds are rebuilt, not resumed) Long files (1-3 h+): the proxy is built in time-ordered segments, and each finished segment is usable at once (the player switches per segment, or reads a growing fragmented MP4), so the start is scrubbable within seconds. Thumbnails and the filmstrip cache load lazily around the view when zoomed. The cache key stays a bounded sample (no full-file read).
- [x] 18d (NVDEC via `*_cuvid` with GPU `resize`; Auto = HEVC/AV1/VP9 only, H.264 stays CPU at every size per measurement; wired to the Preferences hw_decode setting) 4K / high-bitrate sources: decode at reduced resolution where possible (H.264/HEVC `lowres` is not supported; use NVDEC/D3D11VA hardware decode with GPU scaling for HEVC/AV1/4K, where it beats the CPU unlike the 1080p H.264 case in 17e); live frames capped to the display size; measure 4K HEVC and 4K H.264 samples before and after.
- [x] 18e Benchmarks: extend `examples/proxy_bench.rs` / `player_check.rs` with a long-file and a 4K case (generated test clips if no real ones), recorded in PLAN.md.
- [x] 18f I / O at the hover line: while the pointer hovers the timeline or the minimap (a hover line is shown), I / O set IN / OUT at the hover position instead of the playhead; with no hover they keep using the playhead. IN <= OUT handling unchanged. Tooltips and the shortcut overlay say "at the hover line, else the playhead".
- [x] 18g Hover preview from the filmstrip: the timeline hover card shows the nearest 18a filmstrip frame whenever it is closer in time than the nearest strip thumbnail; it falls back to the strip thumbnail while the filmstrip has nothing near yet. Sizing as in 17h.
- [x] 18h Layout: left column top to bottom is controls row, video, timecode row (with the 18b zoom controls), minimap, timeline. The bottom status bar is removed: status messages show in the fps/decode overlay bar on the video and fade after ~4 s (errors ~8 s, error colour); the update button and export progress stay reachable (controls row / overlay).
- [x] 18i (hardware decode wired by 18d) Preferences modal: gear button after Open (+ recent). Tabs: Playback & proxy (proxy on/off, proxy resolution 540/720/1080p in the cache name, clear proxy cache with freed size, filmstrip memory cap 64/128/256/512 MB, hardware decode Auto/On/Off), Output defaults (output folder + name template moved from the side panel, open folder after export), App behaviour (update check on/off, remember speed/volume between files, confirm quit while exporting, recent count 5/10/20 + clear). Persisted in settings.rs; proxy/player wiring through small `ProxyOpts` / `HwPref` parameters with localized edits (18c/18d run on another branch).
- [x] 18j Timecode row: the centre group (current time + zoom controls) stays put when zooming; the "zoom ×N" readout appearing on the right used to shift it. Side groups now split spare width equally and the readout has a fixed slot.
- [x] 18k When playback reaches the end of the source, pause and put the playhead back at the start (next Play starts from 0).
- [x] 18l Zooming the timeline fills it with more thumbnails: tiles are laid edge to edge across the visible range, each showing the nearest filmstrip frame (18a cache, ~0.27 s spacing), falling back to the 24 strip thumbnails where the filmstrip has nothing yet.

## Phase 19 — 1.0.0 launch prep (target v1.0.0, 2026-12-21)

No rehaul; see PLAN.md "1.0.0 launch readiness" for the why of each item. Fixes start after SB reviews the plan.

P0 (blocks 1.0.0):
- [x] 19a (done; needs a real release dry run on SB's PC to check the DLL list and installer size) Bundle the FFmpeg runtime DLLs (dependency walk in `release.mjs`, installed next to the exe by `cutv.iss`); drop the vcpkg-on-PATH requirement. (SB chose to bundle, 2026-12-21.)
- [x] 19b (done: `scripts/gen-notices.mjs` / `npm run notices`, release preflight regenerates and checks, installer ships both, Preferences "Licenses" button) `LICENSE` + `THIRD_PARTY_NOTICES.md` (gifski AGPL-3.0, FFmpeg GPL build, x264/x265 and the rest), installed with the app and linked from an About entry. (SB chose AGPL-3.0, 2026-12-21; `LICENSE` added as AGPL-3.0-or-later, notices still to do.)
- [x] 19c (done, not yet run on a non-NVIDIA PC) Real NVENC probe (open a tiny encoder once, cached) and a CPU retry in `export.rs` when the NVENC open fails; log both attempts.
- [x] 19d (done; worker-thread panics are logged, no toast yet) Panic hook (log message, thread, location, backtrace; native message box with the log path); startup errors shown in a dialog; survivable worker panics become a toast.
- [x] 19e (done; Preferences has "Open log folder", "Copy diagnostics" dropped as the log header covers it) Logs to `%LOCALAPPDATA%\cutv\logs\`, one per session, keep 10, size cap; session header with version/OS/GPU/FFmpeg info; Preferences "Open log folder" + "Copy diagnostics".
- [ ] 19f Verify rotated phone video; if sideways, honour the display matrix in player, thumbs/filmstrip, crop and export.

P1 (should land in 1.0.0):
- [x] 19g (done; CompanyName left out) winres file metadata (ProductName, FileDescription, CompanyName, copyright, version).
- [x] 19h Brand spelling everywhere (title, README, installer): SB chose "CutV" 2026-12-21; `CUTV_NO_UPDATE` and the `CutWithCUTV` registry key names kept as is (identifiers, not shown). Optional `cutv.exe` rename not decided.
- [x] 19i SmartScreen: SB chose no certificate (2026-12-21); README "Installing" explains More info, Run anyway.
- [x] 19j (relaunch fixed: paths via env vars, old version relaunches + `update-failed.log` on installer failure; the 0.4.1 -> 1.0.0 end-to-end test still needs SB's PC) Updater: no `cmd /C` env expansion of the video path; log + toast on installer failure; verify the 0.4.1 -> 1.0.0 update end to end.
- [ ] 19k Source-format verification matrix (10-bit HEVC, VFR, multi-audio, no audio, audio-only, TS offset, <1 s, non-ASCII, network share, >4 GB, IN = OUT, read-only output); results in PLAN.md.
- [x] 19l (already true: Open, recent and drag-drop all go through `open_path`, which toasts and keeps the current video on a probe error) In-app open errors (Open, recent, drag-drop) toast and keep the current video.
- [x] 19m README refresh (shortcuts, status bar removal, screenshots, requirements, troubleshooting, license, privacy line).
- [x] 19n Repo hygiene: copilot-instructions, FILE_INDEX `export_check.rs`, move `mpv_spike` out of `src/bin`, `CHANGELOG.md`.
- [ ] 19o Compare the cut size estimate with real exports; record in PLAN.md.

P2 (after 1.0.0 or if time allows):
- [ ] 19p Unit tests for pure logic; `cargo test` in the release preflight.
- [x] 19q CI: SB decided never (2026-12-21); checks stay local.
- [ ] 19r Empty-state window when launched with no file.
- [x] 19s yt-dlp URL support: SB decided never (2026-12-21); removed from the deferred list.
- [ ] 19t Audit non-lock `.unwrap()`s.

UI for every kind of user (SB, 2026-12-21; in 1.0 scope):
- [x] 19u (coded, not yet compiled) Insta-cut: `--insta` flag, compact 760x540 window (no side panel, zoom or crop; 1x speed; Save MP4 = normalized H.264/AAC, Save GIF = saved GIF options), "Open in full editor" (restores editor speed/export options, maximizes). Explorer entry "Insta-cut with CutV" written by `src/shell.rs` (reg.exe, HKCU) when ticked in the setup checklist; uninstall removes it.

- [x] 19v (coded, not yet compiled; SB approved the draft 2026-12-21) In-app setup checklist ("Make CutV yours"): first launch + Preferences > App > Customize layout; step 1 usage presets, step 2 tools, step 3 layout (panel right/left/hidden, density, timeline height, open in editor/Insta-cut). Hidden tools lose their shortcuts and help rows; the `,`/`.` frame-step keys always work. 0.4.x settings keep everything on plus a one-time toast.

- [x] 19w (SB report 2026-12-21) A click on the timeline seeked twice (press and release); now the release only seeks if the playhead moved since the last exact seek.

Release (only after SB's yes): clean-VM install + update test, `npm run bump -- 1.0.0`, `npm run release`.

## Phase 20 — bitrate fix, export formats, audio options, fragmented/hybrid files (target v1.0.0, 2026-12-23)

Shipped in v0.5.0 together with the finished Phase 19 items (SB chose 0.5.0 over 1.0.0, 2026-12-23; the open Phase 19 items stay for 1.0.0).

SB asked 2026-12-23. Details and measurements in PLAN.md "Export formats, audio and fragmented files (Phase 20)".

- [x] 20a Custom bitrate is honoured: average-bitrate rate control instead of a quality target, encoder told the real frame rate; `examples/bitrate_check.rs` measures it. Bitrate can be typed, not only stepped.
- [x] 20b Export pickers for video codec (Source, H.264, HEVC, AV1, VP9), container (Source, MP4, fragmented MP4, hybrid MP4, MKV) and audio codec (AAC, Opus, MP3, FLAC, AC-3, PCM) + audio bitrate. "Normalize" becomes the one-click H.264/AAC/MP4 preset. Impossible combinations resolve to a working one and the panel shows the result.
- [x] 20c Audio-only export button (the unwired `cut_audio` also wrongly kept the video).
- [x] 20d Open MKV files without a duration (live, or cut off by a crash) and use the real length of fragmented MP4s cut off by a crash.
- [x] 20e `examples/format_check.rs`: exports the codec/container/audio combinations and re-opens each one.

Still open: the new panel rows have not been looked at in the running app; AV1 on the CPU is slow (about 4 fps at 2340x1080), SB chose to leave it (no `libsvtav1` rebuild, 2026-12-23).

Not chosen by SB: keeping several audio tracks; ProRes/DNxHR/FFV1 export.

## Deferred (not scheduled)

- (nothing; yt-dlp URL support was dropped for good on 2026-12-21)
