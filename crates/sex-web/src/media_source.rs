// SPDX-License-Identifier: GPL-3.0-only
use alloc::string::String;
use sex_html::dom::{Dom, NodeId};

/// The address an element plays: its `src`, or its first `<source>` of a kind sex-media
/// can play.
pub fn source(dom: &Dom, node: NodeId) -> String {
    if let Some(src) = dom.attr(node, "src").filter(|s| !s.trim().is_empty()) {
        return String::from(src.trim());
    }
    for &c in &dom.nodes[node].children {
        if dom.tag(c) != Some("source") {
            continue;
        }
        let Some(src) = dom.attr(c, "src").filter(|s| !s.trim().is_empty()) else {
            continue;
        };
        if media_type_supported(dom.attr(c, "type").unwrap_or("")) {
            return String::from(src.trim());
        }
    }
    String::new()
}

/// A `<source type>` is a hint, not an instruction to try an unsupported first
/// download. Check the full MIME token and its codecs before choosing a URL.
/// An absent type still lets the decoder sniff the bytes.
pub fn media_type_supported(ty: &str) -> bool {
    let mut parts = ty.split(';');
    let mime = parts.next().unwrap_or("").trim().to_ascii_lowercase();
    if ty.trim().is_empty() {
        return true;
    }
    // Demuxers and decoders selected in scripts/build_ffmpeg.sh.
    let supported = matches!(
        mime.as_str(),
        "video/mp4"
            | "audio/mp4"
            | "video/quicktime"
            | "audio/x-m4a"
            | "video/webm"
            | "audio/webm"
            | "video/x-matroska"
            | "audio/x-matroska"
            | "video/ogg"
            | "audio/ogg"
            | "application/ogg"
            | "audio/mpeg"
            | "audio/mp3"
            | "audio/aac"
            | "audio/flac"
            | "audio/wav"
            | "audio/x-wav"
    );
    if !supported {
        return false;
    }
    for part in parts {
        let Some((key, value)) = part.trim().split_once('=') else {
            continue;
        };
        if !key.trim().eq_ignore_ascii_case("codecs") {
            continue;
        }
        let value = value.trim();
        let codecs = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(value);
        if !codecs
            .split(',')
            .all(|c| codec_supported(&mime, &c.trim().to_ascii_lowercase()))
        {
            return false;
        }
    }
    true
}

fn codec_supported(mime: &str, codec: &str) -> bool {
    let family = codec.split('.').next().unwrap_or("");
    let aac = matches!(
        codec,
        "aac"
            | "mp4a"
            | "mp4a.40"
            | "mp4a.40.1"
            | "mp4a.40.2"
            | "mp4a.40.3"
            | "mp4a.40.4"
            | "mp4a.40.5"
            | "mp4a.40.29"
            | "mp4a.66"
            | "mp4a.67"
            | "mp4a.68"
    );
    let mp3 = matches!(codec, "mp3" | "mp4a.69" | "mp4a.6b" | "mp4a.40.34");
    let mp4_video = matches!(family, "avc1" | "avc3" | "hvc1" | "hev1" | "av01" | "vp09")
        || matches!(codec, "mp4v" | "mp4v.20")
        || codec.starts_with("mp4v.20.");
    let webm_video = matches!(family, "vp8" | "vp9" | "vp08" | "vp09" | "av01");
    let webm_audio = matches!(codec, "opus" | "vorbis");
    match mime {
        "video/mp4" | "video/quicktime" | "audio/mp4" | "audio/x-m4a" => {
            aac || mp3
                || matches!(codec, "opus" | "flac")
                || (mime.starts_with("video/") && mp4_video)
        }
        "video/webm" | "audio/webm" => webm_audio || (mime == "video/webm" && webm_video),
        "video/x-matroska" | "audio/x-matroska" => {
            webm_audio
                || aac
                || mp3
                || codec == "flac"
                || (mime.starts_with("video/") && (mp4_video || webm_video))
        }
        "video/ogg" | "application/ogg" | "audio/ogg" => webm_audio || codec == "flac",
        "audio/mpeg" | "audio/mp3" => mp3,
        "audio/aac" => aac,
        "audio/flac" => codec == "flac",
        "audio/wav" | "audio/x-wav" => matches!(codec, "1" | "3"),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sex_html::parse::parse;

    #[test]
    fn selects_first_decodable_child_in_document_order() {
        let dom = parse(
            r#"<video><source src="empty" type="video/mp4; codecs=">
            <source src="als" type='audio/mp4; codecs="mp4a.40.36"'>
            <source src="wrong" type='audio/webm; codecs="vp9"'>
            <source src=" chosen " type='Audio/MPEG; CODECS="mp3"'><source src="later"></video>"#,
        );
        let node = dom
            .descendants(Dom::ROOT)
            .into_iter()
            .find(|&n| dom.tag(n) == Some("video"))
            .unwrap();
        assert_eq!(source(&dom, node), "chosen");
    }

    #[test]
    fn direct_src_precedes_untyped_fallback() {
        let mut dom =
            parse(r#"<audio src=" direct "><source src=" "><source src="sniff"></audio>"#);
        let node = dom
            .descendants(Dom::ROOT)
            .into_iter()
            .find(|&n| dom.tag(n) == Some("audio"))
            .unwrap();
        assert_eq!(source(&dom, node), "direct");
        dom.set_attr(node, "src", "");
        assert_eq!(source(&dom, node), "sniff");
    }

    #[test]
    fn checks_all_declared_codecs() {
        for ty in [
            "video/mp4; codecs=avc1.640028,mp4a.40.2",
            "video/webm; codecs=vp09.00.51.08,opus",
            "audio/flac; codecs=flac",
            "audio/wav; codecs=3",
            "audio/aac; codecs=mp4a.40.5",
        ] {
            assert!(media_type_supported(ty), "{ty}");
        }
        for ty in [
            "application/not-video-mp4",
            "video/webm; codecs=avc1.640028",
            "video/mp4; codecs=avc1,ac-3",
            "video/mp4; codecs=mp4v.6c",
            "audio/flac; codecs=opus",
            "audio/wav; codecs=6",
            "; codecs=opus",
        ] {
            assert!(!media_type_supported(ty), "{ty}");
        }
    }
}
