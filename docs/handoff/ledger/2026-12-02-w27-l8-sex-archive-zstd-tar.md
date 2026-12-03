# Wave 27, Lane 8 — SexArchive Zero-Zip-Slip USTAR/PAX Tar & Safe Zip Engine

- **Branch**: `next-wave/w27-l8-sex-archive-zstd-tar`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite`
- **Write Scope**: `crates/sex-archive/src/{tar_ustar_pax.rs,zip_safe.rs,lib.rs}`, `docs/handoff/ledger/2026-12-02-w27-l8-sex-archive-zstd-tar.md`

## Summary of Changes

1. **Zero-Zip-Slip POSIX USTAR + PAX Tar Engine (`crates/sex-archive/src/tar_ustar_pax.rs`)**:
   - Implemented `#![no_std]` + `alloc` pure-Rust `TarBuilder`, streaming `TarReader`, `TarEntry`, `TarEntryKind::{Regular, Directory, Symlink}`, `TarPolicy`, and `TarError`.
   - Automatic PAX (`x`) extended header emission & parsing (`path=`, `size=`, `linkpath=`, `mtime=`) for paths exceeding USTAR `prefix`/`name` limits, non-ASCII names, or >8 GiB sizes, plus global PAX (`g`) support.
   - Exact 512-byte POSIX USTAR unsigned header checksum validation (`compute_header_checksum`).
   - Unconditional Zip-Slip path-traversal refusal via `validate_safe_archive_path` (rejects leading `/` or `\`, `..` components, NUL bytes, Windows drive prefixes, and empty paths) and `validate_safe_symlink_target` (rejects absolute/drive/NUL targets and any relative target escaping the extraction root).
   - Bomb guards enforcing `max_entry_bytes`, `max_total_bytes`, `max_entries`, and capped PAX header size.
   - Added 4 unit tests covering USTAR/PAX long-path + Unicode + symlink round-trip, header checksum mismatch rejection, Zip-Slip & escaping symlink rejection, and `max_total_bytes` bomb guard rejection.

2. **Safe Zip Engine (`crates/sex-archive/src/zip_safe.rs`)**:
   - Implemented `#![no_std]` + `alloc` pure-Rust `ZipWriter`, `ZipReader`, `ZipEntry`, `ZipCompression::{Stored, Deflate}`, `ZipPolicy`, and `ZipError`.
   - Locates EOCD (`PK\x05\x06`), parses Central Directory (`PK\x01\x02`) and Local File Headers (`PK\x03\x04`), and validates CRC32 on every extracted payload via `crc32fast`.
   - Enforces unconditional Zip-Slip refusal on both entry paths and Unix symlink targets (`S_IFLNK`).
   - Enforces anti-Zip-Bomb caps (`max_ratio`, `max_entry_bytes`, `max_total_bytes`, `max_entries`) at Central Directory open time and during actual `miniz_oxide::inflate::decompress_to_vec_with_limit` extraction to defend against lying headers.
   - Added 3 unit tests covering Stored + Deflate round-trip with CRC32 corruption detection, Zip-Slip & escaping symlink rejection, and Zip-Bomb ratio/entry/total size rejections.

3. **Module Exports (`crates/sex-archive/src/lib.rs`)**:
   - Exported `pub mod tar_ustar_pax;` and `pub mod zip_safe;`.

## Verification Results

- `cargo test --locked -p sex-archive`: **PASS**
  - **27/27 passed** (7 new unit tests in `tar_ustar_pax` + `zip_safe`, 20 existing integration tests in `tests/archive.rs`), 0 failed, 0 ignored, 0 new warnings.
- `cargo check --locked --no-default-features -p sex-archive`: **PASS** (0 warnings in `sex-archive`).
