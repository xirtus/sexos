# x17 R535 v7 first hardware attempt — failed before workload

Boot ID `fc89e967-9348-43b4-bfdf-79a37783733b`. The x17 selected the staged `x17-nouveau-r535-v7-AUTO-command-6.13.8.iso` (SHA-256 `0f91ba727c8248f8dba5188fed90b35908dfd3c788f3099f3861cef16b0d1b4b`). External Ventoy physical partition was `/dev/sda1` on this boot, mounted through `/dev/mapper/sda1`; its PARTUUID/UUID/label matched `a1f12885-01` / `4E21-0000` / `Ventoy`. Neither internal SexOS partition appears in the captured mounts.

The PCI receipt identifies `10de:24dd`, Dell subsystem `1028:0a8f`, with Nouveau bound. The worker found the render node, v6 RPC arm and v7 GPFIFO arm. Module SHA-256 was `bfa7baeb964a35303555a2ff15eb7b4d8905e09ecd3bb592f2a39d8e2604a452`, kernel release `6.13.8-artix1-1-x17-r535-v5`, pinned NVK package SHA-256 `8ae50cf7359cb85f2ee2734b971fa2d95ab92d6399619b2c27c43fbc3748202a`, and probe binary SHA-256 `1e4fe59700fa3270363f49d878d15fa27e090f5ab3a51c4dbb2415b82b97a997`.

The v5 startup snapshot contains 12 records, zero drops and truncations. Its first function 4098 GSP-to-CPU event payload SHA-256 is `02cd06b2b22c33f366676801430028ff8e5c8822e35f891ee8a3c1506e388aff`, the same as the v4/v5/v6 first event. Both function 4097 outer results are zero. Startup and GPU binding succeeded.

**Failure:** `/opt/x17/v7/auto.sh: line 109: /opt/x17/v7/run_probe.sh: Permission denied`. The packaged `run_probe.sh` was mode `0644`. Control exit was `126`; the RPC snapshot was a 24-byte empty header (zero requests/replies). The worker set `status=FAIL reason=probe_or_capture_failed`, wrote `copy.skip=skipped_after_control_failure`, exported the failure receipt, and rebooted. No NVK EXEC, push, GPFIFO, 4 KiB copy or physical CE claim follows from this attempt.

The immutable receipts remain on Ventoy at `x17-nouveau-535/captures/v5-fc89e967-9348-43b4-bfdf-79a37783733b/` and `v7-fc89e967-9348-43b4-bfdf-79a37783733b/`; verified local copies are under `work/v7-agent/hardware-failed-fc89e967/`. Both SHA-256 manifests passed on the read-only Ventoy mount and after copying. Manifest SHA-256 values are `47a4bbbffc7e6e28d1a1ebf2a294c57727d4b114bc2ffad3d178928a4d4f8e09` (startup) and `23e3a69d97ab824a4ece4ccf0117ac345ac6f628a7284f869c7d416fa592c6b5` (v7).

Correction: set the wrapper executable in the live SquashFS, add an early worker mode/hash gate so a no-GPU QEMU rehearsal detects this exact packaging error, rebuild a distinct `v7r1` ISO, and rerun the QEMU export/reboot and Ventoy post-write hash gates before the next physical boot.
