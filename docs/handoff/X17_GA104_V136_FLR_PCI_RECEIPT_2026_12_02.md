# x17 v136 kernel-owned FLR and PCI readback

Signed v136 (`9f5e2e6a5514f94cc8b69ab0a30cb4c431269088ec766bf3ce49b3883bfbb81a`) passed signature verification and a QEMU desktop-heartbeat smoke boot. It was accepted in slot A. The one-time NVIDIA profile repeated the two-copy and graceful-unload path, qualified the live kernel preflight, and issued one PCIe Function Level Reset on `01:00.0`. The x17 returned to its healthy normal v136 profile.

The kernel began FLR at tick 9808 using PCIe Device Control offset `0x80`. It kept the old flush address `0x00525660` and the 64 MiB DMA pool reserved. After 129 ticks, PCI configuration readback reported:

| Register | Readback |
| --- | --- |
| GPU identity | `01:00.0 = 10de:24dd` |
| HDA sibling identity | `01:00.1 = 10de:228b` |
| GPU Command/Status dword | `0x00100000` (Memory decode and Bus Master both off) |
| HDA Command/Status dword | `0x00100000` |
| GPU BAR0/BAR1/BAR3 raw dwords | `[0x00000000, 0x0000000c, 0x00000000, 0x0000000c, 0x00000000]` |
| HDA BAR0 raw | `0x84080000` |

This proves that a guarded kernel FLR can execute on the physical x17 without losing either PCI function and that the GPU BAR address fields are cleared by FLR. The BAR type bits remain (`0x0000000c` in BAR1 and BAR3). The sibling BAR remained at its pre-FLR address. **No reset qualification or GPU DMA reuse has been granted.** The kernel has not restored GPU BARs and memory decode, read post-FLR BAR0, verified WPR2/GSP/flush reset state, invalidated the VT-d requester, or started a replacement GSP epoch. The old pool remains quarantined. Next: restore only the verified pre-FLR BARs with Bus Master held off, validate both PCI functions, and run the existing BAR0 postflight before any requester or pool transition.
