//! Measures how close real exports land to the requested custom bitrate.
//! Usage: cargo run --release --example bitrate_check -- <video> [in_s] [out_s] [h264|hevc|av1|vp9]
#[path = "../src/export.rs"] #[allow(dead_code)] mod export;
#[path = "../src/formats.rs"] #[allow(dead_code)] mod formats;
#[path = "../src/crop.rs"] #[allow(dead_code)] mod crop;
#[path = "../src/probe.rs"] #[allow(dead_code)] mod probe;

use ffmpeg_next as ff;
use std::sync::atomic::AtomicBool;

/// Sums the video packets' sizes: (kbps over the clip, seconds).
fn video_kbps(path: &str) -> (f64, f64) {
    let mut i = ff::format::input(&path).expect("open output");
    let idx = i.streams().best(ff::media::Type::Video).expect("video").index();
    let dur = i.duration() as f64 / 1e6;
    let bytes: usize = i.packets().filter(|(s, _)| s.index() == idx).map(|(_, p)| p.size()).sum();
    (bytes as f64 * 8.0 / 1000.0 / dur, dur)
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let path = a.get(1).expect("usage: bitrate_check <video> [in_s] [out_s]");
    let t = |i: usize, d: f64| a.get(i).and_then(|s| s.parse().ok()).unwrap_or(d);
    let (in_t, out_t) = (t(2, 30.0), t(3, 40.0));
    use formats::VCodec as V;
    let vcodec = match a.get(4).map(String::as_str) { Some("hevc") => V::Hevc, Some("av1") => V::Av1, Some("vp9") => V::Vp9, _ => V::H264 };
    for want in [500u64, 2000, 8000, 20000] {
        let out = std::env::temp_dir().join(format!("cutv_br_{}_{want}.mp4", std::process::id())).to_string_lossy().into_owned();
        let opts = export::ExportOpts { bitrate_kbps: Some(want), vcodec, ..Default::default() };
        match export::cut_video(path, &out, in_t, out_t, None, 1.0, true, opts, &AtomicBool::new(false), |_| {}) {
            Ok(()) => {
                let (got, dur) = video_kbps(&out);
                println!("want {want:>6} kbps  got {got:>8.0} kbps  ({:+.0}%)  {dur:.2}s", (got / want as f64 - 1.0) * 100.0);
            }
            Err(e) => println!("want {want:>6} kbps  FAILED {e:#}"),
        }
        let _ = std::fs::remove_file(&out);
    }
}
