"""Host tests for long-run criteria, without launching QEMU."""

import unittest
from pathlib import Path

from run_main_image_longrun import LongRun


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
