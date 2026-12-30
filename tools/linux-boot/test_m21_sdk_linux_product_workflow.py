from pathlib import Path
import re
import unittest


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

    def test_boot_dependencies_trigger_pr_and_main_push(self):
        source = WORKFLOW.read_text(encoding="utf-8")
        expected = {
            "tools/linux-boot/boot_acceptance.py",
            "tools/linux-boot/build_dev_service_cpio.py",
            "tools/linux-boot/main_image_data.py",
            "tools/linux-boot/prepare.py",
            "tools/linux-boot/release_system_image.py",
            "tools/linux-boot/run_qemu_child.py",
            "tools/linux-boot/task24_recovery_serials.py",
            "tools/linux-boot/task24_release_gate.py",
            "tools/linux-boot/task24_rfb_automatic.py",
            "tools/linux-boot/task24_rfb_input.py",
            "tools/linux-boot/test_pinned_candidate_receipt.py",
        }
        for event in ("pull_request", "push"):
            with self.subTest(event=event):
                self.assertEqual(expected - event_paths(source, event), set())


    def test_bootstrap_fetch_inputs_trigger_pr_and_main_push(self):
        source = WORKFLOW.read_text(encoding="utf-8")
        for event in ("pull_request", "push"):
            paths = event_paths(source, event)
            for path in ("tools/nagi-bootstrap/**", "tools/nagi-cli/src/**", "third_party/sources.lock"):
                with self.subTest(event=event, path=path):
                    self.assertIn(path, paths)


if __name__ == "__main__":
    unittest.main()
