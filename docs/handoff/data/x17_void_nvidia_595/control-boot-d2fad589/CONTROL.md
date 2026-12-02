# Same-boot no-copy control and paired copy

Run on x17 Void kernel `7.0.14_1`, NVIDIA driver/GSP `595.58.03`, boot ID `d2fad589-1e26-4ea2-8841-eb4978491a70`. This is a new same-boot differential run, separate from the two original boot captures.

The [derivative source](../probe/vk_copy_4k_mode.c) builds [this binary](../probe/vk_copy_4k_mode) with:

```sh
cc -O2 -Wall -Wextra vk_copy_4k_mode.c -lvulkan -o vk_copy_4k_mode
```

Source SHA-256: `25c990831fc15cc0ea193269c0295b2492e8a3233242940544036657e13e0db9`. Binary SHA-256: `7fd00250b7bde07d933d03dd4c007edb38799b5a91a6a42ebceb1d08473c9690`.

Both modes create the same Vulkan instance/device/queue, allocate and bind the same two host-visible coherent 4096-byte buffers, initialize source and destination identically, create a command pool/buffer and fence, submit one command buffer, wait for the fence, and map/read the destination. `--no-copy` omits only the `vkCmdCopyBuffer` call; its command buffer is empty. The same executable ran both modes:

```sh
probe=/home/xirtus_void/Documents/Codex/2026-12-01/investigate-an-external-usb-ssd-boot/work/sexos-oracle-handoff/docs/handoff/data/x17_void_nvidia_595/probe/vk_copy_4k_mode
out=/home/xirtus_void/Documents/Codex/2026-12-01/investigate-an-external-usb-ssd-boot/work/sexos-oracle-handoff/docs/handoff/data/x17_void_nvidia_595/control-boot-d2fad589
VK_DRIVER_FILES=/usr/share/vulkan/icd.d/nvidia_icd.json \
  strace -f -ttt -yy -s 256 -e trace=ioctl \
  -o "$out/no-copy-ioctl.log" timeout 15s "$probe" --no-copy \
  >"$out/no-copy.txt" 2>&1
VK_DRIVER_FILES=/usr/share/vulkan/icd.d/nvidia_icd.json \
  strace -f -ttt -yy -s 256 -e trace=ioctl \
  -o "$out/copy-ioctl.log" timeout 15s "$probe" \
  >"$out/copy.txt" 2>&1
```

Both commands exited 0. [No-copy output](no-copy.txt) reports `submitted_copy_bytes=0`, destination FNV64 `f445382fdf747325` equal to the original `0xa5` sentinel and `match=yes`. [Copy output](copy.txt) reports `submitted_copy_bytes=4096`, destination FNV64 `228d5a18db560325` equal to the source pattern and `match=yes`. The source checks the entire destination with `memcmp` in both modes.

The [no-copy ioctl trace](no-copy-ioctl.log) and [copy ioctl trace](copy-ioctl.log) each have 1,062 top-level ioctl calls, and every recorded syscall return is `= 0`. After applying the [normalizer](../probe/normalize_ioctls.py), [no-copy](no-copy-normalized.txt) and [copy](copy-normalized.txt) are byte-identical, both SHA-256 `6615e89808ecf68b24f2609d63b5e5d4000a39ccbf3de5ea24aea48c8628c11a`. This is also the same normalized sequence as each original boot copy trace.

**Inference:** the copy changes data and the resulting buffer, but did not change the top-level ioctl request/device/return sequence in this paired run. The distinguishing command or arguments are likely in payloads or memory mappings that this ioctl-only `strace` did not capture. This does not identify an exact RM method or GSP RPC. See [SHA256SUMS](SHA256SUMS) for the exported control files.
