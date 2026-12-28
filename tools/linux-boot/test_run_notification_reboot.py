import unittest

from main_image_data import DataError
from run_notification_reboot import MARKER, witness


class GuestWitnessTests(unittest.TestCase):
    def test_one_exact_witness_is_required_for_each_phase(self):
        digest = "a" * 64
        first = f"{MARKER} phase=marked-read id_sha256={digest}"
        second = f"{MARKER} phase=reopened-dismissed id_sha256={digest}"
        self.assertEqual(witness(["boot log", first], "marked-read"), digest)
        self.assertEqual(witness([second], "reopened-dismissed"), digest)

        for lines in ([], [second], [first, first], [first + " additional=value"],
                      [first[:-1]], [first[:-1] + "A"]):
            with self.subTest(lines=lines), self.assertRaises(DataError):
                witness(lines, "marked-read")
