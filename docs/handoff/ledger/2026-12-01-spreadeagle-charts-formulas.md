# 2026-12-01 Spreadeagle ODS charts and formula coverage

Spreadeagle ODS saves embed a chart document for each chart at its anchor cell.
Series references point to the workbook. The object also contains the GridCraft
chart model so Spreadeagle can restore subtypes, series options and placement.
Six types without a standard ODF 1.3 chart class use an extension class.
Charts in package-local ODF objects are also read directly from standard chart
XML, including classes, orientations, stacking, markers, placement and ranges.
Bubble series keep relative size, Y and X in ODF domain order. Import accepts
arbitrary local object-directory names, including escaped spaces. Independent
fixture external-bubble.ods contains only ODF data and no GridCraft metadata.
External links, inline embedded documents, chart-local data tables and detailed
styling in foreign charts are outside this importer's scope.

The running engine lists all 497 distinct English names in IronCalc's
[language catalogue at 2176cb67](https://github.com/ironcalc/IronCalc/blob/2176cb67dc125c66a2bf542cf69340cdce277f13/generate_language/src/languages.json).
The coverage fixture is the sorted English function-name set at that revision.
Tests check input text and calculated values for 20 formulas after ODS reopen,
then edit a precedent and verify two dependent results change.
Catalogue membership alone does not establish matching behavior on every input.

All 27 Spreadeagle host tests and the locked SexOS release target check passed.
The independently authored bubble fixture and its saved copy both passed OASIS
ODF 1.3 Relax NG validation for spreadsheet and chart content.
