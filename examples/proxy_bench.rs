//! Headless perf bench for the scrub proxy build (src/proxy.rs) and the
//! timeline thumbnail strip (src/thumbs.rs), Phase 17e/17f.
//! Usage:
//!   cargo run --release --example proxy_bench -- sample.mp4 [--cpu] [--no-proxy] [--no-thumbs]
//! Writes the proxy to the temp dir as cutv_bench_proxy.mp4 (not the cache name).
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
        let out = std::env::temp_dir().join("cutv_bench_proxy.mp4");
        let _ = std::fs::remove_file(&out);
        match proxy::build_proxy_blocking(&path, &out, !has("--cpu")) {
            Ok(tm) => println!("proxy: {tm:#?}\n  -> {out:?} {} bytes, {:.0} fps",
                std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0),
                tm.frames as f64 / tm.total.as_secs_f64()),
            Err(e) => println!("proxy: FAILED {e}"),
        }
    }
}
