// CUTV main view (GPUI, Phase 15c). One `CutvApp` entity owns all
// playback/UI state; `render()` rebuilds the element tree from it each
// frame. A frame loop (`spawn_in` + 8 ms timer, see `new`) polls the
// `Player`, proxy/thumbnail/export threads and calls `cx.notify()` only when
// something changed. Custom drawing (video frame, timeline, crop overlay,
// speed slider) is done in `canvas()` elements; mouse drags are tracked by
// window-level move/up listeners so they keep working when the pointer
// leaves the element that started them.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use chrono::Local;
use gpui::{
    canvas, div, fill, font, point, prelude::*, px, rgb, rgba, AnyElement, App, Bounds,
    Context, CursorStyle, DispatchPhase, Div, ExternalPaths, FileDropEvent, FocusHandle,
    FontWeight, Hsla, KeyDownEvent, KeyUpEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PathBuilder, Pixels, Point, RenderImage, SharedString, Stateful, Task,
    TextAlign, TextRun, Window,
};
use log::{debug, trace, warn};

use crate::crop::{self, CropRect, Handle as CropHandle, Pt, Rf};
use crate::gif::{self, GifOutcome};
use crate::player::{DecodedFrame, Player};
use crate::proxy::spawn_proxy;
use crate::thumbs::{ThumbData, spawn_thumbs};
use crate::updater::{self, PendingUpdate};
use crate::util::{fmt_speed, fmt_tc, Waker};

// ── Palette ───────────────────────────────────────────────────────────────────

const BG:      u32 = 0x141414;
const BG_DRK:  u32 = 0x0a0a0a;
const BTN:     u32 = 0x1e1e1e;
const BTN_HV:  u32 = 0x2a2a2a;
const TXT:     u32 = 0xdddddd;
const TXT_DIM: u32 = 0x8a8a8a; // egui used 0x484848; GPUI's text rendering needs more contrast to stay legible
const C_IN:    u32 = 0x4eff91;
const C_OUT:   u32 = 0xff5050;
const SEP_CLR: u32 = 0x222222;
const MONO:    &str = "Consolas";
const UI_FONT: &str = "Segoe UI";

const TL_H:    f32 = 58.0;
const THUMB_W: f32 = 72.0;
const THUMB_H: f32 = 44.0;
const CROP_HANDLE_R: f32 = 14.0;
const SPEED_MIN: f64 = 0.1;
const SPEED_MAX: f64 = 10.0;
const HELP: &str = "Space play  ←→ ±5s  ,. ±1f  I/O in/out  M mute  Enter cut  G gif";

fn c(hex: u32) -> Hsla { rgb(hex).into() }

// ── Types ─────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Debug)]
enum Drag { In, Out, Pos, Crop(CropHandle), Speed }

enum CutResult { Done(String), Err(String) }

/// Converts the player's frame to BGRA for `RenderImage`. The ffmpeg-next
/// `Player` rewrite (Phase 15b) switches `DecodedFrame` to `bgra: Vec<u8>`;
/// once it lands this becomes `(f.bgra, f.w, f.h)`. Until then the
/// GStreamer player still hands out packed RGB24.
fn frame_to_bgra(f: DecodedFrame) -> (Vec<u8>, u32, u32) {
    let mut out = Vec::with_capacity(f.w as usize * f.h as usize * 4);
    for p in f.rgb.chunks_exact(3) {
        out.extend_from_slice(&[p[2], p[1], p[0], 0xff]);
    }
    (out, f.w, f.h)
}

/// Wraps a BGRA buffer as a GPUI image (GPUI's `RenderImage` stores BGRA
/// in an `image::RgbaImage` container, no channel swap needed).
fn bgra_image(bgra: Vec<u8>, w: u32, h: u32) -> Option<Arc<RenderImage>> {
    let buf = image::RgbaImage::from_raw(w, h, bgra)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buf)])))
}

fn pt(p: Point<Pixels>) -> Pt { Pt { x: p.x.as_f32(), y: p.y.as_f32() } }

// ── App ───────────────────────────────────────────────────────────────────────

pub struct CutvApp {
    path:     String,       // original source — used for playback (Player) and do_cut()
    duration: f64,
    fps:      f64,
    src_w:    u32,
    src_h:    u32,

    player: Player,
    video_img: Option<Arc<RenderImage>>,
    video_dims: (u32, u32),

    // Scrub proxy (short-GOP transcode, see proxy.rs): `player` plays the
    // original file until this resolves, then gets swapped to point at the
    // proxy for fast accurate seeking. Proxy temp files are swept on exit
    // (`proxy::cleanup_all_proxies`, from `Drop` and main's window-closed hook).
    pending_proxy: Arc<Mutex<Option<PathBuf>>>,
    proxy_active: Option<PathBuf>,

    // Decode throughput (frames delivered by Player::poll per second).
    frames_this_sec: u32,
    fps_window_start: Instant,
    measured_fps: f32,

    cur_t:   f64,
    in_t:    f64,
    out_t:   f64,
    muted:   bool,
    speed:      f64,
    keep_pitch: bool,
    export_opts: crate::export::ExportOpts,
    export_open: bool,
    speed_open:  bool,
    speed_closed_at: Option<Instant>, // click-outside close time, so the toggle button doesn't instantly reopen it

    thumbs:         Vec<(f64, Arc<RenderImage>)>,
    pending_thumbs: Arc<Mutex<Vec<ThumbData>>>,

    drag: Option<Drag>,
    last_mouse: Pt,

    crop_mode:  bool,
    crop_rect:  Option<CropRect>, // source-pixel coords; applies to CUT/GIF whenever Some
    crop_hover: Option<CropHandle>,

    kb_hold_dir:    i32,
    btn_hold_dir:   i32,
    frame_hold_dir: i32,
    next_hold_tick: Instant,

    status:       String,
    cut_progress: f32,
    cut_progress_shared: Arc<Mutex<f32>>,
    cut_result:   Arc<Mutex<Option<CutResult>>>,
    gif_result:   Arc<Mutex<Option<GifOutcome>>>,
    exporting:    bool, // blocks a second concurrent export
    update:       PendingUpdate,

    waker: Waker,
    dirty: Arc<AtomicBool>, // set by background threads via `waker`
    focus: FocusHandle,
    file_hover: bool,

    video_bounds:  Rc<Cell<Rf>>,
    tl_bounds:     Rc<Cell<Rf>>,
    slider_bounds: Rc<Cell<Rf>>,

    _frame_loop: Task<()>,
}

impl CutvApp {
    pub fn new(
        path: String, duration: f64, fps: f64, src_w: u32, src_h: u32,
        window: &mut Window, cx: &mut Context<Self>,
    ) -> Self {
        debug!("src {src_w}x{src_h}  fps={fps:.3}  dur={duration:.3}s");

        let dirty = Arc::new(AtomicBool::new(true));
        let d2 = dirty.clone();
        let waker: Waker = Arc::new(move || d2.store(true, Ordering::Release));

        let pending_thumbs = spawn_thumbs(path.clone(), duration, waker.clone());
        let mut player = Player::new(&path, duration, fps);
        player.set_keep_pitch(true);
        let pending_proxy = spawn_proxy(path.clone(), waker.clone());
        let update = updater::spawn_check(waker.clone());

        let focus = cx.focus_handle();
        window.focus(&focus, cx);

        // Frame loop: polls player + background results ~120x/s.
        let frame_loop = cx.spawn_in(window, async move |this, cx| {
            debug!("frame loop started");
            loop {
                cx.background_executor().timer(Duration::from_millis(8)).await;
                if this.update_in(cx, |app, window, cx| app.tick(window, cx)).is_err() {
                    debug!("frame loop: view gone, stopping");
                    break;
                }
            }
        });

        CutvApp {
            path, duration, fps, src_w, src_h,
            player,
            video_img: None,
            video_dims: (0, 0),
            pending_proxy,
            proxy_active: None,
            frames_this_sec: 0,
            fps_window_start: Instant::now(),
            measured_fps: 0.0,
            cur_t: 0.0,
            in_t: 0.0,
            out_t: duration,
            muted: false,
            speed: 1.0,
            keep_pitch: true,
            export_opts: Default::default(),
            export_open: false,
            speed_open: false,
            speed_closed_at: None,
            thumbs: Vec::new(),
            pending_thumbs,
            drag: None,
            last_mouse: Pt { x: 0.0, y: 0.0 },
            crop_mode: false,
            crop_rect: None,
            crop_hover: None,
            kb_hold_dir: 0,
            btn_hold_dir: 0,
            frame_hold_dir: 0,
            next_hold_tick: Instant::now(),
            status: HELP.into(),
            cut_progress: 0.0,
            cut_progress_shared: Arc::new(Mutex::new(0.0)),
            cut_result: Arc::new(Mutex::new(None)),
            gif_result: Arc::new(Mutex::new(None)),
            exporting: false,
            update,
            waker,
            dirty,
            focus,
            file_hover: false,
            video_bounds: Rc::new(Cell::new(Rf { x: 0.0, y: 0.0, w: 1.0, h: 1.0 })),
            tl_bounds: Rc::new(Cell::new(Rf { x: 0.0, y: 0.0, w: 1.0, h: 1.0 })),
            slider_bounds: Rc::new(Cell::new(Rf { x: 0.0, y: 0.0, w: 1.0, h: 1.0 })),
            _frame_loop: frame_loop,
        }
    }

    // ── Frame loop ────────────────────────────────────────────────────────────

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let t0 = Instant::now();
        let mut changed = self.dirty.swap(false, Ordering::AcqRel);

        if !self.focus.is_focused(window) {
            trace!("refocusing root view");
            window.focus(&self.focus, cx);
        }

        // ── Swap to the scrub proxy once it's ready ───────────────────────────
        if self.proxy_active.is_none() {
            let ready = self.pending_proxy.lock().unwrap().take();
            if let Some(proxy_path) = ready {
                debug!("swapping playback to scrub proxy: {proxy_path:?}");
                let was_playing = !self.player.paused;
                let resume_at = self.player.position;
                let mut new_player = Player::new(&proxy_path.to_string_lossy(), self.duration, self.fps);
                new_player.seek(resume_at);
                if was_playing { new_player.play(); }
                new_player.set_mute(self.muted);
                if (self.speed - 1.0).abs() > 1e-6 { new_player.set_speed(self.speed); }
                new_player.set_keep_pitch(self.keep_pitch);
                self.player = new_player;
                self.status = "Scrub proxy ready — seeking is now fast".into();
                self.proxy_active = Some(proxy_path);
                changed = true;
            }
        }

        // ── Poll player ───────────────────────────────────────────────────────
        if let Some(f) = self.player.poll() {
            let tc = Instant::now();
            let (bgra, w, h) = frame_to_bgra(f);
            if let Some(img) = bgra_image(bgra, w, h) {
                if let Some(old) = self.video_img.replace(img) {
                    cx.drop_image(old, Some(window)); // free the previous frame's atlas texture
                }
                self.video_dims = (w, h);
            }
            trace!("frame upload: {w}x{h} convert+wrap {:?}", tc.elapsed());
            self.frames_this_sec += 1;
            changed = true;
        }
        let win = self.fps_window_start.elapsed().as_secs_f64();
        if win >= 1.0 {
            self.measured_fps = self.frames_this_sec as f32 / win as f32;
            debug!("measured_fps={:.1}  paused={}", self.measured_fps, self.player.paused);
            self.frames_this_sec = 0;
            self.fps_window_start = Instant::now();
            changed = true;
        }
        // While scrubbing, the playhead follows the pointer, not the decoder.
        if self.drag != Some(Drag::Pos) && (self.cur_t - self.player.position).abs() > 1e-9 {
            self.cur_t = self.player.position;
            changed = true;
        }
        if self.player.duration > 0.0 && (self.player.duration - self.duration).abs() > 1e-9 {
            self.duration = self.player.duration;
            changed = true;
        }

        // ── Thumbnails ────────────────────────────────────────────────────────
        let new_thumbs: Vec<ThumbData> = self.pending_thumbs.lock().unwrap().drain(..).collect();
        for td in new_thumbs {
            if let Some(img) = bgra_image(td.bgra, td.w, td.h) {
                self.thumbs.push((td.t, img));
                changed = true;
            }
        }

        // ── Export progress / results ─────────────────────────────────────────
        let p = *self.cut_progress_shared.lock().unwrap();
        if p != self.cut_progress { self.cut_progress = p; changed = true; }
        let cut_done = self.cut_result.lock().unwrap().take();
        if let Some(r) = cut_done {
            self.status = match r {
                CutResult::Done(n)  => format!("Saved: {n}"),
                CutResult::Err(msg) => format!("Error: {}", msg.chars().take(80).collect::<String>()),
            };
            debug!("cut finished: {}", self.status);
            self.finish_export();
            changed = true;
        }
        let gif_done = self.gif_result.lock().unwrap().take();
        if let Some(r) = gif_done {
            self.status = match r {
                GifOutcome::Done(n)  => format!("Saved: {n}"),
                GifOutcome::Err(msg) => format!("Error: {}", msg.chars().take(80).collect::<String>()),
            };
            debug!("gif finished: {}", self.status);
            self.finish_export();
            changed = true;
        }

        // ── Frame-step hold (keys , . and the 1f buttons) ─────────────────────
        let dir = if self.kb_hold_dir != 0 { self.kb_hold_dir } else { self.btn_hold_dir };
        if self.service_frame_hold(dir) { changed = true; }

        if changed || !self.player.paused || self.drag.is_some() {
            cx.notify();
        }
        if !self.player.paused {
            trace!("tick(): TOTAL {:?}", t0.elapsed());
        }
    }

    fn finish_export(&mut self) {
        self.cut_progress = 0.0;
        *self.cut_progress_shared.lock().unwrap() = 0.0;
        self.exporting = false;
    }

    // ── Playback controls ─────────────────────────────────────────────────────

    fn toggle_play(&mut self) {
        debug!("toggle_play (paused={})", self.player.paused);
        if self.player.paused { self.player.play(); } else { self.player.pause(); }
    }

    fn seek(&mut self, t: f64) {
        let t = t.clamp(0.0, self.duration);
        debug!("seek -> {t:.3}");
        self.player.seek(t);
        self.cur_t = t; // optimistic; corrected by the next poll()
    }

    /// Hold-to-repeat frame stepping: steps once on a fresh press, then
    /// repeats at a cadence scaled to the source fps. Every step is gated
    /// on `Player::is_seeking()` — a frame-exact seek can take real time on
    /// a long-GOP source, and issuing a new one before the previous landed
    /// means nothing ever completes. Returns true if it stepped.
    fn service_frame_hold(&mut self, dir: i32) -> bool {
        if dir == 0 {
            self.frame_hold_dir = 0;
            return false;
        }
        if self.player.is_seeking() {
            return false;
        }
        let now = Instant::now();
        if self.frame_hold_dir != dir {
            debug!("frame step {dir:+} (fresh press)");
            self.frame_hold_dir = dir;
            self.player.step_frames(dir);
            self.next_hold_tick = now + Duration::from_millis(350);
            true
        } else if now >= self.next_hold_tick {
            trace!("frame step {dir:+} (held)");
            self.player.step_frames(dir);
            let interval = (2.5 / self.fps.max(1.0)).max(0.03);
            self.next_hold_tick = now + Duration::from_secs_f64(interval);
            true
        } else {
            false
        }
    }

    fn set_in(&mut self) {
        self.in_t = self.cur_t.clamp(0.0, self.out_t);
        debug!("IN = {:.3}", self.in_t);
        self.status = format!("IN  =  {}", fmt_tc(self.in_t));
    }

    fn set_out(&mut self) {
        self.out_t = self.cur_t.clamp(self.in_t, self.duration);
        debug!("OUT = {:.3}", self.out_t);
        self.status = format!("OUT  =  {}", fmt_tc(self.out_t));
    }

    fn cut_from_start(&mut self) {
        debug!("IN -> start");
        self.in_t = 0.0;
        self.status = "IN set to start".into();
    }

    fn cut_to_end(&mut self) {
        debug!("OUT -> end");
        self.out_t = self.duration;
        self.status = "OUT set to end".into();
    }

    fn toggle_mute(&mut self) {
        self.muted = !self.muted;
        debug!("mute -> {}", self.muted);
        self.player.set_mute(self.muted);
    }

    fn set_speed(&mut self, s: f64) {
        let s = s.clamp(SPEED_MIN, SPEED_MAX);
        if (s - self.speed).abs() < 1e-9 { return; }
        debug!("speed -> {s}");
        self.speed = s;
        self.player.set_speed(s);
        self.status = format!("Speed: {}×  (applies to preview and CUT/GIF export)", fmt_speed(s));
    }

    fn set_keep_pitch(&mut self, keep: bool) {
        debug!("keep_pitch -> {keep}");
        self.keep_pitch = keep;
        self.player.set_keep_pitch(keep);
        self.status = if keep {
            "Keep pitch: on".into()
        } else {
            "Keep pitch: off — pitch will shift with speed".into()
        };
    }

    /// Native file-picker → `load_video`. Blocking (native modal dialog).
    fn open_video(&mut self, window: &mut Window) {
        debug!("open: showing file picker");
        let picked = rfd::FileDialog::new()
            .set_title("Open video")
            .add_filter("Video", &["mp4", "mov", "avi", "mkv", "webm"])
            .pick_file();
        let Some(path) = picked else { debug!("open: picker cancelled"); return };
        self.open_path(path.to_string_lossy().to_string(), window);
    }

    fn open_path(&mut self, path: String, window: &mut Window) {
        match crate::probe::probe_video(&path) {
            Ok(info) => self.load_video(path, info, window),
            Err(e) => {
                warn!("open failed: {e}");
                self.status = format!("Open failed: {e}");
            }
        }
    }

    /// Swaps the app over to a newly opened video in place — same
    /// initialization `new()` does. The old `Player` is dropped; the old
    /// proxy file stays on disk (content-hash named, reused if reopened)
    /// until `proxy::cleanup_all_proxies` sweeps on exit.
    fn load_video(&mut self, path: String, info: crate::probe::VideoInfo, window: &mut Window) {
        debug!("open: {path}  {}x{}  fps={:.3}  dur={:.3}s",
            info.width, info.height, info.fps, info.duration);

        self.proxy_active = None;
        self.pending_thumbs = spawn_thumbs(path.clone(), info.duration, self.waker.clone());
        self.player = Player::new(&path, info.duration, info.fps);
        self.player.set_mute(self.muted);
        self.player.set_keep_pitch(true);
        self.pending_proxy = spawn_proxy(path.clone(), self.waker.clone());

        let filename = Path::new(&path).file_name().unwrap_or_default().to_string_lossy().to_string();
        window.set_window_title(&format!("CUTV v{}  —  {filename}", updater::VERSION));

        self.path = path;
        self.duration = info.duration;
        self.fps = info.fps;
        self.src_w = info.width;
        self.src_h = info.height;
        self.video_img = None;
        self.frames_this_sec = 0;
        self.fps_window_start = Instant::now();
        self.measured_fps = 0.0;
        self.cur_t = 0.0;
        self.in_t = 0.0;
        self.out_t = info.duration;
        self.thumbs.clear();
        self.drag = None;
        self.crop_mode = false;
        self.crop_rect = None;
        self.crop_hover = None;
        self.speed = 1.0;
        self.keep_pitch = true;
        self.frame_hold_dir = 0;
        self.status = HELP.into();
        self.cut_progress = 0.0;
        // A still-running export keeps writing to the shared slots; leave
        // them alone so its result still clears the `exporting` guard.
        if !self.exporting {
            *self.cut_progress_shared.lock().unwrap() = 0.0;
            *self.cut_result.lock().unwrap() = None;
            *self.gif_result.lock().unwrap() = None;
        }
    }

    fn toggle_crop_mode(&mut self) {
        self.crop_mode = !self.crop_mode;
        debug!("crop_mode -> {}", self.crop_mode);
        if self.crop_mode && self.crop_rect.is_none() {
            self.crop_rect = Some(CropRect::default_for(self.src_w, self.src_h));
        }
        self.status = if self.crop_mode {
            "Crop: drag handles to resize, drag inside to move".into()
        } else {
            "crop mode off — crop still applies to CUT until cleared".into()
        };
    }

    fn clear_crop(&mut self) {
        debug!("crop cleared");
        self.crop_rect = None;
        self.crop_mode = false;
        self.status = "crop cleared".into();
    }

    fn export_out_path(&self, kind: &str, ext: &str) -> String {
        let p = Path::new(&self.path);
        let stem = p.file_stem().unwrap_or_default().to_string_lossy();
        let ts_str = Local::now().format("%Y%m%d-%H%M%S").to_string();
        // p.parent() is Some("") for a bare relative filename — use ".".
        let dir = p.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
        dir.join(format!("{stem}_{kind}_{ts_str}.{ext}")).to_string_lossy().to_string()
    }

    /// Shared pre-checks for CUT/GIF. Returns false (with status set) if
    /// the export must not start.
    fn export_precheck(&mut self) -> bool {
        if self.exporting {
            debug!("export ignored: another export is still running");
            self.status = "An export is already running".into();
            return false;
        }
        if self.out_t - self.in_t < 0.1 {
            debug!("export ignored: IN/OUT too close");
            self.status = "IN/OUT too close (< 0.1 s)".into();
            return false;
        }
        if !self.player.paused { self.player.pause(); }
        true
    }

    fn do_gif(&mut self) {
        if !self.export_precheck() { return; }
        let out_path = self.export_out_path("gif", "gif");
        debug!("gif  [{:.3} → {:.3}]  -> {out_path}", self.in_t, self.out_t);
        self.status = format!("Exporting GIF → {}", Path::new(&out_path).file_name()
            .unwrap_or_default().to_string_lossy());
        *self.cut_progress_shared.lock().unwrap() = 0.0;
        self.exporting = true;

        gif::spawn_gif_export(
            self.path.clone(), self.in_t, self.out_t,
            self.src_w, self.src_h, self.crop_rect, self.speed,
            out_path, self.cut_progress_shared.clone(),
            self.gif_result.clone(), self.waker.clone(),
        );
    }

    fn cut_ext(&self) -> String {
        // Normalized exports are always H.264 + AAC in an .mp4.
        if self.export_opts.normalize { "mp4".to_string() }
        else { Path::new(&self.path).extension().unwrap_or_default().to_string_lossy().to_string() }
    }

    fn do_cut(&mut self) {
        if !self.export_precheck() { return; }
        let out_path = self.export_out_path("cut", &self.cut_ext());
        self.spawn_cut(out_path, false);
    }

    /// Audio-only cut (unwired WIP carried over from the egui version: no
    /// button or shortcut calls it yet). Same flow as `do_cut`, but runs
    /// `export::cut_audio`.
    #[allow(dead_code)]
    fn do_cut_audio(&mut self) {
        if !self.export_precheck() { return; }
        let out_path = self.export_out_path("cut", &self.cut_ext());
        self.spawn_cut(out_path, true);
    }

    fn spawn_cut(&mut self, out_path: String, audio_only: bool) {
        debug!("cut  [{:.3} → {:.3}] audio_only={audio_only}  -> {out_path}", self.in_t, self.out_t);
        self.status = format!("Cutting → {}", Path::new(&out_path).file_name()
            .unwrap_or_default().to_string_lossy());

        let path        = self.path.clone();
        let in_t        = self.in_t;
        let out_t       = self.out_t;
        let speed       = self.speed;
        let keep_pitch  = self.keep_pitch;
        let crop_rect   = self.crop_rect;
        let export_opts = self.export_opts;
        let cut_result  = self.cut_result.clone();
        let cut_progress = self.cut_progress_shared.clone();
        let waker       = self.waker.clone();
        *cut_progress.lock().unwrap() = 0.0;
        self.exporting = true;

        thread::spawn(move || {
            debug!(
                "ffmpeg-next cut: {path} [{in_t:.3} → {out_t:.3}] crop={crop_rect:?} \
                 speed={speed} keep_pitch={keep_pitch} opts={export_opts:?} -> {out_path}"
            );
            let progress_waker = waker.clone();
            let progress_shared = cut_progress.clone();
            let on_progress = move |frac: f32| {
                *progress_shared.lock().unwrap() = frac;
                (progress_waker)();
            };
            let result = if audio_only {
                crate::export::cut_audio(&path, &out_path, in_t, out_t, speed, keep_pitch, export_opts, on_progress)
            } else {
                crate::export::cut_video(&path, &out_path, in_t, out_t, crop_rect, speed, keep_pitch, export_opts, on_progress)
            };
            let result = match result {
                Ok(()) => {
                    let name = Path::new(&out_path).file_name().unwrap_or_default().to_string_lossy().to_string();
                    debug!("cut done: {name}");
                    CutResult::Done(name)
                }
                Err(e) => {
                    warn!("cut failed: {e:#}");
                    CutResult::Err(format!("{e:#}"))
                }
            };
            *cut_result.lock().unwrap() = Some(result);
            (waker)();
        });
    }

    // ── Input ─────────────────────────────────────────────────────────────────

    fn on_key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let ks = &ev.keystroke;
        if ks.modifiers.control || ks.modifiers.alt || ks.modifiers.platform {
            trace!("key {} ignored (modifier held)", ks.key);
            return;
        }
        // There are no text inputs in this UI (the bitrate field is a
        // stepper), but the Export modal still swallows shortcuts while open.
        if self.export_open {
            if ks.key == "escape" || ks.key == "enter" {
                debug!("export settings closed via {}", ks.key);
                self.export_open = false;
                cx.notify();
            } else {
                trace!("key {} ignored: export settings open", ks.key);
            }
            return;
        }
        debug!("key down: {} held={}", ks.key, ev.is_held);
        match ks.key.as_str() {
            "space"  => self.toggle_play(),
            "left"   => { let t = self.cur_t - 5.0; self.seek(t); }
            "right"  => { let t = self.cur_t + 5.0; self.seek(t); }
            ","      => self.kb_hold_dir = -1,
            "."      => self.kb_hold_dir = 1,
            "i"      => self.set_in(),
            "o"      => self.set_out(),
            "m"      => self.toggle_mute(),
            "enter"  => self.do_cut(),
            "g"      => self.do_gif(),
            "escape" => self.speed_open = false,
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn on_key_up(&mut self, ev: &KeyUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let key = ev.keystroke.key.as_str();
        if (key == "," && self.kb_hold_dir == -1) || (key == "." && self.kb_hold_dir == 1) {
            debug!("frame-step key released: {key}");
            self.kb_hold_dir = 0;
            cx.notify();
        }
    }

    fn tl_hit(&self, x: f32, w: f32) -> Drag {
        let in_x  = (self.in_t  / self.duration) as f32 * w;
        let out_x = (self.out_t / self.duration) as f32 * w;
        if (x - in_x).abs() < 10.0 { Drag::In }
        else if (x - out_x).abs() < 10.0 { Drag::Out }
        else { Drag::Pos }
    }

    fn timeline_t(&self, p: Pt) -> f64 {
        let b = self.tl_bounds.get();
        let x = (p.x - b.x).clamp(0.0, b.w);
        (x / b.w.max(1.0)) as f64 * self.duration
    }

    fn timeline_down(&mut self, p: Pt) {
        let b = self.tl_bounds.get();
        let hit = self.tl_hit(p.x - b.x, b.w);
        debug!("timeline press at x={:.0} -> {hit:?}", p.x - b.x);
        self.drag = Some(hit);
        self.apply_timeline_drag(p, true);
    }

    /// The playhead follows the pointer immediately, but a new seek is only
    /// issued once the previous one has landed (`is_seeking()` gate) — a
    /// fast drag generates far more moves than seeks can complete.
    fn apply_timeline_drag(&mut self, p: Pt, force_seek: bool) {
        let t = self.timeline_t(p);
        match self.drag {
            Some(Drag::In)  => { self.in_t  = t.clamp(0.0, self.out_t); }
            Some(Drag::Out) => { self.out_t = t.clamp(self.in_t, self.duration); }
            Some(Drag::Pos) => {
                self.cur_t = t;
                if force_seek || !self.player.is_seeking() {
                    self.player.seek(t);
                } else {
                    trace!("scrub seek skipped: previous seek still in flight");
                }
            }
            _ => {}
        }
    }

    fn video_rect(&self) -> Rf {
        letterbox(self.video_bounds.get(), self.src_w, self.src_h)
    }

    fn video_down(&mut self, p: Pt) {
        if !self.crop_mode { return; }
        let Some(r) = self.crop_rect else { return };
        let canvas = self.video_rect();
        let h = crop::hit_test(crop::to_canvas(canvas, self.src_w, self.src_h, r), p, CROP_HANDLE_R);
        debug!("crop drag start at ({:.0},{:.0}) -> {h:?}", p.x, p.y);
        if let Some(h) = h {
            self.drag = Some(Drag::Crop(h));
            self.last_mouse = p;
        }
    }

    fn speed_from_slider(&mut self, p: Pt) {
        let b = self.slider_bounds.get();
        let frac = ((p.x - b.x) / b.w.max(1.0)).clamp(0.0, 1.0) as f64;
        let s = SPEED_MIN * (SPEED_MAX / SPEED_MIN).powf(frac);
        self.set_speed((s * 100.0).round() / 100.0);
    }

    fn global_mouse_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let p = pt(ev.position);
        match self.drag {
            Some(Drag::In | Drag::Out | Drag::Pos) => { self.apply_timeline_drag(p, false); cx.notify(); }
            Some(Drag::Crop(h)) => {
                if let Some(mut r) = self.crop_rect {
                    let canvas = self.video_rect();
                    let d = Pt { x: p.x - self.last_mouse.x, y: p.y - self.last_mouse.y };
                    let delta = crop::canvas_to_source_delta(canvas, self.src_w, self.src_h, d);
                    crop::apply_drag(&mut r, h, delta, self.src_w as f32, self.src_h as f32);
                    r.clamp_to(self.src_w as f32, self.src_h as f32);
                    self.crop_rect = Some(r);
                }
                self.last_mouse = p;
                cx.notify();
            }
            Some(Drag::Speed) => { self.speed_from_slider(p); cx.notify(); }
            None => {
                if self.crop_mode {
                    let hover = self.crop_rect.and_then(|r| {
                        let canvas = self.video_rect();
                        crop::hit_test(crop::to_canvas(canvas, self.src_w, self.src_h, r), p, CROP_HANDLE_R)
                    });
                    if hover != self.crop_hover {
                        trace!("crop hover -> {hover:?}");
                        self.crop_hover = hover;
                        cx.notify();
                    }
                }
            }
        }
    }

    fn global_mouse_up(&mut self, _ev: &MouseUpEvent, cx: &mut Context<Self>) {
        if self.btn_hold_dir != 0 {
            debug!("frame-step button released");
            self.btn_hold_dir = 0;
        }
        if let Some(d) = self.drag.take() {
            debug!("drag end: {d:?}");
            if d == Drag::Pos {
                // Land exactly on the intended frame once the scrub ends.
                self.seek(self.cur_t);
            }
            cx.notify();
        }
    }

    fn file_drop_event(&mut self, ev: &FileDropEvent, cx: &mut Context<Self>) {
        let hover = matches!(ev, FileDropEvent::Entered { .. } | FileDropEvent::Pending { .. });
        if hover != self.file_hover {
            debug!("file drag hover -> {hover}");
            self.file_hover = hover;
            cx.notify();
        }
    }
}

impl Drop for CutvApp {
    fn drop(&mut self) {
        debug!("CutvApp dropped: cleaning up proxies");
        crate::proxy::cleanup_all_proxies();
    }
}

/// Fits `src_w`x`src_h` inside `outer`, centered, aspect preserved.
fn letterbox(outer: Rf, src_w: u32, src_h: u32) -> Rf {
    let scale = (outer.w / src_w.max(1) as f32).min(outer.h / src_h.max(1) as f32);
    let (w, h) = (src_w as f32 * scale, src_h as f32 * scale);
    Rf { x: outer.x + (outer.w - w) / 2.0, y: outer.y + (outer.h - h) / 2.0, w, h }
}

// ── Rendering ─────────────────────────────────────────────────────────────────

impl Render for CutvApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();

        // Window-level listeners for drags / file-drop hover: registered in a
        // canvas paint so they see every event, wherever the pointer is.
        let global = canvas(|_, _, _| (), move |_, _, window, _cx| {
            let t = this.clone();
            window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _w, cx| {
                if phase == DispatchPhase::Bubble {
                    let _ = t.update(cx, |app, cx| app.global_mouse_move(ev, cx));
                }
            });
            let t = this.clone();
            window.on_mouse_event(move |ev: &MouseUpEvent, phase, _w, cx| {
                if phase == DispatchPhase::Bubble {
                    let _ = t.update(cx, |app, cx| app.global_mouse_up(ev, cx));
                }
            });
            let t = this.clone();
            window.on_mouse_event(move |ev: &FileDropEvent, phase, _w, cx| {
                if phase == DispatchPhase::Capture {
                    let _ = t.update(cx, |app, cx| app.file_drop_event(ev, cx));
                }
            });
        })
        .absolute()
        .size_full();

        let mut root = div()
            .id("root")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_key_up(cx.listener(Self::on_key_up))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.file_hover = false;
                if let Some(p) = paths.paths().first() {
                    let p = p.to_string_lossy().to_string();
                    debug!("dropped file: {p}");
                    this.open_path(p, window);
                }
                cx.notify();
            }))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(c(BG))
            .text_color(c(TXT))
            .font_family(UI_FONT)
            .child(global)
            .child(self.render_video(cx))
            .child(self.render_timeline(cx))
            .child(hsep())
            .child(self.render_timecodes())
            .child(hsep())
            .child(self.render_transport(cx))
            .child(hsep())
            .child(self.render_edit_row(cx))
            .child(hsep())
            .child(self.render_progress())
            .child(self.render_status(cx));

        if self.speed_open { root = root.child(self.render_speed_popup(cx)); }
        if self.export_open { root = root.child(self.render_export_modal(cx)); }
        if self.file_hover {
            root = root.child(
                div().absolute().size_full().bg(rgba(0x000000be)).p(px(14.0)).child(
                    div().size_full().border(px(3.0)).border_color(c(C_IN)).rounded(px(14.0))
                        .flex().items_center().justify_center()
                        .text_size(px(26.0)).text_color(c(TXT))
                        .child("Drop video to open"),
                ),
            );
        }
        root
    }
}

fn hsep() -> Div { div().h(px(1.0)).w_full().flex_none().bg(c(SEP_CLR)) }

/// Plain dark button. `fg` is the label colour.
fn btn(id: &'static str, label: impl Into<SharedString>, fg: u32, h: f32) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .h(px(h))
        .px(px(10.0))
        .rounded(px(3.0))
        .bg(c(BTN))
        .hover(|s| s.bg(c(BTN_HV)))
        .cursor(CursorStyle::PointingHand)
        .text_size(px(11.0))
        .text_color(c(fg))
        .child(label.into())
}

/// Selectable option chip used in the Export settings modal.
fn chip(id: impl Into<gpui::ElementId>, label: impl Into<SharedString>, selected: bool) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(10.0))
        .py(px(5.0))
        .rounded(px(3.0))
        .bg(c(if selected { 0x2e7d32 } else { BTN }))
        .hover(move |s| s.bg(c(if selected { 0x388e3c } else { BTN_HV })))
        .cursor(CursorStyle::PointingHand)
        .text_size(px(14.0))
        .text_color(c(TXT))
        .child(label.into())
}

#[allow(clippy::too_many_arguments)]
fn paint_text(window: &mut Window, cx: &mut App, s: &str, size_px: f32, color: Hsla, family: &str, x: f32, y: f32, right_align: bool) {
    let run = TextRun {
        len: s.len(), font: font(SharedString::from(family.to_string())), color,
        background_color: None, underline: None, strikethrough: None,
    };
    let line = window.text_system().shape_line(SharedString::from(s.to_string()), px(size_px), &[run], None);
    let x = if right_align { x - line.width.as_f32() } else { x };
    let _ = line.paint(point(px(x), px(y)), px(size_px * 1.3), TextAlign::Left, None, window, cx);
}

fn tri(window: &mut Window, a: (f32, f32), b: (f32, f32), c3: (f32, f32), color: Hsla) {
    let mut pb = PathBuilder::fill();
    pb.move_to(point(px(a.0), px(a.1)));
    pb.line_to(point(px(b.0), px(b.1)));
    pb.line_to(point(px(c3.0), px(c3.1)));
    pb.close();
    if let Ok(path) = pb.build() {
        window.paint_path(path, color);
    }
}

fn rquad(r: Rf, radius: f32, color: Hsla) -> gpui::PaintQuad {
    gpui::quad(r.to_bounds(), px(radius), color, px(0.0), gpui::transparent_black(), gpui::BorderStyle::Solid)
}

impl CutvApp {
    fn render_video(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let bounds_cell = self.video_bounds.clone();
        let img = self.video_img.clone();
        let (src_w, src_h) = (self.src_w, self.src_h);
        let crop = if self.crop_mode { self.crop_rect } else { None };
        let active = if let Some(Drag::Crop(h)) = self.drag { Some(h) } else { self.crop_hover };

        let surface = canvas(
            move |b: Bounds<Pixels>, _, _| { bounds_cell.set(Rf::from_bounds(b)); },
            move |b, _, window, cx| {
                let rect = letterbox(Rf::from_bounds(b), src_w, src_h);
                if let Some(img) = img {
                    let rb = rect.to_bounds();
                    if let Err(e) = window.paint_image(rb, rb, px(0.0).into(), img, 0, false) {
                        warn!("paint_image failed: {e}");
                    }
                }
                if let Some(r) = crop {
                    let cc = crop::to_canvas(rect, src_w, src_h, r);
                    crop::paint(window, cx, rect, cc, c(C_IN), active);
                }
            },
        )
        .absolute()
        .size_full();

        let cursor = match (self.crop_mode, self.drag, self.crop_hover) {
            (true, Some(Drag::Crop(h)), _) => crop::cursor_for(h),
            (true, _, Some(h)) => crop::cursor_for(h),
            _ => CursorStyle::Arrow,
        };

        let mut v = div()
            .id("video")
            .relative()
            .flex_1()
            .min_h(px(50.0))
            .w_full()
            .overflow_hidden()
            .bg(c(BG_DRK))
            .cursor(cursor)
            .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                this.video_down(pt(ev.position));
                cx.notify();
            }))
            .child(surface);
        if self.video_img.is_some() {
            v = v.child(
                div().absolute().top(px(6.0)).left(px(8.0))
                    .font_family(MONO).text_size(px(11.0)).text_color(rgba(0xffffffa0))
                    .child(format!("{:.0} fps  ·  decode {}x{}", self.measured_fps, self.video_dims.0, self.video_dims.1)),
            );
        }
        v
    }

    fn render_timeline(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let bounds_cell = self.tl_bounds.clone();
        let thumbs = self.thumbs.clone();
        let (dur, in_t, out_t, pos) = (self.duration.max(1e-6), self.in_t, self.out_t, self.cur_t);

        let paint = canvas(
            move |b: Bounds<Pixels>, _, _| { bounds_cell.set(Rf::from_bounds(b)); },
            move |b, _, window, cx| {
                let r = Rf::from_bounds(b);
                let tx = |t: f64| r.x + (t / dur) as f32 * r.w;
                window.paint_quad(fill(b, c(BG_DRK)));
                for (t, img) in thumbs {
                    let x0 = (tx(t) - THUMB_W / 2.0).clamp(r.x, (r.right() - THUMB_W).max(r.x));
                    let tb = Rf { x: x0, y: r.y, w: THUMB_W, h: THUMB_H }.to_bounds();
                    let _ = window.paint_image(tb, tb, px(0.0).into(), img, 0, false);
                }
                let (in_x, out_x) = (tx(in_t), tx(out_t));
                let dim = rgba(0x00000078);
                window.paint_quad(fill(Rf { x: r.x, y: r.y, w: (in_x - r.x).max(0.0), h: r.h }.to_bounds(), dim));
                window.paint_quad(fill(Rf { x: out_x, y: r.y, w: (r.right() - out_x).max(0.0), h: r.h }.to_bounds(), dim));

                for (x, col, left, label) in [(in_x, C_IN, true, "IN"), (out_x, C_OUT, false, "OUT")] {
                    let col = c(col);
                    window.paint_quad(fill(Rf { x: x - 1.0, y: r.y, w: 2.0, h: r.h }.to_bounds(), col));
                    let dx = if left { 8.0 } else { -8.0 };
                    tri(window, (x, r.y), (x + dx, r.y), (x, r.y + 11.0), col);
                    let lx = if left { x + 4.0 } else { x - 4.0 };
                    paint_text(window, cx, label, 9.0, col, UI_FONT, lx, r.y + 13.0, !left);
                }

                let ph = tx(pos);
                window.paint_quad(fill(Rf { x: ph - 0.5, y: r.y, w: 1.0, h: r.h }.to_bounds(), gpui::white()));
                tri(window, (ph - 5.0, r.y), (ph + 5.0, r.y), (ph, r.y + 9.0), gpui::white());
            },
        )
        .absolute()
        .size_full();

        div()
            .id("timeline")
            .relative()
            .flex_none()
            .h(px(TL_H))
            .w_full()
            .cursor(CursorStyle::PointingHand)
            .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                this.timeline_down(pt(ev.position));
                cx.notify();
            }))
            .child(paint)
    }

    fn render_timecodes(&self) -> impl IntoElement {
        div()
            .relative()
            .flex_none()
            .h(px(36.0))
            .w_full()
            .font_family(MONO)
            .child(div().absolute().size_full().flex().items_center().justify_center()
                .text_size(px(16.0)).text_color(c(TXT)).child(fmt_tc(self.cur_t)))
            .child(div().absolute().left(px(14.0)).top(px(0.0)).h_full().flex().items_center()
                .text_size(px(11.0)).text_color(c(C_IN)).child(format!("IN  {}", fmt_tc(self.in_t))))
            .child(div().absolute().right(px(12.0)).top(px(0.0)).h_full().flex().items_center().gap(px(14.0))
                .text_size(px(11.0))
                .child(div().text_color(c(C_OUT)).child(format!("OUT  {}", fmt_tc(self.out_t))))
                .child(div().text_color(c(TXT_DIM)).child(format!("/ {}", fmt_tc(self.duration)))))
    }

    fn render_transport(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let playing = !self.player.paused;
        div()
            .flex_none()
            .h(px(50.0))
            .w_full()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(4.0))
            .child(btn("t_start", "|◀", TXT, 36.0).on_click(cx.listener(|this, _, _, cx| {
                debug!("transport: to start"); this.seek(0.0); cx.notify();
            })))
            .child(btn("t_back5", "◀◀", TXT, 36.0).on_click(cx.listener(|this, _, _, cx| {
                debug!("transport: -5s"); let t = this.cur_t - 5.0; this.seek(t); cx.notify();
            })))
            .child(btn("t_back1", "◀ 1f", TXT, 36.0).on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                debug!("transport: -1f pressed"); this.btn_hold_dir = -1; cx.notify();
            })))
            .child(
                btn("t_play", if playing { "⏸  Pause" } else { "▶  Play" }, TXT, 36.0)
                    .w(px(88.0)).text_size(px(13.0)).font_weight(FontWeight::BOLD)
                    .on_click(cx.listener(|this, _, _, cx| { this.toggle_play(); cx.notify(); })),
            )
            .child(btn("t_fwd1", "1f ▶", TXT, 36.0).on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                debug!("transport: +1f pressed"); this.btn_hold_dir = 1; cx.notify();
            })))
            .child(btn("t_fwd5", "▶▶", TXT, 36.0).on_click(cx.listener(|this, _, _, cx| {
                debug!("transport: +5s"); let t = this.cur_t + 5.0; this.seek(t); cx.notify();
            })))
            .child(btn("t_end", "▶|", TXT, 36.0).on_click(cx.listener(|this, _, _, cx| {
                debug!("transport: to end"); let d = this.duration; this.seek(d); cx.notify();
            })))
    }

    fn render_edit_row(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let speed_fg = if (self.speed - 1.0).abs() > 1e-6 { TXT } else { TXT_DIM };
        let export_custom = self.export_opts != Default::default();
        let crop_fg = if self.crop_mode { TXT } else if self.crop_rect.is_some() { C_IN } else { TXT_DIM };
        let (mute_lbl, mute_fg) = if self.muted { ("Muted", C_OUT) } else { ("Sound", TXT_DIM) };

        let left = div().flex().items_center().gap(px(2.0))
            .child(btn("e_in", "[ Set IN", C_IN, 34.0).on_click(cx.listener(|this, _, _, cx| { this.set_in(); cx.notify(); })))
            .child(btn("e_out", "Set OUT ]", C_OUT, 34.0).on_click(cx.listener(|this, _, _, cx| { this.set_out(); cx.notify(); })))
            .child(btn("e_from", "◀ From Start", TXT_DIM, 34.0).on_click(cx.listener(|this, _, _, cx| { this.cut_from_start(); cx.notify(); })))
            .child(btn("e_to", "To End ▶", TXT_DIM, 34.0).on_click(cx.listener(|this, _, _, cx| { this.cut_to_end(); cx.notify(); })));

        let right = div().flex().items_center().gap(px(4.0))
            .child(btn("e_open", "📂 Open", TXT_DIM, 34.0).on_click(cx.listener(|this, _, window, cx| {
                debug!("Open clicked"); this.open_video(window); cx.notify();
            })))
            .child(btn("e_crop", "⬚ CROP", crop_fg, 34.0)
                .on_click(cx.listener(|this, _, _, cx| { this.toggle_crop_mode(); cx.notify(); }))
                .on_mouse_down(MouseButton::Right, cx.listener(|this, _, _, cx| { this.clear_crop(); cx.notify(); })))
            .child(btn("e_gif", "GIF", TXT_DIM, 34.0).on_click(cx.listener(|this, _, _, cx| {
                debug!("GIF clicked"); this.do_gif(); cx.notify();
            })))
            .child(btn("e_mute", mute_lbl, mute_fg, 34.0).on_click(cx.listener(|this, _, _, cx| { this.toggle_mute(); cx.notify(); })))
            .child(btn("e_export", "⚙ Export", if self.export_open || export_custom { TXT } else { TXT_DIM }, 34.0)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.export_open = !this.export_open;
                    debug!("export settings open -> {}", this.export_open);
                    cx.notify();
                })))
            .child(btn("e_speed", format!("{}×", fmt_speed(self.speed)), speed_fg, 34.0)
                .on_click(cx.listener(|this, _, _, cx| {
                    let just_closed = this.speed_closed_at.is_some_and(|t| t.elapsed() < Duration::from_millis(250));
                    this.speed_open = !this.speed_open && !just_closed;
                    debug!("speed popup open -> {}", this.speed_open);
                    cx.notify();
                })))
            .child(btn("e_cut", "✂  CUT", 0x111111, 34.0)
                .w(px(74.0)).bg(c(0xeeeeee)).hover(|s| s.bg(c(0xffffff)))
                .text_size(px(13.0)).font_weight(FontWeight::BOLD)
                .on_click(cx.listener(|this, _, _, cx| { debug!("CUT clicked"); this.do_cut(); cx.notify(); })));

        div()
            .flex_none()
            .h(px(40.0))
            .w_full()
            .pt(px(6.0))
            .px(px(10.0))
            .flex()
            .items_start()
            .justify_between()
            .child(left)
            .child(right)
    }

    fn render_speed_popup(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let bounds_cell = self.slider_bounds.clone();
        let frac = ((self.speed / SPEED_MIN).ln() / (SPEED_MAX / SPEED_MIN).ln()).clamp(0.0, 1.0) as f32;
        let slider = canvas(
            move |b: Bounds<Pixels>, _, _| { bounds_cell.set(Rf::from_bounds(b)); },
            move |b, _, window, _| {
                let r = Rf::from_bounds(b);
                let cy = r.cy();
                window.paint_quad(rquad(Rf { x: r.x, y: cy - 2.0, w: r.w, h: 4.0 }, 2.0, c(BTN_HV)));
                window.paint_quad(rquad(Rf { x: r.x, y: cy - 2.0, w: r.w * frac, h: 4.0 }, 2.0, c(C_IN)));
                let kx = r.x + r.w * frac;
                window.paint_quad(rquad(Rf { x: kx - 7.0, y: cy - 7.0, w: 14.0, h: 14.0 }, 7.0, c(TXT)));
            },
        )
        .size_full();

        div()
            .id("speed_popup")
            .occlude()
            .absolute()
            .right(px(90.0))
            .bottom(px(75.0))
            .w(px(220.0))
            .p(px(10.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .bg(c(BG))
            .border_1()
            .border_color(c(0x333333))
            .rounded(px(4.0))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                if this.speed_open && this.drag != Some(Drag::Speed) {
                    debug!("speed popup closed (click outside)");
                    this.speed_open = false;
                    this.speed_closed_at = Some(Instant::now());
                    cx.notify();
                }
            }))
            .child(div().text_size(px(10.0)).text_color(c(TXT_DIM)).child("Speed (preview + export)"))
            .child(
                div().flex().items_center().gap(px(8.0))
                    .child(
                        div().id("speed_slider").h(px(20.0)).flex_1().cursor(CursorStyle::PointingHand)
                            .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                debug!("speed slider pressed");
                                this.drag = Some(Drag::Speed);
                                this.speed_from_slider(pt(ev.position));
                                cx.notify();
                            }))
                            .child(slider),
                    )
                    .child(div().w(px(48.0)).font_family(MONO).text_size(px(11.0)).child(format!("{:.2}×", self.speed))),
            )
            .child(
                div().id("keep_pitch").flex().items_center().gap(px(6.0)).cursor(CursorStyle::PointingHand)
                    .text_size(px(12.0))
                    .child(div().w(px(14.0)).h(px(14.0)).rounded(px(2.0)).border_1().border_color(c(TXT_DIM))
                        .bg(c(if self.keep_pitch { C_IN } else { BTN })))
                    .child("Keep pitch")
                    .on_click(cx.listener(|this, _, _, cx| { let k = !this.keep_pitch; this.set_keep_pitch(k); cx.notify(); })),
            )
            .child(btn("speed_reset", "Reset to 1×", TXT, 24.0).on_click(cx.listener(|this, _, _, cx| {
                this.set_speed(1.0); cx.notify();
            })))
    }

    fn render_export_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        type Opts = crate::export::ExportOpts;
        let o = self.export_opts;
        let (src_fps, src_h) = (self.fps, self.src_h);
        let hint = |t: &'static str| div().text_size(px(13.0)).text_color(c(0x9a9a9a)).child(t);
        let section = |t: &'static str| div().text_size(px(16.0)).font_weight(FontWeight::BOLD).child(t);
        let label = |t: &'static str| div().w(px(130.0)).flex_none().text_size(px(15.0)).child(t);
        let sep = || div().h(px(1.0)).w_full().bg(c(0x333333));
        let set = |f: Box<dyn Fn(&mut Opts)>| {
            cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                f(&mut this.export_opts);
                debug!("export opts -> {:?}", this.export_opts);
                cx.notify();
            })
        };

        // Resolution (target height, aspect kept)
        let mut res = div().flex().flex_wrap().gap(px(6.0))
            .child(chip("res_src", format!("Source ({src_h}p)"), o.height.is_none()).on_click(set(Box::new(|o| o.height = None))));
        for (i, p) in [2160u32, 1440, 1080, 720, 480, 360, 240].into_iter().enumerate() {
            res = res.child(chip(("res", i), format!("{p}p"), o.height == Some(p)).on_click(set(Box::new(move |o| o.height = Some(p)))));
        }
        // Framerate
        let mut fr = div().flex().flex_wrap().gap(px(6.0))
            .child(chip("fps_src", format!("Source ({src_fps:.0} fps)"), o.fps.is_none()).on_click(set(Box::new(|o| o.fps = None))));
        for (i, f) in [60.0f64, 50.0, 30.0, 25.0, 24.0, 15.0].into_iter().enumerate() {
            fr = fr.child(chip(("fps", i), format!("{f:.0}"), o.fps == Some(f)).on_click(set(Box::new(move |o| o.fps = Some(f)))));
        }
        // Bitrate: Automatic / Custom + stepper (this UI has no free text entry)
        let mut br = div().flex().items_center().gap(px(6.0))
            .child(chip("br_auto", "Automatic", o.bitrate_kbps.is_none()).on_click(set(Box::new(|o| o.bitrate_kbps = None))))
            .child(chip("br_custom", "Custom", o.bitrate_kbps.is_some()).on_click(set(Box::new(|o| {
                if o.bitrate_kbps.is_none() { o.bitrate_kbps = Some(8000); }
            }))));
        if let Some(b) = o.bitrate_kbps {
            let step = |delta: i64| -> Box<dyn Fn(&mut Opts)> {
                Box::new(move |o: &mut Opts| {
                    if let Some(b) = &mut o.bitrate_kbps {
                        let mult = if *b >= 20_000 { 5 } else { 1 };
                        *b = (*b as i64 + delta * mult).clamp(100, 200_000) as _;
                    }
                })
            };
            br = br
                .child(chip("br_dec", "−", false).on_click(set(step(-500))))
                .child(div().w(px(100.0)).text_size(px(15.0)).font_family(MONO).flex().justify_center().child(format!("{b} kbps")))
                .child(chip("br_inc", "+", false).on_click(set(step(500))));
        }

        let normalize_row = div().id("normalize").flex().items_center().gap(px(8.0)).cursor(CursorStyle::PointingHand)
            .text_size(px(15.0))
            .child(div().w(px(16.0)).h(px(16.0)).rounded(px(2.0)).border_1().border_color(c(TXT_DIM))
                .bg(c(if o.normalize { C_IN } else { BTN })))
            .child("Normalize codecs")
            .on_click(set(Box::new(|o| o.normalize = !o.normalize)));
        let reset = set(Box::new(|o| *o = Default::default()));

        let panel = div()
            .id("export_panel")
            .occlude()
            .w(px(520.0))
            .p(px(18.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .bg(c(BG))
            .border_1()
            .border_color(c(0x333333))
            .rounded(px(6.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(div().text_size(px(18.0)).font_weight(FontWeight::BOLD).child("Export settings"))
            .child(section("Compatibility"))
            .child(normalize_row)
            .child(hint(if o.normalize {
                "Output is always H.264 video + AAC audio in an .mp4, so it plays everywhere. Recommended."
            } else {
                "Keeps the source's own video codec and container. Some players may not open the result."
            }))
            .child(sep())
            .child(section("Video"))
            .child(div().flex().gap(px(16.0)).child(label("Resolution")).child(res))
            .child(div().flex().gap(px(16.0)).child(label("Framerate")).child(fr))
            .child(div().flex().gap(px(16.0)).child(label("Quality / bitrate")).child(br))
            .child(hint("Leave on \"Source\" / Automatic for the best quality-to-size match."))
            .child(sep())
            .child(
                div().flex().justify_between()
                    .child(btn("export_reset", "Reset to defaults", TXT, 34.0).text_size(px(15.0)).on_click(reset))
                    .child(btn("export_done", "Done", TXT, 34.0).w(px(100.0)).text_size(px(15.0)).font_weight(FontWeight::BOLD)
                        .on_click(cx.listener(|this, _, _, cx| {
                            debug!("export settings: Done");
                            this.export_open = false;
                            cx.notify();
                        }))),
            );

        div()
            .id("export_backdrop")
            .occlude()
            .absolute()
            .size_full()
            .bg(rgba(0x00000080))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                debug!("export settings closed (backdrop click)");
                this.export_open = false;
                cx.notify();
            }))
            .child(panel)
    }

    fn render_progress(&self) -> impl IntoElement {
        let frac = self.cut_progress.clamp(0.0, 1.0);
        div().flex_none().h(px(3.0)).w_full().bg(c(BG_DRK)).child(
            div().h_full().w(gpui::relative(frac)).bg(c(C_IN)),
        )
    }

    fn render_status(&self, cx: &mut Context<Self>) -> AnyElement {
        let ready = self.update.lock().unwrap().clone();
        let mut row = div()
            .flex_none()
            .h(px(22.0))
            .w_full()
            .bg(c(BG_DRK))
            .pl(px(14.0))
            .pr(px(6.0))
            .flex()
            .items_center()
            .justify_between()
            .child(div().text_size(px(11.0)).text_color(c(0xaaaaaa)).overflow_hidden().child(self.status.clone()));
        if let Some(ready) = ready {
            row = row.child(
                div().id("update_btn").h(px(18.0)).px(px(8.0)).flex().items_center().rounded(px(3.0))
                    .bg(c(0x2e7d32)).hover(|s| s.bg(c(0x388e3c))).cursor(CursorStyle::PointingHand)
                    .text_size(px(11.0)).text_color(c(TXT))
                    .child(format!("Update to v{} & restart", ready.version))
                    .on_click(cx.listener(move |this, _, _, _| {
                        debug!("update button clicked: v{}", ready.version);
                        this.player.pause();
                        crate::proxy::cleanup_all_proxies();
                        updater::install_and_restart(&ready, &this.path);
                    })),
            );
        }
        row.into_any_element()
    }
}
