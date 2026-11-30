"""Run the kernel's dGPU wake and rollback functions against a PCI configuration double."""
import os
from pathlib import Path
import re
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


class DgpuPower(unittest.TestCase):
    def test_partial_restore_and_retry(self):
        source = (ROOT / "kernel/src/hal/dgpu.rs").read_text()
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory)
            functions = re.findall(r"^fn (?:prepare|park_saved|bars_restored|restore_port|power_on)\(.*?^}", source, re.M | re.S)
            production = work / "power.rs"
            production.write_text("\n".join(functions))
            binary = work / "dgpu_power"
            subprocess.run(["rustc", "--edition=2021", "--test", str(ROOT / "tests/dgpu_power.rs"),
                            "-o", str(binary)], check=True, env={**os.environ, "DGPU_POWER_SOURCE": str(production)})
            subprocess.run([str(binary)], check=True)


    def test_wake_aml_decisions(self):
        source = (ROOT / "servers/sexacpi/src/main.rs").read_text()
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory)
            production = work / "aml.rs"
            production.write_text("\n".join(re.findall(r"^fn (?:power_method|state_label|acpi_on|acpi_off|restore_gpu)\(.*?^}", source, re.M | re.S)))
            binary = work / "dgpu_wake_aml"
            subprocess.run(["rustc", "--edition=2021", "--test", str(ROOT / "tests/dgpu_wake_aml.rs"),
                            "-o", str(binary)], check=True, env={**os.environ, "DGPU_WAKE_AML_SOURCE": str(production)})
            subprocess.run([str(binary)], check=True)
