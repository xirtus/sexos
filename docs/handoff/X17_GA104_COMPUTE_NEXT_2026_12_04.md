# x17 GA104: next compute and graphics hardware gate

The working CE2 copy and HDMI desktop do not establish GR or shader execution.
The fresh-child compute and graphics images in the v179–v192 handoff are
host-verified, but the recorded physical ladder has not reached its first
fresh VAS receipt. The next x17 test should therefore stop at the existing
`diagnostic-gr-golden-fresh-vas` feature. It publishes no GPFIFO entry.

The feature inherits `diagnostic-ga104-flush-page` and
`diagnostic-boot-vtd-samples` through `diagnostic-gr-preflight`. Those
prerequisites matter: v153's GR attempt omitted them and stopped on page-zero
VT-d faults. Require zero faults before and after the VAS handoff.

At source `ac062127d`, the current freestanding GPU build passed with only
`diagnostic-gr-golden-fresh-vas` enabled. Its ELF is
`/tmp/sexos-ga104-compute-next-target/x86_64-unknown-none/release/sexgpu-nv`
with SHA-256
`c807a422c7fae6999aae296fc2613f0a316d595112af3de0162b2eebbd46025f`.
The key-byte scan passed. The 55 serial receipt tests passed. This is a host
artifact, not a signed x17 image or hardware result; sign a new monotonically
numbered A/B image against an accepted parent before use.

For the physical receipt, require a fresh GPU epoch, a correlated RM client,
device and subdevice tree, a local-VRAM VAS allocation, 132 PRAMIN-verified
table pages, the complete 208-byte request and reply for
`COPY_SERVER_RESERVED_PDES` (`0x90f10106`), status zero, a clean GSP event
window and zero VT-d faults. Preserve the raw 13 × 16-byte rows for each side.
The terminal marker is `complete capture=verified backing=retained
submission=none`. A failed or partial reply is a stop; it is not authority to
run C56F allocation or a shader packet.

After that receipt, the smallest next stages are the existing golden C56F
allocation-only feature, then golden promotion/C797 initialization, each in
a fresh GPU epoch. The successful Void R535 v8 golden promotion proves the
public nine-entry order `[0, 4, 2, 3, 5, 6, 9, 10, 11]`, and current SexOS
source uses that order. The v8 capture still lacks a unique golden VAS root
allocation-chain join; its no-copy controls did not execute a shader or draw.
The v191 C7C0 no-dispatch fence and v192 C797 no-op fence remain later gates,
not substitutes for the first VAS and promotion receipts.

See the [fresh-compute ladder](X17_GA104_FRESH_COMPUTE_LADDER_2026_12_03.md),
the [v8 physical report](https://github.com/xirtus/sexos/blob/663a3f65f9108e70c6bb87ad58b71dccb27de410/docs/handoff/data/x17_r535_ventoy_v8/HARDWARE_RESULT_933018FB_2026_12_03.md),
and [first-submission evidence](X17_GA104_FRESH_C7C0_DISPATCH_EVIDENCE_2026_12_03.md).
