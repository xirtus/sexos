# One SexOS shell: Qlue in Spindle replaces the old console (2026-11-29)

Andreas (2026-11-29): every command of the old system console must work in the new
terminal; our own shell, not "fish". Shell name proposed: **Qlue** (clew, clue, glue).

## Where things are
- **Old console** = `apps/spindle` (BOOT app, App::Spindle, ~12,800 lines, 137 commands:
  tether, update, pkg, fetch, wifi, volume, power/restart, mount, install, record, play,
  hw, session, diagnostics...). It holds system authority directly: Files sees it as
  Spindle (SPINDLE_TARGETS), Shell trusts it (`is_spindle`), it has the display/storage
  slots, and Files only lets it (or the system Tether app) MOUNT, UPDATE, INSTALL, answer
  package TRUST/CONSENT, and so on.
- **New terminal** = `apps/term`, installed as `/bin/spindle`, a Program row. Authority comes
  only from run grants: `+launch` (start programs on its console relay) and the network.
  It cannot do what the console does, and `tether` there means `/bin/tether` (the ACP
  Tether v2 app), not the console's OTA tether.

## Options
A. **Bridge.** Qlue sends a line the shell does not know to the old console, and the console
   runs it and streams its output back. Fast to deliver all 137 commands at once, but the
   old console stays forever as a hidden service. It also needs a new wake-up path: the
   console blocks waiting for messages, so Files or Shell must notify it, with a per-line
   check that the asker holds `+launch`.
B. **Promote Spindle to the system terminal.** A person-started Spindle (holds `+launch`, opened
   by Shell or the console) gets a named grant, `+system`, that Files and Shell check where
   they check "is Spindle" today. Commands move into Qlue one by one as builtins on
   `sex_app` APIs (tether, update, pkg, wifi, power first). When the last one moves, the
   old console goes, and Shell opens Spindle for the person directly.
C. **Re-host Qlue inside the BOOT console**: give apps/spindle term's renderer and engine.
   Keeps authority where it is, but rewrites rendering in a BOOT context and loses tabs,
   panes and yarns until they are ported.

## Recommendation
**B, with A as a temporary bridge for commands not moved yet.** B ends with one shell and
no second-class window. The authority stays explicit (a grant, checked in Files and Shell)
instead of "whoever is the console". A lets everything work while commands move over.

Order: (1) bridge + `+system` grant plumbing; (2) tether (OTA) in Qlue, because the x17
workflow depends on it; (3) update/pkg/install; (4) wifi/volume/power/session; (5) the
diagnostics; (6) remove the old console. Each step: host tests, QEMU gate, x17 proof.

## Decision (Andreas, 2026-11-29): keep the console as the recovery layer
Andreas: the old console lets us reach the system when something breaks, like a TTY, so
keep it. New shape: **one shell language (Qlue), two hosts.**
- **Spindle** (apps/term, a Program): the daily terminal, tabs/panes/yarns, no system
  authority of its own. System commands (tether, update, pkg, wifi, power...) go over the
  bridge (option A) to the console, which runs them with its authority.
- **Recovery console** (apps/spindle, BOOT): stays, permanently. Needs no Program rows,
  no Files store, no desktop; must open from a fixed key combo even when Shell is broken.
  Same Qlue syntax and the same command set, so nothing is learned twice.
- Option B's "remove the old console" step is dropped. The `+system` grant is not needed:
  authority stays in the console, and the bridge checks `+launch` per line.

## Names (Andreas, 2026-11-29)
- **Qlue**: the shell (one language, both hosts).
- **Spindle**: the everyday terminal (apps/term, /bin/spindle).
- **Whorl**: the recovery console (apps/spindle today, BOOT). Code rename of the crate/app
  comes with the bridge work; UI text says Whorl from now on.

## Bridge built (2026-11-29)
See docs/handoff/ledger/2026-11-29-whorl-desk-bridge.md.
