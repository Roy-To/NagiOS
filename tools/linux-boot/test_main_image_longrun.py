"""Host tests for long-run criteria, without launching QEMU."""

import hashlib
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

from build_main_image import newc
from run_main_image_flow import FlowError
from run_main_image_longrun import LongRun, descriptor_counts


class TrendEvidenceTests(unittest.TestCase):
    def test_missing_or_invalid_app_latency_cannot_pass_the_trend_check(self):
        for missing in (None, float("nan"), float("inf"), -1):
            with self.subTest(missing=missing):
                run = LongRun(Path("unused"), Path("unused"), "en", 11)
                for cycle in range(1, 12):
                    timing = {"cycle": cycle, "open notes": 0.2, "open files": 0.2}
                    if cycle == 7:
                        if missing is None:
                            del timing["open notes"]
                        else:
                            timing["open notes"] = missing
                    run.timings.append(timing)

                report = run.trends()
                self.assertTrue(run.checks["open files does not grow with use"])
                self.assertFalse(run.checks["open notes does not grow with use"])
                self.assertEqual(report["open notes"], {"not judged": "incomplete samples"})


    def test_a_duplicate_cycle_cannot_supply_two_observations(self):
        run = LongRun(Path("unused"), Path("unused"), "en", 11)
        for cycle in range(1, 12):
            run.timings.append({"cycle": min(cycle, 10), "open notes": 0.2})

        self.assertEqual(run.trends(), {"not judged": "cycle identities are incomplete or unordered"})
        self.assertFalse(run.checks["trend cycles are complete and ordered"])


class SameBootEvidenceTests(unittest.TestCase):
    def test_descriptor_counts_report_only_categories_and_keep_raced_entries(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            for number, target in enumerate((
                "socket:[123]", "pipe:[456]", "anon_inode:[eventfd]",
                "anon_inode:[eventpoll]", "anon_inode:kvm-vcpu",
                "anon_inode:[unknown]", "/private/example", "memfd:fixture",
            )):
                (directory / str(number)).symlink_to(target)
            readlink = Path.readlink

            def read_with_disappeared_entry(path):
                if path.name == "3":
                    raise FileNotFoundError()
                return readlink(path)

            with patch.object(Path, "readlink", read_with_disappeared_entry):
                self.assertEqual(descriptor_counts(directory), {
                    "socket": 1, "pipe": 1, "eventfd": 1, "kvm": 1,
                    "anon_inode_other": 1, "path": 1, "memfd": 1,
                    "unavailable": 1,
                })

    def test_same_boot_samples_require_a_return_to_the_same_desktop(self):
        for returned in (b"desktop", b"wrong"):
            with self.subTest(returned=returned):
                run = LongRun(Path("unused"), Path("unused"), "en", 11)
                guest = Mock(last=b"desktop")
                guest.settle.side_effect = [b"notes", returned] * 12
                run.start = Mock(return_value=(guest, {}))
                with patch("run_main_image_longrun.qemu_resources", return_value=(123_456, {"socket": 21})):
                    if returned == b"desktop":
                        run.same_boot_part()
                        self.assertTrue(run.checks["host QEMU RSS is bounded within one boot"])
                        self.assertTrue(run.checks["host QEMU descriptors return to their baseline"])
                        self.assertEqual(len(run.same_boot_samples), 13)
                    else:
                        with self.assertRaisesRegex(FlowError, "return to the opening Desktop"):
                            run.same_boot_part()
                        self.assertEqual(len(run.same_boot_samples), 1)
                run.start.assert_called_once_with(1)
                guest.stop.assert_called_once()

    def test_descriptor_counts_distinguish_a_transient_from_persistent_growth(self):
        for late, expected in (
            ([31, 32, 31, 31], True),
            ([31, 31, 31, 32], False),
            ([31, 31, 32, 32], False),
            ([32, 32, 32, 31], False),
        ):
            with self.subTest(late=late):
                run = LongRun(Path("unused"), Path("unused"), "en", 11)
                guest = Mock(last=b"desktop")
                guest.settle.side_effect = [b"app", b"desktop"] * 12
                run.start = Mock(return_value=(guest, {}))
                counts = [31] * 9 + late
                with patch("run_main_image_longrun.qemu_resources",
                           side_effect=[(100, {"socket": count}) for count in counts]):
                    run.same_boot_part()
                self.assertIs(run.checks["host QEMU descriptors return to their baseline"],
                              expected)
                self.assertEqual([sample["open_fds"] for sample in run.same_boot_samples],
                                 counts)
                self.assertEqual(run.same_boot_samples[-1]["fd_kinds"], {"socket": late[-1]})

    def test_growth_in_one_process_is_reported_separately(self):
        run = LongRun(Path("unused"), Path("unused"), "en", 11)
        guest = Mock(last=b"desktop")
        guest.settle.side_effect = [b"notes", b"desktop"] * 12
        run.start = Mock(return_value=(guest, {}))
        samples = [(100, {"pipe": 20})] * 8 + [(135, {"pipe": 20})] * 4
        samples.append((135, {"pipe": 20, "socket": 1}))
        with patch("run_main_image_longrun.qemu_resources", side_effect=samples):
            run.same_boot_part()
        self.assertFalse(run.checks["host QEMU RSS is bounded within one boot"])
        self.assertFalse(run.checks["host QEMU descriptors return to their baseline"])

    def test_descriptor_kind_changes_can_be_visible_with_a_stable_total(self):
        run = LongRun(Path("unused"), Path("unused"), "en", 1)
        guest = Mock(last=b"desktop")
        guest.settle.side_effect = [b"app", b"desktop"] * 12
        run.start = Mock(return_value=(guest, {}))
        samples = ([(100, {"pipe": 2, "socket": 1})] * 9
                   + [(100, {"pipe": 1, "socket": 2})] * 4)
        with patch("run_main_image_longrun.qemu_resources", side_effect=samples):
            run.same_boot_part()
        self.assertTrue(run.checks["host QEMU descriptors return to their baseline"])
        self.assertEqual(run.same_boot_descriptor_trends(), {
            "pipe": {"early_median": 2, "late_counts": [1, 1, 1, 1]},
            "socket": {"early_median": 1, "late_counts": [2, 2, 2, 2]},
        })

    def test_descriptor_kind_trends_require_both_complete_windows(self):
        run = LongRun(Path("unused"), Path("unused"), "en", 1)
        run.same_boot_samples = [{"cycle": cycle, "rss_kib": 100, "open_fds": 1,
                                  "fd_kinds": {"socket": 1}} for cycle in range(12)]
        self.assertIsNone(run.same_boot_descriptor_trends())


class LongRunBootTests(unittest.TestCase):
    def test_registration_failure_reaps_guest_and_keeps_original_error(self):
        run = LongRun(Path("unused"), Path("unused"), "en", 11)
        guest = Mock()
        guest.stop.side_effect = OSError("no serial available")
        run.s.boot = Mock(return_value=guest)
        run.s.register = Mock(side_effect=FlowError("registration failed"))

        with self.assertRaisesRegex(FlowError, "registration failed"):
            run.start(1)
        guest.stop.assert_called_once()

    def test_invalid_startup_rss_stops_guest_and_preserves_the_sample_error(self):
        run = LongRun(Path("unused"), Path("unused"), "en", 11)
        guest = Mock()
        guest.stop.side_effect = OSError("no serial available")
        run.s.boot = Mock(return_value=guest)
        run.s.register = Mock()
        with patch("run_main_image_longrun.rss_kib", side_effect=ValueError("missing RSS")):
            with self.assertRaisesRegex(ValueError, "missing RSS"):
                run.start(1)
        guest.stop.assert_called_once()

    def test_unverified_bundle_cannot_reach_the_first_boot(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            bundle = root / "bundle"
            bundle.mkdir()
            (bundle / "build.json").write_text('{"source": "unverified"}')
            (bundle / "data-template.raw").write_bytes(b"fixture")
            output = root / "report"
            output.mkdir()
            run = LongRun(bundle, output, "en", 11)
            run.cycle = Mock(side_effect=AssertionError("must not boot an unverified bundle"))
            result = run.run("1" * 40)
            run.cycle.assert_not_called()
            self.assertIs(result["passed"], False)
            self.assertEqual(result["scope"], "development_guest")
            self.assertEqual(json.loads((output / "result.json").read_text()), result)

    def test_data_copy_must_equal_the_verified_template_before_first_boot(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            bundle = root / "bundle"
            bundle.mkdir()
            source = "1" * 40
            contents = {"kernel.bzImage": b"kernel", "system.raw": b"system",
                        "data-template.raw": b"data",
                        "initramfs.cpio": newc([("init", 0o100755, b"init")], {})}
            for name, data in contents.items():
                (bundle / name).write_bytes(data)
            digests = {name: hashlib.sha256(data).hexdigest()
                       for name, data in dict(contents, init=b"init").items()}
            (bundle / "build.json").write_text(json.dumps(dict(digests, source=source)))

            output = root / "report"
            output.mkdir()
            run = LongRun(bundle, output, "en", 11)
            run.cycle = Mock(side_effect=AssertionError("wrong Data reached a boot"))
            with patch("run_main_image_longrun.shutil.copyfile",
                       side_effect=lambda _template, data: data.write_bytes(b"wrong")):
                result = run.run(source)

            run.cycle.assert_not_called()
            self.assertIs(result["passed"], False)
            self.assertEqual(result["artifacts"], digests)
            self.assertIn("Data copy", result["error"])
            self.assertFalse((output / "run/data.raw").exists())

    def test_regressions_in_rss_and_latency_use_their_respective_limits(self):
        run = LongRun(Path("unused"), Path("unused"), "en", 11)
        for cycle in range(1, 12):
            late = cycle >= 7
            run.timings.append({
                "cycle": cycle,
                "to display taken": 1.0,
                "unlock to desktop": 1.0,
                "qemu rss mib at desktop": 126.0 if late else 100.0,
                "open notes": 2.01 if late else 1.0,
                "open calendar": 2.0 if late else 1.0,
                "open files": 1.0,
                "qemu rss mib after apps": 125.0 if late else 100.0,
            })

        report = run.trends()
        self.assertEqual(report["qemu rss mib at desktop"]["limit"], 125.0)
        self.assertEqual(report["open notes"]["limit"], 2.0)
        self.assertFalse(run.checks["qemu rss mib at desktop does not grow with use"])
        self.assertFalse(run.checks["open notes does not grow with use"])
        self.assertTrue(run.checks["qemu rss mib after apps does not grow with use"])
        self.assertTrue(run.checks["open calendar does not grow with use"])
