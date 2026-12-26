"""Host-only checks for scenario result classification."""

import contextlib
import io
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import run_main_image_scenarios as scenarios


class ScenarioEvidenceTests(unittest.TestCase):
    def test_empty_or_non_boolean_observations_never_pass(self):
        for observations in ({}, {"saved": "unobserved"}, {"saved": True}):
            with self.subTest(observations=observations), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                (root / "data-template.raw").write_bytes(b"fixture")
                output = root / "output"
                with patch.dict(scenarios.SCENARIOS, {"fixture": lambda _: observations}):
                    result = scenarios.run_scenario("fixture", root, output, "en")
                self.assertIs(result["passed"], observations == {"saved": True})

    def test_known_failure_requires_an_explicit_false_observation(self):
        with patch.dict(scenarios.KNOWN_FAILURES, {"fixture": ("#1", {"saved"})}):
            for recorded, expected_exit in ((False, 0), (None, 1), ("unobserved", 1)):
                with self.subTest(recorded=recorded), contextlib.redirect_stdout(io.StringIO()):
                    self.assertEqual(scenarios.exit_code("fixture", {
                        "passed": False, "locale": "en", "checks": {"saved": recorded},
                    }), expected_exit)

    def test_missing_data_template_produces_a_failure_receipt_without_boot(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            output = root / "output"
            with patch.dict(scenarios.SCENARIOS, {"fixture": self.fail}):
                result = scenarios.run_scenario("fixture", root, output, "ja")
            self.assertIs(result["passed"], False)
            self.assertIn("data-template.raw", result["error"])
            self.assertEqual(json.loads((output / "result.json").read_text()), result)

    def test_only_known_explicit_failures_are_exempt(self):
        with patch.dict(scenarios.KNOWN_FAILURES, {"fixture": ("#1", {"saved"})}):
            for checks, error, expected in (
                ({"saved": False, "booted": True}, None, 0),
                ({"saved": False, "booted": False}, None, 1),
                ({"saved": False}, "test stops before readback", 1),
                ({}, None, 1),
            ):
                with self.subTest(checks=checks, error=error), contextlib.redirect_stdout(io.StringIO()):
                    self.assertEqual(scenarios.exit_code("fixture", {
                        "passed": False, "locale": "en", "checks": checks, "error": error,
                    }), expected)
