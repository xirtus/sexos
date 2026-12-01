"""Exercise the x17 Tether checker with Spindle's wrapped status records."""
import sys
import textwrap
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from x17_dgpu_power_receipt import BOUNDARY, GPU, GPU_NAME, PG00, inspect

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


def instrumented(action, request):
    on = action == 'on'
    phase = 'wake' if on else 'park'
    state = 'restored=1 answers=1' if on else 'answers=0'
    service = f'[sexacpi.gpu] {GPU} {GPU_NAME} action={action} ok=1 {state} by=desktop request={request}'
    power = f'[gpu.power] {GPU} action=on ok=1 cold=1 waited_ms=62' if on else PARK.replace('resources_off=0', 'resources_off=1').replace('sta=1', 'sta=0')
    call = f'sta=0 call_on=1' if on else 'sta_before=1 call_off=1'
    gpio = [
        f'[gpu.{phase}] resource={PG00} {call}',
        f'[gpu.gpio] method=GGOV op=read addr=0xfd123400 width=1 value=0x{0xa1 - on:x} status=0x0',
        f'[gpu.gpio] method=SGOV op=write addr=0xfd123400 width=1 value=0x{0xa0 + on:x} status=0x0',
        f'[gpu.{phase}] {PG00}._{action.upper()} result=ok refused=0',
    ]
    identities = ['[gpu.wake.identity] at=01:00.0 id=10de:24dd',
                  '[gpu.wake.identity] at=01:00.1 id=10de:228b'] if on else []
    records = [f'[gpu.request] {GPU} action={action} request={request}', *gpio, *identities, power, service]
    snapshot = '\n'.join(textwrap.fill(line, 100, subsequent_indent='  ') for line in records)
    return (f'remote> gpu nvidia {action}\nAsked the firmware to turn the NVIDIA GPU {action}.\n'
            'remote> gpu nvidia status\n' + textwrap.fill(service, 100) + '\n' + textwrap.fill(power, 100)
            + '\nremote> hw gpu\n' + snapshot + '\n')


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

    def test_two_cycles_with_scoped_gpio_and_exact_identities(self):
        log = BOOT + ''.join(instrumented(action, request)
                             for request, action in enumerate(('on', 'off') * 2, 1))
        result = inspect(log, require_gpio=True)
        self.assertEqual(result['gpio_evidence'], 'pad_output_writes_accepted')
        self.assertFalse(result['physical_rail_measured'])
        for i, cycle in enumerate(result['cycles']):
            self.assertEqual(cycle['on_receipt'], {
                'request': 1 + i * 2, 'gpio_pad': '0xfd123400', 'gpio_output_bit': 1,
                'restored_pci_ids': {'01:00.0': '10de:24dd', '01:00.1': '10de:228b'},
            })
            self.assertEqual(cycle['off_receipt'], {
                'request': 2 + i * 2, 'gpio_pad': '0xfd123400', 'gpio_output_bit': 0,
            })

    def test_new_request_excludes_replayed_records_and_accepts_active_low(self):
        parts = [instrumented(action, request).replace('value=0xa0', 'value=0xa2')
                 .replace('value=0xa1', 'value=0xa0').replace('value=0xa2', 'value=0xa1')
                 for request, action in enumerate(('on', 'off') * 2, 1)]
        replayed = parts[0].split('remote> hw gpu\n', 1)[1]
        parts[1] = parts[1].replace('remote> hw gpu\n', 'remote> hw gpu\n' + replayed, 1)
        result = inspect(BOOT + ''.join(parts), require_gpio=True)
        self.assertEqual(result['cycles'][0]['on_receipt']['gpio_output_bit'], 0)
        self.assertEqual(result['cycles'][0]['off_receipt']['gpio_output_bit'], 1)

    def test_strict_proof_rejects_stale_outside_wrong_or_missing_evidence(self):
        log = BOOT + ''.join(instrumented(action, request)
                             for request, action in enumerate(('on', 'off') * 2, 1))
        start = '[gpu.park] resource=' + PG00 + ' sta_before=1 call_off=1\n'
        write = '[gpu.gpio] method=SGOV op=write addr=0xfd123400 width=1 value=0xa0 status=0x0\n'
        for old, new in [
            ('request=3', 'request=1'),
            ('[gpu.request] at=01:00.0 action=off request=2', '[gpu.request] at=01:00.0 action=on request=2'),
            ('call_off=1', 'call_off=0'),
            ('result=ok refused=0', 'result=error refused=0'),
            (write, ''),
            (write, write.replace('status=0x0', 'status=0xffffffffffffffff')),
            (write, write.replace('0xfd123400', '0xfd123401')),
            (write, write.replace('value=0xa0', 'value=0xa1')),
            (start + log.split(start, 1)[1].split(write, 1)[0] + write, write + start),
            ('id=10de:228b', 'id=10de:ffff'),
            ('id=10de:24dd', 'id=10de:228b'),
            ('[gpu.wake.identity] at=01:00.1 id=10de:228b\n', ''),
            ('remote> hw gpu\n', 'remote> hw gpu.gpio\n'),
        ]:
            self.assertIn(old, log)
            with self.subTest(old=old), self.assertRaises(ValueError):
                inspect(log.replace(old, new, 1), require_gpio=True)
        with self.assertRaisesRegex(ValueError, 'no request ID'):
            inspect(BOOT + (transition('on') + transition('off')) * 2, require_gpio=True)
