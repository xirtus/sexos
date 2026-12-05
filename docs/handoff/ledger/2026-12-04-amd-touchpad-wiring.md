# AMD touchpad wired end to end (ASUS TUF A14 bring-up, S2 input)

The AMD touchpad path, built before the A14 arrives. Every value is from Linux unless
named below as a guess.

- Kernel (`boot_memory::amd_fch`, `devmgr`, +27 lines): on a machine with the FCH SMBus
  function (1022:790b), BOOT lends Input the four FCH I2C pages (0xFEDC2000..0xFEDC5000)
  and the GPIO page (0xFED81000) as plain register views at slots 200..204
  (`sex_pdx::touchpad::AMD_FCH_PAGES`), skipping any page RAM or firmware memory
  overlaps, and reserves Input a line if no PCI lease did. Leases stay BOOT-only; the
  addresses come from coreboot's Zen FCH iomap (same on Mendocino, Phoenix, Glinda).
  ACPI still decides which page a pad uses; Input refuses any other.
- Kernel line binding: an ISA input (GSI under 16) is now refused only while the kernel
  drives it (RTE unmasked: keyboard, SCI). The AMD GPIO controller's shared line is GSI 7.
- `sex_pdx::touchpad::Found` (ABI, same message): `platform` (controller address),
  `clock_mhz`, `amd_pin` (pin, trigger, GPIO register offset). Old Intel messages decode
  unchanged.
- sexacpi: a pad controller without `_ADR` is looked up by `_HID` (`AMDI0010` 150 MHz,
  `AMD0010` 133 MHz, Linux acpi_apd.c); `AMDI0019` is refused (Linux takes the PSP
  semaphore before using it). A `GpioInt` on `AMDI0030` gives the pin; the GPIO
  controller's own `_CRS` `Interrupt` is the line.
- sexinput: the FCH controller runs like `i2c-designware-platdrv`: no LPSS page, Linux's
  counts when firmware has no `FMCN`/`SSCN` (`timing::linux_counts`, 132/239 at 400 kHz)
  and Linux's SDA hold (keep the controller's, add RX hold 1 from v1.11). The pin is
  configured as its `GpioInt` says (set_type then unmask). On the shared line: service
  every pin and EOI (`amd_gpio::service`), unmask the line at once; a level pin stays
  masked at the controller until the read quieted the pad, then `amd_gpio::unmask`
  (Linux's `handle_level_irq` + threaded I2C HID handler).
- Not relevant here: Linux's `ACCESS_INTR_MASK` for AMD controllers is a workaround for
  interrupt-driven transfers; ours poll.

Unproven until the A14 boots (look for these log lines):
- the pad's controller is one of the four pages (`[sexacpi.touchpad.fch] ... lent=1`);
- the GPIO line is 7, level, low and nobody else drives it (`[device.irq.line.bound] gsi=7`);
- `_AEI` pins on the same controller: Input masks pins it does not handle, as Linux does
  for pins with no handler, but Linux's gpiolib-acpi handles `_AEI` pins and we don't yet
  (`[sexinput.touchpad.gpio.others]` counts them);
- Linux clears the GPIO wake bits (S0i3/S3, S4 with `_AEI`) at probe; left for the sleep stage.

## Tests
`cargo test -p sex-pdx --test touchpad_found`, `cargo test -p sex-laptop --lib amd_gpio`,
`cargo test -p sex-i2c-dw`.
