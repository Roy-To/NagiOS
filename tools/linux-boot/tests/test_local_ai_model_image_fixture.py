"""Exercise the synthetic local AI image with actual e2fsprogs tools."""

import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

TOOL = Path(__file__).resolve().parents[1] / "local_ai_model_image_fixture.py"
MKE2FS = os.environ.get("NAGI_FIXTURE_MKE2FS") or shutil.which("mke2fs")
DEBUGFS = os.environ.get("NAGI_FIXTURE_DEBUGFS") or shutil.which("debugfs")


@unittest.skipUnless(MKE2FS and DEBUGFS, "e2fsprogs tools are required")
class LocalAiImageTests(unittest.TestCase):
    def run_tool(self, *args):
        return subprocess.run([sys.executable, "-B", str(TOOL), *args],
                              text=True, capture_output=True)

    def test_pinned_image_and_generation_survive_reopen_but_mutation_is_rejected(self):
        with tempfile.TemporaryDirectory() as root:
            output = Path(root) / "new"
            result = self.run_tool("create", str(output), "--generation", "7",
                                   "--mke2fs", MKE2FS)
            self.assertEqual(result.returncode, 0, result.stderr)
            descriptor = output / "model-image.fixture.json"
            pin = hashlib.sha256(descriptor.read_bytes()).hexdigest()

            def verify(expected_pin, generation):
                return self.run_tool("verify", str(output), "--descriptor-sha256", expected_pin,
                                     "--generation", generation, "--debugfs", DEBUGFS)

            result = verify(pin, "7")
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertNotEqual(verify(pin, "8").returncode, 0)
            self.assertNotEqual(verify("0" * 64, "7").returncode, 0)
            image = output / "system.raw"
            image.chmod(0o600)
            with image.open("r+b") as stream:
                stream.seek(1024)
                original = stream.read(1)
                stream.seek(1024)
                stream.write(bytes([original[0] ^ 1]))
            self.assertNotEqual(verify(pin, "7").returncode, 0)

    def test_missing_image_rejects_fixture_without_creating_output(self):
        with tempfile.TemporaryDirectory() as root:
            output = Path(root) / "missing"
            result = self.run_tool("verify", str(output), "--descriptor-sha256", "0" * 64,
                                   "--generation", "1", "--debugfs", DEBUGFS)
            self.assertNotEqual(result.returncode, 0)
            self.assertFalse(output.exists())


if __name__ == "__main__":
    unittest.main()
