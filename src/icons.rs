//! Embedded SVG UI icons (Phase 17j). Served to GPUI through `Assets`, so the
//! installer ships no loose files. Drawn with `svg()` and tinted by colour.

use std::borrow::Cow;

use gpui::{px, svg, AssetSource, Hsla, SharedString, Styled, Svg};
use log::{debug, warn};

macro_rules! icons {
    ($($n:literal),* $(,)?) => {
        const ICONS: &[(&str, &[u8])] = &[$(
            (concat!("icons/", $n, ".svg"), include_bytes!(concat!("../assets/icons/", $n, ".svg"))),
        )*];
    };
}

icons!(
    "play", "pause", "step-back", "step-forward", "skip-start", "skip-end", "rewind", "fast-forward",
    "chevron-right", "chevron-down", "panel-left", "panel-right", "volume", "volume-mute",
    "folder-open", "scissors", "loop", "reset", "minus", "plus", "zoom-fit", "zoom-range", "settings",
);

/// GPUI asset source backed by the embedded icon table.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        match ICONS.iter().find(|(p, _)| *p == path) {
            Some((_, b)) => { debug!("asset load: {path}"); Ok(Some(Cow::Borrowed(b))) }
            None => { warn!("asset not found: {path}"); Ok(None) }
        }
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(ICONS.iter().filter(|(p, _)| p.starts_with(path)).map(|(p, _)| SharedString::from(*p)).collect())
    }
}

/// A square icon `size` px wide, tinted `color`.
pub fn icon(name: &str, size: f32, color: impl Into<Hsla>) -> Svg {
    svg().path(SharedString::from(format!("icons/{name}.svg"))).size(px(size)).flex_none().text_color(color.into())
}
