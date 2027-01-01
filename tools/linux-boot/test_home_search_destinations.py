import hashlib
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

from home_search_destinations import (
    files_first_page_visible, files_preview_visible, notes_document_visible, select_fixture_destination,
)
from home_search_frames import CANVAS, PRIMARY, SECONDARY, SURFACE, load_glyphs, text_pixels
from run_main_image_flow import FlowError
from task24_rfb_automatic import l9_surface_pixels


def synthetic_frame(*labels, bad_tail=b""):
    width, height = 800, 600
    pixels = bytearray(width * height * 3)
    origin = (200 * width + 240) * 3
    for x, y, text, ink, background, room in labels:
        _, mask = text_pixels(load_glyphs(), text)
        for dy in range(9):
            start = origin + ((y + dy) * width + x) * 3
            for dx in range(room):
                offset = start + dx * 3
                pixels[offset:offset + 3] = ink if (dx, dy) in mask else background
    return b"P6\n800 600\n255\n" + pixels + bad_tail



class HomeSearchDestinationsTest(unittest.TestCase):
    def test_pointer_selection_requires_the_matching_destination_before_returning(self):
        preview = synthetic_frame(
            (6, 122, "Preview", SECONDARY, CANVAS, 308),
            (6, 134, "crosscheck.txt", SECONDARY, CANVAS, 308),
            (6, 146, "Home file preview fixture", SECONDARY, CANVAS, 308),
        )
        page = synthetic_frame(
            (5, 2, "Home - crosscheck-dir", SECONDARY, CANVAS, 310),
            (94, 44, "F: page1.txt", PRIMARY, SURFACE, 118),
        )
        note = synthetic_frame(
            (12, 12, "Minagi Notes", PRIMARY, CANVAS, 296),
            (28, 88, "crosscheck-note", PRIMARY, SURFACE, 264),
            (28, 120, "Home Notes witness body", PRIMARY, SURFACE, 264),
        )
        before = Path("before.ppm")
        for role, title, correct, wrong in (
            ("file_preview", "crosscheck.txt", preview, page),
            ("folder_first_page", "crosscheck-dir", page, note),
            ("note", "crosscheck-note", note, preview),
        ):
            with self.subTest(role=role):
                guest = Mock()
                guest.lines.return_value = []
                guest.process.poll.return_value = None
                with (
                    tempfile.TemporaryDirectory() as directory,
                    patch("home_search_destinations.click_fixture_row", return_value="a" * 64) as click,
                ):
                    root = Path(directory)
                    guest.run = root / "private"
                    guest.run.mkdir()
                    output = root / "evidence"
                    output.mkdir()
                    after = output / "after.ppm"

                    def settle(path, *, expected_frame):
                        self.assertEqual(path.suffix, ".ppm")
                        self.assertTrue(path.is_relative_to(guest.run))
                        click.assert_called_once_with(guest, before, "en", 2, 1, title)
                        self.assertFalse(expected_frame(wrong))
                        self.assertTrue(expected_frame(correct))
                        path.write_bytes(correct)
                        return correct

                    guest.settle.side_effect = settle
                    self.assertEqual(
                        select_fixture_destination(guest, before, after, "en", role),
                        ("a" * 64, hashlib.sha256(correct).hexdigest()),
                    )

                    self.assertEqual(after.read_bytes(), correct)
                    after.unlink()

                    def fail_to_settle(path, *, expected_frame):
                        self.assertFalse(expected_frame(wrong))
                        path.write_bytes(wrong)
                        raise FlowError("wrong destination")

                    guest.settle.side_effect = fail_to_settle
                    with self.assertRaisesRegex(FlowError, "wrong destination"):
                        select_fixture_destination(guest, before, after, "en", role)
                    self.assertEqual(list(output.iterdir()), [])
                    self.assertEqual(list(guest.run.iterdir()), [])

                    click.reset_mock()
                    with self.assertRaisesRegex(FlowError, "separate"):
                        select_fixture_destination(guest, before, before, "en", role)
                    click.assert_not_called()

    def test_destination_does_not_accept_a_frame_from_an_unhealthy_guest(self):
        note = synthetic_frame(
            (12, 12, "Minagi Notes", PRIMARY, CANVAS, 296),
            (28, 88, "crosscheck-note", PRIMARY, SURFACE, 264),
            (28, 120, "Home Notes witness body", PRIMARY, SURFACE, 264),
        )
        for fault, error in (("oom", "guest reported an OOM"), ("exit", "guest exited")):
            with self.subTest(fault=fault):
                guest = Mock()
                guest.lines.return_value = []
                guest.process.poll.return_value = None

                def settle(path, *, expected_frame):
                    self.assertTrue(expected_frame(note))
                    path.write_bytes(note)
                    if fault == "oom":
                        guest.lines.return_value = ["oom-kill: synthetic"]
                    else:
                        guest.process.poll.return_value = 0
                    return note

                guest.settle.side_effect = settle
                with (
                    patch("home_search_destinations.click_fixture_row", return_value="a" * 64),
                    tempfile.TemporaryDirectory() as directory,
                ):
                    root = Path(directory)
                    guest.run = root / "private"
                    guest.run.mkdir()
                    output = root / "evidence"
                    output.mkdir()
                    after = output / "after.ppm"
                    with self.assertRaisesRegex(FlowError, error):
                        select_fixture_destination(guest, Path("before.ppm"), after, "en", "note")
                    self.assertEqual(list(output.iterdir()), [])
                    self.assertEqual(list(guest.run.iterdir()), [])

    def test_destination_masks_match_the_real_files_renderer(self):
        # Masks captured from OwnerView's actual Home item render at 320x200,
        # using synthetic owner responses on arm64 macOS.
        localized = {
            "en": ("Preview", "Home", (
                "695e74cc92e4766ca32d7857726d266a299a592649ffee73116b3c0dbf7eeeb1",
                "814866e01af7a931063edc90a024ee9aae465df6ccc71039ac8ca9076d22b047",
            )),
            "ja": ("プレビュー", "ホーム", (
                "088cd5286e5c83a7f1bb5d392d55a3dfa5cb525ff56369a3bc78288b6ab10753",
                "116560e87dffa9ff2ef901dd8bef9b4bc0f479e8a73b65e8ba69ad3ef750abec",
            )),
        }
        for locale, (caption, home, (caption_digest, breadcrumb_digest)) in localized.items():
            cases = (
                (6, 122, caption, SECONDARY, CANVAS, 128, caption_digest),
                (5, 2, home + " - crosscheck-dir", SECONDARY, CANVAS, 200, breadcrumb_digest),
                (6, 134, "crosscheck.txt", SECONDARY, CANVAS, 140,
                 "508ca0d6b0feb74932bad449148780fa86b3d9b5b195a53395eed74353001436"),
                (6, 146, "Home file preview fixture", SECONDARY, CANVAS, 196,
                 "7bbf80625c4956add52c558d9bb37406cab3e4ed21f04547bd3355f31c6545c8"),
                (94, 44, "F: page1.txt", PRIMARY, SURFACE, 118,
                 "5bb59ed41eb78e686e7112c1891d77121955a86442ec3ae612f52fdf52cab305"),
            )
            for x, y, label, ink, bg, width, expected in cases:
                with self.subTest(locale=locale, label=label):
                    pixel = l9_surface_pixels(synthetic_frame((x, y, label, ink, bg, width)))
                    mask = bytes(pixel(x + dx, y + dy) == ink
                                 for dy in range(9) for dx in range(width))
                    self.assertEqual(hashlib.sha256(mask).hexdigest(), expected)

    def test_preview_requires_caption_exact_file_name_and_body(self):
        for locale, caption in (("en", "Preview"), ("ja", "プレビュー")):
            with self.subTest(locale=locale):
                labels = ((6, 122, caption, SECONDARY, CANVAS, 308),
                          (6, 134, "crosscheck.txt", SECONDARY, CANVAS, 308),
                          (6, 146, "Home file preview fixture", SECONDARY, CANVAS, 308))
                self.assertTrue(files_preview_visible(synthetic_frame(*labels), locale))
                for index, wrong in enumerate(("Other", "crosscheck.txt.bak",
                                               "Home file preview fixture stale")):
                    repeat = list(labels)
                    x, y, _, ink, bg, room = repeat[index]
                    repeat[index] = (x, y, wrong, ink, bg, room)
                    self.assertFalse(files_preview_visible(synthetic_frame(*repeat), locale))
                self.assertFalse(files_preview_visible(synthetic_frame(*labels, bad_tail=b"x"), locale))

    def test_notes_requires_the_same_saved_title_and_entire_visible_body(self):
        headings = {
            "en": ("Minagi Notes", "1fdc477c88431d1a0c06509ac92ee0905d9c83102a437f4349492d9e3a9e3d7b"),
            "ja": ("Minagi メモ", "0aa5eb70f89a0d6e1529ed2b8b8635356e991be762de62eb41b7c157cde9fe18"),
        }
        for locale, (caption, heading_digest) in headings.items():
            with self.subTest(locale=locale):
                heading = (12, 12, caption, PRIMARY, CANVAS, 296)
                title = (28, 88, "crosscheck-note", PRIMARY, SURFACE, 264)
                body = (28, 120, "Home Notes witness body", PRIMARY, SURFACE, 264)
                frame = synthetic_frame(heading, title, body)
                self.assertTrue(notes_document_visible(frame, locale))
                pixel = l9_surface_pixels(frame)
                # Expected masks were measured in the product Notes opening_note render.
                for label, expected in (
                    (heading, heading_digest),
                    (title, "c120bc9ce87b29400d587ea5e82f4038a1949608db0b6ddd2a0be76195667dd3"),
                    (body, "c58203b6c7f73876e0083aac699c010c4ca3d4e5bd83c814d610bc0c7bbfb4b1"),
                ):
                    x, y, _, _, _, width = label
                    mask = bytes(pixel(x + dx, y + dy) == PRIMARY
                                 for dy in range(9) for dx in range(width))
                    self.assertEqual(hashlib.sha256(mask).hexdigest(), expected)
                self.assertFalse(notes_document_visible(synthetic_frame(heading, title), locale))
                other_title = (28, 88, "some-other-note", PRIMARY, SURFACE, 264)
                self.assertFalse(notes_document_visible(synthetic_frame(heading, other_title, body), locale))
                stale = (28, 120, "Home Notes witness body stale", PRIMARY, SURFACE, 264)
                self.assertFalse(notes_document_visible(synthetic_frame(heading, title, stale), locale))
                extra = (28, 134, "Another paragraph", PRIMARY, SURFACE, 264)
                self.assertFalse(notes_document_visible(synthetic_frame(heading, title, body, extra), locale))

    def test_folder_requires_exact_breadcrumb_and_first_resource(self):
        for locale, home in (("en", "Home"), ("ja", "ホーム")):
            with self.subTest(locale=locale):
                breadcrumb = (5, 2, home + " - crosscheck-dir", SECONDARY, CANVAS, 310)
                child = (94, 44, "F: page1.txt", PRIMARY, SURFACE, 118)
                self.assertTrue(files_first_page_visible(synthetic_frame(breadcrumb, child), locale))
                other = (5, 2, home + " - other", SECONDARY, CANVAS, 310)
                self.assertFalse(files_first_page_visible(synthetic_frame(other, child), locale))
                for x, y, name in ((94, 44, "D: page1.txt"), (94, 44, "F: page1.txt.old"),
                                   (94, 62, "F: page1.txt")):
                    wrong = (x, y, name, PRIMARY, SURFACE, 118)
                    self.assertFalse(files_first_page_visible(synthetic_frame(breadcrumb, wrong), locale))


if __name__ == "__main__":
    unittest.main()
