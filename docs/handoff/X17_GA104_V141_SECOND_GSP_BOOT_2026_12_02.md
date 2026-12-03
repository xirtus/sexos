# x17 v141 second GSP-RM boot on one SexOS boot

Signed v141 (`18bf402bab695645d7d4cc1c34ab32c3e4146856f851ee35059990b751d35c88`) passed signature verification and QEMU desktop heartbeat. The x17 accepted it in slot B, ran the one-time NVIDIA profile, and returned to the healthy normal v141 profile. The GPU core's 34 host tests passed.

The run completed two epoch-1 CE2 copies, identified RM retirement, graceful GSP unload, a kernel-qualified FLR, BAR restoration and BAR0 postflight, VT-d requester detach and reattach, and a one-shot same-PD epoch-2 grant. The second boot's framebuffer register initially returned the poison value seen in v140, then recovered:

```text
[nvidia.fresh_epoch.fb_wait] ms=0 fb_mib=0xbadf5108 expected=8192 workspace=0x00000001
[nvidia.fresh_epoch.fb_wait] ms=128 fb_mib=0xbadf5108 expected=8192 workspace=0x00000001
[nvidia.fresh_epoch.fb_wait] ms=1025 fb_mib=0x00002000 expected=8192 workspace=0x00000001
[nvidia.fresh_epoch] flush before=Registers { low: 0, high: 0 }
  after=Registers { low: 5396064, high: 0 } word=0x525660
[nvidia.fresh_epoch] gsp_ready=1 rm_ready=1 chipset=0x174 epoch=2 pool=retained
```

This proves GSP-RM and the root/device/subdevice RM path can initialize for a second GPU generation on **one x17 SexOS boot** after a qualified reset. The retry must wait for framebuffer control to recover; the PCIe minimum 100 ms FLR settle alone is insufficient. The core now rejects implausible framebuffer-size reads before calculating FB layout or invoking FWSEC.

The second generation has not yet submitted a Copy Engine packet, verified a fence, retired its RM objects, or swapped an ELF. The kernel grant is scoped to the existing PD 53 and logs `elf_swap=0`. The first and second generations reuse the same flush-page bus address only after reset cleared the hardware pointer and the kernel invalidated and restored the VT-d requester. The old pool remains allocated; no general release or third generation is authorized.
