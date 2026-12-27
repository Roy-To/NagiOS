"""Regression tests for the release provenance job and draft gate."""

import contextlib
import hashlib
import io
import importlib.util
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[1]
TOOLS = ROOT / "tools/nagi-release"
sys.path.insert(0, str(TOOLS))
try:
    spec = importlib.util.spec_from_file_location(
        "verify_draft_provenance", TOOLS / "verify_draft_provenance.py"
    )
    gate = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(gate)
finally:
    sys.path.pop(0)


class DraftGateTests(unittest.TestCase):
    release_id = 17
    tag = "v0.1.2"
    reviewed = "1" * 40
    other = "2" * 40
    files = {
        "kernel.bzImage": b"fixture kernel",
        "linux-6.18.65.config": b"fixture config",
        "SHA256SUMS": b"fixture sums",
    }

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.staged = Path(temporary.name)
        self.release = {
            "id": 17,
            "tag_name": self.tag,
            "draft": True,
            "body": f"Release source commit: `{self.reviewed}`",
        }
        self.assets = []
        for number, (name, data) in enumerate(self.files.items(), 1):
            (self.staged / name).write_bytes(data)
            self.assets.append({
                "id": number, "name": name, "state": "uploaded", "size": len(data),
                "digest": "sha256:" + hashlib.sha256(data).hexdigest(),
            })
        self.tag_commit = self.reviewed
        self.tag_reads = 0
        self.new_tag_commit = None
        self.attested_commit = self.reviewed
        self.verified = []
        self.replacement = None
        self.asset_reads = 0
        self.release_reads = 0
        self.release_after_attestation = None
        self.download_override = None
        self.enterContext(contextlib.redirect_stderr(io.StringIO()))
        fake = patch.object(gate, "gh", side_effect=self.fake_gh)
        self.gh = fake.start()
        self.addCleanup(fake.stop)

    def fake_gh(self, *args, stdout=subprocess.PIPE):
        if args[0] == "attestation":
            self.assertEqual(args[1], "verify")
            self.assertIn("--source-digest", args)
            self.assertEqual(args[args.index("--source-ref") + 1], f"refs/tags/{self.tag}")
            self.assertEqual(
                args[args.index("--signer-workflow") + 1],
                "Roy-To/NagiOS/.github/workflows/release-kernel-provenance.yml",
            )
            if args[args.index("--source-digest") + 1] != self.attested_commit:
                raise subprocess.CalledProcessError(1, "gh attestation verify")
            name = Path(args[2]).name
            self.assertEqual(Path(args[2]).read_bytes(), self.files[name])
            self.verified.append(name)
            return b""
        endpoint = args[1].split("?")[0]
        if endpoint.endswith(f"/git/ref/tags/{self.tag}"):
            return json.dumps({"object": {"type": "tag", "sha": "3" * 40}}).encode()
        if "/git/tags/" in endpoint:
            self.tag_reads += 1
            commit = (
                self.new_tag_commit
                if self.tag_reads > 1 and self.new_tag_commit is not None
                else self.tag_commit
            )
            return json.dumps({"object": {"type": "commit", "sha": commit}}).encode()
        if endpoint.endswith("/releases/17/assets"):
            self.asset_reads += 1
            assets = (
                self.replacement
                if self.asset_reads > 1 and self.replacement is not None
                else self.assets
            )
            return json.dumps([assets]).encode()
        if endpoint.endswith("/releases/17"):
            self.release_reads += 1
            release = (
                self.release_after_attestation
                if self.release_reads > 1 and self.release_after_attestation is not None
                else self.release
            )
            return json.dumps(release).encode()
        if "/releases/assets/" in endpoint:
            number = int(endpoint.rsplit("/", 1)[1])
            name = self.assets[number - 1]["name"]
            stdout.write(self.download_override or self.files[name])
            return None
        self.fail(f"Unexpected GitHub request {args}")

    def run_gate(self):
        return gate.verify_draft(self.release_id, self.tag, self.reviewed, self.staged)

    def test_exact_match_requires_both_attestations(self):
        self.run_gate()
        self.assertEqual(self.verified, ["kernel.bzImage", "linux-6.18.65.config"])

    def test_omitted_or_short_pin_is_rejected_before_github(self):
        for arguments in [["17", self.tag], ["17", self.tag, self.reviewed[:12], str(self.staged)]]:
            with self.subTest(arguments=arguments), self.assertRaises(SystemExit) as caught:
                gate.main(arguments)
            self.assertEqual(caught.exception.code, 2)
        self.gh.assert_not_called()

    def test_same_tag_at_another_commit_is_rejected(self):
        self.attested_commit = self.other
        self.assertEqual(gate.main(["17", self.tag, self.reviewed, str(self.staged)]), 1)
        self.assertFalse(self.verified)

    def test_tag_target_must_match_the_reviewed_pin(self):
        self.tag_commit = self.other
        with self.assertRaisesRegex(ValueError, "does not resolve to the reviewed commit"):
            self.run_gate()
        self.assertFalse(self.verified)

    def test_tag_changed_during_verification_invalidates_the_receipt(self):
        self.new_tag_commit = self.other
        with self.assertRaisesRegex(ValueError, "does not resolve to the reviewed commit"):
            self.run_gate()
        self.assertEqual(self.verified, list(gate.ATTESTED))
        self.assertEqual(self.tag_reads, 2)
        self.assertEqual(self.asset_reads, 1)

    def test_release_notes_must_record_the_reviewed_pin(self):
        self.release["body"] = f"Release source commit: `{self.other}`"
        with self.assertRaisesRegex(ValueError, "source commit"):
            self.run_gate()

    def test_missing_and_duplicate_assets_are_rejected(self):
        original = self.assets.copy()
        for assets in [original[1:], original + [original[0]]]:
            with self.subTest(assets=assets), self.assertRaises(ValueError):
                self.assets = assets
                self.run_gate()

    def test_missing_or_wrong_api_digest_is_rejected(self):
        for value in [None, "sha256:" + "0" * 64]:
            with self.subTest(digest=value), self.assertRaisesRegex(ValueError, "SHA-256"):
                self.assets[0]["digest"] = value
                self.run_gate()

    def test_download_with_wrong_bytes_is_rejected(self):
        self.download_override = b"unexpected bytes"
        with self.assertRaisesRegex(ValueError, "downloaded SHA-256"):
            self.run_gate()
        self.assertFalse(self.verified)

    def test_replacement_after_verification_is_rejected(self):
        self.replacement = [dict(self.assets[0], id=20), *self.assets[1:]]
        with self.assertRaisesRegex(ValueError, "changed during verification"):
            self.run_gate()

    def test_assets_removed_after_attestation_invalidate_the_receipt(self):
        self.replacement = []
        with self.assertRaisesRegex(ValueError, "changed during verification"):
            self.run_gate()
        self.assertEqual(self.verified, list(gate.ATTESTED))
        self.assertEqual(self.asset_reads, 2)

    def test_asset_listing_order_does_not_change_the_receipt(self):
        self.replacement = list(reversed(self.assets))
        verified = self.run_gate()
        self.assertEqual(list(verified), sorted(self.files))
        self.assertEqual(verified, {asset["name"]: asset["digest"] for asset in self.assets})
        self.assertEqual(self.verified, list(gate.ATTESTED))

    def test_mismatched_release_id_is_rejected(self):
        self.release["id"] = 18
        with self.assertRaisesRegex(ValueError, "draft Release"):
            self.run_gate()

    def test_draft_status_changed_during_verification_has_no_success_output(self):
        self.release_after_attestation = dict(self.release, draft=False)
        stdout = io.StringIO()
        with contextlib.redirect_stdout(stdout):
            result = gate.main(["17", self.tag, self.reviewed, str(self.staged)])
        self.assertEqual(result, 1)
        self.assertEqual(stdout.getvalue(), "")
        self.assertEqual(self.verified, list(gate.ATTESTED))
        self.assertEqual(self.release_reads, 2)
        self.assertEqual(self.asset_reads, 1)

    def test_published_release_is_rejected(self):
        self.release["draft"] = False
        with self.assertRaisesRegex(ValueError, "draft Release"):
            self.run_gate()


class WorkflowPermissionsTests(unittest.TestCase):
    def test_only_the_pinned_attest_steps_have_write_permissions(self):
        path = ROOT / ".github/workflows/release-kernel-provenance.yml"
        header, jobs = path.read_text(encoding="utf-8").split("jobs:\n", 1)
        self.assertRegex(header, r"(?m)^permissions: \{\}$")
        chunks = re.split(r"(?m)^  ([a-z][a-z0-9-]*):\n", jobs)
        by_name = dict(zip(chunks[1::2], chunks[2::2]))
        self.assertEqual(set(by_name), {"build-release-kernel", "attest-release-kernel"})
        build = by_name["build-release-kernel"]
        attest = by_name["attest-release-kernel"]
        self.assertIn("    permissions:\n      contents: read\n    steps:", build)
        self.assertNotRegex(build, r"(?m)^\s+[\w-]+: write$")
        self.assertIn("    needs: build-release-kernel\n", attest)
        self.assertIn("steps.upload-kernel.outputs.artifact-id", build)
        self.assertIn("artifact-ids: ${{ needs.build-release-kernel.outputs.kernel-artifact-id", attest)
        self.assertIn(
            "    permissions:\n      contents: read\n      id-token: write\n"
            "      attestations: write\n    steps:",
            attest,
        )
        steps = attest.split("    steps:\n", 1)[1]
        self.assertNotRegex(steps, r"(?m)^\s+(?:- )?run\s*:")
        self.assertEqual(len(re.findall(r"(?m)^      - ", steps)), 2)
        self.assertEqual(
            re.findall(r"(?m)^\s+uses: ([^@]+)@[a-f0-9]{40} #", steps),
            ["actions/download-artifact", "actions/attest-build-provenance"],
        )


if __name__ == "__main__":
    unittest.main()
