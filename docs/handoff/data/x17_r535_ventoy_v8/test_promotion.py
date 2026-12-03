#!/usr/bin/env python3
"""Regression checks against the committed, lossless x17 R535 v6 raw oracle."""
import importlib.util
from pathlib import Path
import struct
import sys
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
RAW = HERE.parent / 'x17_r535_ventoy_v6/hardware_x17_deec2a70/v6-deec2a70-ba4d-4695-bf34-422a8c510a64/control.bin'


def module(name: str):
    spec = importlib.util.spec_from_file_location(name, HERE / f'{name}.py')
    result = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(result)
    return result


extract = module('extract_promotion')
gsp_patch = module('patch_gsp_promotion')
decoder_patch = module('patch_v5_decoder')
comparison = module('compare_sexos_log')
vas = module('extract_vas')
alloc = module('extract_alloc')


class PromotionTest(unittest.TestCase):
    def test_real_v6_child_pairs_are_complete_and_correlated(self):
        result = extract.decode(RAW.read_bytes())
        self.assertEqual(len(result['pairs']), 3)
        self.assertEqual(result['golden_pairs'], 0)
        self.assertEqual([p['request']['record_offset'] for p in result['pairs']],
                         [7012, 16272, 21960])
        for pair in result['pairs']:
            self.assertEqual(pair['reply']['control_status'], 0)
            self.assertEqual(pair['request']['entry_count'], 8)
            self.assertEqual([e['id'] for e in pair['request']['entries']],
                             [0, 4, 2, 3, 5, 6, 9, 10])
            self.assertEqual(len(pair['request']['params_hex']), 1120)

    def test_missing_golden_and_loss_are_fail_closed(self):
        raw = bytearray(RAW.read_bytes())
        with self.assertRaisesRegex(ValueError, 'no successful golden'):
            extract.decode(raw, require_golden=True)
        struct.pack_into('<I', raw, 16, 1)  # dropped counter
        with self.assertRaisesRegex(ValueError, 'lossy'):
            extract.decode(raw)

    def test_failed_nine_entry_reply_is_not_a_golden_success(self):
        raw = bytearray(RAW.read_bytes())
        # The first complete child pair has eight entries. Change both wire
        # counts to nine, then fail the RM control reply in the original bytes.
        for offset in (7012, 7652):
            struct.pack_into('<I', raw, offset + extract.RECORD.size +
                             extract.RPC.size + extract.CONTROL.size + 40, 9)
        struct.pack_into('<I', raw, 7652 + extract.RECORD.size +
                         extract.RPC.size + 12, 31)
        result = extract.decode(raw)
        self.assertEqual(result['golden_seen'], 1)
        self.assertEqual(result['golden_pairs'], 0)
        with self.assertRaisesRegex(ValueError, 'no successful golden'):
            extract.decode(raw, require_golden=True)

    def test_pinned_patch_anchors_are_unique(self):
        old = (gsp_patch.OLD_FILTER + '\n' + gsp_patch.OLD_RECV + '\n' +
               gsp_patch.OLD_SEND + '\n' +
               '\t\tu32 cpuRmGfid;\n\t};\n\tu8  data[];\n};\n')
        updated = gsp_patch.apply(old)
        self.assertIn(gsp_patch.MARKER, updated)
        self.assertIn('0x90f10106', updated)
        self.assertIn('case 0x90f1:', updated)
        self.assertIn('rpc->function == 10)', updated)
        with self.assertRaisesRegex(ValueError, 'already present'):
            gsp_patch.apply(updated)
        self.assertIn(decoder_patch.NEW, decoder_patch.apply(decoder_patch.OLD))
        self.assertIn('10, 72, 73, 76, 103', decoder_patch.NEW)

    def test_real_v6_rm_object_tree_pairs_are_lossless_and_correlated(self):
        raw = bytearray(RAW.read_bytes())
        result = alloc.decode(raw)
        self.assertEqual(result['classes'],
                         {'root': 6, 'device': 6, 'subdevice': 6, 'vas': 6, 'c56f': 4})
        self.assertEqual(result['successful_pairs'], 28)
        first_reply = result['pairs'][0]['reply']['record_offset']
        struct.pack_into('<I', raw, first_reply + alloc.RECORD.size + 24, 0xffffffff)
        with self.assertRaisesRegex(ValueError, 'unpaired'):
            alloc.decode(raw)
        raw = bytearray(RAW.read_bytes())
        struct.pack_into('<I', raw, 16, 1)
        with self.assertRaisesRegex(ValueError, 'lossy'):
            alloc.decode(raw)

    def test_real_v6_free_pairs_include_exact_successful_vas_teardown(self):
        raw = bytearray(RAW.read_bytes())
        report = alloc.decode(raw)
        self.assertEqual(len(report['free_pairs']), 42)
        pair = report['free_pairs'][0]
        self.assertEqual([pair[side]['record_offset'] for side in ('request', 'reply')],
                         [1688, 1760])
        for record in pair.values():
            self.assertEqual((record['client'], record['parent'], record['object'], record['status']),
                             (0xc1d00002, 0, 0x90f10000, 0))
        self.assertEqual(pair['reply']['rpc_outer_status'], 0)
        self.assertEqual(pair['reply']['rpc_private_status'], 0)
        struct.pack_into('<I', raw, 1760 + alloc.RECORD.size + alloc.RPC.size + 8, 0)
        with self.assertRaisesRegex(ValueError, 'unpaired FREE reply'):
            alloc.decode(raw)

    def test_real_v6_vas_roots_are_lossless_and_local_video(self):
        result = vas.decode(RAW.read_bytes())
        self.assertEqual(len(result['pairs']), 6)
        self.assertEqual(result['successful_pairs'], 6)
        for pair in result['pairs']:
            self.assertEqual(pair['request']['page_size'], 0x20000000)
            self.assertEqual(pair['request']['params_hex'], pair['reply']['params_hex'])
            self.assertTrue(all(level['aperture'] == 1 for level in pair['request']['levels']))
        raw = bytearray(RAW.read_bytes())
        struct.pack_into('<I', raw, 16, 1)
        with self.assertRaisesRegex(ValueError, 'lossy'):
            vas.decode(raw)

    def test_sexos_rows_require_exact_offsets_and_full_560_bytes(self):
        first = extract.decode(RAW.read_bytes())['pairs'][0]['request']
        payload = bytes.fromhex(first['params_hex'])
        rows = [f'[nvidia.gr.golden] phase=promotion_request_row offset=0x{i:02x} '
                f'data=[{", ".join(f"{b:02x}" for b in payload[i:i+16])}]'
                for i in range(0, len(payload), 16)]
        self.assertEqual(comparison.sexos_params('\n'.join(rows)), payload)
        with self.assertRaisesRegex(ValueError, 'missing'):
            comparison.sexos_params('\n'.join(rows[:5] + rows[6:]))
        result = comparison.compare('\n'.join(rows), RAW.read_bytes(), 0)
        self.assertEqual(result['entry_diffs'], [])
        self.assertEqual(result['linux_pair_kind'], 'other')
        with self.assertRaisesRegex(ValueError, 'no successful Linux golden'):
            comparison.compare('\n'.join(rows), RAW.read_bytes(), None, golden=True)

    def test_structural_comparison_separates_relocation_from_abi_change(self):
        first = extract.decode(RAW.read_bytes())['pairs'][0]['request']
        linux = bytes.fromhex(first['params_hex'])
        relocated = bytearray(linux)
        struct.pack_into('<I', relocated, 4, 0xc1d00099)  # new RM client
        struct.pack_into('<Q', relocated, 24, 0x20000000)  # new VAS base
        struct.pack_into('<Q', relocated, 48, 0x12345000)  # new VRAM page
        self.assertEqual(comparison.structural_fields(linux),
                         comparison.structural_fields(relocated))
        self.assertNotEqual(comparison.address_shape(linux),
                            comparison.address_shape(relocated))
        struct.pack_into('<Q', relocated, 48 + 16, 0x2000)  # changed MAIN size
        self.assertNotEqual(comparison.structural_fields(linux),
                            comparison.structural_fields(relocated))


if __name__ == '__main__':
    unittest.main()
