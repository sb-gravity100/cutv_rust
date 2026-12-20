//! Headless bench for the 18a filmstrip cache (src/filmstrip.rs).
//! Usage: cargo run --release --example filmstrip_bench -- sample.mp4 [proxy.mp4]
//! Prints: time to the first cached frame, source-pass fill time and memory,
//! refine-pass time from the proxy (if given), and the drag latency (time
//! from a pointer position to a frame being available = `nearest()` lookup
//! + the BGRA copy app.rs does before wrapping it as a RenderImage).
#[path = "../src/filmstrip.rs"] #[allow(dead_code)] mod filmstrip;
#[path = "../src/proxy.rs"] #[allow(dead_code)] mod proxy;
#[path = "../src/util.rs"] #[allow(dead_code)] mod util;

use std::sync::Arc;
use std::time::{Duration, Instant};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let path = args.get(1).expect("path").clone();
    let proxy = args.get(2).cloned();
    ffmpeg_next::init().unwrap();
    let ictx = ffmpeg_next::format::input(&path).unwrap();
    let dur = ictx.duration() as f64 / 1e6;
    let st = ictx.streams().best(ffmpeg_next::media::Type::Video).unwrap();
    let fps = f64::from(st.avg_frame_rate());
    let p = st.parameters();
    let (w, h) = unsafe { ((*p.as_ptr()).width as u32, (*p.as_ptr()).height as u32) };
    println!("{path}: {dur:.2}s {w}x{h} {fps:.2}fps");

    let t0 = Instant::now();
    let fs = filmstrip::Filmstrip::spawn(path.clone(), dur, w, h, fps, 256 << 20, Arc::new(|| {}));
    let mut first = None;
    let mut last = (0, Instant::now());
    loop {
        let (f, n, bytes, _) = fs.stats();
        if f > 0 && first.is_none() { first = Some(t0.elapsed()); }
        if f != last.0 { last = (f, Instant::now()); }
        if last.1.elapsed() > Duration::from_millis(1500) || f == n {
            println!("source pass: {f}/{n} slots every {:.3}s in {:?} (first after {:?}), {:.1} MB",
                fs.spacing(), last.1 - t0, first.unwrap_or_default(), bytes as f64 / 1048576.0);
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    if let Some(px) = proxy {
        let t1 = Instant::now();
        // A single proxy file = one segment covering everything.
        fs.set_proxy(std::sync::Arc::new(std::sync::Mutex::new(proxy::ProxyState {
            segs: vec![proxy::ProxySeg { start: 0.0, end: f64::INFINITY, path: px.into() }], done: true, failed: false,
        })));
        let mut last = (0, Instant::now());
        loop {
            let (f, n, bytes, r) = fs.stats();
            if r != last.0 { last = (r, Instant::now()); }
            if last.1.elapsed() > Duration::from_millis(1500) || r == n {
                println!("refine pass: {r}/{n} from proxy in {:?}, {f} filled, {:.1} MB", last.1 - t1, bytes as f64 / 1048576.0);
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    // Simulated drag: 2000 pointer positions across the clip.
    let mut worst = Duration::ZERO;
    let mut err = 0f64;
    let t2 = Instant::now();
    for k in 0..2000 {
        let t = dur * k as f64 / 2000.0;
        let a = Instant::now();
        if let Some((_, f)) = fs.nearest(t) {
            let copy = f.bgra.clone();
            std::hint::black_box(copy);
            err = err.max((f.t - t).abs());
        }
        worst = worst.max(a.elapsed());
    }
    println!("drag: 2000 positions in {:?} (avg {:?}, worst {:?}), max |frame t - pointer t| = {err:.3}s",
        t2.elapsed(), t2.elapsed() / 2000, worst);
}
