"""Tests for M28 baseline evidence classified without starting a guest."""
import unittest

from run_main_image_baseline import assess, load_window

START = "nagi-m28: workload=started memory_mib=512 cpu_workers=1 io=initramfs"
STOP = "nagi-m28: workload=stopped signal=15"
APPS = dict.fromkeys(("notes", "calendar", "files", "settings"), 0.1)


class BaselineTest(unittest.TestCase):
    def test_missing_or_repeated_markers_cannot_pass(self):
        for lines in ([STOP], [START], [STOP, START], [START, START, STOP]):
            with self.subTest(lines=lines), self.assertRaises(ValueError):
                load_window(lines)

    def test_oom_and_missing_disk_readback_fail(self):
        result = assess([START, "Out of memory: Killed process 42", STOP],
                        APPS, {"notes": False, "calendar": True, "files": True}, True)
        self.assertFalse(result["no_guest_oom_seen"])
        self.assertFalse(result["passed"])

    def test_all_four_samples_and_a_post_stop_effect_are_required(self):
        saved = dict.fromkeys(("notes", "calendar", "files"), True)
        self.assertTrue(assess([START, STOP], APPS, saved, True)["passed"])
        self.assertFalse(assess([START, STOP], APPS, saved, False)["passed"])
        self.assertFalse(assess([START, STOP], {"notes": 0.1}, saved, True)["passed"])
