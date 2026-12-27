"""The real-AI receipt requires overlap, generation, persistence and engine reap."""
import hashlib
import json
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

from m28_real_ai_evidence import APPS, READY, STOPPED, assess, stage_model_disk


class RealAiEvidenceTest(unittest.TestCase):
    def setUp(self):
        self.lines = ["nagi-m28-ai: memory phase=before-load mem_available_kib=1200", READY, *[
            f"nagi-m28-ai: sample mem_available_kib={800 - i} "
            f"engine_rss_kib={200 + i} output_bytes={10 + i}" for i in range(4)
        ], STOPPED, "nagi-m28-ai: memory phase=after-reap mem_available_kib=1100"]
        self.apps = {app: (i, 0.25) for i, app in enumerate(APPS, 2)}
        self.stored = dict.fromkeys(("notes", "calendar", "files"), True)

    def test_reports_per_app_remaining_memory_and_low_water_mark(self):
        result = assess(self.lines, self.apps, self.stored, True)
        self.assertTrue(result["passed"])
        self.assertEqual(result["minimum_available_kib_during_generation"], 797)
        self.assertEqual(result["app_memory"]["files"]["available_kib"], 798)
        self.assertEqual(result["available_kib_before_load"], 1200)
        self.assertEqual(result["available_kib_after_reap"], 1100)

    def test_requires_distinct_ordered_samples_inside_generation(self):
        for index in (0, 3, 6):
            sample = {**self.apps, "files": (index, 0.25)}
            self.assertFalse(assess(self.lines, sample, self.stored, True)["passed"])
        with self.assertRaises(ValueError):
            assess(self.lines[:-1], self.apps, self.stored, True)

    def test_rejects_missing_repeated_or_out_of_order_memory_phases(self):
        after = self.lines[-1]
        for lines in (self.lines[1:], self.lines[:-1],
                      self.lines + [after], [after] + self.lines[:-1]):
            with self.subTest(lines=lines), self.assertRaises(ValueError):
                assess(lines, self.apps, self.stored, True)

    def test_rejects_impossible_memory_and_a_restarted_output_counter(self):
        for index, old, new in (
            (0, "1200", "8388609"),
            (2, "mem_available_kib=800", "mem_available_kib=8388609"),
            (3, "engine_rss_kib=201", "engine_rss_kib=8388609"),
            (4, "output_bytes=12", "output_bytes=8"),
        ):
            lines = list(self.lines)
            lines[index] = lines[index].replace(old, new)
            with self.subTest(index=index, value=new), self.assertRaises(ValueError):
                assess(lines, self.apps, self.stored, True)

    def test_invalid_app_timing_is_not_published_as_a_measurement(self):
        for seconds in (float("nan"), float("inf"), -0.01):
            with self.subTest(seconds=seconds):
                apps = {**self.apps, "files": (4, seconds)}
                result = assess(self.lines, apps, self.stored, True)
                self.assertFalse(result["passed"])
                self.assertNotIn("files", result["app_memory"])
                self.assertIn("notes", result["app_memory"])
                json.dumps(result, allow_nan=False)

    def test_requires_real_output_progress_and_no_oom(self):
        stalled = [line.rsplit("=", 1)[0] + "=10" if "sample" in line else line
                   for line in self.lines]
        self.assertFalse(assess(stalled, self.apps, self.stored, True)["passed"])
        self.assertFalse(assess(self.lines + ["Out of memory: killed process"],
                                self.apps, self.stored, True)["passed"])
        self.assertFalse(assess(self.lines, self.apps, self.stored, False)["passed"])
        self.assertFalse(assess(self.lines, self.apps, {}, True)["passed"])

    def test_receipt_requires_boolean_persistence_and_continuation_evidence(self):
        for stored, continued in (
            ({**self.stored, "files": "unknown"}, True),
            ({**self.stored, "unexpected": True}, True),
            (self.stored, "unknown"),
        ):
            with self.subTest(stored=stored, continued=continued):
                result = assess(self.lines, self.apps, stored, continued)
                self.assertIs(result["passed"], False)
                self.assertEqual(set(result["stored"]), {"notes", "calendar", "files"})
                self.assertTrue(all(isinstance(item, bool) for item in result["stored"].values()))
                self.assertIs(result["desktop_continued_after_engine_reap"], continued is True)

    def test_rejects_malformed_or_out_of_window_memory_samples(self):
        sample = self.lines[2]
        for lines in (
            self.lines[:-2] + [sample.split(" output_bytes=")[0]] + self.lines[-2:],
            self.lines[:-2] + [sample.replace("kib=800", "kib=0")] + self.lines[-2:],
            self.lines + [sample],
            self.lines + ["nagi-m28-ai: memory phase=after-reap mem_available_kib=invalid"],
        ):
            with self.subTest(extra=lines[-3:]), self.assertRaises(ValueError):
                assess(lines, self.apps, self.stored, True)

    @unittest.skipUnless(shutil.which("mke2fs") and shutil.which("debugfs"),
                         "requires e2fsprogs")
    def test_stages_pinned_model_without_replacing_existing_disk(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            model = root / "fixture.gguf"
            model.write_bytes(b"fixture")
            model.chmod(0o600)
            disk = root / "model.raw"
            pin = {"size_bytes": 7, "sha256": hashlib.sha256(b"fixture").hexdigest()}
            digest = stage_model_disk(model, disk, pin)
            extracted = subprocess.check_output(
                ["debugfs", "-R", "cat granite.gguf", disk], stderr=subprocess.DEVNULL)
            self.assertEqual(extracted, b"fixture")
            entry = subprocess.check_output(
                ["debugfs", "-R", "stat granite.gguf", disk], stderr=subprocess.DEVNULL)
            self.assertIn(b"Mode:  0444", entry)
            self.assertEqual(model.stat().st_mode & 0o777, 0o600)
            self.assertEqual(len(digest), 64)
            listing = subprocess.check_output(
                ["debugfs", "-R", "stats", disk], stderr=subprocess.DEVNULL)
            features = next(line for line in listing.splitlines()
                            if line.startswith(b"Filesystem features:"))
            self.assertNotIn(b"has_journal", features.split())
            with self.assertRaises(FileExistsError):
                stage_model_disk(model, disk, pin)
            model.write_bytes(b"changed")
            with self.assertRaises(ValueError):
                stage_model_disk(model, root / "invalid.raw", pin)
            self.assertFalse((root / "invalid.raw").exists())
