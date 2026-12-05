# SPDX-License-Identifier: GPL-3.0-only
"""scripts/shell_source.py finds Shell code wherever it lives.

Gates ask it for a function or for the Shell as one text, so moving a function
to another module (or making it pub(crate)) must change neither answer.
"""
import re
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'scripts'))
import shell_source

MAIN = '''#![no_std]
mod wm;
mod shell;
use shell::*;
#[no_mangle]
pub extern "C" fn _start() -> ! { loop { tick(); } }
'''
MOD = '''//! Areas.
mod first;
mod second;
pub(crate) use self::first::*;
pub(crate) use self::second::*;
'''
FIRST = '''//! First area.
use crate::*;
pub(crate) const LIMIT: usize = 4;
pub(crate) unsafe fn tick() {
    let text = "} not the end {"; // } nor this
    let brace = '}'; let raw = r#"}"#;
    if text.len() > LIMIT { helper(brace as u8, raw.len()); }
}
'''
SECOND = '''//! Second area.
use crate::*;
fn helper(a: u8, b: usize) -> usize { a as usize + b }
pub(crate) struct Row { pub(crate) id: u8 }
'''


def tree(root, first=FIRST, second=SECOND):
    src = Path(root) / shell_source.SRC
    (src / 'shell').mkdir(parents=True)
    (src / 'main.rs').write_text(MAIN)
    (src / 'shell/mod.rs').write_text(MOD)
    (src / 'shell/first.rs').write_text(first)
    (src / 'shell/second.rs').write_text(second)
    return Path(root)


class ShellSource(unittest.TestCase):
    def test_actual_layout_is_complete_and_every_function_is_found_once(self):
        files = shell_source.files(ROOT)
        self.assertEqual(files[:2], [shell_source.MAIN, shell_source.MOD])
        on_disk = {path.relative_to(ROOT).as_posix() for path in (ROOT / shell_source.SRC / 'shell').glob('*.rs')}
        self.assertEqual(on_disk, set(files[1:]), 'shell/mod.rs must declare every file in shell/')
        flat = shell_source.flat(ROOT)
        self.assertNotIn('pub(crate) ', flat)
        names = re.findall(r'^(?:unsafe )?(?:extern "C" )?fn (\w+)', flat, re.M)
        self.assertGreater(len(names), 600)
        self.assertEqual(len(names), len(set(names)), 'top-level Shell function names are unique')
        body = shell_source.function('_start', ROOT)
        self.assertTrue(body.startswith('pub extern "C" fn _start()') and body.endswith('}'))
        self.assertEqual(shell_source.module_of('_start', ROOT), 'main')
        for name in ('handle_hid_event', 'desktop_shortcut', 'try_set_focus'):
            module = shell_source.module_of(name, ROOT)
            self.assertTrue(module.startswith('shell::'), name)
            self.assertEqual(shell_source.function(module + '::' + name, ROOT), shell_source.function(name, ROOT))
            self.assertIn(shell_source.function(name, ROOT), flat)

    def test_function_ends_at_its_own_brace_and_ignores_visibility(self):
        with tempfile.TemporaryDirectory() as name:
            root = tree(name)
            body = shell_source.function('tick', root)
            self.assertTrue(body.startswith('unsafe fn tick() {'))
            self.assertTrue(body.endswith('helper(brace as u8, raw.len()); }\n}'))
            self.assertEqual(shell_source.function('shell::first::tick', root), body)
            self.assertEqual(shell_source.function('helper', root), 'fn helper(a: u8, b: usize) -> usize { a as usize + b }')
            with self.assertRaises(ValueError):
                shell_source.function('shell::second::tick', root)
            with self.assertRaises(ValueError):
                shell_source.function('missing', root)
            self.assertEqual(shell_source.owner('const LIMIT:', root), shell_source.SRC + '/shell/first.rs')
            self.assertEqual(shell_source.owner('struct Row { id: u8 }', root), shell_source.SRC + '/shell/second.rs')
            self.assertEqual(shell_source.files(root), [shell_source.MAIN, shell_source.MOD,
                                                        shell_source.SRC + '/shell/first.rs', shell_source.SRC + '/shell/second.rs'])
            self.assertNotIn('//! Areas.', shell_source.flat(root))

    def test_moving_a_function_between_modules_changes_no_answer(self):
        with tempfile.TemporaryDirectory() as before, tempfile.TemporaryDirectory() as after:
            tree(before)
            helper = 'fn helper(a: u8, b: usize) -> usize { a as usize + b }\n'
            tree(after, FIRST + 'pub(crate) ' + helper, SECOND.replace(helper, ''))
            for name in ('tick', 'helper'):
                self.assertEqual(shell_source.function(name, before), shell_source.function(name, after))
            self.assertEqual(shell_source.module_of('helper', before), 'shell::second')
            self.assertEqual(shell_source.module_of('helper', after), 'shell::first')
            self.assertEqual(sorted(shell_source.flat(before).splitlines()), sorted(shell_source.flat(after).splitlines()))

    def test_unsplit_tree_and_copy(self):
        with tempfile.TemporaryDirectory() as name, tempfile.TemporaryDirectory() as other:
            src = Path(name) / shell_source.SRC
            src.mkdir(parents=True)
            (src / 'main.rs').write_text('fn only() {}\n')
            self.assertEqual(shell_source.files(name), [shell_source.MAIN])
            self.assertEqual(shell_source.function('only', name), 'fn only() {}')
            root = tree(other + '/a')
            hit = shell_source.copy(root, other + '/b', 'a as usize + b', 'b')
            self.assertEqual(hit, shell_source.SRC + '/shell/second.rs')
            self.assertEqual(shell_source.function('helper', other + '/b'), 'fn helper(a: u8, b: usize) -> usize { b }')
            self.assertEqual(shell_source.function('tick', other + '/b'), shell_source.function('tick', root))
            with self.assertRaises(ValueError):
                shell_source.copy(root, other + '/c', 'use crate::*;', '')


if __name__ == '__main__':
    unittest.main()
