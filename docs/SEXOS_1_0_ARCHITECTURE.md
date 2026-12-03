# SexOS 1.0 RC — Executive Architecture Atlas

> **Release Candidate Architecture Reference (Waves 1–29)**
> Grounded in live repository telemetry (`docs/perf/EFFICIENCY_REPORT.md`, `docs/perf/COMPETITIVE_MATRIX.md`, `docs/perf/FORMAL_PROOFS.md`, and `docs/DESIGN_GUARDRAILS.md`).

SexOS 1.0 RC is a **Single-Address-Space Operating System (SASOS)** microkernel written in `#![no_std]` Rust. Rather than inheriting POSIX ambient authority, multi-address-space `CR3` churn, or monolithic ring-0 driver trees, SexOS isolates every server, driver, and application inside hardware-enforced **Intel PKU (`PKRU`) protection organs** and **PCID protection views**, mediated exclusively by unforgeable **capabilities** and lock-free **zero-copy PDX IPC**.

---

## 1. System Topology

```mermaid
flowchart TD
    HW["Hardware Layer (x86_64 CPU, PKU/PCID, VT-x/SVM, IOMMU, NVMe, GPU, NIC, USB4)"]

    subgraph RING0["Ring 0 — SexOS Microkernel (23,455 / 24,700 lines · Kernel=GREEN)"]
        K_MEM["SASOS Frame & PCID Views (views.rs, pku.rs, smap.rs)"]
        K_CAP["Capability Engine & 16-Slot CapFastCache (cap_fast_cache.rs)"]
        K_IPC["PDX IPC v2 Endpoints, Notifications & Deadline Scheduler"]
        K_VM["Drag Hardware Isolation (vmx.rs, svm.rs, SYS_VM)"]
        K_DEV["PCIe Enumeration, Native Hot-Plug & IOMMU Leases"]
    end

    subgraph CORE["Ring 3 — Core Capability Servers (8/8 Decomposed · 306 Modules · GREEN)"]
        COLLAR["collar (Capability Firewall + AI Taint Guard)"]
        FILES["sexfiles (AEAD + LZ4 + B+Tree + SXFV FDE + MirrorPool + X9 VFS)"]
        NET["sexnet (WireGuard + DoH/DoQ + CoDel QoS + TLS/QUIC)"]
        DISP["sexdisplay (Liquid Glass + HDR10 + VRR + SharedFontPool SXFP)"]
        SILK["silk-shell (OobeWizard + A/B hotswap + Semantic Spotlight + Atlas)"]
        BELL["sexbell (FIR Convolver + Q15 DSP + Audio Routing)"]
        HW_SRV["Device Servers: sexdrive · sexacpi · sexinput · sexusb · cufflinks · patchwork"]
    end

    subgraph FABRIC["Cross-Machine X9 & Tether Fabric"]
        X9["X9 Wire Protocol (SXP9 32B Header · Compound Batches · SXUI · SXRO)"]
        SXCN["Continuity Protocol (SXCN v1 72B Header · Universal Clipboard & DnD)"]
    end

    subgraph UI["Presentation & Shared Memory Layer"]
        WEFT["Weft UI Toolkit (5 Curated Themes · silk-client ZcChannel)"]
        FONTS["SharedFontPool (SXFP v1 · 28 Clients · ~244.9 MiB Saved · Fonts=GREEN)"]
    end

    subgraph APPS["Flagship Applications & Local AI"]
        WEB["Kaleidoscope Web Engine (sex-web, sex-js, sex-html, sex-gl, sex-codecs)"]
        STUDIO["Creative Studio: Splicy (Scarlet AI) · Polyamour (3D) · Moan (DAW) · Qupid · BrootLite"]
        PROD["Productivity: Spindle (sex-vt) · Assuit · Spreadeagle · Vellum (PDF) · Jot"]
        AI["Local AI Stack: Vegavis (GGUF v3 · Paged KV-Cache · HNSW · Whisper STT · Formant TTS)"]
    end

    HW --> RING0
    K_IPC --> CORE
    K_CAP --> COLLAR
    K_DEV --> HW_SRV
    K_MEM --> DISP
    CORE --> FABRIC
    DISP --> WEFT
    DISP --> FONTS
    SILK --> WEFT
    WEFT --> APPS
    FONTS --> APPS
    X9 --> SILK
    SXCN --> SILK
    COLLAR -.->|"Zero-Privilege Policy"| APPS
```

---

## 2. Microkernel & Zero-Copy IPC

Per [`docs/DESIGN_GUARDRAILS.md`](./DESIGN_GUARDRAILS.md), ring 0 retains **mechanism only** — zero device drivers, zero filesystems, zero network stacks, zero AML interpreters, and zero POSIX/Linux-shaped syscalls (`fork`, `exec`, `ioctl`, `errno`, or ambient file descriptors).

| Metric / Mechanism | Implementation | Live Status / Evidence |
| :--- | :--- | :--- |
| **Kernel Line Budget** | `kernel/src/` (`135` `.rs` files, `#![no_std]`) | **23,455 / 24,700** non-blank lines (`94.96%`, **1,245** lines headroom · **Kernel=GREEN**) |
| **Capability Fast Path** | `kernel/src/cap_fast_cache.rs` (`CapFastCache`) | 16-entry direct-mapped `O(1)` per-CPU cache (`24 B` `CapCacheEntry`), zero heap, wrapping `u64` epoch bulk invalidation |
| **Zero-Copy Shared-Memory IPC** | `crates/silk-client/src/zc_transport.rs` (`ZcChannel`) | 64-byte cache-line-isolated SPSC ring, 56-byte `#[repr(C)]` `ZcDescriptor` (up to 4 scatter/gather segments), vectored `push_batch`/`pop_batch` (up to 16 descriptors), coalesced doorbells |
| **IPC v2 & Fast Handoff** | `kernel/src/ipc_v2/`, `kernel/src/ipc/recv.rs`, `kernel/src/scheduler_deadline.rs` | Endpoint, one-shot reply, and notification objects over v2 capabilities; register-passed call/reply fast path; bounded EDF deadline scheduler |
| **Hardware Isolation & CPU Hardening** | `kernel/src/pku.rs`, `kernel/src/views.rs`, `kernel/src/smap.rs`, `crates/sex-pdx/` | Intel PKU (`PKRU`) organs, PCID protection views, SMAP enforcement, DF-clear on interrupt entry, and **6,253.2 MB/s** (`6.25 GB/s`) SWAR ELF opcode verification refusing unprivileged `WRPKRU` |
| **Hardware Virtualization (Drag)** | `kernel/src/vmx.rs`, `kernel/src/svm.rs` (`SYS_VM`) | Minimal Intel VT-x (EPT) and AMD SVM (NPT/VMCB) mechanism powering Crossdress compatibility cells with zero guest OS |

---

## 3. Core Capability Servers

All 8 audited core servers are decomposed below the 5,000-line watchlist threshold (**306** `.rs` modules, **184,947** lines total, **84** `#![no_std]` modules, **35** zero-heap/zero-copy modules, **7** SIMD/SWAR modules, **8** bounded cache/pool/ring modules — **GREEN** in [`EFFICIENCY_REPORT.md`](./perf/EFFICIENCY_REPORT.md)).

### Primary System Servers

- **`sexdisplay` (`servers/sexdisplay`, 67 modules · 37,054 lines):**
  - Liquid-glass compositor (`liquid_glass.rs`, `glass.rs`) achieving **0.51 ms** 1080p SIMD alpha-over (2.56× vs scalar) and **4.29 ms** 2-pass glass blur (1.87× vs scalar).
  - HDR10 / wide-gamut pipeline (`hdr_gamut.rs`), variable refresh rate pacing (`vrr_pacer.rs`), and read-only **`SharedFontPool` (`SXFP` v1)** backing 28 deduplicated client apps (**~244.93 MiB** saved, **Fonts=GREEN**).
- **`silk-shell` (`servers/silk-shell`, 104 modules · 65,295 lines):**
  - Desktop compositor shell, Atlas workspace manager, declarative `BootProfile` (`boot_policy.rs`), 60-second **`OobeWizard`** and graphical **A/B `hotswap` rollback** (`oobe_wizard.rs`), **Semantic Spotlight** (`semantic_spotlight.rs`), `ScratchpadManager` (`scratchpad.rs`), `clipboard_history.rs`, and `x9_continuity.rs`.
- **`sexfiles` (`servers/sexfiles`, 70 modules · 38,643 lines):**
  - Capability-scoped **`X9` VFS** (`x9_vfs.rs`), extent-based **`extent_btree.rs`**, AEAD encrypted extents (`crypto_extent.rs`) with LZ4 compression, **`SXFV` v1** Full-Disk Encryption vault (`fde_vault.rs`, Argon2id-lite/TPM2 PCR sealing, up to 8 keyslots), and **`mirror_raid.rs` (`MirrorPool`)** redundancy.
- **`sexnet` (`servers/sexnet`, 33 modules · 21,982 lines):**
  - Userspace TCP/IP, TLS 1.3, QUIC, **`wireguard_fast.rs`** WireGuard VPN, **`doh_doq.rs`** DNS-over-HTTPS / DNS-over-QUIC, and **`qos_shaper.rs`** CoDel active queue management.
- **`sexbell` (`servers/sexbell`, 15 modules · 9,279 lines):**
  - Real-time `#![no_std]` audio server with FIR convolver (`convolver.rs`), fixed-point **Q15 DSP** (`dsp.rs`), bus compressor (`compressor_bus.rs`), and Bluetooth audio handoff (`bt_audio` shared region with Cufflinks).
- **`collar` (`servers/collar`, 10 modules · 6,265 lines; `crates/sex-collar`):**
  - Zero-privilege capability firewall replacing ambient root accounts. Brokers explicit human-confirmed rights for `graft`, `prune`, `hotswap`, and `Reboot`.
  - **`ai_agent_guard.rs`:** Monotonic prompt-taint tracking (`TaintLevel::UntrustedExternal` blocks silent `NetworkEgress` and destructive `SystemPrune`), per-session action/rate budgets (`DEFAULT_MAX_SESSION_ACTIONS = 64`, `DEFAULT_MAX_SESSION_WRITES = 16`, `DEFAULT_MAX_SESSION_EGRESS = 8`), and LIFO 1-click **`ActionUndoJournal`** rollback.

### Hardware & Platform Services

| Service | Location | Responsibility |
| :--- | :--- | :--- |
| **`sexdrive` & BDSM** | `servers/sexdrive`, `apps/sexdrive`, `crates/sex-disk`, `crates/sex-vmd` | Native NVMe, AHCI, and Intel VMD storage drivers plus Block Device Storage Manager |
| **`sexacpi`** | `servers/sexacpi` | Ring-3 ACPI AML interpreter, thermal/power events, and `_CST` C-state reporting (zero AML in ring 0) |
| **`sexinput`** | `servers/sexinput` | HID keyboard/mouse/touchpad, multi-touch gestures (`gestures.rs`), and chord engine (`chord_engine.rs`) |
| **`sexusb`** | `servers/sexusb` | xHCI USB host stack, isochronous streaming (`isoc_stream.rs`), and USB4/Thunderbolt tunneling (`thunderbolt.rs`) |
| **`cufflinks`** | `servers/cufflinks`, `crates/sex-bt` | Bluetooth HCI, SDP, AVDTP, and SBC audio streaming paired with `sexusb` and `sexbell` |
| **`patchwork`** | `apps/store`, `servers/sexshop`, `crates/sex-pkg` | Signed `SEXPKG01` Ed25519 package store; packages request grants in manifests and are applied via `graft` / removed via `prune` |

---

## 4. Kaleidoscope Pure-Rust Web Engine

**Kaleidoscope** (`apps/kaleidoscope`, `apps/web`) eliminates the C++ Blink/WebKit/Gecko attack surface with a modular, memory-safe Rust browser stack:

| Crate | Role |
| :--- | :--- |
| `crates/sex-js` | Bytecode VM (`fast_vm.rs`) and hidden-class inline caches (`shape_ic.rs`) |
| `crates/sex-html` | `#![no_std]` + `alloc` HTML5 tokenizer, tree builder, and DOM |
| `crates/sex-web` | `PagePipeline`, zero-alloc `DomainBlocker` + `SiteCompatRules`, Reader Mode (`reader_mode.rs`), bounded LRU `AssetCache` (304 ETag), YouTube/MSE conquest (`yt_compat.rs`, `mse_buffer.rs`) |
| `crates/sex-gl` | WebGL / GPU command translation |
| `crates/sex-codecs` | Pure-Rust image, audio, and video decoders |
| `crates/sex-webaudio` | Web Audio API DSP graph |
| `crates/sex-canvas` | 2D Canvas rasterization |
| `crates/sex-http` | HTTP/1.1, HTTP/2 & HTTP/3 multiplexing (`h2_h3_mux.rs`), SSE & WebTransport (`sse_webtransport.rs`) |
| `crates/sex-font` | Glyph shaping & zero-copy `SharedFontPool` (`SXFP` v1) client |

Kaleidoscope hands off native video streams directly to **Qupid** (`apps/play`) over the validated **`SXCH` v1** binary cinema protocol (`apps/kaleidoscope/src/cinema_bridge.rs`), bypassing heavy JS video players.

---

## 5. Creative Studio & Productivity Suite

SexOS ships an integrated, zero-Electron creative and productivity suite with deterministic binary interchange formats between studio apps:

### Creative Studio
- **Splicy (`apps/splicy`) × Scarlet AI:** Non-linear video editor with DaVinci-style node color grading (`node_color_grade.rs`), real-time video scopes (`video_scopes.rs`), HDR/Log pipeline (`hdr_log.rs`), optical retiming (`optical_retime.rs`), multicam (`multicam.rs`), Scarlet AI routing (`ai_router.rs`, `local_ai_captions.rs`, `dub_lipsync.rs`), `SXMG` v1 motion-graphics import (`motion_import.rs`), and `SXST` v1 audio stem round-trip (`stem_roundtrip.rs`).
- **Polyamour (`apps/polyamour`, `crates/sex-3d`):** 3D modeling, PBR shading (`pbr.rs`), Catmull-Clark SubD (`subdiv_catmull.rs`), CSG booleans (`boolean_csg.rs`), geometry nodes (`geo_nodes.rs`), path tracer + À-Trous denoiser (`path_tracer.rs`, `denoise_atrous.rs`), glTF I/O, and **`SXMG` v1** animated lower-third / motion-graphics export (`motion_export.rs`) to Splicy.
- **Moan (`apps/moan`, `crates/moan-core`, `crates/moan-modular`):** Native DAW featuring Wavetable & FM synthesis (`wavetable_fm.rs`), Ableton-style Session Launcher (`session_launcher.rs`), SMPTE timecode chase-lock (`smpte_sync.rs`), loudness-normalized mastering (`mastering_chain.rs`), and **`SXST` v1** multi-stem exchange (`stem_exchange.rs`) with Splicy.
- **Qupid (`apps/play`) & BrootLite (`apps/brootlite`):** Qupid is the native media player & library receiving **`SXCH` v1** handoff packets (`cinema_receiver.rs`); BrootLite provides Stremio v3 / Swarm P2P / Kodi media discovery and emits wire-identical **`SXCH` v1** bundles (`cinema_pipeline.rs`) to Qupid.

### Productivity Suite
- **Spindle (`apps/spindle`, `crates/sex-vt`):** Flagship terminal and command surface rendering a full 160×48 frame in **1.52 ms** (`1.70 ms` with ligatures; `<= 8.0 ms` budget).
- **Assuit (`apps/assuit`):** Native word processor supporting `.docx`, `.doc`, `.odt`, `.rtf`, `.html`, `.md`, `.txt`, and PDF export.
- **Spreadeagle (`apps/spreadeagle`):** Native spreadsheet engine supporting `.xlsx`, `.xls`, `.ods`, `.csv`, `.tsv`, and formula evaluation.
- **Vellum (`apps/pdf`, `crates/vellum-edit`):** Pure-Rust PDF viewer & editor rendering 1080p warm-cache pages in **20.00 ms** (`< 50 ms` budget) with zero Poppler/PDFium C++ attack surface.
- **Jot (`apps/jot`):** Fast, distraction-free native notepad (the one canonical plain-name app per `DESIGN_GUARDRAILS.md` §6).

---

## 6. Local AI Stack & Cross-Machine X9 Fabric

### Local AI Stack
All local inference runs strictly within capability-bounded userland organs supervised by Collar's `AiAgentGuard`:
- **Model Loader (`apps/vegavis/src/gguf_loader.rs`):** Bounds-checked, panic-free **GGUF v3** parser with quantized matmul (`quant_matmul.rs`), context budgeting (`context_budget.rs`), and tool planning (`tool_planner.rs`).
- **Paged KV-Cache (`crates/gemini-client/src/kv_cache_flash.rs`):** Flash-attention style paged KV-cache and local transformer runtime (`local_transformer.rs`).
- **HNSW Semantic Index (`apps/files/src/vector_index.rs`, `apps/files/src/spotlight_recall.rs`):** On-device vector recall powering Silk Shell's Semantic Spotlight.
- **Speech & Voice (`crates/sex-speech/src/whisper_decoder.rs`, `crates/sex-voice/src/tts_synthesizer.rs`, `apps/whisper-voice`):** Local Whisper STT decoder and Formant TTS synthesizer for dictation, Splicy captions, and the Whisper screen reader.

### Cross-Machine X9 & Continuity Fabric (`apps/tether`)
- **`SXP9` Wire Protocol (`apps/tether/src/x9_proto.rs`):** 32-byte little-endian `FrameHeader` (`*b"SXP9"`, 1 MiB max payload) supporting **compound batches** (1 RTT instead of 3 RTTs), presentation-only **`SXUI`** scene transport (enforcing zero `PKU_HANDOFF` mixing), and **`SXRO`** remote render offload (`render_offload.rs`).
- **`SXCN` v1 Continuity (`apps/tether/src/continuity_dnd.rs`, `servers/silk-shell/src/x9_continuity.rs`):** 72-byte 8-byte-aligned header (`*b"SXCN"`, 512 KiB max payload) encapsulated over `SXP9` `STREAM_CONTINUITY` for universal cross-machine clipboard and drag-and-drop with Collar trust gating.

### Canonical Binary Protocol Magic Registry

| Magic | Version | Header / Max Size | Role & Source |
| :---: | :---: | :--- | :--- |
| **`SXP9`** | v1 | 32 B header / 1 MiB payload | Cross-machine X9 wire framing, compound batches, `SXUI` & `SXRO` (`apps/tether/src/x9_proto.rs`) |
| **`SXCN`** | v1 | 72 B header / 512 KiB payload | Universal clipboard & drag-and-drop continuity (`apps/tether/src/continuity_dnd.rs`) |
| **`SXCH`** | v1 | 32 B min / 64 KiB max | Cinema handoff from Kaleidoscope & BrootLite to Qupid (`apps/brootlite/src/cinema_pipeline.rs`, `apps/kaleidoscope/src/cinema_bridge.rs`) |
| **`SXMG`** | v1 | Little-endian bundle + checksum | 3D animated lower-third & motion-graphics exchange Polyamour → Splicy (`apps/polyamour/src/motion_export.rs`) |
| **`SXST`** | v1 | Little-endian stem package + manifest | Multi-stem loudness-normalized audio exchange Splicy ↔ Moan (`apps/moan/src/stem_exchange.rs`) |
| **`SXFV`** | v1 | Compact FDE header (up to 8 keyslots) | SexFiles Full-Disk Encryption vault header (`servers/sexfiles/src/fde_vault.rs`) |
| **`SXFP`** | v1 | FNV-1a verified read-only pool | `SharedFontPool` zero-copy font region (`crates/sex-font/src/shared_pool.rs`) |

---

## 7. Assurance, Verification & Release Benchmarks

SexOS 1.0 RC enforces continuous formal verification, fuzzing, and performance regression gates in CI (`.github/workflows/assurance.yml`):

| Assurance Pillar | Measured Result | Source Artifact |
| :--- | :--- | :--- |
| **Formal Invariant Proof Suites** | **8 / 8 suites PASS** (**162 / 162 proofs**, `0` failed, `42.22s` wall-clock): `kernel-invariants` (5), `zc-transport` (20), `sexfiles-aead-btree` (43), `patchwork-delta-trust` (34), `sexnet-security` (30), `collar-zero-trust` (7), `web-origin-isolation` (16), `wasm-guard-elision` (7) | [`docs/perf/FORMAL_PROOFS.md`](./perf/FORMAL_PROOFS.md) |
| **Continuous Parser Fuzzing** | **63** CI fuzz bins, **89 / 89** seeded libFuzzer targets (`279` corpus seeds) spanning TLS, WireGuard, SSH, HTML, Web, Font, FDE (`SXFV`), Office, and Media | [`docs/perf/COMPETITIVE_MATRIX.md`](./perf/COMPETITIVE_MATRIX.md) |
| **Unified Next-Wave Gate Suites** | **17 / 17 suites PASS** (`149 / 149` tests) + Loom interleavings & Kani bounded proofs | [`docs/perf/COMPETITIVE_MATRIX.md`](./perf/COMPETITIVE_MATRIX.md) |
| **Resource Efficiency Audit** | **3 / 3 GREEN** (`Servers=GREEN`, `Kernel=GREEN` 23,455/24,700, `Fonts=GREEN` 28 clients / ~244.9 MiB saved) | [`docs/perf/EFFICIENCY_REPORT.md`](./perf/EFFICIENCY_REPORT.md) |
| **Compute & Cache (Climax)** | **106.3%–365.8%** of Linux on identical `#![no_std]` Rust kernels (geomean **113.0%** compute, **155.2%** cache; L3 Sattolo **365.8%**) | [`docs/perf/COMPETITIVE_MATRIX.md`](./perf/COMPETITIVE_MATRIX.md) |
| **Desktop & Load-Path Latency** | `sexdisplay` 1080p alpha-over **0.51 ms** · glass-blur **4.29 ms** · `sex-vt` **1.52 ms** · Vellum PDF **20.00 ms** · `sex-pdx` SWAR ELF scan **6.25 GB/s** | [`docs/perf/COMPETITIVE_MATRIX.md`](./perf/COMPETITIVE_MATRIX.md) |
