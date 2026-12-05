# English spelling data for craft-proof

Assuit (WordCraft) and the other Craft apps check spelling with `craft-proof`
(storytold/craft-libs). Its build embeds English from `CRAFT_I18N_DIR/language-data`;
`.cargo/config.toml` points that here, with `CRAFT_PROOF_EMBED = "en"` so only English is
built in. Every other language is a Language pack grafted from Settings › Languages
(`crates/sex-langpacks`).

Copied unmodified from [storytold/craft-i18n](https://github.com/storytold/craft-i18n)
`language-data/` at commit `ab8340cb813cbae12398ba1a67fce195a2212a7e`:

| Folder | What | Licence |
|---|---|---|
| `en-us/`, `en-gb/`, `en-ca/`, `en-au/` `spelling.aff` + `spelling.dic` | SCOWL `rel-2026.02.25` Hunspell dictionaries (size 60) for American, British (-ise), Canadian and Australian English | SCOWL: MIT/BSD-style permissive notices, see each `LICENCE-SCOWL.txt` |
| `en-us/en-us.dic` | Moby Hyphenator II word list (hyphenation, and the fallback list) | public domain |
| `en-us/hyphenation.pat` | US English hyphenation patterns | MIT OR Apache-2.0 (craft-i18n) |
| `en-us/en-extra.txt`, `en-us/en-variants.txt` | modern words the lists lack; US/UK spelling pairs | MIT OR Apache-2.0 (craft-i18n) |

All of it is compatible with GPL-3. To update, copy the same four folders from a newer
craft-i18n checkout and change the commit above.
