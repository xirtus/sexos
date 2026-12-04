# Megawave port: sex-wifi, sex-thunderbolt, sex-uvc, sex-kms, sex-laptop

2026-12-04. New host-tested modules from Gemini's `backup/megawave/integrated`
branch (fork point `236e25a3`, all from wave 25), brought over as a diff onto
master. No driver or server calls them yet. The existing driver code paths
(the x17's iwlwifi bring-up, the NHI driver, UVC streaming, KMS commit, the
laptop EC/WMI code) are not changed, so nothing here needs an x17 run.

What came over:
- sex-wifi (`9ab445f71`): `wpa3_sae` (SAE commit/confirm codec and state
  machine on top of the existing `sae` and `crypto` code, anti-clogging
  tokens, PMKID cache, WPA3-only downgrade refusal) and `fast_roam_80211r`
  (roam scoring with hysteresis and dwell time, FT PMK-R0/R1/PTK derivation,
  beacon IE builder and parser). `lib.rs` gains `extern crate alloc`; its only
  target consumer, sexnet, already has a heap.
- sex-thunderbolt (`74ca2662b`): `usb4_tunnel` (USB4 connection-manager model:
  route strings, PCIe tunnels refused until Collar approval and unlock, link
  bandwidth accounting, hot-unplug teardown) and `dp_mst_dock` (DP MST VC slot
  planner with DSC, monitor IDs kept across dock reconnect).
- sex-uvc (`948d4a4dc`): `uvc15_pipeline` (UVC 1.5 payload header parser,
  frame reassembly with ERR/size drops, integer YUY2/NV12 to RGBA8) and
  `isp_3a` (software auto-exposure, grey-world white balance, Collar privacy
  shutter that blanks frames when the camera lease is revoked).
- sex-kms (`070f4b334`): `edid_parser` (EDID 1.4 + CTA-861 parser with HDR
  static metadata and VRR ranges) and `atomic_modeset` (validates CRTC routing,
  planes, bandwidth, gamma and VRR before an apply hook, with rollback when the
  hook fails).
- sex-laptop (`c55a8e922`): `als_autobright` (lux to brightness curve with
  hysteresis and slew, accelerometer orientation) and `battery_health` (charge
  limit policies, thermal charge pause, wear tiers).
- Fuzz: `fuzz_wifi_protocol` (wave 1, existing sex-wifi parsers) and
  `fuzz_wifi_tbt_kms_edid` (wave 26) with seeds and `[[bin]]` entries;
  `fuzz/Cargo.toml` gains sex-wifi, sex-thunderbolt (with `alloc`) and sex-kms.

Changed on the way:
- sex-thunderbolt: the megawave change added an unconditional
  `extern crate alloc`, which broke the sexusb target build ("no global memory
  allocator found"; sexusb has no heap). `usb4_tunnel` and `dp_mst_dock` are now
  behind a new `alloc` feature (and `cfg(test)`), so sexusb builds as before.
- `fuzz_wifi_tbt_kms_edid` included sex-kms and sex-thunderbolt sources
  through `#[path]`; it now depends on the crates. Its VC-table check asserted
  64 slots where the planner has 63 payload slots (slot 0 is the MTP header),
  so it failed on its first input. It now checks `USABLE_VC_SLOTS`.

Review fixes (Codex review on the PR):
- `dp_mst_dock`: attaching a monitor identity that is already connected at
  another address reused its ID and orphaned the first VC allocation; it is now
  refused (`MstError::IdentityInUse`). After a detach compacts the VC table,
  each connected monitor's copy of its allocation is refreshed.
- `uvc15_pipeline`: a packet that toggles FID and carries EOF ended two frames
  but returned only the second; completed frames now go through a queue, and
  `pop_frame` hands out the rest. A frame ended by an FID toggle also survives
  an ERR or oversize error on the same packet.
- `atomic_modeset`: routing changes were compared as a 64-bit connector mask,
  so connector IDs of 64 and up were invisible; the comparison now uses the
  sorted connector ID lists.
Each fix has a test.

Left out:
- `fuzz_fde_uvc_ipp_ctap2` (mixes uvc with sexfiles/FDE and CTAP2 code that
  is held or not on master).

Wording: no marketing claims found in the ported files.

Tests: `cargo test --locked` for the five crates; `scripts/kms_host_gate.sh`,
`scripts/thunderbolt_host_gate.sh`, `scripts/wifi_host_gate.sh` and
`scripts/flash_host_gate.sh` pass. The target consumers sexnet, sexusb, sexuvc,
sexacpi and sexdisplay build for `x86_64-sex.json`. The two fuzz targets were
built with stable cargo in `fuzz/` and ran from their seeds (60-90 s each)
without a crash after the fix above.
