# 2026-11-29: Crossdress Linux L1, guest SYSCALL MSRs and a real Linux kernel in Drag

Plan: `docs/handoff/CROSSDRESS_LINUX_VM_PLAN_2026_11_29.md` (Andreas: any Linux program at
near-native speed, and the RTX 3070 by passthrough for CUDA). Linux becomes the second
wardrobe of Crossdress: a real Linux kernel in a Drag VM, beside the Wine-way Windows cells.

- ABI change: `SYS_VM` op 9 `VCPU_MSRS` (`sex_pdx::vm::SyscallMsrs`: STAR, LSTAR, CSTAR,
  SFMASK, KERNEL_GS_BASE; r8 = 0 get, 1 set; non-canonical targets refused INVALID).
  `sex_pdx::vm::{get_msrs, set_msrs}`. ABI pins regenerated.
- Kernel (about 25 lines, budget 24,600 -> 24,650 with a guardrails row): each vCPU holds
  its `SyscallMsrs`. SVM writes them into the VMCB (0x600-0x620), which VMLOAD/VMSAVE swap,
  and reads KERNEL_GS_BASE back. VMX loads them with interrupts off just before VMLAUNCH,
  reads KERNEL_GS_BASE back after the exit (guest SWAPGS), and restores the host's four
  SYSCALL MSRs with KERNEL_GS_BASE. Before this, a guest's `syscall` jumped to the host's
  LSTAR, so no Linux userspace could run.
- drag-vmm: `Vcpu::{get_msrs, set_msrs}` (default UNAVAILABLE: older kernels and test cells
  keep the store-only behaviour). Guest WRMSR of the five goes to the kernel, RDMSR reads the
  kernel's copy (KERNEL_GS_BASE changes without exits). `Args::parse` takes files given
  from Spindle: `run drag @vmlinuz @initrd` fills kernel, initrd, disk in order.
- `tools/crossdress-linux/init.c` + `scripts/crossdress_linux_initramfs.sh`: a libc-free
  static /init (write, 10,000 getpid, uname, fork, wait4, power off) in a newc initramfs.
- Gate `scripts/crossdress_linux_gate.py`, CI job `crossdress-linux`: Alpine v3.20's stock
  `vmlinuz-virt` and the initramfs fetched into SexOS over HTTP, `run drag @vmlinuz-virt
  @initrd.cpio mem=128`; needs `Linux version` on `[drag.serial]` and
  `crossdress-linux: userspace ok pid=1 syscalls=10000 child_exit=7 kernel=...`.

Tests: drag-vmm 48 host tests (new `syscall_msrs_live_in_the_kernel`,
`syscall_msrs_fall_back_to_the_store`, args with `@` files), `scripts/drag_host_gate.sh`,
guardrails test. x17 receipt (VMX): same command over the tether, pending.
