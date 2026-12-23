//! Persistent user settings (Phase 16c): `%APPDATA%\cutv\settings.json`.
//! A missing or corrupt file falls back to defaults; every field has a
//! serde default so older/partial files still load.

use std::path::PathBuf;

use log::{debug, info, warn};
use serde::{Deserialize, Serialize};

use crate::export::ExportOpts;
use crate::formats::{ACodec, Container, VCodec};

pub const RECENT_MAX: usize = 10;

/// Hardware decode preference (18i). Stored only until 18d's player wiring lands.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Default)]
pub enum HwPref { #[default] Auto, On, Off }
pub const DEFAULT_TEMPLATE: &str = "{stem}_{kind}_{ts}";

// ── "Make CutV yours" setup checklist (19v) ──

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Default)]
pub enum PanelSide { #[default] Right, Left, Hidden }

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Default)]
pub enum Density { #[default] Comfortable, Compact }

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Default)]
pub enum TimelineSize { Small, #[default] Medium, Large }

/// Where a video opens when no `--insta` flag decides it (19u/19v).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Default)]
pub enum OpenIn { #[default] Editor, Insta }

/// What the user ticked in the setup checklist. Every field has a serde
/// default of "on / as before", so settings files from 0.4.x load unchanged.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct UiProfile {
    pub speed: bool,
    pub crop: bool,
    pub gif: bool,
    /// Export options section (normalize, fps / bitrate / resolution).
    pub export_opts: bool,
    /// Timeline zoom controls, minimap and zoom shortcuts.
    pub zoom: bool,
    /// Thumbnail strip on the timeline and the hover preview card.
    pub thumbs: bool,
    /// Frame-step buttons in the transport row (the , / . keys always work).
    pub frame_step: bool,
    /// Mute button, volume slider and their shortcuts.
    pub volume: bool,
    /// Export list (running / finished jobs) in the side panel.
    pub export_list: bool,
    /// "Insta-cut with CutV" in the Explorer right-click menu (19u).
    pub insta_menu: bool,
    pub panel: PanelSide,
    pub density: Density,
    pub timeline: TimelineSize,
    pub open_in: OpenIn,
}

impl Default for UiProfile {
    fn default() -> Self {
        UiProfile {
            speed: true, crop: true, gif: true, export_opts: true, zoom: true, thumbs: true,
            frame_step: true, volume: true, export_list: true, insta_menu: false,
            panel: PanelSide::Right, density: Density::Comfortable,
            timeline: TimelineSize::Medium, open_in: OpenIn::Editor,
        }
    }
}

/// Step 1 of the checklist: only pre-ticks the tools in step 2.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Usage { QuickTrims, Social, LongRecordings, Precise }

impl Usage {
    pub const ALL: [Usage; 4] = [Usage::QuickTrims, Usage::Social, Usage::LongRecordings, Usage::Precise];

    pub fn label(self) -> &'static str {
        match self {
            Usage::QuickTrims => "Quick trims",
            Usage::Social => "Social clips and GIFs",
            Usage::LongRecordings => "Long recordings (streams, lectures, meetings)",
            Usage::Precise => "Precise editing (everything)",
        }
    }

    /// Ticks for this usage; layout picks are kept from `base`.
    pub fn preset(self, base: UiProfile) -> UiProfile {
        let all = UiProfile { panel: base.panel, density: base.density, timeline: base.timeline, open_in: base.open_in, ..UiProfile::default() };
        match self {
            Usage::Precise => all,
            Usage::QuickTrims => UiProfile {
                speed: false, crop: false, gif: true, export_opts: false, zoom: false, thumbs: true,
                frame_step: false, volume: true, export_list: false, insta_menu: true, ..all
            },
            Usage::Social => UiProfile {
                speed: true, crop: true, gif: true, export_opts: false, zoom: false, thumbs: true,
                frame_step: true, volume: true, export_list: true, insta_menu: true, ..all
            },
            Usage::LongRecordings => UiProfile {
                speed: true, crop: false, gif: false, export_opts: true, zoom: true, thumbs: true,
                frame_step: true, volume: true, export_list: true, insta_menu: false, ..all
            },
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// H.264 + AAC + MP4 preset. Since Phase 20 only written for older versions
    /// and read once to migrate a file without the three fields below.
    pub normalize: bool,
    pub out_vcodec: Option<VCodec>,
    pub out_container: Option<Container>,
    pub out_acodec: Option<ACodec>,
    pub out_audio_kbps: Option<u32>,
    pub out_fps: Option<f64>,
    pub out_bitrate_kbps: Option<u64>,
    pub out_height: Option<u32>,
    pub speed: f64,
    pub keep_pitch: bool,
    pub muted: bool,
    pub volume: f32,
    pub panel_collapsed: bool,
    /// Side-panel sections the user folded (by title), Phase 17g.
    pub folded_sections: Vec<String>,
    pub window_w: Option<f32>,
    pub window_h: Option<f32>,
    pub recent: Vec<String>,
    pub name_template: String,
    /// None = next to the source file.
    pub out_dir: Option<String>,
    /// GIF export settings (Phase 17c).
    pub gif: crate::gif::GifOpts,
    // ── Preferences modal (18i) ──
    pub proxy_enabled: bool,
    /// Proxy height cap: 540 / 720 / 1080.
    pub proxy_height: u32,
    /// Filmstrip cache cap in MB: 64 / 128 / 256 / 512.
    pub filmstrip_mb: u32,
    pub hw_decode: HwPref,
    pub open_folder_after_export: bool,
    pub update_check: bool,
    /// Keep speed / volume when another file is opened (else reset to 1x / 100%).
    pub remember_playback: bool,
    pub confirm_quit: bool,
    /// Recent files kept: 5 / 10 / 20.
    pub recent_max: usize,
    // ── Setup checklist (19v) ──
    pub ui: UiProfile,
    /// The checklist was finished or skipped; it no longer opens by itself.
    pub setup_done: bool,
    /// Set by `load()` for a settings file from before 19v: the checklist is
    /// skipped (everything stays on) and a one-time toast points at it.
    #[serde(skip)]
    pub upgrade_notice: bool,
}

impl Default for Settings {
    fn default() -> Self {
        let o = ExportOpts::default();
        Settings {
            normalize: o.is_normalized(),
            out_vcodec: None,
            out_container: None,
            out_acodec: None,
            out_audio_kbps: o.audio_kbps,
            out_fps: o.fps,
            out_bitrate_kbps: o.bitrate_kbps,
            out_height: o.height,
            speed: 1.0,
            keep_pitch: true,
            muted: false,
            volume: 1.0,
            panel_collapsed: false,
            folded_sections: Vec::new(),
            window_w: None,
            window_h: None,
            recent: Vec::new(),
            name_template: DEFAULT_TEMPLATE.into(),
            out_dir: None,
            gif: crate::gif::GifOpts::default(),
            proxy_enabled: true,
            proxy_height: 720,
            filmstrip_mb: 256,
            hw_decode: HwPref::Auto,
            open_folder_after_export: false,
            update_check: true,
            remember_playback: true,
            confirm_quit: true,
            recent_max: RECENT_MAX,
            ui: UiProfile::default(),
            setup_done: false,
            upgrade_notice: false,
        }
    }
}

impl Settings {
    pub fn export_opts(&self) -> ExportOpts {
        let mut o = ExportOpts {
            audio_kbps: self.out_audio_kbps, fps: self.out_fps,
            bitrate_kbps: self.out_bitrate_kbps, height: self.out_height, ..Default::default()
        };
        o.set_normalized(self.normalize);
        if let Some(v) = self.out_vcodec { o.vcodec = v; }
        if let Some(v) = self.out_container { o.container = v; }
        if let Some(v) = self.out_acodec { o.acodec = v; }
        o
    }

    pub fn set_export_opts(&mut self, o: ExportOpts) {
        self.normalize = o.is_normalized();
        self.out_vcodec = Some(o.vcodec);
        self.out_container = Some(o.container);
        self.out_acodec = Some(o.acodec);
        self.out_audio_kbps = o.audio_kbps;
        self.out_fps = o.fps;
        self.out_bitrate_kbps = o.bitrate_kbps;
        self.out_height = o.height;
    }

    /// Moves `path` to the front of the recent list (deduped, capped).
    pub fn push_recent(&mut self, path: &str) {
        self.recent.retain(|p| !p.eq_ignore_ascii_case(path));
        self.recent.insert(0, path.to_string());
        self.recent.truncate(self.recent_max.max(1));
        debug!("recent files: {} entries", self.recent.len());
    }
}

pub fn settings_path() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA")?;
    Some(PathBuf::from(base).join("cutv").join("settings.json"))
}

pub fn load() -> Settings {
    let Some(p) = settings_path() else {
        warn!("settings: APPDATA not set, using defaults");
        return Settings::default();
    };
    match std::fs::read_to_string(&p) {
        Ok(s) => match serde_json::from_str::<Settings>(&s) {
            Ok(mut st) => {
                info!("settings loaded from {}", p.display());
                st.speed = if st.speed.is_finite() { st.speed.clamp(0.1, 10.0) } else { 1.0 };
                st.volume = if st.volume.is_finite() { st.volume.clamp(0.0, 1.0) } else { 1.0 };
                if st.name_template.trim().is_empty() { st.name_template = DEFAULT_TEMPLATE.into(); }
                // A pre-19v file has no `setup_done`: keep its user's UI as it was.
                let pre_setup = serde_json::from_str::<serde_json::Value>(&s)
                    .ok().is_some_and(|v| v.get("setup_done").is_none());
                if pre_setup {
                    info!("settings: file predates the setup checklist; keeping every tool on");
                    st.setup_done = true;
                    st.upgrade_notice = true;
                }
                debug!("settings: ui profile {:?}, setup_done={}", st.ui, st.setup_done);
                st
            }
            Err(e) => {
                warn!("settings: {} is corrupt ({e}); using defaults", p.display());
                Settings::default()
            }
        },
        Err(e) => {
            debug!("settings: no file at {} ({e}); using defaults", p.display());
            Settings::default()
        }
    }
}

pub fn save(s: &Settings) {
    let Some(p) = settings_path() else { warn!("settings: APPDATA not set, not saving"); return };
    if let Some(dir) = p.parent()
        && let Err(e) = std::fs::create_dir_all(dir) {
        warn!("settings: create {} failed: {e}", dir.display());
        return;
    }
    match serde_json::to_string_pretty(s) {
        Ok(json) => {
            // Write-then-rename so a crash mid-write can't leave a torn file.
            let tmp = p.with_extension("json.tmp");
            let res = std::fs::write(&tmp, json).and_then(|_| std::fs::rename(&tmp, &p));
            match res {
                Ok(()) => debug!("settings saved to {}", p.display()),
                Err(e) => warn!("settings: save to {} failed: {e}", p.display()),
            }
        }
        Err(e) => warn!("settings: serialize failed: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_opts_migrate_and_round_trip() {
        // Files from before Phase 20 only have `normalize`.
        let on: Settings = serde_json::from_str(r#"{"normalize":true}"#).unwrap();
        assert_eq!(on.export_opts(), ExportOpts::default());
        let off: Settings = serde_json::from_str(r#"{"normalize":false,"out_bitrate_kbps":8000}"#).unwrap();
        let o = off.export_opts();
        assert_eq!((o.vcodec, o.container, o.bitrate_kbps), (VCodec::Source, Container::Source, Some(8000)));
        let want = ExportOpts { vcodec: VCodec::Av1, container: Container::HybridMp4, acodec: ACodec::Flac, audio_kbps: Some(256), ..Default::default() };
        let mut s = Settings::default();
        s.set_export_opts(want);
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.export_opts(), want);
    }
}
