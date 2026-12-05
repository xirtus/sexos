# SexOS changes to acpi 6.1.1 (MIT OR Apache-2.0)

- `aml/mod.rs`: operation regions in spaces the crate does not handle natively
  (EmbeddedControl, SMBus, GenericSerialBus, ...) now go to the handler installed with
  `install_region_handler`. Upstream returned `LibUnimplemented` even when a handler was
  installed. The handler sees an `OpRegion` whose `base` is the accessed address (region
  base plus field offset) and whose `length` is the access width.
- `aml/mod.rs`, `lib.rs`: `Notify(object, value)` runs `Handler::handle_notify`. Upstream
  had no arm for it and panicked ("Unexpected operation has created in-flight op"), so any
  firmware event method (`_Qxx`, `_Lxx`) that notified a device stopped the interpreter.
- `aml/mod.rs`: `LEqual`/`LLess`/... on strings and buffers compare the whole byte
  sequences, as the ACPI specification says. Upstream cast the first four bytes to an
  integer and panicked (slice length mismatch) on any longer buffer, which every I2C HID
  touchpad's `_DSM` hits with its 16-byte UUID check.
- `aml/mod.rs`: `DerefOf` recognises references by variant. Upstream tested
  `typ() == Reference`, but `typ()` reports what a reference points at, so every
  `DerefOf (PKG [i])` failed with "expected Reference, got Integer" (common in real DSDTs:
  table lookups in `_PRT` helpers, `_BCL` users, vendor WMI methods). A dereferenced buffer
  element reads as an Integer.
- `aml/mod.rs`: a buffer field used as a value (`If (FLD0 == 2)`, `FLD0 + 1`) is read: an
  Integer when it fits the integer width, else a Buffer. Upstream passed the field object
  on and comparisons failed. `CreateXxxField (ArgN, ...)` now points the field at the
  buffer itself rather than the argument slot (reading it panicked). Every WMI method that
  takes its input buffer apart with `CreateByteField` needs both, e.g. Alienware's `WMAX`.
- Removed the upstream `Cargo.lock` and `.cargo_vcs_info.json`.
- `aml/mod.rs`: field lists accept `AccessAs` (changes the access type of the fields
  after it), `Connection (...)` (skipped: a resource template or its name) and extended
  `AccessAs`. Upstream hit `todo!()` on all three, which killed the whole AML namespace
  on the Alienware x17 R1 (its DSDT declares GPIO/I2C fields with them): no touchpad,
  battery, lid or brightness.
- `aml/mod.rs`: every remaining `todo!()` (CopyObject, Match, Load, LoadTable, some
  reference and store forms) returns `AmlError::LibUnimplemented` instead of panicking.
  In `sexacpi` a panic sets all AML aside for the boot; an error fails only the method or
  table that used the construct.
- `aml/mod.rs`: `Not`, `FindSetLeftBit` and `FindSetRightBit` take their target and store
  the result. Upstream started them with an operand and a target but matched one argument
  and panicked, which set all AML aside on the Alienware x17 R1 (no touchpad again, after
  the field list fix). `Divide`/`Mod` by zero return `AmlError::DivideByZero`, shifts by 64
  or more give 0, and every remaining argument mismatch (`else { panic!() }`) or unknown
  store target returns `AmlError::LibUnimplemented`: a bad construct fails its method, not
  the interpreter.
- `aml/mod.rs`: `do_store` now supports `ReferenceKind::RefOf` targets (such as
  `Store(val, Index(PBST, i))` and `Index(Buf, i)`), `Uninitialized`/`String`/`Buffer`/
  `Package` targets, and `Opcode::CopyObject`. `do_field_read` and `do_field_write` now
  implement `FieldUnitKind::Bank` (`BankField`) and `FieldUnitKind::Index` (`IndexField`).
  Upstream returned `LibUnimplemented`, breaking laptop `_BST`/`_BIF`/`_BIX` battery
  packages and indexed EC/lid fields on the Alienware x17 R1.
- `aml/object.rs`, `aml/mod.rs`: `Object::as_integer`, `as_string`, `as_buffer`,
  `to_integer`, and `to_buffer` now unwrap `Object::Reference` (matching `Object::typ()`),
  and `Opcode::Increment`/`Decrement` and `do_field_write` unwrap reference operands before
  matching `Object::Integer`/`Buffer`. Upstream matched only direct variants, failing with
  `ObjectNotOfExpectedType { expected: Integer, got: Integer }` on lid (`_LID`) and local
  increment/decrement paths on the Alienware x17 R1.

- `aml/mod.rs`: `ConcatenateResTemplate` drops each source's end tag and ends the result
  with one end tag (`0x79 0x00`). Upstream kept the first template's end tag in the
  middle and appended `0x78 0x00` (not an end tag), so a parser stopped after the first
  template: the Alienware x17's touchpad `_CRS` (`SBFB` + `SBFG`) lost its GpioInt and
  the pad had no interrupt line.
- `aml/mod.rs`: every `evaluate` runs on its own method stack and drops what a failed
  method left on it, with the namespace levels of the abandoned methods. Upstream shared
  one stack and never emptied it, so after any nested method failed, the next method to
  finish resumed a stale caller: on the Alienware x17 R1 the RTX 3070 power-on
  (`PG00._ON`, then the two-line `PEG1._PS0`) failed with "LogicalOp on Uninitialized".
  A nested method that `Return`s drops its locals level (upstream only did that when a
  method ran off its end), and one that ends without `Return` answers its caller with
  Uninitialized instead of nothing. Test: crates/sex-laptop/tests/dgpu_aml.rs.
- `aml/mod.rs`: `Interpreter::read_value(name, scope)` reads a data object (Integer or
  field) found the way AML finds names. `sexacpi` logs firmware state with it.
- `aml/mod.rs`: `Interpreter::take_last_error_site()` gives the method (and byte offset in its
  code) where the last failed evaluation stopped.
- `aml/mod.rs`: `Acquire` answers False (0) when it got the mutex and True (Ones) when it
  timed out. Upstream answered nothing, so `Local0 = Acquire (...)` stayed Uninitialized; the
  x17 R1's `\MDBG` debug print failed on it, and with it the RTX 3070 `PG00._ON`/`_OFF`.
- `aml/mod.rs`: `LNot` takes one operand (upstream started it with two, so every plain `!x`
  swallowed the next term and failed). `Mid` looks through a Local/Arg holding its source and
  clamps to the source's length. A String stores into a field as its bytes, and any value
  stored into a field is zero-extended or cut to the field's length (upstream read past the
  end of a shorter value). All three found by running the Alienware x17 R1's own dGPU power
  methods on the host: crates/sex-laptop/tests/x17_dgpu_power_aml.rs, tests/aml_ops.rs.
