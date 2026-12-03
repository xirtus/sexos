// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Every QMD field and method offset Satin uses, checked against NVIDIA's own class
//! headers (open-gpu-doc / open-gpu-kernel-modules, MIT) committed in `nvidia-classes/`.
use sex_satin::{push, qmd, ring};

const QMD_H: &str = include_str!("../nvidia-classes/clc7c0qmd.h");
const COMPUTE_H: &str = include_str!("../nvidia-classes/clc7c0.h");
const GPFIFO_H: &str = include_str!("../nvidia-classes/clc56f.h");
const USERMODE_H: &str = include_str!("../nvidia-classes/clc361.h");

fn define<'a>(h: &'a str, name: &str) -> Option<&'a str> {
    h.lines().find_map(|l| {
        let mut it = l.split_whitespace();
        (it.next() == Some("#define") && it.next() == Some(name)).then(|| it.collect::<Vec<_>>().join(" ")).map(|s| {
            let start = l.find(&s[..s.len().min(4)]).unwrap();
            &l[start..]
        })
    })
}

fn num(s: &str) -> u64 {
    let s = s.trim().trim_start_matches('(').trim_end_matches(')');
    if let Some(h) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(h, 16).unwrap()
    } else {
        s.parse().unwrap()
    }
}

/// `MW(hi:lo)`, or the indexed form `MW((a+(i)*s):(b+(i)*s))` at i = 0.
fn mw(s: &str) -> (u32, u32) {
    let inner = s.trim().strip_prefix("MW(").unwrap().strip_suffix(')').unwrap();
    let (hi, lo) = inner.split_once(':').unwrap();
    let eval = |e: &str| -> u32 {
        let e = e.trim().trim_start_matches('(');
        let base = e.split('+').next().unwrap().trim_end_matches(')');
        base.parse().unwrap()
    };
    (eval(hi), eval(lo))
}

#[test]
fn qmd_fields_match_nvidia() {
    for &(name, hi, lo) in qmd::FIELDS {
        let d = define(QMD_H, &format!("NVC7C0_QMDV03_00_{name}")).unwrap_or_else(|| panic!("{name} not in clc7c0qmd.h"));
        assert_eq!(mw(d), (hi, lo), "{name}");
    }
    for f in [qmd::cb_valid(0), qmd::cb_addr_lower(0), qmd::cb_addr_upper(0), qmd::cb_size_shifted4(0)] {
        let d = define(QMD_H, &format!("NVC7C0_QMDV03_00_{}(i)", f.0)).unwrap();
        assert_eq!(mw(d), (f.1, f.2), "{}", f.0);
    }
    // The indexed fields step by the header's stride.
    let d = define(QMD_H, "NVC7C0_QMDV03_00_CONSTANT_BUFFER_ADDR_LOWER(i)").unwrap();
    assert!(d.contains("(i)*64"));
    assert_eq!(qmd::cb_addr_lower(1).2, 1024 + 64);
    for (name, v) in [
        ("RELEASE0_STRUCTURE_SIZE_SEMAPHORE_ONE_WORD", qmd::STRUCTURE_SIZE_ONE_WORD),
        ("RELEASE0_MEMBAR_TYPE_FE_SYSMEMBAR", qmd::MEMBAR_FE_SYSMEMBAR),
        ("API_VISIBLE_CALL_LIMIT_NO_CHECK", qmd::API_VISIBLE_CALL_LIMIT_NO_CHECK),
        ("SAMPLER_INDEX_VIA_HEADER_INDEX", qmd::SAMPLER_INDEX_VIA_HEADER_INDEX),
    ] {
        assert_eq!(num(define(QMD_H, &format!("NVC7C0_QMDV03_00_{name}")).unwrap()), v as u64, "{name}");
    }
}

#[test]
fn compute_methods_match_nvidia() {
    use push::method::*;
    for (name, v) in [
        ("SET_OBJECT", SET_OBJECT),
        ("SET_REPORT_SEMAPHORE_A", SET_REPORT_SEMAPHORE_A),
        ("SET_REPORT_SEMAPHORE_B", SET_REPORT_SEMAPHORE_B),
        ("SET_REPORT_SEMAPHORE_C", SET_REPORT_SEMAPHORE_C),
        ("SET_REPORT_SEMAPHORE_D", SET_REPORT_SEMAPHORE_D),
        ("LINE_LENGTH_IN", LINE_LENGTH_IN),
        ("LINE_COUNT", LINE_COUNT),
        ("OFFSET_OUT_UPPER", OFFSET_OUT_UPPER),
        ("OFFSET_OUT", OFFSET_OUT),
        ("LAUNCH_DMA", LAUNCH_DMA),
        ("LOAD_INLINE_DATA", LOAD_INLINE_DATA),
        ("SET_SHADER_SHARED_MEMORY_WINDOW_A", SET_SHADER_SHARED_MEMORY_WINDOW_A),
        ("SET_SHADER_SHARED_MEMORY_WINDOW_B", SET_SHADER_SHARED_MEMORY_WINDOW_B),
        ("SEND_PCAS_A", SEND_PCAS_A),
        ("SEND_SIGNALING_PCAS2_B", SEND_SIGNALING_PCAS2_B),
        ("INVALIDATE_SKED_CACHES", INVALIDATE_SKED_CACHES),
        ("SET_SHADER_LOCAL_MEMORY_NON_THROTTLED_A", SET_SHADER_LOCAL_MEMORY_NON_THROTTLED_A),
        ("SET_SHADER_LOCAL_MEMORY_NON_THROTTLED_B", SET_SHADER_LOCAL_MEMORY_NON_THROTTLED_B),
        ("SET_SHADER_LOCAL_MEMORY_NON_THROTTLED_C", SET_SHADER_LOCAL_MEMORY_NON_THROTTLED_C),
        ("SET_SHADER_LOCAL_MEMORY_A", SET_SHADER_LOCAL_MEMORY_A),
        ("SET_SHADER_LOCAL_MEMORY_B", SET_SHADER_LOCAL_MEMORY_B),
        ("SET_SHADER_LOCAL_MEMORY_WINDOW_A", SET_SHADER_LOCAL_MEMORY_WINDOW_A),
        ("SET_SHADER_LOCAL_MEMORY_WINDOW_B", SET_SHADER_LOCAL_MEMORY_WINDOW_B),
        ("INVALIDATE_SHADER_CACHES_NO_WFI", INVALIDATE_SHADER_CACHES_NO_WFI),
    ] {
        let d = define(COMPUTE_H, &format!("NVC7C0_{name}")).unwrap_or_else(|| panic!("{name}"));
        assert_eq!(num(d), v as u64, "{name}");
    }
    assert_eq!(
        num(define(COMPUTE_H, "NVC7C0_SEND_SIGNALING_PCAS2_B_PCAS_ACTION_INVALIDATE_COPY_SCHEDULE").unwrap()),
        push::PCAS_ACTION_INVALIDATE_COPY_SCHEDULE as u64
    );
    assert_eq!(define(COMPUTE_H, "NVC7C0_SET_REPORT_SEMAPHORE_D_STRUCTURE_SIZE").unwrap().trim(), "28:28");
    assert_eq!(push::REPORT_SEMAPHORE_D_ONE_WORD, 1 << 28);
    assert_eq!(define(COMPUTE_H, "NVC7C0_INVALIDATE_SHADER_CACHES_NO_WFI_INSTRUCTION").unwrap().trim(), "0:0");
    assert_eq!(define(COMPUTE_H, "NVC7C0_INVALIDATE_SHADER_CACHES_NO_WFI_GLOBAL_DATA").unwrap().trim(), "4:4");
    assert_eq!(define(COMPUTE_H, "NVC7C0_INVALIDATE_SHADER_CACHES_NO_WFI_CONSTANT").unwrap().trim(), "12:12");
    assert_eq!(define(COMPUTE_H, "NVC7C0_LAUNCH_DMA_SEMAPHORE_STRUCT_SIZE").unwrap().trim(), "12:12");
    assert_eq!(num(define(COMPUTE_H, "NVC7C0_LAUNCH_DMA_DST_MEMORY_LAYOUT_PITCH").unwrap()), 1);
}

#[test]
fn gpfifo_formats_match_nvidia() {
    assert_eq!(define(GPFIFO_H, "NVC56F_GP_ENTRY0_GET").unwrap().trim(), "31:2");
    assert_eq!(define(GPFIFO_H, "NVC56F_GP_ENTRY1_GET_HI").unwrap().trim(), "7:0");
    assert_eq!(define(GPFIFO_H, "NVC56F_GP_ENTRY1_LENGTH").unwrap().trim(), "30:10");
    assert_eq!(define(GPFIFO_H, "NVC56F_DMA_METHOD_ADDRESS").unwrap().trim(), "11:0");
    assert_eq!(define(GPFIFO_H, "NVC56F_DMA_METHOD_SUBCHANNEL").unwrap().trim(), "15:13");
    assert_eq!(define(GPFIFO_H, "NVC56F_DMA_METHOD_COUNT").unwrap().trim(), "28:16");
    assert_eq!(define(GPFIFO_H, "NVC56F_DMA_SEC_OP").unwrap().trim(), "31:29");
    assert_eq!(num(define(GPFIFO_H, "NVC56F_DMA_SEC_OP_INC_METHOD").unwrap()), 1);
    assert_eq!(num(define(GPFIFO_H, "NVC56F_DMA_SEC_OP_NON_INC_METHOD").unwrap()), 3);
    assert_eq!(num(define(GPFIFO_H, "NVC56F_DMA_SEC_OP_IMMD_DATA_METHOD").unwrap()), 4);
    assert_eq!(num(define(GPFIFO_H, "NVC56F_DMA_SEC_OP_ONE_INC").unwrap()), 5);
    // USERD: GPGet at 0x88, GPPut at 0x8c in Nvc56fControl.
    assert!(GPFIFO_H.contains("NvU32 GPGet;                   /* GP FIFO get offset, read only    0088-008b*/"));
    assert!(GPFIFO_H.contains("NvU32 GPPut;                   /* GP FIFO put offset               008c-008f*/"));
    assert_eq!((ring::USERD_GP_GET, ring::USERD_GP_PUT), (0x88, 0x8c));
    assert_eq!(num(define(USERMODE_H, "NVC361_NOTIFY_CHANNEL_PENDING").unwrap()), push::USERMODE_NOTIFY_CHANNEL_PENDING as u64);
}

#[test]
fn copy_packet_matches_nvidia() {
    let h = include_str!("../nvidia-classes/clc7b5.h");
    let value = |name: &str| num(define(h, name).unwrap()) as u32;
    assert_eq!(value("AMPERE_DMA_COPY_B"), push::AMPERE_DMA_COPY_B);
    let words = push::copy_linear(0x1000, 0x2000, 64, 0x3000, 1).unwrap();
    for (index, name) in [
        (0, "NVC7B5_SET_SEMAPHORE_A"), (4, "NVC7B5_OFFSET_IN_UPPER"),
        (9, "NVC7B5_LINE_LENGTH_IN"), (11, "NVC7B5_LAUNCH_DMA"),
    ] {
        assert_eq!((words[index] & 0xfff) << 2, value(name), "{name}");
    }
    let mut launch = 0;
    for (field, setting) in [
        ("DATA_TRANSFER_TYPE", "NON_PIPELINED"), ("FLUSH_ENABLE", "TRUE"),
        ("SEMAPHORE_TYPE", "RELEASE_ONE_WORD_SEMAPHORE"), ("SRC_MEMORY_LAYOUT", "PITCH"),
        ("DST_MEMORY_LAYOUT", "PITCH"), ("SRC_TYPE", "VIRTUAL"), ("DST_TYPE", "VIRTUAL"),
        ("DISABLE_PLC", "TRUE"),
    ] {
        let name = format!("NVC7B5_LAUNCH_DMA_{field}");
        let shift: u32 = define(h, &name).unwrap().trim().split_once(':').unwrap().1.parse().unwrap();
        launch |= value(&format!("{name}_{setting}")) << shift;
    }
    assert_eq!(words[12], launch);
}
