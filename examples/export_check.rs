//! Release smoke test: real video cuts (plain, cropped, 2x speed, cancelled)
//! and a GIF export through the same code paths the app uses.
//! Usage: cargo run --release --example export_check -- sample.mp4
#[path = "../src/export.rs"] #[allow(dead_code)] mod export;
#[path = "../src/formats.rs"] #[allow(dead_code)] mod formats;
#[path = "../src/gif.rs"] #[allow(dead_code)] mod gif;
#[path = "../src/crop.rs"] #[allow(dead_code)] mod crop;
#[path = "../src/probe.rs"] #[allow(dead_code)] mod probe;
#[path = "../src/util.rs"] #[allow(dead_code)] mod util;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn main() {
    let path = std::env::args().nth(1).expect("usage: export_check <video>");
    let info = probe::probe_video(&path).expect("probe");
    let tmp = std::env::temp_dir();
    let out = |n: &str| tmp.join(n).to_string_lossy().into_owned();
    let crop = crop::CropRect { x: 200.0, y: 100.0, w: 1280.0, h: 720.0 };
    let cases: [(&str, Option<crop::CropRect>, f64); 3] =
        [("plain", None, 1.0), ("crop", Some(crop), 1.0), ("speed2x", None, 2.0)];
    for (name, c, speed) in cases {
        let o = out(&format!("cutv_check_{name}.mp4"));
        let t0 = Instant::now();
        let r = export::cut_video(&path, &o, 30.0, 40.0, c, speed, true,
            export::ExportOpts::default(), &AtomicBool::new(false), |_| {});
        println!("cut {name}: {:?} in {:?} -> {o}", r.map_err(|e| format!("{e:#}")), t0.elapsed());
    }
    // Cancel after ~0.5 s: must return an error and not hang.
    let cancel = Arc::new(AtomicBool::new(false));
    let c2 = cancel.clone();
    std::thread::spawn(move || { std::thread::sleep(Duration::from_millis(500)); c2.store(true, Ordering::Relaxed); });
    let o = out("cutv_check_cancel.mp4");
    let r = export::cut_video(&path, &o, 0.0, 200.0, None, 1.0, true, export::ExportOpts::default(), &cancel, |_| {});
    println!("cut cancel: ok={} ({})", r.is_ok(), r.err().map(|e| format!("{e:#}")).unwrap_or_default());

    let g = out("cutv_check.gif");
    let res = Arc::new(Mutex::new(None));
    gif::spawn_gif_export(path.clone(), 30.0, 34.0, info.width, info.height, None, 1.0, gif::GifOpts::default(),
        g.clone(), Arc::new(Mutex::new(0.0)), res.clone(), Arc::new(|| {}), Arc::new(AtomicBool::new(false)));
    while res.lock().unwrap().is_none() { std::thread::sleep(Duration::from_millis(50)); }
    println!("gif: {} bytes -> {g}", std::fs::metadata(&g).map(|m| m.len()).unwrap_or(0));
}
