import hashlib
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock

from home_search_frames import (
    capture_profile_search, capture_search_state, click_fixture_row, fixture_row_targets,
    fixture_rows_visible,
    isolation_search_visible, load_glyphs, text_pixels,
)
from run_main_image_flow import FlowError
from task24_rfb_automatic import l9_surface_pixels


CANVAS = bytes((243, 247, 247))
SURFACE = bytes((255, 255, 255))
PRIMARY = bytes((25, 37, 43))
SECONDARY = bytes((77, 94, 101))
FOCUS = bytes((0, 116, 108))
DANGER = bytes((174, 48, 58))

FILE = ("crosscheck.txt", "Files")
FOLDER = ("crosscheck-dir", "Files")
NOTE = ("crosscheck-note", "Notes")


class HomeSearchFramesTest(unittest.TestCase):
    @staticmethod
    def frame(rows=(), *, status=None, query="crosscheck", locale="en", width=800,
              scroll=0, caret=True, unavailable=()):
        origin_x, origin_y = (width - 320) // 2, 200
        pixels = bytearray(bytes((0, 0, 0)) * (width * 600))

        def fill(x, y, w, h, color):
            for i in range(y, y + h):
                offset = ((origin_y + i) * width + origin_x + x) * 3
                pixels[offset:offset + w * 3] = color * w

        def label(x, y, value, color):
            _, ink = text_pixels(load_glyphs(), value)
            for dx, dy in ink:
                fill(x + dx, y + dy, 1, 1, color)

        japanese = locale == "ja"
        categories = {"Files": "ファイル", "Notes": "メモ"} if japanese else {}
        fill(0, 0, 320, 200, CANVAS)
        label(8, 7, "検索" if japanese else "Search", PRIMARY)
        fill(8, 20, 304, 18, FOCUS)
        fill(9, 21, 302, 16, SURFACE)
        label(13, 25, query, PRIMARY)
        if caret:
            fill(13 + len(query) * 7, 24, 1, 10, PRIMARY)
        if status is None:
            if rows:
                status = f"{len(rows)} " + ("件" if japanese else "results")
            else:
                status = "一致する結果はありません。" if japanese else "No matching results."
        if unavailable:
            status += " (未完了)" if japanese else " (incomplete)"
        label(8, 42, status, SECONDARY)

        top = 53
        if len({category for _, category in rows}) > 1:
            label(12, 56, "全て 3" if japanese else "Everything 3", PRIMARY)
            top += 17
        for category in unavailable:
            provider = categories.get(category, category)
            issue = "結果を読み込めませんでした。" if japanese else "Could not get results."
            label(8, top, f"{provider}: {issue}", DANGER)
            top += 11
        for index, (title, category) in enumerate(rows[scroll:]):
            y = top + index * 26
            if index == 0:
                fill(8, y, 304, 25, FOCUS)
                fill(9, y + 1, 302, 23, SURFACE)
            label(13, y + 3, title, PRIMARY)
            detail = categories.get(category, category)
            if title == "crosscheck.txt":
                detail += "  fixture location"
            label(13, y + 14, detail, SECONDARY)
        label(8, 186, "Esc", SECONDARY)
        return f"P6\n{width} 600\n255\n".encode() + pixels

    def test_counts_and_fixed_rows_in_both_locales_without_requiring_result_order(self):
        for locale in ("en", "ja"):
            for rows, counts in (
                ((), (0, 0)), ((NOTE,), (0, 1)),
                ((FOLDER, FILE), (2, 0)), ((NOTE, FILE, FOLDER), (2, 1)),
                ((FOLDER, NOTE, FILE), (2, 1)),
            ):
                with self.subTest(locale=locale, rows=rows):
                    self.assertTrue(fixture_rows_visible(self.frame(rows, locale=locale),
                                                        locale, *counts))

    def test_capture_records_only_a_matching_stable_state(self):
        for locale in ("en", "ja"):
            with self.subTest(locale=locale):
                guest = Mock()
                directory = Path("private-search-states")
                expected = self.frame(locale=locale, unavailable=("Files", "Notes"))
                pending = self.frame(locale=locale)
                stale = self.frame((NOTE,), locale=locale, unavailable=("Files",))

                def settle(path, *, accept_unchanged, expected_frame):
                    self.assertEqual(path, directory / "after_relogin.ppm")
                    self.assertTrue(accept_unchanged)
                    self.assertFalse(expected_frame(pending))
                    self.assertFalse(expected_frame(stale))
                    self.assertTrue(expected_frame(expected))
                    return expected

                guest.settle.side_effect = settle
                self.assertEqual(capture_search_state(guest, directory, locale, "after_relogin"),
                                 hashlib.sha256(expected).hexdigest())
                guest.settle.side_effect = FlowError("screen did not settle")
                with self.assertRaisesRegex(FlowError, "did not settle"):
                    capture_search_state(guest, directory, locale, "after_relogin")
                guest.settle.reset_mock()
                with self.assertRaisesRegex(FlowError, "unknown Home Search"):
                    capture_search_state(guest, directory, locale, "other")
                guest.settle.assert_not_called()

    def test_isolation_search_requires_own_positive_and_exact_other_profile_query(self):
        for locale in ("en", "ja"):
            with self.subTest(locale=locale):
                profile_a = self.frame((FILE, FOLDER, NOTE), locale=locale)
                profile_b = self.frame((("secondproof-note", "Notes"),), query="secondproof", locale=locale)
                blank_a = self.frame(locale=locale)
                blank_b = self.frame(query="secondproof", locale=locale)
                self.assertTrue(isolation_search_visible(profile_a, locale, "a", "a"))
                self.assertTrue(isolation_search_visible(profile_b, locale, "b", "b"))
                self.assertTrue(isolation_search_visible(blank_a, locale, "b", "a"))
                self.assertTrue(isolation_search_visible(blank_b, locale, "a", "b"))
                self.assertFalse(isolation_search_visible(profile_a, locale, "b", "a"))
                self.assertFalse(isolation_search_visible(profile_b, locale, "a", "b"))
                self.assertFalse(isolation_search_visible(blank_a, locale, "a", "b"))
                self.assertFalse(isolation_search_visible(blank_b, locale, "b", "b"))
                self.assertFalse(isolation_search_visible(self.frame(
                    query="secondproof", locale=locale, unavailable=("Notes",)), locale, "a", "b"))
                other_title = self.frame((NOTE,), query="secondproof", locale=locale)
                self.assertFalse(isolation_search_visible(other_title, locale, "b", "b"))

    def test_profile_capture_rejects_a_leaked_result_and_the_wrong_empty_query(self):
        directory = Path("private-profile-searches")
        guest = Mock()
        leaked = self.frame((("secondproof-note", "Notes"),), query="secondproof")
        wrong_query = self.frame()
        expected = self.frame(query="secondproof")

        def settle(path, *, accept_unchanged, expected_frame):
            self.assertEqual(path, directory / "a_sees_b.ppm")
            self.assertTrue(accept_unchanged)
            self.assertFalse(expected_frame(leaked))
            self.assertFalse(expected_frame(wrong_query))
            self.assertTrue(expected_frame(expected))
            return expected

        guest.settle.side_effect = settle
        self.assertEqual(capture_profile_search(guest, directory, "en", "a_sees_b"),
                         hashlib.sha256(expected).hexdigest())
        guest.settle.reset_mock()
        with self.assertRaisesRegex(FlowError, "unknown Home Search profile search"):
            capture_profile_search(guest, directory, "en", "../other")
        guest.settle.assert_not_called()

    def test_pointer_targets_follow_validated_titles_and_issue_line_height(self):
        for locale in ("en", "ja"):
            with self.subTest(locale=locale):
                frame = self.frame((FOLDER, NOTE, FILE), locale=locale)
                self.assertEqual(fixture_row_targets(frame, locale, 2, 1), {
                    FOLDER[0]: (160, 82), NOTE[0]: (160, 108), FILE[0]: (160, 134),
                })
                frame = self.frame((FILE, FOLDER), locale=locale, unavailable=("Notes",))
                self.assertEqual(fixture_row_targets(frame, locale, 2, 0, unavailable=("notes",)),
                                 {FILE[0]: (160, 76), FOLDER[0]: (160, 102)})
                self.assertEqual(fixture_row_targets(self.frame(locale=locale), locale, 0, 0),
                                 {})
                frame = self.frame((FOLDER, NOTE, NOTE), locale=locale)
                self.assertIsNone(fixture_row_targets(frame, locale, 2, 1))

    def test_pointer_click_requires_the_same_rows_after_movement(self):
        for locale in ("en", "ja"):
            for after, accepted in (
                ((FOLDER, NOTE, FILE), True),
                ((FOLDER, FILE, NOTE), False),
                ((FOLDER, NOTE), False),
            ):
                with self.subTest(locale=locale, after=after), tempfile.TemporaryDirectory() as directory:
                    initial = self.frame((FOLDER, NOTE, FILE), locale=locale)
                    settled = self.frame(after, locale=locale)
                    settled = settled[:-1] + bytes([settled[-1] ^ 1])
                    guest = Mock()
                    guest.lines.return_value = []
                    guest.process.poll.return_value = None
                    guest.ppm_frame.return_value = initial
                    guest.run = Path(directory) / "private"
                    guest.run.mkdir()
                    capture = Path(directory) / "private-search-selection.ppm"

                    def settle(path, *, accept_unchanged, expected_frame):
                        self.assertEqual(path.suffix, ".ppm")
                        self.assertTrue(accept_unchanged)
                        guest.move_pointer.assert_called_once_with(160, 108)
                        guest.click_pointer.assert_not_called()
                        if not expected_frame(settled):
                            raise FlowError("screen did not settle")
                        path.write_bytes(settled)
                        return settled

                    guest.settle.side_effect = settle
                    if accepted:
                        digest = click_fixture_row(guest, capture, locale, 2, 1, NOTE[0])
                        self.assertEqual(digest, hashlib.sha256(settled).hexdigest())
                        guest.click_pointer.assert_called_once_with()
                    else:
                        with self.assertRaisesRegex(FlowError, "screen did not settle"):
                            click_fixture_row(guest, capture, locale, 2, 1, NOTE[0])
                        guest.click_pointer.assert_not_called()

    def test_pointer_selection_stops_if_guest_fails_during_either_capture(self):
        frame = self.frame((FOLDER, NOTE, FILE))
        for capture in ("initial", "settled"):
            for fault, error in (("oom", "guest reported an OOM"), ("exit", "guest exited before input")):
                with self.subTest(capture=capture, fault=fault), tempfile.TemporaryDirectory() as directory:
                    guest = Mock()
                    guest.run = Path(directory)
                    guest.lines.return_value = []
                    guest.process.poll.return_value = None

                    def deliver(name):
                        if name == capture:
                            if fault == "oom":
                                guest.lines.return_value = ["oom-kill: synthetic"]
                            else:
                                guest.process.poll.return_value = 0
                        return frame

                    guest.ppm_frame.side_effect = lambda: deliver("initial")
                    guest.settle.side_effect = lambda *_args, **_kwargs: deliver("settled")
                    with self.assertRaisesRegex(FlowError, error):
                        click_fixture_row(guest, Path("selection.ppm"), "en", 2, 1, NOTE[0])
                    self.assertEqual(guest.move_pointer.call_count, int(capture == "settled"))
                    self.assertEqual(guest.settle.call_count, int(capture == "settled"))
                    guest.click_pointer.assert_not_called()

    def test_selection_capture_is_published_only_after_click_succeeds(self):
        frame = self.frame((FOLDER, NOTE, FILE))
        for failure in (None, "screen did not settle", "pointer delivery failed"):
            with self.subTest(failure=failure), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                output = root / "evidence"
                output.mkdir()
                capture = output / "selection.ppm"
                guest = Mock()
                guest.run = root / "private"
                guest.run.mkdir()
                guest.lines.return_value = []
                guest.process.poll.return_value = None
                guest.ppm_frame.return_value = frame

                def settle(path, *, accept_unchanged, expected_frame):
                    self.assertTrue(expected_frame(frame))
                    self.assertTrue(path.is_relative_to(guest.run))
                    path.write_bytes(frame)
                    if failure == "screen did not settle":
                        raise FlowError(failure)
                    return frame

                guest.settle.side_effect = settle
                if failure == "pointer delivery failed":
                    guest.click_pointer.side_effect = FlowError(failure)

                if failure:
                    with self.assertRaisesRegex(FlowError, failure):
                        click_fixture_row(guest, capture, "en", 2, 1, NOTE[0])
                    self.assertEqual(list(capture.parent.iterdir()), [])
                else:
                    digest = click_fixture_row(guest, capture, "en", 2, 1, NOTE[0])
                    self.assertEqual(capture.read_bytes(), frame)
                    self.assertEqual(digest, hashlib.sha256(frame).hexdigest())
                self.assertEqual(list(guest.run.iterdir()), [])

    def test_pointer_does_not_move_for_an_absent_title(self):
        guest = Mock()
        guest.ppm_frame.return_value = self.frame((FOLDER, FILE))
        with self.assertRaisesRegex(FlowError, "expected visible Home Search row"):
            click_fixture_row(guest, Path("private-selection.ppm"), "en", 2, 0, NOTE[0])
        guest.move_pointer.assert_not_called()
        guest.click_pointer.assert_not_called()

    def test_caption_masks_match_the_rust_home_renderer(self):
        # Light-theme 320x200 surface::draw output at 299cd3cf. These values
        # come from actual Rust pixels, independent of the Python glyph reader.
        expected = {
            "en": (
                "c473fca9caf91ad38933819e27bebfbfda58bc07601041076d802b713a1fb2c9",
                "5473b05dbfd6f2ed7664fc763bea73929948defecee3772f36c50c24de8dcf3a",
            ),
            "ja": (
                "20759b2c09cd5903e40dedc65fcfb7564c105ced0dff3b7f9af7da2cf6408a31",
                "42a8caf6bec58807f5a718c959fbeb8fc24aad0e2c8974e3918bbbaac1fb498f",
            ),
        }
        query_digest = "1c50057a0836bd0c780357bc9eb970ee42eae6fe3be0f9c77bf57177aea4a341"
        for locale, digests in expected.items():
            pixel = l9_surface_pixels(self.frame((FILE, FOLDER, NOTE), locale=locale))
            crops = ((13, 25, 70, PRIMARY), (8, 42, 256, SECONDARY),
                     (13, 84, 250, SECONDARY))
            for (x, y, width, ink), digest in zip(crops, (query_digest, *digests), strict=True):
                with self.subTest(locale=locale, x=x, y=y):
                    mask = bytes(pixel(x + dx, y + dy) == ink
                                 for dy in range(9) for dx in range(width))
                    self.assertEqual(hashlib.sha256(mask).hexdigest(), digest)

    def test_requires_exact_unavailable_sources_and_rejects_missed_issues(self):
        for locale in ("en", "ja"):
            cases = (
                ((), (0, 0), ("Notes", "Files"), ("files", "notes")),
                ((NOTE,), (0, 1), ("Files",), ("files",)),
                ((FOLDER, FILE), (2, 0), ("Notes",), ("notes",)),
            )
            for rows, counts, displayed, expected in cases:
                with self.subTest(locale=locale, expected=expected):
                    frame = self.frame(rows, locale=locale, unavailable=displayed)
                    self.assertTrue(fixture_rows_visible(frame, locale, *counts,
                                                        unavailable=expected))
                    self.assertFalse(fixture_rows_visible(frame, locale, *counts))
                    self.assertFalse(fixture_rows_visible(
                        self.frame(rows, locale=locale), locale, *counts,
                        unavailable=expected))
        wrong_issue = self.frame((NOTE,), unavailable=("Notes",))
        self.assertFalse(fixture_rows_visible(wrong_issue, "en", 0, 1, unavailable=("files",)))

    def test_rejects_loading_wrong_query_filtered_and_incomplete_answers(self):
        for frame in (
            self.frame(status="Searching…"),
            self.frame(query="crosscheckx"),
            self.frame(status="No matching results. (incomplete)"),
        ):
            self.assertFalse(fixture_rows_visible(frame, "en", 0, 0))
        self.assertFalse(fixture_rows_visible(
            self.frame((NOTE,), status="Notes: 1 results"), "en", 0, 1))

    def test_rejects_missing_duplicate_relabelled_or_unexpected_rows(self):
        for frame in (
            self.frame((FOLDER, FILE, NOTE), scroll=1),
            self.frame((FOLDER, FOLDER, NOTE)),
            self.frame((FOLDER, ("crosscheck.txt", "Notes"), NOTE)),
            self.frame((FOLDER, ("crosscheck.txt.tmp", "Files"), NOTE)),
            self.frame((FOLDER, FILE, ("some-other-note", "Notes"))),
        ):
            self.assertFalse(fixture_rows_visible(frame, "en", 2, 1))
        for rows in ((NOTE,), (("unexpected row", "Notes"),)):
            self.assertFalse(fixture_rows_visible(
                self.frame(rows, status="No matching results."), "en", 0, 0))
        self.assertFalse(fixture_rows_visible(
            self.frame((FOLDER, FILE), status="1 results"), "en", 0, 1))

    def test_rejects_bad_geometry_wrong_locale_and_an_unspecified_fixture(self):
        frame = self.frame((NOTE,))
        self.assertFalse(fixture_rows_visible(frame[:-1], "en", 0, 1))
        self.assertFalse(fixture_rows_visible(frame, "ja", 0, 1))
        self.assertFalse(fixture_rows_visible(frame, "en", 1, 1))
        self.assertFalse(fixture_rows_visible(self.frame((NOTE,), caret=False), "en", 0, 1))


if __name__ == "__main__":
    unittest.main()
