# x17 v207 HDMI preparation build

Source branch `codex/ga104-compute-graphics-integration`, commit `0a253d07a`.
This opt-in build uses `diagnostic-hdmi-prepare` to qualify a fresh GA104/R535
GPU epoch, retain one host VRAM allocator, register private instance memory,
stage a 1080p60 or 720p60 color-bar surface, and reserve two coherent display
pushbuffer pages. It stops before SOR assignment or display submission.

`cargo check --locked -q -p sexgpu-nv --target x86_64-unknown-none
--features diagnostic-hdmi-prepare` passed. The existing HDMI preparation
simulator test passed. The release GPU ELF was built with
`RUSTFLAGS='-C relocation-model=pic -C link-arg=-pie'` and is x86-64 ET_DYN,
SHA-256 `af800e3539646ff64951b89b88e45e7ee91439ad2873e358c817e87fa4187577`.

The accepted signed v206 parent image verified as version 206 and has SHA-256
`dde576d97fb5e03c0edc3c6831361a71cf82143bc2562bec33bb7d6c18b35516`.
`scripts/x17_boot_overlay.py` replaced only `servers/sexgpu-nv` and verified
26 unchanged files. The v207 image SHA-256 is
`3c7001c5d9b054133830450b0ee2b58034ede216a20e1e9cb54155da8641ee6c`.
The signed release verifier returned `good: version 207 (34603008 bytes)`.
The local bundle and overlay receipt are at
`/tmp/sexos-handoff-20261130/x17-v207-hdmi-prepare/`.

Tether accepted the update into trial slot A while v206 remained accepted.
The x17 had **not** restarted when this receipt was written. Physical HDMI
preparation, VRAM readback, retained channels, VT-d postflight, and visible
scanout remain unverified. A powered monitor on the x17 HDMI input is needed
for the one-shot probe to pass its HPD and EDID gates.
