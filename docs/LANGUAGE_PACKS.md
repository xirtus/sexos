# Language packs (spelling dictionaries)

SexOS checks spelling with Hunspell dictionaries. American English is built in; every other
language, British, Canadian and Australian English included, is a **Language pack** the person grafts or prunes in **Settings › Languages** (tick or untick).

- **Built-in English**: the SCOWL 2026.02.25 Hunspell dictionary (size 60) for American
  English, embedded into Assuit and the other Craft apps by `craft-proof`
  from `assets/craft-i18n/` (see its README). Licence: SCOWL's MIT/BSD-style notices; the Moby
  hyphenation list is public domain. GPL-3 compatible.
- **Packs**: WordCraft's Language packs, storytold/craft-i18n release `language-packs-2`
  (75 packs). The release's `index.json` is pinned by SHA-256 (`b35c7aef…`, the same pin
  WordCraft uses) and kept in `assets/language-packs/`; `scripts/language_packs_catalog.py`
  turns it into `crates/sex-langpacks/src/catalog.rs`. Each pack is pinned by its own SHA-256:
  Settings refuses a download that differs by one byte, and unpacks only `pack.toml`,
  `spelling.aff`, `spelling.dic`, `hyphenation.pat` and `LICENCES/*`.
- **SexOS's own packs**: British (`en-gb`), Canadian (`en-ca`) and Australian (`en-au`)
  English, SCOWL 2026.02.25 from the same craft-i18n commit, built byte for byte reproducibly by
  `scripts/build_scowl_packs.py` into `assets/language-packs/scowl/` and listed in
  `assets/language-packs/sexos-packs.json`. They download from the commit that added them
  (raw.githubusercontent.com/Xaebia/sexos/ca6c878a…), pinned by SHA-256 like the others.
  They follow English at the top of the list. Settings marks the one the time zone's region
  writes in as **Suggested** (London, Dublin, Auckland: UK; Toronto, Vancouver: Canada; every
  Australia zone: Australia; other regions their own language), and never grafts it by itself.
- **Where they live**: `/Machine/LanguagePacks/<locale>/`. Files lets every program read that
  folder (`@/Machine/LanguagePacks`) and only the system's Settings change it.
- **Japanese and Chinese** (PRC, Taiwan) have no spelling list: words are not separated by
  spaces and text is typed through an input method. They are listed, without a checkbox.

## Licences

Packs are separate data files read at run time, never linked into a program, so grafting one
is aggregation and every pack may be offered whatever its licence. The last column says
whether the pack's licence would also allow building it into a GPL-3 program; most "separate
data only" packs are so only because of their TeX hyphenation patterns (LPPL-1.3c) or an
MPL-1.1/GPL-2.0-only dictionary. Each pack carries its upstream licence texts in `LICENCES/`.

| Locale | Language | Download | Licence (SPDX) | GPL-3 combinable |
|---|---|---|---|---|
| en-gb | English (United Kingdom) | 163 KB | LicenseRef-SCOWL | yes |
| en-ca | English (Canada) | 163 KB | LicenseRef-SCOWL | yes |
| en-au | English (Australia) | 164 KB | LicenseRef-SCOWL | yes |
| es | Español (España) | 224 KB | MPL-2.0 AND MIT | yes |
| es-mx | Español (México) | 228 KB | MPL-2.0 AND MIT | yes |
| pt-br | Português (Brasil) | 1183 KB | MPL-2.0 AND BSD-3-Clause | yes |
| pt-pt | Português (Portugal) | 222 KB | (GPL-2.0-only OR LGPL-2.1-only OR MPL-1.1) AND BSD-3-Clause | yes |
| fr | Français | 311 KB | MPL-2.0 AND MIT | yes |
| de | Deutsch (Deutschland) | 1126 KB | (GPL-2.0-only OR GPL-3.0-only) AND MIT | yes |
| it | Italiano | 325 KB | GPL-3.0-only AND MIT | yes |
| hr | Hrvatski | 222 KB | (GPL-2.0-only OR LGPL-2.1-only OR MPL-1.1) AND LPPL-1.3c | separate data only |
| sr-latn | Srpski (latinica) | 863 KB | MPL-2.0 AND LPPL-1.3c | separate data only |
| sr | Српски | 901 KB | MPL-2.0 AND LPPL-1.3c | separate data only |
| bs | Bosanski | 120 KB | MPL-1.1 AND LPPL-1.3c | separate data only |
| ru | Русский | 506 KB | LicenseRef-BSD-Lebedev AND LPPL-1.3c | separate data only |
| ka | ქართული | 468 KB | MIT AND CC-BY-4.0 AND MIT | yes |
| el | Ελληνικά | 1733 KB | MPL-1.1 AND MIT | separate data only |
| he | עברית | 840 KB | AGPL-3.0-or-later | yes |
| pl | Polski | 1118 KB | Apache-2.0 AND MIT | yes |
| tr | Türkçe | 1760 KB | MIT AND LPPL-1.3c | separate data only |
| ko | 한국어 | 620 KB | GPL-3.0-only | yes |
| vi | Tiếng Việt | 18 KB | GPL-2.0-only | separate data only |
| af | Afrikaans | 404 KB | LGPL-2.0-or-later AND MIT | yes |
| ar | العربية | 1125 KB | MPL-1.1 | separate data only |
| be | Беларуская | 1344 KB | (LGPL-3.0-only OR CC-BY-SA-4.0) AND MIT | yes |
| bg | Български | 278 KB | (GPL-2.0-or-later OR LGPL-2.0-or-later OR MPL-1.1) AND LicenseRef-hyph-bg | separate data only |
| ca | Català | 658 KB | (LGPL-2.1-or-later OR GPL-2.0-or-later) AND LPPL-1.3c | separate data only |
| ca-valencia | Català (valencià) | 659 KB | (LGPL-2.1-or-later OR GPL-2.0-or-later) AND LPPL-1.3c | separate data only |
| cs | Čeština | 841 KB | GPL-2.0-only AND GPL-2.0-or-later | separate data only |
| cy | Cymraeg | 252 KB | LGPL-3.0-or-later AND MIT | yes |
| da | Dansk | 783 KB | MPL-1.1 AND MIT | separate data only |
| de-at | Deutsch (Österreich) | 1125 KB | (GPL-2.0-only OR GPL-3.0-only) AND MIT | yes |
| de-ch | Deutsch (Schweiz) | 1124 KB | (GPL-2.0-only OR GPL-3.0-only) AND MIT | yes |
| eo | Esperanto | 164 KB | GPL-2.0-or-later AND LPPL-1.3c | separate data only |
| es-ar | Español (Argentina) | 223 KB | MPL-2.0 AND MIT | yes |
| es-bo | Español (Bolivia) | 221 KB | MPL-2.0 AND MIT | yes |
| es-cl | Español (Chile) | 221 KB | MPL-2.0 AND MIT | yes |
| es-co | Español (Colombia) | 236 KB | MPL-2.0 AND MIT | yes |
| es-cr | Español (Costa Rica) | 220 KB | MPL-2.0 AND MIT | yes |
| es-cu | Español (Cuba) | 221 KB | MPL-2.0 AND MIT | yes |
| es-do | Español (República Dominicana) | 220 KB | MPL-2.0 AND MIT | yes |
| es-ec | Español (Ecuador) | 220 KB | MPL-2.0 AND MIT | yes |
| es-gq | Español (Guinea Ecuatorial) | 263 KB | MPL-2.0 AND MIT | yes |
| es-gt | Español (Guatemala) | 220 KB | MPL-2.0 AND MIT | yes |
| es-hn | Español (Honduras) | 220 KB | MPL-2.0 AND MIT | yes |
| es-ni | Español (Nicaragua) | 220 KB | MPL-2.0 AND MIT | yes |
| es-pa | Español (Panamá) | 220 KB | MPL-2.0 AND MIT | yes |
| es-pe | Español (Perú) | 225 KB | MPL-2.0 AND MIT | yes |
| es-ph | Español (Filipinas) | 254 KB | MPL-2.0 AND MIT | yes |
| es-pr | Español (Puerto Rico) | 220 KB | MPL-2.0 AND MIT | yes |
| es-py | Español (Paraguay) | 220 KB | MPL-2.0 AND MIT | yes |
| es-sv | Español (El Salvador) | 220 KB | MPL-2.0 AND MIT | yes |
| es-us | Español (Estados Unidos) | 219 KB | MPL-2.0 AND MIT | yes |
| es-uy | Español (Uruguay) | 220 KB | MPL-2.0 AND MIT | yes |
| es-ve | Español (Venezuela) | 221 KB | MPL-2.0 AND MIT | yes |
| et | Eesti | 707 KB | LGPL-2.0-or-later AND MIT | yes |
| fa | فارسی | 309 KB | Apache-2.0 | yes |
| ga | Gaeilge | 379 KB | GPL-2.0-or-later AND MIT | yes |
| gl | Galego | 1296 KB | GPL-3.0-only AND Unlicense | yes |
| hi | हिन्दी | 1030 KB | GPL-2.0-or-later AND MIT | yes |
| hu | Magyar | 893 KB | MPL-2.0 AND MPL-1.1 | separate data only |
| hy | Հայերեն | 270 KB | MPL-1.1 AND LGPL-3.0-only | separate data only |
| id | Bahasa Indonesia | 170 KB | LGPL-3.0-only AND GPL-2.0-only | separate data only |
| is | Íslenska | 621 KB | CC-BY-SA-3.0 AND LPPL-1.3c | separate data only |
| lt | Lietuvių | 292 KB | BSD-3-Clause AND MIT | yes |
| lv | Latviešu | 334 KB | LGPL-2.1-or-later AND LGPL-2.1-only | yes |
| mk | Македонски | 513 KB | GPL-3.0-or-later AND GPL-1.0-or-later | yes |
| nb | Norsk bokmål | 1734 KB | GPL-2.0-only AND CC-BY-4.0 AND FSFAP | separate data only |
| nl | Nederlands | 756 KB | BSD-3-Clause AND MIT | yes |
| nn | Norsk nynorsk | 1382 KB | GPL-2.0-only AND CC-BY-4.0 AND FSFAP | separate data only |
| ro | Română | 529 KB | MPL-1.1 | separate data only |
| sk | Slovenčina | 585 KB | MPL-2.0 AND MIT | yes |
| sl | Slovenščina | 982 KB | LGPL-2.0-or-later AND MIT | yes |
| sq | Shqip | 592 KB | GPL-2.0-or-later AND MIT | yes |
| sv | Svenska | 1084 KB | LGPL-3.0-only AND LPPL-1.3c | separate data only |
| sv-fi | Svenska (Finland) | 652 KB | LGPL-3.0-only AND LPPL-1.3c | separate data only |
| sw | Kiswahili | 207 KB | LGPL-2.1-or-later | yes |
| ta | தமிழ் | 303 KB | MPL-1.1 AND MIT | separate data only |
