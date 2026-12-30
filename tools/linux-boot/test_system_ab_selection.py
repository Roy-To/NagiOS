import unittest
from uuid import uuid4

from system_ab_selection import Bundle, Selection


class SystemABSelectionTest(unittest.TestCase):
    def setUp(self):
        self.a = Bundle("A", "receipt-a")
        self.b = Bundle("B", "receipt-b")
        self.initial = Selection(self.a)

    def test_interrupted_trial_returns_to_confirmed_until_explicit_restage(self):
        staged = self.initial.stage(self.b)
        launched, boot = staged.select_boot()
        self.assertEqual(boot, self.b)
        self.assertEqual(launched.confirmed, self.a)
        self.assertIsNotNone(launched.trial.attempt)

        recovered, boot = launched.select_boot()
        self.assertEqual(boot, self.a)
        self.assertEqual(recovered, self.initial)
        self.assertEqual(recovered.select_boot(), (self.initial, self.a))

        retried, boot = recovered.stage(self.b).select_boot()
        self.assertEqual(boot, self.b)
        self.assertNotEqual(retried.trial.attempt, launched.trial.attempt)
        with self.assertRaisesRegex(ValueError, "active trial boot"):
            retried.promote(self.b, launched.trial.attempt)
        self.assertEqual(
            retried.promote(self.b, retried.trial.attempt),
            Selection(self.b, confirmed_attempt=retried.trial.attempt),
        )

    def test_promotion_requires_matching_bundle_and_started_attempt(self):
        staged = self.initial.stage(self.b)
        with self.assertRaisesRegex(ValueError, "active trial boot"):
            staged.promote(self.b, uuid4())

        launched, _ = staged.select_boot()
        attempt = launched.trial.attempt
        with self.assertRaisesRegex(ValueError, "active trial boot"):
            launched.promote(Bundle("B", "other-receipt"), attempt)
        with self.assertRaisesRegex(ValueError, "active trial boot"):
            launched.promote(Bundle("A", self.b.receipt_digest), attempt)
        promoted = launched.promote(self.b, attempt)
        self.assertEqual(promoted.select_boot(), (promoted, self.b))
        next_trial, boot = promoted.stage(self.a).select_boot()
        self.assertEqual(boot, self.a)
        self.assertEqual(next_trial.confirmed, self.b)

    def test_staging_requires_an_inactive_slot_and_no_existing_trial(self):
        for invalid in (self.a, Bundle("other", "receipt-other")):
            with self.subTest(invalid=invalid):
                with self.assertRaisesRegex(ValueError, "inactive System slot"):
                    self.initial.stage(invalid)
        with self.assertRaisesRegex(ValueError, "existing trial"):
            self.initial.stage(self.b).stage(self.b)


if __name__ == "__main__":
    unittest.main()
