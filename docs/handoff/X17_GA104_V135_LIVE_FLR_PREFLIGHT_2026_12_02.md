# x17 v135 live FLR preflight

Signed v135 (`d985f42a5bfaf2dd444f0d0627a7df0a61a229d112d3415e3c0aa0a92ab12d57`) passed signature verification and a QEMU desktop-heartbeat smoke boot. The x17 accepted it in slot B, ran the one-time NVIDIA profile, and returned to the healthy normal v135 profile.

After two verified CE2 copies and graceful GSP unload, the kernel's read-only adapter reported:

```text
[nvidia.kernel_preflr.gpu] pd=53 bdf=01:00.0 command=0x0402 pending=0 contained=1
  bars=[0x83000000,0x6000000000,0x6200000000] reset_verified=0
[nvidia.kernel_preflr.sibling] pd=53 bdf=01:00.1 id=0x228b10de command=0x0000
  pm=Present { cap: 96, pmcsr: 8, d_state: 0 } pending=Some(false)
  bar0=0x84080000 reset_verified=0
[nvidia.kernel_preflr.dma] pd=53 did=7 requesters=1 pool=0x50000000+0x4000000
  intact=1 loans=0 stuck=0 faults=0 zero=0 overflows=0 pending=0 reset_verified=0
[nvidia.kernel_preflr.policy] pd=53 eligible=1 flr=0 reset_verified=0 pool_reusable=0
[nvidia.copy.unload] complete old_flush=Some(5396064) flush_low=0x525660
  flush_high=0x0 pool=retained flr=0 reset_verified=0
```

The live facts satisfy `gpu_flr_policy::qualify_pre_flr` on this run. That result authorizes only the next guarded experiment. No FLR, BAR restoration, requester invalidation, DMA release, or replacement GPU epoch occurred. The old flush pointer is still live and the 64 MiB DMA pool remains reserved. The next image must perform a kernel-owned FLR with postflight validation before permitting reuse.
