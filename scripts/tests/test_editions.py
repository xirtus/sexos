# SPDX-License-Identifier: GPL-3.0-only
"""spec/editions.toml and scripts/compose_edition.py: every edition is cut from one build, keeps
the build's own files, and boots the way limine.cfg says (docs/EDITIONS.md)."""
import importlib.util, re, tempfile, tomllib, unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location('compose_edition', ROOT / 'scripts/compose_edition.py')
ce = importlib.util.module_from_spec(spec); spec.loader.exec_module(ce)


def built_names(folder):
    """Files the build spec puts under iso_root/FOLDER."""
    text = (ROOT / 'sexos_build_spec.toml').read_text()
    return set(re.findall(rf'iso_root/{folder}/([A-Za-z0-9_.-]+)', text))


def fake_build(tmp):
    """An iso_root shaped like the build's: the real limine.cfg and one small file per
    module, program and firmware pack the spec makes."""
    root = Path(tmp) / 'iso_root'
    for folder in ('servers', 'apps', 'programs', 'firmware'):
        (root / folder).mkdir(parents=True)
        for n in built_names(folder):
            (root / folder / n).write_bytes(f'{folder}/{n}'.encode())
    (root / 'boot/limine').mkdir(parents=True)
    (root / 'boot/limine/limine-uefi-cd.bin').write_bytes(b'efi')
    (root / 'sexos-kernel').write_bytes(b'kernel')
    (root / 'boot.img').write_bytes(b'old boot image')
    (root / 'limine.cfg').write_text((ROOT / 'limine.cfg').read_text())
    return root


class Editions(unittest.TestCase):
    def setUp(self):
        self.editions = ce.load()
        self.tmp = tempfile.TemporaryDirectory()
        self.root = fake_build(self.tmp.name)

    def tearDown(self):
        self.tmp.cleanup()

    def compose(self, key):
        out = Path(self.tmp.name) / key
        r = ce.compose(key, self.editions[key], self.root, out)
        ce.same_files(self.root, out / 'iso_root')
        return r, out / 'iso_root'

    def test_three_editions_with_stable_ids(self):
        self.assertEqual(set(self.editions), {'flagship', 'ultralight', 'server'})
        self.assertEqual(len({e['channel'] for e in self.editions.values()}), 3)

    def test_flagship_is_the_build_unchanged(self):
        _, dest = self.compose('flagship')
        for f in self.root.rglob('*'):
            rel = f.relative_to(self.root).as_posix()
            if f.is_file() and rel != 'boot.img':
                self.assertTrue((dest / rel).is_file(), rel)
        self.assertEqual((dest / 'limine.cfg').read_text(), (self.root / 'limine.cfg').read_text())

    def test_every_edition_composes_and_keeps_the_same_kernel(self):
        for key in self.editions:
            _, dest = self.compose(key)
            self.assertEqual((dest / 'sexos-kernel').read_bytes(), b'kernel', key)

    def test_ultralight_keeps_the_desktop_but_not_the_big_apps(self):
        _, dest = self.compose('ultralight')
        cfg = (dest / 'limine.cfg').read_text()
        self.assertNotIn(':SexOS with NVIDIA GPU', cfg)
        self.assertNotIn('NVGSP.PAK', cfg)
        self.assertIn('boot:///servers/silk-shell', cfg)
        for gone in ('gestalt', 'polyamour', 'assuit', 'chess'):
            self.assertFalse((dest / 'programs' / gone).exists(), gone)
        for kept in ('loom', 'jot', 'kaleidoscope', 'tatami', 'sexshop'):
            self.assertTrue((dest / 'programs' / kept).exists(), kept)

    def test_server_boots_to_a_console_without_desktop_apps_or_firmware(self):
        _, dest = self.compose('server')
        cfg = (dest / 'limine.cfg').read_text()
        self.assertTrue(self.editions['server']['bootable'])
        self.assertIn('boot:///servers/silk-shell', cfg)
        self.assertIn('boot:///apps/spindle', cfg)
        for gone in ('firmware/wifi.pack', 'firmware/sof.pack', 'NVGSP.PAK', 'sexgpu-nv'):
            self.assertNotIn(gone, cfg, gone)
        self.assertEqual([f.name for f in (dest / 'firmware').iterdir()], [])
        for gone in ('loom', 'jot', 'kaleidoscope', 'gestalt', 'tatami', 'qupid'):
            self.assertFalse((dest / 'programs' / gone).exists(), gone)
        for kept in ('ssh', 'zebra', 'drag', 'python'):
            self.assertTrue((dest / 'programs' / kept).exists(), kept)

    def test_bootable_edition_may_not_drop_a_boot_service_its_menu_starts(self):
        ed = dict(self.editions['ultralight'], boot_services=['*', '-silk-shell'])
        with self.assertRaisesRegex(ce.EditionError, 'silk-shell'):
            ce.compose('ultralight', ed, self.root, Path(self.tmp.name) / 'broken')

    def test_a_named_file_the_build_did_not_make_is_an_error(self):
        ed = dict(self.editions['ultralight'], programs=['loom', 'no-such-program'])
        with self.assertRaisesRegex(ce.EditionError, 'no-such-program'):
            ce.compose('ultralight', ed, self.root, Path(self.tmp.name) / 'broken')

    def test_budget(self):
        ed = dict(self.editions['server'], budget_mib=0)
        with self.assertRaisesRegex(ce.EditionError, 'budget'):
            ce.compose('server', ed, self.root, Path(self.tmp.name) / 'broken')

    def test_menu_drop_names_real_entries(self):
        titles = {t for t, _ in ce.entries((ROOT / 'limine.cfg').read_text())[1]}
        for key, ed in self.editions.items():
            self.assertLessEqual(set(ed['menu_drop']), titles, key)

    def test_chosen_lists(self):
        self.assertEqual(ce.chosen(['*', '-b'], ['a', 'b', 'c']), {'a', 'c'})
        self.assertEqual(ce.chosen(['a'], ['a', 'b']), {'a'})


if __name__ == '__main__':
    unittest.main()
