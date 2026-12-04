# NVK device-info v2

This is a read-only, single-word PDX protocol for inspecting a GPU service's device description. The userspace codec prepares requests and decodes replies. The current instance probe still uses v1. A complete v2 snapshot describes hardware and service limits; Vulkan device admission additionally requires implemented memory, context, execution and timeline operations.

## Transport and epoch

Send opcode `0x4e564402` to the caller's granted GPU endpoint. The three 64-bit arguments are version `2`, selector and expected service epoch, in that order. Read selectors `0, 1, …, 12, 0`. The opening request uses expected epoch zero. Every subsequent request, including the closing selector zero, must carry the nonzero 48-bit opening epoch. The service must keep reported fields immutable for that epoch. Service restart or a change in the description requires a new epoch.

Only a type-1 reply from PD53 on the owner's pending v2 route belongs to the reader. The raw word zero means unavailable, including unsupported selectors, malformed requests, unverified field values and stale epochs. A known answer is `((0xd200 | selector) << 48) | value` using 64-bit unsigned arithmetic. The upper tag and selector must match exactly. A tagged zero is a measured zero when the field permits it. Every tuple is atomic: if the service lacks one mandatory component, return raw zero for the entire selector. In particular, PCI config revision and BOOT0 revision are distinct.

The owner's dispatcher must serialize these requests with all other PD53 one-word routes. Generate the next request with `sexos_nvk_info_next`, and pass a reply to `sexos_nvk_info_receive` only for a successful enqueue with a pending route. Retain the reader and route through timeouts. Forward unrelated traffic normally. The codec neither enqueues nor consumes a domain inbox. An invalid/unavailable sequence cannot resume. Start a fresh reader only after the failed transaction's outstanding reply has been accounted for.

## Selector definitions

Bit numbering starts at zero in the low 48-bit payload. Every omitted bit must be zero. Widths are exact. Numeric PCI IDs and class IDs are unsigned integers.

| Selector | Payload |
| --- | --- |
| 0 | Service epoch, 1 through `2^48−1`. The closing value must equal the opening value. |
| 1 | PCI vendor [15:0], PCI device ID [31:16], BOOT0 chipset [40:32]. NVIDIA vendor `0x10de`, nonzero device ID and chipset are required. |
| 2 | PCI segment [15:0], bus [23:16], slot [28:24], function [31:29], PCI config revision [39:32], type [47:40]. Type 1 means discrete PCI, 2 means integrated PCI. Other values are reserved. Segment and revision may legitimately be zero. |
| 3 | Engine bits 0–5 are copy, 2D, graphics, M2MF, compute and bind respectively. |
| 4 | Copy class [15:0], 2D class [31:16], graphics class [47:32]. |
| 5 | M2MF class [15:0], compute class [31:16]. Each class in selectors 4 and 5 is nonzero exactly when its engine bit is set. Bind has no class field. |
| 6 | Shader model [7:0] in Mesa's integer convention (e.g. 86), GPC count [15:8], total TPC count [31:16], SMs per TPC [39:32], max warps per SM [47:40]. All are nonzero, and total TPC count is at least the GPC count. |
| 7 | Total VRAM bytes in units of 4096 bytes. |
| 8 | Usable GART/system-memory limit in units of 4096 bytes. |
| 9 | CPU-visible VRAM BAR aperture in units of 4096 bytes. |
| 10 | Usable channel VA span in units of 4096 bytes. A nonempty span must fit at least one binding. |
| 11 | GPU VA bind alignment in bytes. A power of two from 4096 through `2^31` inclusive. |
| 12 | Service sync types. Bit 0 means timeline, bit 1 means binary. Unset bits explicitly deny support. |

Selectors 7–10 require exact page multiples; a producer must refuse a larger or unaligned byte value instead of truncating it. The largest representable span is `(2^48−1) × 4096` bytes. An authenticated zero heap size differs from an unknown heap size. Different limits refer to different address spaces; the aperture and GART sizes cannot be inferred from total VRAM. A size of zero or an empty engine/sync set is representable without granting any capability.

## Validation and coverage

The decoder publishes host-native fields only after receiving every selector in order, matching both epochs and checking the cross-field relationships. It clears the caller's output when no complete snapshot exists. The golden vectors in `test_device_info_v2.c` exercise a 49-bit VA span, PCI bit boundaries, absent optional class, raw unavailable replies at every position, unknown/reserved bits, wrong sender, mismatched tags, epoch changes and invalid alignments. Run `make -C ports/mesa-nvk check` for the host suite and freestanding archive.
