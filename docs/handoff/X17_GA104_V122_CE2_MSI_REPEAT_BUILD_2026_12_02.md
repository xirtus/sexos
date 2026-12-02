# x17 GA104 v122 repeated CE2 MSI diagnostic build

Source commit `e2c8cb87d` adds the opt-in `diagnostic-ce2-irq-msi-repeat` feature. Its source gate is documented in [X17_GA104_CE2_MSI_REPEAT_2026_12_02.md](X17_GA104_CE2_MSI_REPEAT_2026_12_02.md). The source agent passed 33 library tests and an x86-64 no_std feature check. Parent review cleared this diagnostic for packaging; physical repeated MSI behavior remains unverified.

The GPU ELF was built with `RUSTFLAGS='-C relocation-model=pic -C link-arg=-pie' cargo build --locked --release -p sexgpu-nv --features diagnostic-vram-roundtrip,diagnostic-ce2-irq-masked-arm,diagnostic-ce2-irq-group0-arm,diagnostic-ce2-irq-msi,diagnostic-ce2-irq-msi-repeat --target x86_64-unknown-none`. It is x86-64 ET_DYN, 272,136 bytes, SHA-256 `0a5f00dadbe70738ef6e2da53d58c94b4712ead955d4de983fa96de74cd75e77`. The binary contains `[nvidia.fb_flush]` and `phase=group0_rearm`; the feature dependency chain retains boot VT-d sampling.

The accepted signed v121 parent image SHA-256 `e468f3803a07f480fbe812a94a20fca2728cda06126414b7ae0b2f516398e98c` was the overlay base. Independent inventory verification found exactly one replacement, `servers/sexgpu-nv`, and 26 unchanged files. The extracted kernel is unchanged, SHA-256 `21dfcac41b308babf16367f1baf674e7af8e5c9d02821d4b778208c5795ab9b4`; its entry and load segments pass the high-half ELF gate.

The signed OTA bundle is `/tmp/sexos-handoff-20261130/x17-v122-ce2-msi-repeat-ota/`. Its 34,603,008-byte `sexos-boot.img` has SHA-256 `6e0459544247c19f0df908659a50501fc06976cda50c0e837a558ba11a5920cd`. `target/release/sexos-release verify keys/release.pub` returned `good: version 122 (34603008 bytes)`.

A 30-second snapshot-only QEMU q35/EDK2 normal boot of this exact image reached `[boot.kernel_entry]` and three `[display.heartbeat]` lines. The still-running VM ended at harness timeout (`exit 124`); no lower-half ELF error appeared. Serial log `/tmp/sexos-handoff-20261130/x17-v122-qemu-serial.log` is 352,348 bytes, SHA-256 `ce598887dba12299def5e20ce9a0cc8b7e623f2ba63122a43ad8da10601c50c0`. QEMU cannot exercise the GA104 GPU or CPU MSI delivery.

No x17 deployment was performed during this build.
