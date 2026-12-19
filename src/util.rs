pub fn fmt_tc(s: f64) -> String {
    let ms = ((s.fract()) * 1000.0).round() as u32;
    let si = s as u64;
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        si / 3600,
        (si % 3600) / 60,
        si % 60,
        ms
    )
}

/// Parses a typed time (Phase 16f): `hh:mm:ss.mmm`, `mm:ss(.f)` or plain
/// seconds. None if malformed or negative.
pub fn parse_tc(s: &str) -> Option<f64> {
    let s = s.trim();
    if s.is_empty() { return None; }
    let mut total = 0.0;
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() > 3 { return None; }
    for (i, p) in parts.iter().enumerate() {
        let v: f64 = p.trim().parse().ok()?;
        if !v.is_finite() || v < 0.0 { return None; }
        // Only the last field may carry a fraction.
        if i + 1 < parts.len() && v.fract() != 0.0 { return None; }
        total = total * 60.0 + v;
    }
    Some(total)
}

/// Formats a playback/export speed multiplier for display, e.g. `1.0 ->
/// "1"`, `1.5 -> "1.5"`, `0.25 -> "0.25"` — no trailing zeros.
pub fn fmt_speed(s: f64) -> String {
    if s.fract() == 0.0 { format!("{}", s as i64) } else { format!("{s}") }
}

/// Callback a background thread (proxy, thumbnails, GIF/cut export,
/// updater) calls when it has new state for the UI, so the UI can redraw.
/// Replaces the old `egui::Context::request_repaint` dependency (Phase 15a).
pub type Waker = std::sync::Arc<dyn Fn() + Send + Sync>;
