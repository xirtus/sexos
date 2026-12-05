# Security audit and fuzzing, round 2 (2026-12-05)

Mega wave lane L11. Round 1 was the kernel audit of 2026-11-18
(docs/handoff/KERNEL_SECURITY_AUDIT_2026_11_18.md, S1-S18). This round looks at what
landed since: sexgate and xsh remote access (#1113, #1116, #1128), service page loans
and exit watches (#1088), PCIe hot-plug moved to the ACPI service (#1111), program rules
moved out of the kernel (#1129), the Realtek Wi-Fi driver (#1090, #1136) and the
localization layer.

## Findings

| Id | Where | Severity | What | Status |
|---|---|---|---|---|
| K1 | kernel `service_restart`, `app_resources` | Medium | A service that lent pages to a program (`LEND`/`LEND_WRITE`) and then crashed kept them mapped in the program until the next watch scan, while its new run reused the same arena frames: the program could read the new run's memory (other clients' data) or, with a writable loan, change it. | Patch handed to the kernel thread (lands in its next kernel PR): loans of a restarting lender end before the new run starts. |
| K2 | `sex_pdx::power::pci_write_reserved` | Medium | The ACPI service's PCI firmware window refused BAR and ROM writes outside hot-plug ports but not a bridge's prefetchable upper halves (0x28-0x2f) or a bridge's ROM BAR (0x38-0x3b): bridge windows and ROMs could be moved anywhere. | Same kernel patch. |
| K3 | kernel `hotplug::below` | Low-medium | "Below a hot-plug port" read bus ranges from every recorded port, including a dock's downstream port that itself sits below a port. Its bus register is writable through the same gate, so the ACPI service could stretch the range over any bus and then rewrite the NVMe's or GPU's BARs. | Same kernel patch: only top-level ports count. |
| G1 | `sexgate-core` shell (`CapHost`) | Medium | Paths from the shell engine reached `Files` uncleaned (NUL bytes; any spelling the engine passes through). `StdFiles` refuses `..`, so no escape was reached, but the caps were checked on a different spelling than the one acted on. | Fixed here: every `CapHost` path is cleaned first. |
| G2 | `sexgate-core` SFTP open-for-write, rename; shell write | Low | `Files` was asked whether a path exists before the key's caps were checked (contract: Files sees only checked paths). No observable oracle was found, but a write-only or rename request touched paths outside the grant. | Fixed here: caps first. |
| G3 | `sexgate-core` SFTP | Low (DoS) | Out-of-order write chunks were capped at 16 MiB per upload, and a channel may hold 64 uploads: 1 GiB of server memory per channel. | Fixed here: 16 MiB per channel. |
| G4 | `sexgate-core` X9 staging | Low (DoS) | A stream could start any number of staged uploads, each an open upload. | Fixed here: 64 per stream. |
| L1 | `sex-l10n` Fluent formatting | Medium (DoS) | Message references multiplied text without bound: `x = {x}{x}{x}{x}{x}{x}{x}{x}abcdefgh` (37 bytes) formatted to 287 MB in one second; ten references, or a chain of tenfold references, run out of memory. A bad language pack could freeze every app that shows a string. | Fixed here (with the languages thread's OK): a formatted message stops at 64 KiB. |
| W1 | `sex-wifi-rtw` firmware parser (`fw.rs`) | Low | `sec.mssc * SECURITY_SIGLEN` takes the whole 32-bit section word from the firmware file and overflows (`sig * idx` has the same shape): a bad firmware file gives a wrong section trailer in release builds. Reads stay bounds-checked. | Fixed by the A14 drivers thread in PR #1157 (Linux wraps here too; we refuse the file). |
| Q1 | `spindle-shell` parser | Low | A list or record that failed part way inside `( ... )` left the paren depth at 0, so the closing `-= 1` underflowed (panic in debug builds, wrong newline handling in release). | Fixed here: depth saved and restored. |
| Q2 | `spindle-shell` error rendering | Low-medium | An error whose span ended inside a multi-byte character (any mistyped command with non-ASCII text) panicked while rendering the message: Spindle, Whorl and the xsh shell could be crashed by input. | Fixed here: spans snap to character boundaries. |

Fuzz repros for G1, L1, Q1 and Q2 are in `fuzz/repros/security-round2/` (replay with
`cargo fuzz run -O --debug-assertions TARGET FILE` in `fuzz/`).

## Reviewed, no finding

- `watch`/`unwatch`/`lend`/`take_back` (syscalls 63/64 `WATCHER` ops): a watch needs a
  call in flight from the run (`inbox.owes`), programs cannot watch, a loan needs the
  lender's own watch on the current run, the target leaf must be empty, loans are
  user, NX, on the run's key; `take_back` bounds the index and checks the lender;
  `service_memory::hole` cannot free a lent frame (LENT counted before the leaf read).
- Program image scan (`sex_pdx::program_image::parse`, `program_code::Scan`): every
  offset bounded, W^X per segment, no two segments in one page, relocations only
  `R_X86_64_RELATIVE` into a segment; WRPKRU/XRSTOR/XRSTORS refused at any offset after
  relocations, across page runs, on load and on hotswap (`service_restart::replace_image`).
- `sex-program-rules` (new crate): fuzzed with invariants (no change before every check
  passes, no page handed off twice, grants exact); 8M executions, nothing found.
- Realtek RTL8852CE (`sex-wifi-rtw`): firmware container and image parsing, efuse maps,
  C2H events, RX/release rings with a hostile chip, efuse reader against hostile
  registers; 1.5M built-in-mutator inputs clean, libFuzzer found W1 only.
- sexgate SFTP/X9 after the fixes: every request type against caps; nothing further.

## Notes for later (not fixed here)

- `bring_in` (`sex-program-rules`) accepts a protection key of 16 or more and shifts it
  into the leaf's NX/high bits. The kernel only passes a row's key (< 16), so this is
  hardening: refuse `pkey >= 16`.
- The ACPI service may still write any device's command register (bus mastering), MSI
  capability and a bridge's control register (secondary bus reset) through the firmware
  window. With per-device IOMMU domains DMA stays confined; MSI writes and resets are a
  denial of service at worst until interrupt remapping lands (mega wave L49-L51).
- `assurance.yml` fuzzed 11 of the ~80 parser targets; `fuzz-nightly.yml` now runs all
  of them every night on the overflow fork, with the corpus kept in the Actions cache.

## A host test for K1 (for the kernel model suite)

Model the loan table and the restart path in `fuzz/models` like `reply_credit`: a lender
L lends a writable page P (frame F) to run R; L crashes; the restart path runs. Check, at
every interleaving point loom explores: once L's new run is admitted, no leaf of R maps
F, and `LENT` equals the number of live loans. Run it with and without a concurrent
`poll_exit_notifications` holding `APPS` (the restart must retry, never skip).
