# W14-L8 Handoff Ledger — SexUSB Isochronous AV Scheduler & HID 1.11 Descriptor Parser

- **Date:** 2026-12-02
- **Lane / Branch:** `next-wave/w14-l8-sexusb-isoc-av`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite`
- **Scope:** Zero-heap `#![no_std]` UAC2/UVC isochronous microframe ring scheduler and USB HID 1.11 report descriptor parser + bitfield extractor in `servers/sexusb`.

## Deliverables

1. **`servers/sexusb/src/isoc_stream.rs`** (`#![no_std]`, zero-heap):
   - `IsocRingScheduler`: 125 µs microframe SOF pacing with 14-bit xHCI `MFINDEX` wraparound arithmetic (`mfindex_diff`, `mfindex_add`, `mfindex_to_frame_id`).
   - Periodic bandwidth reservation enforcement (`UsbSpeed`: FullSpeed 90%, HighSpeed 80% = 6,000 B/µframe, SuperSpeed 90% = 56,250 B/µframe, SuperSpeedPlus 90% = 136,363 B/µframe).
   - `AdaptiveFeedback`: Q16.16 fixed-point UAC2 asynchronous clock feedback adjustment with bounded drift clamping and fractional sample-frame accumulator.
   - Late/missed-frame retirement, underrun resync recovery (`on_sof_tick`), and jitter/drop/clamp telemetry (`IsocTelemetry`).
2. **`servers/sexusb/src/hid_descriptor.rs`** (`#![no_std]`, zero-heap, fixed-capacity):
   - `parse_hid_report_descriptor`: USB HID 1.11 short and long item parser decoding Main (`Input`, `Output`, `Feature`, `Collection`, `EndCollection`), Global (`UsagePage`, `LogicalMin/Max`, `ReportSize`, `ReportCount`, `ReportId`, `Push`, `Pop`), and Local (`Usage`, `UsageMin/Max`) items with bounded global (`MAX_GLOBAL_STACK = 8`) and collection (`MAX_COLLECTION_DEPTH = 8`) stacks.
   - `HidField` & `HidReportLayout`: bit-accurate layout extraction across Input/Output/Feature reports and Report IDs.
   - `extract_field_value`: bounds-checked little-endian bitfield reader supporting signed two's-complement sign extension and unsigned values across arbitrary unaligned bit offsets.
3. **Submodule Wiring (`servers/sexusb/src/usb.rs`)**:
   - Mounted `isoc_stream` and `hid_descriptor` as `pub mod` inside `servers/sexusb/src/usb.rs` right alongside `eject_guard`.
   - **`servers/sexusb/src/main.rs` remains 100% untouched** (SHA-256 self-wait pin preserved).

## Verification

| Check | Command | Result |
|---|---|---|
| Isochronous scheduler host tests | `rustc --edition=2021 --test servers/sexusb/src/isoc_stream.rs` | **6/6 PASS** |
| HID 1.11 parser host tests | `rustc --edition=2021 --test servers/sexusb/src/hid_descriptor.rs` | **4/4 PASS** |
| Bare-metal `sexusb` check | `cargo check -p sexusb --target x86_64-sex.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec` | **PASS (0 warnings in new modules)** |
| Self-wait SHA-256 pin gate | `python3 scripts/tests/test_self_wait_source.py` | **16/16 PASS** |

## Guardrail Confirmation

- `servers/sexusb/src/main.rs`: untouched.
- `servers/sexgpu-nv/`: untouched.
- Main repo `/Users/xmacbookm5/Projects/Sex`: untouched.
