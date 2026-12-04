# x17 v163 corrected KGR preflight: build receipt

Commit `a01104a03` corrects the R535 KGR PAGEPOOL source from `0x12` to
`0x0d` and the resulting golden/child context order. A fresh x17 GR preflight
now logs raw KGR slots `0x0d` and `0x12`, including their sizes and reported
alignments, before parsing. This feature remains read-only after GSP boot and
submits no GR work.

`cargo build -p sexgpu-nv --release --target x86_64-unknown-none --features
diagnostic-gr-preflight` produced `sexgpu-nv` SHA-256
`681b54733717cbbda4016ab5bc43dcf89c07efa7e72f6e61861aa1b97ea1644e`.
`scripts/x17_boot_overlay.py` overlaid **only** that server on accepted v162
parent SHA-256 `6e7fbc8e1f8e4b3bb952d385f439bf682e3448f4311d2086027a03bd9066e778`;
its inventory receipt reports 26 unchanged files. The signed v163 bundle is
`/tmp/sexos-handoff-20261130/x17-v163-kgr-pagepool-preflight/`, with image
SHA-256 `b27d409bdc47f370f399a2a48e7e560a60c1b5b2f876d0d06abe425d2086c3a7`
(34,603,008 bytes). `sexos-release verify keys/release.pub` returned
`good: version 163 (34603008 bytes)`.

A bounded QEMU q35 UEFI boot of a **copy** of this exact image reached three
`[display.heartbeat]` records and zero `PANIC:` lines. The serial log SHA-256
is `16b3272fb3a1944c98548d3611d9247b72166f033cd852d07dfdcab5b8ca43d3`.
QEMU checks bootability, not GA104 KGR behavior. No v163 update was sent to
the x17, which was in Void for the separate R535 v8 oracle at build time.

After that oracle finishes, the next SexOS hardware gate is one signed v163
preflight boot: confirm R535 identity and clean VT-d, retain both raw KGR slot
values, and compare the corrected ID order with the oracle. Do not treat a
successful preflight as a golden promotion, compute, draw, or HDMI receipt.
