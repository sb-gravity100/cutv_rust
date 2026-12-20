//! Instant filmstrip cache (Phase 18a). Background workers keep small BGRA
//! frames (`FS_W` px wide, source aspect) in RAM at a fixed spacing, so a
//! timeline drag can show the nearest cached frame with zero decode; the
//! exact frame is decoded by `Player` only when the drag pauses or ends.
//!
//! Pass 0 decodes keyframes of the source (same technique as `thumbs.rs`:
//! seek to the keyframe nearest the slot, `AVDISCARD_NONKEY`, flush with
//! `send_eof`). Pass 1 starts once the scrub proxy exists (`set_proxy`) and
//! refines every slot from it: the proxy has a keyframe every 8 frames, so
//! each slot gets a frame within ~4 frames of its own time. Slots are filled
//! nearest the focus (playhead / pointer) first, then outward. Memory is
//! capped (Preferences, default 256 MB) by choosing the spacing from the duration.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use ffmpeg_next as ff;
use ff::{format, media, software::scaling};
use log::{debug, info, trace, warn};

/// Cached frame width in px (height follows the source aspect).
pub const FS_W: u32 = 320;
/// Finest spacing, seconds.
const MIN_SPACING: f64 = 0.1;
const WORKERS: usize = 3;
const AV_TIME_BASE: f64 = 1_000_000.0;

pub struct FFrame {
    /// Real presentation time of the cached frame.
    pub t:    f64,
    pub bgra: Vec<u8>,
    pub w:    u32,
    pub h:    u32,
}

struct Slots {
    frames:  Vec<Option<Arc<FFrame>>>,
    /// Pass that produced the frame (0 source, 1 proxy).
    quality: Vec<u8>,
    /// Highest pass + 1 that already claimed the slot.
    claimed: Vec<u8>,
}

struct Shared {
    slots:   Mutex<Slots>,
    spacing: f64,
    n:       usize,
    w:       u32,
    h:       u32,
    focus:   AtomicU64, // f64 bits
    proxy:   Mutex<Option<crate::proxy::ProxyHandle>>,
    stop:    AtomicBool,
    started: Instant,
    waker:   crate::util::Waker,
}

pub struct Filmstrip {
    sh: Arc<Shared>,
}

/// Slot count and spacing for a clip, bounded by `MEM_CAP` (`frame_bytes` each).
pub fn plan(duration: f64, frame_bytes: usize, fps: f64, mem_cap: usize) -> (usize, f64) {
    let max_n = (mem_cap / frame_bytes.max(1)).max(1);
    let floor = MIN_SPACING.max(8.0 / fps.max(1.0)); // one proxy GOP
    let spacing = (duration / max_n as f64).max(floor);
    let n = ((duration / spacing).ceil() as usize).clamp(1, max_n);
    (n, spacing)
}

impl Filmstrip {
    pub fn spawn(path: String, duration: f64, src_w: u32, src_h: u32, fps: f64, mem_cap: usize, waker: crate::util::Waker) -> Self {
        let w = FS_W.min(src_w.max(2)) & !1;
        let h = (((w as f64 * src_h as f64 / src_w.max(1) as f64).round() as u32).max(2)) & !1;
        let (n, spacing) = plan(duration, (w * h * 4) as usize, fps, mem_cap);
        info!("filmstrip: {n} slots every {spacing:.3}s at {w}x{h} (<= {} MB)", n * (w * h * 4) as usize / (1 << 20));
        let sh = Arc::new(Shared {
            slots: Mutex::new(Slots { frames: vec![None; n], quality: vec![0; n], claimed: vec![0; n] }),
            spacing, n, w, h,
            focus: AtomicU64::new(0f64.to_bits()),
            proxy: Mutex::new(None),
            stop: AtomicBool::new(false),
            started: Instant::now(),
            waker,
        });
        if ff::init().is_err() { warn!("filmstrip: ffmpeg init failed"); return Self { sh }; }
        for i in 0..WORKERS {
            let (sh, path) = (sh.clone(), path.clone());
            if let Err(e) = thread::Builder::new().name(format!("filmstrip{i}")).spawn(move || worker(i, &path, &sh)) {
                warn!("filmstrip: spawn worker {i} failed: {e}");
            }
        }
        Self { sh }
    }

    /// Starts pass 1 (refine from the short-GOP proxy). With the segmented
    /// proxy (18c) each slot is refined once the segment covering it is built.
    pub fn set_proxy(&self, segs: crate::proxy::ProxyHandle) {
        debug!("filmstrip: proxy segments available -> refine pass");
        *self.sh.proxy.lock().unwrap() = Some(segs);
    }

    /// Workers fill slots nearest `t` first.
    pub fn set_focus(&self, t: f64) { self.sh.focus.store(t.to_bits(), Ordering::Relaxed); }

    fn slot_of(&self, t: f64) -> usize { ((t / self.sh.spacing).max(0.0) as usize).min(self.sh.n - 1) }

    /// The cached frame closest to `t` (searching a few slots outward), with its slot index.
    pub fn nearest(&self, t: f64) -> Option<(usize, Arc<FFrame>)> {
        let s = self.sh.slots.lock().unwrap();
        let c = self.slot_of(t);
        let mut best: Option<(usize, &Arc<FFrame>)> = None;
        for d in 0..=16usize {
            for i in [c.checked_sub(d), Some(c + d)].into_iter().flatten() {
                if let Some(Some(f)) = s.frames.get(i)
                    && best.is_none_or(|(_, b)| (f.t - t).abs() < (b.t - t).abs()) {
                    best = Some((i, f));
                }
            }
            if best.is_some() && d >= 1 { break; }
        }
        best.map(|(i, f)| (i, f.clone()))
    }

    /// (filled slots, total slots, cached bytes, slots refined from the proxy).
    pub fn stats(&self) -> (usize, usize, usize, usize) {
        let s = self.sh.slots.lock().unwrap();
        let filled = s.frames.iter().filter(|f| f.is_some()).count();
        let refined = s.frames.iter().zip(&s.quality).filter(|(f, q)| f.is_some() && **q == 1).count();
        (filled, self.sh.n, filled * (self.sh.w * self.sh.h * 4) as usize, refined)
    }

    pub fn spacing(&self) -> f64 { self.sh.spacing }
}

impl Drop for Filmstrip {
    fn drop(&mut self) {
        debug!("filmstrip: stopping workers");
        self.sh.stop.store(true, Ordering::Relaxed);
    }
}

/// Claims the slot nearest the focus that still needs `pass`.
fn claim(sh: &Shared, pass: u8, ok: &dyn Fn(f64) -> bool) -> Option<usize> {
    let focus = f64::from_bits(sh.focus.load(Ordering::Relaxed));
    let c = ((focus / sh.spacing).max(0.0) as usize).min(sh.n - 1);
    let mut s = sh.slots.lock().unwrap();
    for d in 0..sh.n {
        let lo = c.checked_sub(d);
        let hi = if d > 0 { Some(c + d).filter(|i| *i < sh.n) } else { None };
        if lo.is_none() && hi.is_none() { break; }
        for i in [lo, hi].into_iter().flatten() {
            if s.claimed[i] <= pass && (s.frames[i].is_none() || s.quality[i] < pass)
                && ok((i as f64 + 0.5) * sh.spacing)
            {
                s.claimed[i] = pass + 1;
                return Some(i);
            }
        }
    }
    None
}

struct Src {
    ictx:    format::context::Input,
    v_index: usize,
    dec:     ff::decoder::Video,
    scaler:  Option<scaling::Context>,
    tb:      f64,
    /// Source time of local 0 (proxy segments), and which segment is open.
    off:     f64,
    seg:     Option<usize>,
}

fn open(path: &str) -> Result<Src, ff::Error> {
    let ictx = format::input(&path)?;
    let st = ictx.streams().best(media::Type::Video).ok_or(ff::Error::StreamNotFound)?;
    let (v_index, tb) = (st.index(), f64::from(st.time_base()));
    let mut dec = ff::codec::context::Context::from_parameters(st.parameters())?.decoder().video()?;
    unsafe { (*dec.as_mut_ptr()).skip_frame = ff::ffi::AVDiscard::AVDISCARD_NONKEY; }
    Ok(Src { ictx, v_index, dec, scaler: None, tb, off: 0.0, seg: None })
}

fn worker(id: usize, src_path: &str, sh: &Shared) {
    let mut pass: u8 = 0;
    let mut src = match open(src_path) {
        Ok(s) => s,
        Err(e) => { warn!("filmstrip{id}: open source failed: {e}"); return; }
    };
    let mut idle_logged = false;
    while !sh.stop.load(Ordering::Relaxed) {
        let segs = sh.proxy.lock().unwrap().clone();
        if pass == 0 && segs.is_some() { debug!("filmstrip{id}: switched to proxy segments"); pass = 1; }
        let built = |t: f64| segs.as_ref().is_none_or(|h| h.lock().unwrap().seg_at(t).is_some());
        let Some(i) = claim(sh, pass, &built) else {
            if pass == 1 {
                if segs.as_ref().is_some_and(|h| { let s = h.lock().unwrap(); s.done || s.failed }) {
                    debug!("filmstrip{id}: refine pass done in {:?}", sh.started.elapsed());
                    break;
                }
                thread::sleep(Duration::from_millis(100));
                continue;
            }
            if !idle_logged {
                debug!("filmstrip{id}: source pass done in {:?}, waiting for proxy", sh.started.elapsed());
                idle_logged = true;
            }
            thread::sleep(Duration::from_millis(100));
            continue;
        };
        let t = (i as f64 + 0.5) * sh.spacing;
        if pass == 1 && let Some(h) = &segs {
            let seg = { let s = h.lock().unwrap(); s.seg_at(t).map(|k| (k, s.segs[k].clone())) };
            if let Some((k, sg)) = seg && src.seg != Some(k) {
                match open(&sg.path.to_string_lossy()) {
                    Ok(mut s) => { s.off = sg.start; s.seg = Some(k); src = s; trace!("filmstrip{id}: opened proxy segment {k}"); }
                    Err(e) => { warn!("filmstrip{id}: open proxy segment {k} failed: {e}"); continue; }
                }
            }
        }
        match grab(&mut src, t, sh.spacing / 2.0, sh.w, sh.h) {
            Some((pts, bgra)) => {
                // A long-GOP source keyframe may belong to another slot.
                let j = ((pts / sh.spacing).max(0.0) as usize).min(sh.n - 1);
                let mut s = sh.slots.lock().unwrap();
                if s.frames[j].is_none() || s.quality[j] < pass {
                    s.frames[j] = Some(Arc::new(FFrame { t: pts, bgra, w: sh.w, h: sh.h }));
                    s.quality[j] = pass;
                    s.claimed[j] = s.claimed[j].max(pass + 1);
                    trace!("filmstrip{id}: pass {pass} slot {i} -> {j} pts {pts:.3}");
                    drop(s);
                    (sh.waker)();
                }
            }
            None => trace!("filmstrip{id}: pass {pass} slot {i} t={t:.3}: no frame"),
        }
    }
    debug!("filmstrip{id}: exit after {:?}", sh.started.elapsed());
}

/// Nearest keyframe to `t` (within `half` either side if one exists, else
/// the one before), scaled to `w`x`h` BGRA, with its pts in seconds.
fn grab(s: &mut Src, t: f64, half: f64, w: u32, h: u32) -> Option<(f64, Vec<u8>)> {
    const MAX_PACKETS: usize = 2000;
    let us = |v: f64| (v.max(0.0) * AV_TIME_BASE).round() as i64;
    // Demuxers like mov land on the keyframe at or before the target, so aim
    // just short of the slot end: any keyframe inside the slot is then found
    // instead of the previous slot's (measured: ~30% empty slots otherwise).
    let t = t - s.off;
    let ts = us(t + half * 0.95);
    if s.ictx.seek(ts, us(t - half)..ts).is_err() && s.ictx.seek(ts, ..ts).is_err() {
        trace!("filmstrip: seek({t:.3}) failed");
        return None;
    }
    s.dec.flush();
    let mut frame = ff::frame::Video::empty();
    let mut got = false;
    let mut pts = t;
    for (read, (stream, packet)) in s.ictx.packets().enumerate() {
        if read > MAX_PACKETS { break; }
        if stream.index() != s.v_index || !packet.is_key() { continue; }
        if s.dec.send_packet(&packet).is_err() { continue; }
        let _ = s.dec.send_eof();
        got = s.dec.receive_frame(&mut frame).is_ok();
        if let Some(p) = frame.timestamp().or(packet.pts()) { pts = p as f64 * s.tb; }
        break;
    }
    if !got { return None; }
    if s.scaler.is_none() {
        s.scaler = scaling::Context::get(frame.format(), frame.width(), frame.height(),
            format::Pixel::BGRA, w, h, scaling::Flags::BILINEAR)
            .map_err(|e| warn!("filmstrip: scaler init failed: {e}")).ok();
    }
    let mut out = ff::frame::Video::empty();
    s.scaler.as_mut()?.run(&frame, &mut out).ok()?;
    let stride = out.stride(0);
    let data = out.data(0);
    let mut v = Vec::with_capacity((w * h * 4) as usize);
    for row in 0..h as usize { v.extend_from_slice(&data[row * stride..row * stride + w as usize * 4]); }
    Some((pts + s.off, v))
}
