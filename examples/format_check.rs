//! Exports short cuts in every codec / container / audio combination the panel
//! offers and re-opens each file to check codecs and duration (Phase 20e).
//! Usage: cargo run --release --example format_check -- <video> [only]
//! KEEP=1 leaves the files in %TEMP%.
//!   `only` = v | c | a | o: video codecs, containers, audio codecs, audio-only.
#[path = "../src/export.rs"] #[allow(dead_code)] mod export;
#[path = "../src/formats.rs"] #[allow(dead_code)] mod formats;
#[path = "../src/crop.rs"] #[allow(dead_code)] mod crop;
#[path = "../src/probe.rs"] #[allow(dead_code)] mod probe;

use export::ExportOpts;
use ffmpeg_next as ff;
use formats::{ACodec, Container, VCodec};
use std::sync::atomic::AtomicBool;

const IN: f64 = 5.0;
const OUT: f64 = 7.0;

/// Start and end (seconds) of the audio packets.
fn audio_span(path: &str) -> Option<(f64, f64)> {
    let mut i = ff::format::input(&path).ok()?;
    let idx = i.streams().best(ff::media::Type::Audio)?.index();
    i.packets().filter(|(s, _)| s.index() == idx).filter_map(|(s, p)| {
        let tb = f64::from(s.time_base());
        Some((p.pts()? as f64 * tb, (p.pts()? + p.duration()) as f64 * tb))
    }).reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
}

/// Decodes the whole output: (codec names, seconds, decoded video frames).
fn inspect(path: &str) -> Result<(String, f64, usize), String> {
    let e = |e: ff::Error| e.to_string();
    let mut i = ff::format::input(&path).map_err(e)?;
    let names: Vec<_> = i.streams().map(|s| format!("{:?}", s.parameters().id())).collect();
    let dur = i.duration() as f64 / 1e6;
    let Some((idx, par)) = i.streams().best(ff::media::Type::Video).map(|s| (s.index(), s.parameters())) else {
        return Ok((names.join("+"), dur, 0));
    };
    let mut dec = ff::codec::context::Context::from_parameters(par).and_then(|c| c.decoder().video()).map_err(e)?;
    let (mut n, mut f) = (0, ff::frame::Video::empty());
    for (s, p) in i.packets() {
        if s.index() != idx { continue; }
        dec.send_packet(&p).map_err(e)?;
        while dec.receive_frame(&mut f).is_ok() { n += 1; }
    }
    let _ = dec.send_eof();
    while dec.receive_frame(&mut f).is_ok() { n += 1; }
    Ok((names.join("+"), dur, n))
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let path = a.get(1).expect("usage: format_check <video> [v|c|a|o]");
    let only = a.get(2).map(String::as_str);
    let _ = ff::init();
    let src = ff::format::input(path).unwrap().streams().best(ff::media::Type::Video).unwrap().parameters().id();
    let mut cases: Vec<(String, ExportOpts, bool)> = Vec::new();
    let d = ExportOpts { height: Some(360), ..Default::default() };
    let mut add = |group: &str, o: ExportOpts, audio: bool| {
        if only.is_none_or(|x| x == group) { cases.push((format!("{:?}/{:?}/{:?}", o.vcodec, o.container, o.acodec), o, audio)); }
    };
    for v in VCodec::ALL { add("v", ExportOpts { vcodec: v, ..d }, false); }
    for c in Container::ALL { add("c", ExportOpts { container: c, vcodec: VCodec::Source, ..d }, false); }
    for x in ACodec::ALL { for c in [Container::Mp4, Container::Mkv] { add("a", ExportOpts { acodec: x, container: c, ..d }, false); } }
    for x in ACodec::ALL { add("o", ExportOpts { acodec: x, ..d }, true); }

    let mut bad = 0;
    for (n, (name, o, audio)) in cases.iter().enumerate() {
        let r = formats::resolve(o.vcodec, o.container, o.acodec, path, src);
        let ext = if *audio { o.acodec.audio_ext().to_string() } else { r.ext.clone() };
        let out = std::env::temp_dir().join(format!("cutv_fmt_{}_{n}.{ext}", std::process::id())).to_string_lossy().into_owned();
        let cancel = AtomicBool::new(false);
        let res = if *audio { export::cut_audio(path, &out, IN, OUT, 1.0, true, *o, &cancel, |_| {}) }
            else { export::cut_video(path, &out, IN, OUT, None, 1.0, true, *o, &cancel, |_| {}) };
        let line = match res.map_err(|e| format!("{e:#}")).and_then(|_| inspect(&out)) {
            Ok((codecs, dur, frames)) => {
                let (a0, a1) = audio_span(&out).unwrap_or((0.0, OUT - IN));
                let ok = (dur - (OUT - IN)).abs() < 0.25 && a0.abs() < 0.1 && (a1 - (OUT - IN)).abs() < 0.25 && (*audio || frames > 10);
                if !ok { bad += 1; }
                format!("{} {codecs} {dur:.2}s {frames} frames, audio {a0:.2}..{a1:.2}s", if ok { "ok  " } else { "BAD " })
            }
            Err(e) => { bad += 1; format!("FAIL {e}") }
        };
        println!("{name:<26} .{ext:<5} {line}{}", if *audio { "  (audio only)" } else { "" });
        if std::env::var_os("KEEP").is_none() { let _ = std::fs::remove_file(&out); }
    }
    println!("{} cases, {bad} bad", cases.len());
    std::process::exit((bad > 0) as i32);
}
