// Crop tool: a resizable/movable rectangle drawn over the video frame
// (the frame is a GPUI `RenderImage` painted in a canvas, so the overlay is
// just more quads painted on top — no native overlay window). Stored in
// SOURCE-pixel coordinates (not canvas/screen coordinates) since that's
// what ffmpeg's `crop=...` filter and the canvas<->source mapping need, and
// it stays correct across window resizes. Geometry here is plain f32
// (`Rf`/`Pt`) so this module doesn't depend on the UI framework except for
// the cursor/paint helpers at the bottom.

use gpui::{App, Bounds, CursorStyle, Hsla, Pixels, Window, fill, outline, point, px, size, BorderStyle};

/// Plain f32 point (screen/window pixels).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pt { pub x: f32, pub y: f32 }

/// Plain f32 rectangle (screen/window pixels).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rf { pub x: f32, pub y: f32, pub w: f32, pub h: f32 }

impl Rf {
    pub fn left(&self) -> f32 { self.x }
    pub fn right(&self) -> f32 { self.x + self.w }
    pub fn top(&self) -> f32 { self.y }
    pub fn bottom(&self) -> f32 { self.y + self.h }
    pub fn cx(&self) -> f32 { self.x + self.w / 2.0 }
    pub fn cy(&self) -> f32 { self.y + self.h / 2.0 }
    pub fn contains(&self, p: Pt) -> bool {
        p.x >= self.left() && p.x <= self.right() && p.y >= self.top() && p.y <= self.bottom()
    }
    pub fn from_bounds(b: Bounds<Pixels>) -> Self {
        Rf { x: b.origin.x.as_f32(), y: b.origin.y.as_f32(), w: b.size.width.as_f32(), h: b.size.height.as_f32() }
    }
    pub fn to_bounds(self) -> Bounds<Pixels> {
        Bounds::new(point(px(self.x), px(self.y)), size(px(self.w), px(self.h)))
    }
}

/// Crop region in source-pixel coordinates.
#[derive(Clone, Copy, Debug)]
pub struct CropRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Smallest a crop rect is allowed to shrink to, in source pixels — purely
/// to keep it from collapsing to zero/negative size while dragging a handle.
const MIN_SIZE: f32 = 16.0;

impl CropRect {
    /// A sensible starting rect when the user first turns crop mode on:
    /// centered, 80% of the frame in each dimension.
    pub fn default_for(src_w: u32, src_h: u32) -> Self {
        let (sw, sh) = (src_w as f32, src_h as f32);
        let w = sw * 0.8;
        let h = sh * 0.8;
        CropRect { x: (sw - w) / 2.0, y: (sh - h) / 2.0, w, h }
    }

    pub fn clamp_to(&mut self, src_w: f32, src_h: f32) {
        self.w = self.w.clamp(MIN_SIZE, src_w);
        self.h = self.h.clamp(MIN_SIZE, src_h);
        self.x = self.x.clamp(0.0, src_w - self.w);
        self.y = self.y.clamp(0.0, src_h - self.h);
    }

    /// Largest centered rect of aspect `ratio` (w/h) that fits in 90% of
    /// the frame (Phase 16g presets).
    pub fn with_aspect(src_w: u32, src_h: u32, ratio: f32) -> Self {
        let (sw, sh) = (src_w as f32 * 0.9, src_h as f32 * 0.9);
        let (w, h) = if sw / sh > ratio { (sh * ratio, sh) } else { (sw, sw / ratio) };
        CropRect { x: (src_w as f32 - w) / 2.0, y: (src_h as f32 - h) / 2.0, w, h }
    }

    /// ffmpeg `-vf crop=w:h:x:y` value.
    pub fn to_vf(self) -> String {
        format!(
            "crop={}:{}:{}:{}",
            self.w.round() as i32, self.h.round() as i32,
            self.x.round() as i32, self.y.round() as i32,
        )
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Handle {
    Move,
    N, S, E, W,
    Ne, Nw, Se, Sw,
}

/// Maps a source-pixel crop rect onto the on-screen rect the video frame
/// is currently drawn into (`canvas`, the letterboxed display rect).
pub fn to_canvas(canvas: Rf, src_w: u32, src_h: u32, r: CropRect) -> Rf {
    let sx = canvas.w / src_w as f32;
    let sy = canvas.h / src_h as f32;
    Rf { x: canvas.x + r.x * sx, y: canvas.y + r.y * sy, w: r.w * sx, h: r.h * sy }
}

/// Converts a pointer delta in canvas/screen space into source pixels.
pub fn canvas_to_source_delta(canvas: Rf, src_w: u32, src_h: u32, d: Pt) -> Pt {
    Pt { x: d.x / canvas.w * src_w as f32, y: d.y / canvas.h * src_h as f32 }
}

/// Which handle (if any) `p` (in canvas/screen space) is close enough to
/// interact with, given the crop rect's current canvas-space bounds.
/// Corners win over edges win over the body (so a corner is grabbable even
/// though it's technically also "near" two edges).
pub fn hit_test(canvas_crop: Rf, p: Pt, handle_r: f32) -> Option<Handle> {
    // On a small crop rect, full-size zones would swallow the whole body;
    // cap at a third of the shorter side so Move stays reachable.
    let handle_r = handle_r.min(canvas_crop.w.min(canvas_crop.h) / 3.0).max(4.0);
    let (l, r, t, b) = (canvas_crop.left(), canvas_crop.right(), canvas_crop.top(), canvas_crop.bottom());
    let near = |a: f32, v: f32| (a - v).abs() <= handle_r;
    let in_x = p.x >= l - handle_r && p.x <= r + handle_r;
    let in_y = p.y >= t - handle_r && p.y <= b + handle_r;

    let (near_l, near_r, near_t, near_b) = (near(p.x, l), near(p.x, r), near(p.y, t), near(p.y, b));
    if near_l && near_t { return Some(Handle::Nw); }
    if near_r && near_t { return Some(Handle::Ne); }
    if near_l && near_b { return Some(Handle::Sw); }
    if near_r && near_b { return Some(Handle::Se); }
    if near_t && in_x   { return Some(Handle::N); }
    if near_b && in_x   { return Some(Handle::S); }
    if near_l && in_y   { return Some(Handle::W); }
    if near_r && in_y   { return Some(Handle::E); }
    if canvas_crop.contains(p) { return Some(Handle::Move); }
    None
}

/// Applies a drag (already converted to source-pixel space) for the given
/// handle, clamping the result to stay within the source frame.
pub fn apply_drag(r: &mut CropRect, handle: Handle, delta: Pt, src_w: f32, src_h: f32) {
    let west  = |r: &mut CropRect, dx: f32| { let nx = (r.x + dx).min(r.x + r.w - MIN_SIZE).max(0.0); r.w += r.x - nx; r.x = nx; };
    let east  = |r: &mut CropRect, dx: f32| { r.w = (r.w + dx).clamp(MIN_SIZE, src_w - r.x); };
    let north = |r: &mut CropRect, dy: f32| { let ny = (r.y + dy).min(r.y + r.h - MIN_SIZE).max(0.0); r.h += r.y - ny; r.y = ny; };
    let south = |r: &mut CropRect, dy: f32| { r.h = (r.h + dy).clamp(MIN_SIZE, src_h - r.y); };

    match handle {
        Handle::Move => {
            r.x = (r.x + delta.x).clamp(0.0, src_w - r.w);
            r.y = (r.y + delta.y).clamp(0.0, src_h - r.h);
        }
        Handle::N => north(r, delta.y),
        Handle::S => south(r, delta.y),
        Handle::E => east(r, delta.x),
        Handle::W => west(r, delta.x),
        Handle::Ne => { north(r, delta.y); east(r, delta.x); }
        Handle::Nw => { north(r, delta.y); west(r, delta.x); }
        Handle::Se => { south(r, delta.y); east(r, delta.x); }
        Handle::Sw => { south(r, delta.y); west(r, delta.x); }
    }
}

pub fn cursor_for(handle: Handle) -> CursorStyle {
    match handle {
        Handle::Move => CursorStyle::ClosedHand,
        Handle::N | Handle::S => CursorStyle::ResizeUpDown,
        Handle::E | Handle::W => CursorStyle::ResizeLeftRight,
        Handle::Ne | Handle::Sw => CursorStyle::ResizeUpRightDownLeft,
        Handle::Nw | Handle::Se => CursorStyle::ResizeUpLeftDownRight,
    }
}

/// Paints the crop overlay (call from a canvas paint callback): dims
/// everything outside the crop rect, then an accent border and a small
/// square at each handle position (white when active/hovered).
pub fn paint(window: &mut Window, _cx: &mut App, canvas: Rf, c: Rf, accent: Hsla, active: Option<Handle>) {
    let dim = gpui::rgba(0x0000008c);
    let band = |x0: f32, y0: f32, x1: f32, y1: f32| Rf { x: x0, y: y0, w: (x1 - x0).max(0.0), h: (y1 - y0).max(0.0) }.to_bounds();
    window.paint_quad(fill(band(canvas.left(), canvas.top(), canvas.right(), c.top()), dim));       // top
    window.paint_quad(fill(band(canvas.left(), c.bottom(), canvas.right(), canvas.bottom()), dim)); // bottom
    window.paint_quad(fill(band(canvas.left(), c.top(), c.left(), c.bottom()), dim));                // left
    window.paint_quad(fill(band(c.right(), c.top(), canvas.right(), c.bottom()), dim));              // right

    let mut border = outline(c.to_bounds(), accent, BorderStyle::Solid);
    border.border_widths = px(1.5).into();
    window.paint_quad(border);

    let hs = 7.0; // handle half-size
    let pts = [
        (Handle::Nw, c.left(), c.top()), (Handle::Ne, c.right(), c.top()),
        (Handle::Sw, c.left(), c.bottom()), (Handle::Se, c.right(), c.bottom()),
        (Handle::N, c.cx(), c.top()), (Handle::S, c.cx(), c.bottom()),
        (Handle::W, c.left(), c.cy()), (Handle::E, c.right(), c.cy()),
    ];
    for (h, x, y) in pts {
        let r = Rf { x: x - hs, y: y - hs, w: hs * 2.0, h: hs * 2.0 }.to_bounds();
        let fill_c: Hsla = if active == Some(h) { gpui::white() } else { accent };
        window.paint_quad(gpui::quad(r, px(2.0), fill_c, px(1.0), gpui::rgba(0x000000c8), BorderStyle::Solid));
    }
}

/// Re-imposes aspect `ratio` (w/h) after a handle drag (Phase 16g: preset
/// ratio or Shift held). The edge/corner opposite the dragged handle stays
/// put; if the result would leave the frame, both sides shrink to fit.
pub fn enforce_aspect(r: &mut CropRect, handle: Handle, ratio: f32, src_w: f32, src_h: f32) {
    if ratio <= 0.0 || handle == Handle::Move { return; }
    let (right, bottom, cx, cy) = (r.x + r.w, r.y + r.h, r.x + r.w / 2.0, r.y + r.h / 2.0);
    match handle {
        Handle::N | Handle::S => { r.w = r.h * ratio; r.x = cx - r.w / 2.0; }
        Handle::E | Handle::W => { r.h = r.w / ratio; r.y = cy - r.h / 2.0; }
        _ => { r.h = r.w / ratio; }
    }
    // Fit inside the frame, preserving the ratio.
    let scale = (src_w / r.w).min(src_h / r.h).min(1.0);
    r.w = (r.w * scale).max(MIN_SIZE);
    r.h = (r.h * scale).max(MIN_SIZE);
    match handle {
        Handle::Nw => { r.x = right - r.w; r.y = bottom - r.h; }
        Handle::Ne => { r.y = bottom - r.h; }
        Handle::Sw => { r.x = right - r.w; }
        Handle::W => { r.x = right - r.w; }
        Handle::N => { r.y = bottom - r.h; }
        _ => {}
    }
    r.x = r.x.clamp(0.0, (src_w - r.w).max(0.0));
    r.y = r.y.clamp(0.0, (src_h - r.h).max(0.0));
}
