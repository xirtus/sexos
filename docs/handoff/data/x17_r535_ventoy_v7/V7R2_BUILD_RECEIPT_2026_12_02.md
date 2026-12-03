# x17 R535 v7r2 isolation image — build and staging receipt, 2026-12-02

The v7r1 x17 boot failed at Vulkan physical-device enumeration before any DRM EXEC or GPFIFO submission. The [v7r1 hardware report](HARDWARE_ATTEMPT_D4A47511_2026_12_02.md) gives the immutable raw paths and failure limits. v7r2 is a distinct unattended image that runs the known v6 probe under the same v7 kernel before adding capture mechanisms one at a time.

## Exact image and boot entry

- External Ventoy ISO: `x17-nouveau-r535-v7r2-AUTO-isolation-6.13.8.iso`; 2,168,061,952 bytes; SHA-256 `ea473c4fd1fabf2a403626f33b27d46159684283d1f75e638c7d458a041ec503`.
- GRUB entry: `x17 v7r2 AUTO: isolate R535 trace phases, 4 KiB copy, export, reboot`. It remains the default timed entry inside this ISO, with `x17.r535.v7.auto=1`, `nouveau.config=NvGspRm=1`, startup capture, and v7 GPFIFO module capability. After the worker exports a receipt, it reboots automatically.
- Ventoy identity: external USB `/dev/sdb1` at staging time, PARTUUID `a1f12885-01`, exFAT UUID `4E21-0000`, label `Ventoy`. The `/dev/sdX` name is boot-specific. No internal SexOS partition was mounted or written. The v5 and known-good v6 Ventoy ISO SHA-256 values remain `9c6be9edcf8c043d80199bc7a7e857442f4386061800f237ce5ab91e5534d9a2` and `a53f6e2b8987fb51632eaeadb060ab69e175e780dc927310d9d35d1f744763de`. Failed v7/v7r1 ISO entries were removed from Ventoy after the new image was verified; local build copies and all hardware captures remain.

## Worker sequence and bounds

The [exact worker source](auto-v7r2.sh), SHA-256 `7f384f0c7cb90ea6c9321464d9a45c48328208dd3c6550ba1c1d98b5d00e996d`, uses the same pinned 4 KiB device-local VRAM roundtrip probe and Mesa 25.0.3 NVK package as v6. Each diagnostic phase gets a separate v6 R535 RPC arm/snapshot, exact command, a 512 KiB bounded output, exit and loss fields, and a 25 second timeout. It stops at the first failed phase, exports all recorded files with a SHA-256 manifest, and reboots. The order is:

1. No-copy control and 4 KiB copy with no userspace recorder settings; v7 kernel module loaded but GPFIFO recorder unarmed.
2. No-copy control and copy with only the `drmCommandWriteRead` interposer; require a nonempty EXEC trace and at least one `E` record for copy.
3. No-copy control and copy with only `NVK_DEBUG=push_dump`.
4. If all six diagnostic phases pass, original combined v7 control and copy with interposer, push dump, and GPFIFO arm/readback, subject to the existing strict command validator.

The exact failing phase name is recorded as `diagnostic_failed=<feature>-<mode>`. Every completed probe requires fence result 0, full-byte match, nonempty RPC request/reply records, and zero recorded loss or truncation. This design distinguishes an early regression under the v7 module from failures triggered by each userspace recorder or their combination. A passing v6-style copy is a behavioral reference; a complete combined validation is required before labeling any command stream a reference. Neither outcome alone proves a physical CE instance or proprietary GSP-internal decisions.

## Pinned inputs and rehearsals

- Kernel release `6.13.8-artix1-1-x17-r535-v5`; v7 Nouveau module SHA-256 `bfa7baeb964a35303555a2ff15eb7b4d8905e09ecd3bb592f2a39d8e2604a452`, vermagic `6.13.8-artix1-1-x17-r535-v5 SMP preempt mod_unload`.
- Staged GSP firmware 535.113.01 compressed SHA-256 `7f399b28387c6d02a1e5b56a02f0cbc01f5c39939bc61a4b79f97799dc0631c4`, decompressed SHA-256 `e30231ec0d317021770e16c81ae2c0553f728d0344248827582f78132c9447d4`.
- NVK package SHA-256 `8ae50cf7359cb85f2ee2734b971fa2d95ab92d6399619b2c27c43fbc3748202a`; probe source SHA-256 `3407f8517f6b26b4cfbd4df08ce849fd6c38c104e431d0b02c7d9e724fc984d1`; probe binary SHA-256 `1e4fe59700fa3270363f49d878d15fa27e090f5ab3a51c4dbb2415b82b97a997`.
- `bash -n` passed. The packed SquashFS worker was read back byte-for-byte and its hash matched source; the wrapper remains executable. Xorriso reported BIOS and UEFI El Torito entries and the `ARTIX_202504` volume label.
- The exact final ISO UEFI-booted in QEMU with a disposable Ventoy-shaped USB image. Boot ID `4d2ec674-d7df-4320-9833-8419772b5b4c` automatically wrote startup and v7 manifests, set `worker_tools_ready=yes`, `wrapper_executable=yes`, and rebooted. Both manifests passed `sha256sum -c` on a read-only mount; manifest SHA-256 values were `81507204b7bf7afdd05ea6ba754f462d57c681a054be4d83015c299ab1c35642` (startup) and `5fe80eaee8730f8f395099264372f17483f906f31fb321286414df03f2429afc` (v7). QEMU had no GA104, so it correctly recorded `status=SKIP reason=no_gpu_or_startup_export`; diagnostic and copy phases remain untested on hardware.
- The staged ISO hash matched immediately after write and again after an unmount and read-only remount: `ea473c4fd1fabf2a403626f33b27d46159684283d1f75e638c7d458a041ec503`.

**Next manual step:** On the next available x17 Ventoy boot, select the v7r2 ISO and its `x17 v7r2 AUTO` GRUB entry. It exports under `Ventoy/x17-nouveau-535/captures/v5-<boot-id>/` and `v7-<boot-id>/`, then reboots. Back in Void, inspect both `SHA256SUMS` files on a read-only mount and read `v7-<boot-id>/result.txt`, `receipt.txt`, and any `diagnostic_failed` field before interpreting traces.
