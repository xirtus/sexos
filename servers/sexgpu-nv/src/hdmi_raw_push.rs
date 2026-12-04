// SPDX-License-Identifier: GPL-3.0-only
//! Lossless, bounded serial receipt of the two staged HDMI DMA pages.

use core::fmt::Arguments;
use sex_gpu_nv::{scanout::ScanoutPuts, Error};
use sha2::{Digest, Sha256};

const LABEL: &str = "[nvidia.hdmi.push]";
// Keep each row below Spindle's 100-column wrap. Both channels together
// produce 82 rows, below `hw TEXT`'s 160-line display limit.
const ROW_BYTES: usize = 8;

pub(super) fn staged(
    puts: ScanoutPuts, core: &[u8], window: &[u8], mut emit: impl FnMut(Arguments<'_>),
) -> Result<(), Error> {
    let expected = match (puts.core_init, puts.owner_update, puts.window_update, puts.core_update) {
        (52, 108, 44, 120) => Some((480, 176)),
        // The R535 second-stage parity packet is shorter than the initial
        // raw-push capture. Keep the logger read-only for both fixed layouts.
        (44, 100, 37, 114) => Some((456, 148)),
        // Packed owner cursor keeps the same second-stage window packet but
        // removes the initial core padding. v264 reached this valid layout.
        (42, 96, 37, 110) => Some((440, 148)),
        _ => None,
    };
    if expected != Some((core.len(), window.len())) {
        return Err(Error::Gsp("unexpected staged HDMI raw push lengths"));
    }
    emit(format_args!("{} phase=staged puts={},{},{},{} core_bytes={} window_bytes={}",
        LABEL, puts.core_init, puts.owner_update, puts.window_update,
        puts.core_update, core.len(), window.len()));
    for (side, bytes) in [("core", core), ("window", window)] {
        emit(format_args!("{} side={} bytes={} rows={} sha256={:x}",
            LABEL, side, bytes.len(), bytes.len().div_ceil(ROW_BYTES), Sha256::digest(bytes)));
        for (index, row) in bytes.chunks(ROW_BYTES).enumerate() {
            emit(format_args!("{} side={} at={:04x} data={:02x?}",
                LABEL, side, index * ROW_BYTES, row));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staged_rows_reconstruct_exact_published_bytes_and_hashes() {
        let puts = ScanoutPuts { core_init: 52, owner_update: 108, window_update: 44, core_update: 120 };
        let core = core::array::from_fn::<_, 480, _>(|i| (i * 37) as u8);
        let window = core::array::from_fn::<_, 176, _>(|i| (i * 19 + 7) as u8);
        let mut lines = Vec::new();
        staged(puts, &core, &window, |args| lines.push(args.to_string())).unwrap();
        assert_eq!(lines.len(), 1 + 2 + 480 / ROW_BYTES + 176 / ROW_BYTES);
        assert!(lines.iter().all(|line| line.len() < 158));
        assert!(lines.iter().filter(|line| line.contains(" at="))
            .all(|line| line.len() < 100));
        for (side, expected) in [("core", core.as_slice()), ("window", window.as_slice())] {
            let summary = lines.iter().find(|line| line.contains(&format!("side={side} bytes="))).unwrap();
            assert!(summary.ends_with(&format!("sha256={:x}", Sha256::digest(expected))));
            let mut decoded = Vec::new();
            for line in lines.iter().filter(|line| line.contains(&format!("side={side} at="))) {
                let (_, suffix) = line.split_once(" at=").unwrap();
                let (offset, data) = suffix.split_once(" data=").unwrap();
                assert_eq!(usize::from_str_radix(offset, 16).unwrap(), decoded.len());
                decoded.extend(data.trim_matches(['[', ']']).split(", ")
                    .map(|byte| u8::from_str_radix(byte, 16).unwrap()));
            }
            assert_eq!(decoded, expected);
        }
    }

    #[test]
    fn refuses_unbounded_or_inconsistent_put_ranges_before_any_output() {
        let puts = ScanoutPuts { core_init: 52, owner_update: 108, window_update: 44, core_update: 120 };
        let mut lines = Vec::new();
        assert!(staged(puts, &[0; 481], &[0; 176], |args| lines.push(args.to_string())).is_err());
        assert!(staged(ScanoutPuts { core_update: 121, ..puts }, &[0; 480], &[0; 176],
            |args| lines.push(args.to_string())).is_err());
        assert!(lines.is_empty());
    }

    #[test]
    fn accepts_r535_second_stage_parity_lengths() {
        let puts = ScanoutPuts { core_init: 44, owner_update: 100, window_update: 37, core_update: 114 };
        let mut lines = Vec::new();
        staged(puts, &[0; 456], &[0; 148], |args| lines.push(args.to_string())).unwrap();
        assert!(lines[0].contains("puts=44,100,37,114"));
        assert!(lines.iter().any(|line| line.contains("side=window at=0090 data=")));
    }

    #[test]
    fn accepts_r535_packed_owner_second_stage_lengths() {
        let puts = ScanoutPuts { core_init: 42, owner_update: 96, window_update: 37, core_update: 110 };
        let mut lines = Vec::new();
        staged(puts, &[0; 440], &[0; 148], |args| lines.push(args.to_string())).unwrap();
        assert!(lines[0].contains("puts=42,96,37,110"));
    }
}
