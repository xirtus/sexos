// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
use sex_gpu_nv::compute_probe::{draft, Error, Grid, Windows};
use sex_satin::{push, qmd};

fn windows() -> Windows {
    Windows {
        program: 0x10_0000..0x10_1000,
        root: 0x11_0000..0x11_1000,
        qmd: 0x12_0000..0x12_1000,
        scratch: 0x13_0000..0x14_0000,
        output: 0x17_0000..0x17_1000,
        push: 0x15_0000..0x15_1000,
        fence: 0x16_0000..0x16_1000,
    }
}

fn grid() -> Grid {
    Grid {
        registers: 16,
        local_size: [32, 1, 1],
        groups: [2, 1, 1],
        shared_bytes: 0,
        barriers: 0,
        root_bytes: 256,
        scratch_per_tpc: 0x8000,
        tpc_count: 2,
        fence_token: 7,
    }
}

#[test]
fn r535_class_gate_builds_a_bounded_draft_with_distinct_release() {
    let w = windows();
    let p = draft(&[0xc56f, 0xc7c0, 0xc7b5], &w, grid()).unwrap();
    assert_eq!(p.qmd().get(qmd::QMD_MAJOR_VERSION), 3);
    assert_eq!(p.qmd().get(qmd::PROGRAM_ADDRESS_LOWER), w.program.start);
    assert_eq!(p.qmd().get(qmd::RELEASE0_ADDRESS_LOWER), w.fence.start);
    assert_eq!(p.qmd().get(qmd::RELEASE0_PAYLOAD_LOWER), 7);
    assert_eq!(p.qmd().get(qmd::RELEASE0_ENABLE), 1);
    assert_eq!(p.fence_token(), 7);
    assert_eq!(p.packet()[0], 0x2001_2000); // INC, one word, compute subchannel 1, SET_OBJECT.
    assert_eq!(p.packet()[1], push::AMPERE_COMPUTE_B);
    assert_eq!(&p.packet()[11..15], &[0x2003_20b9, 0, 0x8000, 0xff]);
    assert_eq!(&p.packet()[p.packet().len() - 7..], &[
        0x8000_20a6, // IMMD 0, INVALIDATE_SKED_CACHES.
        0x2001_25a6, 0x1011, // INVALIDATE_SHADER_CACHES_NO_WFI.
        0x2001_20ad, (w.qmd.start >> 8) as u32, // SEND_PCAS_A.
        0x2001_20b0, 3, // SEND_SIGNALING_PCAS2_B.
    ]);
    assert_eq!(p.gp_fifo_entry() as u32, w.push.start as u32);
    assert_eq!((p.gp_fifo_entry() >> 42) as usize, p.packet().len());
}

#[test]
fn missing_class_never_yields_a_packet() {
    assert!(matches!(draft(&[0xc7c0], &windows(), grid()), Err(Error::MissingChannelClass)));
    assert!(matches!(draft(&[0xc56f], &windows(), grid()), Err(Error::MissingComputeClass)));
}

#[test]
fn rejects_overlapping_or_unrepresentable_dma_windows() {
    let mut w = windows();
    w.fence = w.qmd.start + 4..w.qmd.start + 8;
    assert!(matches!(draft(&[0xc56f, 0xc7c0], &w, grid()), Err(Error::Overlap)));
    let mut w = windows();
    w.qmd = 0x12_0001..0x12_1001;
    assert!(matches!(draft(&[0xc56f, 0xc7c0], &w, grid()), Err(Error::InvalidRange("qmd"))));
    let mut w = windows();
    w.push = (1 << 40)..(1 << 40) + 4096;
    assert!(matches!(draft(&[0xc56f, 0xc7c0], &w, grid()), Err(Error::InvalidRange("push"))));
}

#[test]
fn rejects_fence_reuse_and_scratch_or_grid_overcommit() {
    let mut g = grid();
    g.fence_token = 0;
    assert!(matches!(draft(&[0xc56f, 0xc7c0], &windows(), g), Err(Error::InvalidLaunch)));
    let mut g = grid();
    g.scratch_per_tpc = 0x1_0000;
    assert!(matches!(draft(&[0xc56f, 0xc7c0], &windows(), g), Err(Error::InvalidLaunch)));
    let mut g = grid();
    g.groups[2] = 0;
    assert!(matches!(draft(&[0xc56f, 0xc7c0], &windows(), g), Err(Error::InvalidLaunch)));
    let mut g = grid();
    g.root_bytes = 131_072;
    assert!(matches!(draft(&[0xc56f, 0xc7c0], &windows(), g), Err(Error::InvalidLaunch)));
}

#[test]
fn scratch_requires_aligned_stride_and_space_for_every_tpc() {
    let classes = [0xc56f, 0xc7c0];
    let mut g = grid();
    g.scratch_per_tpc = 256;
    assert!(matches!(draft(&classes, &windows(), g), Err(Error::InvalidLaunch)));

    let mut w = windows();
    w.scratch.end -= 1;
    assert!(matches!(draft(&classes, &w, grid()), Err(Error::InvalidLaunch)));
}

#[test]
fn gpfifo_length_matches_the_x17_r535_byte_encoding() {
    // The v7r3 Linux oracle recorded 36- and 116-byte entries at this VA:
    // byte length in high dword bits 30:8 equals dword count in bits 30:10.
    let va = 0x3f_fffa_0000;
    assert_eq!(push::try_gp_entry(va, 9), Some((0x243f_u64 << 32) | 0xfffa_0000));
    assert_eq!(push::try_gp_entry(va, 29), Some((0x743f_u64 << 32) | 0xfffa_0000));
}

#[test]
fn qmd_encoding_rejects_values_outside_field_bounds() {
    let mut launch = qmd::Launch {
        program: (1 << 49) - 256,
        regs: 511,
        local_size: [1024, 1, 1],
        groups: [u32::MAX, u16::MAX.into(), u16::MAX.into()],
        shared_bytes: qmd::MAX_SHARED,
        barriers: 31,
        root: (1 << 49) - 131_072,
        root_bytes: 131_056,
        release: Some(((1 << 40) - 4, u32::MAX)),
    };
    let encoded = qmd::build(&launch).unwrap();
    assert_eq!(encoded.get(qmd::REGISTER_COUNT_V), 511);
    assert_eq!(encoded.get(qmd::BARRIER_COUNT), 31);
    assert_eq!(encoded.get(qmd::cb_size_shifted4(0)), 8191);
    assert_eq!(encoded.get(qmd::PROGRAM_ADDRESS_UPPER), 0x1ffff);
    assert_eq!(encoded.get(qmd::RELEASE0_ADDRESS_UPPER), 0xff);

    launch.root_bytes += 1;
    assert_eq!(qmd::build(&launch), Err(qmd::Error::Overflow("CONSTANT_BUFFER_SIZE_SHIFTED4")));
    launch.root_bytes = u32::MAX;
    assert_eq!(qmd::build(&launch), Err(qmd::Error::Overflow("CONSTANT_BUFFER_SIZE_SHIFTED4")));
    launch.root = (1 << 49) - 256;
    launch.root_bytes = 256;
    assert!(qmd::build(&launch).is_ok());
    launch.root_bytes = 257;
    assert_eq!(qmd::build(&launch), Err(qmd::Error::Overflow("CONSTANT_BUFFER_RANGE")));

    launch.local_size = [u32::MAX; 3];
    assert_eq!(qmd::build(&launch), Err(qmd::Error::Overflow("CTA_THREAD_DIMENSION")));
}

#[test]
fn compute_methods_reject_out_of_field_values_before_writing() {
    let mut words = [0u32; 64];
    let mut p = push::Push::new(&mut words);
    let mut setup = push::ComputeSetup {
        local_memory: (1 << 49) - 1,
        local_memory_bytes: 4096,
        local_per_tpc: (1 << 40) - 1,
        max_sm_count: 512,
    };
    assert_eq!(push::compute_setup(&mut p, &setup),
               Err(push::Error::FieldOutOfRange("MAX_SM_COUNT")));
    setup.max_sm_count = 511;
    setup.local_per_tpc = 1 << 40;
    assert_eq!(push::compute_setup(&mut p, &setup),
               Err(push::Error::FieldOutOfRange("SHADER_LOCAL_MEMORY_NON_THROTTLED_SIZE")));
    setup.local_per_tpc -= 1;
    setup.local_memory = 1 << 49;
    assert_eq!(push::compute_setup(&mut p, &setup),
               Err(push::Error::FieldOutOfRange("SHADER_LOCAL_MEMORY_ADDRESS")));
    assert_eq!(push::dispatch(&mut p, 1 << 40),
               Err(push::Error::FieldOutOfRange("QMD_ADDRESS_SHIFTED8")));
    assert_eq!(push::dispatch(&mut p, 257),
               Err(push::Error::FieldOutOfRange("QMD_ADDRESS_SHIFTED8")));
    assert!(p.is_empty());

    setup.local_memory -= 1;
    push::compute_setup(&mut p, &setup).unwrap();
    push::dispatch(&mut p, (1 << 40) - 256).unwrap();
    assert_eq!(p.words()[p.len() - 3], u32::MAX);
}

#[test]
#[ignore = "requires Python 3 for the checked-in offline decoder"]
fn draft_round_trips_through_x17_offline_command_decoder() {
    use std::{io::Write, path::Path, process::{Command, Stdio}};

    let mut w = windows();
    let high = 0x3f_0000_0000;
    w.program = high + w.program.start..high + w.program.end;
    w.qmd = high + w.qmd.start..high + w.qmd.end;
    w.fence = high + w.fence.start..high + w.fence.end;
    let draft = draft(&[0xc56f, 0xc7c0], &w, grid()).unwrap();
    let decoder_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/handoff/data/x17_r535_ventoy_gr");
    let mut decoder = Command::new("python3")
        .args(["-B", "-c", r#"
import sys
from decode_commands import decode_push, decode_qmd

data = sys.stdin.buffer.read()
qmd_bytes, push_bytes = data[:256], data[256:]
qmd = decode_qmd(qmd_bytes)
assert qmd["complete"] and qmd["version"] == [3, 0], qmd
fields = qmd["fields"]
for name, value in {
    "PROGRAM_ADDRESS_LOWER": 0x100000,
    "PROGRAM_ADDRESS_UPPER": 0x3f,
    "CTA_THREAD_DIMENSION0": 32, "CTA_RASTER_WIDTH": 2,
    "REGISTER_COUNT_V": 16,
    "RELEASE0_ADDRESS_LOWER": 0x160000, "RELEASE0_ADDRESS_UPPER": 0x3f,
    "RELEASE0_ENABLE": 1, "RELEASE0_PAYLOAD_LOWER": 7,
}.items():
    assert fields[name] == value, (name, fields[name])
cb = qmd["constant_buffers"][0]
assert cb["CONSTANT_BUFFER_VALID"] == 1, cb
assert cb["CONSTANT_BUFFER_ADDR_LOWER"] == 0x110000, cb
assert cb["CONSTANT_BUFFER_SIZE_SHIFTED4"] == 16, cb
for version_byte, version in [(0x23, [2, 3]), (0x31, [3, 1])]:
    altered = bytearray(qmd_bytes)
    altered[72] = version_byte  # QMD_MAJOR_VERSION:QMD_VERSION at 583:576.
    assert decode_qmd(altered) == {"complete": False, "version": version, "fields": {}}

push = decode_push(push_bytes)
assert push["complete"], push
assert [(p["mode"], p["subchannel"]) for p in push["packets"]] == [("INC", 1)] * 5 + [("IMMEDIATE", 1)] + [("INC", 1)] * 3
assert [(p["method"], p["arguments"]) for p in push["packets"]] == [
    (0x0000, [0xC7C0]), (0x02A0, [0, 0xFE000000]),
    (0x07B0, [0, 0xFF000000]), (0x0790, [0, 0x130000]),
    (0x02E4, [0, 0x8000, 0xff]), (0x0298, [0]), (0x1698, [0x1011]),
    (0x02B4, [0x3f001200]), (0x02C0, [3]),
], push
"#])
        .current_dir(decoder_dir)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = decoder.stdin.take().unwrap();
    input.write_all(&draft.qmd().bytes()).unwrap();
    for word in draft.packet() {
        input.write_all(&word.to_le_bytes()).unwrap();
    }
    drop(input);
    assert!(decoder.wait().unwrap().success());
}
