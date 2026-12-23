// CutV main view (GPUI). One `CutvApp` entity owns all playback/UI state;
// `render()` rebuilds the element tree from it each frame. A frame loop
// (`spawn_in` + 8 ms timer, see `new`) polls the `Player`, proxy/thumbnail/
// export threads and calls `cx.notify()` only when something changed.
//
// Layout (Phase 16a): left column = video, timeline, timecodes, transport;
// right side panel (Tab collapses it) = Trim / Speed / Crop / Export
// sections, CUT/GIF buttons and the export list. Status bar at the bottom.
// The shortcut help, quit confirmation, recent-files menu and toasts are
// the only overlays. Custom drawing (video, timeline, crop, sliders) is done
// in `canvas()` elements; drags use window-level mouse move/up listeners.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use chrono::Local;
use gpui::{
    canvas, div, fill, font, point, prelude::*, px, rgb, rgba, AnyElement, AnyView, App, Bounds,
    Context, CursorStyle, DispatchPhase, Div, ExternalPaths, FileDropEvent, FocusHandle,
    FontWeight, Hsla, KeyDownEvent, KeyUpEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PathBuilder, Pixels, Point, RenderImage, ScrollEvent, SharedString,
    Stateful, Task, TextAlign, TextRun, Window,
};
use log::{debug, info, trace, warn};

use crate::crop::{self, CropRect, Handle as CropHandle, Pt, Rf};
use crate::filmstrip::Filmstrip;
use crate::gif::{self, GifOutcome};
use crate::icons::icon;
use crate::player::Player;
use crate::proxy::spawn_proxy;
use crate::settings::{self, Density, OpenIn, PanelSide, Settings, TimelineSize, UiProfile, Usage};
use crate::thumbs::{ThumbData, spawn_thumbs};
use crate::updater::{self, PendingUpdate};
use crate::util::{fmt_speed, fmt_tc, parse_kbps, parse_tc, Waker};

// ── Palette ───────────────────────────────────────────────────────────────────

const BG:      u32 = 0x141414;
const BG_DRK:  u32 = 0x0a0a0a;
const BG_PNL:  u32 = 0x181818;
const BTN:     u32 = 0x1e1e1e;
const BTN_HV:  u32 = 0x2a2a2a;
const TXT:     u32 = 0xdddddd;
const TXT_DIM: u32 = 0x8a8a8a;
const C_IN:    u32 = 0x4eff91;
const C_OUT:   u32 = 0xff5050;
const C_SEL:   u32 = 0x2e7d32;
const C_SEL_HV: u32 = 0x388e3c;
const SEP_CLR: u32 = 0x222222;
const MONO:    &str = "Consolas";
const UI_FONT: &str = "Segoe UI";

const PANEL_W: f32 = 300.0;
const TL_H:    f32 = 58.0;
const THUMB_H: f32 = 44.0;
/// Hover-preview size cap (17h): height, and max width for very wide sources.
const HOVER_H: f32 = 96.0;
const HOVER_MAX_W: f32 = 260.0;
const CROP_HANDLE_R: f32 = 14.0;
const SPEED_MIN: f64 = 0.1;
const SPEED_MAX: f64 = 10.0;
const ZOOM_MAX: f64 = 64.0;
/// Height of the minimap strip above the timeline (18b).
const MM_H: f32 = 14.0;
/// Pointer rest time before a cached-frame scrub asks for the exact frame (18a).
const SCRUB_SETTLE: Duration = Duration::from_millis(80);
/// Status message lifetime in the video overlay bar (18h); errors stay longer.
const STATUS_SECS: f64 = 4.0;
const STATUS_ERR_SECS: f64 = 8.0;
const TOAST_SECS: f64 = 5.0;
const HELP: &str = "Press ? or F1 for keyboard shortcuts";

/// Every shortcut, as listed by the help overlay (16b).
const SHORTCUTS: &[(&str, &str)] = &[
    ("Space", "Play / pause"),
    ("← / →", "Back / forward 5 s"),
    ("Shift + ← / →", "Nudge 1 s"),
    ("Ctrl + ← / →", "Nudge 5 s"),
    (", / .", "Previous / next frame (hold to repeat)"),
    ("I / O", "Set IN / OUT at the hover line, else the playhead"),
    ("Shift + I / O", "Jump to IN / OUT"),
    ("Backspace", "Clear IN / OUT (whole video)"),
    ("P", "Play IN → OUT once"),
    ("L", "Loop IN → OUT on/off"),
    ("↑ / ↓", "Volume up / down"),
    ("M", "Mute"),
    ("Enter", "CUT (export video)"),
    ("G", "Export GIF"),
    ("Tab", "Show / hide side panel"),
    ("Ctrl + wheel", "Zoom the timeline (wheel pans when zoomed)"),
    ("Z / Shift + Z", "Zoom: fit whole video / zoom to IN-OUT"),
    ("Shift + drag", "Keep crop aspect ratio"),
    ("? / F1", "This help"),
    ("Esc", "Close help / menu, cancel typing"),
];

const ASPECTS: &[(&str, Option<f32>)] = &[
    ("Free", None), ("16:9", Some(16.0 / 9.0)), ("9:16", Some(9.0 / 16.0)),
    ("1:1", Some(1.0)), ("4:3", Some(4.0 / 3.0)),
];

fn c(hex: u32) -> Hsla { rgb(hex).into() }

// ── Types ─────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Debug)]
enum Drag { In, Out, Pos, Crop(CropHandle), Speed, Volume, Zoom, Minimap }

enum CutResult { Done(String), Err(String) }

/// What a text field (16f/16i) is editing.
#[derive(Clone, Copy, PartialEq, Debug)]
enum EditTarget { Cur, In, Out, Template, Bitrate }

struct Edit { target: EditTarget, buf: String }

#[derive(Clone, PartialEq, Debug)]
enum JobState { Running, Done, Failed(String), Cancelled }

/// One export in the panel's export list (16h).
struct Job {
    kind: &'static str,
    name: String,
    out_path: String,
    cancel: Arc<AtomicBool>,
    state: JobState,
}

struct Toast { msg: String, ok: bool, at: Instant, reveal: Option<String> }

/// Tooltip view (16b).
struct Tip(SharedString);

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().bg(c(0x2b2b2b)).border_1().border_color(c(0x444444)).rounded(px(3.0))
            .px(px(7.0)).py(px(3.0)).text_size(px(11.0)).text_color(c(TXT)).font_family(UI_FONT)
            .child(self.0.clone())
    }
}

fn tip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let t: SharedString = text.into();
    move |_, cx| cx.new(|_| Tip(t.clone())).into()
}

/// Wraps a BGRA buffer as a GPUI image (GPUI's `RenderImage` stores BGRA
/// in an `image::RgbaImage` container, no channel swap needed).
fn bgra_image(bgra: Vec<u8>, w: u32, h: u32) -> Option<Arc<RenderImage>> {
    let buf = image::RgbaImage::from_raw(w, h, bgra)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buf)])))
}

fn pt(p: Point<Pixels>) -> Pt { Pt { x: p.x.as_f32(), y: p.y.as_f32() } }

fn file_name(p: &str) -> String {
    Path::new(p).file_name().unwrap_or_default().to_string_lossy().to_string()
}

fn trunc(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { format!("{}…", s.chars().take(n).collect::<String>()) }
}

fn fmt_bytes(b: f64) -> String {
    if b >= 1e9 { format!("{:.2} GB", b / 1e9) }
    else if b >= 1e6 { format!("{:.1} MB", b / 1e6) }
    else { format!("{:.0} KB", (b / 1e3).max(1.0)) }
}

/// Time as a filename-safe token, e.g. 00-01-02.500 -> "00m01s500".
fn tc_token(t: f64) -> String {
    let ms = (t.fract() * 1000.0).round() as u32;
    let s = t as u64;
    format!("{:02}h{:02}m{:02}s{:03}", s / 3600, (s % 3600) / 60, s % 60, ms)
}

// ── App ───────────────────────────────────────────────────────────────────────

pub struct CutvApp {
    path:     String,       // original source — used for playback (Player) and do_cut()
    duration: f64,
    fps:      f64,
    src_w:    u32,
    src_h:    u32,
    src_bytes: u64,
    src_rates: crate::probe::StreamRates,

    player: Player,
    video_img: Option<Arc<RenderImage>>,
    video_dims: (u32, u32),

    // Scrub proxy (short-GOP transcode in time-ordered segments, see
    // proxy.rs): `player` plays the original file until the first segment
    // lands, then is swapped to `Player::with_proxy`, which seeks into built
    // segments and uses the source elsewhere (18c). Proxy temp files are
    // swept on exit (`proxy::cleanup_all_proxies`, from `Drop` and main's
    // window-closed hook).
    pending_proxy: crate::proxy::ProxyHandle,
    proxy_active: Option<PathBuf>,
    proxy_done_seen: bool,

    frames_this_sec: u32,
    fps_window_start: Instant,
    measured_fps: f32,

    cur_t:   f64,
    in_t:    f64,
    out_t:   f64,
    muted:   bool,
    volume:  f32,
    speed:      f64,
    keep_pitch: bool,
    export_opts: crate::export::ExportOpts,
    settings: Settings,
    settings_dirty: bool,

    // Trim helpers (16e)
    loop_range: bool,
    play_range: bool, // P: playing IN→OUT once

    thumbs:         Vec<(f64, Arc<RenderImage>)>,
    pending_thumbs: Arc<Mutex<Vec<ThumbData>>>,

    // Timeline zoom/hover (16j)
    tl_zoom:  f64,
    tl_start: f64,
    hover_t:  Option<f64>,

    // Instant filmstrip scrub (18a)
    filmstrip:   Filmstrip,
    /// Cached frame shown instead of `video_img` while scrubbing: (slot, image).
    scrub_img:   Option<(usize, Arc<RenderImage>)>,
    /// The cached frame is on screen until the exact frame lands.
    show_scrub:  bool,
    /// Pointer moved since the last exact seek was issued.
    scrub_dirty: bool,
    /// Time of the last exact seek sent during a playhead drag, so a plain
    /// click (press + release, no move) seeks once, not twice.
    drag_seek_t: Option<f64>,
    last_scrub_move: Instant,
    /// Hover preview image from the filmstrip: (slot, image).
    hover_img:   Option<(usize, Arc<RenderImage>)>,
    hover_img_t: f64,
    /// Minimap drag: offset of the grab point from `tl_start` (18b).
    mm_grab:     f64,
    /// Replaced filmstrip images, freed from the atlas on the next tick.
    stale_imgs:  Vec<Arc<RenderImage>>,
    /// Zoomed-timeline tiles from the filmstrip, by slot (18l).
    tile_imgs:   std::collections::HashMap<usize, Arc<RenderImage>>,

    drag: Option<Drag>,
    last_mouse: Pt,

    crop_mode:  bool,
    crop_rect:  Option<CropRect>, // source-pixel coords; applies to CUT/GIF whenever Some
    crop_hover: Option<CropHandle>,
    crop_aspect: Option<f32>,     // preset ratio (16g)

    kb_hold_dir:    i32,
    btn_hold_dir:   i32,
    frame_hold_dir: i32,
    next_hold_tick: Instant,

    edit: Option<Edit>,
    panel_collapsed: bool,
    folded: Vec<String>,
    help_open: bool,
    recent_open: bool,
    /// Compact Insta-cut window (19u): video, timeline, Save MP4 / Save GIF.
    insta: bool,
    /// "Make CutV yours" setup checklist (19v): open, step 0..=2, the draft
    /// being edited and the usage picked in step 1.
    setup_open: bool,
    setup_step: u8,
    setup_draft: UiProfile,
    setup_usage: Option<Usage>,
    /// Preferences modal (18i) and its tab: 0 playback/proxy, 1 output, 2 app.
    prefs_open: bool,
    prefs_tab:  u8,
    quit_confirm: bool,
    quit_ok: bool,

    status:       String,
    /// Last status text seen by `tick` and when it changed (18h fade-out).
    status_seen:  String,
    status_at:    Instant,
    toasts:       Vec<Toast>,
    jobs:         Vec<Job>,
    active_job:   Option<usize>,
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
    vol_bounds:    Rc<Cell<Rf>>,
    zoom_bounds:   Rc<Cell<Rf>>,
    mm_bounds:     Rc<Cell<Rf>>,

    _frame_loop: Task<()>,
}

impl CutvApp {
    pub fn new(
        path: String, duration: f64, fps: f64, src_w: u32, src_h: u32,
        insta: bool, window: &mut Window, cx: &mut Context<Self>,
    ) -> Self {
        debug!("src {src_w}x{src_h}  fps={fps:.3}  dur={duration:.3}s  insta={insta}");
        let mut st = settings::load();
        st.push_recent(&path);
        settings::save(&st);

        let dirty = Arc::new(AtomicBool::new(true));
        let d2 = dirty.clone();
        let waker: Waker = Arc::new(move || d2.store(true, Ordering::Release));

        let pending_thumbs = spawn_thumbs(path.clone(), duration, waker.clone());
        let mut player = Player::new(&path, duration, fps);
        player.set_mute(st.muted);
        player.set_volume(st.volume);
        player.set_keep_pitch(st.keep_pitch);
        if (st.speed - 1.0).abs() > 1e-6 { player.set_speed(st.speed); }
        crate::proxy::set_max_height(st.proxy_height);
        crate::proxy::set_hw_decode(hw_force(st.hw_decode));
        let pending_proxy = start_proxy(&st, &path, &waker);
        let filmstrip = Filmstrip::spawn(path.clone(), duration, src_w, src_h, fps, fs_cap(&st), waker.clone());
        let update = updater::spawn_check(waker.clone(), st.update_check);

        let focus = cx.focus_handle();
        window.focus(&focus, cx);

        // 16m: confirm before closing while an export runs; also remember
        // the window size (16c).
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |app, cx| app.should_close(window, cx)).unwrap_or(true)
        });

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

        let src_bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let mut app = CutvApp {
            src_rates: crate::probe::stream_rates(&path),
            path, duration, fps, src_w, src_h, src_bytes,
            player,
            video_img: None,
            video_dims: (0, 0),
            pending_proxy,
            proxy_active: None,
            proxy_done_seen: false,
            frames_this_sec: 0,
            fps_window_start: Instant::now(),
            measured_fps: 0.0,
            cur_t: 0.0,
            in_t: 0.0,
            out_t: duration,
            muted: st.muted,
            volume: st.volume,
            speed: st.speed,
            keep_pitch: st.keep_pitch,
            export_opts: st.export_opts(),
            panel_collapsed: st.panel_collapsed,
            folded: st.folded_sections.clone(),
            settings: st,
            settings_dirty: false,
            loop_range: false,
            play_range: false,
            thumbs: Vec::new(),
            pending_thumbs,
            tl_zoom: 1.0,
            tl_start: 0.0,
            hover_t: None,
            filmstrip,
            scrub_img: None,
            show_scrub: false,
            scrub_dirty: false,
            drag_seek_t: None,
            last_scrub_move: Instant::now(),
            hover_img: None,
            hover_img_t: 0.0,
            mm_grab: 0.0,
            stale_imgs: Vec::new(),
            tile_imgs: std::collections::HashMap::new(),
            drag: None,
            last_mouse: Pt { x: 0.0, y: 0.0 },
            crop_mode: false,
            crop_rect: None,
            crop_hover: None,
            crop_aspect: None,
            kb_hold_dir: 0,
            btn_hold_dir: 0,
            frame_hold_dir: 0,
            next_hold_tick: Instant::now(),
            edit: None,
            help_open: false,
            recent_open: false,
            insta,
            setup_open: false, // decided below, once `st` is moved in
            setup_step: 0,
            setup_draft: UiProfile::default(),
            setup_usage: None,
            prefs_open: false,
            prefs_tab: 0,
            quit_confirm: false,
            quit_ok: false,
            status: HELP.into(),
            status_seen: String::new(),
            status_at: Instant::now(),
            toasts: Vec::new(),
            jobs: Vec::new(),
            active_job: None,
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
            vol_bounds: Rc::new(Cell::new(Rf { x: 0.0, y: 0.0, w: 1.0, h: 1.0 })),
            zoom_bounds: Rc::new(Cell::new(Rf { x: 0.0, y: 0.0, w: 1.0, h: 1.0 })),
            mm_bounds: Rc::new(Cell::new(Rf { x: 0.0, y: 0.0, w: 1.0, h: 1.0 })),
            _frame_loop: frame_loop,
        };
        if app.insta { app.enter_insta_defaults(); }
        app.init_setup();
        app
    }

    // ── Setup checklist (19v) and UI profile helpers ──

    /// First launch opens the checklist; an upgrade from 0.4.x gets a toast.
    fn init_setup(&mut self) {
        if self.insta {
            debug!("setup: insta-cut window, checklist not shown");
        } else if !self.settings.setup_done {
            info!("setup: first launch, opening the setup checklist");
            self.open_setup();
        } else if self.settings.upgrade_notice {
            info!("setup: upgraded settings, showing the customize hint");
            self.toasts.push(Toast {
                msg: "New: make CutV yours. Pick your tools and layout in Preferences > App > Customize layout.".into(),
                ok: true, at: Instant::now(), reveal: None,
            });
            self.settings.upgrade_notice = false;
            self.settings.setup_done = true;
            self.mark_settings();
        }
    }

    fn open_setup(&mut self) {
        self.prefs_open = false;
        self.recent_open = false;
        self.setup_draft = self.settings.ui;
        self.setup_usage = None;
        self.setup_step = 0;
        self.setup_open = true;
        debug!("setup: opened with {:?}", self.setup_draft);
    }

    /// Applies the draft (or keeps the current profile when skipped).
    fn finish_setup(&mut self, apply: bool) {
        let old = self.settings.ui;
        if apply {
            self.settings.ui = self.setup_draft;
            info!("setup: applied {:?} (usage {:?})", self.settings.ui, self.setup_usage);
        } else {
            info!("setup: skipped, keeping {:?}", old);
        }
        let new = self.settings.ui;
        if new.insta_menu != old.insta_menu || (!self.settings.setup_done && new.insta_menu) {
            crate::shell::apply_insta_menu(new.insta_menu);
        }
        if new.panel != PanelSide::Hidden { self.panel_collapsed = false; }
        if !new.zoom { self.zoom_fit(); }
        self.settings.setup_done = true;
        self.setup_open = false;
        self.mark_settings();
        self.status = if apply { "Layout saved. Change it any time in Preferences".into() } else { "Setup skipped".into() };
    }

    fn ui(&self) -> UiProfile { self.settings.ui }

    fn tl_h(&self) -> f32 {
        match self.ui().timeline { TimelineSize::Small => 46.0, TimelineSize::Medium => TL_H, TimelineSize::Large => 84.0 }
    }

    fn panel_w(&self) -> f32 {
        match self.ui().density { Density::Comfortable => PANEL_W, Density::Compact => 260.0 }
    }

    fn bar_h(&self) -> f32 {
        match self.ui().density { Density::Comfortable => 46.0, Density::Compact => 38.0 }
    }

    /// The side panel is on screen (not hidden by the profile, not folded with Tab).
    fn panel_shown(&self) -> bool {
        !self.insta && self.ui().panel != PanelSide::Hidden && !self.panel_collapsed
    }

    // ── Settings (16c) ────────────────────────────────────────────────────────

    fn mark_settings(&mut self) {
        trace!("settings marked dirty");
        self.settings_dirty = true;
    }

    fn save_settings(&mut self) {
        let s = &mut self.settings;
        // Insta-cut runs at 1x with plain MP4 export (19u); don't let that
        // overwrite the full editor's own speed and export options.
        if !self.insta {
            s.speed = self.speed;
            s.set_export_opts(self.export_opts);
        }
        s.keep_pitch = self.keep_pitch;
        s.muted = self.muted;
        s.volume = self.volume;
        s.panel_collapsed = self.panel_collapsed;
        s.folded_sections = self.folded.clone();
        settings::save(s);
        self.settings_dirty = false;
    }

    fn should_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let size = window.window_bounds().get_bounds().size;
        self.settings.window_w = Some(size.width.as_f32());
        self.settings.window_h = Some(size.height.as_f32());
        debug!("window close requested (exporting={}, quit_ok={})", self.exporting, self.quit_ok);
        self.save_settings();
        if self.exporting && !self.quit_ok && self.settings.confirm_quit {
            info!("close blocked: export running, asking for confirmation");
            self.quit_confirm = true;
            cx.notify();
            return false;
        }
        true
    }

    fn configure_player(&self, p: &mut Player) {
        p.set_mute(self.muted);
        p.set_volume(self.volume);
        p.set_keep_pitch(self.keep_pitch);
        if (self.speed - 1.0).abs() > 1e-6 { p.set_speed(self.speed); }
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
            let first = self.pending_proxy.lock().unwrap().segs.first().map(|s| s.path.clone());
            if let Some(proxy_path) = first {
                debug!("swapping playback to segmented scrub proxy (first segment {proxy_path:?})");
                let was_playing = !self.player.paused;
                let resume_at = self.player.position;
                let mut new_player = Player::with_proxy(&self.path, self.pending_proxy.clone(), self.duration, self.fps);
                self.configure_player(&mut new_player);
                new_player.seek(resume_at);
                if was_playing { new_player.play(); }
                self.player = new_player;
                self.status = "Scrub proxy building — seeking is fast where it is built".into();
                self.filmstrip.set_proxy(self.pending_proxy.clone());
                self.proxy_active = Some(proxy_path);
                changed = true;
            }
        }
        if self.proxy_active.is_some() && !self.proxy_done_seen && self.pending_proxy.lock().unwrap().done {
            debug!("scrub proxy complete");
            self.proxy_done_seen = true;
            self.status = "Scrub proxy ready — seeking is now fast".into();
            changed = true;
        }

        // ── Poll player ───────────────────────────────────────────────────────
        if let Some(f) = self.player.poll() {
            let tc = Instant::now();
            let (w, h) = (f.w, f.h);
            if let Some(img) = bgra_image(f.bgra, w, h) {
                if let Some(old) = self.video_img.replace(img) {
                    cx.drop_image(old, Some(window)); // free the previous frame's atlas texture
                }
                self.video_dims = (w, h);
            }
            if self.show_scrub && !self.scrub_dirty && !self.player.is_seeking() {
                trace!("scrub: exact frame landed, hiding cached frame");
                self.show_scrub = false;
            }
            trace!("frame upload: {w}x{h} convert+wrap {:?}", tc.elapsed());
            self.frames_this_sec += 1;
            changed = true;
        }
        let win = self.fps_window_start.elapsed().as_secs_f64();
        if win >= 1.0 {
            self.measured_fps = self.frames_this_sec as f32 / win as f32;
            debug!("measured_fps={:.1}  paused={}", self.measured_fps, self.player.paused);
            let (f, n, bytes, refined) = self.filmstrip.stats();
            trace!("filmstrip: {f}/{n} cached ({refined} from proxy), {:.1} MB, every {:.2}s", bytes as f64 / 1048576.0, self.filmstrip.spacing());
            self.frames_this_sec = 0;
            self.fps_window_start = Instant::now();
            changed = true;
        }
        if self.drag != Some(Drag::Pos) && (self.cur_t - self.player.position).abs() > 1e-9 {
            self.cur_t = self.player.position;
            changed = true;
        }
        if self.player.duration > 0.0 && (self.player.duration - self.duration).abs() > 1e-9 {
            self.duration = self.player.duration;
            changed = true;
        }

        // ── Filmstrip scrub settle (18a) ──────────────────────────────────────
        if self.drag == Some(Drag::Pos) && self.scrub_dirty && self.last_scrub_move.elapsed() >= SCRUB_SETTLE {
            debug!("scrub: pointer paused, exact seek {:.3}", self.cur_t);
            self.scrub_dirty = false;
            let t = self.cur_t;
            self.player.seek(t);
            self.drag_seek_t = Some(t);
        }
        self.filmstrip.set_focus(self.hover_t.unwrap_or(self.cur_t));
        if let (Some(ht), None) = (self.hover_t, self.drag)
            && let Some((slot, f)) = self.filmstrip.nearest(ht)
            && self.hover_img.as_ref().is_none_or(|(s, _)| *s != slot)
            && let Some(img) = bgra_image(f.bgra.clone(), f.w, f.h) {
            trace!("hover preview: filmstrip slot {slot}");
            self.hover_img_t = f.t;
            if let Some((_, old)) = self.hover_img.replace((slot, img)) { self.stale_imgs.push(old); }
            changed = true;
        }
        if !self.show_scrub && let Some((_, old)) = self.scrub_img.take() { self.stale_imgs.push(old); }
        for old in self.stale_imgs.drain(..) { cx.drop_image(old, Some(window)); }

        // ── Range playback / loop (16e) ───────────────────────────────────────
        if !self.player.paused && (self.loop_range || self.play_range)
            && !self.player.is_seeking() && self.cur_t >= self.out_t - 1e-3
        {
            if self.loop_range {
                debug!("loop: reached OUT {:.3}, back to IN {:.3}", self.out_t, self.in_t);
                let t = self.in_t;
                self.seek(t);
            } else {
                debug!("play range: reached OUT {:.3}, pausing", self.out_t);
                self.player.pause();
                self.play_range = false;
            }
            changed = true;
        }
        // 18k: reaching the end of the source pauses and rewinds to the start.
        if !self.player.paused && !self.loop_range && !self.player.is_seeking()
            && self.duration > 0.0 && self.cur_t >= self.duration - 1.5 / self.fps.max(1.0)
        {
            debug!("end of source at {:.3}: pausing, playhead back to 0", self.cur_t);
            self.player.pause();
            self.play_range = false;
            self.seek(0.0);
            changed = true;
        }
        if self.player.paused && self.play_range && !self.player.is_seeking() {
            trace!("play range ended by pause");
            self.play_range = false;
        }
        // Keep the playhead visible while playing a zoomed timeline.
        if self.tl_zoom > 1.0 && !self.player.paused {
            let vd = self.view_dur();
            if self.cur_t < self.tl_start || self.cur_t > self.tl_start + vd {
                self.tl_start = self.cur_t;
                self.clamp_view();
                changed = true;
            }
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
            let r = match r { CutResult::Done(n) => Ok(n), CutResult::Err(e) => Err(e) };
            self.finish_export(r);
            changed = true;
        }
        let gif_done = self.gif_result.lock().unwrap().take();
        if let Some(r) = gif_done {
            let r = match r { GifOutcome::Done(n) => Ok(n), GifOutcome::Err(e) => Err(e) };
            self.finish_export(r);
            changed = true;
        }

        // ── Status message fade (18h) ─────────────────────────────────────────
        if self.status != self.status_seen {
            debug!("status: {}", self.status);
            self.status_seen = self.status.clone();
            self.status_at = Instant::now();
            changed = true;
        }
        if self.status_at.elapsed().as_secs_f64() < self.status_life() + 0.5 { changed = true; }

        // ── Toasts expire (16k) ───────────────────────────────────────────────
        let before = self.toasts.len();
        self.toasts.retain(|t| t.at.elapsed().as_secs_f64() < TOAST_SECS);
        if self.toasts.len() != before { trace!("toast expired"); changed = true; }

        // ── Frame-step hold (keys , . and the 1f buttons) ─────────────────────
        let dir = if self.kb_hold_dir != 0 { self.kb_hold_dir } else { self.btn_hold_dir };
        if self.service_frame_hold(dir) { changed = true; }

        if self.settings_dirty && self.drag.is_none() {
            debug!("saving settings");
            self.save_settings();
        }

        if changed || !self.player.paused || self.drag.is_some() {
            cx.notify();
        }
        if !self.player.paused {
            trace!("tick(): TOTAL {:?}", t0.elapsed());
        }
    }

    /// Resolves the running export's job entry, status line and toast.
    fn finish_export(&mut self, r: Result<String, String>) {
        let job = self.active_job.take().and_then(|i| self.jobs.get_mut(i));
        let cancelled = job.as_ref().is_some_and(|j| j.cancel.load(Ordering::Relaxed));
        match (&r, job) {
            (_, Some(j)) if cancelled => {
                info!("export cancelled: {}", j.out_path);
                if let Err(e) = std::fs::remove_file(&j.out_path) {
                    debug!("cancelled export: no partial file removed ({e})");
                }
                j.state = JobState::Cancelled;
                self.status = format!("Cancelled: {}", j.name);
                self.toasts.push(Toast { msg: format!("Export cancelled: {}", j.name), ok: false, at: Instant::now(), reveal: None });
            }
            (Ok(name), j) => {
                info!("export finished: {name}");
                self.status = format!("Saved: {name}");
                let reveal = j.map(|j| { j.state = JobState::Done; j.out_path.clone() });
                if self.settings.open_folder_after_export && let Some(p) = &reveal {
                    debug!("open folder after export: {p}");
                    if let Err(e) = std::process::Command::new("explorer").arg(format!("/select,{p}")).spawn() {
                        warn!("open folder after export failed: {e}");
                    }
                }
                self.toasts.push(Toast { msg: format!("Saved {name}"), ok: true, at: Instant::now(), reveal });
            }
            (Err(msg), j) => {
                // UTF-8-safe truncation (char-based, never splits a code point).
                let short = msg.chars().take(80).collect::<String>();
                warn!("export failed: {msg}");
                self.status = format!("Error: {short}");
                if let Some(j) = j { j.state = JobState::Failed(short.clone()); }
                self.toasts.push(Toast { msg: format!("Export failed: {short}"), ok: false, at: Instant::now(), reveal: None });
            }
        }
        self.cut_progress = 0.0;
        *self.cut_progress_shared.lock().unwrap() = 0.0;
        self.exporting = false;
    }

    fn cancel_job(&mut self, i: usize) {
        if let Some(j) = self.jobs.get(i)
            && j.state == JobState::Running {
            info!("cancel requested for export {}", j.name);
            j.cancel.store(true, Ordering::Relaxed);
            self.status = format!("Cancelling {}…", j.name);
        }
    }

    // ── Playback controls ─────────────────────────────────────────────────────

    fn toggle_play(&mut self) {
        debug!("toggle_play (paused={})", self.player.paused);
        self.play_range = false;
        if self.player.paused { self.player.play(); } else { self.player.pause(); }
    }

    fn seek(&mut self, t: f64) {
        let t = t.clamp(0.0, self.duration);
        debug!("seek -> {t:.3}");
        self.player.seek(t);
        self.cur_t = t; // optimistic; corrected by the next poll()
    }

    fn nudge(&mut self, dt: f64) {
        debug!("nudge {dt:+}s");
        let t = self.cur_t + dt;
        self.seek(t);
    }

    /// Hold-to-repeat frame stepping, gated on `Player::is_seeking()` so
    /// each step lands before the next is issued. Returns true if it stepped.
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

    /// Where I / O apply: the hover line if any (18f), else the playhead.
    fn mark_t(&self) -> f64 {
        match self.hover_t {
            Some(h) => { debug!("I/O at hover line {h:.3}"); h }
            None => { debug!("I/O at playhead {:.3}", self.cur_t); self.cur_t }
        }
    }

    fn set_in(&mut self) {
        self.in_t = self.mark_t().clamp(0.0, self.out_t);
        debug!("IN = {:.3}", self.in_t);
        self.status = format!("IN  =  {}", fmt_tc(self.in_t));
    }

    fn set_out(&mut self) {
        self.out_t = self.mark_t().clamp(self.in_t, self.duration);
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

    fn clear_in_out(&mut self) {
        debug!("IN/OUT cleared");
        self.in_t = 0.0;
        self.out_t = self.duration;
        self.status = "IN/OUT cleared (whole video)".into();
    }

    fn jump_in(&mut self) { debug!("jump to IN"); let t = self.in_t; self.seek(t); }
    fn jump_out(&mut self) { debug!("jump to OUT"); let t = self.out_t; self.seek(t); }

    fn play_in_out(&mut self) {
        debug!("play IN→OUT [{:.3} → {:.3}]", self.in_t, self.out_t);
        let t = self.in_t;
        self.seek(t);
        self.player.play();
        self.play_range = true;
        self.status = "Playing IN → OUT".into();
    }

    fn toggle_loop(&mut self) {
        self.loop_range = !self.loop_range;
        debug!("loop range -> {}", self.loop_range);
        self.status = if self.loop_range { "Loop IN → OUT: on".into() } else { "Loop IN → OUT: off".into() };
        if self.loop_range && (self.cur_t < self.in_t || self.cur_t > self.out_t) {
            let t = self.in_t;
            self.seek(t);
        }
    }

    fn toggle_mute(&mut self) {
        self.muted = !self.muted;
        debug!("mute -> {}", self.muted);
        self.player.set_mute(self.muted);
        self.mark_settings();
    }

    fn set_volume(&mut self, v: f32) {
        let v = (v.clamp(0.0, 1.0) * 100.0).round() / 100.0;
        if (v - self.volume).abs() < 1e-6 { return; }
        debug!("volume -> {v:.2}");
        self.volume = v;
        self.player.set_volume(v);
        if self.muted && v > 0.0 { self.muted = false; self.player.set_mute(false); }
        self.status = format!("Volume: {:.0}%", v * 100.0);
        self.mark_settings();
    }

    fn set_speed(&mut self, s: f64) {
        let s = s.clamp(SPEED_MIN, SPEED_MAX);
        if (s - self.speed).abs() < 1e-9 { return; }
        debug!("speed -> {s}");
        self.speed = s;
        self.player.set_speed(s);
        self.status = format!("Speed: {}×  (applies to preview and CUT/GIF export)", fmt_speed(s));
        self.mark_settings();
    }

    fn set_keep_pitch(&mut self, keep: bool) {
        debug!("keep_pitch -> {keep}");
        self.keep_pitch = keep;
        self.player.set_keep_pitch(keep);
        self.status = if keep { "Keep pitch: on".into() } else { "Keep pitch: off — pitch will shift with speed".into() };
        self.mark_settings();
    }

    fn is_folded(&self, title: &str) -> bool { self.folded.iter().any(|t| t == title) }

    fn toggle_section(&mut self, title: &'static str) {
        if let Some(i) = self.folded.iter().position(|t| t == title) {
            self.folded.remove(i);
            debug!("section {title} expanded");
        } else {
            self.folded.push(title.to_string());
            debug!("section {title} folded");
        }
        self.mark_settings();
    }

    /// Clickable section header with a fold chevron (Phase 17g).
    fn section_hdr(&self, title: &'static str, cx: &mut Context<Self>) -> Stateful<Div> {
        let chev = if self.is_folded(title) { "chevron-right" } else { "chevron-down" };
        div().id(SharedString::from(format!("sec_{title}"))).flex().items_center().gap(px(6.0))
            .pt(px(10.0)).pb(px(4.0)).cursor(CursorStyle::PointingHand)
            .text_size(px(11.0)).font_weight(FontWeight::BOLD).text_color(c(TXT_DIM))
            .hover(|s| s.text_color(c(TXT)))
            .tooltip(tip("Click to fold / unfold"))
            .child(icon(chev, 12.0, c(TXT_DIM)))
            .child(title.to_uppercase())
            .on_click(cx.listener(move |this, _, _, cx| { this.toggle_section(title); cx.notify(); }))
    }

    /// Header plus body, or the header alone when folded.
    fn foldable(&self, title: &'static str, body: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        let hdr = self.section_hdr(title, cx);
        if self.is_folded(title) { return div().child(hdr).into_any_element(); }
        div().flex().flex_col().child(hdr).child(body).into_any_element()
    }

    fn toggle_panel(&mut self) {
        self.panel_collapsed = !self.panel_collapsed;
        debug!("panel collapsed -> {}", self.panel_collapsed);
        self.mark_settings();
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
        self.recent_open = false;
        match crate::probe::probe_video(&path) {
            Ok(info) => self.load_video(path, info, window),
            Err(e) => {
                warn!("open failed: {e}");
                self.status = format!("Open failed: {e}");
                self.toasts.push(Toast { msg: format!("Could not open {}", file_name(&path)), ok: false, at: Instant::now(), reveal: None });
            }
        }
    }

    /// Swaps the app over to a newly opened video in place — same
    /// initialization `new()` does. Speed / pitch / volume carry over
    /// (they're remembered settings now, 16c).
    fn load_video(&mut self, path: String, info: crate::probe::VideoInfo, window: &mut Window) {
        debug!("open: {path}  {}x{}  fps={:.3}  dur={:.3}s",
            info.width, info.height, info.fps, info.duration);

        self.proxy_active = None;
        self.proxy_done_seen = false;
        self.pending_thumbs = spawn_thumbs(path.clone(), info.duration, self.waker.clone());
        let mut player = Player::new(&path, info.duration, info.fps);
        self.configure_player(&mut player);
        self.player = player;
        self.pending_proxy = start_proxy(&self.settings, &path, &self.waker);
        self.filmstrip = Filmstrip::spawn(path.clone(), info.duration, info.width, info.height, info.fps, fs_cap(&self.settings), self.waker.clone());
        if !self.settings.remember_playback {
            debug!("remember_playback off: speed 1x, volume 100%");
            self.set_speed(1.0);
            self.set_volume(1.0);
        }
        if let Some((_, i)) = self.scrub_img.take() { self.stale_imgs.push(i); }
        if let Some((_, i)) = self.hover_img.take() { self.stale_imgs.push(i); }
        self.show_scrub = false;
        self.scrub_dirty = false;

        window.set_window_title(&format!("CutV v{}  —  {}", updater::VERSION, file_name(&path)));
        self.settings.push_recent(&path);
        self.mark_settings();

        self.src_bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        self.src_rates = crate::probe::stream_rates(&path);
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
        self.tl_zoom = 1.0;
        self.tl_start = 0.0;
        self.hover_t = None;
        self.drag = None;
        self.edit = None;
        self.crop_mode = false;
        self.crop_rect = None;
        self.crop_hover = None;
        self.loop_range = false;
        self.play_range = false;
        self.frame_hold_dir = 0;
        self.status = HELP.into();
        // A still-running export keeps writing to the shared slots; leave
        // them alone so its result still clears the `exporting` guard.
        if !self.exporting {
            self.cut_progress = 0.0;
            *self.cut_progress_shared.lock().unwrap() = 0.0;
            *self.cut_result.lock().unwrap() = None;
            *self.gif_result.lock().unwrap() = None;
        }
    }

    // ── Crop (16g) ────────────────────────────────────────────────────────────

    fn toggle_crop_mode(&mut self) {
        self.crop_mode = !self.crop_mode;
        debug!("crop_mode -> {}", self.crop_mode);
        if self.crop_mode && self.crop_rect.is_none() {
            self.crop_rect = Some(match self.crop_aspect {
                Some(r) => CropRect::with_aspect(self.src_w, self.src_h, r),
                None => CropRect::default_for(self.src_w, self.src_h),
            });
        }
        self.status = if self.crop_mode {
            "Crop: drag handles to resize, drag inside to move, Shift keeps the ratio".into()
        } else {
            "Crop editing off — crop still applies to CUT/GIF until reset".into()
        };
    }

    fn clear_crop(&mut self) {
        debug!("crop cleared");
        self.crop_rect = None;
        self.crop_mode = false;
        self.status = "Crop cleared".into();
    }

    fn set_crop_aspect(&mut self, a: Option<f32>) {
        debug!("crop aspect -> {a:?}");
        self.crop_aspect = a;
        if let Some(r) = a {
            self.crop_rect = Some(CropRect::with_aspect(self.src_w, self.src_h, r));
            self.crop_mode = true;
        } else if self.crop_rect.is_none() {
            self.crop_rect = Some(CropRect::default_for(self.src_w, self.src_h));
            self.crop_mode = true;
        }
    }

    // ── Export ────────────────────────────────────────────────────────────────

    /// Output path from the name template (16i): `{stem}`, `{kind}`, `{ts}`,
    /// `{in}`, `{out}`; folder = chosen output folder or next to the source.
    /// Never overwrites: appends `_2`, `_3`… if the name exists.
    fn export_out_path(&self, kind: &str, ext: &str) -> String {
        let p = Path::new(&self.path);
        let stem = p.file_stem().unwrap_or_default().to_string_lossy();
        let ts_str = Local::now().format("%Y%m%d-%H%M%S").to_string();
        let mut name = self.settings.name_template
            .replace("{stem}", &stem)
            .replace("{kind}", kind)
            .replace("{ts}", &ts_str)
            .replace("{in}", &tc_token(self.in_t))
            .replace("{out}", &tc_token(self.out_t));
        name = name.chars().map(|ch| if "<>:\"/\\|?*".contains(ch) || ch.is_control() { '_' } else { ch }).collect();
        let name = name.trim().trim_end_matches('.').to_string();
        let name = if name.is_empty() { format!("{stem}_{kind}_{ts_str}") } else { name };

        // p.parent() is Some("") for a bare relative filename — use ".".
        let src_dir = p.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let dir = match &self.settings.out_dir {
            Some(d) if Path::new(d).is_dir() => PathBuf::from(d),
            Some(d) => { warn!("output folder {d} missing; using source folder"); src_dir.to_path_buf() }
            None => src_dir.to_path_buf(),
        };
        let mut out = dir.join(format!("{name}.{ext}"));
        let mut n = 2;
        while out.exists() {
            debug!("output {} exists, trying suffix _{n}", out.display());
            out = dir.join(format!("{name}_{n}.{ext}"));
            n += 1;
        }
        out.to_string_lossy().to_string()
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

    fn start_job(&mut self, kind: &'static str, out_path: &str) -> Arc<AtomicBool> {
        let cancel = Arc::new(AtomicBool::new(false));
        self.jobs.insert(0, Job {
            kind, name: file_name(out_path), out_path: out_path.to_string(),
            cancel: cancel.clone(), state: JobState::Running,
        });
        // Newest first: shift the active index (always the new job).
        self.active_job = Some(0);
        self.jobs.truncate(20);
        debug!("job started: {kind} -> {out_path}");
        cancel
    }

    fn do_gif(&mut self) {
        if !self.export_precheck() { return; }
        let out_path = self.export_out_path("gif", "gif");
        debug!("gif  [{:.3} → {:.3}]  -> {out_path}", self.in_t, self.out_t);
        self.status = format!("Exporting GIF → {}", file_name(&out_path));
        *self.cut_progress_shared.lock().unwrap() = 0.0;
        self.exporting = true;
        let cancel = self.start_job("GIF", &out_path);

        gif::spawn_gif_export(
            self.path.clone(), self.in_t, self.out_t,
            self.src_w, self.src_h, self.crop_rect, self.speed, self.settings.gif,
            out_path, self.cut_progress_shared.clone(),
            self.gif_result.clone(), self.waker.clone(), cancel,
        );
    }

    /// What a CUT will really produce for this source (20b).
    fn out_format(&self) -> crate::formats::OutFormat {
        let o = self.export_opts;
        crate::formats::resolve(o.vcodec, o.container, o.acodec, &self.path,
            self.src_rates.v_codec.unwrap_or(ffmpeg_next::codec::Id::H264))
    }

    fn do_cut(&mut self) {
        if !self.export_precheck() { return; }
        let out_path = self.export_out_path("cut", &self.out_format().ext);
        self.spawn_cut(out_path, false);
    }

    /// Audio-only cut (20c).
    fn do_cut_audio(&mut self) {
        if !self.src_rates.has_audio {
            debug!("audio export ignored: no audio stream");
            self.status = "This video has no audio".into();
            return;
        }
        if !self.export_precheck() { return; }
        let out_path = self.export_out_path("audio", self.export_opts.acodec.audio_ext());
        self.spawn_cut(out_path, true);
    }

    fn spawn_cut(&mut self, out_path: String, audio_only: bool) {
        debug!("cut  [{:.3} → {:.3}] audio_only={audio_only}  -> {out_path}", self.in_t, self.out_t);
        self.status = format!("Cutting → {}", file_name(&out_path));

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
        let cancel = self.start_job(if audio_only { "AUDIO" } else { "CUT" }, &out_path);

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
                crate::export::cut_audio(&path, &out_path, in_t, out_t, speed, keep_pitch, export_opts, &cancel, on_progress)
            } else {
                crate::export::cut_video(&path, &out_path, in_t, out_t, crop_rect, speed, keep_pitch, export_opts, &cancel, on_progress)
            };
            let result = match result {
                Ok(()) => {
                    let name = file_name(&out_path);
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

    /// Estimated output duration, video size and GIF size (16l, 17d).
    /// Video: custom bitrate if set; else the bitrate export.rs actually
    /// targets (the source video stream's own, carried over when the codec
    /// stays the same); else (codec changed = quality mode) a bits-per-pixel
    /// model at the output size/fps; last resort, the file's average rate
    /// scaled by area. Audio: `ACodec::target_kbps`, as export.rs uses.
    /// All of it is an estimate, shown with "~".
    fn estimate(&self) -> (f64, Option<f64>, f64) {
        let seg = (self.out_t - self.in_t).max(0.0);
        let dur = seg / self.speed.max(0.01);
        let r = self.src_rates;
        let o = self.export_opts;
        let out = self.out_format();
        let audio_bps = if r.has_audio { out.audio.target_kbps(o.audio_kbps, r.a_bps) as f64 * 1000.0 } else { 0.0 };
        let (cw, ch) = self.crop_rect.map_or((self.src_w as f64, self.src_h as f64), |c| (c.w as f64, c.h as f64));
        let gif = self.settings.gif.estimate_bytes(cw.round().max(1.0) as u32, ch.round().max(1.0) as u32, dur);
        let mut scale = 1.0;
        if let Some(h) = o.height && (h as f64) < ch { scale = h as f64 / ch; }
        let (ow, oh) = (cw * scale, ch * scale);
        let ofps = o.fps.map_or(self.fps, |f| f.min(self.fps)).max(1.0);
        let video_bps = if let Some(kbps) = o.bitrate_kbps {
            Some(kbps as f64 * 1000.0)
        } else if let Some(v) = r.v_bps.filter(|_| r.v_codec == Some(out.video)) {
            Some((v as f64).max(100_000.0))
        } else if r.v_codec != Some(out.video) {
            // CRF/CQ 18 H.264: ~0.12 bits/pixel/frame at 1080p30 for typical
            // footage; bpp falls slowly with resolution (bigger frames
            // compress better), hence the 0.85 exponent on pixel count.
            let px = ow * oh;
            // Newer codecs need roughly half to two thirds of that.
            use ffmpeg_next::codec::Id;
            let eff = match out.video { Id::HEVC | Id::VP9 => 0.65, Id::AV1 => 0.5, _ => 1.0 };
            Some(eff * 0.12 * px.powf(0.85) * (1920.0f64 * 1080.0).powf(0.15) * ofps)
        } else {
            None
        };
        let video = match video_bps {
            Some(b) => Some((b + audio_bps) / 8.0 * dur),
            None if self.src_bytes > 0 && self.duration > 0.0 => {
                let src_rate = self.src_bytes as f64 / self.duration;
                let area = (ow * oh) / (self.src_w.max(1) as f64 * self.src_h.max(1) as f64);
                Some(src_rate * dur * area * (ofps / self.fps.max(1.0)).min(1.0))
            }
            None => None,
        };
        (dur, video, gif)
    }

    // ── Text fields (16f / 16i) ───────────────────────────────────────────────

    fn begin_edit(&mut self, target: EditTarget) {
        let buf = match target {
            EditTarget::Cur => fmt_tc(self.cur_t),
            EditTarget::In => fmt_tc(self.in_t),
            EditTarget::Out => fmt_tc(self.out_t),
            EditTarget::Template => self.settings.name_template.clone(),
            EditTarget::Bitrate => self.export_opts.bitrate_kbps.unwrap_or(8000).to_string(),
        };
        debug!("edit begin: {target:?}");
        self.edit = Some(Edit { target, buf });
    }

    fn commit_edit(&mut self) {
        let Some(e) = self.edit.take() else { return };
        debug!("edit commit: {:?} = {:?}", e.target, e.buf);
        if e.target == EditTarget::Template {
            let t = e.buf.trim();
            self.settings.name_template = if t.is_empty() { settings::DEFAULT_TEMPLATE.into() } else { t.to_string() };
            self.status = format!("Name template: {}", self.settings.name_template);
            self.mark_settings();
            return;
        }
        if e.target == EditTarget::Bitrate {
            match parse_kbps(&e.buf) {
                Some(k) => {
                    self.export_opts.bitrate_kbps = Some(k);
                    self.status = format!("Video bitrate: {k} kbps");
                    self.mark_settings();
                }
                None => self.status = format!("Not a bitrate: \"{}\" (use e.g. 8000 or 8M)", trunc(&e.buf, 30)),
            }
            return;
        }
        let Some(t) = parse_tc(&e.buf) else {
            debug!("edit: could not parse time {:?}", e.buf);
            self.status = format!("Not a time: \"{}\" (use hh:mm:ss.mmm, mm:ss or seconds)", trunc(&e.buf, 30));
            return;
        };
        let t = t.min(self.duration);
        match e.target {
            EditTarget::Cur => self.seek(t),
            EditTarget::In => { self.in_t = t.min(self.out_t); self.status = format!("IN  =  {}", fmt_tc(self.in_t)); }
            EditTarget::Out => { self.out_t = t.max(self.in_t); self.status = format!("OUT  =  {}", fmt_tc(self.out_t)); }
            EditTarget::Template | EditTarget::Bitrate => {}
        }
    }

    fn edit_key(&mut self, ev: &KeyDownEvent) {
        let ks = &ev.keystroke;
        let Some(e) = &mut self.edit else { return };
        match ks.key.as_str() {
            "enter" => self.commit_edit(),
            "escape" => { debug!("edit cancelled"); self.edit = None; }
            "backspace" => { e.buf.pop(); }
            _ => {
                if ks.modifiers.control || ks.modifiers.alt || ks.modifiers.platform { return; }
                if let Some(ch) = &ks.key_char
                    && !ch.chars().any(|c| c.is_control()) && e.buf.chars().count() < 120 {
                    e.buf.push_str(ch);
                }
            }
        }
    }

    // ── Input ─────────────────────────────────────────────────────────────────

    fn on_key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let ks = &ev.keystroke;
        let m = ks.modifiers;
        // A text field swallows every key (shortcuts ignored while typing).
        if self.edit.is_some() {
            trace!("key {} -> text field", ks.key);
            self.edit_key(ev);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if m.alt || m.platform {
            trace!("key {} ignored (alt/platform held)", ks.key);
            return;
        }
        let key = ks.key.as_str();
        let is_help = key == "f1" || key == "?" || ks.key_char.as_deref() == Some("?");
        if self.quit_confirm {
            if key == "escape" { debug!("quit confirm dismissed"); self.quit_confirm = false; cx.notify(); }
            return;
        }
        if self.setup_open {
            // Esc skips the checklist (same as its Skip button); other keys are ignored.
            if key == "escape" { debug!("setup skipped via Esc"); self.finish_setup(false); cx.notify(); }
            return;
        }
        if self.prefs_open {
            if key == "escape" { debug!("preferences closed via Esc"); self.prefs_open = false; cx.notify(); }
            return;
        }
        if self.help_open {
            if key == "escape" || is_help { debug!("help closed via {key}"); self.help_open = false; cx.notify(); }
            return;
        }
        if m.control && key != "left" && key != "right" {
            trace!("key {key} ignored (ctrl held)");
            return;
        }
        debug!("key down: {key} shift={} ctrl={} held={}", m.shift, m.control, ev.is_held);
        if is_help {
            self.help_open = true;
            cx.stop_propagation();
            cx.notify();
            return;
        }
        // 19v: shortcuts of tools the user left unticked are off.
        let ui = self.ui();
        let blocked = match key {
            "up" | "down" | "m" => !ui.volume,
            "g" => !ui.gif && !self.insta, // Insta-cut always has Save GIF
            "z" => !ui.zoom || self.insta,
            "tab" => self.insta || ui.panel == PanelSide::Hidden,
            _ => false,
        };
        if blocked {
            debug!("key {key} ignored: tool hidden by the UI profile (insta={})", self.insta);
            return;
        }
        match key {
            "space"  => self.toggle_play(),
            "left" if m.shift => self.nudge(-1.0),
            "right" if m.shift => self.nudge(1.0),
            "left"   => self.nudge(-5.0),
            "right"  => self.nudge(5.0),
            ","      => self.kb_hold_dir = -1,
            "."      => self.kb_hold_dir = 1,
            "i" if m.shift => self.jump_in(),
            "o" if m.shift => self.jump_out(),
            "i"      => self.set_in(),
            "o"      => self.set_out(),
            "backspace" => self.clear_in_out(),
            "p"      => self.play_in_out(),
            "l"      => self.toggle_loop(),
            "up"     => { let v = self.volume + 0.1; self.set_volume(v); }
            "down"   => { let v = self.volume - 0.1; self.set_volume(v); }
            "m"      => self.toggle_mute(),
            "enter"  => self.do_cut(),
            "g"      => self.do_gif(),
            "tab"    => self.toggle_panel(),
            "z" if m.shift => self.zoom_in_out(),
            "z"      => self.zoom_fit(),
            "escape" => { self.recent_open = false; }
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

    // ── Timeline (zoom 16j) ───────────────────────────────────────────────────

    fn view_dur(&self) -> f64 { (self.duration / self.tl_zoom).max(1e-6) }

    fn clamp_view(&mut self) {
        self.tl_zoom = self.tl_zoom.clamp(1.0, ZOOM_MAX);
        let vd = self.view_dur();
        self.tl_start = self.tl_start.clamp(0.0, (self.duration - vd).max(0.0));
    }

    fn t_to_x(&self, t: f64, r: Rf) -> f32 {
        r.x + ((t - self.tl_start) / self.view_dur()) as f32 * r.w
    }

    fn timeline_t(&self, p: Pt) -> f64 {
        let b = self.tl_bounds.get();
        let x = (p.x - b.x).clamp(0.0, b.w);
        (self.tl_start + (x / b.w.max(1.0)) as f64 * self.view_dur()).clamp(0.0, self.duration)
    }

    fn tl_hit(&self, p: Pt) -> Drag {
        let b = self.tl_bounds.get();
        let in_x = self.t_to_x(self.in_t, b);
        let out_x = self.t_to_x(self.out_t, b);
        if (p.x - in_x).abs() < 10.0 { Drag::In }
        else if (p.x - out_x).abs() < 10.0 { Drag::Out }
        else { Drag::Pos }
    }

    fn timeline_down(&mut self, p: Pt) {
        let hit = self.tl_hit(p);
        debug!("timeline press at x={:.0} -> {hit:?}", p.x - self.tl_bounds.get().x);
        self.drag = Some(hit);
        self.hover_t = None;
        self.drag_seek_t = None;
        self.apply_timeline_drag(p, true);
    }

    fn timeline_wheel(&mut self, ev: &ScrollEvent) {
        let dy = ev.delta.pixel_delta(px(20.0)).y.as_f32() as f64;
        if dy == 0.0 { return; }
        let b = self.tl_bounds.get();
        if ev.modifiers.control {
            if !self.ui().zoom || self.insta {
                trace!("timeline wheel zoom ignored: zoom hidden by the UI profile");
                return;
            }
            let p = pt(ev.position);
            let anchor = self.timeline_t(p);
            let frac = ((p.x - b.x) / b.w.max(1.0)).clamp(0.0, 1.0) as f64;
            let factor = if dy > 0.0 { 1.25 } else { 0.8 };
            self.tl_zoom = (self.tl_zoom * factor).clamp(1.0, ZOOM_MAX);
            self.tl_start = anchor - frac * self.view_dur();
            self.clamp_view();
            debug!("timeline zoom -> ×{:.2} start={:.3}", self.tl_zoom, self.tl_start);
        } else if self.tl_zoom > 1.0 {
            self.tl_start -= dy / b.w.max(1.0) as f64 * self.view_dur();
            self.clamp_view();
            trace!("timeline pan -> start={:.3}", self.tl_start);
        }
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
                // 18a: show the nearest cached frame now, seek exactly once the pointer rests.
                if !force_seek && let Some((slot, f)) = self.filmstrip.nearest(t) {
                    if self.scrub_img.as_ref().is_none_or(|(s, _)| *s != slot)
                        && let Some(img) = bgra_image(f.bgra.clone(), f.w, f.h) {
                        trace!("scrub: cached slot {slot} (t={:.3}) for {t:.3}", f.t);
                        if let Some((_, old)) = self.scrub_img.replace((slot, img)) { self.stale_imgs.push(old); }
                    }
                    self.show_scrub = true;
                    self.scrub_dirty = true;
                    self.last_scrub_move = Instant::now();
                } else if force_seek || !self.player.is_seeking() {
                    self.player.seek(t);
                    self.drag_seek_t = Some(t);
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

    fn volume_from_slider(&mut self, p: Pt) {
        let b = self.vol_bounds.get();
        let frac = ((p.x - b.x) / b.w.max(1.0)).clamp(0.0, 1.0);
        self.set_volume(frac);
    }

    // ── Zoom UX (18b) ─────────────────────────────────────────────────────────

    /// Zooms to `z`, keeping the view centre (or the playhead, if visible) in place.
    fn set_zoom(&mut self, z: f64) {
        let vd = self.view_dur();
        let anchor = if self.cur_t >= self.tl_start && self.cur_t <= self.tl_start + vd { self.cur_t } else { self.tl_start + vd / 2.0 };
        let frac = (anchor - self.tl_start) / vd;
        self.tl_zoom = z.clamp(1.0, ZOOM_MAX);
        self.tl_start = anchor - frac * self.view_dur();
        self.clamp_view();
        debug!("zoom -> x{:.2} start={:.3}", self.tl_zoom, self.tl_start);
    }

    fn zoom_step(&mut self, factor: f64) { let z = self.tl_zoom * factor; self.set_zoom(z); }

    fn zoom_fit(&mut self) {
        debug!("zoom: fit");
        self.tl_zoom = 1.0;
        self.tl_start = 0.0;
    }

    fn zoom_in_out(&mut self) {
        let span = self.out_t - self.in_t;
        if span <= 1e-6 || span >= self.duration * 0.999 {
            debug!("zoom to IN-OUT: range is empty or whole video -> fit");
            self.zoom_fit();
            return;
        }
        self.tl_zoom = (self.duration / (span * 1.1)).clamp(1.0, ZOOM_MAX);
        self.tl_start = self.in_t - (self.view_dur() - span) / 2.0;
        self.clamp_view();
        debug!("zoom to IN-OUT -> x{:.2} start={:.3}", self.tl_zoom, self.tl_start);
    }

    fn zoom_from_slider(&mut self, p: Pt) {
        let b = self.zoom_bounds.get();
        let frac = ((p.x - b.x) / b.w.max(1.0)).clamp(0.0, 1.0) as f64;
        self.set_zoom(ZOOM_MAX.powf(frac));
    }

    fn minimap_t(&self, p: Pt) -> f64 {
        let b = self.mm_bounds.get();
        (((p.x - b.x) / b.w.max(1.0)).clamp(0.0, 1.0) as f64) * self.duration
    }

    /// Press on the minimap: grab the view box, or centre it on the click.
    fn minimap_down(&mut self, p: Pt) {
        let t = self.minimap_t(p);
        let vd = self.view_dur();
        self.mm_grab = if t >= self.tl_start && t <= self.tl_start + vd { t - self.tl_start } else { vd / 2.0 };
        debug!("minimap press t={t:.3} grab={:.3}", self.mm_grab);
        self.drag = Some(Drag::Minimap);
        self.minimap_drag(p);
    }

    fn minimap_drag(&mut self, p: Pt) {
        self.tl_start = self.minimap_t(p) - self.mm_grab;
        self.clamp_view();
        trace!("minimap pan -> start={:.3}", self.tl_start);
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
                    let (sw, sh) = (self.src_w as f32, self.src_h as f32);
                    crop::apply_drag(&mut r, h, delta, sw, sh);
                    // 16g: preset ratio, or Shift = keep the current ratio.
                    let ratio = self.crop_aspect.or_else(|| {
                        self.crop_rect.filter(|_| ev.modifiers.shift).map(|o| o.w / o.h.max(1.0))
                    });
                    if let Some(ratio) = ratio {
                        trace!("crop aspect enforced: {ratio:.3}");
                        crop::enforce_aspect(&mut r, h, ratio, sw, sh);
                    }
                    r.clamp_to(sw, sh);
                    self.crop_rect = Some(r);
                }
                self.last_mouse = p;
                cx.notify();
            }
            Some(Drag::Speed) => { self.speed_from_slider(p); cx.notify(); }
            Some(Drag::Volume) => { self.volume_from_slider(p); cx.notify(); }
            Some(Drag::Zoom) => { self.zoom_from_slider(p); cx.notify(); }
            Some(Drag::Minimap) => { self.minimap_drag(p); cx.notify(); }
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
                // 16j: hover preview over the timeline.
                let b = self.tl_bounds.get();
                let mb = self.mm_bounds.get();
                let hover_t = if b.contains(p) { Some(self.timeline_t(p)) }
                    else if mb.contains(p) { Some(self.minimap_t(p)) } else { None };
                if hover_t != self.hover_t {
                    trace!("timeline hover -> {hover_t:?}");
                    self.hover_t = hover_t;
                    cx.notify();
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
                // Land exactly on the intended frame once the scrub ends,
                // unless that exact seek already went out (a plain click).
                self.scrub_dirty = false;
                // Half a frame of slack: poll() may have snapped cur_t to the landed frame.
                let half_frame = 0.5 / self.fps.max(1.0);
                if self.drag_seek_t.is_some_and(|t| (t - self.cur_t).abs() < half_frame) {
                    debug!("drag end: already seeked to {:.3}, no second seek", self.cur_t);
                } else {
                    self.seek(self.cur_t);
                }
                self.drag_seek_t = None;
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
        debug!("CutvApp dropped: stopping playback, then cleaning up proxies");
        // The decode thread may still hold a proxy segment open; close it
        // first or that segment is left in %TEMP% (os error 32).
        self.player.shutdown();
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

        // 19u/19v: what the left column shows depends on the window mode and
        // the user's setup checklist.
        let ui = self.ui();
        let mut left = div()
            .relative()
            .flex_1()
            .min_w(px(200.0))
            .h_full()
            .flex()
            .flex_col()
            .child(self.render_transport(cx))
            .child(hsep())
            .child(self.render_video(cx))
            .child(hsep())
            .child(self.render_timecodes(cx));
        if ui.zoom && !self.insta { left = left.child(self.render_minimap(cx)); }
        left = left.child(self.render_timeline(cx));
        if self.insta {
            left = left.child(self.render_insta_bar(cx));
        } else if !self.panel_shown() {
            // No side panel: the CUT / GIF buttons sit under the timeline.
            left = left.child(div().flex_none().px(px(10.0)).pb(px(8.0)).child(self.render_actions(cx)));
        }

        let mut main_row = div().flex_1().min_h(px(100.0)).w_full().flex().flex_row();
        if self.panel_shown() {
            let sep = div().w(px(1.0)).h_full().flex_none().bg(c(SEP_CLR));
            main_row = if ui.panel == PanelSide::Left {
                main_row.child(self.render_panel(cx)).child(sep).child(left)
            } else {
                main_row.child(left).child(sep).child(self.render_panel(cx))
            };
        } else {
            main_row = main_row.child(left);
        }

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
            .child(main_row)
            .child(self.render_progress());

        if self.recent_open { root = root.child(self.render_recent_menu(cx)); }
        if !self.toasts.is_empty() { root = root.child(self.render_toasts(cx)); }
        if self.help_open { root = root.child(self.render_help(cx)); }
        if self.prefs_open { root = root.child(self.render_prefs(cx)); }
        if self.setup_open { root = root.child(self.render_setup(cx)); }
        if self.quit_confirm { root = root.child(self.render_quit_confirm(cx)); }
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

fn hw_force(p: settings::HwPref) -> Option<bool> {
    match p { settings::HwPref::Auto => None, settings::HwPref::On => Some(true), settings::HwPref::Off => Some(false) }
}

/// Starts the scrub proxy unless Preferences turned it off (18i).
fn start_proxy(st: &Settings, path: &str, waker: &Waker) -> crate::proxy::ProxyHandle {
    if st.proxy_enabled { spawn_proxy(path.to_string(), waker.clone()) } else {
        info!("scrub proxy disabled in Preferences");
        Default::default()
    }
}

fn fs_cap(st: &Settings) -> usize { st.filmstrip_mb.clamp(16, 4096) as usize * 1024 * 1024 }

/// Total size of cutv_proxy_* files in the temp dir.
fn proxy_cache_bytes() -> u64 {
    std::fs::read_dir(std::env::temp_dir()).map(|rd| rd.flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("cutv_proxy_"))
        .filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum()).unwrap_or(0)
}

fn hsep() -> Div { div().h(px(1.0)).w_full().flex_none().bg(c(SEP_CLR)) }

/// Plain dark button with a tooltip (16b). `fg` is the label colour.
fn btn(id: impl Into<gpui::ElementId>, label: impl Into<SharedString>, fg: u32, h: f32, tooltip: &str) -> Stateful<Div> {
    btn_base(id, fg, h, tooltip).child(label.into())
}

/// Button with a leading SVG icon and an optional label (17j).
fn ibtn(id: impl Into<gpui::ElementId>, icon_name: &str, label: &str, fg: u32, h: f32, tooltip: &str) -> Stateful<Div> {
    let b = btn_base(id, fg, h, tooltip).gap(px(6.0)).child(icon(icon_name, 14.0, c(fg)));
    if label.is_empty() { b } else { b.child(label.to_string()) }
}

fn btn_base(id: impl Into<gpui::ElementId>, fg: u32, h: f32, tooltip: &str) -> Stateful<Div> {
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
        .tooltip(tip(tooltip.to_string()))
}

/// Selectable option chip.
fn chip(id: impl Into<gpui::ElementId>, label: impl Into<SharedString>, selected: bool) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(8.0))
        .py(px(3.0))
        .rounded(px(3.0))
        .bg(c(if selected { C_SEL } else { BTN }))
        .hover(move |s| s.bg(c(if selected { C_SEL_HV } else { BTN_HV })))
        .cursor(CursorStyle::PointingHand)
        .text_size(px(12.0))
        .text_color(c(TXT))
        .child(label.into())
}

/// Chip with a leading SVG icon and an optional label (17j).
fn ichip(id: impl Into<gpui::ElementId>, icon_name: &str, label: &str, selected: bool) -> Stateful<Div> {
    let ch = chip(id, SharedString::default(), selected).flex().items_center().gap(px(5.0)).child(icon(icon_name, 12.0, c(TXT)));
    if label.is_empty() { ch } else { ch.child(label.to_string()) }
}

fn checkbox(id: &'static str, label: &'static str, on: bool, tooltip: &str) -> Stateful<Div> {
    div().id(id).flex().items_center().gap(px(6.0)).cursor(CursorStyle::PointingHand)
        .text_size(px(12.0))
        .tooltip(tip(tooltip.to_string()))
        .child(div().w(px(14.0)).h(px(14.0)).rounded(px(2.0)).border_1().border_color(c(TXT_DIM))
            .bg(c(if on { C_IN } else { BTN })))
        .child(label)
}

fn row() -> Div { div().flex().items_center().gap(px(6.0)).flex_wrap() }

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

/// Horizontal slider track + knob painted into a canvas; `bounds` records
/// where it was laid out so drags can map x -> value.
fn slider(bounds: Rc<Cell<Rf>>, frac: f32) -> impl IntoElement {
    canvas(
        move |b: Bounds<Pixels>, _, _| { bounds.set(Rf::from_bounds(b)); },
        move |b, _, window, _| {
            let r = Rf::from_bounds(b);
            let cy = r.cy();
            window.paint_quad(rquad(Rf { x: r.x, y: cy - 2.0, w: r.w, h: 4.0 }, 2.0, c(BTN_HV)));
            window.paint_quad(rquad(Rf { x: r.x, y: cy - 2.0, w: r.w * frac, h: 4.0 }, 2.0, c(C_IN)));
            let kx = r.x + r.w * frac;
            window.paint_quad(rquad(Rf { x: kx - 6.0, y: cy - 6.0, w: 12.0, h: 12.0 }, 6.0, c(TXT)));
        },
    )
    .size_full()
}

impl CutvApp {
    /// A clickable value that turns into a text field when clicked (16f).
    fn field(&self, id: &'static str, target: EditTarget, shown: String, color: u32, w: f32, cx: &mut Context<Self>) -> AnyElement {
        if let Some(e) = self.edit.as_ref().filter(|e| e.target == target) {
            return div().id(id).w(px(w)).h(px(22.0)).px(px(5.0)).flex().items_center()
                .bg(c(BG_DRK)).border_1().border_color(c(C_IN)).rounded(px(3.0))
                .font_family(MONO).text_size(px(12.0)).text_color(c(TXT)).overflow_hidden()
                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                    debug!("edit field: click outside, committing");
                    this.commit_edit();
                    cx.notify();
                }))
                .child(e.buf.clone()).child(div().w(px(1.0)).h(px(14.0)).ml(px(1.0)).bg(c(TXT)))
                .into_any_element();
        }
        let hint = match target {
            EditTarget::Template => "Click to edit the name template",
            EditTarget::Bitrate => "Click to type a bitrate, e.g. 8000 or 8M",
            _ => "Click to type an exact time",
        };
        div().id(id).w(px(w)).h(px(22.0)).px(px(5.0)).flex().items_center()
            .rounded(px(3.0)).hover(|s| s.bg(c(BTN_HV))).cursor(CursorStyle::IBeam)
            .font_family(MONO).text_size(px(12.0)).text_color(c(color)).overflow_hidden()
            .tooltip(tip(hint))
            .on_click(cx.listener(move |this, _, _, cx| { this.begin_edit(target); cx.notify(); }))
            .child(shown)
            .into_any_element()
    }

    fn render_video(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let bounds_cell = self.video_bounds.clone();
        let img = if self.show_scrub { self.scrub_img.as_ref().map(|(_, i)| i.clone()).or(self.video_img.clone()) } else { self.video_img.clone() };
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
        // 18h: fps/decode readout plus the latest status message (fades out).
        let mut bar = div().absolute().top(px(6.0)).left(px(8.0)).flex().items_center().gap(px(12.0))
            .font_family(MONO).text_size(px(11.0)).text_color(rgba(0xffffffa0));
        if self.video_img.is_some() {
            bar = bar.child(format!("{:.0} fps  ·  decode {}x{}", self.measured_fps, self.video_dims.0, self.video_dims.1));
        }
        if let Some((msg, col)) = self.status_overlay() {
            bar = bar.child(div().font_family(UI_FONT).px(px(6.0)).rounded(px(3.0)).bg(rgba(0x00000090)).text_color(col).child(msg));
        }
        v = v.child(bar);
        if let Some(u) = self.render_update_btn(cx) { v = v.child(u); }
        // 16j: hover preview of the nearest thumbnail, pinned to the bottom
        // of the video area right above the timeline.
        if let Some(ht) = self.hover_t
            && self.drag.is_none()
            && self.ui().thumbs {
            // 18g: the filmstrip frame wins whenever it is closer in time than the nearest strip thumb.
            let thumb = self.thumbs.iter().min_by(|a, b| (a.0 - ht).abs().total_cmp(&(b.0 - ht).abs()));
            let fs = self.hover_img.as_ref().map(|(_, i)| (self.hover_img_t, i));
            let near = match (fs, thumb) {
                (Some((ft, fi)), Some((tt, ti))) => Some(if (ft - ht).abs() <= (tt - ht).abs() { fi.clone() } else { ti.clone() }),
                (Some((_, fi)), None) => Some(fi.clone()),
                (None, Some((_, ti))) => Some(ti.clone()),
                (None, None) => None,
            };
            let vb = self.video_bounds.get();
            let tb = self.tl_bounds.get();
            let aspect = self.src_w as f32 / self.src_h.max(1) as f32;
            let pw = (HOVER_H * aspect).min(HOVER_MAX_W);
            let ph = pw / aspect;
            let x = (self.t_to_x(ht, tb) - vb.x - pw / 2.0).clamp(0.0, (vb.w - pw).max(0.0));
            let mut card = div().absolute().bottom(px(4.0)).left(px(x)).w(px(pw))
                .flex().flex_col().items_center().gap(px(2.0))
                .bg(rgba(0x000000c0)).rounded(px(3.0)).p(px(3.0));
            if let Some(img) = near {
                card = card.child(div().w(px(pw - 6.0)).h(px(ph)).child(canvas(|_, _, _| (), move |b, _, window, _| {
                    let _ = window.paint_image(b, b, px(0.0).into(), img, 0, false);
                }).size_full()));
            }
            v = v.child(card.child(div().font_family(MONO).text_size(px(11.0)).child(fmt_tc(ht))));
        }
        v
    }

    /// 18l: when zoomed, lay tiles edge to edge across the visible range,
    /// each showing the nearest filmstrip frame, else the nearest strip thumb.
    fn zoom_tiles(&mut self, start: f64, vd: f64, thumb_w: f32) -> Vec<(f64, Arc<RenderImage>)> {
        let w = self.tl_bounds.get().w;
        if w <= 0.0 || vd <= 0.0 { return self.thumbs.clone(); }
        let n = (w / thumb_w).ceil() as usize + 1;
        let step = vd * (thumb_w / w) as f64;
        let mut used = std::collections::HashSet::new();
        let mut out = Vec::with_capacity(n);
        for k in 0..n {
            let t = start + (k as f64 + 0.5) * step;
            let thumb = self.thumbs.iter()
                .min_by(|a, b| (a.0 - t).abs().total_cmp(&(b.0 - t).abs())).cloned();
            let fs = self.filmstrip.nearest(t);
            let use_fs = match (&fs, &thumb) {
                (Some((_, f)), Some((tt, _))) => (f.t - t).abs() < (tt - t).abs(),
                (Some(_), None) => true,
                _ => false,
            };
            if use_fs && let Some((slot, f)) = fs {
                used.insert(slot);
                let img = match self.tile_imgs.get(&slot) {
                    Some(i) => Some(i.clone()),
                    None => bgra_image(f.bgra.clone(), f.w, f.h).inspect(|i| { self.tile_imgs.insert(slot, i.clone()); }),
                };
                if let Some(img) = img { out.push((t, img)); continue; }
            }
            if let Some((_, img)) = thumb { out.push((t, img)); }
        }
        let stale: Vec<usize> = self.tile_imgs.keys().filter(|s| !used.contains(s)).copied().collect();
        for s in stale { if let Some(i) = self.tile_imgs.remove(&s) { self.stale_imgs.push(i); } }
        trace!("zoom tiles: {n} tiles, {} cached images", self.tile_imgs.len());
        out
    }

    fn render_timeline(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let bounds_cell = self.tl_bounds.clone();
        let (start, vd, in_t, out_t, pos) = (self.tl_start, self.view_dur(), self.in_t, self.out_t, self.cur_t);
        let hover = if self.drag.is_none() { self.hover_t } else { None };
        let zoomed = self.tl_zoom > 1.0;
        // Strip tiles keep the source aspect ratio (17h).
        let thumb_w = THUMB_H * self.src_w as f32 / self.src_h.max(1) as f32;
        let thumbs = if !self.ui().thumbs { Vec::new() } else if zoomed { self.zoom_tiles(start, vd, thumb_w) } else { self.thumbs.clone() };

        let paint = canvas(
            move |b: Bounds<Pixels>, _, _| { bounds_cell.set(Rf::from_bounds(b)); },
            move |b, _, window, cx| {
                let r = Rf::from_bounds(b);
                let tx = |t: f64| r.x + ((t - start) / vd) as f32 * r.w;
                window.paint_quad(fill(b, c(BG_DRK)));
                window.with_content_mask(Some(gpui::ContentMask { bounds: b }), |window| {
                    for (t, img) in thumbs {
                        let x0 = tx(t) - thumb_w / 2.0;
                        if x0 > r.right() || x0 + thumb_w < r.x { continue; }
                        let x0 = if zoomed { x0 } else { x0.clamp(r.x, (r.right() - thumb_w).max(r.x)) };
                        let tb = Rf { x: x0, y: r.y, w: thumb_w, h: THUMB_H }.to_bounds();
                        let _ = window.paint_image(tb, tb, px(0.0).into(), img, 0, false);
                    }
                    let (in_x, out_x) = (tx(in_t).clamp(r.x, r.right()), tx(out_t).clamp(r.x, r.right()));
                    let dim = rgba(0x00000078);
                    window.paint_quad(fill(Rf { x: r.x, y: r.y, w: (in_x - r.x).max(0.0), h: r.h }.to_bounds(), dim));
                    window.paint_quad(fill(Rf { x: out_x, y: r.y, w: (r.right() - out_x).max(0.0), h: r.h }.to_bounds(), dim));

                    for (t, col, left, label) in [(in_t, C_IN, true, "IN"), (out_t, C_OUT, false, "OUT")] {
                        let x = tx(t);
                        if x < r.x - 1.0 || x > r.right() + 1.0 { continue; }
                        let col = c(col);
                        window.paint_quad(fill(Rf { x: x - 1.0, y: r.y, w: 2.0, h: r.h }.to_bounds(), col));
                        let dx = if left { 8.0 } else { -8.0 };
                        tri(window, (x, r.y), (x + dx, r.y), (x, r.y + 11.0), col);
                        let lx = if left { x + 4.0 } else { x - 4.0 };
                        paint_text(window, cx, label, 9.0, col, UI_FONT, lx, r.y + 13.0, !left);
                    }
                    if let Some(h) = hover {
                        let hx = tx(h);
                        window.paint_quad(fill(Rf { x: hx - 0.5, y: r.y, w: 1.0, h: r.h }.to_bounds(), rgba(0xffffff60)));
                    }
                    let ph = tx(pos);
                    window.paint_quad(fill(Rf { x: ph - 0.5, y: r.y, w: 1.0, h: r.h }.to_bounds(), gpui::white()));
                    tri(window, (ph - 5.0, r.y), (ph + 5.0, r.y), (ph, r.y + 9.0), gpui::white());
                });
            },
        )
        .absolute()
        .size_full();

        div()
            .id("timeline")
            .relative()
            .flex_none()
            .h(px(self.tl_h()))
            .w_full()
            .cursor(CursorStyle::PointingHand)
            .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                this.timeline_down(pt(ev.position));
                cx.notify();
            }))
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                this.timeline_wheel(ev);
                cx.notify();
            }))
            .child(paint)
    }

    /// Full-duration overview above the timeline (18b): IN-OUT range,
    /// playhead and the visible window as a draggable box.
    fn render_minimap(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let bounds_cell = self.mm_bounds.clone();
        let (dur, in_t, out_t, pos, start, vd) = (self.duration.max(1e-6), self.in_t, self.out_t, self.cur_t, self.tl_start, self.view_dur());
        let hover = self.hover_t;
        let zoomed = self.tl_zoom > 1.0;
        let paint = canvas(
            move |b: Bounds<Pixels>, _, _| { bounds_cell.set(Rf::from_bounds(b)); },
            move |b, _, window, _| {
                let r = Rf::from_bounds(b);
                let tx = |t: f64| r.x + (t / dur) as f32 * r.w;
                window.paint_quad(fill(b, c(BG_DRK)));
                let (ix, ox) = (tx(in_t), tx(out_t));
                window.paint_quad(fill(Rf { x: ix, y: r.y + 4.0, w: (ox - ix).max(1.0), h: r.h - 8.0 }.to_bounds(), c(C_SEL)));
                window.paint_quad(fill(Rf { x: ix - 1.0, y: r.y, w: 2.0, h: r.h }.to_bounds(), c(C_IN)));
                window.paint_quad(fill(Rf { x: ox - 1.0, y: r.y, w: 2.0, h: r.h }.to_bounds(), c(C_OUT)));
                if zoomed {
                    let vr = Rf { x: tx(start), y: r.y + 1.0, w: ((vd / dur) as f32 * r.w).max(4.0), h: r.h - 2.0 };
                    window.paint_quad(gpui::quad(vr.to_bounds(), px(2.0), rgba(0xffffff22), px(1.0), rgba(0xffffffb0), gpui::BorderStyle::Solid));
                }
                if let Some(h) = hover {
                    window.paint_quad(fill(Rf { x: tx(h) - 0.5, y: r.y, w: 1.0, h: r.h }.to_bounds(), rgba(0xffffff60)));
                }
                window.paint_quad(fill(Rf { x: tx(pos) - 0.5, y: r.y, w: 1.0, h: r.h }.to_bounds(), gpui::white()));
            },
        ).size_full();
        div().id("minimap").flex_none().h(px(MM_H)).w_full().cursor(CursorStyle::PointingHand)
            .tooltip(tip("Overview: drag the box to move the zoomed view"))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                this.minimap_down(pt(ev.position));
                cx.notify();
            }))
            .child(paint)
    }

    /// Zoom out / slider / zoom in / Fit / IN-OUT controls (18b).
    fn render_zoom(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let frac = (self.tl_zoom.ln() / ZOOM_MAX.ln()).clamp(0.0, 1.0) as f32;
        div().flex().items_center().gap(px(4.0)).font_family(UI_FONT)
            .child(ibtn("z_out", "minus", "", TXT, 22.0, "Zoom out  (Ctrl + wheel)").px(px(5.0))
                .on_click(cx.listener(|this, _, _, cx| { this.zoom_step(0.5); cx.notify(); })))
            .child(div().id("z_slider").w(px(80.0)).h(px(22.0)).cursor(CursorStyle::PointingHand)
                .tooltip(tip(format!("Timeline zoom  x{:.1}", self.tl_zoom)))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    this.drag = Some(Drag::Zoom);
                    this.zoom_from_slider(pt(ev.position));
                    cx.notify();
                }))
                .child(slider(self.zoom_bounds.clone(), frac)))
            .child(ibtn("z_in", "plus", "", TXT, 22.0, "Zoom in  (Ctrl + wheel)").px(px(5.0))
                .on_click(cx.listener(|this, _, _, cx| { this.zoom_step(2.0); cx.notify(); })))
            .child(ibtn("z_fit", "zoom-fit", "", TXT, 22.0, "Fit whole video  (Z)").px(px(5.0))
                .on_click(cx.listener(|this, _, _, cx| { this.zoom_fit(); cx.notify(); })))
            .child(ibtn("z_range", "zoom-range", "", TXT, 22.0, "Zoom to IN-OUT  (Shift + Z)").px(px(5.0))
                .on_click(cx.listener(|this, _, _, cx| { this.zoom_in_out(); cx.notify(); })))
    }

    fn render_timecodes(&self, cx: &mut Context<Self>) -> impl IntoElement {
        // 18j: left/right groups share the spare width equally (flex_1, basis 0)
        // and the zoom readout has a fixed slot, so the centre group never moves.
        let zoom = if self.tl_zoom > 1.0 { format!("×{:.1}", self.tl_zoom) } else { String::new() };
        div()
            .flex_none()
            .h(px(34.0))
            .w_full()
            .px(px(10.0))
            .flex()
            .items_center()
            .font_family(MONO)
            .child(div().flex_1().flex_basis(px(0.0)).flex().items_center().gap(px(4.0))
                .child(div().text_size(px(11.0)).text_color(c(C_IN)).child("IN"))
                .child(self.field("tc_in", EditTarget::In, fmt_tc(self.in_t), C_IN, 100.0, cx)))
            .child(div().flex_none().flex().items_center().gap(px(10.0))
                .child(self.field("tc_cur", EditTarget::Cur, fmt_tc(self.cur_t), TXT, 104.0, cx))
                .when(self.ui().zoom && !self.insta, |d| d
                    .child(self.render_zoom(cx))
                    .child(div().w(px(44.0)).text_size(px(10.0)).text_color(c(TXT_DIM)).child(zoom))))
            .child(div().flex_1().flex_basis(px(0.0)).flex().items_center().justify_end().gap(px(4.0))
                .child(div().text_size(px(11.0)).text_color(c(C_OUT)).child("OUT"))
                .child(self.field("tc_out", EditTarget::Out, fmt_tc(self.out_t), C_OUT, 100.0, cx))
                .child(div().text_size(px(11.0)).text_color(c(TXT_DIM)).child(format!("/ {}", fmt_tc(self.duration)))))
    }

    fn render_transport(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let playing = !self.player.paused;
        let (mute_lbl, mute_fg) = if self.muted { ("volume-mute", C_OUT) } else { ("volume", TXT) };
        let vol_frac = if self.muted { 0.0 } else { self.volume };
        let vb = self.vol_bounds.clone();

        let open = div().flex().items_center().gap(px(1.0))
            .child(ibtn("t_open", "folder-open", "Open", TXT, 32.0, "Open a video (or drop one on the window)")
                .on_click(cx.listener(|this, _, window, cx| { debug!("Open clicked"); this.open_video(window); cx.notify(); })))
            .child(ibtn("t_recent", "chevron-down", "", TXT, 32.0, "Recent files").px(px(6.0))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.prefs_open = false;
                    this.recent_open = !this.recent_open;
                    debug!("recent menu -> {}", this.recent_open);
                    cx.notify();
                })));

        let open = open.when(!self.insta, |o| o.child(ibtn("t_prefs", "settings", "", TXT, 32.0, "Preferences").px(px(8.0)).ml(px(4.0))
            .on_click(cx.listener(|this, _, _, cx| {
                debug!("preferences opened");
                this.recent_open = false;
                this.prefs_open = true;
                cx.notify();
            }))));
        let ui = self.ui();
        let step = ui.frame_step && !self.insta;

        let center = div().flex().items_center().gap(px(4.0))
            .child(ibtn("t_start", "skip-start", "", TXT, 32.0, "Go to start").on_click(cx.listener(|this, _, _, cx| {
                debug!("transport: to start"); this.seek(0.0); cx.notify();
            })))
            .child(ibtn("t_back5", "rewind", "", TXT, 32.0, "Back 5 s  (←)").on_click(cx.listener(|this, _, _, cx| {
                debug!("transport: -5s"); this.nudge(-5.0); cx.notify();
            })))
            .when(step, |d| d.child(ibtn("t_back1", "step-back", "1f", TXT, 32.0, "Previous frame  (,  hold to repeat)").on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                debug!("transport: -1f pressed"); this.btn_hold_dir = -1; cx.notify();
            }))))
            .child(
                ibtn("t_play", if playing { "pause" } else { "play" }, if playing { "Pause" } else { "Play" }, TXT, 32.0, "Play / pause  (Space)")
                    .w(px(88.0)).text_size(px(13.0)).font_weight(FontWeight::BOLD)
                    .on_click(cx.listener(|this, _, _, cx| { this.toggle_play(); cx.notify(); })),
            )
            .when(step, |d| d.child(ibtn("t_fwd1", "step-forward", "1f", TXT, 32.0, "Next frame  (.  hold to repeat)").on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                debug!("transport: +1f pressed"); this.btn_hold_dir = 1; cx.notify();
            }))))
            .child(ibtn("t_fwd5", "fast-forward", "", TXT, 32.0, "Forward 5 s  (→)").on_click(cx.listener(|this, _, _, cx| {
                debug!("transport: +5s"); this.nudge(5.0); cx.notify();
            })))
            .child(ibtn("t_end", "skip-end", "", TXT, 32.0, "Go to end").on_click(cx.listener(|this, _, _, cx| {
                debug!("transport: to end"); let d = this.duration; this.seek(d); cx.notify();
            })));

        let right = div().flex().items_center().gap(px(4.0))
            .when(ui.volume, |d| d.child(ibtn("t_mute", mute_lbl, "", mute_fg, 32.0, "Mute  (M)")
                .on_click(cx.listener(|this, _, _, cx| { this.toggle_mute(); cx.notify(); })))
            .child(div().id("vol").w(px(80.0)).h(px(20.0)).cursor(CursorStyle::PointingHand)
                .tooltip(tip(format!("Volume {:.0}%  (↑ / ↓)", self.volume * 100.0)))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    debug!("volume slider pressed");
                    this.drag = Some(Drag::Volume);
                    this.volume_from_slider(pt(ev.position));
                    cx.notify();
                }))
                .child(slider(vb, vol_frac))))
            .child(btn("t_help", "?", TXT, 32.0, "Keyboard shortcuts  (? / F1)")
                .on_click(cx.listener(|this, _, _, cx| { debug!("help button"); this.help_open = true; cx.notify(); })))
            .when(!self.insta && ui.panel != PanelSide::Hidden, |d| d.child(ibtn("t_panel", if self.panel_collapsed { "panel-left" } else { "panel-right" }, "Panel", TXT_DIM, 32.0, "Show / hide the side panel  (Tab)")
                .on_click(cx.listener(|this, _, _, cx| { this.toggle_panel(); cx.notify(); }))));

        div()
            .flex_none()
            .h(px(self.bar_h()))
            .w_full()
            .px(px(8.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .child(open)
            .child(center)
            .child(right)
    }

    fn render_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let sections = div()
            .id("panel")
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .px(px(12.0))
            .pb(px(12.0))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child({ let b = self.render_trim(cx).into_any_element(); self.foldable("Trim", b, cx) });
        // 19v: unticked tools are left out of the panel.
        let ui = self.ui();
        let sections = if ui.speed { sections.child({ let b = self.render_speed(cx).into_any_element(); self.foldable("Speed", b, cx) }) } else { sections };
        let sections = if ui.crop { sections.child({ let b = self.render_crop(cx).into_any_element(); self.foldable("Crop", b, cx) }) } else { sections };
        let sections = if ui.export_opts || ui.gif { sections.child({ let b = self.render_export(cx).into_any_element(); self.foldable("Export", b, cx) }) } else { sections };
        let sections = if ui.export_list { sections.child(self.render_jobs(cx)) } else { sections };
        div().w(px(self.panel_w())).flex_none().h_full().bg(c(BG_PNL)).flex().flex_col()
            .child(sections)
            .child(div().flex_none().px(px(12.0)).pb(px(12.0))
                .border_t_1().border_color(c(BG_DRK))
                .child(self.render_actions(cx)))
    }

    /// CUT / GIF buttons with their size estimates, pinned under the
    /// scrolling panel sections (17i).
    fn render_actions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (_, est_video, est_gif) = self.estimate();
        let video_size = est_video.map_or("~ ?".to_string(), |b| format!("~{}", fmt_bytes(b)));
        let gif_size = format!("~{}", fmt_bytes(est_gif));
        let size_lbl = |s: String| div().text_size(px(11.0)).text_color(c(TXT_DIM)).font_family(MONO).child(s);
        div().pt(px(8.0)).flex().gap(px(6.0))
                .child(div().flex_1().flex().flex_col().gap(px(2.0))
                    .child(ibtn("cut", "scissors", "CUT", 0x111111, 40.0, "Export IN → OUT as video  (Enter)")
                        .bg(c(0xeeeeee)).hover(|s| s.bg(c(0xffffff)))
                        .text_size(px(14.0)).font_weight(FontWeight::BOLD)
                        .on_click(cx.listener(|this, _, _, cx| { debug!("CUT clicked"); this.do_cut(); cx.notify(); })))
                    .child(size_lbl(video_size)))
                .when(self.ui().gif, |d| d.child(div().w(px(90.0)).flex().flex_col().gap(px(2.0))
                    .child(btn("gif", "GIF", TXT, 40.0, "Export IN → OUT as an animated GIF  (G)")
                        .text_size(px(14.0)).font_weight(FontWeight::BOLD)
                        .on_click(cx.listener(|this, _, _, cx| { debug!("GIF clicked"); this.do_gif(); cx.notify(); })))
                    .child(size_lbl(gif_size))))
    }

    fn render_trim(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let len = (self.out_t - self.in_t).max(0.0);
        div().flex().flex_col().gap(px(4.0))
            .child(row()
                .child(div().w(px(30.0)).text_size(px(12.0)).text_color(c(C_IN)).child("IN"))
                .child(self.field("p_in", EditTarget::In, fmt_tc(self.in_t), C_IN, 100.0, cx))
                .child(btn("p_set_in", "Set", C_IN, 22.0, "Set IN at the playhead  (I: at the hover line, else the playhead)").on_click(cx.listener(|this, _, _, cx| { this.set_in(); cx.notify(); })))
                .child(btn("p_jump_in", "Go", TXT, 22.0, "Jump to IN  (Shift+I)").on_click(cx.listener(|this, _, _, cx| { this.jump_in(); cx.notify(); }))))
            .child(row()
                .child(div().w(px(30.0)).text_size(px(12.0)).text_color(c(C_OUT)).child("OUT"))
                .child(self.field("p_out", EditTarget::Out, fmt_tc(self.out_t), C_OUT, 100.0, cx))
                .child(btn("p_set_out", "Set", C_OUT, 22.0, "Set OUT at the playhead  (O: at the hover line, else the playhead)").on_click(cx.listener(|this, _, _, cx| { this.set_out(); cx.notify(); })))
                .child(btn("p_jump_out", "Go", TXT, 22.0, "Jump to OUT  (Shift+O)").on_click(cx.listener(|this, _, _, cx| { this.jump_out(); cx.notify(); }))))
            .child(div().text_size(px(12.0)).text_color(c(TXT_DIM)).child(format!("Length  {}", fmt_tc(len))))
            .child(row()
                .child(btn("p_from", "From start", TXT_DIM, 22.0, "Move IN to the start").on_click(cx.listener(|this, _, _, cx| { this.cut_from_start(); cx.notify(); })))
                .child(btn("p_to", "To end", TXT_DIM, 22.0, "Move OUT to the end").on_click(cx.listener(|this, _, _, cx| { this.cut_to_end(); cx.notify(); })))
                .child(btn("p_clear", "Clear", TXT_DIM, 22.0, "Clear IN/OUT  (Backspace)").on_click(cx.listener(|this, _, _, cx| { this.clear_in_out(); cx.notify(); }))))
            .child(row()
                .child(ibtn("p_play_range", "play", "Play IN-OUT", TXT, 22.0, "Play the selection once  (P)").on_click(cx.listener(|this, _, _, cx| { this.play_in_out(); cx.notify(); })))
                .child(ichip("p_loop", "loop", "Loop", self.loop_range).tooltip(tip("Loop the selection  (L)"))
                    .on_click(cx.listener(|this, _, _, cx| { this.toggle_loop(); cx.notify(); }))))
    }

    fn render_speed(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let frac = ((self.speed / SPEED_MIN).ln() / (SPEED_MAX / SPEED_MIN).ln()).clamp(0.0, 1.0) as f32;
        let sb = self.slider_bounds.clone();
        div().flex().flex_col().gap(px(6.0))
            .child(div().flex().items_center().gap(px(8.0))
                .child(div().id("speed_slider").h(px(20.0)).flex_1().cursor(CursorStyle::PointingHand)
                    .tooltip(tip("Playback and export speed, 0.1× – 10×"))
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                        debug!("speed slider pressed");
                        this.drag = Some(Drag::Speed);
                        this.speed_from_slider(pt(ev.position));
                        cx.notify();
                    }))
                    .child(slider(sb, frac)))
                .child(div().w(px(48.0)).font_family(MONO).text_size(px(12.0)).child(format!("{:.2}×", self.speed))))
            .child(row()
                .child(checkbox("keep_pitch", "Keep pitch", self.keep_pitch, "Keep the audio pitch when the speed changes")
                    .on_click(cx.listener(|this, _, _, cx| { let k = !this.keep_pitch; this.set_keep_pitch(k); cx.notify(); })))
                .child(btn("speed_reset", "Reset 1×", TXT_DIM, 22.0, "Back to normal speed")
                    .on_click(cx.listener(|this, _, _, cx| { this.set_speed(1.0); cx.notify(); }))))
    }

    fn render_crop(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let readout = match self.crop_rect {
            Some(r) => format!("{} × {}  at  {}, {}", r.w.round() as i32, r.h.round() as i32, r.x.round() as i32, r.y.round() as i32),
            None => format!("Off  (full {} × {})", self.src_w, self.src_h),
        };
        let mut aspects = row();
        for (i, (label, a)) in ASPECTS.iter().copied().enumerate() {
            aspects = aspects.child(chip(("aspect", i), label, self.crop_aspect == a && self.crop_rect.is_some())
                .on_click(cx.listener(move |this, _, _, cx| { this.set_crop_aspect(a); cx.notify(); })));
        }
        div().flex().flex_col().gap(px(6.0))
            .child(row()
                .child(chip("crop_toggle", if self.crop_mode { "Editing crop" } else { "Edit crop" }, self.crop_mode)
                    .tooltip(tip("Show the crop box on the video to drag / resize it"))
                    .on_click(cx.listener(|this, _, _, cx| { this.toggle_crop_mode(); cx.notify(); })))
                .child(btn("crop_reset", "Reset", TXT_DIM, 22.0, "Remove the crop")
                    .on_click(cx.listener(|this, _, _, cx| { this.clear_crop(); cx.notify(); }))))
            .child(div().font_family(MONO).text_size(px(12.0)).text_color(c(if self.crop_rect.is_some() { C_IN } else { TXT_DIM })).child(readout))
            .child(aspects)
            .child(div().text_size(px(11.0)).text_color(c(TXT_DIM)).child("Shift-drag a handle to keep the ratio"))
    }

    fn render_export(&self, cx: &mut Context<Self>) -> impl IntoElement {
        type Opts = crate::export::ExportOpts;
        let o = self.export_opts;
        let (src_fps, src_h) = (self.fps, self.src_h);
        let label = |t: &'static str| div().text_size(px(12.0)).text_color(c(TXT_DIM)).child(t);
        let weak = cx.weak_entity();
        let set = |f: Box<dyn Fn(&mut Opts)>| {
            let w = weak.clone();
            move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                let _ = w.update(cx, |this, cx| {
                    f(&mut this.export_opts);
                    debug!("export opts -> {:?}", this.export_opts);
                    this.mark_settings();
                    cx.notify();
                });
            }
        };

        let mut res = row().child(chip("res_src", format!("Source ({src_h}p)"), o.height.is_none()).on_click(set(Box::new(|o| o.height = None))));
        for (i, p) in [2160u32, 1440, 1080, 720, 480, 360].into_iter().enumerate() {
            res = res.child(chip(("res", i), format!("{p}p"), o.height == Some(p)).on_click(set(Box::new(move |o| o.height = Some(p)))));
        }
        let mut fr = row().child(chip("fps_src", format!("Source ({src_fps:.0})"), o.fps.is_none()).on_click(set(Box::new(|o| o.fps = None))));
        for (i, f) in [60.0f64, 30.0, 25.0, 24.0, 15.0].into_iter().enumerate() {
            fr = fr.child(chip(("fps", i), format!("{f:.0}"), o.fps == Some(f)).on_click(set(Box::new(move |o| o.fps = Some(f)))));
        }
        let mut br = row()
            .child(chip("br_auto", "Auto", o.bitrate_kbps.is_none()).on_click(set(Box::new(|o| o.bitrate_kbps = None))))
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
                .child(ichip("br_dec", "minus", "", false).on_click(set(step(-500))))
                .child(self.field("br_val", EditTarget::Bitrate, format!("{b} kbps"), TXT, 90.0, cx))
                .child(ichip("br_inc", "plus", "", false).on_click(set(step(500))));
        }

        // Codec / container / audio pickers (20b).
        use crate::formats::{ACodec, Container, VCodec, holds_audio, video_name};
        let out = self.out_format();
        let src_ext = Path::new(&self.path).extension().unwrap_or_default().to_string_lossy().to_lowercase();
        let mut vc = row();
        for (i, v) in VCodec::ALL.into_iter().enumerate() {
            let (name, help) = match v {
                VCodec::Source => (format!("Source ({})", self.src_rates.v_codec.map_or("?".into(), video_name)), "Keep the source's codec"),
                VCodec::H264 => ("H.264".into(), "Plays everywhere"),
                VCodec::Hevc => ("HEVC".into(), "Smaller than H.264; most recent devices"),
                VCodec::Av1 => ("AV1".into(), "Smallest files; slow to export without an RTX 40 or newer"),
                VCodec::Vp9 => ("VP9".into(), "Good for the web; always encoded on the CPU, so slower"),
            };
            vc = vc.child(chip(("vcodec", i), name, o.vcodec == v).tooltip(tip(help)).on_click(set(Box::new(move |o| o.vcodec = v))));
        }
        let mut ct = row();
        for (i, k) in Container::ALL.into_iter().enumerate() {
            let (name, help) = match k {
                Container::Source => (format!("Source (.{src_ext})"), "Keep the source's file type when it can hold the chosen codec, else MKV"),
                Container::Mp4 => ("MP4".into(), "Plays everywhere"),
                Container::FragMp4 => ("Fragmented MP4".into(), "For streaming; stays readable if writing is interrupted. Some editors don't open it"),
                Container::HybridMp4 => ("Hybrid MP4".into(), "Readable if writing is interrupted, and a normal MP4 once finished"),
                Container::Mkv => ("MKV".into(), "Holds every codec; not every player or website takes it"),
            };
            ct = ct.child(chip(("container", i), name, o.container == k).tooltip(tip(help)).on_click(set(Box::new(move |o| o.container = k))));
        }
        let mut ac = row();
        for (i, a) in ACodec::ALL.into_iter().enumerate() {
            let help = if holds_audio(&out.ext, a) { a.name().to_string() }
                else { format!("{} doesn't fit in .{}: used for audio-only export, CUT uses {}", a.name(), out.ext, out.audio.name()) };
            ac = ac.child(chip(("acodec", i), a.name(), o.acodec == a).tooltip(tip(help)).on_click(set(Box::new(move |o| o.acodec = a))));
        }
        let mut ab = row().child(chip("abr_auto", "Auto", o.audio_kbps.is_none()).on_click(set(Box::new(|o| o.audio_kbps = None))));
        for (i, k) in [96u32, 128, 192, 256, 320].into_iter().enumerate() {
            ab = ab.child(chip(("abr", i), format!("{k}k"), o.audio_kbps == Some(k)).on_click(set(Box::new(move |o| o.audio_kbps = Some(k)))));
        }
        let result = format!("Saves as .{}: {}{}", out.ext, video_name(out.video),
            if self.src_rates.has_audio { format!(" + {}", out.audio.name()) } else { String::new() });

        let folder = match &self.settings.out_dir {
            Some(d) => trunc(&file_name(d), 22),
            None => "Next to source".into(),
        };
        let (est_dur, _, _) = self.estimate();
        let est = format!("Output length {}", fmt_tc(est_dur));

        div().flex().flex_col().gap(px(6.0))
            .child(checkbox("normalize", "Normalize (H.264 + AAC .mp4)", o.is_normalized(),
                    "On: always H.264/AAC in .mp4, plays everywhere. Off: keep the source codec and container.")
                .on_click(set(Box::new(|o| o.set_normalized(!o.is_normalized())))))
            .child(label("Video codec")).child(vc)
            .child(label("Container")).child(ct)
            .child(label("Resolution")).child(res)
            .child(label("Framerate")).child(fr)
            .child(label("Video bitrate")).child(br)
            .child(label("Audio codec")).child(ac)
            .when(!o.acodec.lossless(), |d| d.child(label("Audio bitrate")).child(ab))
            .child(row().child(btn("audio_only", format!("Export audio only (.{})", o.acodec.audio_ext()), TXT, 22.0, "Save just the sound of IN → OUT")
                .on_click(cx.listener(|this, _, _, cx| { debug!("audio-only export clicked"); this.do_cut_audio(); cx.notify(); }))))
            .child(div().text_size(px(12.0)).text_color(c(TXT)).child(result))
            .child(div().text_size(px(11.0)).text_color(c(TXT_DIM)).child(format!("Saving to: {folder}  (Preferences)")))
            .child(div().text_size(px(12.0)).text_color(c(TXT)).child(est))
            .child(row()
                .child(btn("reset_export", "Reset export settings", TXT_DIM, 22.0, "H.264 + AAC .mp4, source resolution / framerate, auto bitrates")
                    .on_click(set(Box::new(|o| *o = Default::default())))))
            .child({ let b = self.render_gif_opts(cx).into_any_element(); self.foldable("GIF", b, cx) })
    }

    /// Output folder picker + name template (moved from the side panel into Preferences, 18i).
    fn render_output_prefs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let label = |t: &'static str| div().text_size(px(12.0)).text_color(c(TXT_DIM)).child(t);
        let folder = match &self.settings.out_dir {
            Some(d) => trunc(&file_name(d), 30),
            None => "Next to source".into(),
        };
        div().flex().flex_col().gap(px(6.0))
            .child(label("File name  ({stem} {kind} {ts} {in} {out})"))
            .child(self.field("tpl", EditTarget::Template, self.settings.name_template.clone(), TXT, 380.0, cx))
            .child(row()
                .child(div().text_size(px(12.0)).text_color(c(TXT_DIM)).child("Folder"))
                .child(btn("out_dir", folder, TXT, 22.0, "Choose the output folder").on_click(cx.listener(|this, _, _, cx| {
                    debug!("output folder picker");
                    if let Some(d) = rfd::FileDialog::new().set_title("Output folder").pick_folder() {
                        let d = d.to_string_lossy().to_string();
                        info!("output folder -> {d}");
                        this.settings.out_dir = Some(d);
                        this.mark_settings();
                    } else {
                        debug!("output folder picker cancelled");
                    }
                    cx.notify();
                })))
                .child(ibtn("out_dir_reset", "reset", "", TXT_DIM, 22.0, "Save next to the source file").on_click(cx.listener(|this, _, _, cx| {
                    debug!("output folder reset to source folder");
                    this.settings.out_dir = None;
                    this.mark_settings();
                    cx.notify();
                }))))
            .child(checkbox("p_openfolder", "Open folder after export", self.settings.open_folder_after_export,
                    "Show the exported file in Explorer when an export finishes")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.settings.open_folder_after_export = !this.settings.open_folder_after_export;
                    debug!("pref open_folder_after_export -> {}", this.settings.open_folder_after_export);
                    this.mark_settings(); cx.notify();
                })))
    }

    /// GIF settings (Phase 17c): width, fps, gifski quality, fast mode, loop.
    fn render_gif_opts(&self, cx: &mut Context<Self>) -> impl IntoElement {
        type G = crate::gif::GifOpts;
        let g = self.settings.gif;
        let label = |t: &'static str| div().text_size(px(12.0)).text_color(c(TXT_DIM)).child(t);
        let weak = cx.weak_entity();
        let set = |f: Box<dyn Fn(&mut G)>| {
            let w = weak.clone();
            move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                let _ = w.update(cx, |this, cx| {
                    f(&mut this.settings.gif);
                    debug!("gif opts -> {:?}", this.settings.gif);
                    this.mark_settings();
                    cx.notify();
                });
            }
        };
        let mut wr = row().child(chip("gw_src", "Source", g.width.is_none()).on_click(set(Box::new(|g| g.width = None))));
        for (i, w) in [320u32, 480, 640, 800, 1080].into_iter().enumerate() {
            wr = wr.child(chip(("gw", i), format!("{w}"), g.width == Some(w)).on_click(set(Box::new(move |g| g.width = Some(w)))));
        }
        let mut fr = row();
        for (i, f) in [10.0f64, 15.0, 20.0, 25.0, 30.0].into_iter().enumerate() {
            fr = fr.child(chip(("gfps", i), format!("{f:.0}"), (g.fps - f).abs() < 1e-6).on_click(set(Box::new(move |g| g.fps = f))));
        }
        let q = |d: i32| -> Box<dyn Fn(&mut G)> { Box::new(move |g: &mut G| g.quality = (g.quality as i32 + d).clamp(1, 100) as u8) };
        let qr = row()
            .child(ichip("gq_dec", "minus", "", false).on_click(set(q(-5))))
            .child(div().font_family(MONO).text_size(px(12.0)).child(format!("{}", g.quality)))
            .child(ichip("gq_inc", "plus", "", false).on_click(set(q(5))));
        div().flex().flex_col().gap(px(6.0))
            .child(label("Width (px, never upscaled)")).child(wr)
            .child(label("Framerate")).child(fr)
            .child(label("Quality (1–100)")).child(qr)
            .child(checkbox("gif_fast", "Fast mode", g.fast, "gifski fast mode: encodes quicker, slightly worse quality")
                .on_click(set(Box::new(|g| g.fast = !g.fast))))
            .child(checkbox("gif_loop", "Loop forever", g.loop_forever, "Off: the GIF plays once and stops")
                .on_click(set(Box::new(|g| g.loop_forever = !g.loop_forever))))
            .child(row().child(btn("gif_reset", "Reset GIF settings", TXT_DIM, 22.0, "800 px, 20 fps, quality 90, loop")
                .on_click(set(Box::new(|g| *g = Default::default())))))
    }

    fn render_jobs(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.jobs.is_empty() { return div().into_any_element(); }
        if self.is_folded("Exports") { return self.section_hdr("Exports", cx).into_any_element(); }
        let mut list = div().flex().flex_col().gap(px(6.0)).child(self.section_hdr("Exports", cx));
        for (i, j) in self.jobs.iter().enumerate() {
            let (state, col) = match &j.state {
                JobState::Running => (format!("{:.0}%", self.cut_progress * 100.0), TXT),
                JobState::Done => ("Done".into(), C_IN),
                JobState::Failed(_) => ("Failed".into(), C_OUT),
                JobState::Cancelled => ("Cancelled".into(), TXT_DIM),
            };
            let mut item = div().flex().flex_col().gap(px(3.0)).p(px(6.0)).rounded(px(3.0)).bg(c(BTN))
                .child(div().flex().justify_between().gap(px(6.0)).text_size(px(12.0))
                    .child(div().overflow_hidden().child(format!("{}  {}", j.kind, trunc(&j.name, 26))))
                    .child(div().flex_none().text_color(c(col)).child(state)));
            if let JobState::Failed(msg) = &j.state {
                item = item.child(div().text_size(px(11.0)).text_color(c(TXT_DIM)).child(msg.clone()));
            }
            match j.state {
                JobState::Running => {
                    let frac = self.cut_progress.clamp(0.0, 1.0);
                    item = item
                        .child(div().h(px(3.0)).w_full().bg(c(BG_DRK)).child(div().h_full().w(gpui::relative(frac)).bg(c(C_IN))))
                        .child(btn(("job_cancel", i), "Cancel", C_OUT, 20.0, "Stop this export and delete the partial file")
                            .on_click(cx.listener(move |this, _, _, cx| { this.cancel_job(i); cx.notify(); })));
                }
                JobState::Done => {
                    let p = j.out_path.clone();
                    item = item.child(btn(("job_show", i), "Show in folder", TXT, 20.0, "Open Explorer with the file selected")
                        .on_click(cx.listener(move |_, _, _, cx| {
                            debug!("reveal {p}");
                            cx.reveal_path(Path::new(&p));
                        })));
                }
                _ => {}
            }
            list = list.child(item);
        }
        list.into_any_element()
    }

    fn render_recent_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut menu = div()
            .id("recent_menu")
            .occlude()
            .absolute()
            .left(px(8.0))
            .top(px(44.0)) // under the controls row, which is on top since 18h
            .w(px(360.0))
            .p(px(6.0))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .bg(c(BG))
            .border_1()
            .border_color(c(0x333333))
            .rounded(px(4.0))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                if this.recent_open {
                    debug!("recent menu closed (click outside)");
                    this.recent_open = false;
                    cx.notify();
                }
            }))
            .child(div().px(px(4.0)).text_size(px(11.0)).text_color(c(TXT_DIM)).child("Recent files"));
        if self.settings.recent.is_empty() {
            menu = menu.child(div().px(px(4.0)).text_size(px(12.0)).text_color(c(TXT_DIM)).child("Nothing yet"));
        }
        for (i, p) in self.settings.recent.iter().enumerate() {
            let exists = Path::new(p).exists();
            let path = p.clone();
            menu = menu.child(
                div().id(("recent", i)).px(px(6.0)).py(px(4.0)).rounded(px(3.0))
                    .hover(|s| s.bg(c(BTN_HV))).cursor(CursorStyle::PointingHand)
                    .flex().flex_col()
                    .tooltip(tip(p.clone()))
                    .child(div().text_size(px(12.0)).text_color(c(if exists { TXT } else { TXT_DIM }))
                        .child(trunc(&file_name(p), 48)))
                    .child(div().text_size(px(10.0)).text_color(c(TXT_DIM)).child(trunc(
                        &Path::new(p).parent().map(|d| d.to_string_lossy().to_string()).unwrap_or_default(), 60)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        debug!("recent file clicked: {path}");
                        this.open_path(path.clone(), window);
                        cx.notify();
                    })),
            );
        }
        menu
    }

    fn render_toasts(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let right = if self.panel_shown() && self.ui().panel == PanelSide::Right { self.panel_w() + 12.0 } else { 12.0 };
        let mut col = div().absolute().right(px(right)).bottom(px(80.0)).w(px(320.0)).flex().flex_col().gap(px(6.0));
        for (i, t) in self.toasts.iter().enumerate() {
            let mut toast = div().id(("toast", i)).occlude().p(px(10.0)).rounded(px(4.0))
                .bg(c(0x222222)).border_l(px(3.0)).border_color(c(if t.ok { C_IN } else { C_OUT }))
                .flex().flex_col().gap(px(6.0))
                .text_size(px(12.0))
                .child(t.msg.clone());
            if let Some(p) = t.reveal.clone() {
                toast = toast.child(btn(("toast_show", i), "Show in folder", TXT, 20.0, "Open Explorer with the file selected")
                    .on_click(cx.listener(move |_, _, _, cx| {
                        debug!("toast reveal {p}");
                        cx.reveal_path(Path::new(&p));
                    })));
            }
            col = col.child(toast);
        }
        col
    }

    fn render_help(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div().flex().flex_col().gap(px(3.0));
        let ui = self.ui();
        // 19v: list only the shortcuts of tools that are on screen.
        let shown = |k: &str| match k {
            "↑ / ↓" | "M" => ui.volume,
            "G" => ui.gif || self.insta,
            "Ctrl + wheel" | "Z / Shift + Z" => ui.zoom && !self.insta,
            "Tab" => !self.insta && ui.panel != PanelSide::Hidden,
            "Shift + drag" => ui.crop && !self.insta,
            _ => true,
        };
        for (k, d) in SHORTCUTS.iter().filter(|(k, _)| shown(k)) {
            list = list.child(div().flex().gap(px(12.0)).text_size(px(13.0))
                .child(div().w(px(130.0)).flex_none().font_family(MONO).text_color(c(C_IN)).child(*k))
                .child(div().child(*d)));
        }
        div()
            .id("help_backdrop")
            .occlude()
            .absolute()
            .size_full()
            .bg(rgba(0x000000a0))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                debug!("help closed (click)");
                this.help_open = false;
                cx.notify();
            }))
            .child(div().w(px(460.0)).p(px(18.0)).bg(c(BG)).border_1().border_color(c(0x333333)).rounded(px(6.0))
                .flex().flex_col().gap(px(10.0))
                .child(div().text_size(px(17.0)).font_weight(FontWeight::BOLD).child("Keyboard shortcuts"))
                .child(list)
                .child(div().text_size(px(11.0)).text_color(c(TXT_DIM)).child("Click a timecode to type an exact time. Click anywhere to close.")))
    }

    /// Preferences modal (18i): Playback & proxy / Output / App tabs.
    fn render_prefs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let st = &self.settings;
        let label = |t: &'static str| div().text_size(px(12.0)).text_color(c(TXT_DIM)).mt(px(4.0)).child(t);
        let tab = |i: u8, name: &'static str, sel: bool| chip(("p_tab", i as usize), name, sel)
            .on_click(cx.listener(move |this, _, _, cx| { debug!("prefs tab -> {i}"); this.prefs_tab = i; cx.notify(); }));
        let tabs = row().child(tab(0, "Playback & proxy", self.prefs_tab == 0))
            .child(tab(1, "Output", self.prefs_tab == 1)).child(tab(2, "App", self.prefs_tab == 2));

        let body: AnyElement = match self.prefs_tab {
            0 => {
                let mut res = row();
                for h in [540u32, 720, 1080] {
                    res = res.child(chip(("p_ph", h as usize), format!("{h}p"), st.proxy_height == h)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            info!("pref proxy_height -> {h} (applies to the next opened file)");
                            this.settings.proxy_height = h;
                            crate::proxy::set_max_height(h);
                            this.mark_settings(); cx.notify();
                        })));
                }
                let mut mem = row();
                for mb in [64u32, 128, 256, 512] {
                    mem = mem.child(chip(("p_fs", mb as usize), format!("{mb} MB"), st.filmstrip_mb == mb)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            info!("pref filmstrip_mb -> {mb} (applies to the next opened file)");
                            this.settings.filmstrip_mb = mb;
                            this.mark_settings(); cx.notify();
                        })));
                }
                let mut hw = row();
                for (i, (name, v)) in [("Auto", settings::HwPref::Auto), ("On", settings::HwPref::On), ("Off", settings::HwPref::Off)].into_iter().enumerate() {
                    hw = hw.child(chip(("p_hw", i), name, st.hw_decode == v)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            info!("pref hw_decode -> {v:?}");
                            this.settings.hw_decode = v;
                            crate::proxy::set_hw_decode(hw_force(v));
                            this.mark_settings(); cx.notify();
                        })));
                }
                div().flex().flex_col().gap(px(6.0))
                    .child(checkbox("p_proxy", "Build a scrub proxy", st.proxy_enabled,
                            "Short-GOP preview copy for fast exact seeking. Off: seek on the source only.")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.settings.proxy_enabled = !this.settings.proxy_enabled;
                            info!("pref proxy_enabled -> {} (applies to the next opened file)", this.settings.proxy_enabled);
                            this.mark_settings(); cx.notify();
                        })))
                    .child(label("Proxy resolution")).child(res)
                    .child(row().child(btn("p_clear_proxy", "Clear proxy cache", TXT, 22.0, "Delete cached cutv_proxy_* files in the temp folder (the one in use stays)")
                        .on_click(cx.listener(|this, _, _, cx| {
                            let before = proxy_cache_bytes();
                            crate::proxy::clear_unused_proxies();
                            let freed = before.saturating_sub(proxy_cache_bytes());
                            info!("proxy cache cleared: {freed} bytes freed");
                            this.status = format!("Proxy cache cleared: {} freed", fmt_bytes(freed as f64));
                            cx.notify();
                        }))))
                    .child(label("Filmstrip memory (instant scrub)")).child(mem)
                    .child(label("Hardware decode")).child(hw)
                    .child(div().text_size(px(11.0)).text_color(c(TXT_DIM))
                        .child("Proxy and memory changes apply to the next opened file."))
                    .into_any_element()
            }
            1 => self.render_output_prefs(cx).into_any_element(),
            _ => {
                let mut rc = row();
                for n in [5usize, 10, 20] {
                    rc = rc.child(chip(("p_rc", n), n.to_string(), st.recent_max == n)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            debug!("pref recent_max -> {n}");
                            this.settings.recent_max = n;
                            this.settings.recent.truncate(n);
                            this.mark_settings(); cx.notify();
                        })));
                }
                div().flex().flex_col().gap(px(6.0))
                    .child(checkbox("p_upd", "Check for updates at startup", st.update_check, "Off: never contact the release server")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.settings.update_check = !this.settings.update_check;
                            info!("pref update_check -> {}", this.settings.update_check);
                            this.mark_settings(); cx.notify();
                        })))
                    .child(checkbox("p_remember", "Remember speed and volume between files", st.remember_playback,
                            "Off: each opened file starts at 1x speed and 100% volume")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.settings.remember_playback = !this.settings.remember_playback;
                            debug!("pref remember_playback -> {}", this.settings.remember_playback);
                            this.mark_settings(); cx.notify();
                        })))
                    .child(checkbox("p_confirm", "Confirm before quitting while exporting", st.confirm_quit, "Off: closing the window cancels a running export")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.settings.confirm_quit = !this.settings.confirm_quit;
                            debug!("pref confirm_quit -> {}", this.settings.confirm_quit);
                            this.mark_settings(); cx.notify();
                        })))
                    .child(label("Recent files kept")).child(rc)
                    .child(row().child(btn("p_clear_recent", "Clear recent", TXT, 22.0, "Forget the recent files list")
                        .on_click(cx.listener(|this, _, _, cx| {
                            info!("recent files cleared");
                            this.settings.recent.clear();
                            this.mark_settings();
                            this.status = "Recent files cleared".into();
                            cx.notify();
                        }))))
                    .child(label("Layout"))
                    .child(row().child(btn("p_customize", "Customize layout", TXT, 22.0, "Pick your tools and layout again (\"Make CutV yours\")")
                        .on_click(cx.listener(|this, _, _, cx| { info!("prefs: customize layout"); this.open_setup(); cx.notify(); }))))
                    .child(label("Troubleshooting"))
                    .child(row().child(btn("p_open_logs", "Open log folder", TXT, 22.0, "Session logs (newest 10) to attach to a bug report")
                        .on_click(cx.listener(|this, _, _, cx| {
                            let dir = crate::log_dir();
                            info!("open log folder: {}", dir.display());
                            if let Err(e) = std::process::Command::new("explorer").arg(&dir).spawn() {
                                warn!("open log folder failed: {e}");
                                this.status = format!("Couldn't open {}", dir.display());
                            }
                            cx.notify();
                        }))))
                    .child(div().text_size(px(12.0)).text_color(c(TXT_DIM)).mt(px(4.0)).child(format!("CutV v{} · AGPL-3.0-or-later", updater::VERSION)))
                    .child(row().child(btn("p_licenses", "Licenses", TXT, 22.0, "Show LICENSE.txt and the third-party notices installed with CutV")
                        .on_click(cx.listener(|this, _, _, cx| {
                            // Installed next to the exe by cutv.iss (19b).
                            let notices = std::env::current_exe().ok()
                                .and_then(|p| p.parent().map(|d| d.join("THIRD_PARTY_NOTICES.md")));
                            match notices {
                                Some(p) if p.exists() => {
                                    info!("show licenses: {}", p.display());
                                    if let Err(e) = std::process::Command::new("explorer").arg(format!("/select,{}", p.display())).spawn() {
                                        warn!("show licenses failed: {e}");
                                    }
                                }
                                other => {
                                    debug!("licenses: notices not found next to the exe ({other:?})");
                                    this.status = "License files ship with the installer; see LICENSE in the source repo".into();
                                }
                            }
                            cx.notify();
                        }))))
                    .into_any_element()
            }
        };

        div().id("prefs_backdrop").occlude().absolute().size_full().bg(rgba(0x000000a0))
            .flex().items_center().justify_center()
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                debug!("preferences closed (click outside)");
                this.prefs_open = false;
                cx.notify();
            }))
            .child(div().id("prefs").w(px(440.0)).p(px(18.0)).bg(c(BG)).border_1().border_color(c(0x333333)).rounded(px(6.0))
                .flex().flex_col().gap(px(10.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(div().text_size(px(17.0)).font_weight(FontWeight::BOLD).child("Preferences"))
                .child(tabs)
                .child(body)
                .child(div().text_size(px(11.0)).text_color(c(TXT_DIM)).child("Esc or click outside to close.")))
    }

    /// Insta-cut bottom bar (19u): Save MP4 / Save GIF with size estimates,
    /// and a way out to the full editor.
    fn render_insta_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (_, est_video, est_gif) = self.estimate();
        let video_size = est_video.map_or("~ ?".to_string(), |b| format!("~{}", fmt_bytes(b)));
        let gif_size = format!("~{}", fmt_bytes(est_gif));
        let size_lbl = |s: String| div().text_size(px(11.0)).text_color(c(TXT_DIM)).font_family(MONO).child(s);
        div().flex_none().px(px(10.0)).py(px(8.0)).flex().items_end().gap(px(8.0))
            .child(div().flex_1().flex().flex_col().gap(px(2.0))
                .child(ibtn("insta_mp4", "scissors", "Save MP4", 0x111111, 40.0, "Save IN → OUT as an MP4 (H.264 + AAC)  (Enter)")
                    .bg(c(0xeeeeee)).hover(|s| s.bg(c(0xffffff)))
                    .text_size(px(14.0)).font_weight(FontWeight::BOLD)
                    .on_click(cx.listener(|this, _, _, cx| { debug!("insta: Save MP4 clicked"); this.do_cut(); cx.notify(); })))
                .child(size_lbl(video_size)))
            .child(div().flex_1().flex().flex_col().gap(px(2.0))
                .child(btn("insta_gif", "Save GIF", TXT, 40.0, "Save IN → OUT as an animated GIF  (G)")
                    .text_size(px(14.0)).font_weight(FontWeight::BOLD)
                    .on_click(cx.listener(|this, _, _, cx| { debug!("insta: Save GIF clicked"); this.do_gif(); cx.notify(); })))
                .child(size_lbl(gif_size)))
            .child(btn("insta_full", "Open in full editor", TXT_DIM, 40.0, "Keep this video and IN / OUT, switch to the full CutV window")
                .on_click(cx.listener(|this, _, window, cx| { this.leave_insta(window); cx.notify(); })))
    }

    /// Insta-cut → full editor (19u): restores the editor's own speed and
    /// export settings and maximizes the window; IN / OUT and position stay.
    fn leave_insta(&mut self, window: &mut Window) {
        info!("insta: switching to the full editor");
        self.insta = false;
        self.speed = self.settings.speed;
        if (self.speed - 1.0).abs() > 1e-6 { self.player.set_speed(self.speed); }
        self.export_opts = self.settings.export_opts();
        window.set_window_title(&format!("CutV v{}  —  {}", updater::VERSION, file_name(&self.path)));
        if !window.is_maximized() { window.zoom_window(); }
        if !self.settings.setup_done { self.open_setup(); }
    }

    /// Editor → Insta-cut defaults (19u): 1x speed, no crop, plain MP4 export.
    /// The editor's own settings stay in `settings` (see `save_settings`).
    fn enter_insta_defaults(&mut self) {
        debug!("insta: speed 1x, no crop, normalized MP4 export");
        if (self.speed - 1.0).abs() > 1e-6 { self.player.set_speed(1.0); }
        self.speed = 1.0;
        self.crop_rect = None;
        self.crop_mode = false;
        self.export_opts = crate::export::ExportOpts::default();
    }

    /// "Make CutV yours" (19v): what you do → tools → layout.
    fn render_setup(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let d = self.setup_draft;
        let step = self.setup_step;
        let h2 = |t: &'static str| div().text_size(px(13.0)).font_weight(FontWeight::BOLD).mt(px(6.0)).child(t);
        let note = |t: &'static str| div().text_size(px(12.0)).text_color(c(TXT_DIM)).child(t);
        let tool = |id: &'static str, label: &'static str, on: bool, help: &'static str, get: fn(&mut UiProfile) -> &mut bool| {
            checkbox(id, label, on, help).on_click(cx.listener(move |this, _, _, cx| {
                let f = get(&mut this.setup_draft);
                *f = !*f;
                debug!("setup: {id} -> {}", *f);
                cx.notify();
            }))
        };

        let body = match step {
            0 => {
                let mut list = div().flex().flex_col().gap(px(6.0));
                for (i, u) in Usage::ALL.into_iter().enumerate() {
                    list = list.child(chip(("setup_use", i), u.label(), self.setup_usage == Some(u)).py(px(6.0))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.setup_usage = Some(u);
                            this.setup_draft = u.preset(this.setup_draft);
                            info!("setup: usage {u:?} -> {:?}", this.setup_draft);
                            cx.notify();
                        })));
                }
                div().flex().flex_col().gap(px(8.0))
                    .child(h2("What do you mostly do?"))
                    .child(note("This only pre-ticks the next step. You can change every tick."))
                    .child(list)
                    .into_any_element()
            }
            1 => div().flex().flex_col().gap(px(7.0))
                .child(h2("Which tools do you want?"))
                .child(note("Trim (IN / OUT and CUT) is always on. Unticked tools are hidden and their shortcuts are off."))
                .child(tool("su_speed", "Speed (slow motion, fast forward)", d.speed, "Speed section in the side panel", |p| &mut p.speed))
                .child(tool("su_crop", "Crop with aspect presets", d.crop, "Crop section in the side panel", |p| &mut p.crop))
                .child(tool("su_gif", "GIF export", d.gif, "GIF button and G", |p| &mut p.gif))
                .child(tool("su_opts", "Export options (codec, container, audio, bitrate, resolution)", d.export_opts, "Export section in the side panel", |p| &mut p.export_opts))
                .child(tool("su_zoom", "Timeline zoom and minimap", d.zoom, "Zoom controls, minimap, Z and Ctrl + wheel", |p| &mut p.zoom))
                .child(tool("su_thumbs", "Thumbnails and hover preview", d.thumbs, "Thumbnail strip on the timeline and the preview card", |p| &mut p.thumbs))
                .child(tool("su_step", "Frame-step buttons", d.frame_step, "1f buttons in the top row (the , and . keys always work)", |p| &mut p.frame_step))
                .child(tool("su_vol", "Volume and mute", d.volume, "Volume slider, mute button, ↑ / ↓ and M", |p| &mut p.volume))
                .child(tool("su_jobs", "Export list", d.export_list, "Running and finished exports in the side panel", |p| &mut p.export_list))
                .child(tool("su_insta", "Insta-cut in the right-click menu", d.insta_menu, "Adds \"Insta-cut with CutV\" to Explorer's right-click menu for videos", |p| &mut p.insta_menu))
                .into_any_element(),
            _ => {
                let pick = |id: &'static str, i: usize, label: &'static str, sel: bool, set: fn(&mut UiProfile)| {
                    chip((id, i), label, sel).on_click(cx.listener(move |this, _, _, cx| {
                        set(&mut this.setup_draft);
                        debug!("setup: {id}[{i}] -> {label}");
                        cx.notify();
                    }))
                };
                div().flex().flex_col().gap(px(6.0))
                    .child(h2("Side panel"))
                    .child(row()
                        .child(pick("su_panel", 0, "Right", d.panel == PanelSide::Right, |p| p.panel = PanelSide::Right))
                        .child(pick("su_panel", 1, "Left", d.panel == PanelSide::Left, |p| p.panel = PanelSide::Left))
                        .child(pick("su_panel", 2, "Hidden (buttons under the timeline)", d.panel == PanelSide::Hidden, |p| p.panel = PanelSide::Hidden)))
                    .child(h2("Spacing"))
                    .child(row()
                        .child(pick("su_dens", 0, "Comfortable", d.density == Density::Comfortable, |p| p.density = Density::Comfortable))
                        .child(pick("su_dens", 1, "Compact", d.density == Density::Compact, |p| p.density = Density::Compact)))
                    .child(h2("Timeline height"))
                    .child(row()
                        .child(pick("su_tl", 0, "Small", d.timeline == TimelineSize::Small, |p| p.timeline = TimelineSize::Small))
                        .child(pick("su_tl", 1, "Medium", d.timeline == TimelineSize::Medium, |p| p.timeline = TimelineSize::Medium))
                        .child(pick("su_tl", 2, "Large", d.timeline == TimelineSize::Large, |p| p.timeline = TimelineSize::Large)))
                    .child(h2("Open videos in"))
                    .child(row()
                        .child(pick("su_open", 0, "Full editor", d.open_in == OpenIn::Editor, |p| p.open_in = OpenIn::Editor))
                        .child(pick("su_open", 1, "Insta-cut", d.open_in == OpenIn::Insta, |p| p.open_in = OpenIn::Insta)))
                    .into_any_element()
            }
        };

        let mut nav = div().flex().items_center().gap(px(8.0))
            .child(btn("su_skip", "Skip", TXT_DIM, 30.0, "Keep everything as it is  (Esc)")
                .on_click(cx.listener(|this, _, _, cx| { this.finish_setup(false); cx.notify(); })))
            .child(div().flex_1().text_size(px(11.0)).text_color(c(TXT_DIM)).child(format!("Step {} of 3", step + 1)));
        if step > 0 {
            nav = nav.child(btn("su_back", "Back", TXT, 30.0, "Previous step")
                .on_click(cx.listener(|this, _, _, cx| { this.setup_step -= 1; debug!("setup: step {}", this.setup_step); cx.notify(); })));
        }
        nav = if step < 2 {
            nav.child(btn("su_next", "Next", 0x111111, 30.0, "Next step").bg(c(0xeeeeee)).hover(|s| s.bg(c(0xffffff)))
                .on_click(cx.listener(|this, _, _, cx| { this.setup_step += 1; debug!("setup: step {}", this.setup_step); cx.notify(); })))
        } else {
            nav.child(btn("su_done", "Done", 0x111111, 30.0, "Save this layout").bg(c(0xeeeeee)).hover(|s| s.bg(c(0xffffff)))
                .on_click(cx.listener(|this, _, _, cx| { this.finish_setup(true); cx.notify(); })))
        };

        div()
            .id("setup_backdrop")
            .occlude()
            .absolute()
            .size_full()
            .bg(rgba(0x000000b0))
            .flex()
            .items_center()
            .justify_center()
            .child(div().id("setup_card").w(px(520.0)).max_h(px(620.0)).overflow_y_scroll()
                .p(px(18.0)).bg(c(BG)).border_1().border_color(c(0x333333)).rounded(px(6.0))
                .flex().flex_col().gap(px(12.0))
                .child(div().text_size(px(18.0)).font_weight(FontWeight::BOLD).child("Make CutV yours"))
                .child(body)
                .child(nav))
    }

    fn render_quit_confirm(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("quit_backdrop")
            .occlude()
            .absolute()
            .size_full()
            .bg(rgba(0x000000b0))
            .flex()
            .items_center()
            .justify_center()
            .child(div().w(px(380.0)).p(px(18.0)).bg(c(BG)).border_1().border_color(c(C_OUT)).rounded(px(6.0))
                .flex().flex_col().gap(px(12.0))
                .child(div().text_size(px(16.0)).font_weight(FontWeight::BOLD).child("An export is still running"))
                .child(div().text_size(px(13.0)).text_color(c(TXT_DIM)).child("Quitting now cancels it and deletes the unfinished file."))
                .child(div().flex().justify_end().gap(px(8.0))
                    .child(btn("quit_keep", "Keep exporting", TXT, 30.0, "Close this and keep the export running  (Esc)")
                        .on_click(cx.listener(|this, _, _, cx| { debug!("quit: keep exporting"); this.quit_confirm = false; cx.notify(); })))
                    .child(btn("quit_anyway", "Quit anyway", C_OUT, 30.0, "Cancel the export and close CutV")
                        .on_click(cx.listener(|this, _, window, cx| {
                            info!("quit confirmed during export: cancelling and closing");
                            if let Some(i) = this.active_job { this.cancel_job(i); }
                            if let Some(j) = this.active_job.and_then(|i| this.jobs.get(i)) {
                                // The export thread is abandoned; remove what it wrote so far.
                                let _ = std::fs::remove_file(&j.out_path);
                            }
                            this.quit_ok = true;
                            this.quit_confirm = false;
                            window.remove_window();
                            cx.notify();
                        })))))
    }

    fn status_is_err(&self) -> bool {
        let l = self.status.to_lowercase();
        l.contains("error") || l.contains("fail") || l.contains("cannot") || l.contains("can't")
    }

    fn status_life(&self) -> f64 { if self.status_is_err() { STATUS_ERR_SECS } else { STATUS_SECS } }

    /// Status message for the video overlay bar with its fade alpha (18h).
    fn status_overlay(&self) -> Option<(String, Hsla)> {
        let age = self.status_at.elapsed().as_secs_f64();
        let life = self.status_life();
        if self.status.is_empty() || age >= life { return None; }
        let a = ((life - age) / 0.6).clamp(0.0, 1.0) as f32;
        let mut col = if self.status_is_err() { c(C_OUT) } else { c(TXT) };
        col.a = a;
        Some((self.status.clone(), col))
    }

    fn render_progress(&self) -> impl IntoElement {
        let frac = self.cut_progress.clamp(0.0, 1.0);
        div().flex_none().h(px(3.0)).w_full().bg(c(BG_DRK)).child(
            div().h_full().w(gpui::relative(frac)).bg(c(C_IN)),
        )
    }

    /// "Update & restart" button, shown top-right on the video (18h; was in the status bar).
    fn render_update_btn(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ready = self.update.lock().unwrap().clone()?;
        Some(div().absolute().top(px(4.0)).right(px(6.0)).child(
                div().id("update_btn").h(px(18.0)).px(px(8.0)).flex().items_center().rounded(px(3.0))
                    .bg(c(C_SEL)).hover(|s| s.bg(c(C_SEL_HV))).cursor(CursorStyle::PointingHand)
                    .text_size(px(11.0)).text_color(c(TXT))
                    .child(format!("Update to v{} & restart", ready.version))
                    .on_click(cx.listener(move |this, _, _, _| {
                        debug!("update button clicked: v{}", ready.version);
                        this.player.pause();
                        crate::proxy::cleanup_all_proxies();
                        updater::install_and_restart(&ready, &this.path);
                    })),
        ).into_any_element())
    }
}
