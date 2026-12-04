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


## External VRAM input proof

The pinned SM86 add-one module cannot use a slot-15 VRAM input while
keeping its current output in command DMA. It has one SSBO descriptor.
The [NAK assembly](../../scripts/ga104_nak_sm86/fixture/compute_add_one.nak-assembly.txt)
loads the address halves from CBUF 1 offsets `0` and `4`, reads one word
at that address, then reloads the same address halves and stores at
address plus four. The [Mesa exporter](../../scripts/ga104_nak_sm86/mesa_export.inc)
creates one storage-buffer binding and encodes its base and size. Changing
the root or QMD CBUF pointers only changes where the shader fetches that
descriptor.

The current command layout expects input at `0x00604000`, result at
`0x00604004`, and guard at `0x00604008`. If the SSBO base is changed
to `0x01e00000`, the load would target the read-only VRAM input and
the store would target `0x01e00004` in that same read-only page.
A page-boundary placement still addresses the immediately adjacent page.
At the end of slot 15, that puts the store at the privileged GR context
base `0x02000000`. In either case the store misses the command output.
The host planner test stages the slot-15 leaf from a borrowed
`CopyVramReservation`, checks its local-video/read-only PTE and absent
neighbor, and independently checks the command storage PTE. This is
mapping evidence. The existing shader still uses its command storage page.

Compile a second SM86 artifact in the pinned Mesa environment with set 0
binding 0 as read-only input and binding 1 as output. Preserve the SPIR-V,
assembly, binary, metadata, root, set-0 and QMD and identify the emitted
input and output address loads and their distinct store/load operands.
Use the compiler's measured register, barrier, CBUF and scratch metadata.
Compare the generated QMD and both descriptors to the independent
export with only the documented address fields relocated. Before
publication, check the exact push and full 64-bit GPFIFO entry, the
non-overlapping mapping identities, input VRAM readback after upload, and
the command output sentinel and guard. Require the matching output,
untouched zero Mesa fence and guard, and idle, fault-quiet CHRAM under
the existing two-boot hardware gate. Vary the VRAM input across those
boots so each observed result depends on the separately uploaded input.

### Interim proof with one writable VRAM page

The existing machine program can exercise external VRAM if both words
live inside one read/write resource page. Use a typed first-page slice
of the copy-batch reservation at `0x01e00000` and keep the rest of the
slot unmapped for this proof. The load and store then target
`0x01e00000` and `0x01e00004`, with neither address approaching
the GR context. This demonstrates consumption and modification of one
external binding. The two-binding fixture remains necessary to prove a
read-only VRAM input and independent coherent output.

1. Reserve the page from the same retained VRAM allocator generation as
   the GR context and directory allocations. Verify the page-table image
   has the exact local-video read/write leaf for the reserved physical
   page, the neighboring PTE remains absent, and the command, SLM and
   context mappings remain disjoint. Preserve the reservation through
   verified channel retirement or reset.
2. Before making the page reachable by the GPU, initialize it under
   exclusive PRAMIN authority and read back the entire page through the
   same reservation. Put the seed at offset `0`, sentinel
   `0xdecafbad` at offset `4`, and guard `0x513ba710` at offset
   `8`. Use a seed whose wrapping add-one differs from the sentinel.
   Preserve the full initialized image for comparison.
3. Keep the Mesa executable, QMD program/root/CBUF addresses, and set-0
   descriptor size at their original values for the default command
   layout. Change only the descriptor's 64-bit SSBO base from
   `0x00604000` to `0x01e00000`. Add a distinct lease-aware
   publication path that verifies those bytes and the exact staged push
   and full 64-bit GPFIFO entry before advancing USERD. The current
   `ShaderLaunch` verifies and samples command DMA, so the interim
   variant requires an external-page sampler and the VRAM lease.
4. Require GET=PUT=1 and idle CHRAM. Verify the entire physical VRAM
   page through the qualified readback path, with only the result word
   changed to the seed plus one. The original input, guard and other
   bytes must match. Require the command DMA fence word to remain zero
   and repeat the full VRAM/fault checks through the quiet interval.
   Repeat on a second fresh boot with a different seed. Retain backing
   after any timeout, mismatch or uncertain reply.
