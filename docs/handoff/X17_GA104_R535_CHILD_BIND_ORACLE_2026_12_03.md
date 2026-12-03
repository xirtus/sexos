# x17 R535 ordinary GR channel lifecycle

The x17 v6 run used GA104 `10de:24dd`, Nouveau 6.13.8 and the pinned
R535.113.01 firmware package. Both 27,336-byte windows contain 202
records with zero dropped or truncated records. [Build and capture provenance](data/x17_r535_ventoy_v6/HARDWARE_RESULT_2026_12_02.md)

| Raw snapshot | SHA-256 |
| --- | --- |
| [control.bin](data/x17_r535_ventoy_v6/hardware_x17_deec2a70/v6-deec2a70-ba4d-4695-bf34-422a8c510a64/control.bin) | `01754f9626643a7b0576b815c07a64ab757554ea7cf07081c3fd91ce1ec8c381` |
| [copy.bin](data/x17_r535_ventoy_v6/hardware_x17_deec2a70/v6-deec2a70-ba4d-4695-bf34-422a8c510a64/copy.bin) | `dd848af04003e74b2774872ef471f5a5c2b7aadc7ee2027de11f00345948e78a` |

The table lists request/reply *record* offsets from the start of either
snapshot. Each RPC body begins 56 bytes into its record. The two files
contain the same three sequence shapes at the same offsets. Each reply has
zero outer result, zero outer private result and zero RM status.

| Child client / C56F handle | C56F ALLOC | BIND | SCHEDULE | PROMOTE_CTX | C7C0 ALLOC / child object |
| --- | --- | --- | --- | --- | --- |
| `c1d00003 / f1f00010` | `15d8 / 1798` | `1958 / 19ac` | `1a00 / 1a52` | `1b64 / 1de4` | `2274 / 22cc`, `beff00c0` |
| `c1d00006 / f1f00010` | `3a04 / 3bc4` | `3d84 / 3dd8` | `3e2c / 3e7e` | `3f90 / 4210` | `46a0 / 46f8`, `beff00c0` |
| `c1d00006 / f1f00018` | `503c / 51fc` | `53bc / 5410` | `5464 / 54b6` | `55c8 / 5848` | `5b78 / 5bd0`, `bf0700c0` |

- Function 103 C56F ALLOC has 360 parameter bytes in each direction and
  targets device `de1d0000` under the row's client.
- Function 76 BIND `a06f0104` targets the row's C56F handle. Its four
  parameter bytes are `01 00 00 00` in both directions (GR0 engine 1).
- Function 76 SCHEDULE `a06f0103` targets the same handle. Its two
  parameter bytes are `01 00` in both directions (enable, skip-submit).
- Function 76 PROMOTE_CTX `2080012b` targets subdevice `5d1d0000` under
  the row's client. The 560-byte parameters name the same client and
  C56F handle at offsets 12 and 16, with entry count 8 at offset 40.
- Function 103 C7C0 ALLOC uses the same client, C56F handle as parent,
  and the listed child object handle. It has no parameters and a 32-byte
  RM body in both directions.

To locate or verify the records, use the envelope layouts from the
committed analyzer. Decode function 76 command/status/size at body offsets
8/12/16 and parameters at 24. Decode function 103 client/parent/object,
class/status/size at 0/4/8/12/16/20. [Snapshot analyzer](data/x17_r535_ventoy_v6/hardware_x17_deec2a70/analyze_rpc_windows.py)

At SexOS `fa9db69f9`, `bind_gr_channel_for` already encodes four bytes
and checks the client, handle, command, status and reply length.
At that revision, `schedule_gr_channel` used an eight-byte body and required
an eight-byte reply. The GR codec now sends `01 00` and checks those exact two
bytes in the correlated reply. A host regression test compares the full
26-byte RM body against the v6 capture. This codec change has no physical
SexOS SCHEDULE receipt.
Nouveau allocates and binds the ordinary channel, enables scheduling,
then promotes the GR channel before the class constructor allocates the
C7C0 object. [Nouveau FIFO sequence](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/engine/fifo/r535.c#L162-L191) · [Nouveau GR promotion and object constructor](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/engine/gr/r535.c)

Direct C7C0 allocation after C56F alone remains unqualified. The missing
receipt is a fresh GA104 R535 capture from before C56F ALLOC through a
same-client, same-parent C7C0 ALLOC reply with no intervening BIND,
SCHEDULE, child PROMOTE_CTX or GPFIFO publication. Include the full C56F
flags and before/after CHRAM observations to establish unscheduled state,
along with complete raw frames, hashes, zero trace loss and clean RM/VT-d
observations. The v6 series supports a separate BIND-only stop after a
successful physical child-allocation receipt.

## SexOS BIND-only checkpoint

`diagnostic-compute-gr-fresh-bind` is default-off and extends the fresh
child C56F diagnostic. Require a successful physical run of the standalone
`diagnostic-compute-gr-fresh-c56f` checkpoint before deploying a BIND
diagnostic in a new verified GPU epoch. The BIND build repeats every
earlier gate, including the fresh golden initialization and child ALLOC,
and requires a clean 250 ms observation before and after BIND. Its owner
uses the same acknowledged child client, channel and engine and consumes
the bind attempt before the RPC. A correlated reply echoes the exact
four engine bytes. Any uncertain outcome parks with the
DMA and VRAM retained.

Require `phase=c56f_qualified`, followed by `phase=bind_reply` with
`command=0xa06f0104 status=0 params=4 correlated=1` on the same client and
channel. The terminal `[nvidia.compute.fresh_bind]` receipt records
`c56f=bound schedule_rpc=none child_promotion=none c7c0=unallocated` and
`submission=none`. It records raw CHRAM and makes no hardware scheduling
or PDB claim.

## SexOS SCHEDULE-only checkpoint

Require the successful physical v184 BIND receipt before using
`diagnostic-compute-gr-fresh-schedule` in a fresh GPU epoch. This
default-off build repeats the golden setup, child C56F allocation and
BIND, including their fault checks and quiet periods. It sends a single
two-byte SCHEDULE request on the same retained child after the BIND quiet
period and an RM/VT-d check. [v184 physical receipt criteria](X17_GA104_FRESH_COMPUTE_C56F_BIND_V183_V184_2026_12_03.md)

Require `phase=schedule_attempt`, followed by `phase=schedule_reply`
with `command=0xa06f0103 status=0 params=2 echo=0100 correlated=1` on the
same child. The terminal `[nvidia.compute.fresh_schedule]` receipt requires
250 ms of clean RM events and VT-d counters and records
`schedule_rpc=acknowledged child_promotion=none c7c0=unallocated`,
`backing=retained` and `submission=none`. Every outcome parks with the
original DMA, VRAM, VAS and RM ownership retained. The checkpoint sends
no child PROMOTE_CTX or C7C0 ALLOC and publishes no GPFIFO entry or
doorbell. The raw CHRAM values record the slot before and after SCHEDULE
without establishing its prior hardware scheduling state or any GPU
execution. The v183 C56F-only and v184 BIND-only build options still stop
at their original boundaries.

## SexOS ordinary PROMOTE_CTX checkpoint

Require a successful physical v185 SCHEDULE checkpoint before deploying
`diagnostic-compute-gr-fresh-promote` in a fresh GPU epoch. This default-off
build repeats golden initialization and child C56F ALLOC, BIND and SCHEDULE
with their existing fault gates. It uses the retained child's original VAS
and encodes the eight context rows in v6 order `0, 4, 2, 3, 5, 6, 9, 10`.
MAIN and PATCH carry their own physical base and initialization size.
The other six rows map the retained golden globals in the child VAS.
Runtime addresses and handles come from the current owners. In all six
v6 requests, inactive slot 8 carries buffer ID 11 at parameter offsets
332–333. Nouveau writes the ID before skipping the unrestricted
privilege-map row, leaving the active entry count at eight. SexOS mirrors
those two bytes only for fresh ordinary promotions. Their firmware
semantic effect remains unverified.

All three successful ordinary promotions in each v6 window echo the entire
560-byte parameter block. The fresh child path requires that echo and a
matching client, subdevice, command and status-zero reply. Require
`phase=promotion_attempt` and `phase=promotion_reply` on the same client
and channel with `params=560 entries=8 echo=exact correlated=1`. A further
250 ms of clean RM events and VT-d counters is required for the terminal
`[nvidia.compute.fresh_promote]` receipt with `child_promotion=acknowledged`,
`c7c0=unallocated`, `backing=retained` and `submission=none`. The
diagnostic parks on every outcome and holds the VAS, RM tree and all
VRAM/DMA leases. It sends no C7C0 ALLOC and publishes no GPFIFO entry or
doorbell. This receipt establishes RM acknowledgment. The v183, v184 and
v185 feature options retain their original stop points.

## SexOS C7C0 ALLOC-only checkpoint

Require a successful physical fresh ordinary PROMOTE_CTX checkpoint before
deploying `diagnostic-compute-gr-fresh-c7c0` in a new verified GPU epoch.
The default-off feature runs the existing setup through the child PROMOTE_CTX
quiet period and checks RM events and VT-d again before sending one
parameterless C7C0 ALLOC. It uses the retained scheduled and promoted child
receipts and the v6 object handle `0xbeff00c0` under that child.

The fresh branch requires the complete 32-byte reply to echo the request,
including client, parent channel, object, class and the trailing zero
words, with zero status and zero parameters. The v6 records listed above
contain six such exchanges across the two capture windows. The
`[nvidia.compute.fresh_c7c0]` attempt and reply markers identify the same
object and channel. The terminal receipt requires a further 250 ms of clean
RM/VT-d observations and reports `c7c0=allocated backing=retained
submission=none`. Raw CHRAM words are observations only. The checkpoint
parks on every outcome with the RM objects, VAS, VRAM and DMA retained. It
issues no C7C0 FREE, publishes no GPFIFO entry, updates no USERD GP_PUT,
and rings no channel doorbell. The inherited setup frees the golden C797
object and zeroes the child USERD page. Physical SexOS C7C0 allocation
and GPU execution remain unverified.
