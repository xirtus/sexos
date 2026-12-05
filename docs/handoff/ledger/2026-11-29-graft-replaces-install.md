# 2026-11-29: "Graft" replaces "install" in what the person sees

Andreas settled the terms: **graft** replaces "install" (an arborist's word for joining a
new part to a living system), **hotswap** stays the word for a kernel or system upgrade
with no reboot, and neither "inject" nor "hotwire" is used. Written into
docs/DESIGN_GUARDRAILS.md section 6.

Changed: UI text in Tatami (storage pane: Plan Graft, Graft Now, Graft Update,
facts), sexshop (Graft / Grafted buttons, Prune instead of Uninstall), Spindle help and
messages, sexfiles graft/package/update replies, Kaleidoscope extensions page, Qupid Kodi
add-ons, Brootlite, Filigree, Corset refusals, Loom "isn't grafted",
and the user docs (docs/USING_SEXOS.md, docs/user/; installation-and-updates.md is now
grafting-and-updates.md).

New commands, old ones kept as aliases: Spindle `graft` (= `install`, including
`graft parts` and `graft replace N`), `pkg graft`, `store graft`, `qupid --graft`,
`filigree graft-check`. (The Spindle window's demo bars TUI for install/remove is left to
#888, which hands those commands to Whorl; #888 already sends `graft` there.) The tether refuses `graft ... go` exactly as it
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
Restart and pick SexOS"), and sexfiles "A package may not install the system program" (#888
edits the line above it). A follow-up changes those once #884 and #888 merge.

Safety fix found while proving this on the x17 (test 49): `graft parts` listed the running
SexOS store (#9, 97 GiB, holding /bin and /data) as "replaceable", and the A/B slots were
locked only by the 1.5 GiB size rule. Replacing was already refused at plan time (a SexOS
disk plans as `Exists`), but the listing and Tatami offered it. Now SexOS's own partitions
are protected like the ESP and MSR: listed as `LOCKED (SexOS system or store)`, refused by
`plan` with `Invalid` (before the "SexOS is already here" check, so the lock message wins), and not selectable in Tatami. Host test:
crates/sex-disk installs_beside_windows_without_touching_it.
