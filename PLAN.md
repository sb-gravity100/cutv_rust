# PLAN.md

## Tech stack

> **Current stack (Phase 15+, 2026-12-20):** GPUI UI + in-process `ffmpeg-next` decode thread + `cpal` audio; GStreamer and egui are gone. Several bullets below (UI, Playback, Variable speed, the GStreamer vcpkg install and the "low-FPS investigation") describe the egui/GStreamer era and are kept as history; see "Migration to GPUI + ffmpeg-next playback" below for what is current. For a fresh machine, only the FFmpeg `vcpkg install` line below is still needed, plus vcpkg's `bin` dir on `PATH` at runtime.

- Rust 2024 edition.
- UI (HISTORY, replaced by GPUI in Phase 15): `eframe`/`egui` 0.29 — immediate-mode GUI, custom-painted (no OS-native widgets).
- Playback (HISTORY, replaced by `ffmpeg-next` + `cpal` in Phase 15b): **GStreamer's `playbin` via `gstreamer-rs`** (`gstreamer`/`gstreamer-app`/`gstreamer-video` crates) — see "Architecture decision" below for the full path here (mpv → hand-rolled `ffmpeg-next` decoder → GStreamer). playbin owns demuxing, decode, A/V sync, buffering, and seeking as one unit; audio is its own default sink (`autoaudiosink`), no separate audio code in this app. Video frames are pulled from an `appsink` as raw RGB and rendered as an egui texture (`src/player.rs`). The appsink is capped `max-buffers=1 drop=true` — always show the newest frame, never queue a backlog (needed once variable-speed playback could push frames faster than the UI drains them; see Phase 8 in `PHASES.md`).
- **Variable speed** (HISTORY: GStreamer implementation; now done in `player.rs` with a libavfilter audio graph, see Phase 15b) (`Player::set_speed`/`set_keep_pitch`, `src/player.rs`): playbin has no plain "speed" property — both are done via rate-seeks and playbin's `audio-filter` slot (`scaletempo` for pitch-preserving, `identity` to let pitch shift). One `speed`/`keep_pitch` pair in `app.rs` drives both live preview and `do_cut`'s export filters (`setpts`/`atempo` or `setpts`/`asetrate`). See Phase 8 in `PHASES.md`.
- **Scrub proxy** (`src/proxy.rs`): on load, a short-GOP (every 8th frame a keyframe) background transcode of the source starts immediately; playback plays the original file until it's ready, then `Player` swaps over to it. This is what actually makes seeking both fast *and* frame-exact — see "The scrub proxy" section below. `do_cut`'s final export always uses the original file regardless.
- **All video I/O is in-process via `ffmpeg-next` — no `ffmpeg`/`ffprobe` binary on `PATH` required at all, as of 2026-09-27 (Phase 10).** `probe.rs` (metadata + NVENC availability), `export.rs` (`do_cut`'s final trim+encode), `proxy.rs` (scrub-proxy transcode), `thumbs.rs` (timeline thumbnail grabs), and `gif.rs` (GIF frame extraction, still handed to `gifski` for quantization/encoding) all drive libavformat/libavcodec/libavfilter directly instead of shelling out. This was two phases: Phase 9 (`do_cut`/`export.rs` only, 2026-09-27) then Phase 10 (the remaining four files, same day) once Phase 9's approach proved out and its bug-avoidance patterns (below) were known to generalize. See "The ffmpeg-next export path" for why NVENC here doesn't carry the same risk that sank the earlier hand-rolled `ffmpeg-next` *decoder* (Approach 3 below), and for the real bugs this surfaced during verification of both phases.
- **Build-time dependency: FFmpeg dev libs (GStreamer lines below are HISTORY, no longer needed since Phase 15).** `gstreamer-rs`'s and `ffmpeg-sys-next`'s sys crates both use `pkg-config`, which needs headers/libs + a `pkg-config`(`pkgconf`) binary — not just runtime DLLs. Both are set up via vcpkg into the same install, GStreamer through this repo's own overlay port (`vcpkg-overlay/gstreamer/`, see below for why), FFmpeg through the plain upstream port (as of 2026-09-27, with codec features expanded for `export.rs` — see "The ffmpeg-next export path" for why):
  ```
  C:\vcpkg\bootstrap-vcpkg.bat
  C:\vcpkg\vcpkg.exe install --overlay-ports="<repo>\vcpkg-overlay" "gstreamer[plugins-base,plugins-good,plugins-bad,libav]:x64-windows"
  C:\vcpkg\vcpkg.exe install "ffmpeg[avcodec,avdevice,avfilter,avformat,swresample,swscale,nvcodec,x264,x265,vpx,aom,opus,vorbis,gpl]:x64-windows"
  ```
  (~6 min for GStreamer; the FFmpeg install above, done in full, took ~28 min including a GStreamer rebuild forced by the shared dependency — see "The ffmpeg-next export path".) `.cargo/config.toml` sets `PKG_CONFIG_PATH`/`PKG_CONFIG` to vcpkg's install + its bundled `pkgconf.exe` (one shared `lib/pkgconfig` dir has both GStreamer's and FFmpeg's `.pc` files), so `cargo build` finds everything with no other setup. **Runtime** also needs `GST_PLUGIN_PATH` (→ `C:\vcpkg\installed\x64-windows\plugins\gstreamer`) and vcpkg's `bin` dir on `PATH` — set as persistent *user* environment variables on this machine (a fresh machine/account needs that redone; see the `setx`-equivalent PowerShell in conversation history if reproducing).
  - The `nvcodec` vcpkg feature (NVENC/NVDEC) **fails to build** in this port — a missing D3D11 dependency wiring bug in the port itself (`GST_D3D11_DEVICE`/`GstD3D11BufferPool` undefined in `gstnvdecoder.cpp`), not our code. Not included. This turned out not to matter: `plugins-bad`'s separate `gstd3d11.dll` already provides `d3d11h264dec`/`d3d11h265dec` (hardware decode via DXVA/D3D11, auto-selected by decodebin's element ranking) and `d3d11convert` (GPU colorspace conversion) independent of the broken `nvcodec` feature — see below.
  - **Why the overlay port:** upstream vcpkg's `gstreamer` port hardcodes `-Dorc=disabled` ("gstreamer requires a specific version of orc which is not available in vcpkg" — true: vcpkg's own `orc` port is unrelated Apache ORC, a name collision with GStreamer's Oil Runtime Compiler SIMD codegen library). Without it, `videoconvert`/`audioconvert`/etc. fall back to slow scalar C — measured 8.85fps vs 655fps decode-only, a 74x hit (see "The low-FPS investigation"). The repo's overlay port (copy of the upstream port, one line changed to `-Dorc=enabled`) pre-vendors ORC 0.4.42 from its official tarball into `subprojects/orc` before configure, since `vcpkg_configure_meson` always passes `--wrap-mode nodownload` (blocking the `orc.wrap` file's git-fetch mechanism) but meson happily uses an already-present subprojects directory without needing the wrap at all. Fixed `videoconvert` throughput: **~175fps** (still below the D3D11 GPU path's ~640fps for this resolution, but comfortably above the 30fps we need — a good CPU fallback now, not just "won't hang").
- **`cargo build --release` is required to actually test playback**, not just for shipping. See "The low-FPS investigation" below (egui/GStreamer era; the same rule holds for the GPUI build's BGRA conversion and decode) — this isn't optional the way it usually is for iterating on other kinds of code.
- No test suite.

## Architecture decision: five approaches to playback (history; Approach 5 is current)

**Approach 5 (current): `ffmpeg-next` decode thread + `cpal` audio + GPUI UI**, landed in Phase 15 (2026-12-20). See "Migration to GPUI + ffmpeg-next playback" below. Approaches 1-4 are history.

### Approach 1 (original): ffmpeg-pipe proxy transcode — replaced 2026-09-19

`video.rs`/`audio.rs` (removed) spawned a new `ffmpeg` subprocess per seek against a pre-transcoded low-res proxy. Scrubbing smoothness and decode resolution directly traded off against each other with no way to get both — no tuning path to "Premiere-level" scrub smoothness with a process-per-seek model. Motivated the move to a persistent decoder (something that keeps a live decoder + demuxer cache warm across seeks), which is what both of the next two approaches are.

### Approach 2: embedded libmpv — superseded 2026-09-19

`Player` (old `src/player.rs`) embedded libmpv into a native Win32 child window via `LoadLibraryW`/`GetProcAddress` runtime loading (no MSVC import lib existed for the available `libmpv-2.dll`; `src/bin/mpv_spike.rs` has the embedding-technique proof and stays in the tree as a reference even though it's no longer the playback direction). Phase 0/1 verified mpv coexists fine with eframe/glutin's GL surface, and it worked — but every bug fix was whack-a-mole with mpv's **async, fire-and-forget command interface**: the app is constantly guessing whether a command (pause, seek, mute) has actually "landed" yet, with no real completion signal short of building out mpv's full event loop. Four real bugs got fixed this way (autoplay-on-load, Play/Pause button flicker, slow/backlogged backward frame-stepping, audio blips during stepping — see `PHASES.md` Phase 1) before deciding the pattern itself wasn't worth continuing to fight.

### Approach 3: hand-rolled `ffmpeg-next` decoder thread — dropped 2026-09-19, same day

Wrote a persistent decode thread directly via `ffmpeg-next` (libavcodec/libavformat bindings), decoding synchronously so there was no async command queue to guess about, rendering to an egui texture instead of mpv's native child window. This actually worked correctly (verified: correct direction/cadence for frame stepping, working precise-seek-via-keyframe technique, a real `is_seeking`-style backlog fix) — but **reimplementing a video player's decode pacing, A/V sync, hardware-decode integration, and seek strategy by hand is a lot of surface area to get right**, and after several rounds of real regressions (black screen on load, wrong-assumption resolution capping, a hard freeze on seek when NVDEC was wired in via raw FFI) the user called it: "make a regular video player" rather than keep debugging a from-scratch one. `ffmpeg-next` was removed as a dependency; the vcpkg FFmpeg build from this approach isn't needed either, though it's harmless left installed.

### Approach 4 (history, replaced by Approach 5 in Phase 15): GStreamer `playbin` — landed 2026-09-19

Chosen specifically because it's a mature, safe-Rust-API alternative that still owns decode/sync/seek as a unit (same category of win as mpv) but isn't mpv's async command-string interface and isn't a from-scratch reimplementation. `gstreamer-rs` gives proper typed Rust bindings (`Result`-returning calls, no guessing) over the same class of mature C pipeline machinery. Landed cleanly: build + link worked first try once vcpkg's GStreamer was up, `playbin` + `appsink` handles the whole play/pause/seek/step/mute/poll surface with far less code than either prior approach, and — after the low-FPS/D3D11 fix described below — performs excellently.

## The ffmpeg-next export path (2026-09-27) — why this doesn't repeat Approach 3's mistake

`do_cut`'s final trim+encode (`src/export.rs`) was re-pointed from spawning `ffmpeg` to driving `ffmpeg-next` in-process. This reintroduces the same crate that Approach 3 above dropped for *playback decode* — worth being explicit about why the reasoning doesn't carry over unchanged:

- **No real-time pressure.** Approach 3 failed because a video *player* has to get decode pacing, A/V sync, and interactive seek latency right, live, with a user watching. Export is a one-shot batch job: read start to finish, no pacing/backpressure to get subtly wrong, no interactive seek-cancellation races.
- **NVENC here is not the same hwaccel surface that froze on seek.** Approach 3's freeze was in *decode* hwaccel (NVDEC) wired via raw `AVHWDeviceContext`/`hw_frames_ctx` FFI — genuinely fiddly, zero-copy GPU-surface plumbing. FFmpeg's NVENC *encoders* (`h264_nvenc`/`hevc_nvenc`) accept plain software frames (yuv420p/nv12) directly and manage the CUDA device internally — no `hw_frames_ctx`/`AVHWDeviceContext` FFI needed at all for this app's use of it. Confirmed the installed vcpkg FFmpeg build has NVENC compiled in (`avcodec-63.dll` exports the NvEncodeAPI symbols), and it worked correctly in verification with no FFI of any kind on the export side.
- **Filter graphs are built from the same filter-spec strings this app already had** (`CropRect::to_vf()`'s `crop=w:h:x:y`, `setpts=...*PTS`, `probe::atempo_chain()`'s `atempo=...` chain, `asetrate=...,aresample=...`) fed to `ffmpeg-next`'s `filter::Graph::parse()`, which wraps the same libavfilter graph-string parser the CLI's `-vf`/`-af` use — no hand-rolled filter logic, just the existing strings routed through a different entry point.

**Real bugs found and fixed during verification** (a throwaway `src/bin/export_test.rs`, same written/run/deleted convention as `gif_test.rs`/`probe_test.rs` — see Phase 9 in `PHASES.md` for the full list) — the "no real-time pressure" argument above is about *why this was worth attempting*, not a claim that hand-rolling an encode pipeline against a C FFI crate is risk-free. It wasn't:

1. **Segfault**, reproducible as soon as a real audio filter (`atempo`) was in the chain. Root cause: `ffmpeg-next` 9.0.0's `abuffersink.set_channel_layout()` hits a broken/mismatched `channel_layouts` AVOption against this FFmpeg 9.0.1 build ("Tried to set option 'channel_layouts' of type (null) from value of type \<channel_layout\>, this is not supported") — almost certainly a version mismatch between the crate's assumed libavfilter option shape and FFmpeg 9's newer `AVChannelLayout`-based one. Fixed by not calling the struct-based `set_sample_format`/`set_channel_layout`/`set_sample_rate` setters on the abuffersink at all — the needed conversion is instead applied as an explicit trailing `aformat=sample_fmts=...:sample_rates=...:channel_layouts=...` filter stage in the same text-parsed graph string as everything else, sidestepping the broken setter entirely.
2. **AAC encoder errors** ("frame_size (1024) was not respected for a non-last frame" / "nb_samples (N) > frame_size (1024)"). Fixed-frame-size codecs need exactly `frame_size` samples per `send_frame` call (except the last, which may be shorter) — `ffmpeg.c`'s own CLI encode loop buffers/re-chunks samples across frame boundaries internally to guarantee this; nothing in this hand-rolled pipeline did. Fixed with an `asetnsamples=n=<frame_size>:p=0` filter stage (skipped when `frame_size()` is 0, i.e. a variable-frame-size codec like Opus).
3. **`libx264`/`libx265`/`libvpx`/`libaom`/`libopus`/`libvorbis` all unregistered** in the linked FFmpeg build — it turns out the vcpkg FFmpeg *library* build (`ffmpeg-sys-next`, in-process) is a *different build* from the `ffmpeg`/`ffprobe` *binaries* on `PATH` (used by `proxy.rs`/`thumbs.rs`/`gif.rs`), and only had `avcodec/avdevice/avfilter/avformat/nvcodec/swresample/swscale` — no external codec libs at all. NVENC worked regardless (an internal FFmpeg encoder wrapper, not an external lib), but CPU-fallback (any source when NVENC isn't available, plus vp8/vp9/av1/prores sources always) would have failed outright. Fixed by rebuilding the vcpkg `ffmpeg` port with `x264,x265,vpx,aom,opus,vorbis,gpl` added (see the install command above) — a real, deliberate environment change, not a code workaround (confirmed with the user before running it, since it's slow and also forces a GStreamer rebuild against the updated FFmpeg libs).
4. **Wrong container duration on a real WebM/Opus source** (a 2s cut came out reporting ~96s). Root cause: `pkt.rescale_ts(src_tb, dst_tb)` was using the *input stream's* time_base as the source, but `receive_packet()` actually hands back packet timestamps in the *encoder's own configured* time_base — for video these were set equal on purpose (`enc_ctx.set_time_base(stream.time_base())`), but audio's encoder time_base is `(1, sample_rate)`, which only coincides with the input stream's own time_base by MP4 convention (WebM/Matroska commonly uses `1/1000` instead), silently mis-scaling every audio packet's pts by roughly `sample_rate/1000`. Fixed by rescaling from `encoder.time_base()` instead of the input stream's, in both the video and audio packet-draining paths (video was already correct by the coincidence above, but no longer depends on it).
5. A related, smaller version of the same class of bug: the audio filter graph's `abuffer` source declared `time_base=decoder.time_base()` (codec-internal, `1/sample_rate`) while the frames pushed into it actually carried `pts` values rebased using the *stream's* time_base — again coincident for MP4, diverging for WebM, and the proximate cause of `libopus` logging "Queue input is backward in time" on every single frame of the WebM-source test before the fix.

All five were caught by testing against real files (`sample.mp4`, `sample_60fps.mp4`, and a generated WebM/VP9/Opus source) covering NVENC, CPU fallback, crop, both speed/pitch modes, and a real (not source-codec-mismatched) WebM round-trip — not by reasoning about the code in the abstract. Output correctness (container duration, stream count/codec, frame count) was checked with `ffprobe` after every fix, not just "did it exit 0."

### Phase 10 (same day, 2026-09-27): probe/proxy/thumbs/gif — the rest of the CLI surface

With Phase 9's approach proven out and its bug-avoidance patterns known (the four numbered fixes above), the remaining `ffmpeg`/`ffprobe` CLI call sites were ported the same way — `probe::probe_video` (via `format::input` + stream inspection instead of parsing `ffprobe`'s JSON), `probe::nvenc_available` (via `ffmpeg_next::encoder::find_by_name("h264_nvenc")` instead of grepping `ffmpeg -encoders`' stdout), `proxy::spawn_proxy`'s short-GOP transcode, `thumbs::spawn_thumbs`'s per-timestamp frame grabs (`software::scaling::Context`/swscale directly, not a filter graph — a plain resize+format-convert has no need for the text-graph machinery), and `gif.rs`'s frame extraction (decode + the same crop/setpts/scale/fps filter-graph shape `export.rs`'s video pipe uses, plus a trailing `format=rgba` stage — same "explicit filter stage instead of a struct-based sink setter" pattern as `aformat`, since gifski needs packed RGBA8 — feeding the *existing* `gifski::Collector`/`Writer` thread pair unchanged).

Applying Phase 9's patterns proactively (the `aformat`/`asetnsamples` fixes in `proxy.rs`'s audio pipeline, `encoder.time_base()` for `rescale_ts`, `stream.time_base()` for filter-graph `time_base=` args) meant **none of Phase 9's four bugs recurred** — verified specifically by re-running `proxy.rs`'s transcode against the same generated WebM/VP9/Opus source that had exposed bug 4/5 in `export.rs`, which came back clean (correct duration, no "backward in time" spam). One new thing worth noting, not a bug: `nvenc_available()` now checks the *linked* FFmpeg library's registered encoders directly rather than shelling out to check the *`PATH` binary's* — these could in principle disagree (they're different builds, per bug 3 above), but checking the one that's actually used for NVENC/CPU selection in every caller (`export.rs`, `proxy.rs`) is more correct than checking the other one ever was.

`probe::probe_video`'s in-process port also let `codec::Parameters` (from `stream.parameters()`) not expose width/height directly in this crate version — worked around by opening a decoder just to read `.width()`/`.height()` (no frames actually decoded, same one-time-cost pattern `export.rs`'s pipes already use).

With this phase, **`ffmpeg`/`ffprobe` on `PATH` is no longer a runtime dependency at all** — every video I/O path in the app goes through the vcpkg-linked FFmpeg libraries in-process. `probe.rs`'s `ffprobe()` JSON-parsing function is gone, and with it `serde_json` (Cargo.toml) and `util::parse_fps` (only ever used to parse `ffprobe`'s `"num/den"` string) — both now genuinely dead, removed. `rodio` remains in `Cargo.toml` unused (vestigial from the pre-GStreamer, pre-Approach-3 audio-player era — see `player.rs`'s doc comment) but wasn't touched; it predates this work and isn't a consequence of it.

## AV1 export speed (2026-10-12)

`libaom-av1` at its defaults (`cpu-used=1`, 1 thread) encodes 1080p at ~1 fps — a 4.5 s cut of an AV1 source took 2m36s. Alternatives ruled out: `av1_nvenc` (needs RTX 40-series; this machine is a 3050) and `libsvtav1` (not in the vcpkg FFmpeg build; would need another ~28 min rebuild). Decision: keep `libaom-av1` but set `cpu-used=8`, `row-mt=1` and `threads=<cores>` (`av1_opts` in `export.rs`); same treatment for `libvpx-vp9`, which has the same slow single-threaded defaults. Revisit `libsvtav1` if this is still too slow.

## Normalize codecs (2026-10-13)

Until now a cut kept the source's video codec family (AV1 -> libaom, HEVC -> x265 ...), which is slow for AV1/VP9 and yields files many players/editors/chat apps can't open. `ExportOpts.normalize` (default **on**) instead always outputs **H.264 (yuv420p) + AAC in `.mp4`**; the output extension becomes `.mp4` regardless of the source's. When the source isn't already H.264 its bitrate isn't carried over (codec efficiency differs, AV1 -> H.264 at the same bitrate looks worse), so the encoder runs in its quality mode (NVENC `cq=18` / x264 `crf=18`) unless the user sets a bitrate. Unchecked = the old behavior. The export UI moved from a small popup to a centered "Export settings" window (larger text, plain-language labels) so these options are readable.

## The low-FPS investigation (2026-09-19, GStreamer/egui era; history) — read this before touching playback perf again

After landing GStreamer, playback measured a hard ~8.5-9fps ceiling (should be 30fps for the test source). Investigation, in order:

1. **Hypothesis: our polling/appsink integration.** Ruled out — added detailed `trace!`/`debug!` timing to `Player::poll()`/`sample_to_frame` (see `src/player.rs`; kept in the tree, gated behind `RUST_LOG=trace` so normal runs aren't spammed). `appsink.try_pull_sample` and the RGB row-copy were consistently sub-2ms.
2. **Hypothesis: software decode / no hardware accel.** Tested directly with `gst-launch-1.0 filesrc ! decodebin ! fakesink` (`sync=false`, i.e. max throughput, no real-time pacing) — **655fps**. Decode was never the bottleneck.
3. **Hypothesis: `videoconvert` (colorspace conversion).** Same test with `videoconvert` added before the sink: **8.85fps** — a 74x drop, isolated to this one element. Root cause: this vcpkg GStreamer build has **ORC disabled** (`Dependency orc-0.4 skipped: feature orc disabled` in the vcpkg build log) — ORC is GStreamer's SIMD codegen library; without it, `videoconvert` and friends fall back to slow scalar reference C. **Fixed properly afterward** via the `vcpkg-overlay/gstreamer` overlay port (see "Tech stack" above) — `videoconvert` alone now measures ~175fps, no longer the CPU-fallback liability it was when step 4 below was written.
4. **Fix found: GPU colorspace conversion instead.** `gst-plugins-bad`'s `gstd3d11.dll` (already built, not gated behind the broken `nvcodec` feature) provides `d3d11convert`/`d3d11colorconvert`. Swapped the video-sink bin from `videoconvert ! appsink` to `d3d11upload ! d3d11convert ! video/x-raw(memory:D3D11Memory),format=RGB ! d3d11download ! appsink` (falls back to plain `videoconvert` if D3D11 is unavailable — see `Player::new` in `src/player.rs`). Re-tested via `gst-launch`: **~640fps**. Bonus: this also revealed decodebin was *already* auto-selecting `d3d11h264dec` (hardware decode) for the isolated decode-only test in step 2 — that's why 655fps was plausible for software-looking numbers; it wasn't software.
5. **Still ~9fps in the actual app despite the isolated pipeline being ~640fps.** Re-added the D3D11 sink to `player.rs`, re-tested in-app: still slow. More `trace!` instrumentation pinned it exactly: `egui::ColorImage::from_rgb` (a simple `chunks_exact(3).map(...).collect()` over ~2.5M pixels) was taking **~96-100ms/frame**. Everything else (GStreamer pull, row-copy, `tex.set`) was sub-5ms combined.
6. **Actual root cause: we were testing debug builds.** `cargo build --release` dropped `ColorImage::from_rgb` from ~96ms to **~1.7ms**, and measured playback hit a steady **30.0fps**. The D3D11 GPU-convert fix (step 4) is still correct and worth keeping — it removed a genuine 74x CPU bottleneck that would otherwise still cap release-build performance — but the dramatic "9fps in the app" symptom specifically was a debug-vs-release artifact layered on top of it. **Always test playback perf with `cargo build --release` / `cargo run --release`** — a debug build will look broken for this per-frame pixel-copy workload no matter how good the underlying pipeline is.

Consequence for crop UI: rendering frames as an egui texture (rather than mpv's native child window) means the crop rubber-band can be drawn directly over the video texture in egui — no separate native overlay window needed. Simplifies Phase 3 versus the original libmpv-era plan.

## The scrub proxy (2026-09-19) — why seeking needed more than gating

Once playback itself was fast (steady 30/60fps, per above), the remaining complaint was seeking: 500ms+ per seek, and held frame-stepping/timeline-dragging looking completely frozen. Two separate problems, found by testing against `sample_60fps.mp4` (1920x1080@60fps, chosen specifically because it has a much longer GOP than the original test file):

1. **The GOP is long.** `ffprobe`'s packet flags showed keyframes roughly every 4.2s / 250 frames on this source. `SeekFlags::ACCURATE` always decodes forward from the keyframe before the target to land exactly on it — so a seek's cost is bounded by GOP length, not by decode/convert speed (which were already fast per the low-FPS investigation). No amount of pipeline optimization fixes this; it's inherent to the encoding.
2. **Rapid requests thrash each other.** Holding a frame-step button, or dragging the timeline, issues a new seek far faster than even a *fast* (`SeekFlags::KEY_UNIT`, keyframe-snap) seek can complete — each new `FLUSH` seek interrupts the previous one before it lands, so on a fast drag nothing ever actually completes (measured: 11+ seeks/sec during one drag, only 1 ever finished). Gating repeats on `Player::is_seeking()` (a flag set on `seek()`, cleared the next time `poll()` actually receives a frame) fixed the thrashing, but the user's read on this was correct: **gating just stops the cost from compounding, it doesn't remove it.**

The real fix, and what regular video editors (Premiere, Resolve, etc.) actually do: transcode a **short-GOP scrub proxy** in the background and play that instead of the original for everything except final export. `proxy.rs`'s `spawn_proxy()` kicks this off on load (`gop=8`/`keyint_min=8`/`sc_threshold=0`, NVENC first with a libx264 `ultrafast` fallback — as of Phase 10, an in-process `ffmpeg-next` transcode, not a spawned `ffmpeg` process, see "The ffmpeg-next export path"); `app.rs`'s `update()` swaps `Player` over to it once ready, preserving position/play state. With a keyframe every 8 frames instead of every 250, an *exact* (`ACCURATE`) seek is cheap enough that there's no reason to trade accuracy for speed at all — **`seek_fast`/`KEY_UNIT` was removed entirely** per explicit direction ("do not use fast seek at all"); every seek in the app is now frame-exact.

Two more bugs found and fixed in the same pass, both root-caused by testing against real interaction rather than synthetic scripted input:

- **Frame 0 never rendered on load**, and the picture looked frozen after *any* seek while paused (which is most of scrubbing/stepping): `appsink` delivers a frame two different ways depending on pipeline state — a **preroll** buffer while `PAUSED` (initial load, and every seek issued while paused), vs a regular **sample** while `PLAYING`. `Player::poll()` only ever called `try_pull_sample()`, which never catches preroll buffers — so essentially all paused-state frames were silently dropped. Fixed by trying `try_pull_preroll()` first, falling back to `try_pull_sample()`.
- **Seeking right after the proxy swap failed** ("Failed to seek"): a freshly-constructed `Player`'s pipeline hasn't finished prerolling by the time `set_state(Paused)` returns (it's an async state change). Fixed by blocking on `pipeline.state(timeout)` in `Player::new()` until the state change actually completes before returning.

Proxy transcode time is proportional to source length/resolution (measured: ~10s for a 1.5min 1080p60 source, ~29s for a ~5min 2340x1080 source, both via NVENC) — noticeable but not blocking, since playback works on the original file the whole time.

## Proxy caching and cleanup (2026-09-19)

Two follow-on fixes to the scrub proxy (`proxy.rs`), motivated by this being a crash-prone dev machine (see `CLAUDE.md`'s "Session saves" rule) and by re-opening the same video across sessions being a common workflow:

- **Content-hash naming for reuse.** Proxies were originally named `cutv_proxy_<pid>.mp4` — unique per process, so every launch re-transcoded even for a video just played a minute ago. Renamed to `cutv_proxy_<video_cache_key>.mp4`, where `video_cache_key` hashes the file's length plus up to 1MiB sampled from each end (not a full-file hash — bounded I/O regardless of source size, since this only needs to be a good-enough cache key, not cryptographic). `spawn_proxy` checks for an existing file at that path before transcoding and reuses it as-is if found — same content under a different filename/path also hits the cache. Transcodes write to a `.mp4.tmp` sibling and `rename()` into place only on success, so a half-written proxy from an interrupted/crashed transcode is never mistaken for a complete one on a later run (`format::output_as(path, "mp4")` forces the mp4 muxer explicitly, same reason the CLI-era command needed an explicit `-f mp4` — the `.tmp` extension defeats extension-based container-format guessing either way).
- **Exit-time sweep instead of per-switch deletion.** `load_video()` no longer deletes the previous video's proxy when switching to a new one — it's left on disk so switching back to it later (same session, or a future launch, or after a crash) hits the cache above. Instead, `proxy::cleanup_all_proxies()` scans the system temp dir for every `cutv_proxy_*` file (this session's and any leftover from earlier/crashed ones) and deletes them, called once from `CutvApp`'s `Drop` on normal app exit. A crash skips `Drop` same as always — its proxy stays behind, gets reused if the same video is reopened, and is eventually swept by the next clean exit.

## Release & update plan (2026-10-06)

Mirrors nyaa-stream's flow, minus Tauri:
- **Version:** lives only in `Cargo.toml`. The exe reads it via `CARGO_PKG_VERSION` (title bar, updater, winres file version); the installer gets `/DAppVersion` from the release script.
- **Release:** `npm run bump -- patch|minor|major` commits and tags, then `npm run release -- --notes-file notes.md` builds the exe and Inno installer, signs it, and publishes `cutv-setup-X.Y.Z.exe`, `.sig` and `latest.json` as a GitHub release on `sb-gravity100/cutv_rust`. The repo must be **public** so the app can fetch releases without logging in. The script runs locally, with no CI: a GStreamer vcpkg build on Actions isn't worth it.
- **Signing:** plain Ed25519 (node `crypto` signs, `ed25519-dalek` verifies). The private key is `~/.cutv/update-signing.pem` and must never be committed; back it up, because without it no future update can be shipped to installed copies. The public key is embedded in `src/updater.rs`.
- **Update:** per-user install, so there's no UAC prompt. The app downloads and verifies in the background, the user clicks the status-bar button, the installer runs `/VERYSILENT`, and the app relaunches on the same video.
- ~~Known gap: the installer only ships the exe.~~ Fixed in 19a (2026-12-21): `release.mjs` walks the exe's PE imports through vcpkg's `bin` dir (plus the app-local VC++ runtime from System32) into `target/installer/runtime`, and `cutv.iss` installs those DLLs next to the exe. Only building from source still needs vcpkg's `bin` on `PATH`.

## Migration to GPUI + ffmpeg-next playback (Phase 15, target v0.2.0, 2026-12-20)

SB's decision: move the UI from `eframe`/`egui` to Zed's **GPUI** (`gpui` crate on crates.io) and drop GStreamer entirely.

- **UI:** `main.rs`/`app.rs`/`crop.rs` are rewritten as GPUI views (`Render` impls, `div()` layout, `canvas()` for the timeline and crop overlay). Video frames go in as a `gpui::RenderImage` (BGRA) that is rebuilt per decoded frame. GPUI has no video widget, so this per-frame image upload *is* the video surface. Perf has to be checked against the egui texture path (see the low-FPS investigation).
- **Playback:** Approach 5 revives Approach 3 (hand-rolled `ffmpeg-next` decoder) on purpose. This is a known re-try, not an accident. What is different now: (1) the scrub proxy (gop=8) makes frame-exact seeks cheap, and that was the hardest part of Approach 3; (2) `ffmpeg-next` is already proven in-process here (export/proxy/thumbs/gif). Design: one decode thread that owns demuxer + decoders and takes commands over a channel (`Play/Pause/Seek/Step/Speed/Mute`). Each command carries a generation counter, so `is_seeking()` is exact (it is true until a frame for the latest seek generation is out). Video is converted to BGRA by swscale. Audio is resampled to f32 and played by `cpal`; the audio clock is the master clock and video frames are shown against it. Speed: `atempo` (keep pitch) or `asetrate` in a libavfilter graph, as export already does. The public API stays the same as GStreamer's `Player` so the UI port does not depend on it.
- **Decoupling:** background modules (`proxy`, `thumbs`, `gif`, `updater`, export threads) take a `Waker = Arc<dyn Fn() + Send + Sync>` instead of `egui::Context`.
- **Removed:** `gstreamer*` crates, `eframe`/`egui`, `rodio` (replaced by `cpal`), the vcpkg GStreamer overlay, the `GST_PLUGIN_PATH` env requirement. `src/bin/mpv_spike.rs` stays.
- **Risk:** Approach 3 failed on A/V sync, pacing, and seek freezes. If the decoder regresses the same way, fall back to keeping GStreamer behind the same `Player` API. The UI port is independent of that choice.

## UI layout v2: side panel (Phase 16, target v0.3.0)

The single-column egui-era layout with popups is replaced by a two-column GPUI layout: video + timeline + transport on the left, a fixed right panel with Trim / Speed / Crop / Export sections and the CUT/GIF buttons. Every setting is visible without opening a popup. Settings persist in `%APPDATA%\cutv\settings.json` (new `settings.rs`). See PHASES.md Phase 16 for the QoL list.

## Scrub and high-speed playback perf (Phase 17, v0.3.1, 2026-12-20)

Measured headless with `cargo run --release --example player_check -- sample.mp4 [--proxy] --bench` (sample.mp4: 2340x1080, 30 fps, 296 s). Drag = one seek per 16 ms tick, gated on `is_seeking()` like app.rs.

| | before (full-res proxy) | after (1280x590 proxy) | original file before → after |
|---|---|---|---|
| random paused seek p50 / max | 39 / 76 ms | 13 / 16 ms | 329 / 887 → 110 / 218 ms |
| drag: landed seeks/s | 20 | 59 (every tick) | 1.7 → 7.7 |
| +1 frame step mean | 30 ms | 10.5 ms | 648 → 174 ms |
| 2x presented fps | 21 | 59 | 35 → 57 |
| 4x presented fps / media advance in 3 s | 1.0 / 5.9 s (want 12) | 55 / 12.0 s | 1.7 / 9.8 → 42 / 12.0 |
| 8x presented fps / advance | 1.3 / 7.0 s (want 24) | 52 / 23.9 s | 1.7 / 9.0 → 42 / 16.5 |

Causes and fixes:
- **libavcodec decoded on one thread** (its default). `player.rs` and `proxy.rs` now enable frame threading (auto count).
- **Full-res proxy.** The proxy is preview only (export reads the source), so `proxy.rs` scales it to fit 1280x720 (`proxy_dims`). The cache name is now `cutv_proxy_v2_<key>.mp4` (`PROXY_FORMAT_VERSION`) so old full-res proxies are not reused; `cleanup_all_proxies` still sweeps them (`cutv_proxy_*`).
- **Full-res BGRA conversion** of the source before the proxy is ready: swscale now outputs at most 1920x1080 (`PREVIEW_MAX_*`).
- **A 10 MB clone of every frame** into `d.last` during playback; now only during seeks.
- **The 4x collapse:** with the audio clock starving, the fill loop decoded up to 64 full-res frames (`VQ_HARD_CAP`) before presenting once. The fill pass is now time-boxed (`FILL_BUDGET` 12 ms), frames the clock has passed are not converted (one is still converted every `LATE_CONVERT_EVERY` 50 ms so the picture moves), passed frames are dropped from the queue during the fill, and `skip_loop_filter` is on while playing at >= 2x and behind. Publishing to the UI is capped at ~60/s (`MIN_PUBLISH_GAP`) so the app doesn't build RenderImages it cannot show.
### Proxy build and thumbnail strip (17e/17f, 2026-12-21)

Measured with `cargo run --release --example proxy_bench -- <file>` (per-stage wall time from `proxy::ProxyTimings`; NVENC on an RTX 3050, 12 logical cores).

| sample.mp4 (2340x1080, 296 s, 8886 frames) | before | after |
|---|---|---|
| proxy total | 20.5 s (434 fps) | 11.7–12.1 s (~740 fps) |
| — video scale (on demux thread) | 11.1 s | ~0.05 s (off-thread) |
| — audio | 5.3 s (AAC re-encode) | 0.015 s (copy) |
| thumbnail strip (24) | 11.8 s, first after 0.62 s | 0.08–0.10 s, first after 0.04 s |
| sample_60fps.mp4 (1080p60, 88 s) thumbs | 22.2 s | 0.18–0.23 s |
| sample_60fps.mp4 proxy | not measured | 8.8 s |

What changed:
- **Scaling** runs on a pool of swscale workers (`ScalePool`, half the cores, clamped 2–6), frames re-ordered by sequence number, at most 32 in flight.
- **Encoding** runs on its own thread (`EncThread`); packets return to the demux thread, which owns the muxer.
- **Audio** is stream-copied when the source is AAC or MP3 (re-encode only for other codecs). Cache name is now `cutv_proxy_v3_<key>.mp4`.
- **Thumbs:** 6 workers, each with its own demuxer and decoder, pull slots from a shared counter. Each seeks to the keyframe nearest its slot centre (within ± half a slot, else the one before), feeds only that keyframe packet, then drains with `send_eof` (B-frame reorder delay otherwise held the frame until most of the next GOP was read). `skip_frame=nonkey`. Each thumb is pushed and the UI woken as it lands; app.rs already drew them by `t`, so it needed no change.

Tried and rejected (ffmpeg CLI on the same file): CPU decode alone is 7.1 s; `-hwaccel d3d11va` 14.9 s; `h264_cuvid -resize` 13.5 s; `-hwaccel cuda` fails to initialise on this stream; `skip_loop_filter` no gain; `SWS_FAST_BILINEAR` no gain once scaling was off-thread. The build is now CPU decode-bound (CLI full pipeline is 12.1 s too), so the 3x target is not met. Next lever if still too slow: build in time-ordered chunks so the start becomes scrubbable first (not done).

- **Not done:** "show nearest keyframe first, then refine" for scrubs. With the proxy at 13 ms per exact seek, the drag already lands a seek every 16 ms tick, so it was not needed. The app-side `RenderImage` + `drop_image` per frame was not measured (headless bench); frames are now ≤1280x590 from the proxy, ~3 MB instead of ~10 MB.

## Instant filmstrip scrub, zoom UX, layout, preferences (Phase 18a/b/f-i, 2026-12-21)

- **Filmstrip (18a, `src/filmstrip.rs`).** 3 worker threads keep 320 px wide BGRA frames (source aspect) at a spacing of `max(duration / (cap / frame_bytes), 8 / fps)`; cap is the Preferences filmstrip memory (default 256 MB). Pass 0 decodes source keyframes only; pass 1 starts when the proxy is ready and refines every slot from it. Slots nearest the focus (hover, else playhead) fill first. The seek aims just short of the slot end (`t + 0.95 * half`) because mov lands on the keyframe at or before the target; aiming at the slot centre left ~30 % of slots empty.
- **Drag behaviour.** `apply_timeline_drag` shows the nearest cached frame (one BGRA copy + one `RenderImage`, no decode) and issues no seek; `tick` issues one exact `Player::seek` once the pointer rests for 80 ms (`SCRUB_SETTLE`), and mouse-up always seeks exactly. The cached frame stays on screen until a frame of the latest seek arrives. With no cached frame near, the old `is_seeking()`-gated seek path runs. Replaced images go to `stale_imgs` and are freed with `cx.drop_image` next tick, so at most two filmstrip images (scrub + hover) are on the GPU.
- **Measured** (`cargo run --release --example filmstrip_bench -- sample.mp4 <proxy>`; sample.mp4 = 296 s, 2340x1080, 30 fps, sparse source GOP): first cached frame after 29-49 ms; source pass 36/1111 slots (only 36 keyframes in the source) in 3.4-6.1 s; proxy refine 1081/1111 slots in 2.9 s, 195.7 MB at 320x148; drag lookup + copy avg 18 us, worst 1.6 ms over 2000 positions; max distance pointer to shown frame 0.26 s. Before 18a a drag frame needed an exact proxy seek (Phase 17 numbers above).
- **Zoom UX (18b).** Minus / log slider / plus / Fit (Z) / IN-OUT (Shift+Z) next to the current timecode; a 14 px minimap above the timeline shows the full duration, IN-OUT, playhead, hover and the visible window as a draggable box. Ctrl+wheel unchanged.
- **18f.** I / O use `hover_t` (timeline or minimap) when set, else the playhead.
- **18g.** The hover card uses the filmstrip frame when it is closer in time than the nearest strip thumbnail.
- **18h.** Left column: controls, video, timecodes + zoom, minimap, timeline. Status bar removed; status text shows in the video overlay bar and fades after 4 s (8 s and red for messages containing error/fail/cannot). Update button: top-right of the video. Export progress bar unchanged at the bottom.
- **18i.** Preferences modal (gear after Open): proxy on/off, proxy height 540/720/1080 (`proxy::set_max_height`, name `cutv_proxy_v3_<h>p_<key>.mp4`), clear proxy cache, filmstrip memory, hardware decode (stored only until 18d), output folder + template (moved from the side panel), open folder after export, update check, remember speed/volume, confirm quit, recent count + clear.

## Long files and 4K sources (Phase 18c/18d/18e, 2026-12-21)

Generated clips (ffmpeg `testsrc2` + sine, NVENC, GOP 250): 2 h 1080p30 H.264 at 2 Mb/s, 2 min 4K30 H.264 and 2 min 4K30 HEVC at 40 Mb/s. Measured with `proxy_bench` and `player_check` (RTX 3050, 12 threads). Clips deleted afterwards.

**18c segmented proxy.** The proxy is written as segment files `cutv_proxy_v4_<h>p_<key>_a<attempt>_sNNNN.mp4`: segment 0 ends at the first proxy keyframe at or after 10 s, later ones every 60 s (one encoder, GOP 8, no B-frames, cut at keyframes; each segment's timestamps start at 0 and its source start is kept in `ProxyState`). A finished build writes `cutv_proxy_v4_<h>p_<key>.txt` (start, end, file per segment + `done`) and is reused from that; a partial build is rebuilt. `Player::with_proxy` opens the source and switches input per seek: inside a built segment it reads that segment, elsewhere the source; playback crossing a segment end continues in the next segment, or on the source (seek + drop frames before the boundary) if it is not built yet. app.rs swaps to `with_proxy` when the first segment lands; filmstrip pass 1 refines only slots whose segment is built. Cleanup still sweeps `cutv_proxy_*`.

| 2 h 1080p H.264 | before (single file) | after (segments) |
|---|---|---|
| first scrubbable proxy | 522 s (whole file) | 0.69–0.72 s (segment 0) |
| total proxy build | 522 s (414 fps) | 316 s (683 fps), 121 segments |
| seek on source before proxy, p50 / max | 117 / 190 ms | same path (source) |
| drag on source | 9.0 landed seeks/s | same |
| thumbnail strip (24) | 0.16 s | 0.17 s (lazy grabs stay fast; no change needed) |

Segment sanity (`player_check --seg` / `--proxy`): seeks to 1.0, 5.033, 9.9 land on exact frames in segment 0 (1280x720), 10.5 and 6480 on the source (1920x1080) while unbuilt; on a finished 4K proxy, seeks into segments 1/2 and ±1/+5 steps land exactly on the frame grid (60.0333, 60.0667, ...), and play from 8 s across the 10 s boundary advances 4.0 s in 4 s.

**18d hardware decode.** `proxy::open_video_decoder` tries FFmpeg's `hevc_cuvid`/`av1_cuvid`/`vp9_cuvid`/`h264_cuvid` with the `resize` option (GPU-side scaling to the proxy size, or to the 1920x1080 preview cap for live playback); frames arrive as NV12 in system memory, so no hw_frames_ctx FFI (the Approach 3 freeze) is involved. Init failure falls back to the threaded CPU decoder; a failed proxy attempt retries CPU decode + NVENC, then libx264. Preferences `hw_decode`: Auto = HEVC/AV1/VP9 only, On = every cuvid codec, Off = CPU.

| 4K source | CPU decode | NVDEC (cuvid resize) |
|---|---|---|
| HEVC proxy build | 19.9 s (181 fps; old build 20.3 s) | 10.2 s (353 fps), first segment 1.1 s |
| HEVC source random seek mean / p50 | 714 / 720 ms (old build 979 / 920) | 367 / 376 ms |
| HEVC source +1 step | 457 ms | 215 ms |
| HEVC source 4x / 8x advance in 3 s | 12.0 / 6.2 s | 8.8 / 9.3 s |
| H.264 proxy build | 20.6 s (old build 32.8 s) | 20.5 s — no gain |
| H.264 source random seek mean | 789 ms | 742 ms |
| H.264 source 4x advance in 3 s | 11.9 s | 8.6 s — worse |

H.264 therefore stays on the CPU in Auto at every size (1080p: 17e, cuvid ~2x slower). On the finished 4K HEVC proxy: random seek 27 ms mean, drag 54.7 landed seeks/s, step 13 ms, 4x/8x advance 12.0/23.9 s.

## Size estimates (Phase 17d)

Shown under the CUT and GIF buttons together, recomputed every render (IN/OUT, crop, speed, export/GIF settings).
- **Video:** custom bitrate if set; else the bitrate `export.rs` targets (the source video stream bitrate, used when the source is H.264 or normalize is off); else (normalize of a non-H.264 source, CRF/CQ 18) `0.12 bpp` at 1080p, scaled by pixels^0.85, × output fps; else the file's average rate × area. Plus source audio bitrate (192k if unknown). Not yet compared against real exports.
- **GIF:** `GifOpts::estimate_bytes` = w·h·frames·bpp(q), bpp = 0.02 + 0.36·q^1.5 (q = quality/100) × (295200/px)^0.1. Calibrated with `examples/gif_calib.rs` on sample.mp4, 4 s clips: at 30 s real sizes were 9677 KB (800 px/20 fps/q90), 2450 KB (480/15/q70), 885 KB (480/15/q30), estimate/real 0.62-0.78; at 150 s 5171 / 1036 / 378 KB, estimate/real 1.45-1.54. Content (motion/noise) moves the real size ~2x, so the estimate sits in the middle. Fast mode measured within 2-6% of normal size and is not modelled.

## Features to add (all approved, in priority order)

1. ~~**Cut progress bar**~~ — done, see `PHASES.md` Phase 2.
2. ~~**Crop tool**~~ — done, see `PHASES.md` Phase 3. `crop.rs`; applies to `do_cut` and (as of Phase 4) `do_gif`.
3. ~~**GIF export**~~ — done, see `PHASES.md` Phase 4. Built on the `gifski` crate (https://github.com/imageoptim/gifski) instead of the originally-planned ffmpeg `palettegen`/`paletteuse` two-pass — gifski's perceptual quantizer/dithering gives noticeably better quality per byte than ffmpeg's palette filters, at the cost of pulling in a Rust dependency instead of shelling out twice.
4. ~~**NVENC/GPU encode**~~ — done, see `PHASES.md` Phase 5. `probe::nvenc_available()` (cached) + `probe::encode_args`'s NVENC branch. Note: this is about the `PATH` ffmpeg's NVENC support for the final cut export, unrelated to GStreamer's (currently broken) `nvcodec` feature.
5. ~~**Polish: icon, Open button, OS integration**~~ — done, see `PHASES.md` Phase 6. App icon (runtime + embedded `.exe` resource), `Open` file-picker button, Explorer "Cut with CUTV" context menu entry, `cutv` CLI launcher repointed at this build.
6. ~~**Variable playback/export speed**~~ — done, see `PHASES.md` Phase 8.
7. ~~**`do_cut` export via `ffmpeg-next`**~~ — done, see `PHASES.md` Phase 9 and "The ffmpeg-next export path" above.
8. ~~**probe/proxy/thumbs/gif via `ffmpeg-next`**~~ — done, see `PHASES.md` Phase 10 and "The ffmpeg-next export path"'s Phase 10 subsection above. `ffmpeg`/`ffprobe` on `PATH` is no longer a runtime dependency at all.

## Explicitly deferred

- ~~yt-dlp URL download support~~ — dropped for good by SB on 2026-12-21 (not planned in any version).

## GIF export design (`gif.rs`)

Frame *extraction* — decode + a crop/setpts/scale/fps filter chain, same shape `-vf` used to express — is in-process via `ffmpeg-next` as of Phase 10 (previously a spawned `ffmpeg` subprocess piping raw RGBA frames over stdout; see "The ffmpeg-next export path"'s Phase 10 subsection). Palette generation and GIF muxing are still `gifski`, unchanged since Phase 4:

- Decodes the IN→OUT range from the **original source** (not the scrub proxy, for quality), running each frame through a filter graph applying `crop=...` (if `self.crop_rect` is set, same string `do_cut`/`export.rs` use), then a `setpts=...*PTS` speed filter (when `speed != 1.0`), then `scale=W:H:flags=lanczos` (capped to 800px wide, aspect-preserved, never upscaled — wider than the external Python reference's `_gif_w=640` default), then `fps=20` (also higher than the reference's `_gif_fps=10` default), then a trailing `format=rgba` stage (gifski needs packed RGBA8 — an explicit filter stage rather than a struct-based buffersink pixel-format setter, same reasoning as `export.rs`'s `aformat` fix). gifski's `quality=90` matches its own recommended default.
- Two threads run concurrently, per `gifski::new()`'s documented contract (the `Collector` blocks once its queue fills until the `Writer` is actively draining it): one decodes/filters frames and calls `Collector::add_frame_rgba` directly (no subprocess/pipe in between since Phase 10); the other calls `Writer::write()` against the output `.gif` file with a `ProgressReporter` impl that updates the same `Arc<Mutex<f32>>` progress-bar pattern `do_cut` uses (reused directly — CUT and GIF export are mutually exclusive single actions, so sharing the field needed no new UI code).
- `gifski::Settings.width`/`.height` are pinned to the *exact* dimensions the filter chain already scaled to, so gifski's own internal auto-resize heuristic (which otherwise triggers based on total pixel count) never second-guesses the size.
- Verified via a throwaway `src/bin/gif_test.rs` (Phase 4) and later `src/bin/ports_test.rs` (Phase 10, both not committed) calling `gif::spawn_gif_export` directly: no-crop export, and an 800×600-crop + 2x-speed export — both produced valid `GIF89a` files at the expected dimensions.

## Module plan for remaining phases

All planned phases are complete as of 2026-09-27. yt-dlp URL support was dropped for good on 2026-12-21; Phase 19 (1.0.0 launch prep) is the current work.

## 1.0.0 launch readiness (Phase 19, 2026-12-21)

Goal: ship v1.0.0 as **"CutV: A video cutting tool tailored for every user"**. Launch prep only, no rehaul: the GPUI + ffmpeg-next architecture stays as is. "Every user" means a clean Windows 10/11 PC with any GPU (or none), no vcpkg, no terminal, and no way to read stderr. Tasks live in `PHASES.md` Phase 19.

### Current state (v0.4.1, audited 2026-12-21)

- Feature-complete for the core flow: open/drag-drop/recent, frame-exact scrub (segmented proxy + filmstrip), zoomable timeline, IN/OUT, crop, speed, cut export with overrides, GIF export, Preferences, settings persistence, signed auto-update, per-user Inno installer with context menu and PATH options.
- Release tooling exists and works (`npm run bump`, `npm run release`, Ed25519-signed `latest.json`); v0.4.1 is the latest public release. Repo is public.
- Logging: env_logger at `debug` by default, tee'd to stderr and `cutv.log` next to the exe.
- Tests: only `updater::tests::version_compare`; the `examples/*` binaries (`export_check`, `player_check`, `proxy_bench`, `filmstrip_bench`, `gif_calib`) are manual smoke/bench tools. No CI.
- Not buildable in the cloud sandbox used for this audit (Windows-only deps, rustc 1.97 < 1.100, no FFmpeg dev libs): every item below that says "verify" needs SB's PC.

### P0: blocks 1.0.0

1. **FFmpeg runtime is not shipped.** The installer carries only `cutv_rust.exe`. On a clean PC Windows refuses to start it ("avcodec-NN.dll was not found") before `main` runs, so not even `cutv.log` gets a line. Fix: `release.mjs` collects the DLLs the exe actually imports (recursive `dumpbin /dependents` walk over `C:\vcpkg\installed\x64-windows\bin`: avcodec/avformat/avfilter/avutil/swresample/swscale/avdevice/postproc plus x264, x265, vpx, aom, opus, vorbis, ogg, zlib, etc.) into a staging dir, and `cutv.iss` installs them next to the exe (the app dir is first in the DLL search order, so no PATH change). Record the installer size before/after. The README's "FFmpeg must already be on the machine" note goes away.
2. **Licensing is undefined.** No `LICENSE` file, and the shipped binary links (a) **gifski, AGPL-3.0-or-later**, and (b) an FFmpeg built with the `gpl` feature plus x264/x265 (GPL-2.0-or-later). Distributing the combined binary means the app as shipped must be under a compatible copyleft license (AGPL-3.0-or-later is the straightforward fit; GPL-3.0-or-later code may combine with AGPL code) and the release must include license texts, third-party notices and a source offer (the public repo plus the exact vcpkg port/feature line covers the FFmpeg side). Not legal advice; SB decides. Ship `LICENSE`, `THIRD_PARTY_NOTICES.md` (generated with `cargo about` or `cargo-license` + FFmpeg/codec notices), install both, and link them from an About entry.
3. **Export fails on PCs without a working NVIDIA GPU.** `probe::nvenc_available()` only checks that `h264_nvenc` is *registered*; the vcpkg build with `nvcodec` always registers it. On AMD/Intel/no-driver machines `open_as_with` fails in `export.rs`'s `VideoPipe::new` and the cut errors out with no CPU retry (`proxy.rs` already retries on CPU). Fix: probe NVENC by actually opening a tiny encoder once (cached), and in `cut_video` retry the video pipe on the CPU encoder if the NVENC open fails, logging both attempts. Same check for the `hevc_nvenc` path.
4. **Failures are silent.** With `#![windows_subsystem = "windows"]` there is no console, so: `main`'s `Err` (file not found, probe of a corrupt/non-video file) exits with nothing shown; a panic on any thread prints to a stderr nobody sees and is missing from `cutv.log` (no panic hook); poisoned mutexes then cascade (`.unwrap()` on ~60 lock sites). Fix: a `std::panic::set_hook` that writes the panic message, thread name, location and a backtrace to the log, then shows a native message box (`rfd::MessageDialog`) with the log path; startup errors go through the same dialog; worker-thread panics that the UI can survive become an error toast instead of a crash.
5. **Log file location and growth.** `cutv.log` sits next to the exe and is appended forever at `debug` level (per-frame-heavy modules make this large on long sessions). An all-users install (the installer allows the elevation dialog) puts the exe in Program Files, where the log can't be written at all. Fix (keeps SB's debug-first logging): move logs to `%LOCALAPPDATA%\cutv\logs\`, one file per session, keep the last 10 and cap each (e.g. 20 MB, then stop file logging with a final line). Session header: app version, Windows build, GPU/NVENC/NVDEC availability, FFmpeg library versions, settings path. Preferences gets "Open log folder" and "Copy diagnostics".
6. **Phone videos (verify).** Nothing in `src/` reads rotation metadata (display matrix side data). Portrait phone clips likely play and export sideways. Verify with a rotated sample; if confirmed, apply the rotation in the player's swscale path, thumbnails/filmstrip, crop coordinates and export (`transpose` filter or keep the matrix on stream copy of metadata).

### P1: should land in 1.0.0

- **Windows file metadata.** `build.rs` only sets the icon, so Explorer/Task Manager show "cutv_rust" with no product name, description or company. Set `ProductName`, `FileDescription`, `CompanyName`, `LegalCopyright`, `ProductVersion` via winres.
- **Name and exe.** Title bar/README say "CUTV", the tagline says "CutV", the binary is `cutv_rust.exe`. Pick one brand spelling. Renaming the exe to `cutv.exe` needs an installer migration (registry verbs, shortcut, `cutv.cmd`, updater relaunch path) and is optional.
- **Unsigned installer.** Every new user gets SmartScreen's "Windows protected your PC". Options: an OV/EV code-signing certificate (costs money, SB's call), or document the "More info → Run anyway" step in the README.
- **Updater edges.** `install_and_restart` builds a `cmd /C` line: a video path containing `%NAME%` gets env-expanded. An all-users install can't be updated by a `/VERYSILENT` per-user run (needs UAC) and fails silently. Fix: relaunch via a direct `CreateProcess` of the installer with args (or escape `%`), and log + toast when the installer exits non-zero. Verify the 0.4.1 → 1.0.0 update path end to end (old updater, new installer with DLLs).
- **Source-format coverage (verify each with a sample, record results here):** 10-bit HEVC with normalize off (`hevc_nvenc` uses profile `main`, likely rejects p010), VFR phone footage, MKV with several audio tracks, no-audio clips, audio-only files, MPEG-TS with a start offset, very short (<1 s) clips, non-ASCII paths, paths on a network share, files over 4 GB, IN = OUT, export to a full or read-only folder.
- **Error UX.** Opening an unsupported/corrupt file from inside the app (Open, recent, drag-drop) should show a toast and keep the current video, never close the app. Verify each entry point.
- **README refresh.** Status bar mentions are stale (removed in 18h); shortcut table is missing P, L, Backspace, Up/Down, Tab, Z/Shift+Z, ?/F1 and hover-line I/O; add screenshots or a short GIF, system requirements, troubleshooting (log folder), license, a privacy line (the update check contacts GitHub; no telemetry).
- **Repo hygiene.** `.github/copilot-instructions.md` is stale (says `cutv.py` is at the repo root, status bar, "no settings panels"): update or delete. `FILE_INDEX.md` lacks `examples/export_check.rs`. `src/bin/mpv_spike.rs` is built as a second binary by every `cargo build --release`: move it to `examples/` or behind a feature. Add `CHANGELOG.md` (from `commits.md`/release notes) with a 1.0.0 entry.
- **Size estimate check.** The cut size estimate under CUT has never been compared with real exports (PLAN "Size estimates"). Run `export_check` on 3-4 sources and record estimate vs real.

### P2: after 1.0.0 or if time allows

- **Unit tests for pure logic:** `util::fmt_tc`/`fmt_speed`, `probe::atempo_chain`, `crop.rs` geometry and hit-testing, `settings` load of missing/corrupt/partial JSON, `GifOpts::estimate_bytes`, output name templating, `updater::is_newer`. `cargo test` then runs in the release preflight.
- ~~CI~~: SB decided 2026-12-21 never to add GitHub Actions; all checks stay local.
- **First-run experience:** launching from the Start menu with no file opens a picker and exits on cancel; an empty-state window ("Drop a video here / Open") would be friendlier.
- ~~yt-dlp URL support~~: SB decided 2026-12-21 never to add it.
- Audit the non-lock `.unwrap()`s (player 23, proxy 13, filmstrip 9) for inputs that can actually fail.

### Release checklist for v1.0.0

1. All P0 items done and verified on SB's PC **and** on a clean Windows VM without vcpkg and without an NVIDIA GPU (the Hyper-V test VM fits).
2. `export_check`, `player_check --proxy` pass on the sample set; results recorded.
3. `cargo clippy` clean, `cargo test` passes.
4. Docs synced: README, CHANGELOG, PLAN, PHASES, FILE_INDEX, LICENSE, notices.
5. `npm run release -- --dry-run`, install the dry-run installer on the clean VM, then update an installed 0.4.1 to it.
6. Only after SB's yes: `npm run bump -- 1.0.0`, `npm run release -- --notes-file notes.md` (pushes `main` + tag, publishes the GitHub release, which installed copies auto-update to).

### UI for every kind of user (19u, added 2026-12-21)

SB: the tagline means custom UIs for every sort of user, and that is in 1.0 scope. First user type, in SB's words: "add insta-cut to right click context menu. not a full-on complex window but for people who want to instantly cut something and export it quickly without hassle either gif or mp4". Turned on in Preferences.

Built 2026-12-21 (19u, not yet compiled), as drafted below except: Insta-cut reuses `CutvApp` with an `insta` flag (no separate `src/insta.rs`), and the right-click entry is ticked in the setup checklist (19v), which Preferences reopens.
- **Entry:** a second Explorer verb, "Insta-cut with CutV", per extension under `HKCU\Software\Classes\SystemFileAssociations\.<ext>\shell\InstaCutCutV`, running `cutv_rust.exe --insta "%1"`. The Preferences toggle writes or removes the keys itself (per-user, no admin). The installer's uninstall deletes them (`dontcreatekey uninsdeletekey`).
- **Window:** compact (about 720x480), no side panel, no proxy settings: video preview, play/pause, a simple timeline with IN/OUT handles (same shortcuts: Space, I, O, arrows, comma/period), and two big buttons, **Save MP4** and **Save GIF**, with the size estimate under each.
- **Defaults:** MP4 uses the normalize path (H.264/AAC), GIF uses the saved GIF options; output goes next to the source (or the Preferences output folder) with the usual name template. No crop, speed or overrides here.
- **Way out:** an "Open in full editor" button carries the file and IN/OUT over to the normal window.
- Reuses `Player`, the filmstrip, `export::cut_video` and `gif::spawn_gif_export`; only the view is new (`src/insta.rs`), plus the `--insta` arg in `main.rs` and the toggle in Preferences.

### In-app setup checklist (19v, SB chose 2026-12-21)

SB: "a checklist on what the user wants and the structure and layout they want", filled in **by the user, in the app**. CutV then shows only what they ticked, laid out how they picked. SB approved this draft as is on 2026-12-21; built the same day (19v, not yet compiled). One deviation: the `,` / `.` frame-step keys stay on even when the buttons are hidden.

- **When:** a "Make CutV yours" modal on first launch (no `settings.json` yet), and again from Preferences, "Customize layout". Users upgrading from 0.4.x keep everything on, with a one-time toast pointing at the new Preferences entry.
- **Step 1, what do you mostly do?** (optional, only pre-ticks step 2): Quick trims · Social clips and GIFs · Long recordings (streams, lectures, meetings) · Precise editing (everything).
- **Step 2, tools (checklist):** Trim (always on) · Speed · Crop with aspect presets · GIF export · Export options (fps / bitrate / resolution / normalize) · Timeline zoom + minimap · Thumbnail strip and hover preview · Frame-step buttons · Volume / mute · Export list · Insta-cut in the right-click menu (19u).
- **Step 3, layout:** side panel right / left / hidden (actions move under the timeline when hidden) · density comfortable / compact · timeline height small / medium / large · open videos in the full editor or in Insta-cut.
- **Behaviour:** an unticked tool is hidden and its shortcut is off (shortcut help lists only visible tools). Every choice is changeable later; nothing is deleted. Stored as `ui: UiProfile` in `settings.json` (serde defaults = everything on, so old files load unchanged), plus `setup_done`.
- **Code:** `UiProfile`/`Usage` presets in `settings.rs`; the modal is `CutvApp::render_setup` in `app.rs` (no separate `setup.rs`), and the `render_*` functions are gated on the profile (no layout rewrite; panel side is a child-order switch).

### Bugs found in SB's first runs of release/1.0.0 (2026-12-21)

- **Proxy segment left in %TEMP% on exit:** the exit sweep ran while the decode thread still had a segment open (os error 32). Fixed: `Player::shutdown()` joins the decode thread (up to 1 s) before `CutvApp`'s `Drop` sweeps.
- **Seeks landing at the wrong time ("No such file or directory"):** segments 2-4 vanished mid-session and every seek into them landed at 10.067 s. Two causes: the exit/Clear-cache sweep deleted every `cutv_proxy_*` file, including ones another running CutV window (now common with Insta-cut) or this window had not opened yet; and a failed segment switch left the old input in place. Fixed: per-process `.inuse.<pid>` markers (non-deletable while held) protect live proxies from other windows' sweeps, Clear cache keeps this window's own, and the player falls back to the source when a segment can't be opened (on seek and when crossing a segment end).

### Export formats, audio and fragmented files (Phase 20, target v1.0.0, 2026-12-23)

**Custom bitrate bug.** Measured with `examples/bitrate_check.rs` (10 s cuts, h264_nvenc): 2000 kbps asked gave 2981 (+49%), 8000 gave 11657 (+46%), 500 gave 920 on `sample.mp4`; `sample_60fps.mp4` was the same. NVENC got `cq=18` together with the bitrate, so it aimed for quality and used the bitrate only through the 1.5x `maxrate` cap. The CPU VP9/AV1 paths had the same shape (`crf` + `b`), and mpeg4/mpeg2 ignored the setting. The encoder was also never given a frame rate. Fix: a custom bitrate means no `cq`/`crf`/qscale, and CBR with a 2 s buffer on NVENC (VBR was still up to 26% off on 3-10 s cuts); Auto keeps the quality modes. Measured after the fix, 2000 kbps and up:

| Encoder | Off by |
| --- | --- |
| NVENC H.264, HEVC | up to 6% (3-10 s cuts) |
| x264 | 5-6% low on a 30 s cut, up to 21% low on 6 s |
| VP9 | 6-23% low (6 s) |
| AV1 (libaom) | 15-19% high (6 s) |

H.264 has a floor: 500 kbps gave 820-1020 kbps at 1080p60 and 2340x1080, the same as forcing its worst quality (QP 51). Lower the resolution to go below it.

**Export format.** `ExportOpts` holds `vcodec`, `container`, `acodec`, `audio_kbps` in place of `normalize`. Defaults are H.264 + AAC + MP4, the old "normalize on"; the checkbox stays as a preset that sets all three, and unticking it sets video and container to Source. Old settings files migrate from `normalize`.
- `export::resolve()` is the one place that turns the choices plus the source's codec/extension into something the container can hold. Codec not allowed in the source's container: MKV. Source codec not allowed in the chosen container: H.264. Audio codec not allowed: AAC (Opus in WebM). The UI, the file extension and the encoder all use its result.
- Fragmented MP4 = `frag_keyframe+delay_moov+default_base_moof`. Hybrid MP4 = the same plus `hybrid_fragmented`: fragmented while writing, rewritten as a normal MP4 at the end.
- H.264/HEVC/AV1 try NVENC first with the existing CPU retry. AV1 NVENC needs an RTX 40 card or newer; elsewhere AV1 is libaom at about 4 fps for 2340x1080. Its realtime mode was ~12x faster but looked worse than NVENC H.264 at the same bitrate (SSIM 0.989 vs 0.994), so it is not used. `libsvtav1` would fix this but needs an FFmpeg rebuild; SB chose to leave AV1 slow (2026-12-23). AV1 NVENC itself is untested (no such card here).
- MP3 uses `libmp3lame` if the FFmpeg build has it, else Windows' own encoder (`mp3_mf`), because the vcpkg build has no LAME. `mp3_mf` stamps packets up to 90 ms late, so `export.rs` numbers them itself; cross-correlation against a FLAC export then shows 0 samples of lag.
- PCM is offered in MKV/MOV/AVI, not MP4 (few players support it there).

**Opening.** Complete fragmented and hybrid MP4s already open, seek and play. MKVs with no duration (live, or OBS/crash leftovers) failed with "no duration", and a cut-off fragmented MP4 reported 33.4 s for 25.9 s of video. `probe::duration_secs()` measures the end of the file in those cases (MKV: from the last cluster in the final 32 MB, so a many-GB recording opens at once).

**Found while testing:** audio from MKV/AVI sources that needed no resampling reached the encoder in the wrong time base; an .m4a came out 0.07 s long instead of 2 s, and MP4 exports from AVI failed. Fixed with an `asettb` stage. An interrupted hybrid MP4 was checked by killing an export at 30%: it opened with 57 s of video, a plain MP4 killed at the same point did not open.

### Open questions for SB

1. ~~Bundle the FFmpeg DLLs or keep requiring vcpkg?~~ Decided 2026-12-21: bundle (19a).
2. ~~License for CutV?~~ Decided 2026-12-21: AGPL-3.0 (`LICENSE`, SPDX AGPL-3.0-or-later). Notices still to do (19b).
3. ~~Brand spelling?~~ Decided 2026-12-21: "CutV" (19h done). Exe rename to `cutv.exe`: still open, optional.
4. ~~Code-signing certificate?~~ Decided 2026-12-21: no certificate; README documents the SmartScreen steps (19i done).
5. ~~yt-dlp URL support?~~ Decided 2026-12-21: never.
6. ~~CI on GitHub Actions?~~ Decided 2026-12-21: never. Checks run locally (`cargo clippy`, `cargo test`, the `examples/` smoke tools) before each release.
