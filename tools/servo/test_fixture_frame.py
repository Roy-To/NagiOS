import tempfile
import unittest
from pathlib import Path

from fixture_frame import validate_frame, validate_preview


class FixtureFrameTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.frame = Path(directory.name) / "fixture.pam"
        self.header = b"P7\nWIDTH 64\nHEIGHT 32\nDEPTH 4\nMAXVAL 255\nTUPLTYPE RGB_ALPHA\nENDHDR\n"
        red = bytes((255, 0, 0, 255))
        green = bytes((0, 128, 0, 255))
        self.pixels = (red * 32 + green * 32) * 32

    def test_accepts_expected_rgba_frame(self):
        self.frame.write_bytes(self.header + self.pixels)
        validate_frame(self.frame)

    def test_rejects_wrong_dimensions(self):
        self.frame.write_bytes(self.header.replace(b"WIDTH 64", b"WIDTH 63") + self.pixels)
        with self.assertRaisesRegex(ValueError, "header"):
            validate_frame(self.frame)

    def test_rejects_truncated_and_trailing_bytes(self):
        for pixels in (self.pixels[:-1], self.pixels + b"\0"):
            with self.subTest(length=len(pixels)):
                self.frame.write_bytes(self.header + pixels)
                with self.assertRaisesRegex(ValueError, "frame bytes"):
                    validate_frame(self.frame)

    def test_rejects_wrong_fixture_pixel(self):
        self.frame.write_bytes(self.header + bytes(len(self.pixels)))
        with self.assertRaisesRegex(ValueError, "fixture pixel"):
            validate_frame(self.frame)

    def test_compares_every_page_row_below_albert_chrome(self):
        preview = self.frame.with_suffix(".ppm")
        header = b"P6\n320 200\n255\n"
        source_row = bytes((255, 0, 0)) * 32 + bytes((0, 128, 0)) * 32
        background_row = bytes((255, 255, 255)) * 320
        page_row = source_row + bytes((255, 255, 255)) * (320 - 64)
        frame = bytearray(background_row * 62 + page_row * 32 + background_row * 106)
        preview.write_bytes(header + frame)
        validate_preview(preview, self.pixels)

        frame[(62 + 31) * 320 * 3 + (64 - 1) * 3] = 1
        preview.write_bytes(header + frame)
        with self.assertRaisesRegex(ValueError, "row 31"):
            validate_preview(preview, self.pixels)

    def test_rejects_truncated_albert_preview(self):
        preview = self.frame.with_suffix(".ppm")
        preview.write_bytes(b"P6\n320 200\n255\n" + bytes(320 * 200 * 3 - 1))
        with self.assertRaisesRegex(ValueError, "preview bytes"):
            validate_preview(preview, self.pixels)
