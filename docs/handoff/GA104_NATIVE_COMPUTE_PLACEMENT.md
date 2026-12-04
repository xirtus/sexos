# GA104 native compute placement

The native add-one path accepts independently placed command and scratch
allocations. Take an exclusive coherent DMA arena, call
`AddOneBuffer::allocate_at`, write a little-endian word with `map_input`, and
stage the pinned SM86 module. The returned tail can supply another independent
allocation. Command VAs are 2 MiB aligned, scratch VAs are 32 KiB aligned,
and the backed GPU ranges are disjoint within the 40-bit packet address
limit. The existing `allocate` entry point uses the fixture's default layout.

The 192-byte Mesa 25.0.3 program reads its 64-bit SSBO base from the first
eight bytes of CBUF 1. Its read is at offset zero and its write at offset
four. The stage code relocates the root table's set-0 pointer at byte 296
and the SSBO base in the set-0 descriptor. The descriptor range stays one
page. The independently generated Satin QMD must match the pinned NAK QMD
after replacing exactly the program, CBUF 0 and CBUF 1 address fields.
The C7C0 scratch setup, direct QMD dispatch and GPFIFO entry come from
the checked Satin encoders. [Pinned Mesa exporter and assembly](../../scripts/ga104_nak_sm86/README.md)
and [R535/C7C0 source provenance](X17_GA104_C7C0_ADD_ONE_FIXTURE_GATE_2026_12_04.md)
describe the source evidence.

For each launch, use a fresh admitted GR channel and verify its R535
page-table mappings before transfer of the command lease. The existing
R535 table builder also requires every mapped span to share one 512 MiB
region, outside its reserved 4 GiB slot, and to satisfy the context
placement and permissions. The 40-bit encoder check is independent of that
VAS constraint. Retain the scratch lease and the full channel owner, VAS
and other DMA through verified retirement or reset, including after errors
or timeouts. Before native publication the channel checks the command
mapping identity, scratch ownership, exact launch packet, complete GPFIFO
entry and initial output sentinel. The fixed-address image diagnostic
continues to use its existing entry point.

Host tests stage two disjoint DMA allocations, exercise the address high
bits in the descriptor and QMD, reject corrupted push, GPFIFO and
descriptor bytes before any GP_PUT or doorbell, and require both a consumed
entry and the expected output in simulated readback. These tests exercise
packet encoding and host ownership. Physical verification still requires
a qualified fresh x17 epoch, verified command and scratch mappings, live
C56F/C7C0 admission, and two separate fresh launches at VAs supported by
the R535/context layout. Capture GET=PUT=1, exact distinct outputs, the
unchanged zero Mesa fence word, adjacent guards, CHRAM and RM/VT-d fault
deltas through the quiet interval. The diagnostic's fence token belongs
to its separate control; the Mesa kernel's QMD has no semaphore release.
