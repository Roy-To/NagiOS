"""Check the release decisions documented for security dispositions."""

from __future__ import annotations

from pathlib import Path
import unittest


ROOT = Path(__file__).resolve().parents[1]
DISPOSITIONS = ROOT / "docs/0.2/SECURITY_AUTHORITY_DISPOSITIONS.md"


class SecurityAuthorityDispositionTests(unittest.TestCase):
    def test_reassignment_does_not_clear_an_open_blocker(self) -> None:
        text = DISPOSITIONS.read_text(encoding="utf-8")
        examples = {
            "OPEN with no reassignment": "BLOCK",
            "OPEN after reassignment": "BLOCK",
            "NOT A RELEASE BLOCKER after explicit owner decision": (
                "DOES NOT BLOCK THIS ITEM"
            ),
        }

        for example, decision in examples.items():
            with self.subTest(example=example):
                self.assertIn(f"| {example} | {decision} |", text)

        self.assertIn(
            "Reassignment changes only the tracking owner or gate; it never "
            "changes an OPEN disposition or the release decision.",
            " ".join(text.split()),
        )


if __name__ == "__main__":
    unittest.main()
