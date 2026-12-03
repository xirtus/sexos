// SPDX-License-Identifier: GPL-3.0-only
//! Bounded serial evidence for one no-submit R535 token control.

use core::fmt::Arguments;
use sha2::{Digest, Sha256};

const ROW_BYTES: usize = 8;

pub(super) fn owner(
    label: &str, client: u32, vas: u32, channel: u32, object: u32, route: (u32, u16),
    emit: impl FnOnce(Arguments<'_>),
) {
    let (runlist, chid) = route;
    emit(format_args!(
        "{} phase=owner client={:#x} vas={:#x} channel={:#x} object={:#x} runlist={} chid={}",
        label, client, vas, channel, object, runlist, chid
    ));
}

pub(super) fn state(
    label: &str, phase: &str, chram: u32, userd: Option<(u32, u32)>,
    emit: impl FnOnce(Arguments<'_>),
) {
    if let Some((get, put)) = userd {
        emit(format_args!("{} phase={} chram={:#010x} gp_get={} gp_put={}",
            label, phase, chram, get, put));
    } else {
        emit(format_args!("{} phase={} chram={:#010x} userd=unavailable", label, phase, chram));
    }
}

pub(super) fn control_attempt(
    label: &str, channel: u32, runlist: u32, chid: u16, token: u32,
    emit: impl FnOnce(Arguments<'_>),
) {
    emit(format_args!(
        "{} phase=control_attempt channel={:#x} runlist={} chid={} token={:#010x}",
        label, channel, runlist, chid, token
    ));
}

pub(super) fn body(
    label: &str, side: &str, reported_bytes: Option<usize>, bytes: Option<&[u8]>,
    mut emit: impl FnMut(Arguments<'_>),
) {
    let Some(bytes) = bytes else {
        emit(format_args!("{} phase=token_body side={} bytes={:?} rows=0 complete=0",
            label, side, reported_bytes));
        return;
    };
    let rows = bytes.len().div_ceil(ROW_BYTES);
    emit(format_args!("{} phase=token_body side={} bytes={} rows={} complete=1",
        label, side, bytes.len(), rows));
    for (index, row) in bytes.chunks(ROW_BYTES).enumerate() {
        emit(format_args!("{} phase=token_body_row side={} at={} data={:02x?}",
            label, side, index * ROW_BYTES, row));
    }
    let digest = Sha256::digest(bytes);
    emit(format_args!("{} phase=token_body_sha side={} sha256={:x}", label, side, digest));
}

#[cfg(test)]
mod tests {
    use super::*;

    const LABEL: &str = "[nvidia.compute.fresh_token]";
    const GRAPHICS: &str = "[nvidia.graphics.fresh_control]";

    #[test]
    fn graphics_token_owner_and_state_records_fit_worst_case_values() {
        let mut lines = Vec::new();
        owner(GRAPHICS, u32::MAX, u32::MAX, u32::MAX, u32::MAX, (u32::MAX, u16::MAX),
            |args| lines.push(args.to_string()));
        state(GRAPHICS, "before", u32::MAX, Some((u32::MAX, u32::MAX)),
            |args| lines.push(args.to_string()));
        state(GRAPHICS, "after", u32::MAX, None, |args| lines.push(args.to_string()));
        assert_eq!(lines.len(), 3);
        assert!(lines.iter().all(|line| line.len() < 158));
        assert!(lines[0].ends_with("runlist=4294967295 chid=65535"));
        assert!(lines[1].ends_with("chram=0xffffffff gp_get=4294967295 gp_put=4294967295"));
        assert!(lines[2].ends_with("chram=0xffffffff userd=unavailable"));
    }

    #[test]
    fn graphics_token_reply_keeps_a_complete_bounded_status_body() {
        let bytes = [u8::MAX; 28];
        let mut lines = Vec::new();
        body(GRAPHICS, "reply", Some(bytes.len()), Some(&bytes),
            |args| lines.push(args.to_string()));
        assert!(lines.iter().all(|line| line.len() < 158));
        assert_eq!(lines.len(), 6);
        assert!(lines[0].ends_with("bytes=28 rows=4 complete=1"));
        assert!(lines[4].ends_with("at=24 data=[ff, ff, ff, ff]"));
        assert!(lines[5].ends_with(&format!("{:x}", Sha256::digest(bytes))));
    }

    #[test]
    fn graphics_publication_attempt_record_fits_worst_case_values() {
        control_attempt(GRAPHICS, u32::MAX, u32::MAX, u16::MAX, u32::MAX, |args| {
            let record = args.to_string();
            assert!(record.len() < 158);
            assert_eq!(record, format!(
                "{GRAPHICS} phase=control_attempt channel=0xffffffff runlist=4294967295 chid=65535 token=0xffffffff"
            ));
        });
    }

    #[test]
    fn token_rows_fit_and_reconstruct_every_available_body() {
        let input = core::array::from_fn::<_, 28, _>(|i| (i * 13) as u8);
        for (side, lengths) in [("request", 28..=28), ("reply", 0..=28)] {
            for len in lengths {
                let bytes = &input[..len];
                let mut lines = Vec::new();
                body(LABEL, side, Some(len), Some(bytes), |args| lines.push(args.to_string()));
                assert!(lines.iter().all(|line| line.len() <= 158));
                let count = len.div_ceil(ROW_BYTES);
                assert_eq!(lines.len(), count + 2);
                assert!(lines[0].ends_with(&format!("bytes={len} rows={count} complete=1")));
                let mut decoded = Vec::new();
                for line in &lines[1..=count] {
                    let (_, record) = line.split_once(" at=").unwrap();
                    let (at, hex) = record.split_once(" data=").unwrap();
                    assert_eq!(at.parse::<usize>().unwrap(), decoded.len());
                    let hex = hex.trim_matches(['[', ']']);
                    decoded.extend(hex.split(", ").map(|word| u8::from_str_radix(word, 16).unwrap()));
                }
                assert_eq!(decoded, bytes);
                assert!(lines.last().unwrap().ends_with(&format!("{:x}", Sha256::digest(bytes))));
            }
        }
    }

    #[test]
    fn absent_or_oversize_reply_keeps_length_when_available() {
        for reported in [None, Some(29), Some(usize::MAX)] {
            let mut lines = Vec::new();
            body(LABEL, "reply", reported, None, |args| lines.push(args.to_string()));
            assert_eq!(lines.len(), 1);
            assert!(lines[0].len() <= 158);
            assert!(lines[0].ends_with(&format!("bytes={reported:?} rows=0 complete=0")));
        }
    }
}
