#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Add or check self-wait pins without hand-editing hashes.

  python3 scripts/self_wait_pin.py check
      list every pinned source whose current text has no pin, each with the
      exact `add` command to run after reviewing the change (exit 1 if any)
  python3 scripts/self_wait_pin.py add KIND PATH "why it is safe"
      compute the fingerprint of PATH as check_self_wait.py does and insert one
      line `(KIND, PATH, digest),  # why, DATE` at the top of PINS in
      scripts/self_wait_pins.py. KIND is timed, observer or acpi (acpi pins
      servers/sexacpi/src/main.rs and crates/sex-pdx/src/power.rs together;
      PATH is ignored, pass -). Re-running with the same digest does nothing.

self_wait_pins.py merges with merge=union, so two branches that each add a line
never conflict. A pin is a review receipt: run `add` only after reading the
change and confirming the wait shape is unchanged.
"""
import datetime
import hashlib
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
sys.path.insert(0, str(HERE))
import check_self_wait as gate  # noqa: E402
import shell_source  # noqa: E402

PINS = HERE / 'self_wait_pins.py'
ACPI = gate.ACPI_AUX_SOURCES


def digest(kind, name, root=ROOT):
    if kind == 'acpi':
        return tuple(hashlib.sha256((root / n).read_bytes()).hexdigest() for n in ACPI)
    data = (root / name).read_bytes()
    if kind == 'timed' and name in gate.MODELLED_SOURCES:
        raise SystemExit(f'{name} is checked against tests/model_scheduler_wait.rs, not pinned')
    if kind == 'observer' and name == shell_source.MAIN:
        data = shell_source.flat(root).encode()
    return gate.wait_fingerprint(name, data)


def rows():
    return [tuple(r) for r in gate._pin_rows()]


def stale(root=ROOT):
    """(kind, path) of every pinned source whose current fingerprint is not pinned."""
    have, out = set(rows()), []
    for kind in ('timed', 'observer'):
        for name in sorted({p for k, p, _ in have if k == kind}):
            if not (root / name).is_file():
                continue
            if kind == 'timed' and name in gate.MODELLED_SOURCES:
                continue
            if (kind, name, digest(kind, name, root)) not in have:
                out.append((kind, name))
    if ('acpi', *digest('acpi', '-', root)) not in have:
        out.append(('acpi', '-'))
    return out


def line(kind, name, value, why):
    if kind == 'acpi':
        a, b = value
        tup = f"('acpi', '{a}', '{b}')"
    else:
        tup = f"('{kind}', '{name}', '{value}')"
    why = ' '.join(why.split()).replace('\n', ' ')
    return f"    {tup},  # {why}, {datetime.date.today().isoformat()}"


def add(kind, name, why):
    if kind not in ('timed', 'observer', 'acpi'):
        raise SystemExit('KIND is timed, observer or acpi')
    if not why.strip():
        raise SystemExit('say why the change is safe (it is the review receipt)')
    value = digest(kind, name)
    key = ('acpi', *value) if kind == 'acpi' else (kind, name, value)
    if key in set(rows()):
        print('already pinned:', key)
        return
    text = PINS.read_text()
    head = 'PINS = (\n'
    assert head in text, 'self_wait_pins.py lost its PINS = ( line'
    PINS.write_text(text.replace(head, head + line(kind, name, value, why) + '\n\n', 1))
    print('pinned:', key)


def main(argv):
    if argv[:1] == ['check'] and len(argv) == 1:
        bad = stale()
        for kind, name in bad:
            print(f'stale {kind} pin: {name}\n  after review: python3 scripts/self_wait_pin.py add {kind} {name} "why it is safe"')
        if not bad:
            print('every self-wait pin matches the tree')
        return 1 if bad else 0
    if argv[:1] == ['add'] and len(argv) == 4:
        add(*argv[1:])
        return 0
    print(__doc__)
    return 2


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
