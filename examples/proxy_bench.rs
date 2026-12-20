//! Headless perf bench for the scrub proxy build (src/proxy.rs) and the
//! timeline thumbnail strip (src/thumbs.rs), Phase 17e/17f.
//! Usage:
//!   cargo run --release --example proxy_bench -- sample.mp4 [--cpu] [--no-hw] [--no-proxy] [--no-thumbs]
//! --cpu: libx264 instead of NVENC; --no-hw: CPU decode even where NVDEC is wanted.
//! Writes the proxy segments to the temp dir as cutv_bench_proxy_sNNNN.mp4
//! (not the cache name) and deletes them afterwards.
#[path = "../src/proxy.rs"] #[allow(dead_code)] mod proxy;
#[path = "../src/thumbs.rs"] #[allow(dead_code)] mod thumbs;
#[path = "../src/util.rs"] #[allow(dead_code)] mod util;

use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
use std::time::{Duration, Instant};

fn main() {
    let path = std::env::args().nth(1).expect("path");
    let has = |f: &str| std::env::args().any(|a| a == f);

    if !has("--no-thumbs") {
        ffmpeg_next::init().unwrap();
        let dur = ffmpeg_next::format::input(&path).unwrap().duration() as f64 / 1e6;
        let landed = Arc::new(AtomicUsize::new(0));
        let l2 = landed.clone();
        let t0 = Instant::now();
        let first = Arc::new(std::sync::Mutex::new(None::<Duration>));
        let f2 = first.clone();
        let h = thumbs::spawn_thumbs(path.clone(), dur, Arc::new(move || {
            l2.fetch_add(1, Ordering::SeqCst);
            f2.lock().unwrap().get_or_insert(t0.elapsed());
        }));
        loop {
            let n = h.lock().unwrap().len();
            if n >= 24 || t0.elapsed() > Duration::from_secs(60) { break; }
            std::thread::sleep(Duration::from_millis(1));
        }
        println!("thumbs: {} in {:?} (first after {:?})", h.lock().unwrap().len(), t0.elapsed(), first.lock().unwrap());
        // Content sanity: a blank/garbage decode shows up as a flat image.
        for td in h.lock().unwrap().iter() {
            let px = td.bgra.chunks(4).map(|p| p[1] as u32);
            let (mn, mx) = px.fold((255, 0), |(a, b), v| (a.min(v), b.max(v)));
            if mx - mn < 8 { println!("  thumb t={:.1} looks flat (G {mn}..{mx})", td.t); }
        }
    }

    if !has("--no-proxy") {
        let prefix = std::env::temp_dir().join("cutv_bench_proxy");
        let sweep = || for e in std::fs::read_dir(std::env::temp_dir()).unwrap().flatten() {
            if e.file_name().to_string_lossy().starts_with("cutv_bench_proxy_s") { let _ = std::fs::remove_file(e.path()); }
        };
        sweep();
        match proxy::build_proxy_blocking(&path, &prefix, !has("--cpu"), !has("--no-hw")) {
            Ok(tm) => {
                let bytes: u64 = std::fs::read_dir(std::env::temp_dir()).unwrap().flatten()
                    .filter(|e| e.file_name().to_string_lossy().starts_with("cutv_bench_proxy_s"))
                    .map(|e| e.metadata().map(|m| m.len()).unwrap_or(0)).sum();
                println!("proxy: {tm:#?}\n  -> {} segments, {bytes} bytes, {:.0} fps, first segment after {:?}",
                    tm.segments, tm.frames as f64 / tm.total.as_secs_f64(), tm.first_seg);
            }
            Err(e) => println!("proxy: FAILED {e}"),
        }
        sweep();
    }
}
