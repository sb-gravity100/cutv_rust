// Background scrub-proxy transcode — the real fix for "accurate and fast
// like regular video editors" on long-GOP source video (see PLAN.md/
// conversation 2026-09-19). A frame-exact seek has to decode forward from
// the keyframe before it to the target; on a source with a long GOP (this
// project hit a ~250-frame/4.2s GOP in testing) that's 500ms+ per seek no
// matter how fast decode/convert are — gating/coalescing rapid requests
// only stops that cost from compounding, it doesn't remove it. Professional
// NLEs solve this the same way: transcode a short-GOP ("all the seeks are
// cheap") proxy in the background for scrubbing/preview, and only touch the
// original file for the final export. `do_cut` in app.rs already does that
// (export::cut_video always targets `self.path`, the original) — this
// module just gives `Player` a fast file to point at instead.
//
// The transcode itself runs in-process via `ffmpeg-next` (same approach as
// `export.rs`'s final cut), not a spawned `ffmpeg` subprocess.

use std::collections::BTreeMap;
use std::collections::hash_map::DefaultHasher;
use std::fs::File;
use std::hash::{Hash, Hasher};
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use ffmpeg_next as ff;
use ff::{codec, format, frame, media, Dictionary, Packet, Rational};
use log::{debug, trace, warn};

/// Bytes sampled from each end of the source file for `video_cache_key` —
/// bounded so hashing a multi-GB video stays fast (worst case ~2MiB read)
/// instead of hashing the whole file.
const HASH_SAMPLE_BYTES: u64 = 1024 * 1024;

/// Cheap content-based cache key for a source video: file length + a sample
/// of bytes from the start and end, hashed. Not cryptographic, but collision
/// odds are irrelevant here — worst case is a redundant re-transcode, never
/// wrong playback. Lets two different paths pointing at the same content
/// (a renamed/copied file) reuse the same scrub proxy instead of
/// re-transcoding.
fn video_cache_key(path: &str) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();

    let mut hasher = DefaultHasher::new();
    len.hash(&mut hasher);

    let head_len = HASH_SAMPLE_BYTES.min(len) as usize;
    let mut head = vec![0u8; head_len];
    file.read_exact(&mut head).ok()?;
    head.hash(&mut hasher);

    if len > HASH_SAMPLE_BYTES {
        let tail_len = HASH_SAMPLE_BYTES.min(len) as usize;
        file.seek(SeekFrom::End(-(tail_len as i64))).ok()?;
        let mut tail = vec![0u8; tail_len];
        file.read_exact(&mut tail).ok()?;
        tail.hash(&mut hasher);
    }

    Some(format!("{:016x}", hasher.finish()))
}

/// Every frame in the proxy is a keyframe within this many frames of any
/// other — i.e. the worst-case seek only ever has to decode this many
/// frames forward, regardless of the source's own GOP structure. Small
/// enough to feel instant, large enough not to bloat the proxy file size
/// pointlessly (true all-intra, GOP=1, is markedly bigger for little
/// perceptible seek-speed gain once you're already down from hundreds of
/// frames to single digits).
const PROXY_GOP: u32 = 8;

/// The proxy is preview-only (export always reads the source), so it is
/// scaled down to fit this box (Phase 17a): decode + BGRA conversion cost
/// scales with pixel count, and a 2340x1080 proxy measured ~60 frames/s
/// decode+convert throughput, which capped 2x+ playback and scrub rate.
pub const PROXY_MAX_H: u32 = 720;
/// Height cap chosen in Preferences (18i): 540 / 720 / 1080; width is 16:9 of it.
static MAX_H: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(PROXY_MAX_H);
pub fn set_max_height(h: u32) {
    debug!("scrub proxy: max height -> {h}");
    MAX_H.store(h.max(144), std::sync::atomic::Ordering::Relaxed);
}
fn max_h() -> u32 { MAX_H.load(std::sync::atomic::Ordering::Relaxed) }
/// Bumped whenever the proxy's format changes, so stale cached proxies
/// (e.g. pre-17a full-resolution ones) are not reused.
const PROXY_FORMAT_VERSION: u32 = 4;

/// Output size: fit inside 16:9 x max_h() (default 1280x720), never upscale, even dims.
fn proxy_dims(w: u32, h: u32) -> (u32, u32) {
    let (mw, mh) = (max_h() * 16 / 9, max_h());
    let s = (mw as f64 / w as f64).min(mh as f64 / h as f64).min(1.0);
    let ev = |v: f64| ((v.round() as u32) & !1).max(2);
    (ev(w as f64 * s), ev(h as f64 * s))
}

/// Phase 18c: the proxy is built as time-ordered segment files so the start
/// of a long source is scrubbable within seconds. Segment k ends at the first
/// proxy keyframe at or after `seg_boundary(k)`: a short first segment, then
/// `SEG_LEN` each.
pub const SEG_FIRST: f64 = 10.0;
pub const SEG_LEN: f64 = 60.0;

fn seg_boundary(k: usize) -> f64 {
    SEG_FIRST + SEG_LEN * k as f64
}

/// One finished proxy segment: covers source time `[start, end)`. Its own
/// timestamps start at 0, so source time = local time + `start`
/// (segment 0 has `start` 0 and keeps the source's timestamps).
#[derive(Debug, Clone)]
pub struct ProxySeg {
    pub start: f64,
    pub end: f64,
    pub path: PathBuf,
}

/// Shared, growing list of finished segments (time order, contiguous).
#[derive(Debug, Default)]
pub struct ProxyState {
    pub segs: Vec<ProxySeg>,
    /// Every segment is built (the whole source is covered).
    pub done: bool,
    /// Every build attempt failed; the source stays in use past `segs`.
    pub failed: bool,
}

impl ProxyState {
    /// Index of the finished segment covering source time `t`.
    pub fn seg_at(&self, t: f64) -> Option<usize> {
        self.segs.iter().position(|s| t >= s.start - 1e-6 && t < s.end)
    }
}

pub type ProxyHandle = Arc<Mutex<ProxyState>>;

/// Kicks off a background transcode of `path` into short-GOP proxy segments
/// and returns a handle that fills as segments finish. The caller (app.rs)
/// switches `Player` to `Player::with_proxy` once the first one is in: seeks
/// into finished segments use the proxy, everything else the source.
///
/// Files are named after `video_cache_key(path)`, not the source filename or
/// process id. A finished build leaves a manifest (`..._<key>.txt`) and is
/// reused as-is on a later open, also across sessions and crashes (nothing
/// but a clean app exit deletes them, see `cleanup_all_proxies`). A partial
/// build is not resumed: it is rebuilt.
pub fn spawn_proxy(path: String, waker: crate::util::Waker) -> ProxyHandle {
    let state: ProxyHandle = Arc::new(Mutex::new(ProxyState::default()));
    let st = state.clone();

    thread::spawn(move || {
        let key = video_cache_key(&path).unwrap_or_else(|| {
            // File couldn't be hashed (unreadable, vanished, ...) — fall
            // back to a pid-based name; no cross-session reuse in this case.
            format!("nohash_{}_{}", std::process::id(), std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0))
        });
        let dir = std::env::temp_dir();
        let h = max_h();
        let manifest = dir.join(format!("cutv_proxy_v{PROXY_FORMAT_VERSION}_{h}p_{key}.txt"));
        // Before reading or writing any of this proxy's files (see `claim`).
        claim(&format!("cutv_proxy_v{PROXY_FORMAT_VERSION}_{h}p_{key}"));

        if let Some(segs) = read_manifest(&manifest) {
            debug!("scrub proxy: reusing {} cached segments for {path} ({manifest:?})", segs.len());
            let mut s = st.lock().unwrap();
            s.segs = segs;
            s.done = true;
            drop(s);
            (waker)();
            return;
        }

        let t0 = Instant::now();
        // HW decode first where it is enabled for this source (hw_decode_wanted),
        // then CPU decode + NVENC, then CPU decode + libx264 ultrafast.
        let attempts = [(true, true), (false, true), (false, false)];
        for (n, (hw, nvenc)) in attempts.into_iter().enumerate() {
            if hw && !hw_decode_wanted_for(&path) { continue; }
            let prefix = dir.join(format!("cutv_proxy_v{PROXY_FORMAT_VERSION}_{h}p_{key}_a{n}"));
            debug!("scrub proxy: attempt {n} hwdec={hw} nvenc={nvenc}: {path} -> {prefix:?}_sNNNN.mp4");
            st.lock().unwrap().segs.clear();
            let w2 = waker.clone();
            let st2 = st.clone();
            let mut on_seg = move |seg: ProxySeg| {
                debug!("scrub proxy: segment {:.2}..{:.2} ready ({:?})", seg.start, seg.end, seg.path);
                st2.lock().unwrap().segs.push(seg);
                (w2)();
            };
            match run_transcode(&path, &prefix, nvenc, hw, &mut on_seg) {
                Ok(tm) => {
                    debug!("scrub proxy: ready in {:?} ({tm:?})", t0.elapsed());
                    let mut s = st.lock().unwrap();
                    s.done = true;
                    write_manifest(&manifest, &s.segs);
                    drop(s);
                    (waker)();
                    return;
                }
                Err(e) => warn!("scrub proxy: attempt {n} (hwdec={hw} nvenc={nvenc}) failed: {e:#}"),
            }
        }
        warn!("scrub proxy: every transcode attempt failed — staying on the original file, seeks will stay slow");
        st.lock().unwrap().failed = true;
        (waker)();
    });

    state
}

fn read_manifest(path: &std::path::Path) -> Option<Vec<ProxySeg>> {
    let text = std::fs::read_to_string(path).ok()?;
    let dir = path.parent()?;
    let mut segs = Vec::new();
    let mut done = false;
    for line in text.lines() {
        if line == "done" { done = true; break; }
        let mut it = line.splitn(3, ' ');
        let start: f64 = it.next()?.parse().ok()?;
        let end: f64 = it.next()?.parse().ok()?;
        let p = dir.join(it.next()?);
        if !p.is_file() { debug!("scrub proxy: manifest entry {p:?} missing; rebuilding"); return None; }
        segs.push(ProxySeg { start, end, path: p });
    }
    (done && !segs.is_empty()).then_some(segs)
}

fn write_manifest(path: &std::path::Path, segs: &[ProxySeg]) {
    let mut text = String::new();
    for s in segs {
        let name = s.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        text.push_str(&format!("{} {} {name}\n", s.start, s.end));
    }
    text.push_str("done\n");
    let tmp = path.with_extension("txt.tmp");
    if std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, path)).is_err() {
        warn!("scrub proxy: failed to write manifest {path:?}");
    }
}

/// Deletes every scrub-proxy temp file in the system temp dir — this
/// session's and any leftover from a previous one (including a crashed
/// session, which never runs `CutvApp`'s `Drop`). Called once on normal app
/// exit. Proxies are deliberately *not* deleted as videos are switched
/// mid-session (see `app.rs::load_video`) so that switching back to an
/// already-opened video reuses its existing proxy instead of
/// re-transcoding; this is what actually clears them out.
// ── Per-process ownership of proxy files ────────────────────────────────────
//
// Several CutV windows can run at once (Insta-cut from the right-click menu
// makes that common). v0.4.x swept every `cutv_proxy_*` file on exit, which
// deleted segments another running window was about to open ("No such file"
// on the next seek). Now each process holds an open, non-deletable marker
// `<stem>.inuse.<pid>` for every proxy it builds or reuses; a sweep skips any
// stem whose marker can't be deleted (its owner is alive) and deletes stale
// markers left by crashed processes.

/// Open marker handles of this process: (stem, marker path, handle).
static MARKERS: Mutex<Vec<(String, PathBuf, File)>> = Mutex::new(Vec::new());

/// Opens a marker that other processes can read but not delete while we
/// hold it (Windows sharing mode without FILE_SHARE_DELETE).
fn open_marker(p: &std::path::Path) -> std::io::Result<File> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 0x1;
        o.share_mode(FILE_SHARE_READ);
    }
    o.open(p)
}

/// Marks `stem` (`cutv_proxy_v<V>_<h>p_<key>`) as in use by this process.
fn claim(stem: &str) {
    let mut m = MARKERS.lock().unwrap();
    if m.iter().any(|(s, _, _)| s == stem) { return; }
    let path = std::env::temp_dir().join(format!("{stem}.inuse.{}", std::process::id()));
    match open_marker(&path) {
        Ok(f) => { debug!("scrub proxy: claimed {stem}"); m.push((stem.to_string(), path, f)); }
        Err(e) => warn!("scrub proxy: could not create marker {path:?}: {e} (another CutV window may delete this proxy)"),
    }
}

/// Exit-time sweep: releases this process's markers, then deletes every
/// `cutv_proxy_*` file not in use by another running CutV.
pub fn cleanup_all_proxies() {
    let own: Vec<_> = std::mem::take(&mut *MARKERS.lock().unwrap());
    for (stem, path, f) in own {
        drop(f);
        match std::fs::remove_file(&path) {
            Ok(()) => debug!("scrub proxy: released {stem}"),
            Err(e) => debug!("scrub proxy: release marker {path:?}: {e}"),
        }
    }
    sweep("exit");
}

/// Preferences "Clear proxy cache": like the exit sweep, but this window's
/// own proxies stay (its markers are kept).
pub fn clear_unused_proxies() {
    sweep("clear cache");
}

fn sweep(why: &str) {
    let dir = std::env::temp_dir();
    let names: Vec<String> = match std::fs::read_dir(&dir) {
        Ok(rd) => rd.flatten().map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.starts_with("cutv_proxy_")).collect(),
        Err(e) => { debug!("scrub proxy cleanup ({why}): failed to read {dir:?}: {e}"); return; }
    };
    let own: Vec<String> = MARKERS.lock().unwrap().iter().map(|(s, _, _)| s.clone()).collect();
    // Stems some running process still holds. A marker we can delete
    // belonged to a process that is gone.
    let mut live = own.clone();
    for n in names.iter().filter(|n| n.contains(".inuse.")) {
        let stem = n.split(".inuse.").next().unwrap_or_default().to_string();
        if own.contains(&stem) && n.ends_with(&format!(".inuse.{}", std::process::id())) { continue; }
        match std::fs::remove_file(dir.join(n)) {
            Ok(()) => debug!("scrub proxy cleanup ({why}): removed stale marker {n}"),
            Err(e) => { debug!("scrub proxy cleanup ({why}): {stem} in use by another CutV ({e})"); live.push(stem); }
        }
    }
    let is_live = |n: &str| live.iter().any(|s| n.starts_with(s.as_str()) && matches!(n.as_bytes().get(s.len()), Some(b'_') | Some(b'.')));
    let (mut removed, mut kept) = (0, 0);
    for n in names.iter().filter(|n| !n.contains(".inuse.")) {
        if is_live(n) { kept += 1; continue; }
        let path = dir.join(n);
        match std::fs::remove_file(&path) {
            Ok(()) => { removed += 1; debug!("scrub proxy cleanup ({why}): removed {path:?}"); }
            Err(e) => debug!("scrub proxy cleanup ({why}): failed to remove {path:?}: {e}"),
        }
    }
    log::info!("scrub proxy cleanup ({why}): removed {removed} files, kept {kept} in use ({} live proxies)", live.len());
}

/// Per-stage wall time of one proxy transcode (Phase 17e measurement).
/// Stages run on one thread, so they sum to roughly the total.
#[derive(Debug, Default, Clone, Copy)]
pub struct ProxyTimings {
    pub demux: Duration,
    pub v_decode: Duration,
    pub v_scale: Duration,
    pub v_encode: Duration,
    pub audio: Duration,
    pub total: Duration,
    pub frames: u64,
    /// Phase 18c: wall time until the first segment was finished.
    pub first_seg: Duration,
    pub segments: usize,
    pub hw_decode: bool,
}

/// Blocking transcode for benches (examples/proxy_bench.rs): same code path
/// as `spawn_proxy`, no cache lookup. Segments go to `<prefix>_sNNNN.mp4`.
#[allow(dead_code)] // used by examples/proxy_bench.rs only
pub fn build_proxy_blocking(src: &str, prefix: &std::path::Path, nvenc: bool, hwdec: bool) -> Result<ProxyTimings> {
    run_transcode(src, prefix, nvenc, hwdec, &mut |_| {})
}

// ── Hardware decode (Phase 18d) ───────────────────────────────────────────────

/// NVDEC through FFmpeg's `*_cuvid` decoders: frames come back in system
/// memory (NV12/P010) and `resize` scales on the GPU, so no hw_frames_ctx /
/// AVHWDeviceContext FFI is needed (the raw-FFI NVDEC path is what froze in
/// Approach 3, see PLAN.md).
fn cuvid_name(id: codec::Id) -> Option<&'static str> {
    match id {
        codec::Id::H264 => Some("h264_cuvid"),
        codec::Id::HEVC => Some("hevc_cuvid"),
        codec::Id::AV1 => Some("av1_cuvid"),
        codec::Id::VP9 => Some("vp9_cuvid"),
        _ => None,
    }
}

/// Where NVDEC measurably beats CPU decode (PLAN.md Phase 18d numbers):
/// HEVC/AV1/VP9. H.264 stays on the CPU at every size: 17e measured cuvid
/// ~2x slower at 1080p, and 18d measured no proxy-build gain and worse 4x
/// playback at 4K. That is the Preferences
/// "Auto" setting; "On" uses NVDEC for every codec it supports, "Off" never.
pub fn hw_decode_wanted(id: codec::Id, w: u32, h: u32) -> bool {
    match HW_FORCE.load(std::sync::atomic::Ordering::Relaxed) {
        2 => false,
        1 => cuvid_name(id).is_some(),
        _ => cuvid_name(id).is_some() && id != codec::Id::H264 && w as u64 * h as u64 > 0,
    }
}

/// Preferences `hw_decode` (settings::HwPref): None = Auto (the measured
/// heuristic above), Some(true) = On, Some(false) = Off.
static HW_FORCE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
pub fn set_hw_decode(force: Option<bool>) {
    debug!("hw decode pref -> {force:?}");
    HW_FORCE.store(match force { None => 0, Some(true) => 1, Some(false) => 2 }, std::sync::atomic::Ordering::Relaxed);
}

fn hw_decode_wanted_for(path: &str) -> bool {
    let Ok(ictx) = format::input(&path) else { return false };
    let Some(s) = ictx.streams().best(media::Type::Video) else { return false };
    let par = s.parameters();
    let (w, h) = unsafe { ((*par.as_ptr()).width as u32, (*par.as_ptr()).height as u32) };
    hw_decode_wanted(par.id(), w, h)
}

/// Opens a video decoder for `par`. With `hw = Some((w, h))` it tries the
/// matching cuvid decoder scaled to `w x h` on the GPU first and falls back
/// to the threaded CPU decoder. Returns whether the HW decoder is in use.
pub fn open_video_decoder(par: codec::Parameters, hw: Option<(u32, u32)>) -> Result<(ff::decoder::Video, bool)> {
    if let Some((w, h)) = hw
        && let Some(name) = cuvid_name(par.id())
        && let Some(c) = ff::decoder::find_by_name(name)
    {
        let mut opts = Dictionary::new();
        opts.set("resize", &format!("{w}x{h}"));
        let r = codec::context::Context::from_parameters(par.clone())
            .and_then(|ctx| ctx.decoder().open_as_with(c, opts))
            .and_then(|o| o.video());
        match r {
            Ok(d) => { debug!("video decode: {name} (NVDEC) resize {w}x{h}"); return Ok((d, true)); }
            Err(e) => warn!("video decode: {name} unavailable ({e}); using CPU decode"),
        }
    }
    let mut dctx = codec::context::Context::from_parameters(par)?;
    // libavcodec defaults to 1 thread; frame threading (count 0 = auto) was
    // the single biggest decode-throughput win measured in 17b.
    dctx.set_threading(codec::threading::Config { kind: codec::threading::Type::Frame, count: 0 });
    Ok((dctx.decoder().video()?, false))
}

struct VStream {
    decoder: ff::decoder::Video,
    /// Built on the first decoded frame (its real format/size: cuvid output
    /// is NV12 at the resized size, not what the stream parameters say).
    pool: Option<ScalePool>,
    out_dims: (u32, u32),
    enc: EncThread,
}

struct AStream {
    decoder: ff::decoder::Audio,
    graph: ff::filter::Graph,
    encoder: ff::encoder::Audio,
}

/// Short-GOP, downscaled (`proxy_dims`) transcode of the whole file into
/// time-ordered segment files — no crop, speed, or trim (unlike
/// `export.rs`'s `cut_video`). `try_nvenc=false` forces `libx264`; `hwdec`
/// tries NVDEC decode (falls back to CPU decode on init failure).
fn run_transcode(
    src_path: &str, prefix: &std::path::Path, try_nvenc: bool, hwdec: bool,
    on_seg: &mut dyn FnMut(ProxySeg),
) -> Result<ProxyTimings> {
    ff::init()?;
    let t_start = Instant::now();
    let mut tm = ProxyTimings::default();

    let mut ictx = format::input(&src_path)?;
    let v_index = ictx.streams().best(media::Type::Video).map(|s| s.index())
        .ok_or_else(|| anyhow!("no video stream found in: {src_path}"))?;
    let a_index = ictx.streams().best(media::Type::Audio).map(|s| s.index());

    let vstream = ictx.stream(v_index).ok_or_else(|| anyhow!("video stream vanished"))?;
    let (video, vpar, v_tb) = new_vstream(&vstream, try_nvenc, hwdec)?;
    tm.hw_decode = video.1;
    let mut video = video.0;

    // Phase 17e: AAC/MP3 audio (nearly every source) is stream-copied —
    // re-encoding it to AAC took ~6 of the 20 s on the sample. Anything else
    // (Opus in WebM, PCM, ...) still goes through the AAC re-encode.
    let mut audio_copy: Option<Rational> = None;
    let mut apar: Option<(codec::Parameters, Rational)> = None;
    let mut audio = match a_index {
        Some(idx) => {
            let stream = ictx.stream(idx).ok_or_else(|| anyhow!("audio stream vanished"))?;
            let id = stream.parameters().id();
            if matches!(id, codec::Id::AAC | codec::Id::MP3) {
                debug!("scrub proxy: copying {id:?} audio");
                audio_copy = Some(stream.time_base());
                apar = Some((stream.parameters(), stream.time_base()));
                None
            } else {
                debug!("scrub proxy: re-encoding {id:?} audio to AAC");
                let a = new_astream(&stream)?;
                apar = Some((codec::Parameters::from(&a.encoder), a.encoder.time_base()));
                Some(a)
            }
        }
        None => None,
    };

    let mut segs = SegWriter::new(prefix, vpar, v_tb, apar, t_start, &mut tm, on_seg)?;

    let mut packets = ictx.packets();
    loop {
        let t = Instant::now();
        let Some((stream, mut packet)) = packets.next() else { break };
        segs.tm.demux += t.elapsed();
        let idx = stream.index();
        if idx == v_index {
            let t = Instant::now();
            video.decoder.send_packet(&packet)?;
            segs.tm.v_decode += t.elapsed();
            drain_video(&mut video, &mut segs, false)?;
        } else if Some(idx) == a_index && let Some(itb) = audio_copy {
            let t = Instant::now();
            packet.set_position(-1);
            segs.audio(packet, itb)?;
            segs.tm.audio += t.elapsed();
        } else if Some(idx) == a_index && let Some(a) = audio.as_mut() {
            let t = Instant::now();
            a.decoder.send_packet(&packet)?;
            drain_audio(a, &mut segs)?;
            segs.tm.audio += t.elapsed();
        }
    }
    drop(packets);

    video.decoder.send_eof()?;
    drain_video(&mut video, &mut segs, true)?;
    let t = Instant::now();
    let enc_tb = video.enc.enc_tb;
    for pkt in video.enc.finish()? {
        segs.video(pkt, enc_tb)?;
    }
    segs.tm.v_encode += t.elapsed();
    if let Some(a) = &mut audio {
        a.decoder.send_eof()?;
        drain_audio(a, &mut segs)?;
        a.graph.get("in").ok_or_else(|| anyhow!("filter graph missing 'in'"))?.source().flush()?;
        let mut filtered = frame::Audio::empty();
        while a.graph.get("out").unwrap().sink().frame(&mut filtered).is_ok() {
            a.encoder.send_frame(&filtered)?;
            drain_audio_packets(&mut a.encoder, &mut segs)?;
        }
        a.encoder.send_eof()?;
        drain_audio_packets(&mut a.encoder, &mut segs)?;
    }

    segs.finish()?;
    tm.total = t_start.elapsed();
    debug!("scrub proxy: timings {tm:?}");
    Ok(tm)
}

/// Splits the encoded proxy into segment files (Phase 18c). Video packets
/// arrive in order from one encoder with a fixed short GOP and no B-frames,
/// so a segment can end before any keyframe: the first keyframe at or after
/// `seg_boundary(k)` starts segment k+1, and its pts becomes that segment's
/// zero. Audio packets (copied or encoded) are routed by time; ones past the
/// current segment's earliest possible end wait until the cut is known.
struct SegWriter<'a> {
    prefix: PathBuf,
    vpar: codec::Parameters,
    v_tb: Rational,
    apar: Option<(codec::Parameters, Rational)>,
    idx: usize,
    cur: Option<OpenSeg>,
    pending_audio: std::collections::VecDeque<(f64, Packet)>,
    t_start: Instant,
    tm: &'a mut ProxyTimings,
    on_seg: &'a mut dyn FnMut(ProxySeg),
}

struct OpenSeg {
    octx: format::context::Output,
    tmp: PathBuf,
    path: PathBuf,
    start: f64,
    v_off: i64, // in v_tb
    v_otb: Rational,
    a_otb: Rational,
    v_packets: u64,
}

fn tb_secs(ts: i64, tb: Rational) -> f64 {
    ts as f64 * tb.numerator() as f64 / tb.denominator() as f64
}

impl<'a> SegWriter<'a> {
    fn new(
        prefix: &std::path::Path, vpar: codec::Parameters, v_tb: Rational,
        apar: Option<(codec::Parameters, Rational)>, t_start: Instant,
        tm: &'a mut ProxyTimings, on_seg: &'a mut dyn FnMut(ProxySeg),
    ) -> Result<Self> {
        let mut w = Self {
            prefix: prefix.to_path_buf(), vpar, v_tb, apar, idx: 0, cur: None,
            pending_audio: Default::default(), t_start, tm, on_seg,
        };
        w.open(0.0, 0)?;
        Ok(w)
    }

    fn open(&mut self, start: f64, v_off: i64) -> Result<()> {
        let path = PathBuf::from(format!("{}_s{:04}.mp4", self.prefix.to_string_lossy(), self.idx));
        let tmp = path.with_extension("mp4.tmp");
        let mut octx = format::output_as(&tmp.to_string_lossy().to_string(), "mp4")?;
        {
            let mut ost = octx.add_stream(ff::encoder::find(codec::Id::None))?;
            ost.set_parameters(self.vpar.clone());
            unsafe { (*ost.parameters().as_mut_ptr()).codec_tag = 0; }
            ost.set_time_base(self.v_tb);
        }
        if let Some((par, tb)) = &self.apar {
            let mut ost = octx.add_stream(ff::encoder::find(codec::Id::None))?;
            ost.set_parameters(par.clone());
            // Source container's codec tag may not be valid for mp4.
            unsafe { (*ost.parameters().as_mut_ptr()).codec_tag = 0; }
            ost.set_time_base(*tb);
        }
        octx.write_header()?;
        let v_otb = octx.stream(0).ok_or_else(|| anyhow!("output video stream missing"))?.time_base();
        let a_otb = octx.stream(1).map(|s| s.time_base()).unwrap_or(v_otb);
        debug!("scrub proxy: segment {} opened at {start:.3} -> {tmp:?}", self.idx);
        self.cur = Some(OpenSeg { octx, tmp, path, start, v_off, v_otb, a_otb, v_packets: 0 });
        Ok(())
    }

    fn close(&mut self, end: f64) -> Result<()> {
        let Some(mut c) = self.cur.take() else { return Ok(()) };
        c.octx.write_trailer()?;
        drop(c.octx);
        std::fs::rename(&c.tmp, &c.path)?;
        if self.idx == 0 { self.tm.first_seg = self.t_start.elapsed(); }
        self.tm.segments += 1;
        (self.on_seg)(ProxySeg { start: c.start, end, path: c.path });
        Ok(())
    }

    fn video(&mut self, mut pkt: Packet, enc_tb: Rational) -> Result<()> {
        let t = pkt.pts().map(|p| tb_secs(p, enc_tb)).unwrap_or(0.0);
        let rollover = pkt.is_key() && t >= seg_boundary(self.idx)
            && self.cur.as_ref().is_some_and(|c| c.v_packets > 0);
        if rollover {
            // Audio before the cut belongs to the closing segment.
            while self.pending_audio.front().is_some_and(|(at, _)| *at < t) {
                let (_, p) = self.pending_audio.pop_front().unwrap();
                self.write_audio(p)?;
            }
            self.close(t)?;
            self.idx += 1;
            self.open(t, pkt.pts().unwrap_or(0))?;
            self.flush_ready_audio()?;
        }
        let c = self.cur.as_mut().ok_or_else(|| anyhow!("no open segment"))?;
        pkt.set_pts(pkt.pts().map(|p| p - c.v_off));
        pkt.set_dts(pkt.dts().map(|p| p - c.v_off));
        pkt.set_stream(0);
        // rescale from the ENCODER's own time_base (what receive_packet
        // actually hands back), not the input stream's — see export.rs's
        // drain_video_packets doc comment.
        pkt.rescale_ts(enc_tb, c.v_otb);
        pkt.write_interleaved(&mut c.octx)?;
        c.v_packets += 1;
        Ok(())
    }

    /// `pkt` timestamps are in `tb` (the source stream's, or the AAC encoder's).
    fn audio(&mut self, mut pkt: Packet, tb: Rational) -> Result<()> {
        if self.apar.is_none() { return Ok(()); }
        let t = pkt.pts().map(|p| tb_secs(p, tb)).unwrap_or(f64::MIN);
        // Store in the output-agnostic form: rescale to the declared input tb.
        let in_tb = self.apar.as_ref().unwrap().1;
        if tb != in_tb { pkt.rescale_ts(tb, in_tb); }
        self.pending_audio.push_back((t, pkt));
        self.flush_ready_audio()
    }

    fn flush_ready_audio(&mut self) -> Result<()> {
        let limit = seg_boundary(self.idx);
        while self.pending_audio.front().is_some_and(|(t, _)| *t < limit) {
            let (_, p) = self.pending_audio.pop_front().unwrap();
            self.write_audio(p)?;
        }
        Ok(())
    }

    fn write_audio(&mut self, mut pkt: Packet) -> Result<()> {
        let in_tb = self.apar.as_ref().unwrap().1;
        let c = self.cur.as_mut().ok_or_else(|| anyhow!("no open segment"))?;
        let off = (c.start * in_tb.denominator() as f64 / in_tb.numerator() as f64).round() as i64;
        if self.idx > 0 && pkt.pts().is_some_and(|p| p < off) {
            trace!("scrub proxy: dropping late audio packet before segment {} start", self.idx);
            return Ok(());
        }
        pkt.set_pts(pkt.pts().map(|p| p - off));
        pkt.set_dts(pkt.dts().map(|p| p - off));
        pkt.set_stream(1);
        pkt.rescale_ts(in_tb, c.a_otb);
        pkt.write_interleaved(&mut c.octx)?;
        Ok(())
    }

    fn finish(mut self) -> Result<()> {
        while let Some((_, p)) = self.pending_audio.pop_front() {
            self.write_audio(p)?;
        }
        self.close(f64::INFINITY)
    }
}

fn new_vstream(stream: &format::stream::Stream, try_nvenc: bool, hwdec: bool)
    -> Result<((VStream, bool), codec::Parameters, Rational)>
{
    let par = stream.parameters();
    let (sw, sh) = unsafe { ((*par.as_ptr()).width as u32, (*par.as_ptr()).height as u32) };
    let (ow, oh) = proxy_dims(sw, sh);
    let hw = (hwdec && hw_decode_wanted(par.id(), sw, sh)).then_some((ow, oh));
    let (decoder, used_hw) = open_video_decoder(par, hw)?;
    debug!("scrub proxy: {sw}x{sh} -> {ow}x{oh} (hw decode: {used_hw})");

    let (name, mut opts): (&str, Dictionary) = if try_nvenc {
        let mut d = Dictionary::new();
        d.set("preset", "p1");
        d.set("rc", "vbr");
        d.set("cq", "23");
        ("h264_nvenc", d)
    } else {
        let mut d = Dictionary::new();
        d.set("preset", "ultrafast");
        d.set("crf", "20");
        ("libx264", d)
    };
    // Fixed short GOP with scene-cut adaptive keyframing disabled — the
    // whole point of the proxy (see module doc comment): every seek should
    // only ever have to decode PROXY_GOP frames forward, regardless of
    // source content. No B-frames: packets leave the encoder in pts order,
    // so segments can be cut at any keyframe (SegWriter).
    opts.set("keyint_min", &PROXY_GOP.to_string());
    opts.set("sc_threshold", "0");
    opts.set("bf", "0");

    let enc_codec = ff::encoder::find_by_name(name)
        .ok_or_else(|| anyhow!("no video encoder registered for {name}"))?;
    let mut enc_ctx = codec::context::Context::new_with_codec(enc_codec)
        .encoder()
        .video()?;
    enc_ctx.set_width(ow);
    enc_ctx.set_height(oh);
    enc_ctx.set_format(format::Pixel::YUV420P);
    enc_ctx.set_aspect_ratio(decoder.aspect_ratio());
    enc_ctx.set_time_base(stream.time_base());
    enc_ctx.set_gop(PROXY_GOP);
    enc_ctx.set_max_b_frames(0);
    // mp4 always wants global headers (extradata copied into every segment).
    enc_ctx.set_flags(codec::Flags::GLOBAL_HEADER);

    let encoder = enc_ctx.open_as_with(enc_codec, opts)?;
    let vpar = codec::Parameters::from(&encoder);
    Ok(((VStream { decoder, pool: None, out_dims: (ow, oh), enc: EncThread::spawn(encoder) }, used_hw),
        vpar, stream.time_base()))
}

fn new_astream(stream: &format::stream::Stream) -> Result<AStream> {
    let decoder = codec::context::Context::from_parameters(stream.parameters())?
        .decoder()
        .audio()?;

    let enc_codec = ff::encoder::find_by_name("aac")
        .ok_or_else(|| anyhow!("no audio encoder registered for aac"))?;
    let mut enc_ctx = codec::context::Context::new_with_codec(enc_codec)
        .encoder()
        .audio()?;

    let enc_audio = enc_codec.audio()?;
    let channel_layout = enc_audio
        .channel_layouts()
        .map(|cls| cls.best(decoder.channel_layout().channels()))
        .unwrap_or(ff::channel_layout::ChannelLayout::STEREO);

    enc_ctx.set_flags(codec::Flags::GLOBAL_HEADER);
    enc_ctx.set_rate(decoder.rate() as i32);
    enc_ctx.set_channel_layout(channel_layout);
    enc_ctx.set_format(
        enc_audio.formats().and_then(|mut f| f.next())
            .ok_or_else(|| anyhow!("aac: no supported sample formats"))?,
    );
    enc_ctx.set_bit_rate(160_000);
    enc_ctx.set_time_base((1, decoder.rate() as i32));

    let encoder = enc_ctx.open_as(enc_codec)?;

    // Same pattern as export.rs's AudioPipe: the format/channel-layout/rate
    // conversion is an explicit trailing `aformat` filter stage (not the
    // struct-based abuffersink setters, which hit a broken channel_layouts
    // AVOption against this FFmpeg build and segfault once real filtering
    // is involved — see export.rs's build_graph doc comment), and AAC's
    // fixed frame_size needs `asetnsamples` to rechunk into exactly that
    // many samples per frame.
    let aformat = format!(
        "aformat=sample_fmts={}:sample_rates={}:channel_layouts=0x{:x}",
        encoder.format().name(), encoder.rate(), encoder.channel_layout().bits(),
    );
    let mut stages = vec!["anull".to_string(), aformat];
    let frame_size = encoder.frame_size();
    if frame_size > 0 {
        stages.push(format!("asetnsamples=n={frame_size}:p=0"));
    }
    let graph = build_audio_graph(&decoder, stream.time_base(), &stages.join(","))?;

    Ok(AStream { decoder, graph, encoder })
}

fn build_audio_graph(decoder: &ff::decoder::Audio, tb: Rational, spec: &str) -> Result<ff::filter::Graph> {
    let mut graph = ff::filter::Graph::new();
    // abuffer's declared time_base must match what decoded frames actually
    // carry as pts — the STREAM's time_base, not decoder.time_base() (see
    // export.rs's build_graph doc comment for the WebM-source bug this
    // distinction caused there).
    let args = format!(
        "time_base={}/{}:sample_rate={}:sample_fmt={}:channel_layout=0x{:x}",
        tb.numerator(), tb.denominator(),
        decoder.rate(), decoder.format().name(), decoder.channel_layout().bits(),
    );
    graph.add(&ff::filter::find("abuffer").ok_or_else(|| anyhow!("no abuffer filter"))?, "in", &args)?;
    graph.add(&ff::filter::find("abuffersink").ok_or_else(|| anyhow!("no abuffersink filter"))?, "out", "")?;
    graph.output("in", 0)?.input("out", 0)?.parse(spec)?;
    graph.validate()?;
    Ok(graph)
}

/// Scaling was 11 of the 20 s a single-threaded proxy build took on the
/// 2340x1080 sample (Phase 17e), so it runs on a small worker pool: each
/// worker owns its own swscale context, frames go out tagged with a sequence
/// number and are re-ordered before encoding. At most `MAX_IN_FLIGHT` frames
/// are queued so memory stays bounded.
struct ScalePool {
    tx: Option<mpsc::SyncSender<(u64, frame::Video)>>,
    rx: mpsc::Receiver<(u64, Result<frame::Video, String>)>,
    workers: Vec<thread::JoinHandle<()>>,
    next_seq: u64,
    next_out: u64,
    ready: BTreeMap<u64, frame::Video>,
}

const MAX_IN_FLIGHT: u64 = 32;

impl ScalePool {
    fn new(fmt: format::Pixel, w: u32, h: u32, ow: u32, oh: u32) -> Result<Self> {
        // Probe once on this thread so a bad format fails the transcode up front.
        ff::software::scaling::Context::get(fmt, w, h, format::Pixel::YUV420P, ow, oh, SCALE_FLAGS)?;
        let n = thread::available_parallelism().map(|n| n.get()).unwrap_or(4).div_ceil(2).clamp(2, 6);
        debug!("scrub proxy: {n} scale workers");
        let (tx, job_rx) = mpsc::sync_channel::<(u64, frame::Video)>(MAX_IN_FLIGHT as usize);
        let job_rx = Arc::new(Mutex::new(job_rx));
        let (out_tx, rx) = mpsc::channel();
        let workers = (0..n).map(|_| {
            let job_rx = job_rx.clone();
            let out_tx = out_tx.clone();
            thread::spawn(move || {
                let mut sc = match ff::software::scaling::Context::get(fmt, w, h, format::Pixel::YUV420P, ow, oh, SCALE_FLAGS) {
                    Ok(sc) => sc,
                    Err(e) => { warn!("scrub proxy: scale worker init failed: {e}"); return; }
                };
                loop {
                    let job = job_rx.lock().unwrap().recv();
                    let Ok((seq, src)) = job else { break };
                    let mut dst = frame::Video::empty();
                    let r = sc.run(&src, &mut dst).map(|_| {
                        dst.set_pts(src.timestamp().or(src.pts()));
                        dst
                    }).map_err(|e| e.to_string());
                    if out_tx.send((seq, r)).is_err() { break; }
                }
            })
        }).collect();
        Ok(Self { tx: Some(tx), rx, workers, next_seq: 0, next_out: 0, ready: BTreeMap::new() })
    }

    fn submit(&mut self, f: frame::Video) -> Result<()> {
        self.tx.as_ref().ok_or_else(|| anyhow!("scale pool closed"))?
            .send((self.next_seq, f)).map_err(|_| anyhow!("scale workers died"))?;
        self.next_seq += 1;
        Ok(())
    }

    fn take(&mut self, (seq, r): (u64, Result<frame::Video, String>)) -> Result<()> {
        self.ready.insert(seq, r.map_err(|e| anyhow!("scale failed: {e}"))?);
        Ok(())
    }

    /// Collects finished frames; blocks only while too many are in flight
    /// (or, with `all`, until every submitted frame is back).
    fn collect(&mut self, all: bool) -> Result<Vec<frame::Video>> {
        if all { self.tx = None; }
        loop {
            let outstanding = self.next_seq - self.next_out - self.ready.len() as u64;
            if outstanding == 0 { break; }
            if all || self.next_seq - self.next_out >= MAX_IN_FLIGHT {
                let m = self.rx.recv().map_err(|_| anyhow!("scale workers died"))?;
                self.take(m)?;
                if !all { while let Ok(m) = self.rx.try_recv() { self.take(m)?; } break; }
            } else {
                match self.rx.try_recv() {
                    Ok(m) => self.take(m)?,
                    Err(_) => break,
                }
            }
        }
        let mut out = Vec::new();
        while let Some(f) = self.ready.remove(&self.next_out) {
            out.push(f);
            self.next_out += 1;
        }
        Ok(out)
    }
}

impl Drop for ScalePool {
    fn drop(&mut self) {
        self.tx = None;
        for w in self.workers.drain(..) { let _ = w.join(); }
    }
}

const SCALE_FLAGS: ff::software::scaling::Flags = ff::software::scaling::Flags::BILINEAR;

fn drain_video(v: &mut VStream, segs: &mut SegWriter, eof: bool) -> Result<()> {
    loop {
        let mut frame = frame::Video::empty();
        let t = Instant::now();
        let got = v.decoder.receive_frame(&mut frame).is_ok();
        segs.tm.v_decode += t.elapsed();
        if !got { break; }
        segs.tm.frames += 1;
        let t = Instant::now();
        if v.pool.is_none() {
            let (ow, oh) = v.out_dims;
            v.pool = Some(ScalePool::new(frame.format(), frame.width(), frame.height(), ow, oh)?);
        }
        let pool = v.pool.as_mut().unwrap();
        pool.submit(frame)?;
        let done = pool.collect(false)?;
        segs.tm.v_scale += t.elapsed();
        encode_scaled(v, done, segs)?;
    }
    if eof && let Some(pool) = v.pool.as_mut() {
        let t = Instant::now();
        let done = pool.collect(true)?;
        segs.tm.v_scale += t.elapsed();
        encode_scaled(v, done, segs)?;
    }
    Ok(())
}

fn encode_scaled(v: &mut VStream, frames: Vec<frame::Video>, segs: &mut SegWriter) -> Result<()> {
    let t = Instant::now();
    for f in frames {
        v.enc.send(f)?;
    }
    while let Ok(pkt) = v.enc.rx.try_recv() {
        segs.video(pkt, v.enc.enc_tb)?;
    }
    segs.tm.v_encode += t.elapsed();
    Ok(())
}

/// NVENC/libx264 encode runs on its own thread (Phase 17e) so it overlaps
/// decode instead of adding to it; packets come back to the demux thread,
/// which owns the muxer (audio packets are written there too).
struct EncThread {
    tx: Option<mpsc::SyncSender<frame::Video>>,
    rx: mpsc::Receiver<Packet>,
    handle: Option<thread::JoinHandle<Result<(), String>>>,
    enc_tb: Rational,
}

impl EncThread {
    fn spawn(mut encoder: ff::encoder::Video) -> Self {
        let enc_tb = encoder.time_base();
        let (tx, frx) = mpsc::sync_channel::<frame::Video>(16);
        let (ptx, rx) = mpsc::channel();
        let handle = thread::spawn(move || -> Result<(), String> {
            let drain = |e: &mut ff::encoder::Video| {
                let mut pkt = Packet::empty();
                while e.receive_packet(&mut pkt).is_ok() {
                    let _ = ptx.send(std::mem::replace(&mut pkt, Packet::empty()));
                }
            };
            for f in frx {
                encoder.send_frame(&f).map_err(|e| e.to_string())?;
                drain(&mut encoder);
            }
            encoder.send_eof().map_err(|e| e.to_string())?;
            drain(&mut encoder);
            Ok(())
        });
        Self { tx: Some(tx), rx, handle: Some(handle), enc_tb }
    }

    fn send(&self, f: frame::Video) -> Result<()> {
        self.tx.as_ref().ok_or_else(|| anyhow!("encoder closed"))?
            .send(f).map_err(|_| anyhow!("encoder thread died"))
    }

    /// Flushes the encoder and returns every packet not yet collected.
    fn finish(&mut self) -> Result<Vec<Packet>> {
        self.tx = None;
        if let Some(h) = self.handle.take() {
            h.join().map_err(|_| anyhow!("encoder thread panicked"))?
                .map_err(|e| anyhow!("video encode failed: {e}"))?;
        }
        Ok(self.rx.try_iter().collect())
    }
}

impl Drop for EncThread {
    fn drop(&mut self) {
        self.tx = None;
        if let Some(h) = self.handle.take() { let _ = h.join(); }
    }
}

fn drain_audio(a: &mut AStream, segs: &mut SegWriter) -> Result<()> {
    let mut frame = frame::Audio::empty();
    while a.decoder.receive_frame(&mut frame).is_ok() {
        a.graph.get("in").ok_or_else(|| anyhow!("filter graph missing 'in'"))?.source().add(&frame)?;
        let mut filtered = frame::Audio::empty();
        while a.graph.get("out").unwrap().sink().frame(&mut filtered).is_ok() {
            a.encoder.send_frame(&filtered)?;
            drain_audio_packets(&mut a.encoder, segs)?;
        }
    }
    Ok(())
}

fn drain_audio_packets(encoder: &mut ff::encoder::Audio, segs: &mut SegWriter) -> Result<()> {
    let mut pkt = Packet::empty();
    while encoder.receive_packet(&mut pkt).is_ok() {
        segs.audio(std::mem::replace(&mut pkt, Packet::empty()), encoder.time_base())?;
    }
    Ok(())
}
