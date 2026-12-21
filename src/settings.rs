//! Persistent user settings (Phase 16c): `%APPDATA%\cutv\settings.json`.
//! A missing or corrupt file falls back to defaults; every field has a
//! serde default so older/partial files still load.

use std::path::PathBuf;

use log::{debug, info, warn};
use serde::{Deserialize, Serialize};

use crate::export::ExportOpts;

pub const RECENT_MAX: usize = 10;

/// Hardware decode preference (18i). Stored only until 18d's player wiring lands.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Default)]
pub enum HwPref { #[default] Auto, On, Off }
pub const DEFAULT_TEMPLATE: &str = "{stem}_{kind}_{ts}";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub normalize: bool,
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
}

impl Default for Settings {
    fn default() -> Self {
        let o = ExportOpts::default();
        Settings {
            normalize: o.normalize,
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
        }
    }
}

impl Settings {
    pub fn export_opts(&self) -> ExportOpts {
        ExportOpts { normalize: self.normalize, fps: self.out_fps, bitrate_kbps: self.out_bitrate_kbps, height: self.out_height }
    }

    pub fn set_export_opts(&mut self, o: ExportOpts) {
        self.normalize = o.normalize;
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
