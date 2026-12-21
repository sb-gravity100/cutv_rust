# Changelog

User-facing changes per release. The full commit log is in `commits.md`; design notes are in `PLAN.md` / `PHASES.md`.

## 1.0.0 (unreleased)

CutV: a video cutting tool tailored for every user.

### New
- **Make CutV yours:** a short setup checklist on first launch (and in Preferences > App > Customize layout) picks what you do, which tools you see and the layout: side panel right, left or hidden, compact or comfortable spacing, timeline height, and whether videos open in the full editor or in Insta-cut. Hidden tools also turn off their shortcuts.
- **Insta-cut:** right-click a video > *Insta-cut with CutV* for a small window with IN/OUT, **Save MP4** and **Save GIF**. "Open in full editor" switches to the normal window.
- The installer now ships everything CutV needs (FFmpeg, codecs and the Visual C++ runtime). No vcpkg or PATH setup.
- Preferences > App: Open log folder, Licenses, Customize layout.

### Fixed
- Cuts failed on PCs without a working NVIDIA GPU; CutV now checks that NVENC really opens and falls back to the CPU encoder.
- Crashes and startup errors closed CutV without a word; they now show a message and are logged with a backtrace.
- Closing one CutV window could delete the scrub proxy another window was using, so seeks landed at the wrong time; a missing proxy segment now falls back to the original video.
- One proxy file was left in the temp folder on every exit.
- A click on the timeline seeked twice.
- The updater mangled video paths containing `%`; a failed update now relaunches the current version instead of leaving nothing open.

### Changed
- The app is spelled **CutV** everywhere.
- Logs moved from `cutv.log` next to the exe to `%LOCALAPPDATA%\cutv\logs\`, one file per session, newest 10 kept, 20 MB cap each.
- Licensed under the **AGPL-3.0-or-later**; third-party notices ship with the app.
- The exe shows CutV's name, description and version in its file properties.

## 0.4.1 (2026-12-21)
- Playback rewinds to the start when it reaches the end of the video.
- Zoomed timelines fill with filmstrip thumbnails.

## 0.4.0 and earlier
See the [GitHub releases](https://github.com/sb-gravity100/cutv_rust/releases) and `PHASES.md` (Phases 0-18).
