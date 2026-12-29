"""Host-only checks for the dedicated Terminal guest runner."""

import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import run_terminal_input as subject


def frame(rows):
    font = subject.files_ascii_glyphs()
    pixels = bytearray(subject.PAPER * (320 * 200))
    for top, color, text in rows:
        for index, char in enumerate(text):
            for row, bits in enumerate(font[char]):
                for column in range(7):
                    if bits & (1 << (6 - column)):
                        base = ((top + row) * 320 + 4 + index * 7 + column) * 3
                        pixels[base:base + 3] = color
    return b"P6\n320 200\n255\n" + pixels


class TerminalInputTests(unittest.TestCase):
    def test_witness_must_be_a_terminal_output_row(self):
        font = subject.files_ascii_glyphs()
        witness = "  terminal-witness/"
        self.assertTrue(subject.terminal_row(frame([(16, subject.INK, witness)]), font, witness))
        self.assertFalse(subject.terminal_row(
            frame([(16, bytes((154, 164, 178)), witness)]), font, witness,
        ))
        self.assertFalse(subject.terminal_row(
            frame([(16, subject.INK, "  terminal-witness")]), font, witness,
        ))
        self.assertFalse(subject.terminal_row(b"invalid ppm", font, witness))

    def test_terminal_disappearance_does_not_prove_desktop_return(self):
        font = subject.files_ascii_glyphs()
        desktop = frame([(6, subject.INK, "Nagi OS")])
        identity = subject.desktop_header(desktop)
        self.assertIsNotNone(identity)
        self.assertTrue(subject.desktop_returned(desktop, identity, font))
        self.assertFalse(subject.desktop_returned(frame([]), identity, font))
        self.assertFalse(subject.desktop_returned(b"invalid image", identity, font))
        both = frame([(6, subject.INK, "Nagi OS"), (16, subject.INK, "nsh>")])
        self.assertFalse(subject.desktop_returned(both, identity, font))

    def test_listing_after_a_workspace_error_cannot_be_credited(self):
        font = subject.files_ascii_glyphs()
        output = "  terminal-witness/"
        self.assertTrue(subject.durable_item_visible(frame([(16, subject.INK, output)]), font))
        self.assertFalse(subject.durable_item_visible(
            frame([(4, bytes((255, 138, 128)), "! error"), (16, subject.INK, output)]), font,
        ))

    def test_missing_package_is_rejected_before_any_boot(self):
        with tempfile.TemporaryDirectory() as work:
            bundle = Path(work)
            (bundle / "build.json").write_text(json.dumps({"terminal_input": True}))
            with patch.object(subject, "evidence", return_value={}), \
                 patch.object(subject, "system_app_packages", return_value=set()), \
                 patch.object(subject, "exercise") as exercise:
                with self.assertRaisesRegex(subject.FlowError, "does not contain Terminal"):
                    subject.run(bundle, "source")
                exercise.assert_not_called()

    def test_all_routes_and_locales_are_required_for_success(self):
        with tempfile.TemporaryDirectory() as work:
            bundle = Path(work)
            (bundle / "build.json").write_text(json.dumps({"terminal_input": True}))
            identity = {"source": "fixed", "artifacts": {}}
            with patch.object(subject, "evidence", return_value=identity), \
                 patch.object(subject, "system_app_packages", return_value={"terminal.xapp"}), \
                 patch.object(subject, "exercise", return_value={"input_and_reopen": True}) as exercise:
                result = subject.run(bundle, "fixed")
            self.assertEqual(
                [call.args[3:] for call in exercise.call_args_list],
                [("en", "keyboard"), ("en", "pointer"), ("ja", "keyboard"), ("ja", "pointer")],
            )
            self.assertIs(result["passed"], True)
            self.assertIs(result["release_accepted"], False)
