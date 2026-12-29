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


if __name__ == "__main__":
    unittest.main()
