"""Run the migration report on the PROVISIONAL `windows_cpp` fixture (NDP-A028).

The fixture is one self-made Windows C++ source (`.cpp`). These tests pin how a C++ input
shows up in the whole report: the Windows API diagnosis works on it and lists the
unsupported and unresolved APIs with line numbers, the Stage 2 host build is `unsupported`
with reason `unsupported_language` (it fails closed and no compiler starts), and the CLI
exit code depends only on `failed` checks. Host report only; the diagnosis is lexical
evidence matching, not a C++ parse, and this is not Nagi target acceptance.
"""

import contextlib
import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import report
import stage2
import test_api_snapshot_drift as drift
import validate


SCRIPT = Path(report.__file__).resolve()
FIXTURE = "windows_cpp"
SOURCE = "tests/developer-platform/evaluation/windows_cpp/read_prefix_text.cpp"
SNAPSHOT = "tests/developer-platform/api/windows_cpp/read_prefix_text.report-v1.json"
# (line, rule id) of the diagnosis rows; line 11 is a real Win32 API with no bundled rule.
ROWS = [(2, "WIN-HEADER"), (7, "WIN-FILE-OPEN"), (11, None), (13, "WIN-FILE-READ"),
        (14, "WIN-HANDLE-CLOSE")]
GAP_LINES = [
    "- windows_diagnosis line 2 · `windows.h` · unsupported (rule `WIN-HEADER`)",
    "- windows_diagnosis line 7 · `CreateFileW` · unsupported (rule `WIN-FILE-OPEN`)",
    "- windows_diagnosis line 11 · — · no rule matched (unresolved)",
    "- windows_diagnosis line 13 · `ReadFile` · unsupported (rule `WIN-FILE-READ`)",
    "- windows_diagnosis line 14 · `CloseHandle` · unsupported (rule `WIN-HANDLE-CLOSE`)",
]


def digest(*relatives):
    return {relative: hashlib.sha256((report.REPO / relative).read_bytes()).hexdigest()
            for relative in relatives}


class WindowsCppReportTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        # One real report; Stage 2 must not start a compiler or read targets for `.cpp`.
        with patch.object(stage2, "run_stage2", side_effect=AssertionError("stage 2 ran")), \
                patch.object(stage2, "load_targets", side_effect=AssertionError("targets read")), \
                patch.object(stage2.shutil, "which", return_value=None) as which:
            cls.result = report.build_report(FIXTURE)
        cls.which_calls = [call.args for call in which.call_args_list]

    def run_main(self, *arguments):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = report.main(list(arguments))
        return code, out.getvalue()

    def test_json_diagnoses_the_cpp_source_with_line_numbers(self):
        checks = self.result["checks"]
        self.assertEqual(self.result["fixture"], FIXTURE)
        self.assertEqual(self.result["approval"], "PROVISIONAL")
        self.assertEqual(self.result["target_acceptance"], "not_run")
        windows = checks["windows_diagnosis"]
        self.assertEqual((windows["status"], windows["reason"]), ("passed", "evidence_diagnosed"))
        self.assertEqual(windows["input_paths"], [SOURCE, SNAPSHOT])
        self.assertTrue(windows["input_paths"][0].endswith(".cpp"))
        self.assertEqual(windows["counts"], {
            "inputs": 2, "sources": 1, "evidence_reports": 1, "rows": 5, "matched_rules": 4,
            "unresolved": 1, "unsupported": 4})
        self.assertEqual([(row["line"], row["rule_id"]) for row in windows["rows"]], ROWS)
        self.assertFalse(windows["truncated"])
        by_line = {row["line"]: row for row in windows["rows"]}
        self.assertEqual(by_line[7]["apis"], ["CreateFileW"])
        self.assertEqual(by_line[7]["availability"], "unsupported")
        self.assertEqual((by_line[11]["apis"], by_line[11]["availability"]), ([], "unknown"))

    def test_other_checks_are_unsupported_or_not_run_and_none_failed(self):
        checks = self.result["checks"]
        for name in ("linux_diagnosis",):
            self.assertEqual((checks[name]["status"], checks[name]["reason"]),
                             ("unsupported", "no_platform_evidence_for_fixture"))
        for name in ("ui_analysis", "ui_mapping"):
            self.assertEqual((checks[name]["status"], checks[name]["reason"]),
                             ("unsupported", "no_ui_inputs_for_fixture"))
        self.assertEqual((checks["generation"]["status"], checks["generation"]["reason"]),
                         ("passed", "scaffold_created"))
        self.assertEqual(checks["stage_3"]["status"], "not_run")
        self.assertEqual(self.result["overview"]["counts"]["failed"], 0)
        self.assertEqual(self.result["overview"]["total"], len(checks))

    def test_stage_2_is_unsupported_language_and_starts_nothing(self):
        stage = self.result["checks"]["stage_2"]
        self.assertEqual((stage["status"], stage["reason"]), ("unsupported", "unsupported_language"))
        self.assertEqual(stage["input_paths"], [SOURCE])
        self.assertEqual(stage["counts"], {"sources": 1, "inputs": 1})
        # Nothing ran: no compiler lookup, no build steps and no compiler diagnostics.
        self.assertNotIn(("clang",), self.which_calls)
        self.assertNotIn("steps", stage)
        self.assertNotIn("diagnostics", stage)
        self.assertIn({"name": "stage_2", "status": "unsupported", "reason": "unsupported_language"},
                      self.result["overview"]["not_passed"])

    def test_stage_2_stays_closed_for_the_cpp_fixture_even_with_a_compiler(self):
        # The routing is by fixture and fails closed before targets or clang are consulted.
        with patch.object(stage2, "run_stage2", side_effect=AssertionError("stage 2 ran")), \
                patch.object(stage2.shutil, "which", return_value="/usr/bin/clang"):
            stage = report.host_build(FIXTURE)
        self.assertEqual((stage["status"], stage["reason"]), ("unsupported", "unsupported_language"))
        # Other non-portable fixtures keep their own reason.
        for fixture in ("windows", "mixed", "app_windows"):
            with self.subTest(fixture=fixture):
                other = report.host_build(fixture)
                self.assertEqual((other["status"], other["reason"]),
                                 ("unsupported", "no_approved_stage2_target_for_fixture"))

    def test_reason_has_a_plain_description_and_every_reason_is_described(self):
        self.assertIn("unsupported_language", report.REASON_DESCRIPTIONS)
        self.assertTrue(report.REASON_DESCRIPTIONS["unsupported_language"].endswith("."))
        self.assertEqual(report.undescribed_reasons([self.result]), [])
        self.assertIn("unsupported_language", report.collect_reasons(self.result))

    def test_markdown_lists_unsupported_apis_and_describes_the_reason(self):
        markdown = report.markdown_report(self.result)
        self.assertIn("**PROVISIONAL** · Fixture `windows_cpp` · Toolkit (non-AI)", markdown)
        head = markdown.split("## Checks")[0]
        self.assertIn("- stage_2 · `unsupported` · `unsupported_language` — "
                      + report.REASON_DESCRIPTIONS["unsupported_language"], head)
        self.assertIn("| stage_2 | `unsupported` | `unsupported_language` | sources=1, inputs=1 | `"
                      + SOURCE + "` |", markdown)
        self.assertEqual(markdown.count("\n## API gaps\n"), 1)
        section = markdown.split("\n## API gaps\n")[1].split("\n\n")[0].strip().splitlines()
        self.assertEqual(section, GAP_LINES)
        self.assertNotIn("Stage 2 diagnostics", markdown)

    def test_cli_exit_code_is_zero_when_only_unsupported(self):
        run = subprocess.run([sys.executable, "-B", str(SCRIPT), "--fixture", FIXTURE],
                             cwd=report.REPO, capture_output=True, timeout=60)
        self.assertEqual(run.stderr, b"")
        self.assertEqual(run.returncode, 0, run.stdout.decode())
        self.assertNotIn(os.fsencode(report.REPO), run.stdout)
        result = json.loads(run.stdout)
        self.assertEqual(result["checks"]["stage_2"]["reason"], "unsupported_language")
        markdown = subprocess.run(
            [sys.executable, "-B", str(SCRIPT), "--fixture", FIXTURE, "--format", "markdown"],
            cwd=report.REPO, capture_output=True, timeout=60)
        self.assertEqual(markdown.returncode, 0, markdown.stderr.decode())
        self.assertIn("`unsupported_language` — ", markdown.stdout.decode())

    def test_exit_code_follows_failed_checks_only(self):
        code, output = self.run_main("--fixture", FIXTURE)
        self.assertEqual(code, 0)
        self.assertEqual(json.loads(output)["fixture"], FIXTURE)
        # With the validator and clang forced missing the check is `not_run`, still exit 0.
        with patch.object(validate, "VALIDATOR", Path("/nonexistent/nagi-pkg")), \
                patch.object(stage2.shutil, "which", return_value=None):
            code, _ = self.run_main("--fixture", FIXTURE)
        self.assertEqual(code, 0)
        # An injected failed check is the only thing that changes the exit code.
        real = report.build_report

        def failing(fixture):
            result = real(fixture)
            result["checks"]["stage_3"] = {**result["checks"]["stage_3"], "status": "failed",
                                           "reason": "tool_exit_nonzero"}
            return result

        with patch.object(report, "build_report", failing):
            code, _ = self.run_main("--fixture", FIXTURE)
        self.assertEqual(code, 1)

    def test_all_appends_the_fixture_last_with_the_unsupported_cell(self):
        code, output = self.run_main("--fixture", "all")
        self.assertEqual(code, 1)  # `ui_invalid` (NDP-A021) has a failed check
        everything = json.loads(output)
        summary = everything["summary"]
        self.assertEqual(summary["fixtures"], list(report.FIXTURES))
        self.assertEqual(summary["fixtures"][-1], FIXTURE)
        self.assertEqual(len(report.FIXTURES), 10)
        self.assertEqual(summary["matrix"][FIXTURE]["stage_2"],
                         {"status": "unsupported", "reason": "unsupported_language"})
        self.assertEqual(summary["matrix"][FIXTURE]["windows_diagnosis"],
                         {"status": "passed", "reason": "evidence_diagnosed"})
        self.assertEqual(summary["by_fixture"][FIXTURE],
                         everything["reports"][FIXTURE]["overview"]["counts"])
        self.assertIn({"fixture": FIXTURE, "name": "stage_2", "status": "unsupported",
                       "reason": "unsupported_language"}, summary["not_passed"])
        self.assertIn({"reason": "unsupported_language",
                       "description": report.REASON_DESCRIPTIONS["unsupported_language"]},
                      summary["reasons"])
        # The only failed check is still the deliberate `ui_invalid` one.
        self.assertEqual([item["fixture"] for item in summary["not_passed"]
                          if item["status"] == "failed"], ["ui_invalid"])
        self.assertEqual(report.undescribed_reasons(list(everything["reports"].values())), [])

    def test_inputs_are_not_modified_by_the_report(self):
        before = digest(SOURCE, SNAPSHOT)
        report.build_report(FIXTURE)
        self.assertEqual(digest(SOURCE, SNAPSHOT), before)


class WindowsCppInputTests(unittest.TestCase):
    def test_the_input_is_a_self_made_cpp_source_routed_for_windows_only(self):
        self.assertEqual([path.as_posix() for path in report.api_case_paths(FIXTURE, "windows")],
                         [SOURCE, SNAPSHOT])
        self.assertIsNone(report.api_case_paths(FIXTURE, "linux"))
        self.assertEqual(report.CPP_SOURCE.suffix, ".cpp")
        text = (report.REPO / SOURCE).read_text(encoding="utf-8")
        self.assertIn("std::string", text)
        self.assertIn("#include <windows.h>", text)
        # The existing fixtures keep their C sources.
        self.assertEqual(report.api_case_paths("windows", "windows")[0].suffix, ".c")
        self.assertNotIn(FIXTURE, report.UI_FIXTURE_PATHS)

    def test_snapshot_matches_the_cpp_source_on_the_cited_lines(self):
        problems, checked = drift.drift_problems(report.REPO, "windows", FIXTURE)
        self.assertEqual(problems, [])
        self.assertGreater(checked, 0, "no API name was checked")

    def test_a_shifted_snapshot_line_is_detected_on_a_temporary_copy(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for relative in report.api_case_paths(FIXTURE, "windows"):
                data = validate.read_manifest(report.REPO, relative)
                (root / relative).parent.mkdir(parents=True, exist_ok=True)
                (root / relative).write_bytes(data)
            snapshot = root / SNAPSHOT
            text = snapshot.read_text(encoding="utf-8")
            self.assertIn('"line": 7,', text)
            snapshot.write_text(text.replace('"line": 7,', '"line": 8,', 1), encoding="utf-8")
            problems, _ = drift.drift_problems(root, "windows", FIXTURE)
        self.assertTrue(any(":8:" in problem and "not on that line" in problem
                            for problem in problems), problems)

    def test_the_unresolved_api_is_absent_from_the_bundled_rules(self):
        # Guards the fixture's purpose: line 11 stays "unresolved" only while no rule lists
        # GetFileSizeEx. If a rule adds it, pick another real unlisted API for the fixture.
        rules = (report.TOOLKIT / "api" / "windows" / "rules.json").read_text(encoding="utf-8")
        self.assertNotIn("getfilesizeex", rules.lower())

    def test_validation_readme_records_the_provisional_assumptions(self):
        text = (Path(report.__file__).with_name("README.md")).read_text(encoding="utf-8")
        for needle in ("`windows_cpp`", "`unsupported_language`", "NDP-A028"):
            self.assertIn(needle, text)


if __name__ == "__main__":
    unittest.main()
