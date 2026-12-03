#!/usr/bin/env python3
"""Exercise the offline correlator with bounded fixtures built from real records."""
import struct
import unittest

import correlate_alloc as correlation
from extract_promotion import HEAD, RECORD, RPC, CONTROL
from test_promotion import RAW


def fixture(*, before_channel=(), remove=(), move_pde=False, vas_handle=None):
    """Reuse the complete first v6 child tree and synthesize its ninth entry."""
    raw = RAW.read_bytes()
    positions = [3928, 4124, 4320, 4464, 4608, 4700, 4792, 4928, 5064, 5328,
                 5592, 6040, 7012, 7652]
    records = {}
    for offset in positions:
        _, _, _, _, captured = RECORD.unpack_from(raw, offset)
        records[offset] = bytearray(raw[offset:offset + RECORD.size + captured])
    for offset in (7012, 7652):
        struct.pack_into('<I', records[offset], RECORD.size + RPC.size + CONTROL.size + 40, 9)
    if vas_handle is not None:
        for offset in (5592, 6040):
            struct.pack_into('<I', records[offset], RECORD.size + RPC.size +
                             correlation.extract_alloc.ALLOC.size + correlation.CHANNEL_VAS_OFFSET,
                             vas_handle)
    if move_pde:
        positions[8:12] = [5592, 6040, 5064, 5328]
    else:
        positions[10:10] = before_channel
    if before_channel == (5064, 5328):
        # Distinguish the competing physical roots without changing identity.
        for offset in (5064, 5328):
            duplicate = records[offset][:]
            struct.pack_into('<Q', duplicate, RECORD.size + RPC.size + CONTROL.size + 40, 0x123000)
            records[-offset] = duplicate
        positions[10:12] = [-5064, -5328]
    payload = b''.join(records[offset] for offset in positions if offset not in remove)
    return HEAD.pack(b'R535V5\0\0', 65536 - HEAD.size, len(payload), 0, 0) + payload


def reused_fixture(*, omit_free=False, fail_free=False, overlap=False):
    # Both VAS generations and explicit frees come from the start of v6.
    # Attach the synthetic golden channel/promotion to the reused client.
    real = RAW.read_bytes()
    topology = bytearray(real[HEAD.size:3928])
    free_req = 1688 - HEAD.size
    free_reply = 1760 - HEAD.size
    record_bytes = RECORD.size + RPC.size + correlation.extract_alloc.FREE.size
    if omit_free:
        del topology[free_req:free_reply + record_bytes]
    if fail_free:
        struct.pack_into('<I', topology, free_reply + RECORD.size + RPC.size + 12, 1)
    if overlap:
        reply_bytes = topology[free_reply:free_reply + record_bytes]
        del topology[free_reply:free_reply + record_bytes]
        next_alloc_reply = 3264 - HEAD.size - record_bytes
        topology[next_alloc_reply:next_alloc_reply] = reply_bytes

    records = bytearray(fixture()[1688:])
    offset = 0
    while offset < len(records):
        _, _, function, _, captured = RECORD.unpack_from(records, offset)
        payload = offset + RECORD.size + RPC.size
        struct.pack_into('<I', records, payload, 0xc1d00002)
        if function == 76:
            struct.pack_into('<I', records, payload + CONTROL.size + 12, 0xc1d00002)
        offset += RECORD.size + captured
    payload = topology + records
    return HEAD.pack(b'R535V5\0\0', 65536 - HEAD.size, len(payload), 0, 0) + payload


class CorrelationTest(unittest.TestCase):
    def test_complete_chain_uses_exact_handles_and_preserves_wire_records(self):
        raw = fixture()
        report = correlation.correlate(raw)
        self.assertEqual(report['status'], 'correlated')
        golden, = report['golden']
        self.assertEqual(golden['vas_handle'], 0x90f10000)
        self.assertEqual(golden['links']['reserved_pde'], [1160, 1424])
        self.assertEqual(len(golden['links']), 6)
        self.assertEqual(len(report['record_hex_by_offset']), 14)
        for offset, data in report['record_hex_by_offset'].items():
            exact = bytes.fromhex(data)
            self.assertEqual(exact, raw[offset:offset + len(exact)])

    def test_same_handle_different_roots_require_lifecycle_evidence(self):
        result = correlation.correlate(fixture(before_channel=(5064, 5328)))
        self.assertEqual(result['status'], 'ambiguous')
        golden, = result['golden']
        self.assertIn('multiple reserved_pde pairs', golden['reason'])
        self.assertEqual(golden['candidates']['reserved_pde'], [[1160, 1424], [1688, 1952]])
        self.assertNotIn('links', golden)
        pdes = result['reserved_pde_decode']['pairs']
        self.assertNotEqual(pdes[0]['request']['levels'], pdes[1]['request']['levels'])

    def test_duplicate_pdes_are_reported_even_without_channel_allocation(self):
        report = correlation.correlate(fixture(before_channel=(5064, 5328), remove=(5592, 6040)))
        self.assertEqual(report['status'], 'incomplete')
        golden, = report['golden']
        self.assertEqual(golden['same_client_shared_vas_observations'], [
            {'vas': 0x90f10000, 'pairs': [[1160, 1424], [1688, 1952]]},
        ])
        self.assertNotIn('links', golden)

    def test_identical_vas_allocation_reuse_is_not_bound_by_closeness(self):
        result = correlation.correlate(fixture(before_channel=(4792, 4928)))
        self.assertEqual(result['status'], 'ambiguous')
        self.assertEqual(len(result['golden'][0]['candidates']['vas']), 2)

    def test_same_client_without_channel_vas_edge_is_incomplete(self):
        result = correlation.correlate(fixture(vas_handle=0x90f10001))
        self.assertEqual(result['status'], 'incomplete')
        self.assertEqual(result['golden'][0]['same_client_pde_observations'], [[1160, 1424]])
        self.assertEqual(result['golden'][0]['candidates']['reserved_pde'], [])

    def test_missing_allocations_or_wrong_order_leave_oracle_incomplete(self):
        for raw in (fixture(remove=(5592, 6040)), fixture(move_pde=True)):
            with self.subTest(snapshot=len(raw)):
                self.assertEqual(correlation.correlate(raw)['status'], 'incomplete')

    def test_record_loss_and_missing_alloc_reply_are_rejected(self):
        lossy = bytearray(fixture())
        struct.pack_into('<I', lossy, 16, 1)
        with self.assertRaisesRegex(ValueError, 'lossy'):
            correlation.correlate(lossy)
        with self.assertRaisesRegex(ValueError, 'unpaired RM_ALLOC'):
            correlation.correlate(fixture(remove=(6040,)))

    def test_completed_free_distinguishes_two_vas_generations_and_client_reuse(self):
        raw = reused_fixture()
        report = correlation.correlate(raw)
        self.assertEqual(report['status'], 'correlated')
        golden, = report['golden']
        self.assertEqual(golden['links']['client_root'], [2264, 2460])
        self.assertEqual(golden['links']['reserved_pde'], [3400, 3664])
        self.assertEqual(golden['retired_allocations']['vas'], [
            {'allocation': [888, 1024], 'free': [1688, 1760]},
        ])
        for offset in (1688, 1760):
            exact = bytes.fromhex(report['record_hex_by_offset'][offset])
            self.assertEqual(exact, raw[offset:offset + 72])

    def test_missing_failed_or_overlapping_free_cannot_retire_a_vas(self):
        for variant in ('omit_free', 'fail_free', 'overlap'):
            with self.subTest(variant=variant):
                report = correlation.correlate(reused_fixture(**{variant: True}))
                self.assertEqual(report['status'], 'ambiguous')
                self.assertNotIn('links', report['golden'][0])

    def test_real_v6_window_with_child_only_is_incomplete(self):
        result = correlation.correlate(RAW.read_bytes())
        self.assertEqual(result['golden'], [])
        self.assertEqual(result['status'], 'incomplete')


if __name__ == '__main__':
    unittest.main()
