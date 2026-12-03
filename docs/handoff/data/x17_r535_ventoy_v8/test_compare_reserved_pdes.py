import struct
import unittest
from pathlib import Path

from compare_reserved_pdes import COMMAND, CONTROL, PARAM_BYTES, PREFIX, compare
from extract_promotion import HEAD
from extract_vas import decode


V6_RAW = (Path(__file__).resolve().parent.parent / 'x17_r535_ventoy_v6'
          / 'hardware_x17_deec2a70'
          / 'v6-deec2a70-ba4d-4695-bf34-422a8c510a64' / 'control.bin')


def receipt(params: bytes, status: int = 0) -> str:
    header = CONTROL.pack(0xc1d00009, 0x90f10001, COMMAND, 0, PARAM_BYTES, 0)
    reply_header = CONTROL.pack(0xc1d00009, 0x90f10001, COMMAND, status, PARAM_BYTES, 0)
    rows = []
    for side, summary, frame in (
        ('request', 'bytes=208 rows=13', header + params),
        ('reply', 'bytes=Some(208)', reply_header + params),
    ):
        rows.append(f'{PREFIX} side={side} {summary} complete=1')
        for offset in range(0, len(frame), 16):
            hex_row = ', '.join(f'{byte:02x}' for byte in frame[offset:offset + 16])
            rows.append(f'{PREFIX}_row side={side} offset={offset:#04x} data=[{hex_row}]')
    return '\n'.join(rows)


class CompareReservedPdesTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.raw = V6_RAW.read_bytes()
        cls.params = bytes.fromhex(decode(cls.raw)['pairs'][0]['request']['params_hex'])

    def test_exact_and_normalized_results_use_real_linux_pair(self):
        result = compare(receipt(self.params), self.raw, 0)
        self.assertEqual(result['linux_record_offsets'], {'request': 1160, 'reply': 1424})
        self.assertTrue(result['request']['exact_match'])
        self.assertTrue(result['reply']['exact_match'])
        self.assertNotEqual(result['linux_identity']['client'], result['sexos_identity']['client'])

        params = bytearray(self.params)
        struct.pack_into('<Q', params, 40, 0x200000)
        result = compare(receipt(params), self.raw, 0)
        self.assertFalse(result['request']['exact_match'])
        self.assertTrue(result['request']['normalized_match'])
        self.assertEqual(result['request']['sexos']['addresses']['level_physical'][0], 0x200000)
        self.assertTrue(all(40 <= diff['offset'] < 48 for diff in result['request']['byte_differences']))

        struct.pack_into('<I', params, 56, 2)
        result = compare(receipt(params), self.raw, 0)
        self.assertFalse(result['request']['normalized_match'])
        self.assertEqual(result['request']['sexos']['layout']['levels'][0]['aperture'], 2)

    def test_rejects_incomplete_or_failed_sexos_exchange(self):
        log = receipt(self.params)
        rows = log.splitlines()
        for invalid in (
            '\n'.join(rows[:-1]),
            '\n'.join(rows + [rows[-1]]),
            log.replace('bytes=Some(208) complete=1', 'bytes=Some(208) complete=0'),
            receipt(self.params, status=31),
        ):
            with self.subTest(last_line=invalid.splitlines()[-1]):
                with self.assertRaises(ValueError):
                    compare(invalid, self.raw, 0)

    def test_rejects_loss_or_failed_selected_linux_pair(self):
        log = receipt(self.params)
        raw = bytearray(self.raw)
        head = list(HEAD.unpack_from(raw))
        head[3] = 1
        HEAD.pack_into(raw, 0, *head)
        with self.assertRaisesRegex(ValueError, 'lossy'):
            compare(log, raw, 0)
        raw = bytearray(self.raw)
        # First reply record + 24-byte recorder header + RPC result offset.
        struct.pack_into('<I', raw, 1424 + 24 + 16, 31)
        with self.assertRaisesRegex(ValueError, 'nonzero completion'):
            compare(log, raw, 0)
        with self.assertRaisesRegex(ValueError, 'index out of range'):
            compare(log, self.raw, -1)
