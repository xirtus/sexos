"""Shell reads every app message through one chain of handlers, so two app->Shell
opcodes with the same number make the first handler swallow the other's messages.
x17 v337: fullscreen::OP_REQUEST (0x10c) ate every OP_PICKER_SHOW and Loom's
Save/Open box never came up. The picker's numbers must be used by nothing else."""
import re, unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PDX = ROOT / 'crates/sex-pdx/src'
CONST = re.compile(r'pub const (\w+): u64 = (0x[0-9a-fA-F_]+|\d+);')


def values():
    for f in sorted(PDX.rglob('*.rs')):
        for name, v in CONST.findall(f.read_text(errors='replace')):
            yield f.name, name, int(v.replace('_', ''), 0)


class PickerOpcodes(unittest.TestCase):
    def test_picker_numbers_are_unique(self):
        found = list(values())
        mine = {n: v for f, n, v in found if f == 'file_chooser.rs' and n in ('OP_PICKER_SHOW', 'OP_PICKER_DONE')}
        self.assertEqual(set(mine), {'OP_PICKER_SHOW', 'OP_PICKER_DONE'})
        for f, n, v in found:
            if f == 'file_chooser.rs' and n in mine:
                continue
            for pn, pv in mine.items():
                self.assertNotEqual(v, pv, f'{f}:{n} = {v:#x} collides with {pn}')


if __name__ == '__main__':
    unittest.main()
