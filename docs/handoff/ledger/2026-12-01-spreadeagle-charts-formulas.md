# 2026-12-01 Spreadeagle ODS charts and formula coverage

Spreadeagle ODS saves embed a chart document for each chart at its anchor cell.
Series references point to the workbook. The object also contains the GridCraft
chart model so Spreadeagle can restore subtypes, series options and placement.
Six types without a standard ODF 1.3 chart class use an extension class.
Reading charts created by other ODS writers remains outside this slice.

The running engine lists all 497 distinct English names in IronCalc's
[language catalogue at 2176cb67](https://github.com/ironcalc/IronCalc/blob/2176cb67dc125c66a2bf542cf69340cdce277f13/generate_language/src/languages.json).
The coverage fixture is the sorted English function-name set at that revision.
Tests evaluate 20 representative formulas through cell entry and ODS reopen.
Catalogue membership alone does not establish matching behavior on every input.

All 25 Spreadeagle host tests and the locked SexOS release target check passed.
The generated spreadsheet and its three embedded chart documents validated
against the OASIS ODF 1.3 Relax NG schema.
