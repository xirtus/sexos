# 2026-11-29: "Graft" replaces "install" in what the person sees

Andreas settled the terms: **graft** replaces "install" (an arborist's word for joining a
new part to a living system), **hotswap** stays the word for a kernel or system upgrade
with no reboot, and neither "inject" nor "hotwire" is used. Written into
docs/DESIGN_GUARDRAILS.md section 6.

Changed: UI text in Tatami (storage pane: Plan Graft, Graft Now, Graft Update,
facts), sexshop (Graft / Grafted buttons, Remove instead of Uninstall), Spindle help and
messages, sexfiles graft/package/update replies, Kaleidoscope extensions page, Qupid Kodi
add-ons, Brootlite, Filigree, Corset refusals, Loom "isn't grafted", the Spindle bars TUI,
and the user docs (docs/USING_SEXOS.md, docs/user/; installation-and-updates.md is now
grafting-and-updates.md).

New commands, old ones kept as aliases: Spindle `graft` (= `install`, including
`graft parts` and `graft replace N`), `pkg graft`, `store graft`, `qupid --graft`,
`filigree graft-check`, TUI `graft`. The tether refuses `graft ... go` exactly as it
refuses `install ... go`.

Left alone (ABI, on-disk or log names): serial tags `[files.install.*]`,
`[settings.install.*]`, `[files.pkg.installed]`, `[qupid.kodi.installed]`,
`[web.extension.installed]`, `[term.tui.start]`; wire ops `INSTALL`, `INSTALL_GO`,
`INSTALL_LIST`, `INSTALL_REPLACE` in the Files protocol; Kodi's `installed.txt`; the
boot menu header "Written by SexOS install"; the browser extension API's `onInstalled`
reason "install" and the extensions form field name; Rust identifiers such as
`SidebarView::Install`, `Cmd::Install`, `servers/sexfiles/src/installer.rs`,
`crates/sex-disk/src/install.rs`; the gate scripts, which still send `install go` (store_gate.py now looks for "grafted 1.0, newer here").

Held back to stay clear of open PRs: the Tatami sidebar label "Storage & Disk Installer"
(#892 renames it to "Storage"), and three lines #884 also edits for "Reboot" (Tatami's
"Install completed", the storage fact "the installer changed it", sexfiles "Installed.
Restart and pick SexOS"). A follow-up changes those once #884 merges.
