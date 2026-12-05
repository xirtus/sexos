#!/usr/bin/env python3
"""Build SexOS's own English Language packs (en-gb, en-ca, en-au) from SCOWL.

American English is built into the apps; the other Englishes are packs, laid out like
WordCraft's (pack.toml, spelling.aff, spelling.dic, LICENCES/), so craft-proof reads them as
installed English packs. Input: a storytold/craft-i18n checkout (its language-data holds SCOWL
rel-2026.02.25, unmodified). Output: assets/language-packs/scowl/<locale>.tar.zst, byte for
byte reproducible (sorted members, mtime 0, root owner), and the lines to paste into
assets/language-packs/sexos-packs.json.

    python3 scripts/build_scowl_packs.py /path/to/craft-i18n
"""
import hashlib, io, json, pathlib, sys, tarfile
import zstandard

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / "assets/language-packs/scowl"
PACKS = {"en-gb": "English (United Kingdom)", "en-ca": "English (Canada)", "en-au": "English (Australia)"}
UPSTREAM = "https://github.com/storytold/craft-i18n/tree/{commit}/language-data/{locale}"

def member(tar, name, data):
    info = tarfile.TarInfo(name)
    info.size, info.mtime, info.mode, info.uid, info.gid, info.uname, info.gname = len(data), 0, 0o644, 0, 0, "", ""
    tar.addfile(info, io.BytesIO(data))

def main():
    src = pathlib.Path(sys.argv[1])
    commit = __import__("subprocess").check_output(["git", "-C", str(src), "rev-parse", "HEAD"], text=True).strip()
    OUT.mkdir(parents=True, exist_ok=True)
    rows = []
    for locale, name in PACKS.items():
        d = src / "language-data" / locale
        files = {"spelling.aff": (d / "spelling.aff").read_bytes(), "spelling.dic": (d / "spelling.dic").read_bytes(),
                 "LICENCES/LICENCE-SCOWL.txt": (d / "LICENCE-SCOWL.txt").read_bytes()}
        toml = [f'locale = "{locale}"', f'name = "{name}"', 'licence = "LicenseRef-SCOWL"', 'class = "Embeddable"',
                f'version = "{commit}"', f'upstream = "{UPSTREAM.format(commit=commit, locale=locale)}"',
                'licence_texts = ["LICENCE-SCOWL.txt"]', ""]
        for f, data in files.items():
            up = {"spelling.aff": "spelling.aff", "spelling.dic": "spelling.dic"}.get(f, "LICENCE-SCOWL.txt")
            toml += ["[[source]]", f'file = "{f}"',
                     f'url = "https://raw.githubusercontent.com/storytold/craft-i18n/{commit}/language-data/{locale}/{up}"',
                     f'commit = "{commit}"', f'sha256 = "{hashlib.sha256(data).hexdigest()}"',
                     'licence = "LicenseRef-SCOWL"', 'class = "Embeddable"', ""]
        files["pack.toml"] = "\n".join(toml).encode()
        raw = io.BytesIO()
        with tarfile.open(fileobj=raw, mode="w", format=tarfile.USTAR_FORMAT) as tar:
            for f in sorted(files):
                member(tar, f, files[f])
        packed = zstandard.ZstdCompressor(level=19, write_checksum=True).compress(raw.getvalue())
        (OUT / f"{locale}.tar.zst").write_bytes(packed)
        rows.append({"locale": locale, "name": name, "size": len(packed), "sha256": hashlib.sha256(packed).hexdigest(),
                     "licence": "LicenseRef-SCOWL", "source": UPSTREAM.format(commit=commit, locale=locale)})
        print(f"{locale}: {len(packed)} bytes")
    print(json.dumps(rows, indent=1, ensure_ascii=False))

if __name__ == "__main__":
    main()
