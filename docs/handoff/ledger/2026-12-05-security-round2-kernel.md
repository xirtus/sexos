# Security round 2: kernel fixes (lane L11)

Found by the second audit (docs/security/AUDIT_ROUND_2_2026_12_05.md, findings K1-K3).

- K1 `service_restart` + `app_resources::end_loans_of`: a service that lent pages to
  programs (`LEND`/`LEND_WRITE`, #1088) and then crashed kept those pages mapped in the
  programs until the next watch scan, while its new run reused the same arena frames.
  A program could read the restarted service's memory (other clients' data) or, with a
  writable loan, change it. The restart now ends every loan of that lender before the
  new run starts (retrying the tick if the program table is busy).
- K2 `sex_pdx::power::pci_write_reserved`: the ACPI service's PCI window also refused
  writes to BARs and ROM, but not a bridge's prefetchable upper halves (0x28-0x2f) or a
  bridge's ROM BAR (0x38-0x3b), so it could move bridge windows anywhere outside
  hot-plug ports. Both are kept now (type 0 headers have read-only or reserved fields there).
- K3 `hotplug::below`: only top-level hot-plug ports count. A dock's downstream port
  recorded at BOOT sits below another port, so its bus registers were writable through
  the same gate and could stretch "below a port" over every bus.

Pins: app_resources.rs and service_restart.rs hashes, an ACPI aux cohort for power.rs,
spec/abi_inputs.sha256. No observer or wait change.

Landing notes (kernel thread): the top-level port rule is `sex_pdx::power::below_top_port`,
host-tested in `tests/power.rs`; the three host tests that include `service_restart.rs`
got an `app_resources::end_loans_of` stub. Kernel 30,904 (master) to 30,919; budget 30,900
to 30,950, because #1107 and #1137 crossed and left master 4 lines over (see the row in
`docs/DESIGN_GUARDRAILS.md`).
