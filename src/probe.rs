use anyhow::{anyhow, Result};
use ffmpeg_next as ff;
use ff::media;
use log::{debug, info, warn};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::sync::OnceLock;

#[derive(Clone, Debug)]
pub struct VideoInfo {
    pub duration: f64,
    pub fps:      f64,
    pub width:    u32,
    pub height:   u32,
}

/// ffmpeg's global microsecond time base (`AV_TIME_BASE`) — same constant
/// `export.rs` uses for its own seek/duration math.
const AV_TIME_BASE: i64 = 1_000_000;

/// Reads duration/fps/width/height directly via `ffmpeg-next` (libavformat)
/// instead of shelling out to `ffprobe` — the same in-process approach
/// `export.rs` uses for the final cut. Opens a decoder just long enough to
/// read `width()`/`height()` (`codec::Parameters` doesn't expose them
/// directly in this crate version); no frames are actually decoded.
pub fn probe_video(path: &str) -> Result<VideoInfo> {
    ff::init()?;
    let ictx = ff::format::input(&path)?;
    let stream = ictx.streams().best(media::Type::Video)
        .ok_or_else(|| anyhow!("no video stream found in: {path}"))?;

    let rate = stream.rate();
    let fps = if rate.denominator() > 0 {
        rate.numerator() as f64 / rate.denominator() as f64
    } else {
        30.0
    };

    let duration = duration_secs(&ictx, path).ok_or_else(|| anyhow!("no duration in: {path}"))?;

    let decoder = ff::codec::context::Context::from_parameters(stream.parameters())?
        .decoder()
        .video()?;
    let width = decoder.width();
    let height = decoder.height();

    debug!("probe: {width}x{height} @ {fps:.3}fps  dur={duration:.3}s");
    Ok(VideoInfo { duration, fps, width, height })
}

/// The file's length in seconds. Normally what the container says; measured
/// from the end of the file when it can't be trusted (20d): an MKV that was
/// streamed or cut off by a crash has no duration, and a cut-off fragmented
/// MP4 reports the length of fragments whose data never got written.
fn duration_secs(ictx: &ff::format::context::Input, path: &str) -> Option<f64> {
    let stated = {
        let d = ictx.duration();
        let best = ictx.streams().best(media::Type::Video);
        let sdur = best.map(|s| s.duration() as f64 * f64::from(s.time_base())).filter(|d| *d > 0.0);
        if d > 0 { Some(d as f64 / AV_TIME_BASE as f64) } else { sdur }
    };
    let format = ictx.format().name().to_string();
    let measured = match stated {
        Some(_) if format.contains("mp4") && fragmented_mp4_cut_off(path) => {
            warn!("probe: fragmented MP4 ends mid-fragment, measuring its real length");
            scan_end(path)
        }
        Some(_) => None,
        None => {
            warn!("probe: {format} file has no duration (streamed or cut off?), measuring it");
            let tail = if format.contains("matroska") { mkv_tail_end(path, ictx) } else { None };
            tail.or_else(|| scan_end(path))
        }
    }.map(|end| end - start_offset(ictx)).filter(|d| *d > 0.0);
    if let Some(m) = measured { info!("probe: measured duration {m:.3}s (container said {stated:?})"); }
    measured.or(stated)
}

/// Walks the top-level MP4 boxes (headers only): true when the file has `moof`
/// fragments and its last box runs past the end of the file.
fn fragmented_mp4_cut_off(path: &str) -> bool {
    let Ok(mut f) = File::open(path) else { return false };
    let Ok(len) = f.metadata().map(|m| m.len()) else { return false };
    let (mut pos, mut moof) = (0u64, false);
    while pos + 8 <= len {
        let mut h = [0u8; 16];
        let n = 16.min(len - pos) as usize;
        if f.seek(SeekFrom::Start(pos)).is_err() || f.read_exact(&mut h[..n]).is_err() { return false; }
        let size = match u32::from_be_bytes([h[0], h[1], h[2], h[3]]) {
            0 => return false, // "to the end of the file"
            1 => u64::from_be_bytes(h[8..16].try_into().unwrap()),
            s => s as u64,
        };
        if size < 8 { return moof; }
        moof |= &h[4..8] == b"moof";
        pos = pos.saturating_add(size);
    }
    debug!("probe: mp4 boxes end at {pos} of {len}, fragments={moof}");
    moof && pos != len
}

/// End time (absolute, seconds) of the last video packet, by reading every
/// packet after a seek to the end, or the whole file if that seek fails.
fn scan_end(path: &str) -> Option<f64> {
    let t0 = std::time::Instant::now();
    let mut ictx = ff::format::input(&path).ok()?;
    let v = ictx.streams().best(media::Type::Video)?.index();
    if let Err(e) = ictx.seek(i64::MAX / 2, ..i64::MAX / 2) {
        debug!("probe: seek to the end failed ({e}), reading the whole file");
        ictx = ff::format::input(&path).ok()?;
    }
    let end = ictx.packets().filter(|(s, _)| s.index() == v)
        .filter_map(|(s, p)| Some((p.pts()? + p.duration()) as f64 * f64::from(s.time_base())))
        .fold(None, |m: Option<f64>, t| Some(m.map_or(t, |m| m.max(t))));
    debug!("probe: end scan -> {end:?} in {:?}", t0.elapsed());
    end
}

/// Reads an EBML variable-length number: (value, bytes used). `keep_marker`
/// for element IDs, whose length bit is part of the ID.
fn ebml_num(b: &[u8], keep_marker: bool) -> Option<(u64, usize)> {
    let first = *b.first()?;
    let n = first.leading_zeros() as usize + 1;
    if n > 8 || b.len() < n { return None; }
    let head = if keep_marker { first as u64 } else { first as u64 & ((1u64 << (8 - n)) - 1) };
    Some((b[1..n].iter().fold(head, |a, x| a << 8 | *x as u64), n))
}

/// Last block time (absolute, seconds) of a Matroska file, from the last
/// cluster in its final 32 MB. Without an index libav would have to read the
/// whole recording (many GB for a screen capture) to find it.
fn mkv_tail_end(path: &str, ictx: &ff::format::context::Input) -> Option<f64> {
    const TAIL: u64 = 32 << 20;
    const CLUSTER: [u8; 4] = [0x1F, 0x43, 0xB6, 0x75];
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(TAIL))).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    // Block times are in the segment's timestamp scale = the stream time base.
    let v = ictx.streams().best(media::Type::Video)?;
    let tick = f64::from(v.time_base());
    for at in (0..buf.len().saturating_sub(4)).rev().filter(|&i| buf[i..i + 4] == CLUSTER) {
        let mut p = at + 4;
        let Some((_, n)) = ebml_num(&buf[p..], false) else { continue };
        p += n;
        let (mut base, mut last) = (None, None);
        while let Some((id, a)) = ebml_num(&buf[p..], true) {
            let Some((size, b)) = ebml_num(&buf[p + a..], false) else { break };
            let body = p + a + b;
            // A BlockGroup (0xA0) is entered, so its Block (0xA1) is seen next.
            if id == 0xA0 { p = body; continue; }
            let Some(end) = usize::try_from(size).ok().and_then(|s| body.checked_add(s)).filter(|e| *e <= buf.len()) else { break };
            match id {
                0xE7 if size <= 8 => base = Some(buf[body..end].iter().fold(0i64, |a, x| a << 8 | *x as i64)),
                0xA3 | 0xA1 => {
                    if let (Some(t), Some((_, n))) = (base, ebml_num(&buf[body..end], false))
                        && let Some(rel) = buf.get(body + n..body + n + 2) {
                        let t = t + i16::from_be_bytes([rel[0], rel[1]]) as i64;
                        last = last.max(Some(t));
                    }
                }
                // PrevSize, Position, CRC-32, Void, and a group's other children.
                0xAB | 0xA7 | 0xBF | 0xEC | 0x9B | 0xFB | 0xFA | 0xA4 | 0x75A1 | 0x75A2 => {}
                _ => break, // the next cluster, or cues/tags
            }
            p = end;
        }
        if let Some(t) = last {
            let fps = f64::from(v.avg_frame_rate());
            let frame = if fps.is_finite() && fps > 0.0 { 1.0 / fps } else { 0.0 };
            debug!("probe: mkv tail: last block at {t} ticks, cluster {} bytes before the end", buf.len() - at);
            return Some(t as f64 * tick + frame);
        }
    }
    debug!("probe: mkv tail: no readable cluster in the last {} bytes", buf.len());
    None
}

/// Stream bitrates for the export size estimate (Phase 17d).
#[derive(Clone, Copy, Debug, Default)]
pub struct StreamRates {
    /// Video stream bitrate (bits/s), if the container reports one.
    pub v_bps: Option<u64>,
    pub v_codec: Option<ff::codec::Id>,
    pub has_audio: bool,
    pub a_bps: Option<u64>,
}

pub fn stream_rates(path: &str) -> StreamRates {
    let _ = ff::init();
    let Ok(ictx) = ff::format::input(&path) else {
        warn!("stream_rates: cannot open {path}");
        return StreamRates::default();
    };
    let mut r = StreamRates::default();
    if let Some(v) = ictx.streams().best(media::Type::Video) {
        let p = v.parameters();
        r.v_bps = (p.bit_rate() > 0).then_some(p.bit_rate() as u64);
        r.v_codec = Some(p.id());
    }
    if let Some(a) = ictx.streams().best(media::Type::Audio) {
        r.has_audio = true;
        let p = a.parameters();
        r.a_bps = (p.bit_rate() > 0).then_some(p.bit_rate() as u64);
    }
    debug!("stream_rates: {r:?}");
    r
}

/// Whether an NVENC h264 encoder is registered in the linked FFmpeg build.
/// Cached: the first call opens a throwaway 256x256 `h264_nvenc` encoder
/// (a few hundred ms at most, always on a background export thread). This is about `export.rs`'s and
/// `proxy.rs`'s NVENC encoder selection (playback decode is software
/// `ffmpeg-next` in `player.rs`).
pub fn nvenc_available() -> bool {
    static CACHE: OnceLock<bool> = OnceLock::new();
    *CACHE.get_or_init(|| {
        let _ = ff::init();
        // Registered is not usable: the vcpkg build with `nvcodec` always
        // registers h264_nvenc, even on AMD/Intel/no-driver PCs. Open a tiny
        // encoder once to find out for real (19c).
        let Some(codec) = ff::encoder::find_by_name("h264_nvenc") else {
            debug!("nvenc_available=false (h264_nvenc not registered)");
            return false;
        };
        let t0 = std::time::Instant::now();
        let opened = ff::codec::context::Context::new_with_codec(codec)
            .encoder()
            .video()
            .and_then(|mut enc| {
                enc.set_width(256);
                enc.set_height(256);
                enc.set_format(ff::format::Pixel::YUV420P);
                enc.set_time_base(ff::Rational::new(1, 30));
                enc.open_as(codec)
            });
        let available = match opened {
            Ok(_) => true,
            Err(e) => { warn!("nvenc probe: h264_nvenc registered but failed to open ({e}); using CPU encoders"); false }
        };
        debug!("nvenc_available={available} (probe took {:?})", t0.elapsed());
        available
    })
}

/// Earliest start_time (seconds) across the best video and audio streams.
/// libav packet/frame pts include this container offset (non-zero on
/// MPEG-TS and some MKV/MP4-with-edit-list sources), while `Player`
/// playback — where IN/OUT come from — reports a zero-based timeline.
/// Add this to IN/OUT before seeking/trimming with libav timestamps.
pub fn start_offset(ictx: &ff::format::context::Input) -> f64 {
    const NOPTS: i64 = i64::MIN; // AV_NOPTS_VALUE
    let off = [media::Type::Video, media::Type::Audio]
        .into_iter()
        .filter_map(|t| ictx.streams().best(t))
        .filter(|s| s.start_time() != NOPTS)
        .map(|s| {
            let tb = s.time_base();
            s.start_time() as f64 * tb.numerator() as f64 / tb.denominator().max(1) as f64
        })
        .fold(f64::INFINITY, f64::min);
    let off = if off.is_finite() { off } else { 0.0 };
    debug!("start_offset = {off:.6}s");
    off
}

/// ffmpeg's `atempo` filter only accepts a 0.5-2.0 rate per stage; chain
/// multiple stages to cover this app's full speed range (0.1x-10x). Used as
/// a libavfilter graph-string fragment by `export.rs` (pitch-preserving
/// speed change).
pub fn atempo_chain(rate: f64) -> String {
    let mut r = rate.max(0.01);
    let mut stages = Vec::new();
    while r > 2.0 { stages.push("atempo=2.0".to_string()); r /= 2.0; }
    while r < 0.5 { stages.push("atempo=0.5".to_string()); r /= 0.5; }
    stages.push(format!("atempo={r:.6}"));
    stages.join(",")
}
