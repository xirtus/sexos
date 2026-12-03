# x17 crash ticket observation adapter

This branch adds the first kernel-owned adapter for the [v152 crash recovery proof model](X17_GA104_CRASH_RECOVERY_PROOF_2026_12_03.md). It makes no recovery attempt: there is **no staging DMA allocation, firmware execution, FLR, VT-d detach, pool retirement, or new PD53 epoch**.

After the existing diagnostic D3cold/wake path restores both NVIDIA functions, `gpu_crash_ticket_adapter::observe_after_wake` combines:

- a nonce and GPU epoch published only by `service_restart` after PD53 containment;
- the verified cold generation and restored function count from the kernel's `hal::dgpu` state;
- the existing sealed, repeated UC BAR0 read and a fresh guarded PCI identity/command read;
- the sibling HDA PCI receipt and the old VT-d pool's identity mapping, fault, and loan receipt;
- an unused future recovery PD slot (900), checked unoccupied at observation time.

The pure snapshot mapper rejects missing containment, cold-wake ambiguity, bus mastering, pending PCI transactions, missing functions, and dirty or unowned DMA. The policy then matches the exact v152 BAR0 pair (`LO=0`, `HI=0xe00`) and leaves the one-use ticket in kernel memory. The log says `staging=blocked flr=0 pool_reusable=0`. A subsequent cold cut or repeated observation cannot issue another ticket from that nonce.

This is a **ticket**, not proof that signed SEC2 unload will work in the post-crash state. A future recovery stage must independently prove fresh disjoint IOMMU staging and signed firmware completion before any reset or release. The existing orderly FLR policy remains unchanged.

Host checks: `rustc --edition=2021 --test tests/gpu_crash_ticket_snapshot.rs -o /tmp/gpu_crash_ticket_snapshot_test && /tmp/gpu_crash_ticket_snapshot_test` and `cargo check -p sex-kernel --target x86_64-unknown-none --features diagnostic-gpu-elf-swap,diagnostic-gpu-bar0-boot-window`.
