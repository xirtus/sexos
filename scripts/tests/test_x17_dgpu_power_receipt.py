"""Exercise the x17 Tether checker with Spindle's wrapped status records."""
import sys
import textwrap
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from x17_dgpu_power_receipt import BOUNDARY, GPU, GPU_NAME, inspect

PARK = (f'[gpu.power] {GPU} {GPU_NAME} action=off state=d3cold gpu_node=\\_SB_.PC00.PEG1.PEGP '
        'port=00:01.0 port_node=\\_SB_.PC00.PEG1 resources_off=0 config_gone=1 steps: '
        '\\_SB_.PC00.PEG1.PG00._OFF sta=1')
BOOT = ('SEXOS-TETHER 1\n--- boot log head ---\n'
        '[gpu.found] at=01:00.0 vendor=10de device=24dd class=0300\n'
        '[hw.device] 01:00.1 10de:228b class=040300\n' + PARK + BOUNDARY)


def transition(action):
    state = 'restored=1 answers=1' if action == 'on' else 'answers=0'
    service = f'[sexacpi.gpu] {GPU} {GPU_NAME} action={action} ok=1 {state} by=desktop'
    power = f'[gpu.power] {GPU} action=on ok=1 cold=0 waited_ms=62' if action == 'on' else PARK
    return (f'remote> gpu nvidia {action}\nAsked the firmware to turn the NVIDIA GPU {action}.\n'
            'remote> gpu nvidia status\n' + textwrap.fill(service, 100) + '\n' + textwrap.fill(power, 100) + '\n')


class X17GpuReceipt(unittest.TestCase):
    def test_two_cycles_with_config_gone_and_unconfirmed_rail(self):
        result = inspect(BOOT + (transition('on') + transition('off')) * 2)
        self.assertEqual(result['cycles'], [{'wake_cold': 0, 'waited_ms': 62, 'park_resources_off': 0}] * 2)

    def test_failures_and_incomplete_cycles(self):
        good = BOOT + (transition('on') + transition('off')) * 2
        for old, new in [('restored=1', 'restored=0'), ('by=desktop', 'by=gate'),
                         ('answers=0', 'answers=1'), ('state=d3cold ', 'state=d3cold_requested '),
                         ('config_gone=1', 'config_gone=0'), ('action=off ok=1', 'action=off ok=1 already=1'),
                         ('01:00.1 10de:228b', '01:00.1 10de:ffff'), ('Asked the firmware', 'queue rejected')]:
            with self.subTest(old=old), self.assertRaises(ValueError):
                inspect(good.replace(old, new))
        for capture in [BOOT, BOOT + transition('on') + transition('off'), good + good, good + transition('on')]:
            with self.assertRaises(ValueError):
                inspect(capture)
