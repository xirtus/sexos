#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Cut one SexOS edition's image out of a finished build (spec/editions.toml, docs/EDITIONS.md).

  scripts/compose_edition.py EDITION --out DIR [--root iso_root] [--boot-img] [--iso]
  scripts/compose_edition.py --report [--root iso_root]

Copies the build's iso_root into DIR/iso_root keeping only the edition's boot services,
programs and firmware, and rewrites limine.cfg to match: menu entries the edition leaves
out go, and module lines for files it left out go. Every file it keeps is the build's own
file, unchanged, so every edition runs the same kernel and the same programs.
--boot-img rebuilds iso_root/boot.img (scripts/make_boot_image.py, needs mtools) and
--iso packs DIR/sexos-EDITION.iso the way the build packs its ISO (needs xorriso and
./limine). --report prints every edition's size without writing anything.
"""
import argparse, fnmatch, hashlib, json, shutil, subprocess, sys, tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
MANIFEST = ROOT / 'spec/editions.toml'
# iso_root folders an edition chooses from, and the manifest list that chooses.
CHOSEN = {'servers': 'boot_services', 'apps': 'boot_services', 'programs': 'programs', 'firmware': 'firmware'}
MIB = 1 << 20


class EditionError(Exception):
    pass


def load(path=MANIFEST):
    data = tomllib.loads(Path(path).read_text())
    editions = data.get('edition') or {}
    for key, ed in editions.items():
        for field in ('name', 'channel', 'bootable', 'boot_services', 'programs', 'firmware', 'menu_drop', 'budget_mib'):
            if field not in ed:
                raise EditionError(f'edition {key}: no {field}')
    return editions


def chosen(patterns, names):
    """The names a list keeps: "*" or a glob adds, "-name" takes back out, in order."""
    keep = set()
    for p in patterns:
        if p.startswith('-'):
            keep -= set(fnmatch.filter(names, p[1:]))
        else:
            keep |= set(fnmatch.filter(names, p))
    return keep


def plan(ed, root):
    """{relative path: keep?} for every file in the folders an edition chooses from,
    and the names its lists ask for that the build did not make."""
    keep, missing = {}, []
    for folder, field in CHOSEN.items():
        d = root / folder
        names = sorted(f.name for f in d.iterdir() if f.is_file()) if d.is_dir() else []
        kept = chosen(ed[field], names)
        for n in names:
            keep[f'{folder}/{n}'] = n in kept
    for field in ('boot_services', 'programs', 'firmware'):
        folders = [f for f, k in CHOSEN.items() if k == field]
        have = {p.split('/', 1)[1] for p in keep if p.split('/', 1)[0] in folders}
        missing += [f'{field}: {n}' for n in ed[field]
                    if not n.startswith('-') and not any(c in n for c in '*?[') and n not in have]
    return keep, missing


def entries(cfg):
    """limine.cfg as (head lines, [(title, lines)]); joined in order it is the file."""
    head, out = [], []
    for line in cfg.splitlines(True):
        if line.startswith(':'):
            # The comment lines right above a title describe that entry and go with it.
            prev, lead = (out[-1][1] if out else head), []
            while prev and prev[-1].startswith('#'):
                lead.insert(0, prev.pop())
            out.append((line[1:].strip(), lead + [line]))
        elif out:
            out[-1][1].append(line)
        else:
            head.append(line)
    return head, out


def module_file(line):
    s = line.strip()
    if not s.startswith('MODULE_PATH=boot:///'):
        return None
    return s.split('boot:///', 1)[1]


def compose_cfg(cfg, ed, present):
    """The edition's limine.cfg: its menu entries, each without modules it left out.
    A bootable edition may not lose a boot service from an entry it keeps, because the
    kernel starts the desktop from those; boot.img is made after compose, so it stays."""
    head, ents = entries(cfg)
    drop = set(ed['menu_drop'])
    unknown = drop - {t for t, _ in ents}
    if unknown:
        raise EditionError(f'menu_drop names entries limine.cfg does not have: {sorted(unknown)}')
    out = list(head)
    kept = 0
    for title, lines in ents:
        if title in drop:
            continue
        kept += 1
        for line in lines:
            f = module_file(line)
            if f is None or f == 'boot.img' or f in present:
                out.append(line)
            elif ed['bootable'] and f.split('/', 1)[0] in ('servers', 'apps'):
                raise EditionError(f'entry "{title}" starts {f}, which this bootable edition leaves out')
    if not kept:
        raise EditionError('every menu entry dropped')
    return ''.join(out)


def compose(key, ed, root, out):
    """Write the edition's iso_root under OUT; return its report."""
    keep, missing = plan(ed, root)
    if missing:
        raise EditionError(f'{key}: the build made no file for ' + ', '.join(missing))
    dest = out / 'iso_root'
    if dest.exists():
        shutil.rmtree(dest)
    present = set()
    for src in sorted(root.rglob('*')):
        rel = src.relative_to(root).as_posix()
        if src.is_dir() or rel == 'boot.img' or rel == 'limine.cfg':
            continue
        if keep.get(rel, True):
            t = dest / rel
            t.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(src, t)
            present.add(rel)
    for folder in CHOSEN:
        (dest / folder).mkdir(parents=True, exist_ok=True)
    (dest / 'limine.cfg').write_text(compose_cfg((root / 'limine.cfg').read_text(), ed, present))
    return report(key, ed, dest)


def report(key, ed, dest):
    size = lambda d: sum(f.stat().st_size for f in (dest / d).iterdir() if f.is_file()) if (dest / d).is_dir() else 0
    total = sum(f.stat().st_size for f in dest.rglob('*') if f.is_file() and f.name != 'boot.img')
    r = {'edition': key, 'name': ed['name'], 'channel': ed['channel'], 'bootable': ed['bootable'],
         'boot_services_mib': round((size('servers') + size('apps')) / MIB, 1),
         'programs': len([f for f in (dest / 'programs').iterdir() if f.is_file()]),
         'programs_mib': round(size('programs') / MIB, 1), 'firmware_mib': round(size('firmware') / MIB, 1),
         'total_mib': round(total / MIB, 1), 'budget_mib': ed['budget_mib']}
    if total > ed['budget_mib'] * MIB:
        raise EditionError(f'{key}: {r["total_mib"]} MiB, over its {ed["budget_mib"]} MiB budget')
    return r


def digest(p):
    return hashlib.sha256(p.read_bytes()).hexdigest()


def same_files(root, dest):
    """Every file the edition kept is the build's file, byte for byte."""
    for f in dest.rglob('*'):
        rel = f.relative_to(dest).as_posix()
        if f.is_file() and rel not in ('limine.cfg', 'boot.img') and digest(f) != digest(root / rel):
            raise EditionError(f'{rel} differs from the build')


def iso(dest, out, key):
    image = out / f'sexos-{key}.iso'
    image.unlink(missing_ok=True)
    subprocess.run(['xorriso', '-as', 'mkisofs', '-R', '-r', '-J', '-b', 'boot/limine/limine-bios-cd.bin',
                    '-no-emul-boot', '-boot-load-size', '4', '-boot-info-table', '--efi-boot',
                    'boot/limine/limine-uefi-cd.bin', '-efi-boot-part', '--efi-boot-image',
                    '--protective-msdos-label', str(dest), '-o', str(image)], check=True, capture_output=True)
    subprocess.run([str(ROOT / 'limine/limine'), 'bios-install', str(image)], check=True, capture_output=True)
    return image


def main():
    p = argparse.ArgumentParser()
    p.add_argument('edition', nargs='?')
    p.add_argument('--root', type=Path, default=ROOT / 'iso_root')
    p.add_argument('--out', type=Path)
    p.add_argument('--manifest', type=Path, default=MANIFEST)
    p.add_argument('--boot-img', action='store_true')
    p.add_argument('--iso', action='store_true')
    p.add_argument('--report', action='store_true')
    a = p.parse_args()
    editions = load(a.manifest)
    try:
        if not (a.root / 'limine.cfg').is_file() or not (a.root / 'sexos-kernel').is_file():
            raise EditionError(f'{a.root} is not a built iso_root (build first)')
        if a.report:
            import tempfile
            with tempfile.TemporaryDirectory() as tmp:
                for key, ed in editions.items():
                    print(json.dumps(compose(key, ed, a.root, Path(tmp) / key)))
            return
        if a.edition not in editions or not a.out:
            p.error(f'give an edition ({", ".join(editions)}) and --out')
        ed = editions[a.edition]
        r = compose(a.edition, ed, a.root, a.out)
        dest = a.out / 'iso_root'
        same_files(a.root, dest)
        if a.boot_img or a.iso:
            if not ed['bootable']:
                raise EditionError(f'{a.edition} does not boot yet (spec/editions.toml bootable = false)')
            subprocess.run([sys.executable, str(ROOT / 'scripts/make_boot_image.py'), '--root', str(dest),
                            '--out', str(dest / 'boot.img')], check=True)
        if a.iso:
            r['iso'] = str(iso(dest, a.out, a.edition))
        print(json.dumps(r))
    except EditionError as e:
        sys.exit(f'[editions] {e}')


if __name__ == '__main__':
    main()
