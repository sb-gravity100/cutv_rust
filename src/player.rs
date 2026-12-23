// Playback via `ffmpeg-next` (decode) + `cpal` (audio output); this replaced
// the earlier GStreamer `playbin` pipeline — see PLAN.md's "Migration to GPUI +
// ffmpeg-next playback" (Phase 15b).
//
// Design (chosen to avoid Approach 3's failure modes: black screen on load,
// seek freezes, A/V drift):
// - One decode thread owns the demuxer and both decoders. The UI-side
//   `Player` talks to it only through a command channel plus a small shared
//   state block; it never blocks on decode.
// - Every `seek()` bumps a generation counter. `is_seeking()` stays true
//   until a frame tagged with the latest generation reaches `poll()`. A
//   seek in progress aborts as soon as a newer generation is requested, so
//   a burst of seeks can't queue up behind each other.
// - Frame-exact seek = demuxer seek to the keyframe before `t`, decode
//   forward, drop frames before `t`, deliver the first frame at/after `t`
//   — also while paused (so a fresh `Player` + paused seek always shows a
//   frame: no black screen on load).
// - Audio: decoder -> libavfilter graph (speed via atempo / asetrate, then
//   `aformat` to packed f32 stereo at the device rate) -> a sample queue
//   drained by the cpal callback. During playback the audio clock (samples
//   actually consumed by the device) is master and video frames are
//   presented against it; with no audio stream / no device, a wall clock.
// - The UI-facing frame slot holds one frame; newer frames overwrite older
//   ones (same "newest wins" as the old appsink max-buffers=1).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use ffmpeg_next as ff;
use ff::{format, frame, media, software::scaling};
use log::{debug, error, info, trace, warn};

/// One decoded video frame, ready for upload.
///
/// Pixel data is **BGRA** (4 bytes/pixel, tightly packed rows, `w*h*4`
/// bytes) — changed from RGB in Phase 15b because GPUI's image path takes
/// BGRA natively. callers wrapping it as a `gpui::RenderImage` need no swizzle (see app.rs).
pub struct DecodedFrame {
    pub bgra: Vec<u8>,
    pub w: u32,
    pub h: u32,
}

const AV_TIME_BASE: f64 = 1_000_000.0;
/// Video frames decoded ahead of the clock during playback.
const VQ_CAP: usize = 8;
/// Hard cap on queued video frames even when audio is starving.
const VQ_HARD_CAP: usize = 64;
/// Seconds of device audio buffered ahead.
const AQ_TARGET: f64 = 1.0;
const AQ_LOW: f64 = 0.25;
const AQ_HARD: f64 = 3.0;
/// Frames are converted to BGRA at most this size (fit, never upscaled).
/// Preview only; the scrub proxy is already 1280x720 (proxy.rs).
const PREVIEW_MAX_W: u32 = 1920;
const PREVIEW_MAX_H: u32 = 1080;
/// Max time one fill pass may spend decoding before presenting (Phase 17b).
const FILL_BUDGET: Duration = Duration::from_millis(12);
/// During playback a late frame (clock already past it) is still converted
/// if nothing was converted for this long, so the picture keeps moving
/// even when decode can't keep up with the clock.
const LATE_CONVERT_EVERY: Duration = Duration::from_millis(50);
/// Playback publishes at most ~60 frames/s to the UI: above that every
/// frame is an extra RenderImage upload the screen can't show.
const MIN_PUBLISH_GAP: Duration = Duration::from_micros(16_000);

enum Cmd {
    Play,
    Pause,
    Seek { t: f64, epoch: u64 },
    SetSpeed(f64),
    SetKeepPitch(bool),
    Quit,
}

/// State the decode thread publishes for the UI thread.
struct UiShared {
    frame: Option<(u64, DecodedFrame)>,
    pos_gen: u64,
    pos: f64,
    duration: f64,
}

/// State shared between the decode thread and the cpal callback.
struct AudioShared {
    queue: VecDeque<f32>, // interleaved stereo f32 at device rate
    consumed: u64,        // stereo frames consumed since `anchor_t`
    anchor_t: f64,
    speed: f64,
    playing: bool,
    eof: bool,            // source audio exhausted: keep the clock running on silence
}

impl AudioShared {
    fn clock(&self, dev_rate: u32) -> f64 {
        self.anchor_t + self.consumed as f64 / dev_rate as f64 * self.speed
    }
    fn reset(&mut self, t: f64) {
        self.queue.clear();
        self.consumed = 0;
        self.anchor_t = t;
        self.eof = false;
    }
}

pub struct Player {
    pub duration: f64,
    pub position: f64,
    pub paused: bool,
    fps: f64,

    cmd_tx: Sender<Cmd>,
    ui: Arc<Mutex<UiShared>>,
    latest_gen: Arc<AtomicU64>,
    muted: Arc<AtomicBool>,
    volume: Arc<AtomicU32>, // f32 bits, 0.0-1.0
    // True from seek() until a frame of the latest generation arrives via
    // poll(). app.rs's held frame-stepping and timeline drag check this
    // before issuing another seek so each one actually lands.
    seeking: bool,
    seek_issued_at: Option<Instant>,
    _stream: Option<cpal::Stream>, // must stay alive for audio output
    /// Decode thread, joined by `shutdown()` so its file handles are closed
    /// before the proxy temp files are deleted (19, v0.4.1 left one behind).
    decode: Option<thread::JoinHandle<()>>,
}

impl Player {
    pub fn new(path: &str, duration: f64, fps: f64) -> Self {
        Self::open(path, None, duration, fps)
    }

    /// Phase 18c: plays `path` (the source) but routes seeks into finished
    /// scrub-proxy segments to those segment files; segments that are not
    /// built yet are played from the source. Playback crosses segment
    /// boundaries on its own (next segment if built, else the source).
    pub fn with_proxy(path: &str, segs: crate::proxy::ProxyHandle, duration: f64, fps: f64) -> Self {
        Self::open(path, Some(segs), duration, fps)
    }

    fn open(path: &str, segs: Option<crate::proxy::ProxyHandle>, duration: f64, fps: f64) -> Self {
        info!("Player::new path={path} duration={duration:.3} fps={fps:.3} proxy_segments={}", segs.is_some());
        let ui = Arc::new(Mutex::new(UiShared { frame: None, pos_gen: 0, pos: 0.0, duration }));
        let latest_gen = Arc::new(AtomicU64::new(0));
        let muted = Arc::new(AtomicBool::new(false));
        let volume = Arc::new(AtomicU32::new(1.0f32.to_bits()));
        let audio = Arc::new(Mutex::new(AudioShared {
            queue: VecDeque::new(), consumed: 0, anchor_t: 0.0, speed: 1.0, playing: false, eof: false,
        }));

        let (stream, dev_rate) = match open_audio(audio.clone(), muted.clone(), volume.clone()) {
            Ok((s, r)) => (Some(s), Some(r)),
            Err(e) => {
                warn!("Player: no audio output ({e}); video will run on a wall clock");
                (None, None)
            }
        };

        let (cmd_tx, cmd_rx) = mpsc::channel();
        let ctx = DecodeCtx {
            path: path.to_string(), fps: fps.max(1.0), ui: ui.clone(), latest_gen: latest_gen.clone(),
            audio, dev_rate, segs,
        };
        let decode = thread::Builder::new()
            .name("cutv-decode".into())
            .spawn(move || {
                if let Err(e) = decode_thread(ctx, cmd_rx) {
                    error!("decode thread failed: {e:#}");
                }
                debug!("decode thread exited");
            })
            .expect("spawn decode thread");

        let mut p = Player {
            duration, position: 0.0, paused: true, fps: fps.max(1.0),
            cmd_tx, ui, latest_gen, muted, volume, seeking: false, seek_issued_at: None, _stream: stream,
            decode: Some(decode),
        };
        // Preroll: a paused seek to 0 delivers the first frame immediately.
        p.seek(0.0);
        p
    }

    fn send(&self, c: Cmd) {
        if self.cmd_tx.send(c).is_err() {
            warn!("Player: decode thread is gone; command dropped");
        }
    }

    pub fn play(&mut self) {
        debug!("play() at {:.3}", self.position);
        self.paused = false;
        self.send(Cmd::Play);
    }

    pub fn pause(&mut self) {
        debug!("pause() at {:.3}", self.position);
        self.paused = true;
        self.send(Cmd::Pause);
    }

    /// Frame-exact seek; works paused or playing.
    pub fn seek(&mut self, t: f64) {
        let t = if self.duration > 0.0 { t.clamp(0.0, self.duration) } else { t.max(0.0) };
        let epoch = self.latest_gen.fetch_add(1, Ordering::SeqCst) + 1;
        debug!("seek({t:.3}) epoch={epoch}");
        self.seeking = true;
        self.seek_issued_at = Some(Instant::now());
        self.position = t;
        self.send(Cmd::Seek { t, epoch });
    }

    pub fn is_seeking(&self) -> bool {
        self.seeking
    }

    /// Pauses, then seeks exactly ±n frames.
    pub fn step_frames(&mut self, n: i32) {
        if !self.paused {
            self.pause();
        }
        let target = (self.position + n as f64 / self.fps).clamp(0.0, self.duration.max(0.0));
        debug!("step_frames({n}) {:.3} -> {target:.3}", self.position);
        self.seek(target);
    }

    /// Zeroes output samples; the audio clock keeps running.
    pub fn set_mute(&mut self, m: bool) {
        debug!("set_mute({m})");
        self.muted.store(m, Ordering::Relaxed);
    }

    /// Output gain, 0.0-1.0 (applied in the cpal callback).
    pub fn set_volume(&mut self, v: f32) {
        let v = v.clamp(0.0, 1.0);
        debug!("set_volume({v:.2})");
        self.volume.store(v.to_bits(), Ordering::Relaxed);
    }

    /// Changes playback rate, keeping the current position (re-seeks so the
    /// audio filter graph restarts cleanly).
    pub fn set_speed(&mut self, rate: f64) {
        let rate = rate.clamp(0.1, 10.0);
        debug!("set_speed({rate}) at {:.3}", self.position);
        self.send(Cmd::SetSpeed(rate));
        let pos = self.position;
        self.seek(pos);
    }

    /// true: atempo (pitch preserved); false: asetrate (pitch follows speed).
    pub fn set_keep_pitch(&mut self, keep: bool) {
        debug!("set_keep_pitch({keep}) at {:.3}", self.position);
        self.send(Cmd::SetKeepPitch(keep));
        let pos = self.position;
        self.seek(pos);
    }

    /// Refresh position/duration and return the newest frame produced since
    /// the last poll, if any. Call once per UI frame.
    pub fn poll(&mut self) -> Option<DecodedFrame> {
        let latest = self.latest_gen.load(Ordering::SeqCst);
        let mut ui = self.ui.lock().unwrap();
        if ui.duration > 0.0 {
            self.duration = ui.duration;
        }
        if ui.pos_gen == latest {
            self.position = ui.pos;
        }
        let (epoch, f) = ui.frame.take()?;
        drop(ui);
        if epoch != latest {
            trace!("poll: dropping stale frame epoch={epoch} latest={latest}");
            return None;
        }
        if self.seeking {
            self.seeking = false;
            if let Some(t0) = self.seek_issued_at.take() {
                debug!("seek landed epoch={epoch} in {:?}", t0.elapsed());
            }
        }
        trace!("poll: frame {}x{} pos={:.3}", f.w, f.h, self.position);
        Some(f)
    }
}

impl Player {
    /// Stops the decode thread and waits (up to 1 s) for it to exit, so the
    /// files it has open are closed. Used on app exit before the proxy
    /// cleanup; safe to call more than once.
    pub fn shutdown(&mut self) {
        let Some(h) = self.decode.take() else { return };
        debug!("Player shutdown: stopping decode thread");
        self.latest_gen.fetch_add(1, Ordering::SeqCst); // abort any in-flight seek
        let _ = self.cmd_tx.send(Cmd::Quit);
        let t0 = Instant::now();
        while !h.is_finished() && t0.elapsed() < std::time::Duration::from_secs(1) {
            thread::sleep(std::time::Duration::from_millis(5));
        }
        if h.is_finished() {
            let _ = h.join();
            debug!("Player shutdown: decode thread joined in {:?}", t0.elapsed());
        } else {
            warn!("Player shutdown: decode thread still running after 1 s; leaving it");
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        if self.decode.is_none() { return; } // already shut down
        debug!("Player dropped; stopping decode thread");
        self.latest_gen.fetch_add(1, Ordering::SeqCst); // abort any in-flight seek
        let _ = self.cmd_tx.send(Cmd::Quit);
    }
}

// ── Audio output ──────────────────────────────────────────────────────────────

fn open_audio(audio: Arc<Mutex<AudioShared>>, muted: Arc<AtomicBool>, volume: Arc<AtomicU32>) -> anyhow::Result<(cpal::Stream, u32)> {
    let host = cpal::default_host();
    let device = host.default_output_device().ok_or_else(|| anyhow::anyhow!("no default output device"))?;
    let cfg = device.default_output_config()?;
    let rate = cfg.sample_rate().0;
    let channels = cfg.channels() as usize;
    info!("audio: device={:?} rate={rate} channels={channels} fmt={:?}",
        device.name().unwrap_or_default(), cfg.sample_format());
    let config: cpal::StreamConfig = cfg.config();
    let stream = device.build_output_stream(
        &config,
        move |data: &mut [f32], _| {
            let mute = muted.load(Ordering::Relaxed);
            let gain = f32::from_bits(volume.load(Ordering::Relaxed));
            let mut a = audio.lock().unwrap();
            for out in data.chunks_mut(channels) {
                let (l, r) = if !a.playing {
                    (0.0, 0.0)
                } else if a.queue.len() >= 2 {
                    a.consumed += 1;
                    (a.queue.pop_front().unwrap(), a.queue.pop_front().unwrap())
                } else {
                    // Underrun: only advance the clock once source audio is over,
                    // otherwise the clock waits for decode (video waits with it).
                    if a.eof { a.consumed += 1; }
                    (0.0, 0.0)
                };
                let (l, r) = if mute { (0.0, 0.0) } else { (l * gain, r * gain) };
                for (i, s) in out.iter_mut().enumerate() {
                    *s = match i { 0 => l, 1 => r, _ => 0.0 };
                }
                if channels == 1 { out[0] = (l + r) * 0.5; }
            }
        },
        |e| warn!("audio stream error: {e}"),
        None,
    )?;
    stream.play()?;
    Ok((stream, rate))
}

// ── Decode thread ─────────────────────────────────────────────────────────────

struct DecodeCtx {
    path: String,
    fps: f64,
    ui: Arc<Mutex<UiShared>>,
    latest_gen: Arc<AtomicU64>,
    audio: Arc<Mutex<AudioShared>>,
    dev_rate: Option<u32>,
    segs: Option<crate::proxy::ProxyHandle>,
}

struct QueuedFrame {
    t: f64,
    frame: DecodedFrame,
}

struct AudioPath {
    index: usize,
    tb: ff::Rational,
    decoder: ff::decoder::Audio,
    graph: ff::filter::Graph,
}

struct Decoder {
    ictx: format::context::Input,
    v_index: usize,
    v_tb: ff::Rational,
    vdec: ff::decoder::Video,
    scaler: Option<(scaling::Context, ff::format::Pixel, u32, u32)>,
    audio: Option<AudioPath>,
    eof: bool,
    last: Option<QueuedFrame>, // most recent converted frame during a seek (seek-past-end fallback)
    /// Playback only: frames with t < this are late (clock passed them).
    late_before: Option<f64>,
    last_convert: Instant,
    /// skip_loop_filter currently enabled (fast-playback decode shortcut).
    fast_decode: bool,
    /// Source time of this input's local time 0 (proxy segments start at 0).
    offset: f64,
    /// Proxy segment index being read, None = the source file.
    seg: Option<usize>,
    /// Playback only: after continuing on the source from a segment's end,
    /// drop frames/audio before this time.
    resume_skip: Option<f64>,
}

fn secs(ts: i64, tb: ff::Rational) -> f64 {
    ts as f64 * tb.numerator() as f64 / tb.denominator() as f64
}

fn build_audio_graph(dec: &ff::decoder::Audio, tb: ff::Rational, speed: f64, keep_pitch: bool, dev_rate: u32)
    -> anyhow::Result<ff::filter::Graph>
{
    let mut graph = ff::filter::Graph::new();
    let mut layout = dec.channel_layout().bits();
    if layout == 0 {
        layout = ff::ChannelLayout::default(dec.channels() as i32).bits();
    }
    let args = format!(
        "time_base={}/{}:sample_rate={}:sample_fmt={}:channel_layout=0x{:x}",
        tb.numerator(), tb.denominator(), dec.rate(), dec.format().name(), layout,
    );
    let speed_spec = if (speed - 1.0).abs() < 1e-6 {
        "anull".to_string()
    } else if keep_pitch {
        crate::probe::atempo_chain(speed)
    } else {
        let sr = dec.rate();
        format!("asetrate={},aresample={sr}", (sr as f64 * speed).round() as u32)
    };
    let spec = format!("{speed_spec},aformat=sample_fmts=flt:sample_rates={dev_rate}:channel_layouts=stereo");
    debug!("audio graph: in=[{args}] spec=[{spec}]");
    graph.add(&ff::filter::find("abuffer").ok_or_else(|| anyhow::anyhow!("no abuffer"))?, "in", &args)?;
    graph.add(&ff::filter::find("abuffersink").ok_or_else(|| anyhow::anyhow!("no abuffersink"))?, "out", "")?;
    graph.output("in", 0)?.input("out", 0)?.parse(&spec)?;
    graph.validate()?;
    Ok(graph)
}

/// Opens `path` (the source, or a proxy segment with `seg`/`offset`) as a
/// fresh decoder set: demuxer, video decoder (NVDEC for 4K/HEVC/AV1 sources,
/// Phase 18d), audio decoder + speed graph.
fn open_input(ctx: &DecodeCtx, path: &str, seg: Option<usize>, offset: f64, speed: f64, keep_pitch: bool)
    -> anyhow::Result<Decoder>
{
    let t0 = Instant::now();
    let ictx = format::input(&path)?;
    let v_index = ictx.streams().best(media::Type::Video)
        .ok_or_else(|| anyhow::anyhow!("no video stream"))?.index();
    let vs = ictx.stream(v_index).unwrap();
    let v_tb = vs.time_base();
    let par = vs.parameters();
    let (sw, sh) = unsafe { ((*par.as_ptr()).width as u32, (*par.as_ptr()).height as u32) };
    // HW decode only for the source; proxy segments are small H.264.
    let hw = (seg.is_none() && crate::proxy::hw_decode_wanted(par.id(), sw, sh)).then(|| {
        let (w, h) = preview_dims(sw, sh);
        (w & !1, h & !1)
    });
    let (vdec, used_hw) = crate::proxy::open_video_decoder(par, hw)?;
    if seg.is_none() {
        let container_dur = ictx.duration();
        // `probe_video`'s duration wins: it is measured where the container's
        // own is wrong (cut-off recordings, 20d).
        let mut ui = ctx.ui.lock().unwrap();
        if container_dur > 0 && ui.duration <= 0.0 {
            ui.duration = container_dur as f64 / AV_TIME_BASE;
        }
    }

    let audio = match (ctx.dev_rate, ictx.streams().best(media::Type::Audio)) {
        (Some(dev_rate), Some(s)) => {
            let index = s.index();
            let tb = s.time_base();
            let res = ff::codec::context::Context::from_parameters(s.parameters())
                .and_then(|c| c.decoder().audio())
                .map_err(anyhow::Error::from)
                .and_then(|d| build_audio_graph(&d, tb, speed, keep_pitch, dev_rate).map(|g| (d, g)));
            match res {
                Ok((decoder, graph)) => Some(AudioPath { index, tb, decoder, graph }),
                Err(e) => { warn!("audio decode disabled: {e:#}"); None }
            }
        }
        (None, _) => None,
        (_, None) => { debug!("input has no audio stream; wall clock"); None }
    };
    info!("decode: open {path} seg={seg:?} offset={offset:.3} video {}x{} {:?} hw={used_hw} tb={v_tb} audio={} in {:?}",
        vdec.width(), vdec.height(), vdec.format(), audio.is_some(), t0.elapsed());
    Ok(Decoder {
        ictx, v_index, v_tb, vdec, scaler: None, audio, eof: false, last: None,
        late_before: None, last_convert: Instant::now(), fast_decode: false,
        offset, seg, resume_skip: None,
    })
}

/// The finished proxy segment covering `t`, if any.
fn route(ctx: &DecodeCtx, t: f64) -> Option<(usize, crate::proxy::ProxySeg)> {
    let st = ctx.segs.as_ref()?.lock().unwrap();
    let i = st.seg_at(t)?;
    Some((i, st.segs[i].clone()))
}

/// Replaces `d` with a new input, keeping the seek fallback frame. On
/// failure `d` is left as it was.
fn switch_input(d: &mut Decoder, ctx: &DecodeCtx, target: Option<(usize, crate::proxy::ProxySeg)>, speed: f64, keep_pitch: bool) -> bool {
    let r = match &target {
        Some((i, s)) => open_input(ctx, &s.path.to_string_lossy(), Some(*i), s.start, speed, keep_pitch),
        None => open_input(ctx, &ctx.path, None, 0.0, speed, keep_pitch),
    };
    match r {
        Ok(mut nd) => {
            nd.last = d.last.take();
            *d = nd;
            true
        }
        Err(e) => { warn!("decode: switching input to {:?} failed: {e:#}", target.map(|t| t.1.path)); false }
    }
}

fn decode_thread(ctx: DecodeCtx, rx: Receiver<Cmd>) -> anyhow::Result<()> {
    ff::init()?;
    let mut speed = 1.0;
    let mut keep_pitch = true;
    let mut d = open_input(&ctx, &ctx.path, None, 0.0, speed, keep_pitch)?;
    let audio_clock = d.audio.is_some();
    info!("decode: clock={}", if audio_clock { "audio" } else { "wall" });
    let dev_rate = ctx.dev_rate.unwrap_or(48_000);

    let mut playing = false;
    let mut epoch: u64 = 0;
    let mut pending_seek: Option<(f64, u64)> = None;
    let mut vq: VecDeque<QueuedFrame> = VecDeque::new();
    // Wall clock (used when !audio_clock).
    let mut wall_anchor_t = 0.0;
    let mut wall_anchor = Instant::now();
    let mut graph_dirty = false;
    let mut last_publish = Instant::now() - MIN_PUBLISH_GAP;

    let clock = |playing: bool, wall_anchor_t: f64, wall_anchor: Instant, speed: f64| -> f64 {
        if audio_clock {
            ctx.audio.lock().unwrap().clock(dev_rate)
        } else if playing {
            wall_anchor_t + wall_anchor.elapsed().as_secs_f64() * speed
        } else {
            wall_anchor_t
        }
    };

    loop {
        // ── Commands ──
        let first = if playing || pending_seek.is_some() {
            rx.try_recv().ok()
        } else {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(c) => Some(c),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
        };
        let mut cmds: Vec<Cmd> = first.into_iter().collect();
        cmds.extend(rx.try_iter());
        for c in cmds {
            match c {
                Cmd::Quit => { debug!("decode: quit"); return Ok(()); }
                Cmd::Play => {
                    debug!("decode: play");
                    if !playing {
                        playing = true;
                        wall_anchor = Instant::now();
                        ctx.audio.lock().unwrap().playing = true;
                    }
                }
                Cmd::Pause => {
                    debug!("decode: pause");
                    if playing {
                        wall_anchor_t = clock(true, wall_anchor_t, wall_anchor, speed);
                        playing = false;
                        ctx.audio.lock().unwrap().playing = false;
                    }
                }
                Cmd::Seek { t, epoch: g } => pending_seek = Some((t, g)), // newest wins
                Cmd::SetSpeed(s) => { speed = s; graph_dirty = true; }
                Cmd::SetKeepPitch(k) => { keep_pitch = k; graph_dirty = true; }
            }
        }

        // ── Seek ──
        if let Some((t, g)) = pending_seek.take() {
            epoch = g;
            // Phase 18c: seeks into a finished proxy segment read that
            // segment; anything else reads the source.
            if ctx.segs.is_some() {
                let target = route(&ctx, t);
                if target.as_ref().map(|x| x.0) != d.seg {
                    debug!("decode: seek {t:.3} switches input {:?} -> {:?}", d.seg, target.as_ref().map(|x| x.0));
                    let to_seg = target.is_some();
                    // A segment that can't be opened (deleted from %TEMP%, say)
                    // must not leave the old input in place: the seek would land
                    // in the wrong file's timeline. Fall back to the source.
                    if !switch_input(&mut d, &ctx, target, speed, keep_pitch) && to_seg && d.seg.is_some() {
                        warn!("decode: falling back to the source for the seek to {t:.3}");
                        switch_input(&mut d, &ctx, None, speed, keep_pitch);
                    }
                }
            }
            // Always rebuild: atempo/aresample hold pre-seek samples internally.
            if graph_dirty || d.audio.is_some() {
                if let Some(a) = d.audio.as_mut() {
                    match build_audio_graph(&a.decoder, a.tb, speed, keep_pitch, dev_rate) {
                        Ok(gr) => a.graph = gr,
                        Err(e) => warn!("audio graph rebuild failed: {e:#}"),
                    }
                }
                graph_dirty = false;
            }
            vq.clear();
            set_fast_decode(&mut d, false); // seeks land on exact, fully-filtered frames
            {
                let mut a = ctx.audio.lock().unwrap();
                a.reset(t);
                a.speed = speed;
            }
            wall_anchor_t = t;
            wall_anchor = Instant::now();
            let t0 = Instant::now();
            match seek_exact(&mut d, &ctx, t, g, &mut vq) {
                SeekResult::Landed(f) => {
                    debug!("decode: seek epoch={g} t={t:.3} landed at {:.3} in {:?}", f.t, t0.elapsed());
                    // Report the landed frame's own pts so step_frames stays on the frame grid.
                    let pos = f.t.max(0.0);
                    wall_anchor_t = pos;
                    ctx.audio.lock().unwrap().anchor_t = pos;
                    publish(&ctx, g, pos, f.frame);
                }
                SeekResult::Superseded => {
                    debug!("decode: seek epoch={g} superseded after {:?}", t0.elapsed());
                }
                SeekResult::Failed => {
                    warn!("decode: seek epoch={g} t={t:.3} produced no frame");
                    // Unblock is_seeking(): re-send the last frame we have, if any.
                    if let Some(l) = d.last.as_ref() {
                        let copy = DecodedFrame { bgra: l.frame.bgra.clone(), w: l.frame.w, h: l.frame.h };
                        publish(&ctx, g, t, copy);
                    }
                }
            }
            continue;
        }

        if !playing {
            continue;
        }

        // ── Fill queues ──
        // Late-frame handling (Phase 17b): frames the clock has already
        // passed are dropped without BGRA conversion, and one fill pass is
        // time-boxed so presentation is never starved by a long fill (at 4x
        // the old loop decoded up to 64 full-res frames before presenting,
        // which measured ~1 presented fps).
        let fill_start = Instant::now();
        let now0 = clock(playing, wall_anchor_t, wall_anchor, speed);
        d.late_before = Some(now0);
        let behind = vq.front().map_or(true, |f| f.t < now0);
        set_fast_decode(&mut d, speed >= 2.0 && behind);
        loop {
            if fill_start.elapsed() > FILL_BUDGET { break; }
            if d.eof { break; }
            let aq = ctx.audio.lock().unwrap().queue.len() as f64 / 2.0 / dev_rate as f64;
            let want = if audio_clock {
                (vq.len() < VQ_CAP && aq < AQ_HARD) || (aq < AQ_LOW && vq.len() < VQ_HARD_CAP)
                    || (vq.len() < 2 && aq < AQ_TARGET * 2.0)
            } else {
                vq.len() < VQ_CAP
            };
            if !want { break; }
            let skip = d.resume_skip;
            if let Err(e) = read_and_decode(&mut d, &ctx, &mut vq, skip) {
                warn!("decode: read error: {e:#}");
                break;
            }
            if skip.is_some() && vq.back().is_some_and(|f| f.t >= skip.unwrap()) { d.resume_skip = None; }
            // Phase 18c: a proxy segment ended — continue in the next one if
            // it is built, else on the source from this point.
            if d.eof && let Some(k) = d.seg {
                let (next, end) = {
                    let st = ctx.segs.as_ref().unwrap().lock().unwrap();
                    (st.segs.get(k + 1).cloned(), st.segs[k].end)
                };
                if end.is_finite() {
                    let to_source = next.is_none();
                    debug!("decode: segment {k} ended at {end:.3}; continuing on {}", if to_source { "source" } else { "next segment" });
                    let mut ok = switch_input(&mut d, &ctx, next.map(|s| (k + 1, s)), speed, keep_pitch);
                    let mut on_source = to_source;
                    if !ok && !to_source {
                        // Next segment unreadable: carry on from the source instead.
                        warn!("decode: next segment {} unreadable; continuing on the source at {end:.3}", k + 1);
                        ok = switch_input(&mut d, &ctx, None, speed, keep_pitch);
                        on_source = true;
                    }
                    if ok && on_source {
                        let ts = (end * AV_TIME_BASE).round() as i64;
                        if let Err(e) = d.ictx.seek(ts, ..ts) { warn!("decode: source seek({end:.3}) failed: {e}"); }
                        d.resume_skip = Some(end);
                    }
                }
            }
            if ctx.latest_gen.load(Ordering::SeqCst) != epoch { break; }
            // Drop queued frames the clock passed, keeping the newest one.
            let now = clock(playing, wall_anchor_t, wall_anchor, speed);
            d.late_before = Some(now);
            while vq.len() > 1 && vq[1].t <= now { vq.pop_front(); }
        }
        d.late_before = None;
        if d.eof && d.audio.is_some() {
            let mut a = ctx.audio.lock().unwrap();
            if !a.eof { debug!("decode: audio EOF; clock continues on silence"); a.eof = true; }
        }

        // ── Present ──
        let now = clock(playing, wall_anchor_t, wall_anchor, speed);
        let mut chosen = None;
        let mut dropped = 0;
        let can_publish = last_publish.elapsed() >= MIN_PUBLISH_GAP;
        while can_publish && vq.front().is_some_and(|f| f.t <= now) {
            if chosen.is_some() { dropped += 1; }
            chosen = vq.pop_front();
        }
        if dropped > 0 { trace!("present: dropped {dropped} late frames at clock {now:.3}"); }
        let pos = if d.eof && vq.is_empty() { now.min(ctx.ui.lock().unwrap().duration.max(now)) } else { now };
        match chosen {
            Some(f) => {
                trace!("present: frame t={:.3} clock={now:.3}", f.t);
                publish(&ctx, epoch, pos, f.frame);
                last_publish = Instant::now();
            }
            None => {
                let mut ui = ctx.ui.lock().unwrap();
                ui.pos_gen = epoch;
                ui.pos = pos;
            }
        }
        let sleep = vq.front().map(|f| ((f.t - now) / speed).clamp(0.001, 0.010)).unwrap_or(0.005);
        thread::sleep(Duration::from_secs_f64(sleep));
    }
}

fn publish(ctx: &DecodeCtx, epoch: u64, pos: f64, frame: DecodedFrame) {
    let mut ui = ctx.ui.lock().unwrap();
    ui.frame = Some((epoch, frame)); // newest wins
    ui.pos_gen = epoch;
    ui.pos = pos;
}

enum SeekResult {
    Landed(QueuedFrame),
    Superseded,
    Failed,
}

fn seek_exact(d: &mut Decoder, ctx: &DecodeCtx, t: f64, epoch: u64, vq: &mut VecDeque<QueuedFrame>) -> SeekResult {
    let ts = ((t - d.offset).max(0.0) * AV_TIME_BASE).round() as i64;
    if let Err(e) = d.ictx.seek(ts, ..ts) {
        warn!("decode: demuxer seek({t:.3}) failed: {e}");
    }
    d.vdec.flush();
    if let Some(a) = d.audio.as_mut() { a.decoder.flush(); }
    d.eof = false;

    // First frame at/after t (half-frame tolerance for pts rounding).
    let threshold = t - 0.5 / ctx.fps;
    loop {
        if ctx.latest_gen.load(Ordering::SeqCst) != epoch {
            return SeekResult::Superseded;
        }
        if d.eof {
            break;
        }
        if let Err(e) = read_and_decode(d, ctx, vq, Some(t)) {
            warn!("decode: read error during seek: {e:#}");
            break;
        }
        while vq.front().is_some_and(|f| f.t < threshold) {
            vq.pop_front();
        }
        if let Some(f) = vq.pop_front() {
            return SeekResult::Landed(f);
        }
    }
    // Seek at/past the end: show the last frame decoded.
    match d.last.as_ref() {
        Some(l) if d.eof => SeekResult::Landed(QueuedFrame {
            t: l.t,
            frame: DecodedFrame { bgra: l.frame.bgra.clone(), w: l.frame.w, h: l.frame.h },
        }),
        _ => SeekResult::Failed,
    }
}

/// Reads one packet and decodes it. Video frames go to `vq` (converted to
/// BGRA; when `skip_before` is set, frames before it are only kept as
/// `d.last` and not converted), audio goes through the filter graph into
/// the cpal queue (audio before `skip_before` is dropped).
fn read_and_decode(d: &mut Decoder, ctx: &DecodeCtx, vq: &mut VecDeque<QueuedFrame>, skip_before: Option<f64>)
    -> anyhow::Result<()>
{
    let mut packet = ff::Packet::empty();
    let at_eof = match packet.read(&mut d.ictx) {
        Ok(()) => false,
        Err(ff::Error::Eof) => true,
        Err(e) => return Err(e.into()),
    };
    if at_eof {
        debug!("decode: demuxer EOF; draining decoders");
        d.eof = true;
        let _ = d.vdec.send_eof();
        drain_video(d, ctx, vq, skip_before)?;
        if let Some(a) = d.audio.as_mut() {
            let _ = a.decoder.send_eof();
        }
        drain_audio(d, ctx, skip_before)?;
        return Ok(());
    }
    let idx = packet.stream();
    if idx == d.v_index {
        if let Err(e) = d.vdec.send_packet(&packet) {
            trace!("decode: video send_packet: {e}; draining then retrying");
            drain_video(d, ctx, vq, skip_before)?;
            let _ = d.vdec.send_packet(&packet);
        }
        drain_video(d, ctx, vq, skip_before)?;
    } else if d.audio.as_ref().is_some_and(|a| a.index == idx) {
        let a = d.audio.as_mut().unwrap();
        if let Err(e) = a.decoder.send_packet(&packet) {
            trace!("decode: audio send_packet: {e}");
        }
        drain_audio(d, ctx, skip_before)?;
    }
    Ok(())
}

fn drain_video(d: &mut Decoder, ctx: &DecodeCtx, vq: &mut VecDeque<QueuedFrame>, skip_before: Option<f64>)
    -> anyhow::Result<()>
{
    let mut f = frame::Video::empty();
    while d.vdec.receive_frame(&mut f).is_ok() {
        let Some(ts) = f.timestamp().or(f.pts()) else { continue };
        let t = secs(ts, d.v_tb) + d.offset;
        // During a seek, skip the costly BGRA conversion for frames that will be
        // dropped anyway — except keep converting near the end so a seek past
        // the last frame still has something to show.
        if let Some(sb) = skip_before {
            if t < sb - 0.5 / ctx.fps && !(d.eof) {
                trace!("decode: skip frame t={t:.3} < {sb:.3}");
                continue;
            }
        }
        if let Some(lb) = d.late_before {
            if t + 1.0 / ctx.fps <= lb && d.last_convert.elapsed() < LATE_CONVERT_EVERY {
                trace!("decode: late frame t={t:.3} < clock {lb:.3}; not converted");
                continue;
            }
        }
        let frame = to_bgra(d, &f)?;
        d.last_convert = Instant::now();
        // Seek fallback copy only during seeks (a per-frame full-size clone
        // during playback was pure overhead).
        if skip_before.is_some() {
            d.last = Some(QueuedFrame { t, frame: DecodedFrame { bgra: frame.bgra.clone(), w: frame.w, h: frame.h } });
        }
        vq.push_back(QueuedFrame { t, frame });
    }
    Ok(())
}

/// Toggles libavcodec's `skip_loop_filter` (deblocking off): a cheap,
/// visually minor decode shortcut used only while playing at >= 2x and
/// behind the clock. Never active during seeks/steps.
fn set_fast_decode(d: &mut Decoder, on: bool) {
    if d.fast_decode == on { return; }
    d.fast_decode = on;
    debug!("decode: fast decode (skip_loop_filter) {}", if on { "on" } else { "off" });
    unsafe {
        let p = d.vdec.as_mut_ptr();
        (*p).skip_loop_filter = if on { ff::ffi::AVDiscard::AVDISCARD_ALL } else { ff::ffi::AVDiscard::AVDISCARD_DEFAULT };
    }
}

fn preview_dims(w: u32, h: u32) -> (u32, u32) {
    let s = (PREVIEW_MAX_W as f64 / w as f64).min(PREVIEW_MAX_H as f64 / h as f64).min(1.0);
    (((w as f64 * s).round() as u32).max(1), ((h as f64 * s).round() as u32).max(1))
}

fn to_bgra(d: &mut Decoder, f: &frame::Video) -> anyhow::Result<DecodedFrame> {
    let (fmt, sw0, sh0) = (f.format(), f.width(), f.height());
    let (w, h) = preview_dims(sw0, sh0);
    let stale = !matches!(&d.scaler, Some((_, sf, sw, sh)) if *sf == fmt && *sw == sw0 && *sh == sh0);
    if stale {
        debug!("decode: (re)building scaler {fmt:?} {sw0}x{sh0} -> BGRA {w}x{h}");
        let s = scaling::Context::get(fmt, sw0, sh0, format::Pixel::BGRA, w, h, scaling::Flags::BILINEAR)?;
        d.scaler = Some((s, fmt, sw0, sh0));
    }
    let mut out = frame::Video::empty();
    d.scaler.as_mut().unwrap().0.run(f, &mut out)?;
    let stride = out.stride(0);
    let data = out.data(0);
    let row = w as usize * 4;
    let mut bgra = Vec::with_capacity(row * h as usize);
    for y in 0..h as usize {
        bgra.extend_from_slice(&data[y * stride..y * stride + row]);
    }
    Ok(DecodedFrame { bgra, w, h })
}

fn drain_audio(d: &mut Decoder, ctx: &DecodeCtx, skip_before: Option<f64>) -> anyhow::Result<()> {
    let Some(a) = d.audio.as_mut() else { return Ok(()) };
    let mut f = frame::Audio::empty();
    let mut out = frame::Audio::empty();
    while a.decoder.receive_frame(&mut f).is_ok() {
        let ts = f.timestamp().or(f.pts());
        if let (Some(sb), Some(ts)) = (skip_before, ts) {
            let start = secs(ts, a.tb) + d.offset;
            let end = start + f.samples() as f64 / a.decoder.rate().max(1) as f64;
            if end <= sb {
                trace!("decode: drop audio frame {start:.3}..{end:.3} < {sb:.3}");
                continue;
            }
        }
        f.set_pts(ts);
        if let Err(e) = a.graph.get("in").unwrap().source().add(&f) {
            warn!("audio graph push failed: {e}");
            continue;
        }
        while a.graph.get("out").unwrap().sink().frame(&mut out).is_ok() {
            let n = out.samples() * 2;
            let bytes = &out.data(0)[..n * 4];
            let mut q = ctx.audio.lock().unwrap();
            q.queue.extend(bytes.chunks_exact(4).map(|b| f32::from_ne_bytes([b[0], b[1], b[2], b[3]])));
        }
    }
    Ok(())
}
