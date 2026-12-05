"""Full-screen wire opcodes never reuse another Shell/Display message number.

The x17 tree had full screen at 0x10C/0x10D, the same numbers as the Save/Open
picker (sex_pdx::file_chooser): Shell took every picker question as a full-screen
request, so Save As never brought Loom up."""
import pathlib, re, unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
PDX = ROOT / 'crates/sex-pdx/src'


def consts(path):
    text = path.read_text()
    return {name: int(value, 16) for name, value in re.findall(r'pub const (OP_\w+|DISPLAY_SET): u64 = (0x[0-9A-Fa-f_]+);', text)}


class FullscreenOpcodes(unittest.TestCase):
    def test_full_screen_clear_of_picker_and_other_pdx_ops(self):
        full = consts(PDX / 'fullscreen.rs')
        self.assertEqual(set(full), {'OP_REQUEST', 'DISPLAY_SET'})
        others = {}
        for path in sorted(PDX.glob('*.rs')):
            if path.name == 'fullscreen.rs':
                continue
            for name, value in consts(path).items():
                others.setdefault(value, []).append(f'{path.name}:{name}')
        for name, value in full.items():
            self.assertNotIn(value, others, f'fullscreen {name}={value:#x} collides with {others.get(value)}')
        picker = consts(PDX / 'file_chooser.rs')
        self.assertTrue({'OP_PICKER_SHOW', 'OP_PICKER_DONE'} <= set(picker))
        self.assertFalse(set(full.values()) & {picker['OP_PICKER_SHOW'], picker['OP_PICKER_DONE']})


if __name__ == '__main__':
    unittest.main()
