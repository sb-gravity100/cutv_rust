//! Headless sanity check + perf bench for src/player.rs.
//! Usage:
//!   cargo run --release --example player_check -- sample.mp4          (sanity)
//!   cargo run --release --example player_check -- sample.mp4 --bench  (Phase 17 perf numbers)
//!   ... -- sample.mp4 --proxy [--bench]  (build/reuse the scrub proxy first, then run on it)
//! The bench measures: paused seek-to-frame latency, a simulated timeline
//! drag (one seek per 16 ms UI tick, gated on is_seeking like app.rs),
//! gated +1 frame steps, and frames presented per second at 1x/2x/4x/8x.
#[path = "../src/player.rs"] #[allow(dead_code)] mod player;
#[path = "../src/proxy.rs"] #[allow(dead_code)] mod proxy;
#[path = "../src/probe.rs"] #[allow(dead_code)] mod probe;
#[path = "../src/util.rs"] #[allow(dead_code)] mod util;

use std::time::{Duration, Instant};

fn wait_frame(p: &mut player::Player, label: &str) -> Option<Duration> {
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(5) {
        if let Some(f) = p.poll() {
            if !p.is_seeking() {
                if !label.is_empty() {
                    println!("{label}: frame {}x{} bytes={} pos={:.4} in {:?}", f.w, f.h, f.bgra.len(), p.position, t0.elapsed());
                }
                return Some(t0.elapsed());
            }
        }
        std::thread::sleep(Duration::from_micros(500));
    }
    println!("{label}: NO FRAME (seeking={})", p.is_seeking());
    None
}

fn stats(name: &str, mut v: Vec<f64>) {
    if v.is_empty() { println!("{name}: no samples"); return; }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let mean = v.iter().sum::<f64>() / v.len() as f64;
    println!("{name}: n={} mean={mean:.1}ms p50={:.1}ms p90={:.1}ms max={:.1}ms",
        v.len(), v[v.len() / 2], v[v.len() * 9 / 10], v[v.len() - 1]);
}

fn bench(p: &mut player::Player, dur: f64, fps: f64) {
    // Deterministic pseudo-random seek targets.
    let mut x: u64 = 0x2545F4914F6CDD1D;
    let mut rnd = || { x ^= x << 13; x ^= x >> 7; x ^= x << 17; (x % 10_000) as f64 / 10_000.0 };
    let mut v = Vec::new();
    for _ in 0..40 {
        p.seek(rnd() * dur * 0.95);
        if let Some(d) = wait_frame(p, "") { v.push(d.as_secs_f64() * 1000.0); }
    }
    stats("random paused seek", v);

    // Simulated drag: pointer moves 0.25 s of media per 16 ms tick (a moderate
    // drag), seek issued only when the previous one landed.
    let start = dur * 0.3;
    p.seek(start); wait_frame(p, "");
    let mut landed = 0; let mut issued = 0; let mut lat = Vec::new();
    let mut issued_at = Instant::now();
    let t0 = Instant::now();
    let mut tick = 0;
    while t0.elapsed() < Duration::from_secs(3) {
        let target = start + tick as f64 * 0.25;
        tick += 1;
        if p.poll().is_some() && !p.is_seeking() {
            landed += 1; lat.push(issued_at.elapsed().as_secs_f64() * 1000.0);
        }
        if !p.is_seeking() { p.seek(target); issued += 1; issued_at = Instant::now(); }
        std::thread::sleep(Duration::from_millis(16));
    }
    println!("drag 3s: ticks={tick} seeks issued={issued} landed={landed} ({:.1}/s)", landed as f64 / 3.0);
    stats("drag seek latency (16ms tick granularity)", lat);

    // Held frame step (+1), gated.
    p.seek(dur * 0.5); wait_frame(p, "");
    let mut v = Vec::new();
    for _ in 0..30 {
        p.step_frames(1);
        if let Some(d) = wait_frame(p, "") { v.push(d.as_secs_f64() * 1000.0); }
    }
    stats("step +1", v);

    for speed in [1.0, 2.0, 4.0, 8.0] {
        p.pause();
        p.set_speed(speed);
        p.seek(dur * 0.2); wait_frame(p, "");
        let s = p.position;
        p.play();
        let t0 = Instant::now();
        let mut frames = 0;
        while t0.elapsed() < Duration::from_secs(3) {
            if p.poll().is_some() { frames += 1; }
            std::thread::sleep(Duration::from_millis(4));
        }
        let adv = p.position - s;
        println!("play {speed}x 3s: presented {:.1} fps, media advance {adv:.2}s (expected {:.2}), source frames covered {:.0}/s",
            frames as f64 / 3.0, 3.0 * speed, adv * fps / 3.0);
        p.pause();
    }
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let mut path = std::env::args().nth(1).expect("path");
    if std::env::args().any(|a| a == "--proxy") {
        let t0 = Instant::now();
        let h = proxy::spawn_proxy(path.clone(), std::sync::Arc::new(|| {}));
        loop {
            if let Some(p) = h.lock().unwrap().take() { path = p.to_string_lossy().into_owned(); break; }
            if t0.elapsed() > Duration::from_secs(600) { panic!("proxy timeout"); }
            std::thread::sleep(Duration::from_millis(100));
        }
        println!("proxy: {path} ready in {:?}", t0.elapsed());
    }
    let bench_mode = std::env::args().any(|a| a == "--bench");
    let info = probe::probe_video(&path).expect("probe");
    println!("probe: {}x{} dur={:.3} fps={:.3}", info.width, info.height, info.duration, info.fps);
    let mut p = player::Player::new(&path, info.duration, info.fps);
    wait_frame(&mut p, "preroll");
    p.set_mute(true);
    if bench_mode {
        bench(&mut p, info.duration, info.fps);
        return;
    }
    for t in [1.0, 2.5, 0.0, info.duration * 0.5] {
        p.seek(t);
        wait_frame(&mut p, &format!("seek {t:.3}"));
    }
    for n in [1, 1, -1, 5] {
        p.step_frames(n);
        wait_frame(&mut p, &format!("step {n:+}"));
    }
    // burst of seeks: only the last must land
    for i in 0..20 { p.seek(1.0 + i as f64 * 0.1); }
    wait_frame(&mut p, "burst -> 2.9");
    let start = p.position;
    p.play();
    let t0 = Instant::now();
    let mut frames = 0;
    while t0.elapsed() < Duration::from_secs(2) {
        if p.poll().is_some() { frames += 1; }
        std::thread::sleep(Duration::from_millis(4));
    }
    println!("play 2s wall: frames={frames} position {start:.3} -> {:.3} (advance {:.3})", p.position, p.position - start);
    p.set_speed(2.0);
    let s2 = p.position; let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(1) { p.poll(); std::thread::sleep(Duration::from_millis(4)); }
    println!("speed 2x 1s wall: position {s2:.3} -> {:.3}", p.position);
    p.pause();
}
