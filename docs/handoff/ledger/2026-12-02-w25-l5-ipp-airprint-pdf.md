# Wave 25 Lane 5 — IPP Everywhere / AirPrint Protocol & Print Spooler

- **Date**: 2026-12-02
- **Branch**: `next-wave/w25-l5-ipp-airprint-pdf`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l5-collar-bell-sext`
- **Scope**: `crates/sex-print/`

## Summary

Added two `#![no_std]` + `alloc` modules to `crates/sex-print` and exported them from `crates/sex-print/src/lib.rs`:

1. **`crates/sex-print/src/ipp_everywhere.rs`**:
   - RFC 8010/8011 IPP Everywhere & AirPrint binary wire codec: `IppMessage`, `IppOp::{PrintJob, ValidateJob, CreateJob, SendDocument, GetPrinterAttributes, GetJobAttributes, CancelJob}`, `IppStatus`, `IppAttrGroupTag`, `IppAttrGroup`, `IppAttr`, and `IppValue::{Integer, Boolean, Enum, Keyword, Text, Name, Uri, NaturalLanguage, Charset, MimeMediaType}`.
   - Strictly bounds-checked `IppMessage::decode` with zero panics on truncated, malformed, invalid-UTF-8, orphan-value, or invalid-length inputs, plus request builders (`build_print_job`, `build_validate_job`, `build_create_job`, `build_send_document`, `build_get_printer_attributes`, `build_get_job_attributes`, `build_cancel_job`).
   - mDNS `_ipp._tcp` TXT-record capability parser (`PrinterCapabilities`, `PaperSize`) supporting both `key=value` string slices and RFC 6763 length-prefixed wire RDATA (duplex, color, PDF / PWG-Raster / AirPrint URF support, `PaperMax` / `media` paper sizes).

2. **`crates/sex-print/src/spool_queue.rs`**:
   - Priority-queued print job spooler (`PrintSpooler`, `PrintJob`, `JobState::{Pending, Processing, Held, Completed, Canceled, Aborted}`).
   - `PrintOptions` with `DuplexMode`, `ColorMode`, validated `copies`, and 1-based page-range parser (`parse_page_ranges`, `expand_page_ranges`) handling specifications such as `"1-3,5,8-10"`.
   - Exponential retry backoff (`RetryPolicy`) for transient failures (`SpoolFailure::{PrinterBusy, OutOfPaper, PaperJam, PrinterOffline, MediaEmpty}`), immediate abort on `SpoolFailure::Fatal`, hold/resume transitions, clean cancellation, and archived job history + structured `AuditEntry` log.

## Verification

- `cargo test --locked -p sex-print`: **28 passed, 0 failed** (0 new warnings)
  - `src/lib.rs` unit tests: **17 passed, 0 failed** (9 new tests across `ipp_everywhere` and `spool_queue`)
  - `tests/goldens.rs`: **11 passed, 0 failed**
- `cargo check --locked -p sex-print`: passed cleanly (`#![no_std]` + `alloc`).
