import errno
import json
from pathlib import Path
import re
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import run_sdk_sample


WORKFLOW = Path(__file__).parents[2] / ".github/workflows/m21-sdk-linux-product.yml"


def event_paths(source: str, event: str) -> set[str]:
    start = source.index(f"  {event}:\n")
    if event == "pull_request":
        end = source.index("\n  push:\n", start)
    else:
        end = source.index("\npermissions:\n", start)
    event_block = source[start:end]
    return set(re.findall(r'^      - "([^"]+)"$', event_block, re.MULTILINE))


class M21SdkLinuxProductWorkflowTests(unittest.TestCase):
    def test_sdk_and_linux_guest_fixture_changes_trigger_pr_and_main_push(self):
        source = WORKFLOW.read_text(encoding="utf-8")
        expected = {
            "sdk/rust/**",
            "tests/m21-sdk-host/fixtures/linux_guest.rs",
            "user/nagi-init/**",
        }
        for event in ("pull_request", "push"):
            with self.subTest(event=event):
                self.assertTrue(expected <= event_paths(source, event))

    def test_signed_package_verification_inputs_trigger_pr_and_main_push(self):
        source = WORKFLOW.read_text(encoding="utf-8")
        expected = {
            "crates/nagi-model/**",
            "user/nagi-init-package-provider/**",
            "user/nagi-package/**",
        }
        for event in ("pull_request", "push"):
            with self.subTest(event=event):
                self.assertEqual(expected - event_paths(source, event), set())

    def test_boot_dependencies_trigger_pr_and_main_push(self):
        source = WORKFLOW.read_text(encoding="utf-8")
        expected = {
            "tools/linux-boot/build_main_image.py",
            "tools/linux-boot/boot_acceptance.py",
            "tools/linux-boot/build_dev_service_cpio.py",
            "tools/linux-boot/main_image_evidence.py",
            "tools/linux-boot/main_image_data.py",
            "tools/linux-boot/package_inventory_observation.py",
            "tools/linux-boot/pinned_candidate_receipt.py",
            "tools/linux-boot/prepare.py",
            "tools/linux-boot/release_system_image.py",
            "tools/linux-boot/run_main_image_flow.py",
            "tools/linux-boot/run_qemu_child.py",
            "tools/linux-boot/run_sdk_sample.py",
            "tools/linux-boot/task24_recovery_serials.py",
            "tools/linux-boot/task24_release_gate.py",
            "tools/linux-boot/task24_rfb_automatic.py",
            "tools/linux-boot/task24_rfb_input.py",
            "tools/linux-boot/test_m21_sdk_linux_product_workflow.py",
            "tools/linux-boot/test_pinned_candidate_receipt.py",
        }
        for event in ("pull_request", "push"):
            with self.subTest(event=event):
                self.assertEqual(expected - event_paths(source, event), set())

    def test_manifest_schema_validation_and_its_pinned_dependency_trigger_pr_and_main_push(
        self,
    ):
        source = WORKFLOW.read_text(encoding="utf-8")
        expected = {
            "tools/nagi-pkg/requirements-test.txt",
            "tools/nagi-pkg/schema_validation/validate_fixtures.py",
        }
        for event in ("pull_request", "push"):
            with self.subTest(event=event):
                self.assertTrue(expected <= event_paths(source, event))

    def test_manifest_schema_validation_runs_in_the_linux_product_workflow(self):
        source = WORKFLOW.read_text(encoding="utf-8")
        self.assertIn(
            "python3 -m pip install --disable-pip-version-check -r "
            "tools/nagi-pkg/requirements-test.txt",
            source,
        )
        self.assertIn(
            "python3 -B tools/nagi-pkg/schema_validation/validate_fixtures.py",
            source,
        )

    def test_bootstrap_fetch_inputs_trigger_pr_and_main_push(self):
        source = WORKFLOW.read_text(encoding="utf-8")
        for event in ("pull_request", "push"):
            paths = event_paths(source, event)
            for path in ("tools/nagi-bootstrap/**", "tools/nagi-cli/src/**", "third_party/sources.lock"):
                with self.subTest(event=event, path=path):
                    self.assertIn(path, paths)


class M21SdkLinuxResultTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory()))
        self.output = self.root / "result.json"
        self.result = {"scope": run_sdk_sample.SCOPE, "passed": True, "release_accepted": False}
        argv = [
            "run_sdk_sample.py", str(self.root / "bundle"), str(self.output),
            "--source", "a" * 40, "--public-key", str(self.root / "key"),
            "--receipt-tool", str(self.root / "receipt-tool"),
        ]
        self.enterContext(patch("sys.argv", argv))
        self.enterContext(patch.object(run_sdk_sample, "run", return_value=self.result))

    def test_partial_write_leaves_no_result_and_allows_a_retry(self):
        def fail_after_prefix(_result, stream, **_kwargs):
            stream.write('{"passed": true,')
            raise OSError(errno.ENOSPC, "synthetic receipt write failure")

        with patch.object(run_sdk_sample.json, "dump", side_effect=fail_after_prefix):
            with self.assertRaises(OSError) as error:
                run_sdk_sample.main()
        self.assertEqual(error.exception.errno, errno.ENOSPC)
        self.assertEqual(list(self.root.iterdir()), [])

        run_sdk_sample.main()
        self.assertEqual(json.loads(self.output.read_text(encoding="utf-8")), self.result)
        self.assertEqual(list(self.root.iterdir()), [self.output])

    def test_result_published_by_another_invocation_is_preserved(self):
        previous = b'{"passed": false}\n'
        dump = json.dump

        def publish_once(result, stream, **kwargs):
            dump(result, stream, **kwargs)
            self.output.write_bytes(previous)

        with patch.object(run_sdk_sample.json, "dump", side_effect=publish_once):
            with self.assertRaises(FileExistsError):
                run_sdk_sample.main()
        self.assertEqual(self.output.read_bytes(), previous)
        self.assertEqual(list(self.root.iterdir()), [self.output])


if __name__ == "__main__":
    unittest.main()
