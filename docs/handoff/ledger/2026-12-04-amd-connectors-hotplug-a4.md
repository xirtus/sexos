# AMD connectors and hot-plug from the VBIOS (slice A4, ASUS TUF A14)

- Kernel (ABI): `boot_memory::amd_vbios` copies the leased Radeon's VBIOS image out of
  ACPI VFCT into fresh pages and grants Display a read-only region `0x4213` in slot 30
  (`display_frames::AMD_VBIOS_SLOT`). `iommu::find_table` is now `pub(crate)`. +16 kernel lines.
- `crates/sex-gpu-amd/src/vbios.rs`: VFCT image lookup by PCI id, AtomBIOS ROM header and
  master data table, display object info v1.4 and v1.5 (connector, UNIPHY encoder = PHY
  A..F, device tag), records (I2C, HPD, connector caps incl. internal panel + backlight,
  encoder caps incl. USB-C), GPIO pin LUT resolving the HPD pin to a DCN HPD block and the
  I2C id to a DDC/AUX line. Layouts from AMD's MIT `atomfirmware.h` / `displayobject.h`.
  The GPIO table's absolute register indexes also cross-check DCN segment 2's base.
- `crates/sex-gpu-amd/src/hpd.rs`: HPD sense, filter enable, a polled `Watch`.
- Display: `[display.amd.vbios]`, one `[display.amd.connector]` per path (kind, PHY, HPD,
  AUX, panel, backlight, USB-C, plugged), DP sink DPCD + EDID, `[display.amd.hotplug]` from
  a once-a-second poll in the main loop. HDMI EDID (DC_I2C engine) comes with A5.

## Tests
`scripts/kms_host_gate.sh` (new `crates/sex-gpu-amd/tests/wiring.rs`: A14-shaped VBIOS in a
VFCT beside a dGPU image, both table revisions, damage/truncation sweep, object ids, HPD poll).
