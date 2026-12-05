# 2026-12-04: Spreadeagle reads charts from other programs' ODS files

#945 (charts preserved in ODS saves) was overtaken by the megawave port (#1052),
which brought its own ODS chart writer and reader. This change keeps the
megawave code and adds what #945 had and it lacked:

- An object link written as `./Object%201` (escaped space) now finds `Object 1/`.
  Before, such charts were dropped on open.
- A chart is anchored at the cell its frame sits in, instead of always at D2.
- Bubble series: ODF keeps the sizes in the values and y, then x, in
  `chart:domain`. They are read that way and written back that way. A scatter
  series' x comes from its domain.
- A sheet name written as `$Data` loses its `$`, and `&amp;` in a chart title
  is no longer dropped.
- #945's tests ride along: a foreign bubble chart round trip
  (tests/external-bubble.ods), twenty IronCalc formulas surviving an ODS save,
  and the IronCalc function catalogue (tests/ironcalc-functions.txt).
