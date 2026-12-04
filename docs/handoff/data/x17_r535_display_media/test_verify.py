import json
from pathlib import Path
import tempfile
import unittest

from capture import digest
from verify import FHD, UHD, display_findings, parse_trace, reset_findings, verify_loss, verify_manifest

BOOT = "f724021f-1e4b-4a92-930c-72b46c8888cf"


def phase(name):
    return f"capture-421 [003] 1.100000: tracing_mark_write: X17_PHASE {BOOT} {name}"


def packet(seq, klass, channel, start, method_values, wrap=False):
    words = [value for method, word in method_values for value in ((1 << 18) | method, word)]
    if wrap:
        words.append(0x20000000)
    end = start + len(words)
    result = [f"X17_PUT id={seq} class={klass} chan={channel} from={start} "
              f"to={0 if wrap else end} end={end} get={start}"]
    for offset in range(0, len(words), 8):
        chunk = words[offset:offset + 8]
        padded = chunk + [0] * (8 - len(chunk))
        result.append(f"X17_WORDS id={seq} pos={start + offset} n={len(chunk)} " +
                      " ".join(f"{word:08x}" for word in padded))
    return result


class ReceiptTests(unittest.TestCase):
    def test_scaled_two_frames(self):
        trace = "\n".join([
            *packet(1, "c67d", 0, 0, [(0x1000, 0)]),
            phase("first"),
            *packet(2, "c67d", 0, 2, [(0x204c, UHD), (0x2058, UHD)]),
            *packet(3, "c67e", 0, 0, [(0x224, FHD), (0x298, FHD), (0x2a4, UHD),
                                     (0x22c, 0xcf), (0x230, 120),
                                     (0x260, 0x1000), (0x200, 1)]),
            "X17_NTFY state=DONE offset=64 rc=0 words=00000001,00000000,00000000,00000000",
            phase("flip2"),
            *packet(4, "c67e", 0, 12, [(0x260, 0x2000), (0x200, 1)]),
            "X17_NTFY state=BEGUN offset=128 rc=0 words=00000001,00000000,00000000,00000000",
        ])
        puts, events = parse_trace(trace, BOOT)
        self.assertEqual(len(puts), 4)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            files = {
                "scale.log": "FLIP_EVENT sequence=1 timestamp=1.000000\nFIRST\n"
                             "FLIP_EVENT sequence=2 timestamp=1.016667\nSECOND\nDISABLED\n",
                "scale.exit": "0\n", "visible.json": '{"first":"orange-2160p60","flip2":"blue"}',
                "first.crc.log": "1 0x12\n2 0x12\n3 0x12\n",
                "flip2.crc.log": "4 0x34\n5 0x34\n6 0x34\n",
                "identity.json": json.dumps({"argv": ["--edid-sha256", "test-edid"]}),
            }
            for name, data in files.items():
                (root / name).write_text(data)
            findings = display_findings(root, puts, events, {"idle.edid.private": "test-edid"})
            self.assertTrue(findings["scaled_visible_oracle"])
            self.assertTrue(findings["source_crc_changed_and_successful_notifier_wait_samples_present"])
            self.assertEqual(findings["geometry"][0]["first_scaler_writes"], [])
            (root / "visible.json").write_text("{}")
            self.assertFalse(display_findings(root, puts, events, {
                "idle.edid.private": "test-edid"
            })["scaled_visible_oracle"])

    def test_wrap_preserves_preceding_method_and_jump(self):
        puts, _ = parse_trace("\n".join(packet(1, "c67e", 0, 1021, [(0x200, 1)], wrap=True)), BOOT)
        self.assertEqual(puts[0]["to"], 0)
        self.assertEqual(puts[0]["raw_dwords"][-1], 0x20000000)
        self.assertEqual(puts[0]["methods"][0]["method"], 0x200)

    def test_rejects_partial_packets_and_stale_or_repeated_markers(self):
        first = packet(1, "c67e", 0, 0, [(0x224, FHD)])
        with self.assertRaisesRegex(ValueError, "fragment sets"):
            parse_trace(first[0], BOOT)
        with self.assertRaisesRegex(ValueError, "missing producer"):
            parse_trace("\n".join(packet(2, "c67e", 0, 0, [(0x224, FHD)])), BOOT)
        with self.assertRaisesRegex(ValueError, "stale"):
            parse_trace(phase("first"), "another-boot")
        with self.assertRaisesRegex(ValueError, "repeated"):
            parse_trace("\n".join([phase("first"), phase("first")]), BOOT)
        with self.assertRaisesRegex(ValueError, "truncated DMA"):
            parse_trace("\n".join(first).replace("00040224", "00080224"), BOOT)

    def test_reset_requires_ack_nonzero_prior_wpr_and_native_flr_in_order(self):
        events = [
            phase("reset_begin"),
            "X17_RESET stage=rpc suspend=0 rc=0",
            "X17_RESET stage=mailbox rc=0",
            "X17_RESET stage=fwsec_sb rc=0",
            "X17_RESET stage=wpr_before value=00002000",
            "X17_RESET stage=wpr_after value=00000000",
            "X17_RESET stage=booter rc=0",
            "X17_FLR bdf=0000:01:00.0 pending_clear=1 initiate_rc=0",
            "X17_FLR bdf=0000:01:00.0 ready_rc=0 immediate=0",
            phase("reset_end"),
        ]
        _, parsed = parse_trace("\n".join(events), BOOT)
        findings = reset_findings(parsed)
        self.assertTrue(findings["graceful_wpr_clear_observed"])
        self.assertTrue(findings["following_native_flr_observed"])
        self.assertFalse(findings["retirement_and_fresh_epoch_qualified"])
        for old, new in (("mailbox rc=0", "mailbox rc=-110"), ("value=00002000", "value=00000000"),
                         ("pending_clear=1", "pending_clear=0")):
            _, altered = parse_trace("\n".join(events).replace(old, new), BOOT)
            self.assertFalse(reset_findings(altered)["following_native_flr_observed"])

    def test_trace_loss_and_manifest_fail_closed(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            before = root / "before.cpu0.stats"
            after = root / "after.cpu0.stats"
            stat = "entries: 15\noverrun: 0\ncommit overrun: 0\ndropped events: 0\n"
            before.write_text(stat)
            after.write_text(stat)
            verify_loss(root)
            (root / "SHA256SUMS").write_text("".join(
                f"{digest(path)}  {path.name}\n" for path in (before, after)
            ))
            verify_manifest(root)
            after.write_text(stat.replace("dropped events: 0", "dropped events: 1"))
            with self.assertRaisesRegex(ValueError, "overwrite"):
                verify_loss(root)
            with self.assertRaisesRegex(ValueError, "hash mismatch"):
                verify_manifest(root)


if __name__ == "__main__":
    unittest.main()
