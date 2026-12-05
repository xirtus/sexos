#!/usr/bin/env python3
"""Builds the per-script UI faces the font pack adds to the fallback fonts
(scripts/gen_fallback_fonts.py), so every language SexOS speaks draws with letter
shapes its readers expect (docs/LOCALIZATION.md):

  NotoSansGreek-UI-Regular.ttf, -Bold   Noto Sans cut to Greek: proportional Greek
                                        for the UI (Geist has none)
  NotoSansGeorgian-Regular.ttf, -Bold   unchanged
  NotoSansHebrew-Bold.ttf               unchanged (Regular is a fallback font already)
  NotoSansCJK-TC-Subset.otf             Noto Sans CJK TC, Big5 (13,000 characters) and
                                        Bopomofo: Taiwan's own character shapes
  NotoSansCJK-JP-Subset.otf             Noto Sans CJK JP, JIS X 0208 and kana:
                                        Japanese kanji shapes
  NotoSansCJK-KR-Hangul.otf             Noto Sans CJK KR, all 11,172 Hangul syllables
                                        and jamo (the SC cut has only 2,350)
  NotoSansCJK-{SC,TC,JP,KR}-UI.otf      the boot font pack's cuts: only the characters
                                        of SexOS's own words (crates/sex-l10n catalogs
                                        and language names), with CJK punctuation, kana
                                        (JP) and Bopomofo (TC); under 1 MB together.
                                        Re-run after changing a catalog.

All SIL Open Font License 1.1. Inputs as Debian/Ubuntu ship them:
  apt install fonts-noto-core fonts-noto-cjk python3-fonttools
or pass --noto DIR --cjk FILE pointing at extracted packages.
"""
import argparse, shutil, subprocess, sys, tempfile
from pathlib import Path
from fontTools.ttLib import TTCollection

ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / 'assets/fonts/noto'

def charset(codec, rows, cols):
    s = set()
    for r in rows:
        for c in cols:
            try: s.add(bytes([r, c]).decode(codec))
            except Exception: pass
    return s

def subset(src, out, text=None, unicodes=None):
    cmd = [sys.executable, '-m', 'fontTools.subset', str(src), '--no-hinting', '--layout-features=',
           '--name-IDs=*', f'--output-file={out}']
    if text is not None: cmd.append(f'--text-file={text}')
    if unicodes: cmd.append('--unicodes=' + ','.join(unicodes))
    subprocess.run(cmd, check=True)

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--noto', default='/usr/share/fonts/truetype/noto')
    ap.add_argument('--cjk', default='/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc')
    a = ap.parse_args()
    noto, cjk = Path(a.noto), Path(a.cjk)
    OUT.mkdir(parents=True, exist_ok=True)
    greek = ['U+0370-03FF', 'U+1F00-1FFF', 'U+0020-007E', 'U+00A0-00FF', 'U+2010-2027', 'U+2030-205E']
    for w in ('Regular', 'Bold'):
        subset(noto / f'NotoSans-{w}.ttf', OUT / f'NotoSansGreek-UI-{w}.ttf', unicodes=greek)
        shutil.copyfile(noto / f'NotoSansGeorgian-{w}.ttf', OUT / f'NotoSansGeorgian-{w}.ttf')
    shutil.copyfile(noto / 'NotoSansHebrew-Bold.ttf', OUT / 'NotoSansHebrew-Bold.ttf')
    faces = {f['name'].getDebugName(1) or '': f for f in TTCollection(str(cjk)).fonts}
    hi = list(range(0xA1, 0xFF))
    punct = ['U+3000-303F', 'U+FF00-FFEF', 'U+2010-2027']
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        def cut(family, chars, unicodes, out):
            src = tmp / (family.replace(' ', '') + '.otf')
            faces[family].save(str(src))
            text = tmp / 'chars.txt'
            text.write_text(''.join(sorted(chars)))
            subset(src, OUT / out, text, unicodes)
        big5 = charset('big5', range(0xA1, 0xFA), list(range(0x40, 0x7F)) + hi)
        cut('Noto Sans CJK TC', big5, punct + ['U+3100-312F', 'U+31A0-31BF', 'U+02C7', 'U+02CA-02CB', 'U+02D9'], 'NotoSansCJK-TC-Subset.otf')
        jis = charset('euc_jp', range(0xA1, 0xF5), hi)
        cut('Noto Sans CJK JP', jis, punct + ['U+3040-30FF', 'U+31F0-31FF'], 'NotoSansCJK-JP-Subset.otf')
        cut('Noto Sans CJK KR', set(), punct + ['U+AC00-D7A3', 'U+1100-11FF', 'U+3130-318F', 'U+A960-A97F', 'U+D7B0-D7FF'], 'NotoSansCJK-KR-Hangul.otf')
        words = set()
        for f in sorted((ROOT / 'crates/sex-l10n').glob('catalogs/*.ftl')) + sorted((ROOT / 'crates/sex-l10n').glob('src/*.rs')):
            words |= set(f.read_text(encoding='utf-8'))
        is_han = lambda c: 0x2E80 <= ord(c) <= 0x9FFF or 0xF900 <= ord(c) <= 0xFAFF or 0x20000 <= ord(c)
        is_kana = lambda c: 0x3040 <= ord(c) <= 0x30FF or 0x31F0 <= ord(c) <= 0x31FF
        is_hangul = lambda c: 0xAC00 <= ord(c) <= 0xD7A3 or 0x1100 <= ord(c) <= 0x11FF or 0x3130 <= ord(c) <= 0x318F
        han = {c for c in words if is_han(c)}
        cut('Noto Sans CJK SC', han, punct, 'NotoSansCJK-SC-UI.otf')
        cut('Noto Sans CJK TC', han, punct + ['U+3100-312F'], 'NotoSansCJK-TC-UI.otf')
        cut('Noto Sans CJK JP', han | {c for c in words if is_kana(c)}, punct + ['U+3040-30FF'], 'NotoSansCJK-JP-UI.otf')
        cut('Noto Sans CJK KR', {c for c in words if is_hangul(c)}, punct + ['U+1100-11FF', 'U+3130-318F'], 'NotoSansCJK-KR-UI.otf')
    for p in sorted(OUT.glob('*')):
        print(f'{p.stat().st_size:>9}  {p.name}')

if __name__ == '__main__':
    main()
