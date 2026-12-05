# PCIe hot-plug leaves the kernel for the ACPI service (stage 3, slice 3b)

Date: 2026-12-05

## What changed

- `kernel/src/hotplug.rs` (about 470 formatted lines: slot polling from the core-0 timer
  tick, bus numbering, BAR sizing and placement, quieting on removal) is now about 50
  lines. BOOT still records every hot-plug port. Two things remain:
  - `hotplug::port(index)`, served to the ACPI service as the new power op
    `FW_HOTPLUG` (25): PCIe capability << 16 | bus << 8 | device << 3 | function.
  - `hotplug::below(bus)`: `FW_PCI` now lets the service write the header registers it
    otherwise refuses (BARs, bridge bus numbers and windows, expansion ROM) only when
    the target bus is inside the live secondary..subordinate range of a recorded port.
    The upstream port's own windows stay out of reach, so nothing placed below it can
    decode outside what firmware gave that port.
- `servers/sexacpi/src/hotplug.rs` is the old kernel code, reading and writing through
  `FW_PCI`: `Hotplug::start()` runs before the AML tables load (hot-plug needs no AML and
  keeps running when the tables never load), `tick()` runs on each pass of the service
  loop (every 64 ms or sooner; the kernel looked every 20 ms; the slot rules use
  timestamps: settle 200 ms, link 100 ms, button 5 s).
- The timer interrupt on core 0 no longer does config-space reads.

## Behaviour

Same rules (`crates/sex-hotplug`), same log lines (`[hotplug.port]`, `[hotplug.power]`,
`[hotplug.bar]`, `[hotplug.arrived]`, `[hotplug.button]`, `[hotplug.left]`,
`[hotplug.failed]`, `[hw.device]` for arrivals). Differences:

- `[hotplug.port]` lines print when the ACPI service starts, not during device discovery.
- An image without the `sexacpi` module has no hot-plug (every shipped image has it).
- If the ACPI service is restarted, slots are read again as at boot: what is present and
  linked counts as up, with no second arrival.
- A refused write logs `[hotplug.write.refused]`.

## ABI

`sex_pdx::power::FW_HOTPLUG = 25` (needs the `FIRMWARE` right). `FW_PCI` accepts header
writes below hot-plug ports.

## Size

Kernel 31,857 to 31,466 formatted code lines; budget 31,950 to 31,550.

## Proof

Host: kernel and service type-check, `scripts/hotplug_host_gate.sh`, the Python suite,
`scripts/check_architectural_truth.py`. CI: `scripts/pcie_hotplug_gate.py` (QEMU root
port: NVMe plugged, removed with the button, plugged again) is the real proof and must
pass unchanged. x17: one normal boot must show the same `[hotplug.port]` lines as before.
