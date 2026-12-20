// Timeline thumbnail generation — independent of the player (Player owns
// playback; this decodes its own single frames in-process via
// `ffmpeg-next` instead of shelling out to `ffmpeg` per thumbnail).
// Extracted out of the old video.rs when that was replaced by player.rs.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use ffmpeg_next as ff;
use ff::{format, media, software::scaling};
use log::{debug, warn};

pub struct ThumbData {
    pub t:   f64,
    pub bgra: Vec<u8>,
    pub w:   u32,
    pub h:   u32,
}

const N:  u32 = 24;
/// Thumbnail height in px; width follows the source aspect ratio (17h).
/// 96 px tall so the 2x hover preview stays sharp.
const TH: u32 = 96;

/// Output size for a `w`x`h` source: height `TH`, width by aspect, even.
fn thumb_dims(w: u32, h: u32) -> (u32, u32) {
    let tw = ((TH as f64 * w as f64 / h.max(1) as f64).round() as u32).clamp(16, 512) & !1;
    (tw, TH)
}

/// ffmpeg's global microsecond time base (`AV_TIME_BASE`), used by
/// `format::context::Input::seek`'s stream_index=-1 convention — same
/// constant/pattern `export.rs` uses.
const AV_TIME_BASE: i64 = 1_000_000;

/// Parallel workers, each with its own demuxer + decoder (Phase 17f).
const WORKERS: u32 = 6;

pub fn spawn_thumbs(
    path: String, duration: f64, waker: crate::util::Waker,
) -> Arc<Mutex<Vec<ThumbData>>> {
    let pending: Arc<Mutex<Vec<ThumbData>>> = Arc::new(Mutex::new(Vec::new()));
    if let Err(e) = ff::init() {
        warn!("thumbs: ffmpeg-next init failed: {e}");
        return pending;
    }
    // Slots are handed out from a shared counter, so a slow slot (sparse
    // keyframes) doesn't hold up the rest; each thumb is pushed and the UI
    // woken as soon as it lands, in whatever order.
    let next = Arc::new(AtomicU32::new(0));
    let t0 = Instant::now();
    for w in 0..WORKERS {
        let (path, pending, next, waker) = (path.clone(), pending.clone(), next.clone(), waker.clone());
        thread::spawn(move || {
            if let Err(e) = thumb_worker(&path, duration, &pending, &next, &waker) {
                warn!("thumbs: worker {w} failed: {e}");
            }
            if pending.lock().unwrap().len() as u32 == N {
                debug!("all thumbnails done in {:?}", t0.elapsed());
            }
        });
    }
    pending
}

fn thumb_worker(
    path: &str, duration: f64, pending: &Mutex<Vec<ThumbData>>, next: &AtomicU32,
    waker: &crate::util::Waker,
) -> Result<(), ff::Error> {
    let mut ictx = format::input(&path)?;
    let v_index = ictx.streams().best(media::Type::Video).ok_or(ff::Error::StreamNotFound)?.index();
    let params = ictx.stream(v_index).ok_or(ff::Error::StreamNotFound)?.parameters();
    let mut decoder = ff::codec::context::Context::from_parameters(params)?.decoder().video()?;
    // Only keyframes are ever wanted: the decoder drops everything else
    // without decoding it.
    unsafe { (*decoder.as_mut_ptr()).skip_frame = ff::ffi::AVDiscard::AVDISCARD_NONKEY; }
    let mut scaler: Option<scaling::Context> = None;

    loop {
        let i = next.fetch_add(1, Ordering::SeqCst);
        if i >= N { return Ok(()); }
        let t = duration * (i as f64 + 0.5) / N as f64;
        match grab_keyframe_at(&mut ictx, v_index, &mut decoder, &mut scaler, t, duration / N as f64 / 2.0) {
            Some(bgra) => {
                let (w, h) = thumb_dims(decoder.width(), decoder.height());
                pending.lock().unwrap().push(ThumbData { t, bgra, w, h });
                (waker)();
                debug!("thumb {}/{N}  t={t:.1}s", i + 1);
            }
            None => debug!("thumb {}/{N}  t={t:.1}s  -> no frame decoded, skipped", i + 1),
        }
    }
}

/// Seeks to the keyframe nearest `t` within its slot and returns the first frame the
/// decoder produces (the keyframe itself; `skip_frame=nonkey` discards the
/// rest), scaled to `thumb_dims` (source aspect) BGRA. No decode-forward to `t`: on a long-GOP
/// source the thumb shows a moment up to half a slot away from `t` (one GOP
/// before it if the slot holds no keyframe), which is invisible at strip scale and was the cost of ~0.5 s per thumb.
/// `MAX_PACKETS` bounds the read if no keyframe is found (broken file).
fn grab_keyframe_at(
    ictx: &mut format::context::Input,
    v_index: usize,
    decoder: &mut ff::decoder::Video,
    scaler: &mut Option<scaling::Context>,
    t: f64,
    half_slot: f64,
) -> Option<Vec<u8>> {
    const MAX_PACKETS: u32 = 2000;

    // Nearest keyframe within this thumb's own slot (either side of `t`),
    // so a long GOP doesn't show a frame from the previous slot; falls back
    // to the keyframe before `t` if the slot has none.
    let us = |v: f64| (v.max(0.0) * AV_TIME_BASE as f64).round() as i64;
    let seek_ts = us(t);
    let near = ictx.seek(seek_ts, us(t - half_slot)..us(t + half_slot));
    if near.is_err() && let Err(e) = ictx.seek(seek_ts, ..seek_ts) {
        warn!("thumbs: seek({t:.3}) failed: {e}");
        return None;
    }
    decoder.flush();

    // Feed only the keyframe packet, then drain: with B-frame reorder delay
    // the decoder would otherwise hold the keyframe back until it had read
    // most of the next GOP (measured 1.4 s for the strip on sample_60fps).
    let mut frame = ff::frame::Video::empty();
    let mut got = false;
    let mut read = 0u32;
    for (stream, packet) in ictx.packets() {
        read += 1;
        if read > MAX_PACKETS { break; }
        if stream.index() != v_index || !packet.is_key() { continue; }
        if decoder.send_packet(&packet).is_err() { continue; }
        let _ = decoder.send_eof();
        got = decoder.receive_frame(&mut frame).is_ok();
        break;
    }
    if !got { return None; }

    if scaler.is_none() {
        *scaler = scaling::Context::get(
            frame.format(), frame.width(), frame.height(),
            format::Pixel::BGRA, thumb_dims(frame.width(), frame.height()).0, TH, scaling::Flags::BILINEAR,
        ).map_err(|e| warn!("thumbs: scaler init failed: {e}")).ok();
    }
    let sc = scaler.as_mut()?;
    let mut rgb = ff::frame::Video::empty();
    if let Err(e) = sc.run(&frame, &mut rgb) {
        warn!("thumbs: scale failed at t={t:.3}: {e}");
        return None;
    }
    // scaler output is BGRA packed (stride may still exceed width*4 for
    // alignment) — copy row-by-row like player.rs does for the same reason.
    let (w, h) = (rgb.width() as usize, rgb.height() as usize);
    let stride = rgb.stride(0);
    let data = rgb.data(0);
    let mut out = Vec::with_capacity(w * h * 4);
    for row in 0..h {
        let start = row * stride;
        out.extend_from_slice(&data[start..start + w * 4]);
    }
    Some(out)
}
