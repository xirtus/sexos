# x17 next graphics gate: fresh R535 C56F allocation

The v288 x17 boot acknowledged a fresh `FERMI_VASPACE_A` and the R535
`COPY_SERVER_RESERVED_PDES` control with status zero. The local table pages
remained owned and intact; the zero PD1[8] word is expected for this R535
adoption path. It did not allocate a GR channel or prove an installed PDB.
See `X17_GA104_V288_FRESH_VAS_READBACK_2026_12_04.md` for source and raw
evidence references.

The existing `diagnostic-gr-golden-fresh-c56f` feature is the next bounded
hardware gate. It starts from a fresh GPU boot, opens a retained RM
root/device/subdevice, stages the golden local-VRAM VAS and control, then
allocates only privileged golden C56F. It polls GSP events and checks RTX
VT-d counters afterward. It does not bind, schedule, promote, initialize
C797, or publish a GPFIFO entry. All channel and VAS backing remains pinned
through the diagnostic park.

This branch adds full 392-byte request and bounded reply capture at the C56F
allocation call. Both frames are logged in 16-byte rows with offsets, alongside
the correlated status, parameter-size, and changed-word summary. If firmware
returns more than 392 bytes, the log reports the full wire length and marks
the captured prefix incomplete. The raw rows enable a byte-level comparison
with the Void R535 oracle and make a rejected allocation diagnosable without
another blind boot.

Build the GPU ELF from this branch with:

```sh
RUSTFLAGS='-C relocation-model=pic -C link-arg=-pie' cargo build --locked \
  --release --target x86_64-unknown-none -p sexgpu-nv --no-default-features \
  --features diagnostic-gr-golden-fresh-c56f
```

Use the ordinary signed A/B overlay workflow on a known-good x17 parent
image. This branch does not deploy to hardware. Accept the gate only if the
fresh VAS and control receipts remain correlated and status zero, the C56F
reply correlates to the requested client/device/handle/class with status
zero, returned backing fields match except R535-owned `cid` and internal
group outputs, GSP reports no fault, and RTX VT-d counters remain zero.
Save the raw serial log and hashes privately. A successful allocation still
does **not** prove a GPU walk of the installed PDB; promotion and a bounded
GR fetch are separate gates.

Host verification: five `gr_alloc_telemetry_tests` passed on
`aarch64-apple-darwin`; the `diagnostic-gr-golden-fresh-c56f` release ELF
built for `x86_64-unknown-none`. No x17 test has run from this branch.
