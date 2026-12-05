// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
use super::*;

#[test]
fn catalog_is_pinned_and_sorted() {
    assert_eq!(PACKS.len(), 75);
    assert!(PACKS.windows(2).all(|w| w[0].locale < w[1].locale));
    for p in PACKS {
        assert_eq!(p.sha256.len(), 64, "{}", p.locale);
        assert!(p.sha256.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
        assert!(p.bytes > 0 && (p.bytes as usize) < MAX_DOWNLOAD, "{}", p.locale);
        assert!(p.spelling, "every published pack spells: {}", p.locale);
        assert!(!p.english.is_empty() && !p.name.is_empty());
    }
}

#[test]
fn url_and_digest() {
    let ko = find("ko").unwrap();
    let mut buf = [0u8; 160];
    let n = ko.url(&mut buf).unwrap();
    assert_eq!(
        core::str::from_utf8(&buf[..n]).unwrap(),
        "https://github.com/storytold/craft-i18n/releases/download/language-packs-2/ko.tar.zst"
    );
    assert_eq!(ko.digest()[0], 0xc9);
    assert_eq!(ko.digest()[31], 0x74);
    assert!(ko.url(&mut [0u8; 10]).is_none());
}

#[test]
fn key_languages_cover_the_list() {
    for loc in ["en", "es", "pt-br", "pt-pt", "fr", "de", "it", "hr", "sr", "sr-latn", "bs", "ru", "ka", "el", "he", "pl", "tr", "ja", "ko", "vi", "zh-cn", "zh-tw"] {
        assert!(KEY.iter().any(|k| k.locale == loc), "{loc}");
    }
    assert_eq!(KEY[0].source, Source::BuiltIn);
    for k in KEY {
        assert_eq!(k.source == Source::NoSpelling, matches!(k.locale, "ja" | "zh-cn" | "zh-tw"), "{}", k.locale);
    }
    // Every pack shows once.
    let packs = languages().filter(|l| matches!(l.source, Source::Pack(_))).count();
    assert_eq!(packs, PACKS.len());
    assert_eq!(language_count(), PACKS.len() + 4);
    assert_eq!(language(0).unwrap().locale, "en");
}

#[test]
fn members_stay_inside_the_pack() {
    assert_eq!(member_target("./spelling.dic"), Some("spelling.dic"));
    assert_eq!(member_target("pack.toml"), Some("pack.toml"));
    assert_eq!(member_target("LICENCES/GPL-3.0-only.txt"), Some("LICENCES/GPL-3.0-only.txt"));
    for bad in ["../x", "LICENCES/../pack.toml", "LICENCES/", "LICENCES/.hidden", "LICENCES/a/b", "spelling.so", "/spelling.dic", "LICENCES/a b"] {
        assert_eq!(member_target(bad), None, "{bad}");
    }
    assert!(is_pack_folder("sr-latn"));
    assert!(!is_pack_folder("en"));
    assert!(!is_pack_folder(".."));
}

#[test]
fn spdx_evaluation() {
    assert!(spdx_gpl3_compatible("MIT"));
    assert!(spdx_gpl3_compatible("GPL-3.0-only AND MIT"));
    assert!(spdx_gpl3_compatible("(GPL-2.0-only OR GPL-3.0-only) AND MIT"));
    assert!(spdx_gpl3_compatible("(GPL-2.0-only OR LGPL-2.1-only OR MPL-1.1)"));
    assert!(!spdx_gpl3_compatible("MPL-1.1"));
    assert!(!spdx_gpl3_compatible("GPL-2.0-only"));
    assert!(!spdx_gpl3_compatible("MIT AND LPPL-1.3c"));
    assert!(!spdx_gpl3_compatible("(MIT"));
    assert!(!spdx_gpl3_compatible("MIT OR"));
    assert!(!spdx_gpl3_compatible(""));
    assert!(find("ko").unwrap().gpl3_compatible());
    assert!(find("it").unwrap().gpl3_compatible());
    assert!(!find("vi").unwrap().gpl3_compatible());
}

#[cfg(feature = "unpack")]
mod unpacking {
    extern crate alloc;
    extern crate std;
    use super::super::unpack::*;
    use super::super::*;
    use alloc::vec::Vec;
    use sex_archive::{ArchiveBuilder, OutputFormat, VecReader};

    fn pack_of(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut b = ArchiveBuilder::new(OutputFormat::TarZst);
        for (name, data) in files {
            b.add_file(name, data.len() as u64, 0, VecReader::new(data.to_vec())).unwrap();
        }
        let mut out = Vec::new();
        b.write(&mut out, &mut sex_archive::no_progress).unwrap();
        out
    }

    #[test]
    fn unpacks_only_pack_files_with_pack_toml_last() {
        let bytes = pack_of(&[
            ("pack.toml", b"locale = \"xx\"\n"),
            ("spelling.aff", b"SET UTF-8\n"),
            ("spelling.dic", b"1\nword\n"),
            ("LICENCES/MIT.txt", b"MIT"),
            ("evil.sh", b"rm"),
        ]);
        let m = members(bytes).unwrap();
        let names: Vec<&str> = m.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names.last(), Some(&"pack.toml"));
        assert!(names.contains(&"spelling.dic") && names.contains(&"LICENCES/MIT.txt"));
        assert!(!names.iter().any(|n| n.contains("evil") || n.contains("..")));
    }

    #[test]
    fn refuses_incomplete_and_wrong_bytes() {
        assert_eq!(members(pack_of(&[("pack.toml", b"x")])).err(), Some(Refused::Incomplete));
        assert_eq!(members(b"not an archive".to_vec()).err(), Some(Refused::Archive));
        let ko = find("ko").unwrap();
        assert_eq!(verify(ko, b"short"), Err(Refused::Size));
        let wrong = alloc::vec![0u8; ko.bytes as usize];
        assert_eq!(verify(ko, &wrong), Err(Refused::Digest));
    }

    /// A real published pack, when one has been downloaded beside the tests
    /// (`SEX_LANGPACK_KO=/path/ko.tar.zst`).
    #[test]
    fn real_korean_pack_when_present() {
        let Some(path) = std::env::var_os("SEX_LANGPACK_KO") else { return };
        let bytes = std::fs::read(path).unwrap();
        verify(find("ko").unwrap(), &bytes).unwrap();
        let m = members(bytes).unwrap();
        assert!(m.iter().any(|m| m.name == "spelling.aff" && m.data.len() > 10_000_000));
    }
}
