//! Calibrates gif::GifOpts::estimate_bytes against real gifski exports (17d).
//! Usage: cargo run --release --example gif_calib -- sample.mp4 [start_s] [len_s]
#[path = "../src/gif.rs"] #[allow(dead_code)] mod gif;
#[path = "../src/crop.rs"] #[allow(dead_code)] mod crop;
#[path = "../src/probe.rs"] #[allow(dead_code)] mod probe;
#[path = "../src/util.rs"] #[allow(dead_code)] mod util;

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let path = a[1].clone();
    let start: f64 = a.get(2).and_then(|s| s.parse().ok()).unwrap_or(60.0);
    let len: f64 = a.get(3).and_then(|s| s.parse().ok()).unwrap_or(4.0);
    let info = probe::probe_video(&path).expect("probe");
    let cases = [
        gif::GifOpts::default(),
        gif::GifOpts { width: Some(480), fps: 15.0, quality: 70, ..Default::default() },
        gif::GifOpts { width: Some(480), fps: 15.0, quality: 30, ..Default::default() },
        gif::GifOpts { width: Some(800), fps: 20.0, quality: 90, fast: true, ..Default::default() },
    ];
    for (i, o) in cases.iter().enumerate() {
        let out = std::env::temp_dir().join(format!("cutv_gifcal_{i}.gif")).to_string_lossy().into_owned();
        let res = Arc::new(Mutex::new(None));
        let t0 = Instant::now();
        gif::spawn_gif_export(path.clone(), start, start + len, info.width, info.height, None, 1.0, *o,
            out.clone(), Arc::new(Mutex::new(0.0)), res.clone(), Arc::new(|| {}), Arc::new(AtomicBool::new(false)));
        while res.lock().unwrap().is_none() { std::thread::sleep(Duration::from_millis(50)); }
        let real = std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0) as f64;
        let est = o.estimate_bytes(info.width, info.height, len);
        let (w, h) = o.dims(info.width, info.height);
        let bpp = real / (w as f64 * h as f64 * (len * o.fps).round());
        println!("{o:?}: {w}x{h} real={:.0}KB est={:.0}KB ratio={:.2} bpp={bpp:.4} in {:?}",
            real / 1024.0, est / 1024.0, est / real.max(1.0), t0.elapsed());
        let _ = std::fs::remove_file(&out);
    }
}
