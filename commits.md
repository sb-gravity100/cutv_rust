### `838b847` · 2026-12-23 · chore: release v0.5.1
- `Cargo.toml`
- `Cargo.lock`

### `f5e9735` · 2026-12-23 · Merge origin/release/1.0.0: updater relaunch fix, README, changelog
- `commits.md`

### `7a782c3` · 2026-12-23 · docs: changelog for 0.5.0 and 0.5.1
- `CHANGELOG.md`

### `4454e82` · 2026-12-23 · chore: release v0.5.0
- `Cargo.toml`
- `Cargo.lock`

### `d6dc81c` · 2026-12-23 · docs: Phase 20 ships in v0.5.0
- `PHASES.md`

### `6ad2a14` · 2026-12-23 · docs: AV1 stays on libaom, no SVT-AV1 rebuild
- `PLAN.md`
- `PHASES.md`

### `6b6c0b6` · 2026-12-23 · docs: Phase 20 results in PLAN, PHASES, FILE_INDEX, README, CLAUDE
- `PLAN.md`
- `PHASES.md`
- `FILE_INDEX.md`
- `README.md`
- `CLAUDE.md`

### `314d3be` · 2026-12-23 · test: unit tests for format resolution, typed bitrates and settings migration
- `src/formats.rs`
- `src/util.rs`
- `src/settings.rs`
- `examples/bitrate_check.rs`

### `31457a2` · 2026-12-23 · feat(export): video codec, container and audio pickers, audio-only export, typed bitrate
- `src/formats.rs`
- `src/export.rs`
- `src/app.rs`
- `src/settings.rs`
- `src/util.rs`
- `src/main.rs`
- `src/probe.rs`
- `src/player.rs`
- `examples/format_check.rs`
- `examples/export_check.rs`
- `examples/bitrate_check.rs`

### `ea0c296` · 2026-12-23 · chore: LF line endings via .gitattributes
- `.gitattributes`

### `c49b8f9` · 2026-12-23 · fix(export): custom bitrate is honoured instead of acting as a loose cap
- `src/export.rs`
- `examples/bitrate_check.rs`

### `ffeb00f` · 2026-12-23 · docs: plan Phase 20 (bitrate fix, export formats, audio, fragmented files)
- `PLAN.md`
- `PHASES.md`

### `f02f158` · 2026-12-21 · docs: tick 19j, 19l, 19m, 19n and index CHANGELOG.md
- `FILE_INDEX.md`
- `PHASES.md`

### `227c866` · 2026-12-21 · docs: add CHANGELOG.md with the 1.0.0 entry (19n)
- `CHANGELOG.md`

### `5c53390` · 2026-12-21 · docs: replace the stale Copilot instructions with pointers to the current docs (19n)
- `.github/copilot-instructions.md`

### `0a70c2b` · 2026-12-21 · docs: FILE_INDEX entries for export_check and the moved mpv spike (19n)
- `FILE_INDEX.md`

### `4ad4fd8` · 2026-12-21 · chore: move the mpv spike from src/bin to examples (19n)
- `examples/mpv_spike.rs` (from `src/bin/mpv_spike.rs`)

### `4349b4e` · 2026-12-21 · docs(readme): full shortcuts, requirements, troubleshooting, privacy and license (19m)
- `README.md`

### `fed26e4` · 2026-12-21 · fix(updater): pass paths to the relaunch command via env vars, relaunch and log on installer failure (19j)
- `src/updater.rs`

### `45942b1` · 2026-12-21 · fix(ui): half-frame tolerance when skipping the release seek
- `src/app.rs`

### `6b13842` · 2026-12-21 · docs: note the double-seek fix (19w)
- `PHASES.md`

### `bbf754a` · 2026-12-21 · fix(ui): a timeline click seeks once, not on both press and release
- `src/app.rs`

### `c82a352` · 2026-12-21 · docs: proxy ownership and segment fallback fixes in PLAN and FILE_INDEX
- `PLAN.md`
- `FILE_INDEX.md`

### `d56a1bb` · 2026-12-21 · fix(player): fall back to the source when a proxy segment can't be opened
- `src/player.rs`

### `60bea3d` · 2026-12-21 · fix(proxy): per-process in-use markers so one CutV window's cleanup can't delete another's proxy
- `src/proxy.rs`
- `src/app.rs`

### `6fb0867` · 2026-12-21 · fix(player): join the decode thread on exit so the proxy cleanup can delete every segment
- `src/player.rs`
- `src/app.rs`

### `a1c3bcb` · 2026-12-21 · docs: Insta-cut and setup checklist in PLAN, PHASES, FILE_INDEX, README, CLAUDE (19u, 19v)
- `PLAN.md`
- `PHASES.md`
- `FILE_INDEX.md`
- `README.md`
- `CLAUDE.md`

### `bc62613` · 2026-12-21 · feat(ui): Insta-cut window and setup-checklist UI gating (19u, 19v)
- `src/app.rs`
- `src/main.rs`

### `745e90c` · 2026-12-21 · feat(installer): remove the Insta-cut right-click entry on uninstall (19u)
- `installer/cutv.iss`

### `35199f1` · 2026-12-21 · feat(shell): per-user Insta-cut right-click entry via reg.exe (19u)
- `src/shell.rs`
- `src/main.rs`

### `10490d6` · 2026-12-21 · feat(settings): UiProfile, usage presets and setup_done for the setup checklist (19v)
- `src/settings.rs`

### `22c603d` · 2026-12-21 · docs: plan the in-app setup checklist (19v)
- `PLAN.md`
- `PHASES.md`

### `b796e49` · 2026-12-21 · docs: plan the Insta-cut mode (19u)
- `PLAN.md`
- `PHASES.md`

### `138d86b` · 2026-12-21 · docs: exe metadata in PHASES and FILE_INDEX (19g)
- `PHASES.md`
- `FILE_INDEX.md`

### `aa87c90` · 2026-12-21 · feat(build): exe version metadata (ProductName, FileDescription, copyright) (19g)
- `build.rs`

### `694a5e5` · 2026-12-21 · docs: third-party notices in PHASES and FILE_INDEX (19b)
- `PHASES.md`
- `FILE_INDEX.md`

### `45d3562` · 2026-12-21 · feat(prefs): version, license line and Licenses button in App behaviour (19b)
- `src/app.rs`

### `a2b5c94` · 2026-12-21 · feat(release): ship notices in the installer, regenerate and check them in preflight (19b)
- `scripts/release.mjs`
- `installer/cutv.iss`

### `a1dcbe2` · 2026-12-21 · docs: generated THIRD_PARTY_NOTICES.md and THIRD_PARTY_LICENSES.txt (19b)
- `THIRD_PARTY_NOTICES.md`
- `THIRD_PARTY_LICENSES.txt`

### `c74b2bf` · 2026-12-21 · feat(release): gen-notices script for third-party notices and license texts (19b)
- `scripts/gen-notices.mjs`
- `package.json`

### `6ac88f9` · 2026-12-21 · docs: FFmpeg runtime bundling in README, PLAN, FILE_INDEX, PHASES (19a)
- `README.md`
- `PLAN.md`
- `FILE_INDEX.md`
- `PHASES.md`

### `673e375` · 2026-12-21 · feat(installer): install the bundled runtime DLLs and LICENSE.txt (19a)
- `installer/cutv.iss`

### `0af7bd0` · 2026-12-21 · feat(release): stage FFmpeg and VC++ runtime DLLs next to the exe via a PE import walk (19a)
- `scripts/release.mjs`

### `4660b58` · 2026-12-21 · docs: note Open log folder (19e)
- `PHASES.md`
- `FILE_INDEX.md`

### `60e9c04` · 2026-12-21 · feat(prefs): Open log folder button in App behaviour (19e)
- `src/app.rs`

### `3c8a545` · 2026-12-21 · docs: per-session logs and panic hook in README, CLAUDE, FILE_INDEX, PHASES (19d, 19e)
- `README.md`
- `CLAUDE.md`
- `FILE_INDEX.md`
- `PHASES.md`

### `9d63874` · 2026-12-21 · feat(logging): per-session logs in LOCALAPPDATA with cap and rotation, panic hook and startup error dialog (19d, 19e)
- `src/main.rs`
- `src/settings.rs`

### `1c05afb` · 2026-12-21 · docs: tick 19c NVENC fallback
- `PHASES.md`

### `e4cdfef` · 2026-12-21 · fix(export): probe NVENC by opening it, retry the cut on the CPU encoder if NVENC fails (19c)
- `src/export.rs`
- `src/probe.rs`

### `07425d3` · 2026-12-21 · docs: record no-CI decision (19q)
- `PLAN.md`
- `PHASES.md`

### `26f38f6` · 2026-12-21 · docs: drop yt-dlp URL support for good (19s)
- `PLAN.md`
- `PHASES.md`
- `FILE_INDEX.md`

### `f963cd7` · 2026-12-21 · docs: record code-signing decision (19i)
- `PLAN.md`
- `PHASES.md`

### `d56e3e2` · 2026-12-21 · docs(readme): SmartScreen warning steps for the unsigned installer (19i)
- `README.md`

### `568a985` · 2026-12-21 · docs: record CutV spelling decision (19h)
- `PLAN.md`
- `PHASES.md`

### `4f1f410` · 2026-12-21 · docs(readme): CutV spelling and tagline (19h)
- `README.md`

### `` · 2026-12-21 · chore: spell the app name CutV in UI, installer and release title (19h)
- `src/main.rs`
- `src/app.rs`
- `installer/cutv.iss`
- `scripts/release.mjs`

### `1e64c2e` · 2026-12-21 · docs: record AGPL-3.0 license decision (19b)
- `PLAN.md`
- `PHASES.md`
- `FILE_INDEX.md`

### `b9de9af` · 2026-12-21 · chore: license CutV under AGPL-3.0-or-later (19b)
- `LICENSE`
- `Cargo.toml`

### `bee1eff` · 2026-12-21 · docs: record FFmpeg DLL bundling decision (19a)
- `PLAN.md`
- `PHASES.md`

### `a9f1c4e` · 2026-12-21 · docs: 1.0.0 launch readiness plan (Phase 19)
- `PLAN.md`
- `PHASES.md`

### `a40db98` · 2026-12-21 · feat(ui): rewind at end of source (18k), filmstrip tiles on zoomed timeline (18l)
- `src/app.rs`
- `PHASES.md`

### `63fc3e0` · 2026-12-21 · docs: plan end-of-playback rewind and zoomed thumbnails (18k, 18l)
- `PHASES.md`

### `f4f4899` · 2026-12-21 · chore: release v0.4.0
- `Cargo.toml`
- `Cargo.lock`

### `2cf0931` · 2026-12-21 · fix(ui): keep timecode row centre fixed while zooming (18j)
- `src/app.rs`
- `PHASES.md`

### `47ca27c` · 2026-12-21 · docs: FILE_INDEX proxy naming for v4 segments
- `FILE_INDEX.md`

### `3217ceb` · 2026-12-21 · docs: record Phase 18c-18e numbers, tick items, update FILE_INDEX
- `FILE_INDEX.md`
- `PHASES.md`
- `PLAN.md`

### `e3f2eba` · 2026-12-21 · perf(proxy): Auto HW decode for HEVC/AV1/VP9 only, H.264 stays on CPU (18d)
- `src/proxy.rs`

### `c6b4a06` · 2026-12-21 · feat(proxy): HW decode follows the hw_decode preference; filmstrip refines from proxy segments
- `examples/player_check.rs`

### `5c5a7c2` · 2026-12-21 · test: segment and HW-decode modes in proxy_bench/player_check (18e)
- `examples/player_check.rs`
- `examples/proxy_bench.rs`

### `57f3dc5` · 2026-12-21 · feat(proxy): segmented scrub proxy and NVDEC source decode (18c, 18d)
- `examples/filmstrip_bench.rs`
- `src/app.rs`
- `src/filmstrip.rs`
- `src/player.rs`
- `src/proxy.rs`

### `9059763` · 2026-12-21 · docs: tick 18a/18b/18f-18i, record filmstrip numbers
- `FILE_INDEX.md`
- `PHASES.md`
- `PLAN.md`

### `72fe55a` · 2026-12-21 · feat(ui): preferences modal, output folder/template moved there, recent menu under controls (18i)
- `src/app.rs`

### `4ac1c56` · 2026-12-21 · feat(ui): settings gear icon (18i)
- `assets/icons/settings.svg`
- `src/icons.rs`

### `cc073a7` · 2026-12-21 · feat(scrub): filmstrip memory cap as a parameter (18i)
- `examples/filmstrip_bench.rs`
- `src/filmstrip.rs`

### `c1f34f4` · 2026-12-21 · feat(proxy): configurable proxy height, included in the cache name (18i)
- `src/proxy.rs`

### `6bfd0a2` · 2026-12-21 · feat(update): honour the update-check preference (18i)
- `src/updater.rs`

### `3f1ca9a` · 2026-12-21 · feat(settings): preference fields for proxy, filmstrip, hw decode, app behaviour (18i)
- `src/settings.rs`

### `8abb200` · 2026-12-21 · feat(ui): status messages in the video overlay bar, status bar removed (18h)
- `src/app.rs`

### `4421c88` · 2026-12-21 · feat(ui): instant scrub, zoom controls + minimap, I/O at hover, filmstrip hover, reorder left column (18a/18b/18f/18g/18h)
- `src/app.rs`

### `59ca9d6` · 2026-12-21 · feat(ui): zoom-fit and zoom-range icons (18b)
- `assets/icons/zoom-fit.svg`
- `assets/icons/zoom-range.svg`
- `src/icons.rs`

### `a67f9f3` · 2026-12-21 · feat(scrub): filmstrip cache module and bench (18a)
- `examples/filmstrip_bench.rs`
- `src/filmstrip.rs`
- `src/main.rs`

### `ba4b98e` · 2026-12-21 · docs: plan 18g-18i (hover from filmstrip, layout, preferences)
- `PHASES.md`

### `45e526b` · 2026-12-21 · docs: plan 18f (I/O at the hover line)
- `PHASES.md`

### `fd2c417` · 2026-12-21 · docs: plan instant scrub, zoom UX and long/4K file handling (Phase 18)
- `PHASES.md`

### `7d00baf` · 2026-12-21 · feat(ui): replace emoji/symbol glyphs with embedded SVG icons (17j)
- `assets/icons/*.svg`
- `src/icons.rs`
- `src/main.rs`
- `src/app.rs`
- `PHASES.md`
- `FILE_INDEX.md`

### `39297a7` · 2026-12-21 · fix(ui): keep thumbnail aspect ratio (17h), pin CUT/GIF to panel footer (17i)
- `src/app.rs`
- `src/thumbs.rs`
- `PHASES.md`

### `c6b0222` · 2026-12-21 · chore: release v0.3.1
- `Cargo.toml`
- `Cargo.lock`

### `02431f0` · 2026-12-21 · test: add export_check smoke-test example
- `examples/export_check.rs`

### `f8a8d78` · 2026-12-21 · feat(ui): foldable side-panel sections (17g)
- `src/app.rs`
- `src/settings.rs`
- `PHASES.md`

### `af231ba` · 2026-12-21 · docs: bump proxy cache name to v3 in CLAUDE.md
- `CLAUDE.md`

### `7af3988` · 2026-12-21 · docs: record 17e/17f proxy and thumbnail perf results
- `FILE_INDEX.md`
- `PHASES.md`
- `PLAN.md`

### `f6b6884` · 2026-12-21 · perf: parallel keyframe-only thumbnail strip (17f)
- `examples/proxy_bench.rs`
- `src/thumbs.rs`

### `250def6` · 2026-12-21 · perf: parallel scale + encode threads and AAC audio copy for scrub proxy (17e)
- `examples/proxy_bench.rs`
- `src/proxy.rs`

### `c6b1f41` · 2026-12-21 · docs: plan foldable side-panel sections (Phase 17g)
- `PHASES.md`

### `85e0077` · 2026-12-21 · docs: plan faster proxy build and thumbnails (Phase 17e/17f)
- `PHASES.md`

### `53422d9` · 2026-12-21 · docs: update copilot instructions for GPUI + ffmpeg-next
- `.github/copilot-instructions.md`

### `9451741` · 2026-12-21 · docs: fix stale GStreamer/egui wording in src comments
- `src/export.rs`
- `src/player.rs`
- `src/probe.rs`

### `8a8f2bc` · 2026-12-21 · docs: tick 15e, note 15d partial status in PHASES.md
- `PHASES.md`

### `95803cb` · 2026-12-21 · docs: relabel GStreamer/egui sections in PLAN.md as history, add Approach 5 pointer
- `PLAN.md`

### `bdd6e1a` · 2026-12-21 · docs: sync FILE_INDEX.md with GPUI + ffmpeg-next, mark vcpkg-overlay unused
- `FILE_INDEX.md`

### `78daf5e` · 2026-12-21 · docs: update installer/cutv.iss runtime note for FFmpeg
- `installer/cutv.iss`

### `4354d92` · 2026-12-21 · docs: rewrite .cargo/config.toml comments for FFmpeg
- `.cargo/config.toml`

### `8a299b4` · 2026-12-21 · docs: update README.md for GPUI + FFmpeg stack
- `README.md`

### `8d4d2dd` · 2026-12-21 · docs: update CLAUDE.md for GPUI + ffmpeg-next architecture
- `CLAUDE.md`

### `2451398` · 2026-12-20 · docs: Phase 17 perf findings, GIF settings and size estimates
- `FILE_INDEX.md`
- `PHASES.md`
- `PLAN.md`

### `9aa1b5e` · 2026-12-20 · test: gif_calib example for GIF size estimate calibration
- `examples/gif_calib.rs`

### `10f8c70` · 2026-12-20 · feat: GIF settings panel section with live CUT/GIF size estimates
- `src/app.rs`
- `src/probe.rs`

### `882e737` · 2026-12-20 · feat: GifOpts (width/fps/quality/fast/loop) persisted and used by GIF export
- `src/gif.rs`
- `src/settings.rs`

### `f5763f8` · 2026-12-20 · docs: plan live CUT/GIF size estimates (Phase 17d)
- `PHASES.md`

### `1a78f2f` · 2026-12-20 · perf: threaded decode, preview-size BGRA, late-frame skipping in player
- `src/player.rs`

### `c6483b8` · 2026-12-20 · perf: scale scrub proxy to fit 1280x720, bump proxy cache key
- `src/proxy.rs`

### `a9a89c1` · 2026-12-20 · test: player_check --bench and --proxy perf modes
- `examples/player_check.rs`

### `8aa2aa9` · 2026-12-20 · docs: plan scrub/speed perf fixes and GIF settings (Phase 17)
- `PHASES.md`

### `5af80ff` · 2026-12-20 · docs: tick Phase 16, index settings.rs and new app.rs layout
- `PHASES.md`
- `FILE_INDEX.md`

### `a67c0a1` · 2026-12-20 · feat(ui): side-panel layout and QoL features (Phase 16a-16m)
- `src/app.rs`
- `src/main.rs`
- `Cargo.lock`

### `1bf366f` · 2026-12-20 · feat: export cancel flag, player volume, settings.rs, crop aspect + time parsing helpers
- `src/export.rs`
- `src/gif.rs`
- `src/player.rs`
- `src/settings.rs`
- `src/crop.rs`
- `src/util.rs`
- `Cargo.toml`

### `b0d688a` · 2026-12-20 · docs: plan side-panel layout and QoL features (Phase 16)
- `PLAN.md`
- `PHASES.md`

### `9ead0dc` · 2026-12-20 · merge: ffmpeg-next player (Phase 15b) into GPUI UI
- `Cargo.toml`
- `Cargo.lock`
- `FILE_INDEX.md`
- `PHASES.md`
- `src/app.rs`

### `656e082` · 2026-12-20 · docs: update FILE_INDEX for ffmpeg-next player
- `FILE_INDEX.md`

### `450e5d4` · 2026-12-20 · test: add headless player_check example
- `examples/player_check.rs`

### `e4a746f` · 2026-12-20 · feat: replace GStreamer player with ffmpeg-next decode thread + cpal audio
- `src/player.rs`
- `Cargo.toml`
- `Cargo.lock`
- `src/app.rs`

### `e1fb6e7` · 2026-12-20 · docs: FILE_INDEX and PHASES for GPUI port (15a, 15c)
- `FILE_INDEX.md`
- `PHASES.md`

### `1b783fc` · 2026-12-20 · feat: port UI from eframe/egui to GPUI (Phase 15c)
- `Cargo.toml`
- `Cargo.lock`
- `src/main.rs`
- `src/app.rs`
- `src/crop.rs`
- `src/probe.rs`

### `62f69be` · 2026-12-20 · refactor: Waker callback replaces egui::Context in background modules (Phase 15a)
- `src/util.rs`
- `src/proxy.rs`
- `src/thumbs.rs`
- `src/gif.rs`
- `src/updater.rs`
- `src/app.rs`

### `8bc72f7` · 2026-12-20 · docs: plan GPUI + ffmpeg-next migration (Phase 15)
- `PLAN.md`
- `PHASES.md`

### `01897d9` · 2026-12-20 · wip(export): unwired audio-only cut scaffold
- `src/app.rs`
- `src/crop.rs`
- `src/export.rs`

### `b097982` · 2026-12-20 · fix(export): offset IN/OUT by the container start time
- `src/probe.rs`
- `src/export.rs`
- `src/gif.rs`

### `060fb2f` · 2026-12-20 · docs: plan export start-offset fix (Phase 14)
- `PHASES.md`

### `b237533` · 2026-12-20 · fix(app): UTF-8-safe error truncation, no shortcuts while typing, single export at a time
- `src/app.rs`

### `59cb4b4` · 2026-12-20 · fix(player): keep playback rate across seeks
- `src/player.rs`

### `d93e304` · 2026-12-20 · docs: plan code-review bug fixes (Phase 14)
- `PHASES.md`

### `4ad925a` · 2026-10-13 · chore: release v0.1.6
- `Cargo.toml`
- `Cargo.lock`

### `adf8810` · 2026-10-13 · fix: crop handles hit-tested at press origin, larger zones, hover highlight
- `src/app.rs`
- `src/crop.rs`

### `0a11875` · 2026-10-13 · docs: plan crop box interactivity fix (Phase 13)
- `PHASES.md`

### `88ef992` · 2026-10-13 · docs: Phase 12 done, index export settings window
- `PHASES.md`
- `FILE_INDEX.md`

### `457a976` · 2026-10-13 · feat: centered, larger export settings window with normalize toggle
- `src/app.rs`

### `2dbffab` · 2026-10-13 · feat: normalize codecs export option (H.264 + AAC in MP4, default on)
- `src/export.rs`

### `36bec5e` · 2026-10-13 · docs: plan normalize codecs + friendlier export settings (Phase 12)
- `PLAN.md`
- `PHASES.md`

### `d7cdcc7` · 2026-10-13 · chore: release v0.1.5
- `Cargo.toml`
- `Cargo.lock`

### `3390b26` · 2026-10-12 · fix: speed up AV1/VP9 export (cpu-used, row-mt, threads)
- `src/export.rs`
- `PHASES.md`

### `07203d8` · 2026-10-12 · docs: plan fast AV1/VP9 export (Phase 11)
- `PLAN.md`
- `PHASES.md`

### `2dc28d5` · 2026-10-06 · docs: README no-arg launch behavior
- `README.md`

### `626c65a` · 2026-10-06 · feat: file picker when launched with no args and no video in cwd
- `src/main.rs`

### `9b57ce9` · 2026-10-06 · docs: index README
- `FILE_INDEX.md`

### `e5d2428` · 2026-10-06 · docs: add README
- `README.md`

### `cddf8c6` · 2026-10-06 · docs: index PATH task and cutv.cmd
- `FILE_INDEX.md`

### `e7ca60a` · 2026-10-06 · build: optional 'Add CUTV to PATH' installer task with cutv.cmd shim
- `installer/cutv.cmd`
- `installer/cutv.iss`

### `687d1f5` · 2026-10-06 · docs: note installer-managed context menu
- `FILE_INDEX.md`
- `PHASES.md`

### `cc31657` · 2026-10-06 · build: optional Explorer context-menu entry in installer
- `installer/cutv.iss`

### `82bc535` · 2026-10-06 · docs: sync planning docs for release tooling and auto-updater
- `FILE_INDEX.md`
- `PLAN.md`

### `452a6bf` · 2026-10-06 · build: Cargo.toml-driven versioning, signed release script, per-user installer
- `installer/cutv.iss`
- `package.json`
- `scripts/bump-version.mjs`
- `scripts/release.mjs`

### `e8906c4` · 2026-10-06 · feat: signed in-app auto-updater
- `Cargo.lock`
- `Cargo.toml`
- `src/app.rs`
- `src/main.rs`
- `src/updater.rs`

### `509cf86` · 2026-10-06 · feat: export overrides for framerate, bitrate, resolution (default source)
- `src/export.rs`
- `src/app.rs`

### `e5dd8e6` · 2026-09-28 · build: add Inno Setup installer script (exe-only)
- `installer/cutv.iss`

# commits.md

Commit log — prepend a new entry after every commit.

### `a7a68a7` · 2026-09-27 · docs: sync planning docs for Phase 10 (probe/proxy/thumbs/gif via ffmpeg-next)
- `FILE_INDEX.md`
- `PHASES.md`
- `PLAN.md`

### `0b81821` · 2026-09-27 · feat: probe/proxy/thumbs/gif via ffmpeg-next, in-process (Phase 10)
- `Cargo.toml`
- `Cargo.lock`
- `src/probe.rs`
- `src/proxy.rs`
- `src/thumbs.rs`
- `src/gif.rs`
- `src/util.rs`

### `cce4789` · 2026-09-27 · docs: sync planning docs for Phase 8 (variable speed) and Phase 9 (ffmpeg-next export)
- `FILE_INDEX.md`
- `PHASES.md`
- `PLAN.md`

### `60e49b8` · 2026-09-27 · feat: in-process do_cut export via ffmpeg-next (Phase 9)
- `Cargo.toml`
- `Cargo.lock`
- `src/main.rs`
- `src/export.rs`
- `src/app.rs`
- `src/probe.rs`

### `fa65263` · 2026-09-27 · feat: variable playback/export speed (Phase 8)
- `src/app.rs`
- `src/gif.rs`
- `src/player.rs`
- `src/probe.rs`
- `src/util.rs`

### `74e2159` · 2026-09-27 · feat: append debug logs to cutv.log next to the exe
- `src/main.rs`

### `396745b` · 2026-09-19 · feat: content-hash proxy naming + exit-time proxy cleanup
- `src/proxy.rs`
- `src/app.rs`
- `FILE_INDEX.md`
- `PLAN.md`
- `PHASES.md`

### `b770f59` · 2026-09-19 · docs: record context-menu fix (per-extension) and console-suppression fix
- `FILE_INDEX.md`
- `PHASES.md`

### `fd88e5d` · 2026-09-19 · fix: suppress console window on standalone launch
- `src/main.rs`

### `1a8fd93` · 2026-09-19 · docs: sync planning docs for Phase 6 polish (icon, Open, drag-drop, OS integration)
- `FILE_INDEX.md`
- `PHASES.md`
- `PLAN.md`

### `4069584` · 2026-09-19 · feat: add Open-file button and drag-and-drop video loading
- `src/app.rs`

### `03a76df` · 2026-09-19 · feat: add app icon (runtime window/taskbar + embedded exe resource)
- `assets/icon.ico` (new)
- `assets/icon-256.png` (new)
- `build.rs` (new)
- `src/main.rs`
- `Cargo.toml`
- `Cargo.lock`

### `38e7238` · 2026-09-19 · fix: match do_cut export bitrate to source instead of pure CQ/CRF
- `src/probe.rs`
- `PHASES.md`

### `11d0c07` · 2026-09-19 · docs: sync planning docs for NVENC encode support (Phase 5)
- `FILE_INDEX.md`
- `PHASES.md`
- `PLAN.md`

### `4d44b72` · 2026-09-19 · feat: add NVENC/GPU encode branch to do_cut's export (Phase 5)
- `src/probe.rs`
- `.gitignore`

### `65e35c8` · 2026-09-19 · tune: bump GIF export width cap to 800px
- `src/gif.rs`
- `PLAN.md`

### `cedc5b7` · 2026-09-19 · tune: restore gifski quality to 90, keep 20fps
- `src/gif.rs`
- `PLAN.md`

### `6b74539` · 2026-09-19 · tune: bump GIF export to 20fps, lower gifski quality to 35
- `src/gif.rs`
- `PLAN.md`

### `f70a038` · 2026-09-19 · docs: sync planning docs for gifski-based GIF export (Phase 4)
- `FILE_INDEX.md`
- `PHASES.md`
- `PLAN.md`

### `5872a60` · 2026-09-19 · feat: add GIF export via gifski, wired to GIF button + G shortcut
- `.gitignore`
- `Cargo.lock`
- `Cargo.toml`
- `src/app.rs`
- `src/main.rs`
- `src/gif.rs` (new)

### `740fc4a` · 2026-09-19 · feat: add resizable crop overlay, applied to CUT export
- `.gitignore`
- `src/app.rs`
- `src/main.rs`
- `src/crop.rs` (new)

### `23c63c7` · 2026-09-19 · feat: parse ffmpeg -progress output for a live cut progress bar
- `src/app.rs`

### `07928bf` · 2026-09-19 · fix: cut output saved to filesystem root instead of source's directory
- `src/app.rs`

### `06f12ea` · 2026-09-19 · feat: add short-GOP scrub proxy for fast, frame-exact seeking
- `src/app.rs`
- `src/main.rs`
- `src/player.rs`
- `src/proxy.rs` (new)

### `10efb66` · 2026-09-19 · fix: enable ORC in vcpkg's gstreamer build via overlay port
- `.gitattributes` (new)
- `src/player.rs`
- `vcpkg-overlay/gstreamer/` (new)

### `9f98014` · 2026-09-19 · feat: switch playback from hand-rolled ffmpeg-next decoder to GStreamer playbin
- `.cargo/config.toml`
- `Cargo.lock`
- `Cargo.toml`
- `src/app.rs`
- `src/player.rs`

### `09c5ea1` · 2026-09-19 · build: add ffmpeg-next dependency and vcpkg FFmpeg toolchain
- `Cargo.lock`
- `Cargo.toml`
- `.cargo/config.toml`

### `e914273` · 2026-09-19 · fix: resolve mpv autoplay, pause-flicker, backward-step lag, and audio-blip bugs
- `src/player.rs`
- `src/app.rs`

### `e1d1482` · 2026-09-19 · feat: Phase 1 libmpv migration — replace video.rs/audio.rs with player.rs
- `Cargo.lock`
- `Cargo.toml`
- `src/app.rs`
- `src/audio.rs` (removed)
- `src/main.rs`
- `src/player.rs` (new)
- `src/thumbs.rs` (new)
- `src/video.rs` (removed)

### `3f6fb9e` · 2026-08-25 · docs: record Phase 0 libmpv spike results and open questions
- `FILE_INDEX.md`
- `PHASES.md`
- `PLAN.md`

### `72e0528` · 2026-08-25 · feat: import CUTV Rust source (baseline + session UI/playback work)
- `.github/copilot-instructions.md`
- `.gitignore`
- `Cargo.lock`
- `Cargo.toml`
- `src/app.rs`
- `src/audio.rs`
- `src/bin/mpv_spike.rs`
- `src/main.rs`
- `src/probe.rs`
- `src/util.rs`
- `src/video.rs`

### `77ed411` · 2026-08-25 · docs: bootstrap planning docs for libmpv migration + feature roadmap
- `CLAUDE.md`
- `FILE_INDEX.md`
- `PLAN.md`
- `PHASES.md`
- `commits.md`
