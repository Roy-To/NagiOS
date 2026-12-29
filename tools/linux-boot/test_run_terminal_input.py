"""Host-only checks for the dedicated Terminal guest runner."""

import hashlib
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, call, patch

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


def desktop_frame(ink, paper, *, title="Minagi", base=None):
    font = subject.desktop_ascii_glyphs()
    prefix = b"P6\n320 200\n255\n"
    pixels = bytearray((base or frame([]))[len(prefix):])
    for y in range(16):
        start = y * 320 * 3
        pixels[start:start + 320 * 3] = paper * 320
    for index, char in enumerate(title):
        for row, bits in enumerate(font[char]):
            for column in range(6):
                if bits & (1 << (5 - column)):
                    offset = ((6 + row) * 320 + 8 + 7 * index + column) * 3
                    pixels[offset:offset + 3] = ink
    return prefix + pixels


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

    def test_desktop_header_requires_the_brand_in_a_desktop_palette(self):
        font = subject.desktop_ascii_glyphs()
        for ink, paper in (
            (bytes((25, 37, 43)), bytes((232, 239, 239))),
            (bytes((237, 243, 246)), bytes((11, 17, 26))),
        ):
            with self.subTest(ink=ink):
                self.assertEqual(subject.desktop_header(desktop_frame(ink, paper), font), (ink, paper))
                self.assertIsNone(subject.desktop_header(desktop_frame(ink, paper, title="Unlock"), font))
        self.assertIsNone(subject.desktop_header(desktop_frame(subject.INK, subject.PAPER), font))

    def test_terminal_disappearance_does_not_prove_desktop_return(self):
        desktop_font = subject.desktop_ascii_glyphs()
        terminal_font = subject.files_ascii_glyphs()
        ink, paper = bytes((25, 37, 43)), bytes((232, 239, 239))
        desktop = desktop_frame(ink, paper)
        expected = (ink, paper)
        self.assertTrue(subject.desktop_returned(desktop, expected, desktop_font, terminal_font))
        for unrelated in (frame([]), b"invalid image", desktop_frame(ink, paper, title="Unlock")):
            self.assertFalse(subject.desktop_returned(unrelated, expected, desktop_font, terminal_font))
        both = desktop_frame(ink, paper, base=frame([(16, subject.INK, "nsh>")]))
        self.assertFalse(subject.desktop_returned(both, expected, desktop_font, terminal_font))

    def test_listing_after_a_workspace_error_cannot_be_credited(self):
        font = subject.files_ascii_glyphs()
        output = "  terminal-witness/"
        self.assertTrue(subject.durable_item_visible(frame([(16, subject.INK, output)]), font))
        self.assertFalse(subject.durable_item_visible(
            frame([(4, bytes((255, 138, 128)), "! error"), (16, subject.INK, output)]), font,
        ))

    def test_directory_witness_requires_the_complete_rendered_output(self):
        font = subject.files_ascii_glyphs()
        output = f"  {subject.ITEM}/"
        self.assertTrue(subject.durable_item_visible(frame([(16, subject.INK, output)]), font))
        for suffix in ("other", "  other"):
            with self.subTest(suffix=suffix):
                self.assertFalse(subject.durable_item_visible(
                    frame([(16, subject.INK, output + suffix)]), font,
                ))

    def test_echo_output_is_exact_but_the_prompt_can_include_input(self):
        font = subject.files_ascii_glyphs()
        expected = "  terminal-ready"
        echoed = frame([(16, subject.INK, expected)])
        with_suffix = frame([(16, subject.INK, expected + "  extra")])
        self.assertTrue(subject.terminal_row(echoed, font, expected, exact=True))
        self.assertFalse(subject.terminal_row(with_suffix, font, expected, exact=True))
        prompt = frame([(16, subject.INK, "nsh> ls")])
        self.assertTrue(subject.terminal_row(prompt, font, "nsh>"))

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

    def test_both_launch_routes_reuse_data_and_only_create_the_directory_on_first_boot(self):
        ink, paper = bytes((25, 37, 43)), bytes((232, 239, 239))
        desktop = desktop_frame(ink, paper)
        prompt = frame([(4, subject.INK, "nsh>")])
        listed = frame([(28, subject.INK, f"  {subject.ITEM}/")])
        for route in ("keyboard", "pointer"):
            with self.subTest(route=route), tempfile.TemporaryDirectory() as work:
                bundle = Path(work)
                scratch = bundle / "guest"
                scratch.mkdir()
                template = b"synthetic Data template"
                (bundle / "data-template.raw").write_bytes(template)
                identity = {"artifacts": {"data-template.raw": hashlib.sha256(template).hexdigest()}}
                guests = [Mock(), Mock()]
                for guest, output in zip(guests, ("terminal-ready", "terminal-reopened")):
                    guest.boot_media.return_value = ["system", "data"]
                    guest.process.returncode = 0
                    echoed = frame([(16, subject.INK, f"  {output}")])
                    frames = [desktop, prompt, echoed, listed, desktop]
                    if output == "terminal-reopened":
                        frames.insert(2, frame([(16, subject.INK, "  terminal-ready")]))
                    guest.ppm_frame.side_effect = frames

                data = scratch / "data.raw"

                def store_witness():
                    with data.open("ab") as handle:
                        handle.write(b" plus the first boot's write")

                guests[0].stop.side_effect = store_witness
                with patch.object(subject, "Guest", side_effect=guests) as guest_factory, \
                     patch.object(subject, "Flow") as flow:
                    report = subject.exercise(bundle, scratch, identity, "ja", route)

                flow.assert_called_once_with(bundle, scratch, "ja")
                flow.return_value.register_and_unlock.assert_called_once_with(guests[0])
                flow.return_value.unlock.assert_called_once_with(guests[1], "after reboot with the same Data")
                self.assertEqual(guest_factory.call_args_list, [call(bundle, scratch, 1), call(bundle, scratch, 2)])
                self.assertEqual(data.read_bytes(), template + b" plus the first boot's write")
                self.assertEqual(report, {
                    "boot_media": {
                        "initial_boot": ["system", "data"],
                        "same_data_reboot": ["system", "data"],
                    },
                    "input_and_reopen": True,
                    "command_output_frames": {
                        phase: {
                            "output": output,
                            "sha256": hashlib.sha256(
                                frame([(16, subject.INK, f"  {output}")])
                            ).hexdigest(),
                        }
                        for phase, output in (
                            ("initial_boot", "terminal-ready"),
                            ("same_data_reboot", "terminal-reopened"),
                        )
                    },
                })
                self.assertEqual(guests[0].type.call_args_list, [
                    call("echo terminal-ready"), call(f"mkdir {subject.ITEM}"), call("ls"), call("exit"),
                ])
                self.assertEqual(guests[1].type.call_args_list, [
                    call("echo terminal-reopened"), call("ls"), call("exit"),
                ])
                for guest, expected_frames in zip(guests, (5, 6)):
                    self.assertEqual(guest.ppm_frame.call_count, expected_frames)
                    guest.stop.assert_called_once_with()
                    keys = [call("ret")] * guest.type.call_count
                    if route == "pointer":
                        guest.move_pointer.assert_called_once_with(*subject.TERMINAL_TILE)
                        guest.click_pointer.assert_called_once_with()
                    else:
                        guest.move_pointer.assert_not_called()
                        guest.click_pointer.assert_not_called()
                        keys.insert(0, call("tab", "tab", "tab", "tab", "ret"))
                    self.assertEqual(guest.keys.call_args_list, keys)

    def test_a_missing_or_replaced_data_copy_prevents_the_second_boot(self):
        for replace in (False, True):
            with self.subTest(replace=replace), tempfile.TemporaryDirectory() as work:
                bundle = Path(work)
                scratch = bundle / "guest"
                scratch.mkdir()
                data = scratch / "data.raw"
                template = b"synthetic Data template"
                (bundle / "data-template.raw").write_bytes(template)
                identity = {"artifacts": {"data-template.raw": hashlib.sha256(template).hexdigest()}}

                def change_data_path():
                    if replace:
                        next_file = scratch / "replacement.raw"
                        next_file.write_bytes(template)
                        next_file.replace(data)
                    else:
                        data.unlink()

                echoed = frame([(16, subject.INK, "  terminal-ready")])
                observed = [subject.DESKTOP_COLORS[0], True, echoed, True, True]
                with patch.object(subject, "Guest") as guest, \
                     patch.object(subject, "Flow"), \
                     patch.object(subject, "wait_for_frame", side_effect=observed):
                    guest.return_value.process.returncode = 0
                    guest.return_value.stop.side_effect = change_data_path
                    with self.assertRaisesRegex(subject.FlowError, "original Terminal Data copy"):
                        subject.exercise(bundle, scratch, identity, "en", "keyboard")
                    guest.assert_called_once_with(bundle, scratch, 1)
                    guest.return_value.stop.assert_called_once()

    def test_abnormal_stop_cannot_credit_either_boot(self):
        for failed_boot, phase in enumerate(subject.PHASES, start=1):
            with self.subTest(phase=phase), tempfile.TemporaryDirectory() as work:
                bundle = Path(work)
                scratch = bundle / "guest"
                scratch.mkdir()
                template = b"synthetic Data template"
                (bundle / "data-template.raw").write_bytes(template)
                identity = {"artifacts": {"data-template.raw": hashlib.sha256(template).hexdigest()}}
                guests = [Mock(), Mock()]
                witnessed_frames = []
                for boot, (guest, output) in enumerate(
                    zip(guests, ("terminal-ready", "terminal-reopened")), start=1
                ):
                    guest.boot_media.return_value = ["system", "data"]
                    guest.process.returncode = 1 if boot == failed_boot else 0
                    echoed = frame([(16, subject.INK, f"  {output}")])
                    witnessed_frames.extend([subject.DESKTOP_COLORS[0], True, echoed, True, True])

                with patch.object(subject, "Guest", side_effect=guests) as guest_factory, \
                     patch.object(subject, "Flow"), \
                     patch.object(subject, "wait_for_frame", side_effect=witnessed_frames):
                    with self.assertRaisesRegex(subject.FlowError, f"{phase} did not stop cleanly"):
                        subject.exercise(bundle, scratch, identity, "en", "keyboard")
                self.assertEqual(guest_factory.call_count, failed_boot)
                for guest in guests[:failed_boot]:
                    guest.stop.assert_called_once_with()
                if failed_boot == 1:
                    guests[1].stop.assert_not_called()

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
