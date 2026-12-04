# AMD GPIO pins and FCH I2C clock (ASUS TUF A14 bring-up, touchpad groundwork)

AMD laptops put the touchpad on a DesignWare I2C controller that ACPI names `AMDI0010`
(not a PCI function), and its interrupt on a pin of the FCH GPIO controller (`AMDI0030`),
which shares one line for every pin.

- `crates/sex-laptop/src/amd_gpio.rs`: pin register layout, configure/disable/ack values,
  summary decoding, and `service`, which acknowledges every pending pin, writes the
  master EOI and says whether the touchpad's pin fired. Values only; the caller does the
  register access. Bit layout and order of operations checked against Linux's
  `pinctrl-amd.{c,h}` (debounce settle wait on configure, ack = write back the re-read
  value, unhandled pins masked, EOI last); RGPIO pins (256+) not covered yet.
- `crates/sex-i2c-dw/src/timing.rs`: `amd_clock` (150 MHz for `AMDI0010`/`AMDI0019`, 133 MHz for
  `AMD0010`, from acpi_apd.c) so SCL counts are right when firmware gives no `FMCN`/`SSCN`.

Not yet wired: leasing the ACPI-described controllers to sexinput and the shared GPIO
line, which needs the A14's `_CRS` to confirm addresses.

## Tests
`cargo test -p sex-laptop --lib` (simulated controller with write-1-to-clear status),
`cargo test -p sex-i2c-dw`.
