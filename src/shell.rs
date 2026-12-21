//! Explorer integration the app manages itself (19u): the per-user
//! "Insta-cut with CutV" right-click entry, turned on or off from the setup
//! checklist / Preferences. Written with `reg.exe` under HKCU (no admin, no
//! extra crate features); the installer's uninstall removes the same keys.

use anyhow::{Context, Result, bail};
use log::{debug, info, warn};

/// Same extensions as the installer's "Cut with CutV" entry.
pub const VIDEO_EXTS: [&str; 5] = ["mp4", "mov", "avi", "mkv", "webm"];
const VERB: &str = "InstaCutCutV";

fn key(ext: &str) -> String {
    format!(r"HKCU\Software\Classes\SystemFileAssociations\.{ext}\shell\{VERB}")
}

fn reg(args: &[&str]) -> Result<()> {
    debug!("shell: reg {}", args.join(" "));
    let mut cmd = std::process::Command::new("reg");
    cmd.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd.output().context("running reg.exe")?;
    if !out.status.success() {
        bail!("reg {} failed ({}): {}", args.first().copied().unwrap_or(""), out.status,
            String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

/// Adds or removes "Insta-cut with CutV" for every video extension. Adding
/// points the verb at the running exe with `--insta "%1"`.
pub fn set_insta_menu(enabled: bool) -> Result<()> {
    info!("shell: insta-cut menu -> {enabled}");
    if enabled {
        let exe = std::env::current_exe().context("locating cutv exe")?;
        let exe = exe.display().to_string();
        let command = format!("\"{exe}\" --insta \"%1\"");
        let icon = format!("\"{exe}\",0");
        for ext in VIDEO_EXTS {
            let k = key(ext);
            reg(&["add", &k, "/ve", "/d", "Insta-cut with CutV", "/f"])?;
            reg(&["add", &k, "/v", "Icon", "/d", &icon, "/f"])?;
            reg(&["add", &format!(r"{k}\command"), "/ve", "/d", &command, "/f"])?;
        }
    } else {
        for ext in VIDEO_EXTS {
            // A missing key is fine: the goal is that it's gone.
            if let Err(e) = reg(&["delete", &key(ext), "/f"]) {
                debug!("shell: delete .{ext} entry: {e:#}");
            }
        }
    }
    Ok(())
}

/// Logs (never fails) so callers can fire and forget from the UI thread's
/// background helper.
pub fn apply_insta_menu(enabled: bool) {
    std::thread::spawn(move || {
        if let Err(e) = set_insta_menu(enabled) {
            warn!("shell: updating the Insta-cut menu failed: {e:#}");
        }
    });
}
