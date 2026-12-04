# x17 GA104 first GR submission checkpoint

The v288 hardware receipt proves a fresh R535 VAS allocation and a status-zero
`COPY_SERVER_RESERVED_PDES` control. It does not prove C56F allocation or a
GPU page-table walk. The next signed x17 image is the prepared
`diagnostic-gr-golden-fresh-c56f` allocation-only gate. Its complete 392-byte
request and bounded reply are emitted as `golden_channel_raw_row` records.
No GPFIFO entry or doorbell is published by that feature.

After the physical run, reconstruct the exact wire pair from its raw log:

```sh
python3 docs/handoff/data/x17_r535_ventoy_gr/inspect_sexos_c56f.py \
  x17-v301-native-live.log --require-accepted --out-dir x17-v301-c56f-frames
```

The tool fails on a gap, duplicate capture, incomplete reply or malformed
row. It prints the SHA-256 of both complete frames, header/selected channel
fields and every changed dword. It marks a pair as accepted only when the
header correlates, R535 reports status zero and 360 parameter bytes, and
returned backing differs only in the documented RM-owned `cid` and internal
group handle words. Its optional `--reference` takes a complete 392-byte
reference *request* and reports every raw dword difference without hiding
handles or addresses. Any normalization must follow an explicit ownership
join, not precede it.

The existing SexOS fresh-child source already contains subsequent opt-in
gates for golden promotion, C797 initialization, ordinary C56F child,
BIND/SCHEDULE, C7C0 allocation, token read and one shader-free fence packet.
Those are host-verified drafts, not one physical pass. Each stage should be
run in a fresh GPU epoch only after the previous one has a correlated status
receipt and clean GSP/VT-d window. The no-dispatch fence gate must show one
GPFIFO entry consumed and the exact private fence; a C56F status-zero reply
alone cannot establish this.

The R535 Void v6 and v8 captures establish ordinary child lifecycle bytes
and a nine-entry golden promotion order, but do not contain a joined shader
push, QMD and output witness. Before a true C7C0 dispatch or C797 draw,
capture matched no-dispatch/dispatch workloads with exact program/QMD/push,
EXEC-to-GPFIFO join, USERD/doorbell and output readback as specified in
`X17_GA104_FRESH_C7C0_DISPATCH_EVIDENCE_2026_12_03.md` and
`X17_GA104_FIRST_OFFSCREEN_DRAW_ORACLE_2026_12_03.md`.

No source in this checkpoint changes GPU submission behavior. Its parser
turns the next hardware capture into a reproducible byte-level admission
decision and preserves both frames for later R535 oracle comparison.
