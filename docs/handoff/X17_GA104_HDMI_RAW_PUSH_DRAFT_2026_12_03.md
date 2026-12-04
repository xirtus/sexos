# GA104 staged HDMI pushbuffer byte receipt

Host implementation only. The opt-in `diagnostic-hdmi-raw-push` service feature
implies the existing `diagnostic-hdmi-scanout` path. After both DMA pages have
been staged and before the first core PUT, it emits `[nvidia.hdmi.push]`
records for the exact 480 core bytes (through PUT120) and 176 window bytes
(through PUT44). Each channel has a SHA-256, byte and row count, followed by
8-byte offset/hex rows. The 85 total records fit Spindle's 160-line filtered
`hw nvidia.hdmi.push` view. Reassemble rows by `side` and `at`, then verify
the SHA-256 before decoding the C37B headers.

The readback borrows the already staged, retained coherent DMA pages. It does
not re-encode commands or alter the push bytes, RM calls, PUT order, notifier
gate, scanout methods, or failure retention. These are **CPU-staged bytes**;
the receipt alone does not establish GPU fetch or execution. The existing
PUT/GET, FE, notifier, fault, and visible-output gates remain separate.

The host boot test compares the borrowed slices byte-for-byte against the
independently encoded plan and checks the 480/176-byte limits. A host-only
formatter test reconstructs both channels from every offset/hex row, checks
the SHA-256 and proves malformed lengths emit no partial receipt. The x86
PIC/PIE build is required before x17 deployment. This draft has not run on
the x17.
