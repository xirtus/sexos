# x17 GA104 v122 two-pass CE2 CPU MSI hardware receipt

Signed v122 image SHA-256 `6e0459544247c19f0df908659a50501fc06976cda50c0e837a558ba11a5920cd` was written to system slot B from the accepted v121 image. A normal x17 boot accepted v122 (`[files.update.healthy] slot=B trial=None version=122 default_entry=1 ok=1`), then a one-time NVIDIA boot ran the opt-in `diagnostic-ce2-irq-msi-repeat` feature from source commit `e2c8cb87d`. The [build receipt](X17_GA104_V122_CE2_MSI_REPEAT_BUILD_2026_12_02.md) records the unchanged high-half kernel, GPU-only overlay, signature and QEMU rehearsal.

The [filtered hardware receipts](data/x17_v122_ce2_msi_repeat/) have a verified [SHA-256 manifest](data/x17_v122_ce2_msi_repeat/SHA256SUMS). The full local Tether session is `/Users/xmacbookm5/Projects/Sex/sexwork/tether/logs/session-20261202-051012.log`, 515,702 bytes, SHA-256 `08fd49145989d1cbbed2de2ace5b6ef476a491502b722ef0801856dd55cf1ffc`. It is kept local because it includes unrelated desktop activity. The user subsequently selected Void after the GPU test, so a post-test **normal SexOS D3cold return** was not observed in this receipt.

## Physical sequence

| Observation | Pass 0 | Pass 1 |
| --- | --- | --- |
| Fresh CE2 channel / seed | CHID 0 / `0xb7` | CHID 8 / `0x48` |
| Separate VRAM page | `0x2080000` | `0x2081000` |
| Copy / terminal fence payload | `1` / `2` | `3` / `4` |
| CE2 VFN after submit | top `1`, leaf 0 `0x80` | top `1`, leaf 0 `0x80` |
| CPU MSI notification | `phase=delivered pass=0`, then PCI masked | `phase=delivered pass=1`, then PCI masked |
| Data and lifecycle | 64 bytes, guards verified, GET/PUT `1/1`, idle, STOP/FREE acknowledged | 64 bytes, guards verified, GET/PUT `1/1`, idle, STOP/FREE acknowledged |
| Post-cleanup | top/leaf 0 `0/0`, PCI pending `0` | top/leaf 0 `0/0`, PCI pending `0` |

Each pass had a clean preflight and 250 ms raw baseline. Before pass 1, pass 0 had verified both fences, full data/guards, CHRAM idle, STOP/FREE, 250 ms quiet, PCI remask, group-0 quiesce and exact post-cleanup readback. Both passes acknowledged **only** CE2 leaf 0 bit 7 after fence verification. The off-group leaves remained `0x08000000,0x000001ee,0x00000004`; Falcon stayed `0x40`. The kernel logged a separate `device.irq.unmask` for PD 53 on each pass. PCI Transactions Pending was clear before stop; the copy DMA pool and VAS remained retained/attached at the end.

The GA104 flush register matched the published bus page through GSP initialization. All sampled RTX VT-d phases and the pre-copy quiet sample reported zero drained, page-zero and other faults, with zero unit overflows. No post-copy VT-d sample was logged; the copy path did report successful fences, data and guards. This receipt establishes **two distinct physical CE2 copy completions and two correlated CPU notification observations on one GSP boot**. Notification bits are coalesced, so it does not count all wire-level MSI messages or qualify a production shared-PF dispatcher. It does not yet prove a large queue, sustained throughput, DMA mapping retirement after a fault, or same-boot driver replacement. A powered HDMI monitor was not connected for this test.
