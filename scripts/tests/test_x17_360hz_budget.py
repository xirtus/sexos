import importlib.util
from pathlib import Path
import unittest


SCRIPT = Path(__file__).parents[1] / "x17_360hz_budget.py"
SPEC = importlib.util.spec_from_file_location("x17_360hz_budget", SCRIPT)
MOD = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MOD)


class X17BudgetTests(unittest.TestCase):
    def test_1080p360_single_copy_budget(self):
        result = MOD.budget(1920, 1080, 360, 4)
        self.assertEqual(result["frame_bytes"], 8_294_400)
        self.assertAlmostEqual(result["frame_us"], 2777.777777, places=5)
        self.assertEqual(result["minimum_copy_bytes_per_second"], 2_985_984_000)

    def test_copy_only_qualifies_as_timing_candidate(self):
        result = MOD.assess(MOD.budget(1920, 1080, 360, 4), 2000)
        self.assertTrue(result["copy_fits_one_frame"])
        self.assertEqual(result["qualification"], "timing_candidate")

    def test_slow_or_missing_measurement_is_unqualified(self):
        values = MOD.budget(1920, 1080, 360, 4)
        self.assertEqual(MOD.assess(values)["qualification"], "unqualified")
        self.assertFalse(MOD.assess(values, 3000)["copy_fits_one_frame"])


if __name__ == "__main__":
    unittest.main()
