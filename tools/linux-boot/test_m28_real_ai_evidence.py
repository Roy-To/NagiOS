"""The real-AI receipt requires overlap, generation, persistence and engine reap."""
import hashlib
import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from m28_real_ai_evidence import (
    APPS, READY, STOPPED, assess, assess_control, compare_measurements, stage_model_disk,
)


class RealAiEvidenceTest(unittest.TestCase):
    def setUp(self):
        self.lines = ["nagi-m28-ai: memory phase=before-load mem_available_kib=1200", READY, *[
            f"nagi-m28-ai: sample mem_available_kib={800 - i} "
            f"engine_rss_kib={200 + i} output_bytes={10 + i}" for i in range(4)
        ], STOPPED, "nagi-m28-ai: memory phase=after-reap mem_available_kib=1100"]
        self.apps = {app: (i, 0.25, 0.75) for i, app in enumerate(APPS, 2)}
        self.stored = dict.fromkeys(("notes", "calendar", "files"), True)

    def test_no_model_control_has_its_own_window_and_does_not_pass_as_real_ai(self):
        lines = ["nagi-m28-control: sample-window=started"] + [
            f"nagi-m28-control: sample mem_available_kib={900 - index}"
            for index in range(4)
        ] + ["nagi-m28-control: sample-window=stopped"]
        positions = {app: (index, 0.25, 0.75) for index, app in enumerate(APPS, 1)}
        result = assess_control(lines, positions, self.stored, True)
        self.assertTrue(result["passed"])
        self.assertEqual(result["minimum_available_kib_during_control"], 897)
        self.assertNotIn("generation_progress_during_app_flow", result)
        with self.assertRaises(ValueError):
            assess(lines, positions, self.stored, True)
        with self.assertRaises(ValueError):
            assess_control(lines + [READY], positions, self.stored, True)
        self.assertFalse(assess_control(lines, positions, self.stored, False)["passed"])
        for marker in ("Kernel panic - not syncing: fixture", "Out of memory",
                       "nagi-init: release Login revoked stage=owner"):
            with self.subTest(marker=marker):
                self.assertFalse(assess_control(
                    lines + [marker], positions, self.stored, True
                )["passed"])
        for invalid in (lines + [lines[1]], [lines[0], lines[1] + " invalid", *lines[2:]]):
            with self.subTest(invalid=invalid), self.assertRaisesRegex(ValueError, "control memory"):
                assess_control(invalid, positions, self.stored, True)
        self.assertFalse(assess_control(
            lines, {**positions, "files": (0, 0.25, 0.75)}, self.stored, True
        )["passed"])

    def test_reports_per_app_remaining_memory_and_low_water_mark(self):
        result = assess(self.lines, self.apps, self.stored, True)
        self.assertTrue(result["passed"])
        self.assertEqual(result["minimum_available_kib_during_generation"], 797)
        self.assertEqual(result["generation_max_sampled_engine_rss_kib"], 203)
        self.assertEqual(result["app_memory"]["files"]["available_kib"], 798)
        self.assertEqual(result["app_memory"]["files"]["first_change_seconds"], 0.25)
        self.assertEqual(result["app_memory"]["files"]["settled_view_seconds"], 0.75)
        self.assertEqual(result["available_kib_before_load"], 1200)
        self.assertEqual(result["available_kib_after_reap"], 1100)

    def test_pre_output_minimum_is_distinct_from_the_generation_minimum(self):
        marker = "nagi-m28-ai: memory phase=pre-output-minimum mem_available_kib=700"
        lines = [self.lines[0], marker, *self.lines[1:]]
        apps = {app: (index + 1, first, settled)
                for app, (index, first, settled) in self.apps.items()}
        result = assess(lines, apps, self.stored, True)
        self.assertTrue(result["passed"])
        self.assertEqual(result["minimum_available_kib_before_first_output"], 700)
        self.assertEqual(result["minimum_available_kib_during_generation"], 797)
        old = assess(self.lines, self.apps, self.stored, True)
        self.assertTrue(old["passed"])
        self.assertIsNone(old["minimum_available_kib_before_first_output"])

        for invalid in ([marker, *self.lines], lines + [marker],
                        [self.lines[0], marker, marker, *self.lines[1:]],
                        [self.lines[0], marker.replace("700", "8388609"), *self.lines[1:]]):
            with self.subTest(lines=invalid), self.assertRaises(ValueError):
                assess(invalid, apps, self.stored, True)

    def test_requires_distinct_ordered_samples_inside_generation(self):
        for index in (0, 3, 6):
            sample = {**self.apps, "files": (index, 0.25, 0.75)}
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
        for first, settled in (
            (float("nan"), 0.75),
            (float("inf"), 0.75),
            (-0.01, 0.75),
            (0.25, float("nan")),
            (0.25, float("inf")),
            (0.25, 0.24),
        ):
            with self.subTest(first=first, settled=settled):
                apps = {**self.apps, "files": (4, first, settled)}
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

    def test_revoked_login_cannot_pass_with_a_post_reap_app_frame(self):
        marker = "nagi-init: release Login revoked stage=after_app cause=identity_exited"
        for index in (4, len(self.lines)):
            with self.subTest(index=index):
                lines = self.lines[:index] + [marker] + self.lines[index:]
                apps = {
                    app: (sample + (sample >= index), first, settled)
                    for app, (sample, first, settled) in self.apps.items()
                }
                result = assess(lines, apps, self.stored, True)
                self.assertTrue(result["generation_progress_during_app_flow"])
                self.assertFalse(result["passed"])
                self.assertFalse(result["desktop_continued_after_engine_reap"])
                self.assertFalse(result["no_login_revocation_seen"])

    def test_fatal_guest_error_in_final_serial_invalidates_the_measurement(self):
        for marker in (
            "[  84.100] Kernel panic - not syncing: synthetic failure",
            "nagi-init: startup failed: synthetic failure",
        ):
            with self.subTest(marker=marker):
                result = assess(self.lines + [marker], self.apps, self.stored, True)
                self.assertTrue(result["generation_progress_during_app_flow"])
                self.assertTrue(result["no_guest_oom_seen"])
                self.assertFalse(result["passed"])
                self.assertFalse(result["desktop_continued_after_engine_reap"])
                self.assertFalse(result["no_guest_fatal_error_seen"])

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


class PairedMeasurementTests(unittest.TestCase):
    def setUp(self):
        self.preflight = {
            "scope": "test_only_guest",
            "source": "a" * 40,
            "machine": {"vcpus": 4, "memory_mib": 8192},
            "engine": {"threads": 2, "context_tokens": 1024, "weight_repack": False},
            "original_artifacts": {"system.raw": "a" * 64},
            "test_artifacts": {"system.raw": "a" * 64},
            "wrapper_sha256": "b" * 64,
            "completion_sha256": "c" * 64,
            "model_source_sha256": "d" * 64,
            "model_disk_sha256": "e" * 64,
            "prepared": True,
            "guest_started": False,
            "passed": False,
        }
        self.receipt = json.dumps(self.preflight).encode()
        self.digest = hashlib.sha256(self.receipt).hexdigest()
        common = dict(self.preflight, passed=True, guest_started=True, qemu_returncode=0,
                      qemu_clean_stop=True, reused_preflight_sha256=self.digest, boot_media=["system", "data", "model"],
                      no_guest_oom_seen=True, no_guest_fatal_error_seen=True,
                      no_login_revocation_seen=True,
                      stored={"notes": True, "calendar": True, "files": True})
        self.generation = dict(
            common, scope="test_only_guest",
            desktop_continued_after_engine_reap=True, generation_progress_during_app_flow=True,
            available_kib_before_load=8000, available_kib_after_reap=7900,
            minimum_available_kib_before_first_output=6000,
            minimum_available_kib_during_generation=5000,
            generation_max_sampled_engine_rss_kib=3000,
            app_memory={app: {"available_kib": 5050, "first_change_seconds": 0.2,
                              "settled_view_seconds": 0.8, "engine_rss_kib": 2000, "output_bytes": 50 + i}
                        for i, app in enumerate(APPS)},
        )
        self.control = dict(
            common, scope="test_only_guest_no_model_control", engine=None,
            desktop_continued_after_control=True,
            minimum_available_kib_during_control=7000,
            app_memory={app: {"available_kib": 7050, "first_change_seconds": 0.1,
                              "settled_view_seconds": 0.7} for app in APPS},
        )

    def test_pair_requires_a_clean_stop_in_both_receipts(self):
        for mode in ("generation", "control"):
            for witness in (None, False, 1):
                with self.subTest(mode=mode, witness=witness):
                    generation, control = dict(self.generation), dict(self.control)
                    result = generation if mode == "generation" else control
                    if witness is None:
                        del result["qemu_clean_stop"]
                    else:
                        result["qemu_clean_stop"] = witness
                    with self.assertRaisesRegex(ValueError, "incomplete M28 result"):
                        compare_measurements(self.preflight, generation, control, self.digest)

    def test_pair_rejects_success_flags_that_contradict_recorded_evidence(self):
        for mode, continuation in (
            ("generation", "desktop_continued_after_engine_reap"),
            ("control", "desktop_continued_after_control"),
        ):
            changes = (
                (continuation, False),
                ("no_guest_oom_seen", False),
                ("no_guest_fatal_error_seen", 1),
                ("no_login_revocation_seen", None),
                ("stored", {"notes": True, "calendar": False, "files": True}),
                ("stored", {"notes": True, "files": True}),
            )
            if mode == "generation":
                changes += (("generation_progress_during_app_flow", False),)
            for field, value in changes:
                with self.subTest(mode=mode, field=field, value=value):
                    generation, control = dict(self.generation), dict(self.control)
                    result = generation if mode == "generation" else control
                    if value is None:
                        del result[field]
                    else:
                        result[field] = value
                    with self.assertRaisesRegex(ValueError, "failed or missing M28 acceptance evidence"):
                        compare_measurements(self.preflight, generation, control, self.digest)

    def test_pair_reports_separate_windows_and_per_app_values(self):
        comparison = compare_measurements(self.preflight, self.generation, self.control, self.digest)
        self.assertEqual(comparison["preflight_sha256"], self.digest)
        self.assertEqual(comparison["boot_media"], ["system", "data", "model"])
        self.assertEqual(comparison["engine"], self.preflight["engine"])
        self.assertEqual(comparison["generation_before_load_kib"], 8000)
        self.assertEqual(comparison["generation_after_reap_kib"], 7900)
        self.assertEqual(comparison["before_first_output_kib"], 6000)
        self.assertEqual(comparison["generation_minimum_kib"], 5000)
        self.assertEqual(comparison["generation_max_sampled_engine_rss_kib"], 3000)
        self.assertEqual(comparison["control_minimum_kib"], 7000)
        self.assertEqual(set(comparison["app_memory"]), set(APPS))
        self.assertEqual(comparison["app_memory"]["notes"], {
            "generation": {"available_kib": 5050, "engine_rss_kib": 2000, "output_bytes": 50,
                           "first_change_seconds": 0.2,
                           "settled_view_seconds": 0.8},
            "control": {"available_kib": 7050, "first_change_seconds": 0.1,
                        "settled_view_seconds": 0.7},
        })

    def test_pair_rejects_an_incomplete_or_different_run(self):
        for change, error in (
            ({"passed": False}, "incomplete"),
            ({"qemu_returncode": False}, "incomplete"),
            ({"scope": "test_only_guest"}, "incomplete"),
            ({"reused_preflight_sha256": "f" * 64}, "differs"),
            ({"machine": {"vcpus": 4, "memory_mib": 4096}}, "differs"),
            ({"machine": {"vcpus": 4.0, "memory_mib": 8192}}, "differs"),
            ({"model_disk_sha256": "f" * 64}, "differs"),
            ({"app_memory": {}}, "incomplete M28 app samples"),
            ({"boot_media": ["system", "data"]}, "unexpected M28 boot media"),
            ({"boot_media": ["system", "data", "model", "other"]}, "unexpected M28 boot media"),
        ):
            with self.subTest(change=change), self.assertRaisesRegex(ValueError, error):
                compare_measurements(self.preflight, self.generation, dict(self.control, **change), self.digest)

    def test_pair_rejects_failure_diagnostics_in_an_apparently_successful_receipt(self):
        for index, mode in enumerate(("preflight", "generation", "control")):
            for key, value in (("error", "failed"), ("error_type", "ValueError"),
                               ("failure_stage", "data_readback"), ("failure_progress", None),
                               ("guest_cleanup_error_type", "OSError"),
                               ("media_cleanup_error_types", {"data.raw": "PermissionError"}),
                               ("evidence_scrub_error_type", "PermissionError"),
                               ("evidence_secret_scrubbed", True)):
                with self.subTest(mode=mode, diagnostic=key):
                    receipts = [self.preflight, self.generation, self.control]
                    receipts[index] = dict(receipts[index], **{key: value})
                    with self.assertRaises(ValueError):
                        compare_measurements(*receipts, self.digest)

    def test_pair_requires_the_fixed_preflight_scope_and_machine_types(self):
        for changes, error in (
            ({"scope": "test_only_guest_no_model_control"}, "no-start"),
            ({"machine": {"vcpus": 4.0, "memory_mib": 8192}}, "machine"),
        ):
            with self.subTest(changes=changes), self.assertRaisesRegex(ValueError, error):
                compare_measurements(dict(self.preflight, **changes), self.generation,
                                     self.control, self.digest)

    def test_pair_requires_the_fixed_engine_and_a_no_engine_control(self):
        engine = {"threads": 2, "context_tokens": 1024, "weight_repack": False}
        for mode, replacement in (
            ("preflight", {"engine": dict(engine, context_tokens=2048)}),
            ("generation", {"engine": dict(engine, threads=4)}),
            ("generation", {"engine": dict(engine, weight_repack=0)}),
            ("generation", {}),
            ("control", {"engine": engine}),
            ("control", {}),
        ):
            with self.subTest(mode=mode, replacement=replacement):
                receipts = {
                    "preflight": dict(self.preflight, engine=engine),
                    "generation": dict(self.generation, engine=engine),
                    "control": dict(self.control, engine=None),
                }
                receipts[mode].pop("engine")
                receipts[mode].update(replacement)
                with self.assertRaisesRegex(ValueError, "engine"):
                    compare_measurements(
                        receipts["preflight"], receipts["generation"], receipts["control"], self.digest,
                    )

    def test_pair_rejects_an_absent_or_invalid_memory_minimum(self):
        for mode, key, invalid in (
            ("generation", "minimum_available_kib_before_first_output", None),
            ("generation", "minimum_available_kib_during_generation", True),
            ("control", "minimum_available_kib_during_control", 8192 * 1024 + 1),
        ):
            generation, control = dict(self.generation), dict(self.control)
            result = generation if mode == "generation" else control
            result[key] = invalid
            with self.subTest(mode=mode, key=key), self.assertRaisesRegex(ValueError, key):
                compare_measurements(self.preflight, generation, control, self.digest)

    def test_pair_requires_measured_memory_before_load_and_after_exact_reap(self):
        for field in ("available_kib_before_load", "available_kib_after_reap"):
            for invalid in (None, 0, True, 8192 * 1024 + 1):
                generation = dict(self.generation)
                if invalid is None:
                    generation.pop(field)
                else:
                    generation[field] = invalid
                with self.subTest(field=field, invalid=invalid), self.assertRaisesRegex(ValueError, field):
                    compare_measurements(self.preflight, generation, self.control, self.digest)

    def test_pair_requires_output_progress_during_the_app_operations(self):
        for counts in ((1, 1, 1, 1), (1, 3, 2, 4), (1, 2, 3, 0),
                       (1, True, 3, 4), (None, 2, 3, 4)):
            apps = {}
            for app, count in zip(APPS, counts):
                apps[app] = self.generation["app_memory"][app].copy()
                if count is None:
                    del apps[app]["output_bytes"]
                else:
                    apps[app]["output_bytes"] = count
            with self.subTest(counts=counts), self.assertRaisesRegex(ValueError, "output"):
                compare_measurements(self.preflight, dict(self.generation, app_memory=apps),
                                     self.control, self.digest)

        apps = {app: dict(sample, output_bytes=1)
                for app, sample in self.control["app_memory"].items()}
        with self.assertRaisesRegex(ValueError, "control.*output"):
            compare_measurements(self.preflight, self.generation,
                                 dict(self.control, app_memory=apps), self.digest)

    def test_no_model_control_rejects_generation_only_evidence(self):
        samples = dict(self.control["app_memory"])
        samples["notes"] = dict(samples["notes"], engine_rss_kib=100)
        mixed_receipts = {
            "engine RSS at Notes": dict(self.control, app_memory=samples),
        }
        for key in (
            "available_kib_before_load", "available_kib_after_reap",
            "minimum_available_kib_before_first_output", "minimum_available_kib_during_generation",
            "generation_max_sampled_engine_rss_kib", "generation_progress_during_app_flow",
            "desktop_continued_after_engine_reap",
        ):
            mixed_receipts[key] = dict(self.control, **{key: self.generation[key]})
        for evidence, control in mixed_receipts.items():
            with self.subTest(evidence=evidence), self.assertRaisesRegex(ValueError, "control.*engine"):
                compare_measurements(self.preflight, self.generation, control, self.digest)

    def test_pair_rejects_invalid_or_inconsistent_sampled_engine_rss(self):
        key = "generation_max_sampled_engine_rss_kib"
        for value in (None, True, 0, 1999, 8388609):
            pair = dict(self.generation)
            if value is None:
                del pair[key]
            else:
                pair[key] = value
            with self.subTest(maximum=value), self.assertRaisesRegex(ValueError, "engine RSS"):
                compare_measurements(self.preflight, pair, self.control, self.digest)

        for value in (None, False, 0, 8388609):
            samples = dict(self.generation["app_memory"])
            samples["notes"] = dict(samples["notes"], engine_rss_kib=value)
            pair = dict(self.generation, app_memory=samples)
            with self.subTest(at_notes=value), self.assertRaisesRegex(ValueError, "engine RSS"):
                compare_measurements(self.preflight, pair, self.control, self.digest)

    def test_pair_checks_window_minima_against_app_samples(self):
        for mode, key in (
            ("generation", "minimum_available_kib_during_generation"),
            ("control", "minimum_available_kib_during_control"),
        ):
            generation, control = dict(self.generation), dict(self.control)
            result = generation if mode == "generation" else control
            samples = dict(result["app_memory"])
            samples["notes"] = dict(samples["notes"], available_kib=result[key])
            result["app_memory"] = samples
            with self.subTest(mode=mode):
                compare_measurements(self.preflight, generation, control, self.digest)
                result[key] += 1
                with self.assertRaisesRegex(ValueError, key):
                    compare_measurements(self.preflight, generation, control, self.digest)

    def test_pair_rejects_invalid_per_app_measurements(self):
        for changes in (
            {"available_kib": True},
            {"available_kib": 8192 * 1024 + 1},
            {"first_change_seconds": -0.1},
            {"first_change_seconds": 2, "settled_view_seconds": 1},
            {"settled_view_seconds": float("nan")},
            {"settled_view_seconds": float("inf")},
        ):
            for original in (self.generation, self.control):
                apps = dict(original["app_memory"])
                apps["notes"] = dict(apps["notes"], **changes)
                receipt = dict(original, app_memory=apps)
                pair = ((receipt, self.control) if original is self.generation
                        else (self.generation, receipt))
                with self.subTest(scope=original["scope"], changes=changes), \
                        self.assertRaisesRegex(ValueError, "app sample.*notes"):
                    compare_measurements(self.preflight, *pair, self.digest)

    def test_cli_checks_the_independent_receipt_digest(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            preflight, generation, control = (root / name for name in ("preflight", "generation", "control"))
            preflight.write_bytes(self.receipt)
            generation.write_text(json.dumps(self.generation))
            control.write_text(json.dumps(self.control))
            tool = Path(__file__).with_name("m28_real_ai_evidence.py")
            argv = [sys.executable, "-B", tool, preflight, generation, control,
                    "--preflight-sha256", self.digest]
            report = subprocess.run(argv, capture_output=True, text=True, check=True)
            self.assertEqual(json.loads(report.stdout)["model_disk_sha256"], "e" * 64)
            preflight.write_bytes(self.receipt + b"\n")
            rejected = subprocess.run(argv, capture_output=True, text=True)
            self.assertNotEqual(rejected.returncode, 0)
            self.assertIn("differs from its fixed SHA-256", rejected.stderr)
