use anyhow::{anyhow, Result};
use ffmpeg_next as ff;
use ff::media;
use log::{debug, warn};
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

    let container_dur = ictx.duration();
    let duration = if container_dur > 0 {
        container_dur as f64 / AV_TIME_BASE as f64
    } else {
        let tb = stream.time_base();
        let sdur = stream.duration();
        if sdur > 0 && tb.denominator() > 0 {
            sdur as f64 * tb.numerator() as f64 / tb.denominator() as f64
        } else {
            return Err(anyhow!("no duration in: {path}"));
        }
    };

    let decoder = ff::codec::context::Context::from_parameters(stream.parameters())?
        .decoder()
        .video()?;
    let width = decoder.width();
    let height = decoder.height();

    debug!("probe: {width}x{height} @ {fps:.3}fps  dur={duration:.3}s");
    Ok(VideoInfo { duration, fps, width, height })
}

/// Stream bitrates for the export size estimate (Phase 17d).
#[derive(Clone, Copy, Debug, Default)]
pub struct StreamRates {
    /// Video stream bitrate (bits/s), if the container reports one.
    pub v_bps: Option<u64>,
    pub v_is_h264: bool,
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
        r.v_is_h264 = p.id() == ff::codec::Id::H264;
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
