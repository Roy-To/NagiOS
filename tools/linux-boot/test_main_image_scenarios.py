"""Host-only checks for scenario result classification."""

import contextlib
import hashlib
import io
import json
import struct
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, call, patch

from files_trash_readback import FilesTrashReadback, TrashedDirectory
from main_image_data import DataView, FilesInodeView, Note, parse_notes
from test_run_main_audit_checks import profile_record

import run_main_image_scenarios as scenarios


SOURCE = "1" * 40
FIXTURE = b"fixture"
FILESYSTEM_UUID = bytes([1]) * 16
IDENTITY = {"source": SOURCE, "artifacts": {
    "data-template.raw": hashlib.sha256(FIXTURE).hexdigest(),
}}


def reboot_frame_digests():
    return {
        f"{boot}-{stage}": hashlib.sha256(f"{boot}-{stage}".encode()).hexdigest()
        for boot in ("initial_boot", "same_data_reboot")
        for stage in ("confirm", "allow-focused", "confirm-closed", "match")
    }


def delete_confirmation_frame(target, *, approve=False):
    pixels = bytearray(b"\xff" * 320 * 200 * 3)
    ink = bytes((25, 37, 43))
    focus = bytes((0, 116, 108))
    left = 156 if approve else 28

    def paint(x, y, rgb):
        index = (y * 320 + x) * 3
        pixels[index:index + 3] = rgb

    font = scenarios.desktop_ascii_glyphs()
    for cell, character in enumerate(target):
        for y, row in enumerate(font[character]):
            for x in range(6):
                if row & (32 >> x):
                    paint(18 + cell * 7 + x, 43 + y, ink)
    for x in range(left, left + 116):
        paint(x, 163, focus)
        paint(x, 186, focus)
    for y in range(163, 187):
        paint(left, y, focus)
        paint(left + 115, y, focus)
    return b"P6\n320 200\n255\n" + pixels


class PointerSignOutScenarioTests(unittest.TestCase):
    def test_one_guest_reaches_unlock_using_the_existing_pointer_witness(self):
        scenario = Mock()
        scenario.steps = []
        scenario.info = {}
        guest = scenario.boot.return_value
        guest.boot_media.return_value = ["system", "data"]
        guest.stop.return_value = True
        witness = Mock()
        with patch.object(scenarios.flow, "Flow", return_value=witness) as build:
            result = scenarios.SCENARIOS["pointer-sign-out"](scenario)
        scenario.boot.assert_called_once_with()
        guest.boot_media.assert_called_once_with(scenario.bundle)
        build.assert_called_once_with(
            scenario.bundle, scenario.output, scenario.locale, pointer_launch=True,
        )
        scenario.register.assert_called_once_with(guest)
        scenario.unlock.assert_called_once_with(guest, "unlock")
        witness.sign_out.assert_called_once_with(guest)
        self.assertIs(witness.steps, scenario.steps)
        guest.stop.assert_called_once_with()
        self.assertEqual(result, {"Pointer Sign out returned to Unlock": True})

    def test_wrong_media_or_unclean_shutdown_cannot_complete(self):
        for media, clean in ((["system"], True), (["system", "data"], False)):
            with self.subTest(media=media, clean=clean):
                scenario = Mock()
                guest = scenario.boot.return_value
                guest.boot_media.return_value = media
                guest.stop.return_value = clean
                with patch.object(scenarios.flow, "Flow"), self.assertRaises(scenarios.FlowError):
                    scenarios.SCENARIOS["pointer-sign-out"](scenario)
                guest.stop.assert_called_once_with()

    def test_cli_writes_a_fixed_receipt_after_one_simulated_boot(self):
        guest = Mock()
        guest.boot_media.return_value = ["system", "data"]
        guest.stop.return_value = True
        with tempfile.TemporaryDirectory() as directory:
            bundle = Path(directory)
            output = bundle / "report"
            (bundle / "data-template.raw").write_bytes(FIXTURE)
            args = ["scenario", str(bundle), str(output), "--scenario", "pointer-sign-out",
                    "--locale", "en", "--source", SOURCE]
            with (
                patch.object(scenarios.sys, "argv", args),
                patch.object(scenarios, "evidence", return_value=IDENTITY),
                patch.object(scenarios, "Guest", return_value=guest) as boot,
                patch.object(scenarios.Scenario, "register"),
                patch.object(scenarios.Scenario, "unlock"),
                patch.object(scenarios.flow.Flow, "sign_out"),
                self.assertRaises(SystemExit) as done,
            ):
                scenarios.main()
            self.assertEqual(done.exception.code, 0)
            boot.assert_called_once()
            report = json.loads((output / "public-result.json").read_text())
            self.assertTrue(report["passed"])
            self.assertEqual(report["source"], SOURCE)
            self.assertEqual(report["boot_count"], 1)
            self.assertFalse(report["release_accepted"])
            self.assertEqual(set(report), {
                "scope", "scenario", "source", "release_accepted", "passed", "checks",
                "locale", "boot_count", "boot_media",
            })

    def test_public_receipt_requires_one_boot_and_matching_locale(self):
        raw = {
            "scope": "development_guest", "scenario": "pointer-sign-out", "source": SOURCE,
            "locale": "ja", "passed": True, "release_accepted": False, "boot_count": 1,
            "boot_media": ["system", "data"],
            "checks": {"Pointer Sign out returned to Unlock": True}, "steps": ["private screen"],
        }
        report = scenarios.pointer_sign_out_public_result(SOURCE, "ja", raw)
        self.assertTrue(report["passed"])
        self.assertEqual(report["boot_count"], 1)
        self.assertNotIn("steps", report)
        for invalid in ({"boot_count": 2}, {"boot_count": True}, {"boot_media": ["data"]},
                        {"locale": "en"}, {"source": "2" * 40}, {"error": "private error"}):
            with self.subTest(invalid=invalid):
                result = scenarios.pointer_sign_out_public_result(SOURCE, "ja", raw | invalid)
                self.assertFalse(result["passed"])
                self.assertNotIn("boot_count", result)
                self.assertNotIn("error", result)


class FilesDeleteConfirmationTests(unittest.TestCase):
    def test_modal_uses_desktop_primary_glyph_before_fallback(self):
        glyphs = scenarios.desktop_ascii_glyphs()

        # The Desktop's bundled primary table has a different lowercase t
        # from the generated fallback. A fixture using the same parser would
        # otherwise agree with an incorrect expected frame.
        self.assertEqual(glyphs["t"], (0x10, 0x10, 0x3C, 0x10, 0x10, 0x12, 0x0C))

    def test_modal_checks_full_target_and_focus(self):
        glyphs = scenarios.desktop_ascii_glyphs()
        deny = delete_confirmation_frame("target")
        approve = delete_confirmation_frame("target", approve=True)
        self.assertTrue(scenarios.files_delete_prompt(deny, glyphs, "target", approve=False))
        self.assertTrue(scenarios.files_delete_prompt(approve, glyphs, "target", approve=True))
        self.assertFalse(scenarios.files_delete_prompt(deny, glyphs, "target", approve=True))
        for name in ("keep", "target2"):
            self.assertFalse(scenarios.files_delete_prompt(
                delete_confirmation_frame(name), glyphs, "target", approve=False,
            ))

    def scenario(self):
        fixture = Mock()
        fixture.info = {}
        guests = [Mock() for _ in range(4)]
        fixture.boot.side_effect = guests
        guests[2].ppm_frame.return_value = delete_confirmation_frame("target")
        guests[3].ppm_frame.side_effect = [
            delete_confirmation_frame("target"), delete_confirmation_frame("target", approve=True),
        ]
        entries = {
            name: TrashedDirectory(name, f"{index}-100", hashlib.sha256(body).digest())
            for index, (name, body) in enumerate(scenarios.FILES_DELETE_BODIES.items(), 1)
        }
        before = FilesTrashReadback(FILESYSTEM_UUID, b"owner", frozenset(), entries)
        deleted = FilesTrashReadback(FILESYSTEM_UUID, b"owner", frozenset(), {
            "keep": entries["keep"],
        })
        return fixture, guests, before, deleted

    def test_captures_stopped_data_before_denied_and_approved(self):
        fixture, guests, before, deleted = self.scenario()
        captures = iter(zip(guests[1:], (before, before, deleted)))

        def read_after_stop(image):
            guest, view = next(captures)
            guest.stop.assert_called_once_with()
            return view

        with patch.object(scenarios, "seed_files_deletion_bodies") as seed, patch.object(
            scenarios, "read_files_trash", side_effect=read_after_stop
        ):
            self.assertTrue(all(scenarios.files_delete_confirmation(fixture).values()))
            seed.assert_called_once_with(fixture.data)
        guests[0].stop.assert_called_once_with()
        guests[2].keys.assert_any_call("esc")
        self.assertEqual(guests[3].keys.call_args.args, ("ret",))
        self.assertEqual(fixture.info["deletion stage"], "approval_readback_compared")

    def test_approval_is_not_sent_to_a_different_name(self):
        fixture, guests, before, deleted = self.scenario()
        guests[3].ppm_frame.side_effect = [delete_confirmation_frame("keep")]
        with patch.object(scenarios, "seed_files_deletion_bodies"), patch.object(
            scenarios, "read_files_trash", side_effect=[before, before, deleted]
        ):
            with self.assertRaisesRegex(scenarios.FlowError, "selected target"):
                scenarios.files_delete_confirmation(fixture)
        self.assertEqual(guests[3].keys.call_args.args, ("delete",))
        guests[3].stop.assert_called_once_with()
        self.assertEqual(fixture.info["deletion stage"], "denial_readback_verified")


def search_prompt_frame(focused=28, *, capability_caption=True, button_y=105):
    pixels = bytearray(bytes((255, 255, 255)) * 320 * 200)
    focus = bytes((0, 116, 108))
    ink = bytes((25, 37, 43))

    def paint(x, y, rgb):
        offset = (y * 320 + x) * 3
        pixels[offset:offset + 3] = rgb

    for x in range(focused, focused + 116):
        paint(x, button_y, focus)
        paint(x, button_y + 23, focus)
    for y in range(button_y, button_y + 24):
        paint(focused, y, focus)
        paint(focused + 115, y, focus)
    if capability_caption:
        paint(30, 83, ink)
    return b"P6\n320 200\n255\n" + pixels


def search_reply_frame(*lines):
    glyphs = scenarios.files_ascii_glyphs()
    pixels = bytearray(bytes((243, 247, 247)) * 320 * 200)
    for top, message in lines:
        for cell, character in enumerate(message):
            for y, row in enumerate(glyphs[character]):
                for x in range(7):
                    if row & (64 >> x):
                        offset = ((top + y) * 320 + 6 + cell * 7 + x) * 3
                        pixels[offset:offset + 3] = bytes((77, 94, 101))
    return b"P6\n320 200\n255\n" + pixels

class FilesSearchConsentTests(unittest.TestCase):
    def test_pixel_evidence_records_the_exact_saved_capture(self):
        frame = search_prompt_frame()
        guest = Mock()

        def save_capture(path, *, expected_frame, accept_unchanged):
            self.assertTrue(accept_unchanged and expected_frame(frame))
            self.assertFalse(path.is_relative_to(output))
            self.assertFalse((output / "01-confirm.ppm").exists())
            path.write_bytes(frame)
            return frame

        guest.settle.side_effect = save_capture
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "evidence"
            output.mkdir()
            scenario = scenarios.Scenario(output, output, "en")
            self.assertEqual(
                scenario.shot(guest, "confirm", "Confirmation",
                              expected_frame=scenarios.files_search_prompt),
                frame,
            )
            filename = "01-confirm.ppm"
            self.assertEqual((output / filename).read_bytes(), frame)
            self.assertEqual(scenario.steps, [{
                "step": "Confirmation", "screen": filename,
                "sha256": hashlib.sha256(frame).hexdigest(),
            }])

    def test_capture_waits_for_the_expected_stable_focus_or_times_out(self):
        old_focus = search_prompt_frame()
        new_focus = search_prompt_frame(156)
        for frames, should_match in (([old_focus] * 4 + [new_focus] * 4, True),
                                     ([old_focus] * 8, False)):
            with self.subTest(should_match=should_match), tempfile.TemporaryDirectory() as directory:
                output = Path(directory) / "evidence"
                output.mkdir()
                scenario = scenarios.Scenario(output, output, "en")
                guest = object.__new__(scenarios.Guest)
                guest.last = old_focus
                captures = iter(frames)
                elapsed = 0.0

                def screen(path):
                    frame = next(captures, old_focus)
                    path.write_bytes(frame)
                    return frame

                def sleep(delay):
                    nonlocal elapsed
                    elapsed += delay

                def goal(frame):
                    return scenarios.files_search_prompt(frame, allow_focused=True)

                with (patch.object(guest, "screen", side_effect=screen),
                      patch.object(scenarios.flow.time, "sleep", side_effect=sleep),
                      patch.object(scenarios.flow.time, "monotonic", side_effect=lambda: elapsed)):
                    if should_match:
                        image = scenario.shot(guest, "allow-focused", "Confirmation", expected_frame=goal)
                        self.assertEqual(image, new_focus)
                        self.assertEqual((output / "01-allow-focused.ppm").read_bytes(), image)
                        self.assertEqual(scenario.steps[0]["sha256"], hashlib.sha256(image).hexdigest())
                        self.assertEqual(elapsed, 3)
                    else:
                        with self.assertRaisesRegex(scenarios.FlowError, "capture deadline"):
                            scenario.shot(guest, "allow-focused", "Confirmation", expected_frame=goal)
                        self.assertEqual(elapsed, 20)
                        self.assertEqual(scenario.steps, [])
                        self.assertEqual(list(output.iterdir()), [])
                self.assertEqual(list(Path(directory).iterdir()), [output])

    def test_distinguishes_search_prompt_and_focus_from_other_frames(self):
        deny = search_prompt_frame()
        allow = search_prompt_frame(156)
        self.assertTrue(scenarios.files_search_prompt(deny))
        self.assertFalse(scenarios.files_search_prompt(deny, allow_focused=True))
        self.assertTrue(scenarios.files_search_prompt(allow, allow_focused=True))
        self.assertFalse(scenarios.files_search_prompt(allow))
        for other in (
            b"invalid",
            search_prompt_frame(capability_caption=False),
            search_prompt_frame(button_y=163),
        ):
            self.assertFalse(scenarios.files_search_prompt(other))

    def scenario(self, *, matched=None, reopened=None, trashed=None, after_allow=None,
                 search_controls=False):
        fixture = Mock()
        fixture.info = {}
        deny = search_prompt_frame()
        allow = search_prompt_frame(156)
        caption = 154 if search_controls else 134
        result = search_reply_frame((caption, "Top search results"), (caption + 12, "m23-seed"))
        rejected = search_reply_frame((146, "You do not have permission"))
        empty = search_reply_frame((caption + 12, "No matching files or folders"))
        updated = search_reply_frame((caption, "Top search results"), (caption + 12, "m23-renamed"))
        fixture.boot.return_value.ppm_frame.side_effect = [
            deny, rejected, rejected, deny, allow,
            rejected if after_allow is None else after_allow,
            result if matched is None else matched,
            empty, result, empty, updated, empty if trashed is None else trashed,
            updated, deny if reopened is None else reopened,
        ]
        return fixture

    def test_checks_deny_allow_once_and_confirm_again_after_reopen(self):
        fixture = self.scenario()
        self.assertTrue(all(scenarios.files_search_consent(fixture).values()))
        fixture.boot.assert_called_once_with()
        fixture.boot.return_value.stop.assert_called_once_with()

    def test_search_layouts_send_the_correct_escape_sequence_before_reopening(self):
        for search_controls, escape_count in ((False, 1), (True, 2)):
            with self.subTest(search_controls=search_controls):
                fixture = self.scenario(search_controls=search_controls)
                guest = fixture.boot.return_value
                self.assertTrue(all(scenarios.files_search_consent(fixture).values()))
                steps = fixture.mock_calls
                restored = steps.index(call.shot(guest, "search-restored", "Files search reply"))
                desktop = steps.index(call.shot(guest, "after-allow-desktop", "Files closed"))
                reopened = steps.index(call.shot(guest, "after-allow-files", "Files reopened"))
                keys_before_close = [
                    step for step in steps[restored + 1:desktop] if step[0] == "boot().keys"
                ]
                keys_after_close = [
                    step for step in steps[desktop + 1:reopened] if step[0] == "boot().keys"
                ]
                self.assertEqual(keys_before_close, [call.boot().keys("esc")] * escape_count)
                self.assertEqual(keys_after_close, [call.boot().keys("ret")])
                guest.stop.assert_called_once_with()

    def test_search_result_caption_and_target_must_use_the_same_layout(self):
        glyphs = scenarios.files_ascii_glyphs()
        mixed = search_reply_frame((134, "Top search results"), (166, "m23-seed"))
        self.assertFalse(scenarios.files_search_reply(mixed, glyphs, target="m23-seed"))

    def reboot_fixture(self, *, search_controls=False):
        fixture = Mock(locale="en", info={})
        started, reopened = Mock(), Mock()
        fixture.boot.side_effect = [started, reopened]
        heading = 154 if search_controls else 134
        matched = search_reply_frame((heading, "Top search results"), (heading + 12, "m23-reboot"))
        for guest in (started, reopened):
            guest.boot_media.return_value = ["system", "data"]
            guest.process.returncode = 0
            guest.ppm_frame.side_effect = AssertionError("must judge the saved frame")
        frames = {
            f"{phase}-{stage}": frame
            for phase in ("initial_boot", "same_data_reboot")
            for stage, frame in (
                ("confirm", search_prompt_frame()),
                ("allow-focused", search_prompt_frame(156)),
                ("confirm-closed", matched),
                ("match", matched),
            )
        }
        def saved_frame(guest, name, step, *, expected_frame=None):
            frame = frames.get(name, b"")
            if expected_frame is not None and not expected_frame(frame):
                raise scenarios.FlowError("screen did not settle before the capture deadline")
            return frame

        fixture.shot.side_effect = saved_frame
        return fixture, started, reopened, matched, frames

    def test_reboot_requires_new_consent_and_reads_the_persisted_name(self):
        fixture, started, reopened, _, _ = self.reboot_fixture()
        view = FilesInodeView(("profile_demo", 10, 20), {"m23-reboot": 30}, FILESYSTEM_UUID)
        with patch.object(scenarios, "read_files_inodes", side_effect=[view, view]) as readback:
            self.assertTrue(all(scenarios.files_search_consent_reboot(fixture).values()))
        self.assertEqual(readback.call_count, 2)
        validated = [call.kwargs["expected_frame"] for call in fixture.shot.call_args_list
                     if "expected_frame" in call.kwargs]
        self.assertEqual(len(validated), 8)
        self.assertTrue(all(callable(predicate) for predicate in validated))
        fixture.register.assert_called_once_with(started)
        self.assertEqual(fixture.boot.call_count, 2)
        self.assertEqual(fixture.verify_data_identity.call_count, 2)
        for guest in (started, reopened):
            guest.stop.assert_called_once_with()
        self.assertEqual(fixture.info["Files consent reboot media"], {
            "initial_boot": ["system", "data"], "same_data_reboot": ["system", "data"],
        })
        self.assertEqual(
            fixture.info["Files consent reboot frames"]["same_data_reboot-confirm"],
            hashlib.sha256(search_prompt_frame()).hexdigest(),
        )

    def test_reboot_recognizes_results_with_the_search_toolbar(self):
        fixture, started, reopened, _, _ = self.reboot_fixture(search_controls=True)
        view = FilesInodeView(("profile_demo", 10, 20), {"m23-reboot": 30}, FILESYSTEM_UUID)
        with patch.object(scenarios, "read_files_inodes", side_effect=[view, view]):
            self.assertTrue(all(scenarios.files_search_consent_reboot(fixture).values()))
        for guest in (started, reopened):
            guest.stop.assert_called_once_with()

    def test_reboot_rejects_a_result_before_fresh_consent(self):
        fixture, _, reopened, matched, frames = self.reboot_fixture()
        frames["same_data_reboot-confirm"] = matched
        view = FilesInodeView(("profile_demo", 10, 20), {"m23-reboot": 30}, FILESYSTEM_UUID)
        with patch.object(scenarios, "read_files_inodes", return_value=view):
            with self.assertRaisesRegex(scenarios.FlowError, "same_data_reboot-confirm"):
                scenarios.files_search_consent_reboot(fixture)
        reopened.stop.assert_called_once_with()

    def test_reboot_rejects_guest_exit_failure_before_reading_stopped_data(self):
        view = FilesInodeView(("profile_demo", 10, 20), {"m23-reboot": 30}, FILESYSTEM_UUID)
        for phase, successful_boots, status in (
            ("initial_boot", 0, -9),
            ("same_data_reboot", 1, 1),
        ):
            with self.subTest(phase=phase):
                fixture, started, reopened, _, _ = self.reboot_fixture()
                failed_guest = (started, reopened)[successful_boots]
                failed_guest.process.returncode = status
                with patch.object(scenarios, "read_files_inodes", return_value=view) as readback:
                    with self.assertRaisesRegex(scenarios.FlowError, phase + " did not stop cleanly"):
                        scenarios.files_search_consent_reboot(fixture)
                failed_guest.stop.assert_called_once_with()
                self.assertEqual(fixture.verify_data_identity.call_count, successful_boots)
                self.assertEqual(readback.call_count, successful_boots)
                self.assertEqual(fixture.boot.call_count, successful_boots + 1)
                self.assertEqual(fixture.info, {})

    def test_reboot_rejects_a_different_saved_files_identity(self):
        initial = FilesInodeView(("profile_demo", 10, 20), {"m23-reboot": 30}, FILESYSTEM_UUID)
        for second in (
            FilesInodeView(initial.profile_root, initial.entries, bytes([2]) * 16),
            FilesInodeView(("profile_demo", 10, 21), initial.entries, initial.filesystem_uuid),
            FilesInodeView(initial.profile_root, {"m23-reboot": 31}, initial.filesystem_uuid),
            FilesInodeView(initial.profile_root, {}, initial.filesystem_uuid),
        ):
            with self.subTest(second=second):
                fixture, _, reopened, _, _ = self.reboot_fixture()
                with patch.object(scenarios, "read_files_inodes", side_effect=[initial, second]):
                    with self.assertRaisesRegex(scenarios.DataError, "Files consent reboot fixture"):
                        scenarios.files_search_consent_reboot(fixture)
                reopened.stop.assert_called_once_with()

    def test_rejects_an_empty_result_when_the_query_text_is_visible(self):
        empty = search_reply_frame((82, "m23-seed"), (134, "Top search results"))
        fixture = self.scenario(matched=empty)
        result = scenarios.files_search_consent(fixture)
        self.assertFalse(result["M23.06 allowed search displays the fixture in the result row"])

    def test_rejects_a_different_name_in_the_same_result_row(self):
        other = search_reply_frame((134, "Top search results"), (146, "m23-reed"))
        fixture = self.scenario(matched=other)
        result = scenarios.files_search_consent(fixture)
        self.assertFalse(result["M23.06 allowed search displays the fixture in the result row"])

    def test_rejects_a_stale_search_row_while_the_folder_is_in_trash(self):
        stale = search_reply_frame((134, "Top search results"), (146, "m23-renamed"))
        fixture = self.scenario(trashed=stale)
        result = scenarios.files_search_consent(fixture)
        self.assertFalse(result["M19.03 search excludes the trashed folder"])
        self.assertTrue(result["M19.03 search finds the restored folder"])

    def test_unclosed_allow_prompt_blocks_the_next_query(self):
        fixture = self.scenario(after_allow=search_prompt_frame(156))
        with self.assertRaisesRegex(scenarios.FlowError, "did not close at after-allow-once"):
            scenarios.files_search_consent(fixture)
        guest = fixture.boot.return_value
        self.assertEqual(guest.keys.call_args_list[-1].args, ("ret",))
        guest.stop.assert_called_once_with()
        self.assertEqual(fixture.info, dict(zip(scenarios.FILES_SEARCH_OBSERVATIONS, [True, False])))

    def test_missing_reopened_prompt_fails_and_still_stops_the_guest(self):
        fixture = self.scenario(reopened=b"invalid")
        with self.assertRaisesRegex(scenarios.FlowError, "search-new-launch"):
            scenarios.files_search_consent(fixture)
        fixture.boot.return_value.stop.assert_called_once_with()


class FilesPublicResultTests(unittest.TestCase):
    def test_only_fixed_development_checks_leave_the_private_result(self):
        for scenario, names in scenarios.FILES_PUBLIC_CHECKS.items():
            with self.subTest(scenario=scenario):
                raw = {
                    "source": SOURCE, "scope": "development_guest", "scenario": scenario,
                    "passed": True, "release_accepted": False,
                    "checks": dict.fromkeys(names, True),
                    "info": {"private": "/tmp/private-fixture.raw"},
                    "recorded": {
                        "Files consent reboot media": {
                            "initial_boot": ["system", "data"],
                            "same_data_reboot": ["system", "data"],
                        },
                        "Files consent reboot frames": reboot_frame_digests(),
                    },
                }
                public = scenarios.files_public_result(scenario, SOURCE, raw)
                self.assertTrue(public["passed"])
                self.assertEqual(public["checks"], raw["checks"])
                self.assertNotIn("private-fixture", json.dumps(public))
                raw["checks"]["unexpected"] = True
                rejected = scenarios.files_public_result(scenario, SOURCE, raw)
                self.assertFalse(rejected["passed"])
                self.assertEqual(rejected["checks"], dict.fromkeys(names, False))

    def test_search_completion_only_publishes_fixed_transition_flags(self):
        raw = {"source": SOURCE, "recorded": {
            scenarios.FILES_SEARCH_OBSERVATIONS[0]: True,
            scenarios.FILES_SEARCH_OBSERVATIONS[1]: "private fixture path",
            "unexpected": True,
        }}
        public = scenarios.files_public_result("files-search-consent", SOURCE, raw)
        self.assertEqual(public["observations"], dict(zip(scenarios.FILES_SEARCH_OBSERVATIONS,
                                                        [True, False])))
        self.assertNotIn("private fixture path", json.dumps(public))
        self.assertNotIn("unexpected", json.dumps(public))

    def test_delete_result_only_exposes_an_allowlisted_stage_on_failure(self):
        scenario = "files-delete-confirmation"
        raw = {"source": SOURCE, "scenario": scenario, "scope": "development_guest",
               "recorded": {"deletion stage": "fixtures_seeded", "private": "/tmp/private.raw"},
               "error": "/tmp/private.raw"}
        public = scenarios.files_public_result(scenario, SOURCE, raw)
        self.assertFalse(public["passed"])
        self.assertEqual(public["last_completed_stage"], "fixtures_seeded")
        self.assertNotIn("private.raw", json.dumps(public))
        raw["recorded"]["deletion stage"] = "/tmp/private.raw"
        self.assertIsNone(scenarios.files_public_result(scenario, SOURCE, raw)["last_completed_stage"])
        raw["recorded"]["deletion stage"] = "fixtures_seeded"
        raw["source"] = "2" * 40
        self.assertIsNone(scenarios.files_public_result(scenario, SOURCE, raw)["last_completed_stage"])

    def test_consent_reboot_projection_requires_both_boots_and_the_fixed_source(self):
        scenario = "files-search-consent-reboot"
        media = {"initial_boot": ["system", "data"], "same_data_reboot": ["system", "data"]}
        digests = reboot_frame_digests()
        raw = {"scope": "development_guest", "scenario": scenario, "source": SOURCE,
               "passed": True, "release_accepted": False,
               "checks": dict.fromkeys(scenarios.FILES_PUBLIC_CHECKS[scenario], True),
               "recorded": {
                   "Files consent reboot media": media,
                   "Files consent reboot frames": digests,
                   "private": "/tmp/fixture.raw",
               }}
        public = scenarios.files_public_result(scenario, SOURCE, raw)
        self.assertTrue(public["passed"])
        self.assertEqual(public["boot_media"], media)
        self.assertEqual(public["frame_sha256"], digests)
        self.assertNotIn("fixture.raw", json.dumps(public))
        for invalid in ({"initial_boot": ["system", "data"]},
                        {**media, "same_data_reboot": ["system", "/tmp/fixture.raw"]}):
            raw["recorded"]["Files consent reboot media"] = invalid
            public = scenarios.files_public_result(scenario, SOURCE, raw)
            self.assertFalse(public["passed"])
            self.assertNotIn("boot_media", public)
            self.assertNotIn("fixture.raw", json.dumps(public))
        raw["recorded"]["Files consent reboot media"] = media
        self.assertFalse(scenarios.files_public_result(scenario, "2" * 40, raw)["passed"])
        missing_second_confirmation = dict(digests)
        missing_second_confirmation.pop("same_data_reboot-confirm")
        for invalid in (None, missing_second_confirmation, {**digests, "extra": "1" * 64},
                        {**digests, "same_data_reboot-confirm": "/tmp/fixture.raw"}):
            with self.subTest(invalid=invalid):
                raw["recorded"]["Files consent reboot frames"] = invalid
                public = scenarios.files_public_result(scenario, SOURCE, raw)
                self.assertFalse(public["passed"])
                self.assertNotIn("frame_sha256", public)
                self.assertNotIn("fixture.raw", json.dumps(public))

    def test_failure_diagnostics_and_unverified_source_are_not_public(self):
        scenario = "files-delete-confirmation"
        raw = {"source": "2" * 40, "passed": True, "error": "/tmp/private-fixture.raw"}
        public = scenarios.files_public_result(scenario, SOURCE, raw)
        self.assertFalse(public["passed"])
        self.assertIsNone(public["source"])
        self.assertFalse(public["release_accepted"])
        self.assertNotIn("private-fixture", json.dumps(public))


class HomePublicResultTests(unittest.TestCase):
    def test_seeded_files_requires_the_exact_ranked_rows_and_dismisses_the_overlay(self):
        cases = (
            ("seeded-files-hit-1", "Top search results", ("crosscheck-dir", "crosscheck-dir/page1.txt")),
            ("seeded-files-hit-2", "Top search results", ("crosscheck.txt",)),
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "data.raw").touch()
            scenario = scenarios.Scenario(Path("bundle"), root, "en")
            guest = Mock()
            guest.lines.return_value = []
            guest.process.poll.return_value = None
            checked = []

            def render(heading, caption, rows):
                return search_reply_frame((heading, caption), *(
                    (heading + 12 * number, row) for number, row in enumerate(rows, 1)
                ))

            def check_screen(_guest, name, _description, *, expected_frame=None, **_kwargs):
                for screen, caption, rows in cases:
                    if name != screen:
                        continue
                    for heading in ((142, 122) if len(rows) == 2 else (154, 134)):
                        self.assertTrue(expected_frame(render(heading, caption, rows)))
                        self.assertFalse(expected_frame(render(heading, "Other results", rows)))
                        if len(rows) == 2:
                            self.assertFalse(expected_frame(render(heading, caption, rows[::-1])))
                            self.assertFalse(expected_frame(render(heading, caption, (rows[0], "wrong.txt"))))
                            self.assertFalse(expected_frame(render(heading + 12, caption, rows[:1])))
                            self.assertFalse(expected_frame(render(heading - 12, caption, (*rows, "extra.txt"))))
                        else:
                            self.assertFalse(expected_frame(render(heading - 12, caption, (*rows, "extra.txt"))))
                    checked.append(name)
                if name == "seeded-files-results-dismissed":
                    self.assertEqual(guest.keys.call_args, call("esc"))
                    self.assertTrue(expected_frame(search_reply_frame()))
                    self.assertFalse(expected_frame(b"invalid frame"))
                    for second_heading, first_heading in ((142, 154), (122, 134)):
                        self.assertFalse(expected_frame(render(second_heading, cases[0][1], cases[0][2])))
                        self.assertFalse(expected_frame(render(first_heading, cases[1][1], cases[1][2])))
                        self.assertFalse(expected_frame(render(first_heading + 12, "No matching files or folders", ())))
                    checked.append(name)
                    raise scenarios.FlowError("stop at verified dismissal")

            with (patch.object(scenarios, "Guest", return_value=guest),
                  patch.object(scenario, "unlock"),
                  patch.object(scenario, "shot", side_effect=check_screen),
                  self.assertRaisesRegex(scenarios.FlowError, "stop at verified dismissal")):
                scenarios.exercise_home_search_seeded_files(scenario, root, ("crosscheck-dir", "crosscheck.txt"))

            self.assertEqual(checked, ["seeded-files-hit-1", "seeded-files-hit-2",
                                       "seeded-files-results-dismissed"])

    def test_seeded_files_reports_the_stage_where_verification_stops(self):
        stages = (
            ("data", "verify-seeded-files-data"),
            ("ready", "wait-seeded-files-ready"),
            ("unlock", "unlock-seeded-files"),
            ("seeded-files-consent", "verify-seeded-files-consent"),
            ("seeded-files-hit-2", "verify-seeded-files-search"),
        )
        for point, stage in stages:
            with self.subTest(point=point), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                scenario = scenarios.Scenario(Path("bundle"), root, "en")
                if point != "data":
                    (root / "data.raw").touch()
                guest = Mock()
                guest.lines.return_value = []
                guest.process.poll.return_value = None

                def stop_at_screen(_guest, name, _description, **_kwargs):
                    if name == point:
                        raise scenarios.FlowError("fixture screen did not appear")

                if point == "ready":
                    guest.wait_for.side_effect = scenarios.FlowError("fixture screen did not appear")
                unlock_error = (scenarios.FlowError("fixture screen did not appear")
                                if point == "unlock" else None)
                with (patch.object(scenarios, "Guest", return_value=guest),
                      patch.object(scenario, "unlock", side_effect=unlock_error),
                      patch.object(scenario, "shot", side_effect=stop_at_screen),
                      self.assertRaises((FileNotFoundError, scenarios.FlowError))):
                    scenarios.exercise_home_search_seeded_files(scenario, root, ("folder", "file"))
                self.assertEqual(scenario.info["Home search stage"], stage)
                self.assertIn(stage, scenarios.HOME_SEARCH_STAGES)

    def test_home_open_and_initial_results_report_distinct_stages(self):
        for screen, stage in (
            ("home-open", "open-home"),
            ("home-initial-results", "initial-search-results"),
        ):
            with self.subTest(screen=screen):
                scenario = scenarios.Scenario(Path("bundle"), Path("output"), "en")
                guest = Mock()
                guest.run = Path("run")
                guest.lines.return_value = []
                guest.process.poll.return_value = None

                def stop_at_screen(_guest, name, _description, **_kwargs):
                    if name == screen:
                        raise scenarios.FlowError("fixture screen did not appear")

                with (patch.object(scenario, "shot", side_effect=stop_at_screen),
                      self.assertRaisesRegex(scenarios.FlowError, "fixture screen did not appear")):
                    scenarios.exercise_home_search_prompt_targets(scenario, guest)
                self.assertEqual(scenario.info["Home search stage"], stage)

    def test_failure_progress_uses_only_fixed_stages_from_the_matching_run(self):
        scenario = "home-search-setup"
        raw = {
            "scope": "development_guest", "scenario": scenario, "locale": "en",
            "source": SOURCE, "passed": False, "release_accepted": False,
            "recorded": {"Home search stage": "verify-seeded-files-search"},
            "error": "/private/working-data.raw",
        }
        self.assertEqual(
            scenarios.home_search_failure_stage(scenario, SOURCE, raw), "verify-seeded-files-search",
        )
        for invalid in (
            {"source": "2" * 40}, {"scenario": "files-move"}, {"locale": "ja"},
            {"release_accepted": True}, {"recorded": {"Home search stage": raw["error"]}},
            {"recorded": {"Home search stage": ["verify-seeded-files-search"]}},
        ):
            with self.subTest(invalid=invalid):
                self.assertIsNone(scenarios.home_search_failure_stage(
                    scenario, SOURCE, {**raw, **invalid},
                ))
        self.assertNotIn("working-data.raw", json.dumps(scenarios.home_public_result(scenario, SOURCE, raw)))

    def test_cli_reports_the_fixed_stage_and_keeps_failure_exit_status(self):
        scenario = "home-search-setup"
        raw = {
            "scope": "development_guest", "scenario": scenario, "locale": "en",
            "source": SOURCE, "passed": False, "release_accepted": False,
            "recorded": {"Home search stage": "verify-consent"},
            "error": "/private/working-data.raw",
        }
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "output"
            argv = ["scenarios", directory, str(output), "--scenario", scenario,
                    "--locale", "en", "--source", SOURCE, "--home-public-result"]
            log = io.StringIO()
            with (patch("sys.argv", argv), patch.object(scenarios, "run_scenario", return_value=raw),
                  contextlib.redirect_stdout(log), self.assertRaises(SystemExit) as error):
                scenarios.main()
            self.assertEqual(error.exception.code, 1)
            self.assertIn("Last stage entered: verify-consent.", log.getvalue())
            self.assertNotIn("working-data.raw", log.getvalue())
            receipt = json.loads((output / "public-result.json").read_text())
            self.assertFalse(receipt["passed"])
            self.assertNotIn("recorded", receipt)

    def test_only_fixed_checks_and_image_identity_are_projected(self):
        for scenario, names in scenarios.HOME_PUBLIC_CHECKS.items():
            with self.subTest(scenario=scenario):
                raw = {
                    "scope": "development_guest", "scenario": scenario, "locale": "en", "source": SOURCE,
                    "passed": True, "release_accepted": False, "checks": dict.fromkeys(names, True),
                    "recorded": {"Home search manifest sha256": "a" * 64, "private": "/tmp/fixture.raw",
                                 "Home search after relogin reboot media": ["system", "data"],
                                 "Home search refusal reboot media": ["system", "data"]},
                    "artifacts": {"kernel.bzImage": "b" * 64, "system.raw": "c" * 64},
                    "steps": [{"screen": "private-screen.ppm"}],
                }
                public = scenarios.home_public_result(scenario, SOURCE, raw)
                expected = {
                    "scope": "development_guest", "scenario": scenario, "locale": "en", "source": SOURCE,
                    "passed": True, "release_accepted": False, "checks": dict.fromkeys(names, True),
                    "home_manifest_sha256": "a" * 64, "kernel_sha256": "b" * 64,
                }
                if scenario == "home-search-refusals":
                    expected["not_covered"] = list(scenarios.HOME_PUBLIC_NOT_COVERED[scenario])
                recorded_name, public_name = scenarios.HOME_REBOOT_MEDIA.get(scenario, (None, None))
                if public_name:
                    expected[public_name] = ["system", "data"]
                self.assertEqual(public, expected)
                if public_name:
                    for recorded in (
                        {"Home search manifest sha256": "a" * 64},
                        {**raw["recorded"], recorded_name: ["system"]},
                    ):
                        with self.subTest(recorded=recorded):
                            failed = scenarios.home_public_result(scenario, SOURCE, {**raw, "recorded": recorded})
                            self.assertFalse(failed["passed"])
                            self.assertNotIn(public_name, failed)
                for invalid in (
                    {"source": "2" * 40}, {"scenario": "files-move"}, {"locale": "ja"},
                    {"release_accepted": True}, {"error": "/tmp/fixture.raw"},
                    {"checks": {**raw["checks"], names[0]: 1}},
                    {"checks": {**raw["checks"], "private": True}}, {"artifacts": {}},
                    {"recorded": {"Home search manifest sha256": "/tmp/fixture.raw"}},
                ):
                    with self.subTest(invalid=invalid):
                        failed = scenarios.home_public_result(scenario, SOURCE, {**raw, **invalid})
                        self.assertFalse(failed["passed"])
                        self.assertNotIn("home_manifest_sha256", failed)
                        self.assertNotIn("kernel_sha256", failed)
                        self.assertNotIn("fixture.raw", json.dumps(failed))
                        self.assertNotIn("private-screen", json.dumps(failed))


class FilesManifestTests(unittest.TestCase):
    def test_files_manifest_grants_only_the_two_search_capabilities(self):
        repo = Path(__file__).resolve().parents[2]
        manifest = repo / "user/nagi-isolated-app/manifests/org.nagi.files.manifest"
        fields = manifest.read_text().splitlines()
        self.assertEqual([line for line in fields if line.startswith("id=")], ["id=org.nagi.files"])
        self.assertCountEqual(
            [line for line in fields if line.startswith("grant=")],
            ["grant=search.query", "grant=files.search"],
        )


class ScenarioEvidenceTests(unittest.TestCase):
    def test_full_start_refuses_replacement_data_before_host_disk_operations(self):
        for replaced_after, expected_operations in enumerate((
            (0, 0, 0), (1, 0, 0), (1, 1, 1),
        ), start=1):
            with (self.subTest(replaced_after=replaced_after),
                  tempfile.TemporaryDirectory() as directory):
                data = Path(directory) / "data.raw"
                replacement = Path(directory) / "replacement.raw"
                data.write_bytes(b"synthetic Data")
                replacement.write_bytes(data.read_bytes())
                scenario = Mock(steps=[], info={}, data=data, data_identity=data.stat())
                scenario.verify_data_identity.side_effect = (
                    lambda: scenarios.Scenario.verify_data_identity(scenario)
                )
                scenario.try_start.return_value = True
                stop = scenario.boot.return_value.stop

                def stop_guest():
                    if stop.call_count == replaced_after:
                        replacement.replace(data)

                stop.side_effect = stop_guest
                with (patch.object(scenarios, "fill_data", return_value=([], [])) as fill,
                      patch.object(scenarios, "free_space", return_value=[]) as release,
                      patch.object(scenarios, "free_blocks", side_effect=(0, 1)),
                      patch.object(scenarios, "read_data", return_value=DataView()) as read):
                    with self.assertRaisesRegex(scenarios.DataError, "original Data copy was replaced"):
                        scenarios.data_full_start(scenario)
                self.assertEqual((fill.call_count, release.call_count, read.call_count),
                                 expected_operations)
                self.assertEqual(scenario.boot.call_count, replaced_after)

    def test_full_start_requires_zero_blocks_then_observed_free_space(self):
        cases = (
            ((1,), "Data did not reach zero free blocks", 1),
            ((0, 0), "Data still has no free blocks after cleanup", 2),
            ((0, 1), None, 3),
        )
        for blocks, error, expected_boots in cases:
            with self.subTest(blocks=blocks):
                scenario = Mock(steps=[], info={})
                scenario.try_start.return_value = True
                with (patch.object(scenarios, "fill_data", return_value=([], [])),
                      patch.object(scenarios, "free_space", return_value=[]),
                      patch.object(scenarios, "free_blocks", side_effect=blocks),
                      patch.object(scenarios, "read_data", return_value=DataView()) as readback):
                    if error is None:
                        checks = scenarios.data_full_start(scenario)
                        self.assertTrue(checks["starts with Data full"])
                        self.assertTrue(checks["starts again after space is freed"])
                        self.assertEqual(scenario.info["Data free blocks after cleanup"], 1)
                        self.assertEqual(readback.call_args_list, [call(scenario.data)] * 2)
                    else:
                        with self.assertRaisesRegex(scenarios.DataError, error):
                            scenarios.data_full_start(scenario)
                        readback.assert_not_called()
                self.assertEqual(scenario.boot.call_count, expected_boots)
                self.assertEqual(scenario.try_start.call_count, expected_boots - 1)
                self.assertEqual(scenario.boot.return_value.stop.call_count, expected_boots)

    def test_full_start_requires_a_fresh_note_after_space_is_freed(self):
        saved = Note("after cleanup", "saved again", False, 1)
        for started, before, after, expected in (
            (True, {}, {"new": saved}, True),
            (True, {}, {}, False),
            (True, {"old": saved}, {"old": saved}, False),
            (True, {"old": Note("earlier", "kept", False, 1)}, {"old": saved}, False),
            (True, {}, {"new": saved, "duplicate": saved}, False),
            (False, {}, {"new": saved}, None),
        ):
            with self.subTest(started=started, before=before, after=after):
                scenario = Mock(steps=[], info={})
                first, full, recovered = Mock(), Mock(), Mock()
                full.lines.return_value = [scenarios.DATA_FULL_SHOWN]
                scenario.boot.side_effect = [first, full, recovered]
                scenario.try_start.side_effect = [False, started]
                with (patch.object(scenarios, "fill_data", return_value=([], [])),
                      patch.object(scenarios, "free_space", return_value=[]),
                      patch.object(scenarios, "free_blocks", side_effect=(0, 1)),
                      patch.object(scenarios, "read_data", side_effect=(
                          DataView(notes=before), DataView(notes=after)))):
                    checks = scenarios.data_full_start(scenario)
                self.assertIs(checks.get("saving works again after space is freed"), expected)
                recovery_save = call(recovered, "after cleanup", "saved again")
                self.assertEqual(scenario.note.call_args_list.count(recovery_save), int(started))

    def test_a_stop_at_zero_blocks_must_say_that_data_is_full(self):
        shown = scenarios.DATA_FULL_SHOWN
        prefix = "nagi-init: startup stop "
        for started, lines, expected in (
            (True, [], True),
            (False, ["nagi-init: startup failed", shown], True),
            (False, ["nagi-init: startup failed"], False),
            (False, [f"{prefix}shown reason=other"], False),
            (False, [f"{prefix}shown reason=previous_start_unconfirmed"], False),
            (False, [f"{prefix}not shown reason=data_full (no display)"], False),
        ):
            for name in ("data-full-start", "data-full"):
                with self.subTest(name=name, started=started, lines=lines):
                    scenario = Mock(steps=[], info={})
                    stopped, later = Mock(), Mock()
                    stopped.lines.return_value = lines
                    # A reason from another boot must not count.
                    later.lines.return_value = [shown]
                    if name == "data-full-start":
                        scenario.boot.side_effect = [later, stopped, later]
                        scenario.try_start.side_effect = [started, True]
                        blocks = (0, 1)
                    else:
                        scenario.boot.side_effect = [later, later, later, stopped, later]
                        scenario.try_start.side_effect = [True, True, started, True]
                        blocks = (2, 0)
                    with (patch.object(scenarios, "reserved_blocks", return_value=4),
                      patch.object(scenarios, "ext4_internal_reserve", return_value=2),
                          patch.object(scenarios, "fill_data", return_value=([], [])),
                          patch.object(scenarios, "free_blocks", side_effect=blocks),
                          patch.object(scenarios, "free_blocks_after_run", return_value=0),
                          patch.object(scenarios, "free_space", return_value=[]),
                          patch.object(scenarios, "read_data", return_value=DataView())):
                        checks = scenarios.SCENARIOS[name](scenario)
                    self.assertIs(checks["starts or says that Data is full"], expected)

    def test_only_the_start_at_zero_blocks_is_a_known_data_full_failure(self):
        for name, start in (("data-full-start", "starts with Data full"),
                            ("data-full", "starts with Data completely full")):
            for broken, expected in (
                (None, 0),
                ("starts or says that Data is full", 1),
                ("starts again after space is freed", 1),
                ("saving works again after space is freed", 1),
                ("no file system damage", 1),
            ):
                with (self.subTest(name=name, broken=broken),
                      contextlib.redirect_stdout(io.StringIO())):
                    checks = {start: False}
                    if broken is not None:
                        checks[broken] = False
                    self.assertEqual(scenarios.exit_code(name, {
                        "passed": False, "locale": "en", "checks": checks,
                    }), expected)

    def test_files_move_requires_the_same_inode(self):
        source = "z-m23-source"
        copy = f"{source} copy"
        moved = f"a-m23-destination/{copy}"
        before = {source: 10, copy: 11}
        for after, expected in [
            ({source: 10, moved: 11}, True),
            ({source: 10, moved: 12}, False),
            ({source: 10, copy: 11, moved: 11}, False),
        ]:
            with self.subTest(after=after):
                scenario = Mock()
                first, second = Mock(), Mock()
                scenario.boot.side_effect = [first, second]
                root = ("fixture-owner", 4, 5)
                views = [
                    FilesInodeView(root, before, FILESYSTEM_UUID),
                    FilesInodeView(root, after, FILESYSTEM_UUID),
                ]
                with patch.object(scenarios, "read_files_inodes", side_effect=views):
                    result = scenarios.files_move(scenario)
                self.assertIs(all(result.values()), expected)
                first.stop.assert_called_once_with()
                second.stop.assert_called_once_with()

    def test_files_move_rejects_a_different_profile_or_root(self):
        source = "z-m23-source"
        copy = f"{source} copy"
        moved = f"a-m23-destination/{copy}"
        before = {source: 10, copy: 11}

        root = ("first-fixture-owner", 4, 5)
        for changed in [("second-fixture-owner", 4, 5), ("first-fixture-owner", 4, 6)]:
            with self.subTest(changed=changed):
                scenario = Mock()
                before_view = FilesInodeView(root, before, FILESYSTEM_UUID)
                after_view = FilesInodeView(changed, {source: 10, moved: 11}, FILESYSTEM_UUID)
                with patch.object(scenarios, "read_files_inodes", side_effect=[before_view, after_view]):
                    result = scenarios.files_move(scenario)
                self.assertFalse(result["M23.03 reboot reopens the same Files owner root"])
                self.assertFalse(result["M23.03 same-volume move retains the owner inode"])
                self.assertNotIn(changed[0], json.dumps(result))

    def test_files_move_rejects_a_different_filesystem_with_the_same_root_and_inodes(self):
        source = "z-m23-source"
        copy = f"{source} copy"
        moved = f"a-m23-destination/{copy}"
        root = ("fixture-owner", 4, 5)
        views = [
            FilesInodeView(root, {source: 10, copy: 11}, bytes([1]) * 16),
            FilesInodeView(root, {source: 10, moved: 11}, bytes([2]) * 16),
        ]
        with patch.object(scenarios, "read_files_inodes", side_effect=views):
            result = scenarios.files_move(Mock())
        self.assertFalse(result["M23.03 same-volume move retains the owner inode"])
        self.assertTrue(all(type(value) is bool for value in result.values()))

    def test_missing_duplicate_fails_before_move(self):
        scenario = Mock()
        view = FilesInodeView(("fixture-owner", 4, 5), {"z-m23-source": 10}, FILESYSTEM_UUID)
        with patch.object(scenarios, "read_files_inodes", return_value=view):
            checks = scenarios.files_move(scenario)
        self.assertFalse(all(checks.values()))
        scenario.boot.assert_called_once_with()

    def test_unverified_bundle_never_reaches_scenario(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "build.json").write_text('{"source": "unverified"}')
            (root / "data-template.raw").write_bytes(FIXTURE)
            body = Mock(return_value={"saved": True})
            with patch.dict(scenarios.SCENARIOS, {"fixture": body}):
                result = scenarios.run_scenario("fixture", root, root / "output", "en", SOURCE)
            body.assert_not_called()
            self.assertIs(result["passed"], False)
            self.assertIn("source", result["error"])

    def test_replaced_data_with_identical_bytes_fails_the_receipt(self):
        for reboot in (False, True):
            with self.subTest(reboot=reboot), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                (root / "data-template.raw").write_bytes(FIXTURE)
                output = root / "output"

                def observed(scenario):
                    replacement = root / "replacement.raw"
                    replacement.write_bytes(FIXTURE)
                    replacement.replace(scenario.data)
                    if reboot:
                        scenario.boot()
                    return {"saved": True}

                with (patch.dict(scenarios.SCENARIOS, {"fixture": observed}),
                      patch.object(scenarios, "evidence", return_value=IDENTITY),
                      patch.object(scenarios, "Guest") as guest):
                    result = scenarios.run_scenario("fixture", root, output, "en", SOURCE)

                guest.assert_not_called()
                self.assertFalse(result["passed"], result)
                self.assertIn("original Data copy was replaced", result["error"])

    def test_retains_qemu_and_serial_logs_before_removing_the_private_work_directory(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "data-template.raw").write_bytes(FIXTURE)
            output = root / "output"
            logs = ("qemu-boot1.log", "qemu-boot2.log", "serial-boot1.log", "serial-boot2.log")

            def observed(scenario):
                for name in logs:
                    (scenario.run / name).write_text(name)
                return {"saved": True}

            with (patch.dict(scenarios.SCENARIOS, {"fixture": observed}),
                  patch.object(scenarios, "evidence", return_value=IDENTITY)):
                result = scenarios.run_scenario("fixture", root, output, "en", SOURCE)

            self.assertTrue(result["passed"], result)
            self.assertFalse(list(root.glob("minagi-scenario-*")))
            for name in logs:
                self.assertEqual((output / name).read_text(), name)

    def test_cleanup_failure_preserves_the_original_failure_receipt(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "data-template.raw").write_bytes(FIXTURE)
            output = root / "output"
            real_unlink = Path.unlink

            def unlink(path, *args, **kwargs):
                if path.name == "pending.png":
                    raise PermissionError("scratch image could not be removed")
                return real_unlink(path, *args, **kwargs)

            body = Mock(side_effect=scenarios.FlowError("readback did not finish"))
            with (patch.dict(scenarios.SCENARIOS, {"fixture": body}),
                  patch.object(scenarios, "evidence", return_value=IDENTITY),
                  patch.object(Path, "unlink", unlink)):
                result = scenarios.run_scenario("fixture", root, output, "en", SOURCE)
            self.assertIs(result["passed"], False)
            self.assertEqual(result["error"], "readback did not finish")
            self.assertEqual(result["cleanup failures"], ["remove pending.png"])
            self.assertEqual(json.loads((output / "result.json").read_text()), result)

    def test_data_cleanup_failure_keeps_private_disk_outside_evidence(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            output = root / "output"
            (root / "data-template.raw").write_bytes(FIXTURE)
            real_unlink, real_read = Path.unlink, Path.read_bytes
            private_disks = []
            simulated_readback = []

            def observed(scenario):
                private_disks.append(scenario.data)
                simulated_readback.append(scenario.password.encode())
                (output / "screen.png").write_bytes(b"ordinary fixture image")
                return {"saved": True}

            def unlink(path, *args, **kwargs):
                if path in private_disks:
                    raise PermissionError("scratch disk could not be removed")
                return real_unlink(path, *args, **kwargs)

            def read(path):
                if path in private_disks:
                    self.fail("evidence scan read the private disk")
                if path == output / "screen.png":
                    return simulated_readback[0]
                return real_read(path)

            with (patch.dict(scenarios.SCENARIOS, {"fixture": observed}),
                  patch.object(scenarios, "evidence", return_value=IDENTITY),
                  patch.object(Path, "unlink", unlink),
                  patch.object(Path, "read_bytes", read)):
                result = scenarios.run_scenario("fixture", root, output, "en", SOURCE)
            self.assertFalse(private_disks[0].is_relative_to(output))
            private_disks[0].unlink()
            private_disks[0].parent.rmdir()
            self.assertFalse((output / "screen.png").exists())
            self.assertIs(result["passed"], False)
            self.assertIn("remove data.raw", result["cleanup failures"])
            self.assertEqual(scenarios.exit_code("fixture", result), 1)
            self.assertEqual(json.loads((output / "result.json").read_text()), result)

    def test_serial_move_failure_marks_receipt_failed_and_preserves_serial(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "data-template.raw").write_bytes(FIXTURE)
            output = root / "output"

            def observed(scenario):
                (scenario.run / "serial-boot1.log").write_text("fixture serial")
                return {"saved": True}

            with (patch.dict(scenarios.SCENARIOS, {"fixture": observed}),
                  patch.object(scenarios, "evidence", return_value=IDENTITY),
                  patch.object(scenarios.shutil, "move", side_effect=OSError("move failed"))):
                result = scenarios.run_scenario("fixture", root, output, "en", SOURCE)
            self.assertIs(result["passed"], False)
            self.assertEqual(result["checks"], {"saved": True})
            self.assertEqual(result["cleanup failures"], [
                "archive serial-boot1.log", "remove private work directory",
            ])
            private_logs = list(root.glob("minagi-scenario-*/serial-boot1.log"))
            self.assertEqual(len(private_logs), 1)
            self.assertEqual(private_logs[0].read_text(), "fixture serial")
            self.assertFalse((output / "serial-boot1.log").exists())
            self.assertEqual(json.loads((output / "result.json").read_text()), result)

    def test_empty_or_non_boolean_observations_never_pass(self):
        for observations in ({}, {"saved": "unobserved"}, {"saved": True}):
            with self.subTest(observations=observations), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                (root / "data-template.raw").write_bytes(FIXTURE)
                output = root / "output"
                with (patch.dict(scenarios.SCENARIOS, {"fixture": lambda _: observations}),
                      patch.object(scenarios, "evidence", return_value=IDENTITY)):
                    result = scenarios.run_scenario("fixture", root, output, "en", SOURCE)
                self.assertEqual(result["source"], SOURCE)
                self.assertEqual(result["scope"], "development_guest")
                self.assertIs(result["passed"], observations == {"saved": True})

    def test_known_failure_requires_an_explicit_false_observation(self):
        with patch.dict(scenarios.KNOWN_FAILURES, {"fixture": ("#1", {"saved"})}):
            for recorded, expected_exit in ((False, 0), (None, 1), ("unobserved", 1)):
                with self.subTest(recorded=recorded), contextlib.redirect_stdout(io.StringIO()):
                    self.assertEqual(scenarios.exit_code("fixture", {
                        "passed": False, "locale": "en", "checks": {"saved": recorded},
                    }), expected_exit)

    def test_missing_data_template_produces_a_failure_receipt_without_boot(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            output = root / "output"
            with (patch.dict(scenarios.SCENARIOS, {"fixture": self.fail}),
                  patch.object(scenarios, "evidence", return_value=IDENTITY)):
                result = scenarios.run_scenario("fixture", root, output, "ja", SOURCE)
            self.assertIs(result["passed"], False)
            self.assertIn("data-template.raw", result["error"])
            self.assertEqual(json.loads((output / "result.json").read_text()), result)

    def test_only_known_explicit_failures_are_exempt(self):
        with patch.dict(scenarios.KNOWN_FAILURES, {"fixture": ("#1", {"saved"})}):
            for checks, error, expected in (
                ({"saved": False, "booted": True}, None, 0),
                ({"saved": False, "booted": False}, None, 1),
                ({"saved": False}, "test stops before readback", 1),
                ({}, None, 1),
            ):
                with self.subTest(checks=checks, error=error), contextlib.redirect_stdout(io.StringIO()):
                    self.assertEqual(scenarios.exit_code("fixture", {
                        "passed": False, "locale": "en", "checks": checks, "error": error,
                    }), expected)

    def test_copied_data_must_match_the_fixed_template_before_the_scenario(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "data-template.raw").write_bytes(FIXTURE)
            body = Mock(return_value={"saved": True})
            with (patch.dict(scenarios.SCENARIOS, {"fixture": body}),
                  patch.object(scenarios, "evidence", return_value=IDENTITY),
                  patch.object(scenarios.shutil, "copyfile",
                               side_effect=lambda _source, dest: dest.write_bytes(b"wrong"))):
                result = scenarios.run_scenario("fixture", root, root / "output", "en", SOURCE)
            body.assert_not_called()
            self.assertIs(result["passed"], False)
            self.assertIn("Data copy", result["error"])
            self.assertEqual(result["artifacts"], IDENTITY["artifacts"])

    def test_pass_flag_does_not_override_failed_or_missing_observations(self):
        for observations in ({}, {"stored": False}, {"stored": "unobserved"}, ["stored"]):
            with self.subTest(observations=observations):
                self.assertEqual(scenarios.exit_code("edits", {
                    "passed": True, "locale": "en", "checks": observations,
                }), 1)
        self.assertEqual(scenarios.exit_code("edits", {
            "passed": True, "locale": "en", "checks": {"stored": True},
        }), 0)

    def test_cleanup_failure_cannot_be_excused_as_a_known_product_failure(self):
        with patch.dict(scenarios.KNOWN_FAILURES, {"fixture": ("#1", {"saved"})}):
            for passed, checks in ((False, {"saved": False}), (True, {"saved": True})):
                with self.subTest(passed=passed), contextlib.redirect_stdout(io.StringIO()):
                    self.assertEqual(scenarios.exit_code("fixture", {
                        "passed": passed, "locale": "en", "checks": checks,
                        "cleanup failures": ["archive serial-boot1.log"],
                    }), 1)

    def test_known_failure_requires_the_scenario_to_explicitly_report_failure(self):
        with patch.dict(scenarios.KNOWN_FAILURES, {"fixture": ("#1", {"saved"})}):
            for incomplete in ({}, {"passed": None}, {"passed": 0}):
                with self.subTest(incomplete=incomplete), contextlib.redirect_stdout(io.StringIO()):
                    self.assertEqual(scenarios.exit_code("fixture", {
                        **incomplete, "locale": "en", "checks": {"saved": False},
                    }), 1)

    def test_a_files_item_seen_after_the_first_cut_survives_the_second_cut(self):
        for latter, kept in (({"cut-item"}, True), (set(), False)):
            with self.subTest(kept=kept):
                scenario = Mock(steps=[], info={})
                views = [
                    DataView(files={"cut-item"}), DataView(files=latter), DataView(files=latter),
                ]
                with (patch.object(scenarios, "read_data", side_effect=views),
                      patch.object(scenarios, "qmp_command"),
                      patch.object(scenarios.time, "sleep")):
                    checks = scenarios.power_cut(scenario)
                self.assertIs(checks["Files item on Data after first cut stays saved"], kept)

    def test_a_note_seen_after_the_second_cut_survives_the_last_boot(self):
        saved = Note("cut note", "cut body", False, 1)
        for latter, kept in (({"id": saved}, True), ({}, False)):
            with self.subTest(kept=kept):
                scenario = Mock(steps=[], info={})
                views = [
                    DataView(), DataView(notes={"id": saved}), DataView(notes=latter),
                ]
                with (patch.object(scenarios, "read_data", side_effect=views),
                      patch.object(scenarios, "qmp_command"),
                      patch.object(scenarios.time, "sleep")):
                    checks = scenarios.power_cut(scenario)
                self.assertIs(checks["note on Data after second cut stays saved"], kept)

    def test_a_note_first_seen_at_the_last_boot_still_requires_the_complete_body(self):
        for note, correct in (
            (None, True),
            (Note("cut note", "cut body", False, 1), True),
            (Note("cut note", "cut", False, 1), False),
        ):
            with self.subTest(note=note):
                scenario = Mock(steps=[], info={})
                views = [DataView(), DataView(), DataView(notes={"id": note} if note else {})]
                with (patch.object(scenarios, "read_data", side_effect=views),
                      patch.object(scenarios, "qmp_command"),
                      patch.object(scenarios.time, "sleep")):
                    checks = scenarios.power_cut(scenario)
                self.assertIs(checks["note cut after saving is whole or absent"], correct)

    def test_failed_fsck_cannot_supply_a_free_block_count(self):
        with tempfile.TemporaryDirectory() as tmp:
            image = Path(tmp) / "data.raw"
            image.write_bytes(FIXTURE)
            with (patch.object(scenarios.subprocess, "run", return_value=Mock(returncode=4)),
                  patch.object(scenarios, "free_blocks", return_value=1) as count):
                with self.assertRaisesRegex(scenarios.DataError, "e2fsck exit 4"):
                    scenarios.free_blocks_after_run(image)
            count.assert_not_called()
            self.assertEqual(image.read_bytes(), FIXTURE)

    def test_notes_confirmed_before_space_recovery_are_not_lost(self):
        original = Note("full note", "written when data was almost full", False, 2)
        for notes, kept in (({"id": original}, True), ({}, False)):
            with self.subTest(kept=kept):
                scenario = Mock(steps=[], info={})
                scenario.boot.return_value.lines.return_value = []
                with (patch.object(scenarios, "reserved_blocks", return_value=4),
                      patch.object(scenarios, "ext4_internal_reserve", return_value=2),
                      patch.object(scenarios, "fill_data", return_value=([], [])),
                      patch.object(scenarios, "free_blocks", return_value=0),
                      patch.object(scenarios, "free_blocks_after_run", return_value=0),
                      patch.object(scenarios, "free_space", return_value=[]),
                      patch.object(scenarios, "read_data", side_effect=[
                          DataView(notes={"id": original}), DataView(notes=notes),
                      ])):
                    checks = scenarios.data_full(scenario)
                self.assertIs(checks["note on Data before freeing space stays saved"], kept)

    def test_saves_must_leave_the_blocks_that_the_next_start_needs(self):
        for left, kept in ((400, True), (399, False)):
            with self.subTest(left=left):
                scenario = Mock(steps=[], info={})
                scenario.boot.return_value.lines.return_value = []
                with (patch.object(scenarios, "reserved_blocks", return_value=400),
                      patch.object(scenarios, "ext4_internal_reserve", return_value=200),
                      patch.object(scenarios, "fill_data", return_value=([], [])) as fill,
                      patch.object(scenarios, "free_blocks", return_value=0),
                      patch.object(scenarios, "free_blocks_after_run", return_value=left),
                      patch.object(scenarios, "free_space", return_value=[]),
                      patch.object(scenarios, "read_data", return_value=DataView())):
                    checks = scenarios.data_full(scenario)
                self.assertEqual(fill.call_args_list[0], call(scenario.data, keep_free=600))
                self.assertIs(checks["the user's saves leave the reserved blocks"], kept)

    def test_a_refused_save_needs_the_request_the_shortage_and_the_missing_item(self):
        every = {f"full-item-{number}" for number in range(1, 5)}
        text = "nagi-init: Files found no room for a new item; Data has{} blocks left for app saves"
        report = "[   41.2] " + text.format(" 15") + "\r"
        other = text.format("")
        # Any refused save near the limit used to write this, whatever the reason.
        unspecific = "nagi-init: Files save refused; Data has 3 blocks left for app saves"
        for started, files, lines, refused in (
            (True, every - {"full-item-4"}, ["boot", report], True),
            (True, set(), [report], True),
            # No item, but nothing shows that a request reached PID 1.
            (True, set(), [], False),
            (True, set(), [other], False),
            (True, set(), [unspecific], False),
            (True, set(), [text.format(" 0")], True),
            (True, set(), [text.format(" 16")], False),
            (True, every, [report], False),
            (False, set(), [report], False),
        ):
            with self.subTest(started=started, files=files, lines=lines):
                scenario = Mock(steps=[], info={})
                scenario.try_start.return_value = started
                filled, later = Mock(), Mock()
                filled.lines.return_value = lines
                # A report from another boot must not count.
                later.lines.return_value = [report]
                scenario.boot.side_effect = [later, filled, later, later, later]
                with (patch.object(scenarios, "reserved_blocks", return_value=400),
                      patch.object(scenarios, "ext4_internal_reserve", return_value=200),
                      patch.object(scenarios, "fill_data", return_value=([], [])),
                      patch.object(scenarios, "free_blocks", return_value=0),
                      patch.object(scenarios, "free_blocks_after_run", return_value=600),
                      patch.object(scenarios, "free_space", return_value=[]),
                      patch.object(scenarios, "read_data", return_value=DataView(files=files))):
                    checks = scenarios.data_full(scenario)
                self.assertIs(checks["a save request was refused at the limit"], refused)

    def test_data_must_be_filled_just_to_the_limit_of_app_saves(self):
        for filled_to, expected in ((601, False), (600, True), (584, True), (583, False)):
            with self.subTest(filled_to=filled_to):
                scenario = Mock(steps=[], info={})
                scenario.boot.return_value.lines.return_value = []
                with (patch.object(scenarios, "reserved_blocks", return_value=400),
                      patch.object(scenarios, "ext4_internal_reserve", return_value=200),
                      patch.object(scenarios, "fill_data", return_value=([], [])),
                      patch.object(scenarios, "free_blocks", side_effect=(filled_to, 0)),
                      patch.object(scenarios, "free_blocks_after_run", return_value=600),
                      patch.object(scenarios, "free_space", return_value=[]),
                      patch.object(scenarios, "read_data", return_value=DataView())):
                    checks = scenarios.data_full(scenario)
                self.assertIs(
                    checks["Data was filled just to the limit of app saves"], expected)
                self.assertEqual(scenario.info["Data free blocks after filling"], filled_to)

    def test_making_room_in_minagi_needs_the_deletion_both_saves_and_both_starts(self):
        path = "/profile-files-v1/profile_a/root/large-archive-01"
        kept = {"kept": Note("kept note", "kept body", False, 1)}
        final = {**kept, "new": Note("after cleanup", "saved again", False, 1)}
        for changed, failed in (
            ({}, set()),
            ({"trash": {"1-1"}}, {"the large item is gone"}),
            ({"saved": set()}, {"saving works after the deletion"}),
            ({"last": kept}, {"saving works after the next start"}),
            ({"starts": (True, False), "last": kept},
             {"starts again after the deletion", "saving works after the next start"}),
            ({"repairs": ["inode"]}, {"no file system damage"}),
        ):
            with self.subTest(failed=failed):
                scenario = Mock(steps=[], info={})
                scenario.try_start.side_effect = changed.get("starts", (True, True))
                views = (
                    DataView(notes=kept, files=changed.get("saved", {"after-delete"}),
                             trash=changed.get("trash", set()),
                             repairs=changed.get("repairs", [])),
                    DataView(notes=changed.get("last", final), files={"after-delete"}),
                )
                with (patch.object(scenarios, "fill_data", return_value=([path], [])),
                      patch.object(scenarios, "free_blocks", return_value=0),
                      patch.object(scenarios, "files_delete_prompt", return_value=True),
                      patch.object(scenarios, "read_data", side_effect=views)):
                    checks = scenarios.data_full_delete(scenario)
                self.assertEqual({name for name, ok in checks.items() if not ok}, failed)

    def test_making_room_stops_unless_the_confirmation_names_the_large_item(self):
        path = "/profile-files-v1/profile_a/root/large-archive-01"
        scenario = Mock(steps=[], info={})
        scenario.try_start.return_value = True
        with (patch.object(scenarios, "fill_data", return_value=([path], [])),
              patch.object(scenarios, "free_blocks", return_value=0),
              patch.object(scenarios, "files_delete_prompt", return_value=False),
              patch.object(scenarios, "read_data") as read):
            with self.assertRaisesRegex(scenarios.FlowError, "expected the large item"):
                scenarios.data_full_delete(scenario)
        read.assert_not_called()

    def test_files_confirmed_before_space_recovery_are_not_lost(self):
        for files, kept in (({"full-item-1"}, True), (set(), False)):
            with self.subTest(kept=kept):
                scenario = Mock(steps=[], info={})
                scenario.boot.return_value.lines.return_value = []
                with (patch.object(scenarios, "reserved_blocks", return_value=4),
                      patch.object(scenarios, "ext4_internal_reserve", return_value=2),
                      patch.object(scenarios, "fill_data", return_value=([], [])),
                      patch.object(scenarios, "free_blocks", return_value=0),
                      patch.object(scenarios, "free_blocks_after_run", return_value=0),
                      patch.object(scenarios, "free_space", return_value=[]),
                      patch.object(scenarios, "read_data", side_effect=[
                          DataView(files={"full-item-1"}), DataView(files=files),
                      ])):
                    checks = scenarios.data_full(scenario)
                self.assertIs(checks["Files items on Data before freeing space stay saved"], kept)

    def test_deleted_note_does_not_count_as_a_saved_typing_result(self):
        scenario = Mock(info={})
        view = DataView(notes={"id": Note("title", "body", True, 2)})
        checks = scenarios.typed_checks(
            scenario, view, DataView(), "32 keys/s",
            {"title": "title", "body": "body", "event": "event", "name": "name"},
        )
        self.assertIs(checks["at 32 keys/s: one new note saved"], False)
        self.assertIs(checks["at 32 keys/s: note body whole"], False)

    def test_incomplete_key_timing_records_do_not_prove_the_queue_kept_up(self):
        complete = [(0.0, 0.002), (0.020, 0.022)]
        self.assertTrue(scenarios.sends_keep_up(complete, "ab", 7))
        for sends in ([], complete[:1], [*complete, (0.040, 0.042)]):
            self.assertFalse(scenarios.sends_keep_up(sends, "ab", 7))

    def test_inverted_and_nonfinite_key_timestamps_do_not_count_as_evidence(self):
        for sends in (
            [(0.0, 0.002), (0.020, 0.001)],
            [(0.0, 0.002), (float("inf"), float("inf"))],
            [(float("nan"), 0.002), (0.020, 0.022)],
        ):
            with self.subTest(sends=sends):
                self.assertFalse(scenarios.sends_keep_up(sends, "ab", 7))

    def test_edits_requires_the_unlock_frame_after_sign_out(self):
        for frame, signed_out in ((b"unlock", True), (b"desktop", False)):
            with self.subTest(signed_out=signed_out):
                scenario = Mock(password="fixture-password", evidence={}, info={})
                scenario.evidence = dict.fromkeys((
                    "note moved to the trash before the restore", "event saved before it was deleted",
                    "a-restore moved to the trash", "0-trash created before it was moved to the trash",
                    "0-trash moved to the trash",
                ), True)
                scenario.shot.side_effect = lambda _guest, name, _step: (
                    b"unlock" if name == "unlock" else frame
                )
                with patch.object(scenarios, "read_data", return_value=DataView()):
                    checks = scenarios.edits(scenario)
                self.assertIs(checks["signed out before reboot"], signed_out)

    def test_edits_requires_observed_old_revisions_to_survive_under_the_same_id(self):
        def view(object_id, records):
            index = b"NAGI-PROFILE-NOTES\0\x01" + struct.pack(">I", len(records))
            for number, title, body in records:
                index += profile_record(object_id, number, title, body)
            history = [note for _, note in parse_notes(index)]
            key = f"{object_id:016x}"
            return DataView(notes={key: history[-1]}, history={key: history})

        initial = (1, "draft title", b"")
        original = (2, "draft title", b"<!--nagi:block-id=0000000000000002-->\nfirst body")
        changed_id = (2, "draft title", b"<!--nagi:block-id=0000000000000003-->\nfirst body")
        updated = (3, "Edited title", b"edited body")
        old = view(1, [initial, original])
        rewritten = view(1, [initial, changed_id, updated])
        self.assertEqual(old.note("draft title"), rewritten.history["0000000000000001"][1])
        cases = (
            ("preserved", old, view(1, [initial, original, updated]), True),
            ("changed block ID", old, rewritten, False),
            ("missing", old, view(1, [(1, "draft title", original[2]),
                                      (2, "Edited title", updated[2])]), False),
            ("replaced ID", old, view(2, [initial, original, updated]), False),
            ("unobserved", DataView(), view(1, [initial, original, updated]), False),
        )
        for label, before, final, expected in cases:
            with self.subTest(label=label):
                scenario = Mock(password="fixture-password", info={})
                scenario.peek.side_effect = lambda _name, check: check(before)
                with patch.object(scenarios, "read_data", return_value=final):
                    checks = scenarios.edits(scenario)
                self.assertIs(checks["original note revisions unchanged after edit and reboot"], expected)

    def test_edit_restore_requires_an_explicit_intermediate_observation(self):
        for recorded in (None, False, "unobserved", True):
            with self.subTest(recorded=recorded):
                scenario = Mock(password="fixture-password", evidence={}, info={})
                if recorded is not None:
                    scenario.evidence["note moved to the trash before the restore"] = recorded
                view = DataView(
                    notes={"id": Note("restore note", "kept", False, 3)},
                    history={"id": [Note("restore note", "kept", True, 2)]},
                )
                with patch.object(scenarios, "read_data", return_value=view):
                    checks = scenarios.edits(scenario)
                self.assertIs(checks["restored note kept"], recorded is True)

    def test_edit_reboot_reports_filesystem_damage_even_if_the_objects_are_readable(self):
        for repairs, clean in (([], True), (["fixture: inode repaired"], False)):
            with self.subTest(clean=clean):
                scenario = Mock(password="fixture-password", evidence={}, info={})
                view = DataView(files={"z-renamed"}, repairs=repairs)
                with patch.object(scenarios, "read_data", return_value=view):
                    checks = scenarios.edits(scenario)
                self.assertIs(checks["item renamed"], True)
                self.assertIs(checks["no file system damage after edits"], clean)
