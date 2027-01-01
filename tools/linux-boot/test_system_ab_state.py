import errno
import json
import os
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

    def test_promotion_keeps_the_exact_attempt_after_reopen_and_later_fallback(self):
        launched, _ = self.initial.stage(self.b).select_boot()
        attempt = launched.trial.attempt
        with SelectionState(self.directory).locked() as state:
            state.write(launched.promote(self.b, attempt))
        with SelectionState(self.directory).locked() as state:
            promoted = state.read()
            self.assertEqual(promoted.confirmed_attempt, attempt)
            replacement, _ = promoted.stage(self.a).select_boot()
            state.write(replacement)
        with SelectionState(self.directory).locked() as state:
            recovered, chosen = state.read().select_boot()
            self.assertEqual(chosen, self.b)
            self.assertEqual(recovered.confirmed_attempt, attempt)

    def test_failed_directory_sync_preserves_visible_confirmation_and_attempt(self):
        launched, _ = self.initial.stage(self.b).select_boot()
        attempt = launched.trial.attempt
        real_sync = os.fsync

        def fail_directory_sync(fd):
            if os.fstat(fd).st_ino == self.directory.stat().st_ino:
                raise OSError(errno.EIO, "confirmation directory sync failed")
            real_sync(fd)

        with SelectionState(self.directory).locked() as state:
            state.write(launched)
            with patch("system_ab_state.os.fsync", side_effect=fail_directory_sync):
                with self.assertRaisesRegex(OSError, "confirmation directory sync failed"):
                    state.write(launched.promote(self.b, attempt))
        # The rename is visible to this reader. This does not establish
        # which record survives power loss after the failed directory sync.
        with SelectionState(self.directory).locked() as state:
            observed = state.read()
            self.assertEqual(observed.confirmed, self.b)
            self.assertEqual(observed.confirmed_attempt, attempt)
            self.assertIsNone(observed.trial)

    def test_legacy_selection_and_malformed_confirmed_attempt(self):
        with SelectionState(self.directory).locked() as state:
            state.write(self.initial)
            record = json.loads(state.path.read_text(encoding="utf-8"))
            self.assertNotIn("confirmed_attempt", record)
            self.assertEqual(state.read(), self.initial)
            for malformed in (None, 12, "invalid", "a" * 32):
                with self.subTest(malformed=malformed):
                    record["confirmed_attempt"] = malformed
                    state.path.write_text(json.dumps(record), encoding="utf-8")
                    with self.assertRaisesRegex(ValueError, "invalid confirmed System attempt"):
                        state.read()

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
