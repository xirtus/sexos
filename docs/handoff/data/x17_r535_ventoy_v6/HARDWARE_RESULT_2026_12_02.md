# x17 Nouveau R535 v6 automatic device-local copy result — 2026-12-02

**The bounded behavioral test passed on the x17 GA104M.** NVK on Linux `6.13.8-artix1-1-x17-r535-v5` with the v6 Nouveau module copied 4,096 bytes from host-visible staging into a buffer allocated from an 8 GiB `DEVICE_LOCAL` heap, then 4,096 bytes back to host-visible readback. The fence returned Vulkan success (`0`) and the complete 4,096-byte readback matched. A separate no-copy control, with the same allocation and fence path, kept its readback sentinel unchanged. The automatic worker exported verified startup and phase receipts through the real Ventoy mapper and rebooted.

This is a **successful same-machine R535 behavioral copy reference**, with bounded host-side RM RPC bytes. The captured RPCs show channel and RM object setup but do not contain GPFIFO/pushbuffer bytes or establish which physical engine executed the copy. Do not label it a CE2 command-stream golden reference.

## Provenance and integrity

- Boot ID `deec2a70-ba4d-4695-bf34-422a8c510a64`; [command line](hardware_x17_deec2a70/v6-deec2a70-ba4d-4695-bf34-422a8c510a64/cmdline.txt) has `nouveau.config=NvGspRm=1 nouveau.r535_boot_capture=1 x17.r535.v6.auto=1`, without broad `nouveau.debug=gsp=trace`. ISO SHA-256 `a53f6e2b8987fb51632eaeadb060ab69e175e780dc927310d9d35d1f744763de`.
- The [PCI receipt](hardware_x17_deec2a70/v6-deec2a70-ba4d-4695-bf34-422a8c510a64/lspci.txt) identifies GA104M RTX 3070 Mobile/Max-Q `10de:24dd` at `01:00.0`, `Kernel driver in use: nouveau`. The [startup receipt](hardware_x17_deec2a70/v5-deec2a70-ba4d-4695-bf34-422a8c510a64/boot.txt) records the device-owned `renderD129` node. The [v6 receipt](hardware_x17_deec2a70/v6-deec2a70-ba4d-4695-bf34-422a8c510a64/receipt.txt) records `render_node_ready=yes`, `copy_arm_present=yes`, physical `/dev/sda1`, and mounted mapper `/dev/mapper/sda1`. The `/dev/sdX` spelling is boot-specific; Ventoy was verified by PARTUUID `a1f12885-01`, UUID `4E21-0000`, label `Ventoy`, and USB parent.
- Rebuilt Nouveau `.ko.zst` SHA-256 `5ce83019e701f85af8717d176c5c1856df0d978d9c17349b3fac1c020f7dd7d5`; pinned NVK package SHA-256 `8ae50cf7359cb85f2ee2734b971fa2d95ab92d6399619b2c27c43fbc3748202a`; exact [probe source](source/device-local-roundtrip.c) SHA-256 `3407f8517f6b26b4cfbd4df08ce849fd6c38c104e431d0b02c7d9e724fc984d1` and [binary](source/device-local-roundtrip) SHA-256 `1e4fe59700fa3270363f49d878d15fa27e090f5ab3a51c4dbb2415b82b97a997`. [Build provenance](hardware_x17_deec2a70/v6-deec2a70-ba4d-4695-bf34-422a8c510a64/build-provenance.txt) retains the staged 535.113.01 GSP firmware hashes. The running firmware was not independently hashed after load.
- The original [v5 startup manifest](hardware_x17_deec2a70/v5-deec2a70-ba4d-4695-bf34-422a8c510a64/SHA256SUMS), SHA-256 `93abc94fa30f00c805329f0d2dbccd1926f4e0a5716e6b2fe5ae161d594b7d1e`, and [v6 phase manifest](hardware_x17_deec2a70/v6-deec2a70-ba4d-4695-bf34-422a8c510a64/SHA256SUMS), SHA-256 `78d255a0d9a9fc4d3d1fff09d4686f3ba0131a354f63e443ec832ddfae5ad312`, both passed `sha256sum -c SHA256SUMS` from a read-only Void mount and after copying the complete receipts into the Void workspace. Ventoy was then unmounted. The captured mount list does not include either internal SexOS partition.

## No-copy control and 4 KiB roundtrip

The worker ran `timeout 25s env VK_DRIVER_FILES="$icd" /opt/x17/v6/device-local-roundtrip --no-copy`, then the same command without `--no-copy`; `$icd` is its hash-checked, temporary JSON path for the pinned NVK package. [Exact worker source](source/auto.sh) resolves that path. Both commands exited `0` and selected NVK Mesa 25.0.3-arch1.1 on `10de:24dd`.

| Receipt field | No-copy control | Device-local roundtrip |
| --- | --- | --- |
| Queue | family `0`, flags `0xf` (graphics, compute, transfer), one queue | same |
| Staging | type `2`, property flags `0xe`, heap `1`, heap flags `0x0`, host visible | same |
| Intermediate VRAM | type `0`, property flags `0x1`, heap `0`, heap flags `0x1`, heap size `8,589,934,592`, host visible **no** | same |
| Readback | type `2`, property flags `0xe`, heap `1`, heap flags `0x0`, host visible | same |
| Submitted `vkCmdCopyBuffer` | `0` | `2`, each 4,096 bytes (staging→VRAM→readback) |
| Fence result | `0` | `0` |
| Expected / actual FNV64 | `f445382fdf747325` / `f445382fdf747325` | `228d5a18db560325` / `228d5a18db560325` |
| Full-byte comparison | `yes` against untouched sentinel | `yes` against all 4,096 source bytes |

Sources: [control log](hardware_x17_deec2a70/v6-deec2a70-ba4d-4695-bf34-422a8c510a64/control.log), [copy log](hardware_x17_deec2a70/v6-deec2a70-ba4d-4695-bf34-422a8c510a64/copy.log), and zero-valued [control](hardware_x17_deec2a70/v6-deec2a70-ba4d-4695-bf34-422a8c510a64/control.exit) and [copy](hardware_x17_deec2a70/v6-deec2a70-ba4d-4695-bf34-422a8c510a64/copy.exit) exit files. The queue family is a Vulkan choice, **not** an observed engine ID.

## Bounded R535 wire receipts

The worker exported the unchanged v5 startup snapshot before resetting the recorder. Its [boot.json](hardware_x17_deec2a70/v5-deec2a70-ba4d-4695-bf34-422a8c510a64/boot.json) has 12 records, zero drops/truncations; both function 4098 events have 6,224-byte payloads, both MAILBOX0 polls reached bit 31 in about 0.43 ms, and both function 4097 events returned zero in their outer result fields. The first function 4098 payload SHA-256 again matches the published v4 payload (`02cd06b2b22c33f366676801430028ff8e5c8822e35f891ee8a3c1506e388aff`). Function 4098 remains a **GSP-to-host event**.

The separate [control](hardware_x17_deec2a70/v6-deec2a70-ba4d-4695-bf34-422a8c510a64/control.bin) and [copy](hardware_x17_deec2a70/v6-deec2a70-ba4d-4695-bf34-422a8c510a64/copy.bin) windows are each 27,336 bytes with **202 records, zero dropped, zero truncated**. Their SHA-256 digests are `01754f9626643a7b0576b815c07a64ab757554ea7cf07081c3fd91ce1ec8c381` and `dd848af04003e74b2774872ef471f5a5c2b7aadc7ee2027de11f00345948e78a`. Each contains 42 request/reply pairs of function `103` (`GSP_RM_ALLOC`), 17 pairs of function `76` (`GSP_RM_CONTROL`), and 42 pairs of function `10` (`FREE`). All outer reply result fields are zero; all decoded RM_ALLOC and RM_CONTROL internal status fields are zero. These names come from the pinned R535 `rpc_global_enums.h`; the [reproducible analyzer](hardware_x17_deec2a70/analyze_rpc_windows.py) and its [JSON output](hardware_x17_deec2a70/rpc-window-summary.json) parse the raw record offsets and R535 RM payload fields.

Both windows include four `GSP_RM_ALLOC` requests for class `0xc7b5` (`AMPERE_DMA_COPY_B`) and four for `0xc56f` (`AMPERE_CHANNEL_GPFIFO_A`), plus `NVA06F_CTRL_CMD_BIND`/`NVA06F_CTRL_CMD_GPFIFO_SCHEDULE` RM controls. The raw `0xc7b5` request records begin at offsets **6,820**, **16,080**, **20,348**, and **21,768** in *each* snapshot. Those classes establish that NVK set up DMA-copy-capable objects, but they do not associate the successful Vulkan fence with a particular channel or CE2 instance. The function/class/command/record-size sequence is identical across control and copy windows; copy-specific command bytes were not exposed in these GSP RPC snapshots. `ALLOC_MEMORY` and explicit map RPC functions do not appear in these windows. The captured RM_ALLOC objects should not be relabeled as those missing calls.

## Remaining engine-level evidence

Capture the actual GPFIFO entries, pushbuffer methods, USERD/CHRAM/PBDMA state, GPU MMU faults, and fence retirement around this same workload to locate the command path SexOS must reproduce. A monitor-attached display test remains separate. The v6 result is sufficient to validate a working R535/NVK behavioral path and intact bounded RM setup receipts, but not yet a byte-for-byte copy command stream.
