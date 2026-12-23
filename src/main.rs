// GUI subsystem: no console window on a standalone launch (double-click,
// context-menu "Cut with CutV", drag-a-file-onto-the-exe). Only affects
// launches with no existing console to attach to — running via `cargo run`
// or `cutv.bat` from an already-open terminal still inherits that
// terminal's stdout/stderr, so `debug!`/`RUST_LOG` logging is unaffected
// there. Either way, every session also writes its own log file to
// `%LOCALAPPDATA%\cutv\logs\` (19e: newest 10 kept, 20 MB cap each), and
// panics and startup errors are logged and shown in a message box (19d), so
// a standalone launch (no console to read) can still be debugged after the fact.
#![windows_subsystem = "windows"]

mod app;
mod crop;
mod export;
mod filmstrip;
mod formats;
mod gif;
mod icons;
mod player;
mod probe;
mod proxy;
mod settings;
mod shell;
mod thumbs;
mod updater;
mod util;

use anyhow::{ensure, Result};
use log::{debug, info};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{px, size, App, AppContext as _, Bounds, TaskExt as _, TitlebarOptions, WindowBounds, WindowOptions};

/// Per-file cap for a session log (19e). Past it, file logging stops with a
/// final line; stderr keeps going.
const LOG_CAP_BYTES: u64 = 20 * 1024 * 1024;
/// Session logs kept in the log folder (19e); older ones are deleted at startup.
const LOG_KEEP: usize = 10;

/// Writes every log line to both stderr (if a console is attached) and the
/// session log file; a failed stderr write (no console) is ignored. Stops
/// writing the file once `LOG_CAP_BYTES` is reached.
struct Tee {
    file: std::fs::File,
    written: u64,
    capped: bool,
}

impl Write for Tee {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let _ = std::io::stderr().write_all(buf);
        if !self.capped {
            if self.written + buf.len() as u64 > LOG_CAP_BYTES {
                self.capped = true;
                let _ = writeln!(self.file, "===== log size cap ({} MB) reached, file logging stopped =====", LOG_CAP_BYTES / (1024 * 1024));
            } else {
                self.file.write_all(buf)?;
                self.written += buf.len() as u64;
            }
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        let _ = std::io::stderr().flush();
        self.file.flush()
    }
}

/// `%LOCALAPPDATA%\cutv\logs` (19e). Falls back to a `logs` folder next to
/// the exe, then the temp dir, so a portable or odd setup still logs.
pub fn log_dir() -> PathBuf {
    let candidates = [
        std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("cutv").join("logs")),
        std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("logs"))),
        Some(std::env::temp_dir().join("cutv-logs")),
    ];
    for dir in candidates.into_iter().flatten() {
        if std::fs::create_dir_all(&dir).is_ok() {
            return dir;
        }
    }
    std::env::temp_dir()
}

/// Deletes all but the newest `keep - 1` session logs, making room for the
/// one about to be created. Returns how many were deleted.
fn prune_logs(dir: &Path, keep: usize) -> usize {
    let mut logs: Vec<_> = std::fs::read_dir(dir)
        .map(|rd| rd.flatten()
            .filter(|e| {
                let n = e.file_name().to_string_lossy().to_string();
                n.starts_with("cutv-") && n.ends_with(".log")
            })
            .collect())
        .unwrap_or_default();
    // Names embed a sortable timestamp, so name order is age order.
    logs.sort_by_key(|e| e.file_name());
    let excess = logs.len().saturating_sub(keep.saturating_sub(1));
    let mut removed = 0;
    for e in logs.into_iter().take(excess) {
        if std::fs::remove_file(e.path()).is_ok() { removed += 1; }
    }
    removed
}

/// Sets up env_logger (default `debug`) and a fresh per-session log file in
/// `log_dir()` (19e). Returns the log file path if it could be created;
/// always initializes stderr-only logging as a fallback if it couldn't.
fn init_logging() -> Option<PathBuf> {
    let dir = log_dir();
    let pruned = prune_logs(&dir, LOG_KEEP);
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let log_path = dir.join(format!("cutv-{stamp}-{}.log", std::process::id()));
    let file = OpenOptions::new().create(true).append(true).open(&log_path).ok();

    // Default to DEBUG so all log::debug! calls are visible.
    // Override with RUST_LOG=info for quieter output.
    let mut builder = env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("debug"),
    );

    match file {
        Some(f) => {
            builder.target(env_logger::Target::Pipe(Box::new(Tee { file: f, written: 0, capped: false })));
            builder.init();
            log::info!("===== CutV v{} session start {} =====", updater::VERSION, chrono::Local::now().format("%Y-%m-%d %H:%M:%S"));
            log_session_header(&log_path, pruned);
            Some(log_path)
        }
        None => {
            builder.init();
            log::warn!("could not create a log file in {}; logging to stderr only", dir.display());
            None
        }
    }
}

/// Diagnostics every bug report needs, at the top of each session log (19e).
fn log_session_header(log_path: &Path, pruned: usize) {
    let v = |n: u32| format!("{}.{}.{}", n >> 16, (n >> 8) & 0xff, n & 0xff);
    log::info!("log file: {} (pruned {pruned} old logs, keeping {LOG_KEEP})", log_path.display());
    log::info!("exe: {}", std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|e| format!("<unknown: {e}>")));
    log::info!("os: {} {} | cpus: {}", std::env::consts::OS, std::env::consts::ARCH,
        std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0));
    log::info!("ffmpeg libs: avutil {} avcodec {} avformat {} avfilter {} swscale {}",
        v(ffmpeg_next::util::version()), v(ffmpeg_next::codec::version()),
        v(ffmpeg_next::format::version()), v(ffmpeg_next::filter::version()),
        v(ffmpeg_next::software::scaling::version()));
    log::info!("settings: {}", settings::settings_path().map(|p| p.display().to_string()).unwrap_or_else(|| "<none>".into()));
}

/// Native error box (19d). Used for startup errors and main-thread panics,
/// where the GUI subsystem leaves no console to print to.
fn show_error(title: &str, body: &str) {
    let _ = rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title(title)
        .set_description(body)
        .set_buttons(rfd::MessageButtons::Ok)
        .show();
}

/// Logs every panic (thread, location, message, backtrace) before the default
/// unwinding continues (19d). A panic on the main (UI) thread ends the app,
/// so it also gets a message box pointing at the log.
fn install_panic_hook(log_path: Option<PathBuf>) {
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("<unnamed>").to_string();
        let msg = info.payload().downcast_ref::<&str>().map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "<non-string panic payload>".into());
        let loc = info.location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "<unknown location>".into());
        let bt = std::backtrace::Backtrace::force_capture();
        log::error!("PANIC in thread '{name}' at {loc}: {msg}\nbacktrace:\n{bt}");
        if name == "main" {
            let where_log = log_path.as_ref()
                .map(|p| format!("\n\nDetails were saved to:\n{}", p.display()))
                .unwrap_or_default();
            show_error("CutV crashed", &format!("CutV hit an unexpected error and has to close.\n\n{msg}{where_log}"));
        }
    }));
    debug!("panic hook installed");
}

fn main() {
    let log_path = init_logging();
    install_panic_hook(log_path.clone());
    if let Err(e) = run(log_path.as_deref()) {
        log::error!("startup failed: {e:#}");
        let where_log = log_path.as_ref()
            .map(|p| format!("\n\nDetails were saved to:\n{}", p.display()))
            .unwrap_or_default();
        show_error("CutV couldn't start", &format!("{e:#}{where_log}"));
        std::process::exit(1);
    }
}

fn run(log_path: Option<&Path>) -> Result<()> {
    let (path, insta_flag) = resolve_path()?;
    let info = probe::probe_video(&path)?;

    const MAX_W: u32 = 640;
    const MAX_H: u32 = 360;
    let scale = (MAX_W as f64 / info.width as f64)
        .min(MAX_H as f64 / info.height as f64)
        .min(1.0);
    let dw = (info.width  as f64 * scale) as u32;
    let dh = (info.height as f64 * scale) as u32;

    let filename = Path::new(&path)
        .file_name().unwrap_or_default()
        .to_string_lossy().to_string();

    debug!("opening: {filename}  src={}x{}  display={dw}x{dh}",
        info.width, info.height);
    if let Some(p) = log_path {
        debug!("logging to {}", p.display());
    }

    let icon = image::load_from_memory(include_bytes!("../assets/icon-256.png"))
        .map(|i| Arc::new(i.to_rgba8()))
        .map_err(|e| log::warn!("window icon decode failed: {e}"))
        .ok();
    // Restore size: the last window size (16c), else the probed display size.
    let st = settings::load();
    // Insta-cut (19u): from the right-click entry (`--insta`), or every open
    // when the setup checklist picked "open videos in Insta-cut".
    let insta = insta_flag || st.ui.open_in == settings::OpenIn::Insta;
    info!("window mode: {} (flag={insta_flag}, open_in={:?})", if insta { "insta-cut" } else { "editor" }, st.ui.open_in);
    let title = if insta {
        format!("Insta-cut · CutV v{}  —  {filename}", updater::VERSION)
    } else {
        format!("CutV v{}  —  {filename}", updater::VERSION)
    };
    let (init_w, init_h) = match (st.window_w, st.window_h) {
        (Some(w), Some(h)) if w >= 360.0 && h >= 280.0 => { debug!("restore size from settings: {w}x{h}"); (w, h) }
        _ => (dw as f32 + 300.0, dh as f32 + 255.0),
    };

    gpui_platform::application().with_assets(icons::Assets).run(move |cx: &mut App| {
        debug!("gpui app launched");
        // Restore size = the probed display size; the window opens maximized
        // (same as the egui build's post-launch Maximized command).
        let window_bounds = if insta {
            // Compact, not maximized: a quick cut shouldn't take over the screen.
            WindowBounds::Windowed(Bounds::centered(None, size(px(760.0), px(540.0)), cx))
        } else {
            WindowBounds::Maximized(Bounds::centered(None, size(px(init_w), px(init_h)), cx))
        };
        let options = WindowOptions {
            window_bounds: Some(window_bounds),
            titlebar: Some(TitlebarOptions { title: Some(title.clone().into()), ..Default::default() }),
            window_min_size: Some(size(px(360.0), px(280.0))),
            is_resizable: true,
            icon: icon.clone(),
            ..Default::default()
        };
        let (path, info) = (path.clone(), info.clone());
        cx.open_window(options, move |window, cx| {
            cx.new(|cx| app::CutvApp::new(
                path, info.duration, info.fps, info.width, info.height, insta, window, cx,
            ))
        })
        .detach_and_log_err(cx);
        // Closing the (only) window quits; sweep proxy temp files on the way out.
        cx.on_window_closed(|cx, _id| {
            debug!("window closed: cleaning up proxies and quitting");
            proxy::cleanup_all_proxies();
            cx.quit();
        })
        .detach();
        cx.activate(true);
    });
    debug!("gpui app exited");
    Ok(())
}

/// The video to open and whether `--insta` (Insta-cut, 19u) was passed.
fn resolve_path() -> Result<(String, bool)> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let insta = args.iter().any(|a| a == "--insta");
    args.retain(|a| a != "--insta");
    debug!("args: {args:?} insta={insta}");
    if let Some(p) = args.first() {
        ensure!(Path::new(p).exists(), "file not found: {p}");
        return Ok((p.clone(), insta));
    }

    // Auto-detect most recently modified video in cwd
    let exts = ["mp4", "mov", "avi", "mkv", "webm"];
    let mut files: Vec<_> = std::fs::read_dir(".")?
        .filter_map(|e| e.ok())
        .filter(|e| {
            let p = e.path();
            p.is_file()
                && p.extension()
                    .and_then(|x| x.to_str())
                    .map(|x| exts.contains(&x.to_ascii_lowercase().as_str()))
                    .unwrap_or(false)
        })
        .collect();
    files.sort_by_key(|e| e.metadata().and_then(|m| m.modified()).ok());
    files.reverse();

    match files.first() {
        Some(f) => {
            let path = f.path().to_string_lossy().to_string();
            eprintln!("Opening: {}", f.file_name().to_string_lossy());
            Ok((path, insta))
        }
        // Nothing in cwd (e.g. `cutv` from home, Start menu): ask instead of erroring.
        None => {
            debug!("no video in cwd, showing file picker");
            match rfd::FileDialog::new()
                .set_title("Open video")
                .add_filter("Video", &exts)
                .pick_file()
            {
                Some(p) => Ok((p.to_string_lossy().to_string(), insta)),
                None => {
                    debug!("file picker cancelled, exiting");
                    std::process::exit(0);
                }
            }
        }
    }
}
