# Qupid and BrootLite: media modules from the megawave branch

Ported from `backup/megawave/integrated` (fork point `236e25a3`) as a diff onto master. The modules
are `no_std` + `alloc`, declared in each program's `main.rs` and not called yet (each carries
`#![allow(dead_code)]`), so neither program behaves differently.

## What came over (module: wave, commit)

Qupid (`apps/play`):
- `queue_sync` play queue and sync: wave 7, `668fa0ae`
- `theater` Theater Mode controller: wave 8, `da6b9df8`
- `hls_dash` HLS/DASH manifest parsing and ABR, `spatial_audio` 5.1/7.1 binaural downmix:
  wave 11, `5d75a623`
- `cinema_receiver` SXCH v1 Cinema Mode receiver: wave 20, `c588c694`
- `dmabuf_4k60_bridge` frame-descriptor queue, A/V pacing and tone-map choice for a DMA-BUF
  cinema path: wave 36, `2bdc0479`

BrootLite (`apps/brootlite`):
- `catalog_rank` stream ranker and prefetcher: wave 7, `668fa0ae`
- `watchlist`: wave 8, `da6b9df8`
- `swarm_sched` piece scheduler, `addon_sandbox` add-on router, `smart_subs` subtitle matching:
  wave 12, `cf2aa8bc`
- `cinema_pipeline` SXCH v1 handoff: wave 21, `3e46da69`

Fuzz target `fuzz_brootlite_qupid_cinema` (includes the modules by `#[path]`; no new
dependencies) and its `[[bin]]` entry.

## Left out

- `brootlite/src/theater_handoff.rs` (wave 36, `f8c66eaf`): its capability token used a
  home-made FNV-based MAC that can be forged from one valid token (review finding). It should come
  back using a standard HMAC (for example `hmac` + `sha2`, already in `Cargo.lock`).
- Font-pool changes (waves 37+, `700f2ed9`, `1f932a84`): `Cargo.toml` `sex-font`
  `default-features = false`, `brootlite/src/draw.rs`, `play/src/captions.rs`,
  `play/src/library.rs` and the font lines in `play/src/main.rs`. They need `sex-font`'s
  `FontPoolClient`, which isn't on master.
- The one call into the new code: BrootLite sorting fetched streams with
  `catalog_rank::StreamRanker` before showing them. It changes what the user sees, so it should
  come as its own change checked on the x17.
- Fuzz targets mixed with other lanes: `fuzz_qupid_tether_fetch_brootlite` (Tether),
  `fuzz_ga_wire_protocols` (Kaleidoscope, Spindle, sex-pkg).

## Reworded

- `dmabuf_4k60_bridge.rs` header: "Zero-Copy DMA-BUF Cinema Pipeline" bridging to "SexDisplay's
  zero-copy 4K60 HDR10 scanout pipeline" -> a "DMA-BUF cinema pipeline model" that validates and
  queues frame descriptors, doesn't map or copy buffers, and isn't called by Qupid yet.
- `hls_dash::resolve_uri` resolves root-relative (`/seg.ts`) and scheme-relative (`//host/seg.ts`)
  references against the base URL (review fix, with a test). The fuzz target truncates its strings
  on character boundaries.
- `cinema_pipeline.rs`: "100% compatible with Qupid" -> "same wire format as Qupid".

## Tests run

- Each module's unit tests, `rustc --edition=2021 --test -D warnings <module>.rs` (the programs
  have no host test target): Qupid 17 + 26 + 5 + 6 + 5 + 5, BrootLite 3 + 4 + 25 + 5 + 5 + 3,
  all pass.
- Release builds of `qupid` and `brootlite` for `x86_64-sex-app.json`: build, no new warnings;
  `scripts/key_bytes.py` passes on brootlite.
- `fuzz_brootlite_qupid_cinema` compiles (scratch crate with `libfuzzer-sys`).
