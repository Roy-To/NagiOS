from pathlib import Path
from unittest import TestCase
from unittest.mock import patch

from m28_measurement_claim import claim_once, finish_once, has_claim, status_context


class MeasurementClaimTests(TestCase):
    def test_context_is_scoped_to_one_pull_request(self):
        self.assertEqual(status_context(123), "nagi/m28-measurement-start/pr-123")
        self.assertNotEqual(status_context(123), status_context(124))

    def test_claim_detection_requires_exact_context(self):
        context = status_context(123)
        self.assertTrue(has_claim([{"context": context, "state": "pending"}], context))
        self.assertTrue(has_claim([{"context": context, "state": "error"}], context))
        self.assertFalse(has_claim([{"context": status_context(124), "state": "success"}], context))
        self.assertFalse(has_claim([{"context": None}], context))
        self.assertFalse(has_claim({"context": context}, context))

    def test_existing_claim_blocks_before_status_post(self):
        context = status_context(123)
        with patch("m28_measurement_claim.request_json", return_value=[
            {"context": "other"}, {"context": context, "state": "failure"},
        ]) as request:
            self.assertFalse(claim_once("https://api.github.com", "Roy-To/NagiOS",
                                        "a" * 40, 123, "token", "https://run"))
        request.assert_called_once_with(
            "https://api.github.com", "token", "GET",
            "repos/Roy-To/NagiOS/commits/" + "a" * 40 + "/statuses?per_page=100&page=1",
        )

    def test_existing_claim_is_found_on_later_status_page(self):
        context = status_context(123)
        full_page = [{"context": f"other-{index}"} for index in range(100)]
        with patch("m28_measurement_claim.request_json", side_effect=[
            full_page, [{"context": context, "state": "success"}],
        ]) as request:
            self.assertFalse(claim_once("https://api.github.com", "Roy-To/NagiOS",
                                        "e" * 40, 123, "token", "https://run"))
        self.assertEqual(request.call_count, 2)
        self.assertIn("page=2", request.call_args.args[3])

    def test_first_claim_posts_pending_for_exact_head(self):
        context = status_context(123)
        with patch("m28_measurement_claim.request_json", side_effect=[[], {}]) as request:
            self.assertTrue(claim_once("https://api.github.com", "Roy-To/NagiOS",
                                       "b" * 40, 123, "token", "https://run/7"))
        self.assertEqual(request.call_count, 2)
        self.assertEqual(request.call_args_list[0].args[:4], (
            "https://api.github.com", "token", "GET",
            "repos/Roy-To/NagiOS/commits/" + "b" * 40 + "/statuses?per_page=100&page=1",
        ))
        self.assertEqual(request.call_args_list[1].args[:3], (
            "https://api.github.com", "token", "POST",
        ))
        self.assertEqual(request.call_args_list[1].args[3], "repos/Roy-To/NagiOS/statuses/" + "b" * 40)
        self.assertEqual(request.call_args.args[4], {
            "state": "pending",
            "context": context,
            "description": "The approved M28 measurement pair has been claimed for this PR head",
            "target_url": "https://run/7",
        })

    def test_status_creation_failure_does_not_claim_measurement_pair(self):
        with patch(
            "m28_measurement_claim.request_json",
            side_effect=[[], RuntimeError("create failed")],
        ):
            with self.assertRaisesRegex(RuntimeError, "create failed"):
                claim_once("https://api.github.com", "Roy-To/NagiOS", "f" * 40,
                           123, "token", "https://run/8")

    def test_claim_fails_closed_on_invalid_head_and_repository(self):
        with self.assertRaisesRegex(ValueError, "full lowercase"):
            claim_once("https://api.github.com", "Roy-To/NagiOS", "short", 123,
                       "token", "https://run")
        with self.assertRaisesRegex(ValueError, "owner/name"):
            claim_once("https://api.github.com", "../NagiOS", "c" * 40, 123,
                       "token", "https://run")

    def test_finalizer_records_success_or_error_without_changing_context(self):
        with patch("m28_measurement_claim.request_json") as request:
            finish_once("https://api.github.com", "Roy-To/NagiOS", "d" * 40,
                        123, "token", "success")
            finish_once("https://api.github.com", "Roy-To/NagiOS", "d" * 40,
                        123, "token", "cancelled")
        self.assertEqual(request.call_count, 2)
        self.assertEqual(request.call_args_list[0].args[2:], (
            "POST", "repos/Roy-To/NagiOS/statuses/" + "d" * 40,
            {"state": "success", "context": status_context(123),
             "description": "The approved M28 measurement pair completed"},
        ))
        self.assertEqual(request.call_args_list[1].args[4]["state"], "error")

    def test_workflow_claims_before_both_measurements_and_gates_both(self):
        workflow = Path(__file__).resolve().parents[2] / ".github/workflows/files-m28-real-ai.yml"
        source = workflow.read_text(encoding="utf-8")
        claim = source.index("id: measurement_claim")
        measure = source.index("- name: Measure the ordinary four-app flow during real generation")
        control = source.index("- name: Measure the same four-app flow with the attached model unused")
        self.assertLess(claim, measure)
        self.assertLess(claim, control)
        self.assertIn("statuses: write", source)
        self.assertEqual(source.count("if: steps.measurement_claim.outputs.claimed == 'true'"), 3)
        self.assertIn("if: always() && steps.measurement_claim.outputs.claimed == 'true'", source)
        self.assertIn("m28_measurement_claim.py claim", source)
        self.assertIn("m28_measurement_claim.py finish", source)
