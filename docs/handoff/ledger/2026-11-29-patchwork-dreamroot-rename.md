# 2026-11-29: sexshop becomes Patchwork, Date becomes Dreamroot

Asked by Andreas: the app store keeps its logo but gets a name about grafting
(he offered Patchdeck, Patchwork, Patchcraft, Patchbox; Patchwork fits the fabric
theme and graft/prune). The calendar Date takes the name of the Dreamroot app it
shares `dreamroot-core` with.

## What changed

- Window titles: `apps/store` says **Patchwork** (title and sidebar header);
  `apps/calendar` says **Dreamroot**.
- Launcher (Voyeur/Spotlight) tiles: Patchwork (monogram PW, same `sexshop` icon) and
  Dreamroot (DR, same `date` icon). Aliases `patchwork`, `sex-shop` -> `sexshop`;
  `dreamroot` -> `date`. Keywords keep the old names so searching them still finds the apps.
- Super panel quick tile, SilkBar System menu ("Graft Apps (Patchwork)..."), background
  app name and menu ("Open Patchwork"), Voyeur Updates keywords.
- Spindle: `patchwork` opens the store with the same network and package grants as
  `sexshop`/`store`; Tab completes it; `dreamroot` opens the calendar (program `date`), and `run dreamroot` resolves through the alias table.
- Spindle TUI bars: "Patchwork · Grafting/Pruning Packages".
- Icons: `sex_icons::app_for("patchwork")`, `app_for("dreamroot")` give the old icons.
- Docs: `docs/user/apps/patchwork.md` (was sexshop.md), `docs/user/apps/dreamroot.md`
  (was date.md), user README, Spindle and security docs, DESIGN_GUARDRAILS, APP_NAMES table.

## What deliberately did not change (on-disk / ABI names)

- Program files stay `/bin/sexshop` and `/bin/date` (`sexos_build_spec.toml` dest names).
  `sex-config::PROGRAMS` (append-only login-start and notification bits), the Files
  data folder `/data/sexshop`, `packages::RESERVED` (PR #902), the store gate
  (`scripts/store_gate.py`) and the x17's existing `/bin` copies all key on them.
  Renaming the files later means: a new `PROGRAMS` entry plus a migration of
  `/data/sexshop`, and pruning the old `/bin` copies in the same OTA push.
- `servers/sexshop` (the old, disabled object-store stub) is not the app and keeps its name.
- Rust identifiers (`AppKind::SexShop`) and serial tags.
