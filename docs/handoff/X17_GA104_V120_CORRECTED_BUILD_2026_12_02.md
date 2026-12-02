# x17 GA104 corrected v120 group-0 VFN probe build

The first signed v120 image was retired after review found its cleanup unarmed all VFN top groups (`0xf`). Source commit `5e8e5e04a` changes the group-0 experiment to unarm only group 0 (`0x1`) and updates its focused test. The original image SHA-256 `e7819e505672b93e25391772425896c71bad7e1cad0c06bbb72d42e876b836dc` must not be deployed.

The replacement GPU ELF was built from `5e8e5e04a` with `RUSTFLAGS='-C relocation-model=pic -C link-arg=-pie' cargo build --locked --release -p sexgpu-nv --features diagnostic-vram-roundtrip,diagnostic-ce2-irq-masked-arm,diagnostic-ce2-irq-group0-arm --target x86_64-unknown-none`. It is x86-64 ET_DYN, 267,192 bytes, SHA-256 `b2517cfae7f55e6205cface4d256bd3073610bc7249c4e96d57d419a77407870`. It contains `[nvidia.fb_flush]`, `phase=group0_rearm`, and the exact-baseline veto text. The source agent passed focused host tests and the no_std feature check.

The corrected image overlays only `servers/sexgpu-nv` onto the accepted signed v119 parent SHA-256 `e4b61850e258e5ece08913a38d4cd013dd81dca0cc0b1d9ea8ab7d286993e3a3`; independent inventory verification found 26 unchanged files. The kernel remains SHA-256 `21dfcac41b308babf16367f1baf674e7af8e5c9d02821d4b778208c5795ab9b4`, with high-half entry `0xffffffff80200040` and high-half load segments.

The signed OTA bundle is `/tmp/sexos-handoff-20261130/x17-v120-ce2-group0-corrected-ota/`. Its 34,603,008-byte `sexos-boot.img` has SHA-256 `7cda1b9ada992e2816cc26cef67bf94dbb9e841380d1d9ac93d759bc8f813610`. Verification with `target/release/sexos-release verify keys/release.pub` returned `good: version 120 (34603008 bytes)`. The signing key remains outside the repository.

A 30-second snapshot-only QEMU q35/EDK2 boot of this exact image reached `[boot.kernel_entry]` and three `[display.heartbeat]` lines. The VM was still running when the harness timed out (`exit 124`). No lower-half ELF error appeared. Serial log `/tmp/sexos-handoff-20261130/x17-v120-corrected-qemu-serial.log` is 352,064 bytes, SHA-256 `de1bbd992b4fe68b6fd48dbaac2056e8aabf5ee9fa8706f7550eb2168803b982`. QEMU does not test GA104 behavior.

No x17 deployment was performed. The group-0 enable behavior on physical GA104 remains unverified. Keep PCI MSI masked; a successful masked CE2 copy would establish only source-side routing, not CPU MSI delivery.
