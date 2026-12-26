"""Host contract for the PID 1 lifecycle diagnostic format."""
import os
import subprocess
import tempfile
import unittest
from pathlib import Path


class LifecycleFormatTests(unittest.TestCase):
    def test_exact_exit_categories_and_orderable_labels(self):
        module = Path(__file__).resolve().parents[2] / "user/nagi-init/src/linux_service_lifecycle_log.rs"
        with tempfile.TemporaryDirectory() as tmp:
            harness = Path(tmp) / "harness.rs"
            binary = Path(tmp) / "harness"
            harness.write_text(f'#[path = "{module}"]\nmod lifecycle;\n')
            subprocess.run([os.environ.get("RUSTC", "rustc"), "--test", str(harness), "-o", str(binary)], check=True)
            subprocess.run([str(binary)], check=True)

    def test_optional_service_restart_budget(self):
        module = Path(__file__).resolve().parents[2] / "user/nagi-init/src/linux_service_restart_budget.rs"
        with tempfile.TemporaryDirectory() as tmp:
            binary = Path(tmp) / "restart_budget"
            subprocess.run([os.environ.get("RUSTC", "rustc"), "--test", "--edition", "2021",
                            str(module), "-o", str(binary)], check=True)
            subprocess.run([str(binary)], check=True)
