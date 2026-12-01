from pathlib import Path
import re
import runpy
import unittest


ROOT = Path(__file__).resolve().parents[2]
receipt = runpy.run_path(str(ROOT / 'scripts/x17_nvidia_sweep_receipt.py'))
inspect = receipt['inspect']
inspect_flush = receipt['inspect_flush']


def fixture():
    records = [
        '[boot.kernel_entry] tsc=720',
        '[files.update.healthy] slot=A trial=None version=87 unchanged=1',
        '[sexgpu-nv.start] firmware=535.113.01',
        '[nvidia.gpu] vendor=0x10de device=0x24dd bus=01:00.0',
        '[nvidia.copy.sweep] ready',
    ]
    for group, seed in enumerate((17, 170)):
        sequence = 20 + group
        records.append(f'[nvidia.copy.sweep] accepted caller=12 sequence={sequence} seed={seed}')
        records.append('[nvidia.copy.sysmem] vtd did=7 stable_drained=4 classified_zero=4 quiet_ms=250')
        for index, value in enumerate((seed, seed ^ 255), group * 2):
            records.extend([
                f'[nvidia.copy.sysmem] prepare pass={index} ce=2 runlist=1 chid={index * 8} seed={value:#x} '
                f'runqueue=0 method_bytes=8192 tail_bytes={100000 - index * 20000}',
                f'[nvidia.copy.sysmem] submitted ce=2 chid={index * 8} entries=1 bytes=64',
                '[nvidia.copy.sysmem] fence gp_get=1 gp_put=1 value=0x1 bytes=64 guards=verified',
                '[nvidia.copy.sysmem] stop cmd=0xa06f0112 b_immediate=0 ack=ok close=CloseReceipt '
                f'{{ copy_object: Object {{ client: 3251634177, object: {0x7777 + index} }}, channel: HeaderOnly }}',
            ])
        records.append(f'[nvidia.copy.sweep] complete caller=12 sequence={sequence} pool=retained')
    return '\n'.join(records)


class SweepReceiptTests(unittest.TestCase):
    def test_flush_reports_faults_independently_of_copy_completion(self):
        identity = fixture().replace('version=87', 'version=94').split('[nvidia.copy.sweep] ready')[0]
        publication = ('[nvidia.fb_flush] phase=published bus=0x4e566000 did=7 '
                       'before_low=0x00000000 before_high=0x00000000 low=0x004e5660 high=0x00000000')
        readbacks = [f'[nvidia.fb_flush] phase={phase} low=0x004e5660 high=0x00000000 expected=0x004e5660 ok=1'
                     for phase in ('riscv', 'booter', 'init_done')]
        points = [f'[nvidia.iommu] phase={phase} did=7 drained_faults=0 page_zero_reads=0 other_faults=0 unit_overflows=Some(0)'
                  for phase in receipt['FLUSH_VTD_PHASES']]

        def inspect_points(*checkpoints):
            return inspect_flush(identity + '\n'.join([publication, *readbacks, *checkpoints]))

        self.assertEqual(inspect_points(*points)['outcome'], 'no_new_page_zero_observed')
        clean_end = points[-1]
        with_zero = clean_end.replace('drained_faults=0 page_zero_reads=0', 'drained_faults=1 page_zero_reads=1')
        result = inspect_points(*points[:-1], with_zero)
        self.assertEqual((result['outcome'], result['new_page_zero_reads']), ('page_zero_observed', 1))
        for unknown in ('Some(1)', 'None'):
            result = inspect_points(*points[:-1], clean_end.replace('Some(0)', unknown))
            self.assertEqual(result['outcome'], 'inconclusive_overflow')
        with self.assertRaisesRegex(ValueError, 'missing or out-of-order'):
            inspect_points(*points[:-1])
        with self.assertRaisesRegex(ValueError, 'inconsistent VT-d counters'):
            inspect_points(*points[:-1], clean_end.replace('did=7', 'did=8'))
        with self.assertRaisesRegex(ValueError, 'conflicting VT-d counters'):
            inspect_points(*points, with_zero)

    def test_validates_both_requests_on_one_boot(self):
        results = inspect(fixture())
        self.assertEqual(results['boot_tsc'], 720)
        self.assertEqual([row['seed'] for row in results['sweeps']], [17, 170])
        self.assertEqual([row['channel'] for batch in results['sweeps'] for row in batch['passes']],
                         [0, 8, 16, 24])

    def test_unsupported_engine_does_not_claim_or_consume_a_pass(self):
        ready = '[nvidia.copy.sweep] ready\n'
        skipped = (
            '[nvidia.copy.sweep] accepted caller=12 sequence=19 seed=12 engine=Some(9)\n'
            '[nvidia.copy.sweep] skipped caller=12 sequence=19 reason=unsupported_engine\n'
        )
        good = fixture().replace(ready, ready + skipped)
        self.assertEqual([row['sequence'] for row in inspect(good)['sweeps']], [20, 21])
        bad = good.replace('[nvidia.copy.sweep] skipped', '[nvidia.copy.sysmem] prepare pass=0\n[nvidia.copy.sweep] skipped')
        with self.assertRaisesRegex(ValueError, 'skipped request emitted work'):
            inspect(bad)

    def test_rejects_stale_wrong_or_incomplete_receipts(self):
        for transcript in (
            fixture() + '\n[boot.kernel_entry] tsc=721',
            fixture().replace('version=87', 'version=86'),
            fixture().replace('complete caller=12 sequence=21', 'complete caller=12 sequence=22'),
            fixture().replace('gp_get=1', 'gp_get=0', 1),
            fixture().replace('object: 30583', 'object: 8', 1),
            fixture().replace('tail_bytes=80000', 'tail_bytes=100000', 1),
            fixture().rsplit('\n', 1)[0],
        ):
            with self.subTest(transcript=transcript[:95]):
                with self.assertRaises(ValueError):
                    inspect(transcript)

    def test_requires_requested_engine_and_overflow_counters(self):
        transcript = fixture().replace('version=87', 'version=88')
        transcript = transcript.replace('seed=170\n', 'seed=170 engine=Some(3)\n')
        with self.assertRaisesRegex(ValueError, 'VT-d baseline'):
            inspect(transcript, version=88)
        transcript = transcript.replace('quiet_ms=250', 'quiet_ms=250 unit_overflows=16')
        with self.assertRaisesRegex(ValueError, 'wrong copy engine'):
            inspect(transcript, version=88)
        prefix, second = transcript.split('engine=Some(3)\n')
        result = inspect(prefix + 'engine=Some(3)\n' + second.replace(' ce=2 ', ' ce=3 '), version=88)
        self.assertEqual([item['requested_engine'] for item in result['sweeps']], [None, 3])

    def test_requires_a_distinct_terminal_fence_on_v89(self):
        transcript = fixture().replace('version=87', 'version=89')
        transcript = transcript.replace('quiet_ms=250', 'quiet_ms=250 unit_overflows=16')
        with self.assertRaisesRegex(ValueError, 'complete copy passes'):
            inspect(transcript, version=89)
        transcript = transcript.replace(
            'guards=verified\n', 'guards=verified\n[nvidia.copy.sysmem] terminal_sys_fence value=0x2\n')
        transcript = re.sub(
            r'close=CloseReceipt \{ copy_object: Object \{ client: 3251634177, object: (\d+) \}, channel: HeaderOnly \}',
            r'copy_free=Some(\1) channel_free=None', transcript)
        self.assertEqual(len(inspect(transcript, version=89)['sweeps']), 2)
        with self.assertRaisesRegex(ValueError, 'wrong terminal SYS fence'):
            inspect(transcript.replace('value=0x2', 'value=0x1', 1), version=89)
        with self.assertRaisesRegex(ValueError, 'FREE acknowledgement'):
            inspect(transcript.replace('channel_free=None', 'channel_free=Some(42)', 1), version=89)
