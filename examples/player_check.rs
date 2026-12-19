//! Headless sanity check for src/player.rs (Phase 15b): opens a video,
//! does paused frame-exact seeks / frame steps / a short play, and logs
//! what poll() returns. Usage: cargo run --release --example player_check -- sample.mp4
#[path = "../src/player.rs"] mod player;
#[path = "../src/probe.rs"] #[allow(dead_code)] mod probe;
#[path = "../src/util.rs"] #[allow(dead_code)] mod util;

use std::time::{Duration, Instant};

fn wait_frame(p: &mut player::Player, label: &str) {
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(5) {
        if let Some(f) = p.poll() {
            if !p.is_seeking() {
                println!("{label}: frame {}x{} bytes={} pos={:.4} in {:?}", f.w, f.h, f.bgra.len(), p.position, t0.elapsed());
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    println!("{label}: NO FRAME (seeking={})", p.is_seeking());
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let path = std::env::args().nth(1).expect("path");
    let info = probe::probe_video(&path).expect("probe");
    println!("probe: dur={:.3} fps={:.3}", info.duration, info.fps);
    let mut p = player::Player::new(&path, info.duration, info.fps);
    wait_frame(&mut p, "preroll");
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
