import tempfile
import unittest
from pathlib import Path

from fixture_frame import validate_frame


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
