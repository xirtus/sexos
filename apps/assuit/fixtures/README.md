# Assuit document fixtures

These five user guides are actual SexOS documentation from `docs/user/apps/`.
`generate.py` turns each guide into a styled DOCX using the bundled document
runtime's `python-docx`; bundled LibreOffice converts each DOCX to ODT. The
committed files are inputs to the WordCraft round-trip tests, so they do not
depend on either generator at test time.

The set covers long paragraphs, headings, lists, direct bold and italic runs, code-like
lines, and Unicode text from Assuit, Spreadeagle, Vellum, Loom, and Date.
