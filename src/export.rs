//! In-process trim + codec-matched encode for the final cut export
//! (`app.rs`'s `do_cut`), via the `ffmpeg-next` crate (libav* bindings)
//! instead of spawning an `ffmpeg` CLI subprocess. Playback (`player.rs`),
//! `probe.rs`, `proxy.rs`, `thumbs.rs` and `gif.rs` also use `ffmpeg-next`
//! in-process, so no `ffmpeg`/`ffprobe` binary on `PATH` is needed at
//! runtime (only the FFmpeg DLLs).
//! See `PLAN.md`'s "The ffmpeg-next export path" for why NVENC here doesn't
//! carry the same hw_frames_ctx-FFI risk that sank the earlier hand-rolled
//! `ffmpeg-next` *decoder* attempt: FFmpeg's NVENC *encoders* accept plain
//! software frames and manage the CUDA device internally.

use anyhow::{Result, anyhow, bail};
use ffmpeg_next as ff;
use ff::{Dictionary, Packet, Rational, codec, format, frame, media};

use crate::crop::CropRect;
use crate::formats::{self, ACodec, Container, OutFormat, VCodec};
use log::debug;
use crate::probe::atempo_chain;

/// ffmpeg's global microsecond time base (`AV_TIME_BASE`), used by
/// `format::context::Input::seek`'s stream_index=-1 convention.
const AV_TIME_BASE: i64 = 1_000_000;
/// `FF_QP2LAMBDA` from ffmpeg's `avcodec.h` — the qscale→global_quality
/// scale factor CLI `-qscale:v` applies internally; needed for the
/// mpeg4/mpeg2video path, which has no plain string option for it.
const FF_QP2LAMBDA: i32 = 118;
/// How far past `out_t` to keep decoding before a stream is done — covers
/// encoder reordering/lookahead so the last in-range frame isn't dropped
/// right at the boundary.
const TAIL_SLACK_SECS: f64 = 1.0;
/// Frames/samples with a timestamp before `in_t` by less than this are
/// still treated as "in range" — avoids float-rounding false negatives
/// right at the trim point.
const HEAD_EPS_SECS: f64 = 1e-4;

fn to_pts(secs: f64, tb: Rational) -> i64 {
    (secs * f64::from(tb.denominator()) / f64::from(tb.numerator())).round() as i64
}

fn ts_secs(pts: i64, tb: Rational) -> f64 {
    pts as f64 * f64::from(tb.numerator()) / f64::from(tb.denominator())
}

/// How the video encoder spends bits.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Rate {
    /// The user's custom bitrate: average-bitrate control, no quality target.
    /// Mixing in `cq`/`crf` makes the encoder aim for quality and use the
    /// bitrate only through `maxrate`, landing ~50% over the request (20a).
    Target(u64),
    /// Auto: visually-lossless quality mode, capped around the source's own
    /// bitrate when known.
    Auto(Option<u64>),
}

/// `-b:v`/`-maxrate`/`-bufsize` (maxrate at 1.5x, bufsize at 2x: room for
/// encoder-side VBR fluctuation without ballooning file size).
fn set_bitrate_opts(d: &mut Dictionary, kbps: u64) {
    d.set("b", &format!("{}", kbps * 1000));
    d.set("maxrate", &format!("{}", kbps * 1000 * 3 / 2));
    d.set("bufsize", &format!("{}", kbps * 1000 * 2));
}

/// Sets the rate control: `key` (`cq`/`crf`) = `quality` in Auto only.
/// Auto with no known source bitrate sets `b=0`, i.e. quality only.
fn set_rate(d: &mut Dictionary, rate: Rate, key: &str, quality: &str) {
    match rate {
        Rate::Target(br) => set_bitrate_opts(d, br),
        Rate::Auto(br) => {
            d.set(key, quality);
            match br {
                Some(br) => set_bitrate_opts(d, br),
                None => d.set("b", "0"),
            }
        }
    }
}

fn nvenc_opts(rate: Rate, cq: &str, profile: Option<&str>) -> Dictionary<'static> {
    let mut d = Dictionary::new();
    d.set("preset", "p6");
    d.set("tune", "hq");
    // Custom bitrate: CBR with the 2 s buffer. Measured on 3-30 s cuts it lands
    // within ~6% of the request; VBR was up to 26% off on the same clips.
    d.set("rc", if matches!(rate, Rate::Target(_)) { "cbr" } else { "vbr" });
    set_rate(&mut d, rate, "cq", cq);
    // The option is spelled with `_` in hevc_nvenc and `-` in av1_nvenc;
    // names an encoder doesn't know are ignored.
    for k in ["spatial_aq", "temporal_aq", "spatial-aq", "temporal-aq"] { d.set(k, "1"); }
    d.set("aq-strength", "8");
    d.set("rc-lookahead", "32");
    if let Some(p) = profile { d.set("profile", p); }
    d
}

/// CPU h264/hevc: bitrate-targeted (ABR + VBV) when a bitrate is asked for or
/// the source's is known, CRF-only quality mode otherwise.
fn cpu_h26x_opts(rate: Rate) -> Dictionary<'static> {
    let mut d = Dictionary::new();
    d.set("preset", "slow");
    match rate {
        Rate::Target(br) | Rate::Auto(Some(br)) => set_bitrate_opts(&mut d, br),
        Rate::Auto(None) => d.set("crf", "18"),
    }
    d
}

fn crf_opts(crf: &str, rate: Rate) -> Dictionary<'static> {
    let mut d = Dictionary::new();
    set_rate(&mut d, rate, "crf", crf);
    d
}

/// libaom-av1 / libvpx-vp9: their defaults are single-threaded and use the
/// slowest `cpu-used` (AV1 1080p ran at ~1 fps), so set a fast speed preset,
/// row-based multithreading, and one thread per core.
fn libvpx_opts(crf: &str, rate: Rate, cpu_used: &str) -> Dictionary<'static> {
    let mut d = crf_opts(crf, rate);
    d.set("cpu-used", cpu_used);
    d.set("row-mt", "1");
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    d.set("threads", &threads.to_string());
    d
}

/// mpeg4 / mpeg2video: qscale 3 in Auto, plain bitrate when one is asked for.
fn mpeg_opts(rate: Rate) -> (Dictionary<'static>, Option<i32>) {
    let mut d = Dictionary::new();
    match rate {
        Rate::Target(br) => { set_bitrate_opts(&mut d, br); (d, None) }
        Rate::Auto(_) => (d, Some(3)),
    }
}

/// Encoder name + options for a source video codec, mirroring the values
/// previously in the CLI-era `probe::encode_args`. `qscale` is `Some(n)`
/// for the mpeg4/mpeg2video path, which needs `global_quality`/`QSCALE`
/// set directly on the codec context rather than through a string option.
struct VideoEncSpec {
    name: &'static str,
    opts: Dictionary<'static>,
    qscale: Option<i32>,
}

/// User choices for the cut's output. For fps/bitrate/height `None` means
/// "same as source": no extra filter / the source-derived bitrate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExportOpts {
    pub vcodec: VCodec,
    pub container: Container,
    pub acodec: ACodec,
    /// Audio bitrate; `None` = the source's own. Unused by FLAC/PCM.
    pub audio_kbps: Option<u32>,
    pub fps: Option<f64>,
    pub bitrate_kbps: Option<u64>,
    /// Target output height; width follows the (post-crop) aspect ratio,
    /// rounded to even for encoder compatibility.
    pub height: Option<u32>,
}

impl Default for ExportOpts {
    fn default() -> Self {
        Self {
            vcodec: VCodec::H264, container: Container::Mp4, acodec: ACodec::Aac,
            audio_kbps: None, fps: None, bitrate_kbps: None, height: None,
        }
    }
}

impl ExportOpts {
    /// The "Normalize" preset: H.264 + AAC in a plain .mp4, plays everywhere.
    pub fn is_normalized(&self) -> bool {
        (self.vcodec, self.container, self.acodec) == (VCodec::H264, Container::Mp4, ACodec::Aac)
    }

    /// On: H.264 + AAC + MP4. Off: keep the source's codec and container.
    pub fn set_normalized(&mut self, on: bool) {
        (self.vcodec, self.container) = if on { (VCodec::H264, Container::Mp4) } else { (VCodec::Source, Container::Source) };
        self.acodec = ACodec::Aac;
    }
}

/// Output pixel format. An explicitly picked H.264 is always 8-bit 4:2:0 (what
/// players expect; NVENC H.264 can't take 10-bit / 4:4:4 anyway). Otherwise the
/// source's format is kept if the encoder takes it, else the nearest 4:2:0 one,
/// so 10-bit sources stay 10-bit in HEVC/AV1/VP9.
fn out_pixel(src: format::Pixel, enc: &ff::Codec, picked: VCodec) -> format::Pixel {
    use format::Pixel as P;
    if picked == VCodec::H264 { return P::YUV420P; }
    let known: Vec<P> = enc.video().ok().and_then(|v| v.formats().map(|f| f.collect())).unwrap_or_default();
    let ten_bit = unsafe {
        let d = ff::ffi::av_pix_fmt_desc_get(src.into());
        !d.is_null() && (*d).comp[0].depth > 8
    };
    // Picked codecs always go out as 4:2:0; "Source" keeps e.g. 4:2:2 / 4:4:4.
    if picked == VCodec::Source && (known.is_empty() || known.contains(&src)) { return src; }
    if ten_bit && let Some(p) = [P::YUV420P10LE, P::P010LE].into_iter().find(|p| known.contains(p)) { return p; }
    P::YUV420P
}

fn video_enc_spec(id: codec::Id, use_nvenc: bool, rate: Rate, ten_bit: bool) -> VideoEncSpec {
    use codec::Id as I;
    let (name, opts, qscale): (&'static str, Dictionary<'static>, Option<i32>) = match id {
        I::H264 if use_nvenc => ("h264_nvenc", nvenc_opts(rate, "18", Some("high")), None),
        I::HEVC if use_nvenc => ("hevc_nvenc", nvenc_opts(rate, "18", Some(if ten_bit { "main10" } else { "main" })), None),
        // Needs an RTX 40 or newer; older cards fail to open it and the whole
        // export retries on the CPU encoders. AV1's cq scale runs to 63.
        I::AV1 if use_nvenc => ("av1_nvenc", nvenc_opts(rate, "28", None), None),
        I::H264 => ("libx264", cpu_h26x_opts(rate), None),
        I::HEVC => ("libx265", cpu_h26x_opts(rate), None),
        I::VP9 => ("libvpx-vp9", libvpx_opts("33", rate, "4"), None),
        I::VP8 => ("libvpx", crf_opts("10", rate), None),
        I::AV1 => ("libaom-av1", libvpx_opts("30", rate, "8"), None),
        I::MPEG4 => { let (d, q) = mpeg_opts(rate); ("mpeg4", d, q) },
        I::MPEG2VIDEO => { let (d, q) = mpeg_opts(rate); ("mpeg2video", d, q) },
        I::PRORES => ("prores_ks", { let mut d = Dictionary::new(); d.set("profile", "3"); d }, None),
        _ if use_nvenc => ("h264_nvenc", nvenc_opts(rate, "18", Some("high")), None),
        _ => ("libx264", cpu_h26x_opts(rate), None),
    };
    VideoEncSpec { name, opts, qscale }
}

fn pix_fmt_name(p: format::Pixel) -> &'static str {
    p.descriptor().map(|d| d.name()).unwrap_or("yuv420p")
}

struct VideoPipe {
    decoder: ff::decoder::Video,
    graph: Option<ff::filter::Graph>,
    encoder: ff::encoder::Video,
    ost_index: usize,
    ist_time_base: Rational,
    ost_time_base: Rational,
    in_t_pts: i64,
}

impl VideoPipe {
    #[allow(clippy::too_many_arguments)]
    fn new(
        stream: &format::stream::Stream,
        octx: &mut format::context::Output,
        use_nvenc: bool,
        crop: Option<CropRect>,
        speed: f64,
        opts: ExportOpts,
        out: &OutFormat,
        global_header: bool,
        in_t: f64,
    ) -> Result<Self> {
        let decoder = codec::context::Context::from_parameters(stream.parameters())?
            .decoder()
            .video()?;

        let src_id = stream.parameters().id();
        // A bitrate only carries over within the same codec (e.g. AV1 is ~2x as
        // efficient as H.264), so changing codec uses quality mode instead.
        let carry_src_br = out.video == src_id;
        let br_kbps = (carry_src_br && stream.parameters().bit_rate() > 0)
            .then(|| (stream.parameters().bit_rate() as u64 / 1000).max(100));
        let rate = match opts.bitrate_kbps {
            Some(b) => Rate::Target(b.max(100)),
            None => Rate::Auto(br_kbps),
        };
        debug!("export: rate control {rate:?} (source {br_kbps:?} kbps)");
        let find = |spec: &VideoEncSpec| ff::encoder::find_by_name(spec.name)
            .ok_or_else(|| anyhow!("no video encoder registered for {}", spec.name));
        let spec = video_enc_spec(out.video, use_nvenc, rate, false);
        let enc_codec = find(&spec)?;
        let pixel = out_pixel(decoder.format(), &enc_codec, opts.vcodec);
        let ten_bit = matches!(pixel, format::Pixel::YUV420P10LE | format::Pixel::P010LE);
        let spec = if ten_bit { video_enc_spec(out.video, use_nvenc, rate, true) } else { spec };
        debug!("export: encoder {} {:?} -> {pixel:?}", spec.name, decoder.format());

        let mut ost = octx.add_stream(enc_codec)?;
        let mut enc_ctx = codec::context::Context::new_with_codec(enc_codec)
            .encoder()
            .video()?;

        let (out_w, out_h) = match crop {
            Some(c) => (c.w.round() as u32, c.h.round() as u32),
            None => (decoder.width(), decoder.height()),
        };
        // Resolution override: scale the (post-crop) frame to the target
        // height, keeping aspect; both dims forced even.
        let scaled = opts.height.map(|h| {
            let h = (h.max(2) / 2) * 2;
            let w = ((out_w as f64 * h as f64 / out_h.max(1) as f64 / 2.0).round() as u32).max(1) * 2;
            (w, h)
        }).filter(|&d| d != (out_w, out_h));
        let (out_w, out_h) = scaled.unwrap_or((out_w, out_h));
        if let Some((w, h)) = scaled { debug!("export: scaling to {w}x{h}"); }
        enc_ctx.set_width(out_w);
        enc_ctx.set_height(out_h);
        enc_ctx.set_format(pixel);
        enc_ctx.set_aspect_ratio(decoder.aspect_ratio());
        enc_ctx.set_time_base(stream.time_base());
        // Without it encoders take 1/time_base (e.g. 15360) as the frame rate
        // and budget bits per frame from that.
        let fps = opts.fps.filter(|f| *f > 0.0)
            .unwrap_or_else(|| f64::from(stream.avg_frame_rate()) * speed);
        if fps.is_finite() && fps > 0.0 {
            debug!("export: encoder frame rate {fps:.3}");
            enc_ctx.set_frame_rate(Some(Rational::new((fps * 1000.0).round() as i32, 1000)));
        } else {
            log::warn!("export: source frame rate unknown, encoder uses its default");
        }

        let mut flags = codec::Flags::empty();
        if global_header { flags |= codec::Flags::GLOBAL_HEADER; }
        if spec.qscale.is_some() { flags |= codec::Flags::QSCALE; }
        enc_ctx.set_flags(flags);
        if let Some(q) = spec.qscale {
            enc_ctx.set_global_quality(q * FF_QP2LAMBDA);
        }

        let encoder = enc_ctx.open_as_with(enc_codec, spec.opts)?;
        ost.set_parameters(&encoder);
        if out.video == codec::Id::HEVC && matches!(out.ext.as_str(), "mp4" | "m4v" | "mov") {
            // QuickTime / Apple players only accept HEVC tagged hvc1, not
            // the muxer's default hev1.
            unsafe { (*ost.parameters().as_mut_ptr()).codec_tag = u32::from_le_bytes(*b"hvc1"); }
        }
        // set_parameters copies AVCodecParameters, which doesn't include
        // time_base (a separate AVStream field) — without this, muxing
        // warns "stream N, timescale not set" and falls back to guessing.
        ost.set_time_base(stream.time_base());

        // Crop and speed both flow through the same filter-spec string a
        // CLI `-vf` value would have used (`CropRect::to_vf()`'s
        // `crop=w:h:x:y`, then `setpts=...*PTS`) — no filter graph at all
        // when neither applies, same as the old CLI path skipping `-vf`.
        let mut vf = Vec::new();
        if let Some(c) = crop { vf.push(c.to_vf()); }
        let speed_changed = (speed - 1.0).abs() > 1e-6;
        if speed_changed { vf.push(format!("setpts={:.6}*PTS", 1.0 / speed)); }
        if let Some((w, h)) = scaled { vf.push(format!("scale={w}:{h}:flags=lanczos")); }
        if let Some(fps) = opts.fps.filter(|f| *f > 0.0) {
            debug!("export: fps override {fps}");
            // fps changes the link time_base to 1/fps; settb restores the
            // stream time_base the encoder/muxer were configured with.
            let tb = stream.time_base();
            vf.push(format!("fps={fps:.6},settb={}/{}", tb.numerator(), tb.denominator()));
        }
        if pixel != decoder.format() {
            vf.push(format!("format={}", pix_fmt_name(pixel)));
        }
        let graph = if vf.is_empty() {
            None
        } else {
            Some(Self::build_graph(&decoder, stream.time_base(), &vf.join(","))?)
        };

        Ok(Self {
            decoder,
            graph,
            encoder,
            ost_index: ost.index(),
            ist_time_base: stream.time_base(),
            ost_time_base: stream.time_base(), // corrected after write_header()
            in_t_pts: to_pts(in_t, stream.time_base()),
        })
    }

    fn build_graph(decoder: &ff::decoder::Video, tb: Rational, spec: &str) -> Result<ff::filter::Graph> {
        let mut graph = ff::filter::Graph::new();
        let sar = decoder.aspect_ratio();
        let sar = if sar.numerator() == 0 { Rational::new(1, 1) } else { sar };
        let args = format!(
            "video_size={}x{}:pix_fmt={}:time_base={}/{}:pixel_aspect={}/{}",
            decoder.width(), decoder.height(), pix_fmt_name(decoder.format()),
            tb.numerator(), tb.denominator(),
            sar.numerator(), sar.denominator(),
        );
        graph.add(&ff::filter::find("buffer").ok_or_else(|| anyhow!("no buffer filter"))?, "in", &args)?;
        graph.add(&ff::filter::find("buffersink").ok_or_else(|| anyhow!("no buffersink filter"))?, "out", "")?;
        graph.output("in", 0)?.input("out", 0)?.parse(spec)?;
        graph.validate()?;
        Ok(graph)
    }

    fn push_frame(&mut self, f: &frame::Video, octx: &mut format::context::Output, on_progress: &mut dyn FnMut(f32), cut_dur: f64) -> Result<()> {
        match &mut self.graph {
            Some(graph) => {
                graph.get("in").ok_or_else(|| anyhow!("filter graph missing 'in'"))?.source().add(f)?;
                let mut filtered = frame::Video::empty();
                while graph.get("out").unwrap().sink().frame(&mut filtered).is_ok() {
                    Self::encode(&mut self.encoder, &filtered, self.ost_index, self.ost_time_base, octx, on_progress, cut_dur)?;
                }
                Ok(())
            }
            None => Self::encode(&mut self.encoder, f, self.ost_index, self.ost_time_base, octx, on_progress, cut_dur),
        }
    }

    fn encode(
        encoder: &mut ff::encoder::Video, f: &frame::Video, ost_index: usize,
        ost_tb: Rational, octx: &mut format::context::Output,
        on_progress: &mut dyn FnMut(f32), cut_dur: f64,
    ) -> Result<()> {
        encoder.send_frame(f)?;
        drain_video_packets(encoder, ost_index, ost_tb, octx, on_progress, cut_dur)
    }

    /// Feeds every currently-decodable frame through crop/speed filtering
    /// (if any) and the encoder, applying the same in/out trim +
    /// timestamp-rebase logic whether called after a fresh `send_packet` or
    /// after `send_eof` (`receive_frame` drains identically either way).
    /// Returns whether this stream has now read past `out_t` and needs no
    /// more packets.
    fn drain_decoder(&mut self, octx: &mut format::context::Output, in_t: f64, out_t: f64, on_progress: &mut dyn FnMut(f32), cut_dur: f64) -> Result<bool> {
        let mut frame = frame::Video::empty();
        let mut done = false;
        while self.decoder.receive_frame(&mut frame).is_ok() {
            let Some(pts) = frame.pts() else { continue };
            let t = ts_secs(pts, self.ist_time_base);
            // Keep decoding past out_t for a bit (encoder/decoder
            // reordering means a still-in-range frame can arrive after an
            // out-of-range one), but only *encode* frames inside
            // [in_t, out_t] — the slack window itself is discarded, not
            // pushed downstream.
            if t > out_t + TAIL_SLACK_SECS { done = true; continue; }
            if t > out_t { continue; }
            if t < in_t - HEAD_EPS_SECS { continue; }
            frame.set_pts(Some(pts - self.in_t_pts));
            self.push_frame(&frame, octx, on_progress, cut_dur)?;
        }
        Ok(done)
    }

    fn flush(&mut self, octx: &mut format::context::Output, in_t: f64, out_t: f64, on_progress: &mut dyn FnMut(f32), cut_dur: f64) -> Result<()> {
        self.decoder.send_eof()?;
        self.drain_decoder(octx, in_t, out_t, on_progress, cut_dur)?;
        if let Some(graph) = &mut self.graph {
            graph.get("in").ok_or_else(|| anyhow!("filter graph missing 'in'"))?.source().flush()?;
            let mut filtered = frame::Video::empty();
            while graph.get("out").unwrap().sink().frame(&mut filtered).is_ok() {
                Self::encode(&mut self.encoder, &filtered, self.ost_index, self.ost_time_base, octx, on_progress, cut_dur)?;
            }
        }
        self.encoder.send_eof()?;
        drain_video_packets(&mut self.encoder, self.ost_index, self.ost_time_base, octx, on_progress, cut_dur)
    }
}

/// `rescale_ts`'s source time_base must be the *encoder's own* — what
/// `receive_packet()` actually hands back packet timestamps in — not the
/// original input stream's. `VideoPipe::new` happens to set the encoder's
/// time_base equal to the input stream's (`enc_ctx.set_time_base(stream.
/// time_base())`), so these coincide for video; `drain_audio_packets`
/// below is the same fix for the case where they don't (see its comment).
fn drain_video_packets(
    encoder: &mut ff::encoder::Video, ost_index: usize, ost_tb: Rational,
    octx: &mut format::context::Output, on_progress: &mut dyn FnMut(f32), cut_dur: f64,
) -> Result<()> {
    let mut pkt = Packet::empty();
    while encoder.receive_packet(&mut pkt).is_ok() {
        pkt.set_stream(ost_index);
        pkt.rescale_ts(encoder.time_base(), ost_tb);
        let t = ts_secs(pkt.pts().unwrap_or(0), ost_tb);
        on_progress((t / cut_dur).clamp(0.0, 1.0) as f32);
        pkt.write_interleaved(octx)?;
    }
    Ok(())
}

/// Samples per MPEG-1 Layer III frame (32 / 44.1 / 48 kHz).
const MP3_FRAME: i64 = 1152;
/// Encoder delay of Windows' MP3 encoder in samples. FFmpeg's `mp3_mf` wrapper
/// stamps its first packet up to 90 ms late, by a varying amount, so its packets
/// are numbered from the first input sample minus this instead. Measured by
/// cross-correlating the export with the source audio (Phase 20b).
const MF_MP3_DELAY: i64 = 1201;

struct AudioPipe {
    decoder: ff::decoder::Audio,
    graph: ff::filter::Graph,
    encoder: ff::encoder::Audio,
    ost_index: usize,
    ist_time_base: Rational,
    ost_time_base: Rational,
    in_t_pts: i64,
    /// `mp3_mf` only: the next packet's pts, counted here (see `MF_MP3_DELAY`).
    mf_pts: Option<i64>,
    is_mf_mp3: bool,
}

impl AudioPipe {
    #[allow(clippy::too_many_arguments)]
    fn new(
        stream: &format::stream::Stream, octx: &mut format::context::Output,
        global_header: bool, in_t: f64, acodec: ACodec, user_kbps: Option<u32>, speed: f64, keep_pitch: bool,
    ) -> Result<Self> {
        let decoder = codec::context::Context::from_parameters(stream.parameters())?
            .decoder()
            .audio()?;

        let src_32 = matches!(decoder.format(), format::Sample::I32(_));
        let (enc_name, enc_codec) = acodec.encoders(src_32)
            .iter()
            .find_map(|&name| ff::encoder::find_by_name(name).map(|c| (name, c)))
            .ok_or_else(|| anyhow!("this build has no {} encoder", acodec.name()))?;

        let mut ost = octx.add_stream(enc_codec)?;
        let mut enc_ctx = codec::context::Context::new_with_codec(enc_codec)
            .encoder()
            .audio()?;
        // FFmpeg's own native `opus`/`vorbis` encoders (the fallback when
        // `libopus`/`libvorbis` aren't registered — see
        // `ACodec::encoders`) are marked experimental;
        // `open_as` below refuses them at the default `Strict` compliance
        // level otherwise.
        if enc_name == "opus" || enc_name == "vorbis" {
            enc_ctx.compliance(codec::Compliance::Experimental);
        }

        let enc_audio = enc_codec.audio()?;
        let src_layout = decoder.channel_layout();
        let channel_layout = if acodec.lossless() && src_layout.bits() != 0 && src_layout.channels() <= 8 {
            src_layout // FLAC / PCM keep surround as it is
        } else {
            enc_audio
                .channel_layouts()
                .map(|cls| cls.best(src_layout.channels()))
                .unwrap_or(ff::channel_layout::ChannelLayout::STEREO)
        };
        let rate = acodec.rate(decoder.rate()) as i32;

        if global_header { enc_ctx.set_flags(codec::Flags::GLOBAL_HEADER); }
        enc_ctx.set_rate(rate);
        enc_ctx.set_channel_layout(channel_layout);
        enc_ctx.set_format(
            // 32-bit integer sources (24-bit audio) keep their depth in FLAC.
            enc_audio.formats().and_then(|f| {
                let all: Vec<_> = f.collect();
                all.iter().copied().find(|x| src_32 && matches!(x, format::Sample::I32(_))).or(all.first().copied())
            })
                .ok_or_else(|| anyhow!("{enc_name}: no supported sample formats"))?,
        );
        // Audio is always re-encoded (never passed through), so lossy codecs
        // always get a target bitrate.
        if !acodec.lossless() {
            let src_bps = u64::try_from(stream.parameters().bit_rate()).ok();
            let kbps = acodec.target_kbps(user_kbps, src_bps);
            debug!("export: audio {enc_name} {kbps} kbps {rate} Hz (user {user_kbps:?}, source {src_bps:?} bps)");
            enc_ctx.set_bit_rate(kbps as usize * 1000);
        }
        enc_ctx.set_time_base((1, rate));

        let encoder = enc_ctx.open_as(enc_codec)?;
        ost.set_parameters(&encoder);
        ost.set_time_base((1, rate));

        // Keep pitch: atempo's WSOLA time-stretch changes tempo only (and
        // preserves the sample rate). Let pitch shift: asetrate scales the
        // sample rate by speed (tape/vinyl-style), then aresample restores
        // the rate the encoder above was configured for. Always routed
        // through a filter graph (even "anull" when speed is unchanged) so
        // abuffersink auto-negotiates any decoder->encoder format/
        // channel-layout mismatch, same pattern ffmpeg-next's own
        // transcode-audio.rs example uses.
        let speed_changed = (speed - 1.0).abs() > 1e-6;
        let core_af = if speed_changed {
            if keep_pitch {
                atempo_chain(speed)
            } else {
                let sr = decoder.rate();
                let new_sr = ((sr as f64 * speed).round().max(1.0)) as u32;
                format!("asetrate={new_sr},aresample={sr}")
            }
        } else {
            "anull".to_string()
        };
        // The encoder's required output format/channel-layout/rate is
        // applied as an explicit `aformat` filter stage (see `build_graph`
        // for why, vs. the struct-based abuffersink setters). Fixed-
        // frame-size codecs (AAC's 1024, most others too — 0 means
        // variable/any size accepted) additionally need `asetnsamples` to
        // rechunk the filtered stream into exactly that many samples per
        // frame: `encoder.send_frame` errors ("frame_size (1024) was not
        // respected" / "nb_samples (N) > frame_size") otherwise, since
        // nothing else in this hand-rolled pipeline buffers/re-slices
        // samples across frame boundaries the way ffmpeg's own CLI
        // encoding loop does internally.
        let aformat = format!(
            "aformat=sample_fmts={}:sample_rates={}:channel_layouts=0x{:x}",
            encoder.format().name(), encoder.rate(), encoder.channel_layout().bits(),
        );
        // The encoder reads pts in 1/rate, but the graph passes the stream's own
        // time base through unless a filter resamples: an MKV (1/1000) or AVI
        // source had its audio squeezed into a fraction of a second.
        let settb = format!("asettb=1/{}", encoder.rate());
        let mut stages = vec![core_af, aformat, settb];
        let frame_size = encoder.frame_size();
        if frame_size > 0 {
            stages.push(format!("asetnsamples=n={frame_size}:p=0"));
        }
        let graph = Self::build_graph(&decoder, stream.time_base(), &stages.join(","))?;

        Ok(Self {
            decoder,
            graph,
            encoder,
            ost_index: ost.index(),
            ist_time_base: stream.time_base(),
            ost_time_base: stream.time_base(), // corrected after write_header()
            in_t_pts: to_pts(in_t, stream.time_base()),
            mf_pts: None,
            is_mf_mp3: enc_name == "mp3_mf",
        })
    }

    /// The output format/channel-layout/rate the encoder needs is applied
    /// as an explicit trailing `aformat=...` filter stage in `spec` (text,
    /// parsed the same way as `atempo`/`asetrate`/`anull`) rather than via
    /// `AVFilterContext`'s struct-based `av_buffersink_set_*` setters
    /// (`out.set_sample_format`/`set_channel_layout`/`set_sample_rate`):
    /// against this FFmpeg 9.0.1 build, `ffmpeg-next` 9.0.0's
    /// `set_channel_layout` hits a broken/mismatched `channel_layouts`
    /// AVOption ("Tried to set option 'channel_layouts' of type (null)
    /// from value of type <channel_layout>, this is not supported") that
    /// segfaults once real filtering (e.g. `atempo`) is in the chain —
    /// almost certainly a version mismatch between the crate's assumed
    /// libavfilter option shape and FFmpeg 9's newer `AVChannelLayout`-
    /// based one. The text `aformat` filter goes through the same
    /// string-graph parser as everything else here and sidesteps it
    /// entirely.
    fn build_graph(decoder: &ff::decoder::Audio, tb: Rational, spec: &str) -> Result<ff::filter::Graph> {
        let mut graph = ff::filter::Graph::new();
        // The `abuffer` source's declared time_base must match what the
        // frames pushed into it actually carry as `pts` — that's the
        // STREAM's time_base (what `drain_decoder`'s `frame.set_pts`
        // rebasing uses via `in_t_pts`), not `decoder.time_base()` (the
        // codec-internal one, conventionally 1/sample_rate). These
        // coincide for MP4 sources (masking this for a while) but not for
        // WebM (a different container-level time_base, e.g. 1/1000) —
        // mismatched here, libopus logged nonstop "Queue input is
        // backward in time" because the mis-scaled pts looked
        // non-monotonic to it.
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

    fn encode(&mut self, f: &frame::Audio, octx: &mut format::context::Output, on_progress: &mut dyn FnMut(f32), cut_dur: f64) -> Result<()> {
        if self.is_mf_mp3 && self.mf_pts.is_none() {
            self.mf_pts = f.pts().map(|p| p - MF_MP3_DELAY);
            debug!("export: numbering MP3 packets from {:?}", self.mf_pts);
        }
        self.encoder.send_frame(f)?;
        drain_audio_packets(&mut self.encoder, &mut self.mf_pts, self.ost_index, self.ost_time_base, octx, on_progress, cut_dur)
    }

    fn push_frame(&mut self, f: &frame::Audio, octx: &mut format::context::Output, on_progress: &mut dyn FnMut(f32), cut_dur: f64) -> Result<()> {
        self.graph.get("in").ok_or_else(|| anyhow!("filter graph missing 'in'"))?.source().add(f)?;
        let mut filtered = frame::Audio::empty();
        while self.graph.get("out").unwrap().sink().frame(&mut filtered).is_ok() {
            self.encode(&filtered, octx, on_progress, cut_dur)?;
        }
        Ok(())
    }

    fn drain_decoder(&mut self, octx: &mut format::context::Output, in_t: f64, out_t: f64, on_progress: &mut dyn FnMut(f32), cut_dur: f64) -> Result<bool> {
        let mut frame = frame::Audio::empty();
        let mut done = false;
        while self.decoder.receive_frame(&mut frame).is_ok() {
            let Some(pts) = frame.pts() else { continue };
            let t = ts_secs(pts, self.ist_time_base);
            if t > out_t + TAIL_SLACK_SECS { done = true; continue; }
            if t > out_t { continue; }
            if t < in_t - HEAD_EPS_SECS { continue; }
            frame.set_pts(Some(pts - self.in_t_pts));
            self.push_frame(&frame, octx, on_progress, cut_dur)?;
        }
        Ok(done)
    }

    fn flush(&mut self, octx: &mut format::context::Output, in_t: f64, out_t: f64, on_progress: &mut dyn FnMut(f32), cut_dur: f64) -> Result<()> {
        self.decoder.send_eof()?;
        self.drain_decoder(octx, in_t, out_t, on_progress, cut_dur)?;
        self.graph.get("in").ok_or_else(|| anyhow!("filter graph missing 'in'"))?.source().flush()?;
        let mut filtered = frame::Audio::empty();
        while self.graph.get("out").unwrap().sink().frame(&mut filtered).is_ok() {
            self.encode(&filtered, octx, on_progress, cut_dur)?;
        }
        self.encoder.send_eof()?;
        drain_audio_packets(&mut self.encoder, &mut self.mf_pts, self.ost_index, self.ost_time_base, octx, on_progress, cut_dur)
    }
}

/// `rescale_ts`'s source time_base must be the *encoder's own* configured
/// time_base — what `receive_packet()` actually hands back packet
/// timestamps in — not the input stream's. `AudioPipe::new` sets the
/// encoder's time_base to `(1, sample_rate)`, which is *not* generally the
/// same as the input stream's own time_base (MP4 conventionally uses
/// `1/sample_rate` too, coincidentally masking this; WebM/Matroska
/// commonly uses `1/1000` instead) — using the wrong one here silently
/// mis-scaled every audio packet's pts by the ratio between the two
/// (reproduced: a 2s cut from a WebM/Opus source came out with a container
/// duration of ~96s, `sample_rate/1000`'s ratio almost exactly).
fn drain_audio_packets(
    encoder: &mut ff::encoder::Audio, mf_pts: &mut Option<i64>, ost_index: usize, ost_tb: Rational,
    octx: &mut format::context::Output, on_progress: &mut dyn FnMut(f32), cut_dur: f64,
) -> Result<()> {
    let mut pkt = Packet::empty();
    while encoder.receive_packet(&mut pkt).is_ok() {
        pkt.set_stream(ost_index);
        if let Some(next) = mf_pts {
            pkt.set_pts(Some(*next));
            pkt.set_dts(Some(*next));
            pkt.set_duration(MP3_FRAME);
            *next += MP3_FRAME;
        }
        pkt.rescale_ts(encoder.time_base(), ost_tb);
        let t = ts_secs(pkt.pts().unwrap_or(0), ost_tb);
        on_progress((t / cut_dur).clamp(0.0, 1.0) as f32);
        pkt.write_interleaved(octx)?;
    }
    Ok(())
}

/// Trims `src_path`'s `[in_t, out_t)` range (seconds) into `out_path` (whose
/// extension should be `formats::resolve()`'s) with the codecs picked in
/// `opts`: NVENC when available for H.264/HEVC/AV1, else the matching CPU
/// encoder (see `video_enc_spec`). `crop` applies to video, `speed` /
/// `keep_pitch` to both streams. Audio is always re-encoded.
/// Calls `on_progress` with a 0.0-1.0 fraction as the output is written.
#[allow(clippy::too_many_arguments)]
pub fn cut_video(
    src_path: &str, out_path: &str, in_t: f64, out_t: f64, crop: Option<CropRect>,
    speed: f64, keep_pitch: bool, opts: ExportOpts,
    cancel: &std::sync::atomic::AtomicBool, on_progress: impl FnMut(f32),
) -> Result<()> {
    cut(src_path, out_path, in_t, out_t, crop, speed, keep_pitch, opts, false, cancel, on_progress)
}

/// Audio-only export of the same range (20c); `out_path`'s extension should be
/// `ACodec::audio_ext()`.
#[allow(clippy::too_many_arguments)]
pub fn cut_audio(
    src_path: &str, out_path: &str, in_t: f64, out_t: f64,
    speed: f64, keep_pitch: bool, opts: ExportOpts,
    cancel: &std::sync::atomic::AtomicBool, on_progress: impl FnMut(f32),
) -> Result<()> {
    cut(src_path, out_path, in_t, out_t, None, speed, keep_pitch, opts, true, cancel, on_progress)
}

#[allow(clippy::too_many_arguments)]
fn cut(
    src_path: &str,
    out_path: &str,
    in_t: f64,
    out_t: f64,
    crop: Option<CropRect>,
    speed: f64,
    keep_pitch: bool,
    opts: ExportOpts,
    audio_only: bool,
    cancel: &std::sync::atomic::AtomicBool,
    mut on_progress: impl FnMut(f32),
) -> Result<()> {
    ff::init()?;

    let mut ictx = format::input(&src_path)?;
    let use_nvenc = !audio_only && crate::probe::nvenc_available();

    let src_video = ictx.streams().best(media::Type::Video).map(|s| (s.index(), s.parameters().id()));
    let v_index = src_video.map(|(i, _)| i).filter(|_| !audio_only);
    let mut out = formats::resolve_logged(opts.vcodec, opts.container, opts.acodec, src_path,
        src_video.map_or(codec::Id::H264, |(_, id)| id));
    if audio_only { (out.audio, out.movflags) = (opts.acodec, None); }
    let a_index = ictx.streams().best(media::Type::Audio).map(|s| s.index());

    if audio_only && a_index.is_none() { bail!("this file has no audio"); }

    // IN/OUT are zero-based (`Player`'s timeline); libav pts carry the
    // container's start offset. Shift into libav's absolute timeline so
    // the seek, `in_t_pts` rebasing and trim checks below all agree.
    let offset = crate::probe::start_offset(&ictx);
    let (in_t, out_t) = (in_t + offset, out_t + offset);
    if offset != 0.0 { debug!("export: start offset {offset:.6}s -> [{in_t:.3}, {out_t:.3}]"); }

    // Output + pipes are built before any data is written, so a failed
    // NVENC open (no NVIDIA GPU/driver, unsupported pixel format such as
    // 10-bit HEVC on a "main" profile) can be retried on the CPU encoder by
    // simply rebuilding them (19c). `format::output` truncates the file again.
    let build = |nvenc: bool| -> Result<(format::context::Output, Option<VideoPipe>, Option<AudioPipe>)> {
        let mut octx = format::output(&out_path)?;
        let global_header = octx.format().flags().contains(format::Flags::GLOBAL_HEADER);
        let video = match v_index {
            Some(idx) => {
                let stream = ictx.stream(idx).ok_or_else(|| anyhow!("video stream {idx} vanished"))?;
                Some(VideoPipe::new(&stream, &mut octx, nvenc, crop, speed, opts, &out, global_header, in_t)?)
            }
            None => None,
        };
        let audio = match a_index {
            Some(idx) => {
                let stream = ictx.stream(idx).ok_or_else(|| anyhow!("audio stream {idx} vanished"))?;
                Some(AudioPipe::new(&stream, &mut octx, global_header, in_t, out.audio, opts.audio_kbps, speed, keep_pitch)?)
            }
            None => None,
        };
        Ok((octx, video, audio))
    };
    debug!("export: building output (nvenc={use_nvenc})");
    let (mut octx, mut video, mut audio) = match build(use_nvenc) {
        Ok(t) => t,
        Err(e) if use_nvenc && v_index.is_some() => {
            log::warn!("export: NVENC setup failed ({e:#}), retrying with the CPU encoder");
            build(false).map_err(|e2| { log::error!("export: CPU encoder setup failed too: {e2:#}"); e2 })?
        }
        Err(e) => { log::error!("export: output setup failed: {e:#}"); return Err(e); }
    };

    if video.is_none() && audio.is_none() {
        bail!("no video or audio stream found in: {src_path}");
    }

    octx.set_metadata(ictx.metadata().to_owned());
    match out.movflags {
        Some(f) => { let mut d = Dictionary::new(); d.set("movflags", f); octx.write_header_with(d)?; }
        None => { octx.write_header()?; }
    }
    if let Some(v) = &mut video {
        v.ost_time_base = octx.stream(v.ost_index).ok_or_else(|| anyhow!("output video stream missing"))?.time_base();
    }
    if let Some(a) = &mut audio {
        a.ost_time_base = octx.stream(a.ost_index).ok_or_else(|| anyhow!("output audio stream missing"))?.time_base();
    }

    // Seek to the nearest keyframe at/before in_t; per-frame trimming
    // below (drain_decoder's `t < in_t` check) discards the remainder for
    // an exact ("accurate seek") start, same as ffmpeg CLI's default for
    // `-ss` given as an input option.
    let seek_ts = (in_t.max(0.0) * AV_TIME_BASE as f64).round() as i64;
    ictx.seek(seek_ts, ..seek_ts)?;

    // setpts (applied to both streams below when speed != 1) stretches or
    // compresses the *output* timeline relative to the source segment —
    // divide so the progress fraction still reaches 1.0 once encoding
    // actually finishes, rather than stalling short (speed > 1) or
    // finishing early (speed < 1).
    let cut_dur = ((out_t - in_t).max(0.001) / speed.max(0.01)).max(0.001);
    let mut v_done = video.is_none();
    let mut a_done = audio.is_none();

    for (stream, packet) in ictx.packets() {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            log::info!("cut cancelled by user");
            bail!("cancelled");
        }
        let idx = stream.index();
        if Some(idx) == v_index && !v_done {
            let v = video.as_mut().unwrap();
            v.decoder.send_packet(&packet)?;
            v_done = v.drain_decoder(&mut octx, in_t, out_t, &mut on_progress, cut_dur)?;
        } else if Some(idx) == a_index && !a_done {
            let a = audio.as_mut().unwrap();
            a.decoder.send_packet(&packet)?;
            a_done = a.drain_decoder(&mut octx, in_t, out_t, &mut on_progress, cut_dur)?;
        }
        if v_done && a_done { break; }
    }

    if let Some(v) = &mut video {
        v.flush(&mut octx, in_t, out_t, &mut on_progress, cut_dur)?;
    }
    if let Some(a) = &mut audio {
        a.flush(&mut octx, in_t, out_t, &mut on_progress, cut_dur)?;
    }

    octx.write_trailer()?;
    on_progress(1.0);
    Ok(())
}
