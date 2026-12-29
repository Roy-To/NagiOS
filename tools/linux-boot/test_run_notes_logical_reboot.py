import hashlib
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

import run_notes_logical_reboot as runner
from main_image_data import DataError


class NotesLogicalRebootTests(unittest.TestCase):
    def test_reads_only_after_each_child_exits_and_rejects_a_changed_id(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            bundle = root / "bundle"
            bundle.mkdir()
            payload = b"test image"
            (bundle / "data-template.raw").write_bytes(payload)
            expected = {
                "source": "1" * 40,
                "artifacts": {"data-template.raw": hashlib.sha256(payload).hexdigest()},
            }
            for unequal, wrong_screen, missing_note in (
                (False, False, False), (True, False, False),
                (False, True, False), (False, False, True),
            ):
                with self.subTest(unequal=unequal, wrong_screen=wrong_screen, missing_note=missing_note):
                    pin = Mock()
                    guests = [Mock(process=Mock(returncode=0)) for _ in range(2)]
                    for guest in guests:
                        guest.boot_media.return_value = ["system", "data"]
                    captured = []

                    def read(image):
                        index = len(captured)
                        self.assertEqual(image, root / "data.raw")
                        guests[index].stop.assert_called_once_with()
                        self.assertEqual(pin.verify.call_count, 2 + 3 * index)
                        captured.append(index)
                        return 7 + index if unequal else 7

                    flow = Mock(reopened={"notes": b"saved"})
                    flow.opened_app.side_effect = [b"empty", b"empty" if wrong_screen else b"saved"]
                    saved = Mock(repairs=[])
                    note = Mock(body=runner.NOTE_BODY, deleted=False)
                    saved.note.side_effect = [note, None if missing_note else note]
                    with (patch.object(runner, "input_acceptance_preflight", return_value=expected),
                          patch.object(runner, "pin_notification_data") as pin_image,
                          patch.object(runner, "Flow", return_value=flow),
                          patch.object(runner, "Guest", side_effect=guests) as boot,
                          patch.object(runner, "read_data", return_value=saved),
                          patch.object(runner, "read_logical_notes", side_effect=read)):
                        pin_image.return_value.__enter__.return_value = pin
                        if unequal or wrong_screen or missing_note:
                            with self.assertRaises(DataError):
                                runner.run(bundle, root, "1" * 40)
                        else:
                            result = runner.run(bundle, root, "1" * 40)
                            self.assertTrue(result["same_owner_and_logical_id"])
                            self.assertTrue(result["saved_note_reopened"])
                            self.assertEqual(result["source"], expected["source"])
                            self.assertEqual(result["artifacts"], expected["artifacts"])
                            self.assertEqual(result["boot_media"], {
                                "initial_boot": ["system", "data"],
                                "same_data_reboot": ["system", "data"],
                            })
                            self.assertFalse(result["release_accepted"])
                    self.assertEqual(captured, [0] if wrong_screen or missing_note else [0, 1])
                    self.assertEqual([call.args for call in boot.call_args_list],
                                     [(bundle, root, 1), (bundle, root, 2)])


if __name__ == "__main__":
    unittest.main()
