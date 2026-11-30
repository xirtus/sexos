# Spindle greets with the lips and the machine (2026-11-29)

Andreas asked for the startup splash other terminals have: the mark in text on the
left, the machine on the right, the palette below.

- `fetch` (one name now; the third-party `fastfetch`/`neofetch` names are gone) shows
  the host, OS, kernel, uptime, programs, shell (Qlue), terminal (Spindle, font, theme),
  CPU (its own name from CPUID), memory, disks, battery and local address. A line is left
  out when the system does not say.
- The lips are drawn from the brand's own shape (`sex_pdx::brand::coverage_row`, per
  docs/BRAND.md, never a copied bitmap): each cell is 4 x 8 pixels of the mark, filled cells
  spell `SeX` along each row and the bottom of the upper lip
  reads `SeX.OS` (Andreas), edges fade through `:` and `.`, its colour the Bright gradient. 24 to 44 cells
  wide, whatever the facts leave; too narrow for both, the facts go below.
- Spindle shows it when it opens (`[term.splash] rows=N` on serial); `splash = off` in
  spindle.conf turns it off.
- Disks and the address are asked once at open (`shell_host::learn_machine`); the
  address shows only when Spindle holds the network.
- Tests: spindle-shell `fetch_lips_from_coverage_side_by_side_or_stacked`, spindle-panes
  `config_splash_on_by_default_and_turns_off`.
