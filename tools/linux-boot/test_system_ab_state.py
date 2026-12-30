from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from system_ab_selection import Bundle, Selection
from system_ab_state import SelectionState


class SystemABStateTest(unittest.TestCase):
    def setUp(self):
        working = self.enterContext(TemporaryDirectory())
        self.directory = Path(working)
        self.a = Bundle("A", "receipt-a")
        self.b = Bundle("B", "receipt-b")
        self.initial = Selection(self.a)

    def test_unconfirmed_boot_recovers_a_after_reopen(self):
        with SelectionState(self.directory).locked() as state:
            state.write(self.initial.stage(self.b))
        with SelectionState(self.directory).locked() as state:
            trial, bundle = state.read().select_boot()
            self.assertEqual(bundle, self.b)
            state.write(trial)
        with SelectionState(self.directory).locked() as state:
            self.assertEqual(state.read(), trial)
            recovered, bundle = state.read().select_boot()
            self.assertEqual(bundle, self.a)
            state.write(recovered)
        with SelectionState(self.directory).locked() as state:
            self.assertEqual(state.read(), self.initial)

    def test_failed_replacement_preserves_previous_selection(self):
        with SelectionState(self.directory).locked() as state:
            state.write(self.initial)
            with patch("system_ab_state.os.replace", side_effect=OSError("staging interrupted")):
                with self.assertRaisesRegex(OSError, "staging interrupted"):
                    state.write(self.initial.stage(self.b))
        with SelectionState(self.directory).locked() as state:
            self.assertEqual(state.read(), self.initial)
        self.assertEqual(list(self.directory.glob(".selection-*")), [])

    def test_second_runner_cannot_enter_until_first_releases_lock(self):
        with SelectionState(self.directory).locked():
            with self.assertRaises(BlockingIOError):
                with SelectionState(self.directory).locked():
                    self.fail("second runner acquired the selection lock")
        with SelectionState(self.directory).locked() as state:
            state.write(self.initial)
            self.assertEqual(state.read(), self.initial)

    def test_corrupt_record_for_confirmed_slot_cannot_select_a_trial(self):
        with SelectionState(self.directory).locked() as state:
            state.path.write_text(
                '{"confirmed":{"slot":"A","receipt_digest":"a"},'
                '"trial":{"bundle":{"slot":"A","receipt_digest":"b"},"attempt":null}}',
                encoding="utf-8",
            )
            with self.assertRaisesRegex(ValueError, "inactive System slot"):
                state.read()


if __name__ == "__main__":
    unittest.main()
