import unittest

from home_search_frames import fixture_rows_visible, load_glyphs, text_pixels


CANVAS = bytes((243, 247, 247))
SURFACE = bytes((255, 255, 255))
PRIMARY = bytes((25, 37, 43))
SECONDARY = bytes((77, 94, 101))
FOCUS = bytes((0, 116, 108))

FILE = ("crosscheck.txt", "Files")
FOLDER = ("crosscheck-dir", "Files")
NOTE = ("crosscheck-note", "Notes")


class HomeSearchFramesTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.glyphs = load_glyphs()

    def frame(self, rows=(), *, status=None, query="crosscheck", locale="en", width=800,
              scroll=0, caret=True):
        origin_x, origin_y = (width - 320) // 2, 200
        pixels = bytearray(bytes((0, 0, 0)) * (width * 600))

        def fill(x, y, w, h, color):
            for i in range(y, y + h):
                offset = ((origin_y + i) * width + origin_x + x) * 3
                pixels[offset:offset + w * 3] = color * w

        def label(x, y, value, color):
            _, ink = text_pixels(self.glyphs, value)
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
        label(8, 42, status, SECONDARY)

        top = 53
        if len({category for _, category in rows}) > 1:
            label(12, 56, "全て 3" if japanese else "Everything 3", PRIMARY)
            top += 17
        for index, (title, category) in enumerate(rows[scroll:]):
            y = top + index * 26
            if index == 0:
                fill(8, y, 304, 25, FOCUS)
                fill(9, y + 1, 302, 23, SURFACE)
            label(13, y + 3, title, PRIMARY)
            detail = categories.get(category, category)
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
