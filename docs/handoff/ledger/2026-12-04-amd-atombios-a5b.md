# AtomBIOS command-table interpreter (slice A5b, ASUS TUF A14)

- `crates/sex-gpu-amd/src/atom.rs`: runs the VBIOS's own command tables (DIG encoder,
  PHY transmitter, pixel clock, display power gating) on the CPU against the leased
  display registers, so DCN 3.5's PHY bring-up needs no DMUB firmware. `vbios::Rom`
  now also returns the master command table offset (ROM header +0x1E).
- Proven against amdgpu's interpreter (`atom.c`, `atom.h`, `amdgpu_atombios.c`), line by
  line: the 126-opcode map (MUL32/DIV32 for PS/WS only), operand kinds and the
  alignment/destination tables, WS specials 0x40-0x48, switch/case markers, jump
  conditions, CALL_TABLE parameter shift, SETDATABLOCK 0/255, FB scratch bounds,
  register 0 written as a byte address, indirect I/O through the VBIOS's IIO programs
  (write lookup by the whole mode byte, as amdgpu does), PLL/MC/PCI/SYSIO dropped,
  out-of-range PS/WS reads 0xCDCDCDCD, unknown opcode ends the table, nesting limit 32.
- SexOS adds bounds amdgpu leaves open: a step budget in place of its stuck-jump timer,
  jumps and cases must land inside their own table, a case without its marker is an
  error, registers must lie inside the BAR5 lease.
- Remaining guess: none in the interpreter. Which tables and parameter structs the
  modeset passes come next (A5, from `amdgpu_dm`/`dc/bios/command_table2.c`).

## Tests
`scripts/kms_host_gate.sh` (new `crates/sex-gpu-amd/tests/atom.rs`: field moves and ALU
ops, compare/jump/switch, budget, nested tables, data blocks, MUL32/DIV32, FB scratch,
IIO index/data pair, register block and register 0, lease bound, damage never panics).
