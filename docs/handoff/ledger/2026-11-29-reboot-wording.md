# 2026-11-29: "Reboot", not "Restart"

Andreas prefers the word Reboot. The UI now says it everywhere a person restarts the machine:
- SilkBar lips-logo menu: "Reboot..." (`silkbar_menus`, `MenuAction::Reboot`).
- Spotlight tile `do-reboot` "Reboot" (keywords still find it by "restart"); palette command
  name "Reboot" (`COMMAND_LIST`, search words "power restart").
- Files updater/installer and Settings installer messages say "Reboot to ...".
Spindle's `restart` command is left for the Spindle makeover. Internal names
(`Command::Restart`, `power::RESTART`, logs) are unchanged.
Gates: launcher_search_gate types "reboot" and expects `do-reboot`; power_acpi_gate picks "Reboot".
