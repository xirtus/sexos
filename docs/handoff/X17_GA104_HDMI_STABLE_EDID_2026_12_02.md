# x17 GA104 HDMI: stable sink identity gate

The v110 physical baseline had HDMI path 3, connector 2, HPD pin 27, RM display `0x1000` and no connected monitor. It did not exercise EDID or scanout. The v6 R535/NVK copy reference is independent of display.

The SexOS HDMI inventory now reads a connected sink's complete `GET_EDID_V2` reply twice under the same temporary RM display-common owner. It accepts the sink only if the bounded raw byte vectors match exactly. The first-mode preparation uses the same gate. The inventory log reports `bytes`, an FNV-1a 64-bit fingerprint and `stable=1` with the existing connector, selected mode and DFP capability fields. A changed read returns `HDMI EDID changed between reads`; it does not select a mode or acquire a SOR. The hotplug loop gives a changing EDID or a disconnect during its reads two more checks on its existing 250 ms cadence; other RM errors stop. The fingerprint is a compact comparison receipt, not a cryptographic identity or a substitute for retaining raw EDID bytes in a Linux oracle capture.

This qualifies a repeatable RM/DDC observation. It does not establish the monitor remains connected after the reads, that the SOR armed bank is trustworthy under GSP-RM, that a VRAM region is exclusively owned, or that pixels reach the sink. The existing scanout path still requires those gates and a separately verified completed display update.

## Physical follow-up

With a powered monitor on the x17 physical HDMI port, collect the HPD transition, RM route and connection state, the new stable EDID receipt, selected mode, saved SOR map, active head inventory and VT-d/fault counters from one GPU epoch. Keep the detached v110 receipt as a control. Compare the monitor's raw EDID bytes and mode on a working Linux boot before attempting SexOS SOR acquisition. If EDID changes, the route is ambiguous, or SOR/VRAM ownership is unverified, stop before scanout submission. A visible pattern and vblank are separate later evidence.

## Host checks

`cargo test -p sex-gpu-nv --test boot --test hdmi` passed 58 tests. The HDMI simulator verifies two matching reads, the reported byte count/fingerprint, and refusal when the second valid EDID advertises a different mode. `cargo check --locked -p sexgpu-nv --target x86_64-unknown-none` passed. No monitor or x17 hardware test was run for this change.
