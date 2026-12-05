# SPDX-License-Identifier: GPL-3.0-only
"""Every syscall number and settings id has exactly one claim file in
spec/allocations/, so two branches that pick the same number collide in git."""
import re
import sys
import tomllib
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
ALLOC = ROOT / 'spec' / 'allocations'
# Top-level arms of the syscall dispatch (eight spaces in), e.g. `        86 => ...`.
ARM = re.compile(r'^ {8}(\d+(?:\s*\|\s*\d+)*)\s*=>', re.M)
CONFIG_ID = re.compile(r'pub const ([A-Z0-9_]+): *u16 *= *(\d+);')


def claims(kind):
    out = {}
    for path in sorted((ALLOC / kind).glob('*.toml')):
        data = tomllib.loads(path.read_text())
        out[int(path.stem)] = (path.name, data)
    return out


def syscall_numbers():
    text = (ROOT / 'kernel/src/syscalls/mod.rs').read_text()
    return {int(n) for arm in ARM.findall(text) for n in re.split(r'\s*\|\s*', arm)}


def config_ids():
    text = (ROOT / 'crates/sex-config/src/lib.rs').read_text()
    block = text[text.index('pub mod id {'):]
    block = block[:block.index('\n}\n')]
    return [(name, int(v)) for name, v in CONFIG_ID.findall(block)]


def next_free(kind):
    used = set(claims(kind))
    return max(used, default=0) + 1


class Allocations(unittest.TestCase):
    def test_claim_files_are_well_formed(self):
        for kind, width in (('syscall', 3), ('config', 4)):
            for number, (name, data) in claims(kind).items():
                self.assertRegex(name, rf'^\d{{{width}}}\.toml$', f'{kind}/{name}: zero-padded number')
                self.assertEqual(set(data) - {'name', 'note', 'status'}, set(), f'{kind}/{name}')
                self.assertTrue(str(data.get('name', '')).strip(), f'{kind}/{name} needs a name')
                self.assertIn(data.get('status', 'live'), ('live', 'retired'), f'{kind}/{name}')
            names = [d['name'] for _, d in claims(kind).values() if d.get('status') != 'retired']
            self.assertEqual(len(names), len(set(names)), f'{kind}: a live name is claimed twice')

    def test_every_syscall_arm_is_claimed(self):
        claimed = claims('syscall')
        missing = sorted(syscall_numbers() - set(claimed))
        self.assertEqual(missing, [], 'add spec/allocations/syscall/NNN.toml for each (see its README)')

    def test_every_live_syscall_claim_is_served(self):
        unserved = sorted(n for n, (_, d) in claims('syscall').items()
                          if d.get('status') != 'retired' and n not in syscall_numbers())
        self.assertEqual(unserved, [], 'mark a syscall the kernel no longer serves status = "retired"')

    def test_every_config_id_is_claimed_with_its_name(self):
        claimed = claims('config')
        ids = config_ids()
        self.assertEqual(len({v for _, v in ids}), len(ids), 'two sex_config::id constants share a number')
        for name, value in ids:
            self.assertIn(value, claimed, f'add spec/allocations/config/{value:04}.toml for {name}')
            self.assertEqual(claimed[value][1]['name'], name, f'config id {value} is claimed by another name')


if __name__ == '__main__':
    if sys.argv[1:2] == ['--next']:
        print(next_free(sys.argv[2]))
    else:
        unittest.main()
