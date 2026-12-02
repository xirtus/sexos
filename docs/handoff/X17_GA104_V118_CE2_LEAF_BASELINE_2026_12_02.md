# x17 GA104 v118 CE2 leaf baseline

Signed v118 (`d556bd181732179caa29242d3970605acc32dea0a2437c7f94c2e26e70c5e769`) was installed in slot B and reached the normal desktop with `[files.update.healthy] slot=B trial=None version=118 default_entry=1 ok=1`. Its one-time NVIDIA boot added read-only all-leaf/Falcon telemetry before the same masked CE2 arm gate that stopped v117.

After the probe, the x17 returned to the normal v118 desktop with `slot=B trial=None version=118 unchanged=1`. The RTX powered down to D3cold and its PCI configuration disappeared.

The [filtered hardware receipts](data/x17_v118_ce2_leaf_baseline/) have a [SHA-256 manifest](data/x17_v118_ce2_leaf_baseline/SHA256SUMS). The full local NVIDIA Tether session is `/Users/xmacbookm5/Projects/Sex/sexwork/tether/logs/session-20261202-025019.log`; it was not committed because it includes unrelated desktop activity.

## Preflight result

- GSP-RM reached `other_events=0`; the GA104 flush-page BAR0 value stayed correct through GSP initialization. All sampled RTX VT-d phases and copy preflight had zero faults/page-zero reads/overflows.
- The RM route reported GSP stall vector 155 and CE2 nonstall vector 7. VFN top was `0`, PCI mask request succeeded, and PCI pending was `0`.
- Before any CE2 copy or VFN arm write, raw leaves 0–3 were `0,0,0,0`; raw leaves 4–7 were `0x08000000,0x000001ee,0x00000004,0`. The CE2 vector 7 bit in leaf 0 was clear.
- Falcon IRQ status was `0x40`, RISC-V mask `0x01049042`, and the enabled intersection `0x40`. The probe stopped with `masked CE2 arm requires all raw VFN leaves clear`, retaining the DMA pool. It did not submit the copy, allow/rearm a leaf, clear a cause, or unmask PCI MSI.

Leaf 4 bit 27 matches the reported GSP vector 155, and Falcon `0x40` is an enabled message cause. The ownership of leaf 5 bits `0x1ee` and leaf 6 bit `0x4` has not been established. The next step is a source-backed map of these raw bits and the existing VFN allow state, then a bounded CE2-only probe that does not disturb GSP or other sources. This run does not demonstrate routed CE2 pending or CPU interrupt delivery.
