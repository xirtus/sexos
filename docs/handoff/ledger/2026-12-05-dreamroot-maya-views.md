# 2026-12-05 Dreamroot becomes a Maya-first calendar

Andreas: the Dreamroot app looked like a plain Gregorian calendar; it should be
the Silkbar Dreamroot tool grown into a full app, wave spells and the Maya ways
of looking at time integrated, easy to switch between views or see both.

- Month and week days wear their Dreamspell kin (tone in dots and bars over the
  traced day sign), a ribbon per 13-day wave spell, gate beads (days 1, 5, 9,
  13) and portal frames; Y (View > Maya Count on Every Day) turns that off.
- New tabs: Wave Spell (V), the wave as a U of 13 day cards to plan in, the
  wave's sign, dates, castle and gate powers inside; 260 Kin (K), the Harmonic
  Module with each kin's civil date this round, the chosen wave tinted,
  portals sage, event dots; Long Count (O), the date as a stela in Maya
  numerals, the piktun / b'ak'tun / k'atun / tun / winal cycles as segment
  bars, and the winal's 20 days with traditional Tzolk'in signs. 1-8 pick tabs.
- Side panel: the chosen day's kin, Long Count and Calendar Round, oracle cross
  beside the wave spell U (as the Silkbar drop-down), then its events.
- Dreamroot's own colour (sage #5c8a68) marks the chosen day and open tab.
- Math lives in dreamroot-core (xirtus/dreamroot c142033: `Cycle`,
  `dreamspell::date_near`, `dreamspell::round`); sex-time, sex-icons and the
  app now pin that rev.
- views::paint draws into any buffer (render wraps it), so a host harness can
  screenshot the views.

Stacks on the Codex Dreamroot port (menus, dialogs, undo) and #1094's sex-office chrome.
