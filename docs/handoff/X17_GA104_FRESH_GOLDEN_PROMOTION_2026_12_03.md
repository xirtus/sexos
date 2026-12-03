# x17 fresh-client golden GR promotion diagnostic

The default-off `diagnostic-gr-golden-fresh-promotion` feature extends the
existing fresh-VAS diagnostic. It uses a separate R535 ROOT/DEVICE/
SUBDEVICE tree, allocates `FERMI_VASPACE_A`, hands the verified local-VRAM
directory image to GSP with `COPY_SERVER_RESERVED_PDES`, then admits that
same VAS into the retained golden-context owner. It allocates an unscheduled
privileged C56F without an explicit bind or schedule RPC, sends the nine-entry `GPU_PROMOTE_CTX`, and, only after a
correlated success, initializes and frees the temporary C797 object. It
never publishes GPFIFO, dispatches a shader, draws, or changes the display.

The ordering follows Nouveau v6.13 R535's per-VMM client and golden channel
path. KGR extents flagged for initialization and the full channel backing are
zeroed and read back **before** the VAS is published to GSP. The diagnostic checks the GSP event/fault state after
channel allocation and before promotion. Every RM tree, VAS directory,
context extent, channel backing and table image remains in scope through
`park()`, including after an uncertain reply; no retry or drop-time FREE is
attempted.

## Host gate

Integration source: `89c8f5e70` on `codex/ga104-compute-graphics-integration`.
`cargo check --locked -p sexgpu-nv --target x86_64-unknown-none
--no-default-features --features diagnostic-gr-golden-fresh-promotion` passed.
The release x86-64 static PIE linked with `RUSTFLAGS='-C relocation-model=pic
-C link-arg=-pie'`; `cargo test --locked -p sex-gpu-nv --lib` passed 115 tests.
The previous `diagnostic-gr-golden-fresh-vas` feature still compiles. An
independent code review found and verified fixes for three pre-commit issues:
owner scope, KGR zeroing order and the pre-promotion GSP fault gate. These
checks establish source and host build validity only.

## Physical gate

First preserve the existing original v8 R535 `boot.bin` and obtain a new
same-boot fn103 ALLOC / fn10 FREE lifecycle trace. The v8 export has the
successful nine-entry request but does not resolve two same-client/handle VAS
roots. Compare the request and reserved-PDE exchange with SexOS. Verify the
fresh-VAS-only signed diagnostic on x17 before extending it to promotion.
The signed image for this feature has **not** been staged or run.

For a later one-shot x17 run, retain the signed image hash, exact source
revision, complete serial log and VT-d/GSP fault counters. Require, in order:

1. First GA104 GPU epoch, qualified host VRAM, disjoint boot framebuffer,
   zero initial faults, and `phase=golden_zero verified=1 pre_vas=1`.
2. Correlated fresh RM tree, 132 locally staged/read-back table pages, full
   zero-status 208-byte `COPY_SERVER_RESERVED_PDES` exchange, verified
   post-control page image with changes confined to the expected PD1 slot,
   and clean event/VT-d state.
3. `phase=golden_vas admitted=1` with the same fresh client and VAS handle;
   a C56F allocation receipt with size, status and parameter differences,
   plus a clean event drain. No explicit bind or schedule RPC is issued;
   channel scheduling state is not proven by this run.
4. All 35 ordered 16-byte `promotion_request_row` records, a 560-byte
   request, and a correlated zero-status promotion marker for the same client/channel.
   Compare exact and normalized bytes against the Linux golden pair; a
   status-31 reply is still a failure and does not authorize C797.
5. Correlated C797 initialization marker and FREE receipt, clean final faults and the
   terminal `context=promoted c797=initialized submission=none` marker.

Stop on the first incomplete or mismatched receipt, keep all backing in the
parked epoch, and do not infer a unique Linux VAS root from client and handle
matching alone. This diagnostic does not prove a compute fence, pixel output,
HDMI, or same-boot crash recovery.

After v179, the default-off `diagnostic-gr-golden-fresh-c56f` feature added
at `1bf6e4c77` provides a smaller parked run. It retains the fresh VAS and
backing through channel allocation, checks RM events and VT-d, and stops
before promotion. Its terminal marker explicitly says `pdb=unverified`:
the correlated ALLOC reply does not prove which instance or subcontext PDB
the GPU selected. The full promotion feature still has no park boundary
between successful channel allocation and promotion. Serial output is
insufficient to reconstruct complete raw C56F, promotion reply, or C797
allocation bodies.

## Ordinary C56F stop after fresh promotion

The default-off `diagnostic-compute-gr-fresh-c56f` feature uses the same
fresh golden setup and continues only after successful promotion, temporary
C797 initialization and FREE, and clean fault checks in the same boot.
The service checks for pending GSP faults and event saturation before
C797 ALLOC and before FREE. One epoch-wide allocator reserves the fixed
golden GR0 CHID 0 before golden ALLOC and holds its USERD key alongside
the child's distinct key. The child path confirms that R535 advertises
C56F and C7C0, reserves GR0 CHID 32, and checks that its CHRAM slot is
empty. It then stages a separate ordinary
VMM under child RM client `0xc1d00003`. The child borrows the golden
global extents and has separate MAIN/PATCH, command and channel DMA, and
local-VRAM directories. It uses the ordinary FIFO method buffer size
queried at runtime. The pinned source and captures for these choices are
in the [fresh RM tree audit](X17_GA104_GOLDEN_FRESH_RM_GAP_2026_12_03.md)
and the [compute admission handoff](X17_GA104_COMPUTE_ADMISSION_2026_12_03.md).

The service verifies all 132 child table pages before handing them to
`COPY_SERVER_RESERVED_PDES`. It verifies them again after the correlated
reply, allowing only the server-owned PD1 word to change. After a second
empty-slot check, it sends one ordinary C56F ALLOC under the child device.
The terminal `[nvidia.compute.fresh_c56f]` receipt requires correlated
allocation and 250 ms of clean RM events and VT-d counters. It records the
child client, VAS and channel handles, requested runlist and CHID, and
post-allocation raw CHRAM word. `pdb=unverified c7c0=unallocated
submission=none` defines the stop point. There are no child BIND,
SCHEDULE, PROMOTE_CTX, or C7C0 ALLOC RPCs and no GPFIFO publication.
Every error parks with the GPU epoch and its backing retained.

Require a successful physical v181 fresh golden promotion receipt before
using this build for child validation. A correlated ordinary allocation and a
raw CHRAM value leave the installed RAMIN/PDB and actual channel execution
unproven. The host constructibility check uses the modeled x17 KGR sizes
with both coherent command leaves and privileged local context leaves
under the reserved-PDE hierarchy.
