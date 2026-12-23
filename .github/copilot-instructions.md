# Copilot Instructions for cutv_rust

This file used to describe the cutv.py → Rust migration (Python reference at the repo root, egui UI, status bar, "no settings panels"). None of that is current any more.

Read these instead; they are kept up to date:

- `CLAUDE.md`: commands, environment setup and module architecture (GPUI UI, in-process `ffmpeg-next` playback/export, cpal audio).
- `FILE_INDEX.md`: every file and what it does.
- `PLAN.md` / `PHASES.md`: design history and the current roadmap (Phase 19: 1.0.0 launch).

Rules that still hold from the old version:

- Never block the GPUI main thread; heavy work goes to background threads that wake the UI through `util::Waker`.
- Log every meaningful state transition (`log::debug!` by default, `info!`/`warn!`/`error!` where they fit). Never log credentials.
