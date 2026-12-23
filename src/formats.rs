//! Export format choices (Phase 20b): video codec, container, audio codec, and
//! `resolve()`, the single place that turns them plus the source's own format
//! into a combination the output container can actually hold. The panel, the
//! output file name and `export.rs` all go through it, so they always agree.

use ffmpeg_next::codec::Id;
use log::debug;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum VCodec { Source, H264, Hevc, Av1, Vp9 }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Container { Source, Mp4, FragMp4, HybridMp4, Mkv }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ACodec { Aac, Opus, Mp3, Flac, Ac3, Pcm }

impl VCodec {
    pub const ALL: [VCodec; 5] = [VCodec::Source, VCodec::H264, VCodec::Hevc, VCodec::Av1, VCodec::Vp9];
    fn id(self) -> Option<Id> {
        match self {
            VCodec::Source => None,
            VCodec::H264 => Some(Id::H264),
            VCodec::Hevc => Some(Id::HEVC),
            VCodec::Av1 => Some(Id::AV1),
            VCodec::Vp9 => Some(Id::VP9),
        }
    }
}

impl Container {
    pub const ALL: [Container; 5] =
        [Container::Source, Container::Mp4, Container::FragMp4, Container::HybridMp4, Container::Mkv];
}

impl ACodec {
    pub const ALL: [ACodec; 6] = [ACodec::Aac, ACodec::Opus, ACodec::Mp3, ACodec::Flac, ACodec::Ac3, ACodec::Pcm];

    pub fn name(self) -> &'static str {
        match self {
            ACodec::Aac => "AAC", ACodec::Opus => "Opus", ACodec::Mp3 => "MP3",
            ACodec::Flac => "FLAC", ACodec::Ac3 => "AC-3", ACodec::Pcm => "PCM",
        }
    }

    pub fn lossless(self) -> bool { matches!(self, ACodec::Flac | ACodec::Pcm) }

    /// Encoder names, most preferred first. The vcpkg FFmpeg has no LAME, so
    /// MP3 falls back to Windows' own Media Foundation encoder.
    pub fn encoders(self, src_is_32bit: bool) -> &'static [&'static str] {
        match self {
            ACodec::Aac => &["aac"],
            ACodec::Opus => &["libopus", "opus"],
            ACodec::Mp3 => &["libmp3lame", "mp3_mf"],
            ACodec::Flac => &["flac"],
            ACodec::Ac3 => &["ac3"],
            ACodec::Pcm if src_is_32bit => &["pcm_s24le"],
            ACodec::Pcm => &["pcm_s16le"],
        }
    }

    /// The output sample rate for a source rate: kept when the codec takes it,
    /// else 48 kHz.
    pub fn rate(self, src: u32) -> u32 {
        let ok = match self {
            ACodec::Opus => src == 48_000,
            ACodec::Mp3 | ACodec::Ac3 => matches!(src, 32_000 | 44_100 | 48_000),
            ACodec::Aac => matches!(src, 8_000 | 11_025 | 12_000 | 16_000 | 22_050 | 24_000 | 32_000 | 44_100 | 48_000 | 64_000 | 88_200 | 96_000),
            ACodec::Flac | ACodec::Pcm => true,
        };
        if ok { src } else { 48_000 }
    }

    /// Target bitrate: the user's, else the source's own (kept in a sane range),
    /// else 192k. For lossless codecs it is only a size-estimate figure.
    pub fn target_kbps(self, user: Option<u32>, src_bps: Option<u64>) -> u32 {
        let max = match self {
            ACodec::Pcm => return 1536,
            ACodec::Flac => return 900,
            ACodec::Ac3 => 640,
            ACodec::Aac | ACodec::Opus | ACodec::Mp3 => 320,
        };
        let k = user.unwrap_or_else(|| src_bps.filter(|b| *b > 0).map_or(192, |b| (b / 1000).min(max as u64) as u32));
        let k = k.clamp(64, max);
        // MP3 and AC-3 only have fixed steps; take the next one up.
        if matches!(self, ACodec::Mp3 | ACodec::Ac3) {
            [64, 96, 128, 160, 192, 224, 256, 320, 384, 448, 512, 640].into_iter().find(|s| *s >= k).unwrap_or(max)
        } else { k }
    }

    /// File extension of an audio-only export.
    pub fn audio_ext(self) -> &'static str {
        match self {
            ACodec::Aac => "m4a", ACodec::Opus => "opus", ACodec::Mp3 => "mp3",
            ACodec::Flac => "flac", ACodec::Ac3 => "ac3", ACodec::Pcm => "wav",
        }
    }
}

pub fn video_name(id: Id) -> String {
    match id {
        Id::H264 => "H.264".into(), Id::HEVC => "HEVC".into(), Id::AV1 => "AV1".into(),
        Id::VP9 => "VP9".into(), Id::VP8 => "VP8".into(), Id::PRORES => "ProRes".into(),
        other => format!("{other:?}"),
    }
}

/// Video codecs `export.rs` can encode; anything else becomes H.264.
fn encodable(id: Id) -> bool {
    matches!(id, Id::H264 | Id::HEVC | Id::AV1 | Id::VP9 | Id::VP8 | Id::MPEG4 | Id::MPEG2VIDEO | Id::PRORES)
}

fn holds_video(ext: &str, id: Id) -> bool {
    match ext {
        "mkv" => true,
        "mp4" | "m4v" => matches!(id, Id::H264 | Id::HEVC | Id::AV1 | Id::VP9 | Id::MPEG4 | Id::MPEG2VIDEO),
        "mov" => matches!(id, Id::H264 | Id::HEVC | Id::PRORES | Id::MPEG4 | Id::MPEG2VIDEO),
        "webm" => matches!(id, Id::VP8 | Id::VP9 | Id::AV1),
        "avi" => matches!(id, Id::H264 | Id::MPEG4 | Id::MPEG2VIDEO),
        "ts" | "mts" | "m2ts" => matches!(id, Id::H264 | Id::HEVC | Id::MPEG2VIDEO),
        _ => matches!(id, Id::H264 | Id::MPEG4),
    }
}

/// Whether the output container `ext` can carry this audio codec (and common
/// players read it back: PCM in MP4 is legal but rarely supported).
pub fn holds_audio(ext: &str, a: ACodec) -> bool {
    match ext {
        "mkv" => true,
        "mp4" | "m4v" => a != ACodec::Pcm,
        "mov" => matches!(a, ACodec::Aac | ACodec::Mp3 | ACodec::Ac3 | ACodec::Pcm),
        "webm" => a == ACodec::Opus,
        "avi" => matches!(a, ACodec::Aac | ACodec::Mp3 | ACodec::Ac3 | ACodec::Pcm),
        _ => matches!(a, ACodec::Aac | ACodec::Mp3 | ACodec::Ac3),
    }
}

/// What an export will really be.
#[derive(Clone, Debug, PartialEq)]
pub struct OutFormat {
    pub ext: String,
    pub video: Id,
    pub audio: ACodec,
    pub movflags: Option<&'static str>,
}

pub fn resolve(v: VCodec, cont: Container, a: ACodec, src_path: &str, src_video: Id) -> OutFormat {
    let src_ext = std::path::Path::new(src_path).extension()
        .and_then(|e| e.to_str()).unwrap_or("mp4").to_ascii_lowercase();
    let mut video = v.id().unwrap_or(if encodable(src_video) { src_video } else { Id::H264 });
    let ext = match cont {
        Container::Source if holds_video(&src_ext, video) => src_ext,
        Container::Source | Container::Mkv => "mkv".into(),
        Container::Mp4 | Container::FragMp4 | Container::HybridMp4 => "mp4".into(),
    };
    // Only reachable with a "Source" codec: every pickable one fits in MP4/MKV.
    if !holds_video(&ext, video) { video = Id::H264; }
    let audio = if holds_audio(&ext, a) { a } else if ext == "webm" { ACodec::Opus } else { ACodec::Aac };
    let movflags = match cont {
        // delay_moov: the header is written with the first fragment, so edit
        // lists (B-frame / AAC priming offsets) come out right.
        Container::FragMp4 => Some("frag_keyframe+delay_moov+default_base_moof"),
        Container::HybridMp4 => Some("hybrid_fragmented+frag_keyframe+delay_moov+default_base_moof"),
        _ => None,
    };
    OutFormat { ext, video, audio, movflags }
}

/// Logged variant for the export itself (`resolve` also runs on every render).
pub fn resolve_logged(v: VCodec, cont: Container, a: ACodec, src_path: &str, src_video: Id) -> OutFormat {
    let r = resolve(v, cont, a, src_path, src_video);
    debug!("export format: {v:?}/{cont:?}/{a:?} on {src_video:?} source -> {r:?}");
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(v: VCodec, c: Container, a: ACodec, src: &str, id: Id) -> (String, Id, ACodec) {
        let o = resolve(v, c, a, src, id);
        (o.ext, o.video, o.audio)
    }

    #[test]
    fn impossible_choices_resolve() {
        use {ACodec as A, Container as C, VCodec as V};
        let t = |s: &str| s.to_string();
        // Source + Source keeps everything; WebM only takes Opus.
        assert_eq!(r(V::Source, C::Source, A::Aac, "a.webm", Id::VP9), (t("webm"), Id::VP9, A::Opus));
        assert_eq!(r(V::Source, C::Source, A::Aac, "A.MOV", Id::PRORES), (t("mov"), Id::PRORES, A::Aac));
        // The source's container can't hold the picked codec: MKV.
        assert_eq!(r(V::H264, C::Source, A::Aac, "a.webm", Id::VP9), (t("mkv"), Id::H264, A::Aac));
        // The picked container can't hold the source's codec: H.264.
        assert_eq!(r(V::Source, C::Mp4, A::Aac, "a.webm", Id::VP8), (t("mp4"), Id::H264, A::Aac));
        assert_eq!(r(V::H264, C::Mp4, A::Pcm, "a.mp4", Id::H264), (t("mp4"), Id::H264, A::Aac));
        assert_eq!(r(V::Hevc, C::Mkv, A::Pcm, "a.mp4", Id::H264), (t("mkv"), Id::HEVC, A::Pcm));
        // Every result must be something its container holds.
        for v in V::ALL { for c in C::ALL { for a in A::ALL {
            for (s, id) in [("a.avi", Id::MPEG4), ("a.wmv", Id::WMV3), ("a.ts", Id::HEVC), ("a", Id::AV1)] {
                let (e, vid, aud) = r(v, c, a, s, id);
                assert!(holds_video(&e, vid) && holds_audio(&e, aud), "{v:?} {c:?} {a:?} {s} -> {e} {vid:?} {aud:?}");
            }
        } } }
    }
}
