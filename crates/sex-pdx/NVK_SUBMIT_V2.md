# PD53 resource-bound compute submit v2

Opcode `0x4e565302` uses the usual three argument words. The receiver
authenticates the kernel-stamped caller PD and task, the live GPU and
service epoch, and the exact activated [resource v2](NVK_RESOURCE_V2.md)
context token. The service binds its private execution ticket to that
context and point. The ticket stays inside the service.

| Method in arg0 | arg1 | arg2 | Successful reply |
| --- | --- | --- | --- |
| `(2 << 32) \| 1` Submit | Exact context token | Point 1 | Point 1 after publication |
| `(2 << 32) \| 2` Poll | Exact context token | Point 1 | Zero pending, point 1 after verified completion |

Unknown opcodes, versions and methods return Unsupported. Replies use the
resource v2 error words. A lost epoch, uncertain publication or hardware
timeout terminates the queue with Lost. A client's local polling timeout
leaves its point pending. Poll can be retried without altering the queue.

## Submit staging record

The client writes all 168 bytes at offset zero in its authorized context
staging grant and holds the range until the reply. PD53 snapshots the
record once while holding the context's operation lock, then validates
and resolves the snapshot. Poll uses no staging bytes.

| Byte offsets | Lowered field |
| --- | --- |
| 0–7 | Context token, little-endian u64 |
| 8–15 | Point, little-endian u64 |
| 16–17 | Kernel, little-endian u16. Value 1 selects the pinned Mesa SM86 add-one. |
| 18–19 | Entry count, little-endian u16, from 1 through 6 |
| 20–23 | Reserved zero |
| 24–167 | Six 24-byte entry slots. Set unused slots to zero. |

Each entry has an exact object handle (u64), object-relative offset (u32),
byte count (u32), access byte (1 read, 2 write, 3 read/write) and seven zero
bytes. All integers are little-endian. The codec rejects zero lengths,
overflow, overlapping intervals in one object, and nonzero reserved or
unused bytes. The token and point in the record must match the wire.

The add-one profile admits exactly one entry. It must name a live, bound
4 KiB local object at `0x01e00000`, with offset zero, length 4096, and
read/write access. PD53 resolves ownership and binding from the resource
context, verifies the same binding in the consuming channel's actual VAS,
and preserves all relevant backing through verified retirement or reset.

The queue acknowledges an exact duplicate of an accepted record with
the original point and skips the publication callback. A changed record
for the same point returns Busy. Only a definitive pre-publication
refusal permits retry of an unaccepted submission. The server must
serialize publication, finish and resource mutations. Returning point 1
from Submit acknowledges publication. Returning point 1 from Poll
requires verified queue consumption, idle and guarded device readback.
Retirement remains a separate hardware lifetime decision.

This document and the codec define the protocol; a server must explicitly
wire the opcode, staging authorization, mapping validation, publication
and readback. The previous submit opcode stays separate.
