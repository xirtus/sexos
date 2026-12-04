# AMD IP discovery parser and Strix Halo ids (ASUS TUF A14 bring-up, step 1)

Andreas ordered an ASUS TUF A14 (2026, FA401EA: Ryzen AI Max+ 392, Radeon 8060S) as the
AMD test machine. This is the first hardware-free slice of its bring-up.

- `crates/sex-gpu-amd/src/discovery.rs`: parses AMD's IP discovery binary (table v1, v3, v4,
  32- and 64-bit bases, several dies), checks both checksums, and answers "which version is
  block X, where are its register segments". Every read is bounds-checked. Format from the
  MIT-licensed `discovery.h`; ledger table 2 updated.
- `asic::from_discovery` + `Layout::for_dcn`: a Radeon's own table picks the DCN register
  layout; DCN versions SexOS has not checked (1.x, 4.x) get none rather than a wrong one.
- Strix Halo `1002:1586` (DCN 3.5.1, GC 11.5.1) in the chip table, `confirmed: false`.
- `sex-hwdb`: the A14's parts named (Radeon 8060S, its HDMI audio, ACP, PSP, XDNA 2 NPU,
  xHCI, Realtek RTL8852CE Wi-Fi, Samsung PM9C1a) with advice lines for the GPU and Wi-Fi.

## Tests
`scripts/kms_host_gate.sh` (new `crates/sex-gpu-amd/tests/discovery.rs`: Strix Halo-shaped
table, harvest, 64-bit bases, two dies, damaged tables, every truncation and byte change);
`scripts/hwdb_host_gate.sh` (new `crates/sex-hwdb/tests/tuf_a14.rs`).
