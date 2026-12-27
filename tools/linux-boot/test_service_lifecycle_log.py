"""Host contract for the PID 1 lifecycle diagnostic format."""
import os
import subprocess
import tempfile
import unittest
from pathlib import Path


from main_image_evidence import identity_lifecycle


class IdentityReceiptTests(unittest.TestCase):
    def line(self, event, *, service="nagi.identity", catalog=2, launch=4):
        return (f"nagi-init: service-lifecycle service={service} catalog_generation={catalog} "
                f"launch_generation={launch} event={event}\n")

    def test_identity_lifecycle_is_bound_to_one_ordered_launch(self):
        start = self.line("starting")
        ready = self.line("ready")
        self.assertEqual(identity_lifecycle(start + ready), {"ready": True, "terminal": None})
        self.assertEqual(
            identity_lifecycle(start + ready + self.line("stopped")),
            {"ready": True, "terminal": "stopped"},
        )
        self.assertEqual(
            identity_lifecycle(start + self.line("crashed")),
            {"ready": False, "terminal": "crashed"},
        )
        for other in ("org.nagi.identity", "other"):
            self.assertIsNone(identity_lifecycle(
                self.line("starting", service=other) + self.line("ready", service=other)
            ))
            self.assertEqual(
                identity_lifecycle(self.line("starting", service=other) + start + ready),
                {"ready": True, "terminal": None},
            )

    def test_other_generation_and_incomplete_or_repeated_events_never_count_as_ready(self):
        start = self.line("starting")
        ready = self.line("ready")
        for serial in (
            ready + start, start + ready + ready, start + self.line("ready", catalog=5),
            start + self.line("ready", launch=5), start + self.line("stopped") + ready,
        ):
            with self.subTest(serial=serial):
                self.assertIsNone(identity_lifecycle(serial))
        self.assertEqual(
            identity_lifecycle(start + ready.rstrip("\n")), {"ready": False, "terminal": None},
        )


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
