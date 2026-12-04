# x17 v301: fresh R535 GR channel allocation

Signed v301 (`4244f096b6783c1bd7a8b910c33a7f6d78b1d706699f72b9a8f971316eceafbe`)
was accepted in slot B, then run once through the NVIDIA entry. The fresh
client/device/subdevice tree and VAS allocation returned correlated status 0.
`COPY_SERVER_RESERVED_PDES` also returned correlated status 0. The root and
132 table pages remained stable, and PD1 slot 8 remained zero as expected for
the selected R535 copy flags; that readback does not prove an installed GPU
page-table walk.

The isolated GR0 `AMPERE_CHANNEL_GPFIFO_A` (`C56F`) allocation returned a
complete 392-byte reply with outer status 0 and 360 parameter bytes. The
request/reply parser accepted the exact client `0xc1d00002`, device
`0xde1d0000`, channel `0xf1f00000`, class `0xc56f`, 512 entries, GR0 engine,
and owned backing. R535 changed only two output words: CID at offset `0x84`
from 0 to 1, and internal group at `0xf0` from 0 to `0xc9f00000`. SHA-256:
request `44639fcdd5a1c1ed5ff88a0f73c798d78bbf1488a8f0930a479574d79233fd32`,
reply `5c7b27563a227f9f4807937dafc925ff76360b0033fa4acf6e7092d32022490b`.

The server polled GSP events and its VT-d guard after allocation, retained
backing, and parked with `schedule_rpc=none submission=none`. Its terminal
receipt says `c56f=allocated pdb=unverified context=unpromoted
c797=unallocated`. Sampled boot RTX IOMMU fault, page-zero, and overflow
counts were zero. This is **allocation success**, not a working graphics
channel or Vulkan device.

Next: compare the raw request/reply with the R535 Void golden-channel oracle,
then obtain installed PDB/context promotion evidence before BIND, SCHEDULE,
doorbell, or shader submission. The accepted raw serial log, binary frames,
parser report, image hash, and manifest are in private `sexosdotfiles`
`95f1085`, `sexos/evidence/x17-ga104/2026-12-04-v301-gr-c56f-capture/`.
