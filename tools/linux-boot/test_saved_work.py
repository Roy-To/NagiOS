"""Host checks for the saved-work scenario. No guest is started."""

import hashlib
import shutil
import struct
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock

import run_main_image_scenarios as scenarios
import saved_work as work
from home_search_frames import DANGER, PRIMARY, SURFACE, load_glyphs, text_pixels
from main_image_data import (
    DataError, INDEX_RECORD_HEADER, PROFILE_NOTES_MAGIC, SNAPSHOT_HEADER, SNAPSHOT_MAGIC, parse_notes,
)
from main_image_evidence import SECOND_PROFILE_READY
from test_main_image_scenarios import search_prompt_frame, search_reply_frame
from test_run_main_audit_checks import profile_record

PROFILE = "profile_fixture"
NEIGHBOUR = "profile_second"
ROOT = f"/profile-files-v1/{PROFILE}/root"
STORE = f"/profile-notes-v1/{PROFILE}/objects/0123456789abcdef"
SOURCE_COMMIT = "1" * 40


def snapshot(*records, revision=3):
    index = PROFILE_NOTES_MAGIC + struct.pack(">I", len(records)) + b"".join(records)
    return SNAPSHOT_HEADER.pack(SNAPSHOT_MAGIC, revision, len(index)) + index


def note(number, body, title=work.TITLE):
    return profile_record(7, number, title, b"<!--nagi:block-id=a44b-->\n" + body.encode() + b"\n")


def notes_frame(text, warning=work.WARNINGS["en"]):
    """The card of the Notes surface with the body field and, below it, a warning."""
    pixels = bytearray(SURFACE * 320 * 200)
    for top, line, color in ((42, text, PRIMARY), *(
            (93 + 14 * row, line, DANGER) for row, line in enumerate(warning))):
        for x, y in text_pixels(load_glyphs(), line)[1]:
            at = ((top + y) * 320 + 28 + x) * 3
            pixels[at:at + 3] = color
    return b"P6\n320 200\n255\n" + bytes(pixels)


def matched(name):
    return search_reply_frame((154, "Top search results"), (166, name))


class SaveRefusedFrameTests(unittest.TestCase):
    def test_needs_the_whole_warning_and_exactly_the_typed_text(self):
        text = work.BODY + work.TYPED
        for locale, warning in work.WARNINGS.items():
            self.assertTrue(work.save_refused_visible(notes_frame(text, warning), locale, text))
        for frame in (
            b"invalid",
            notes_frame(text, ()),
            notes_frame(text, work.WARNINGS["en"][:1]),
            notes_frame(work.BODY),
            notes_frame(text + "x"),
            notes_frame(""),
        ):
            self.assertFalse(work.save_refused_visible(frame, "en", text))


class LongerHistoryTests(unittest.TestCase):
    def test_keeps_saved_records_and_repeats_only_the_newest_text(self):
        original = snapshot(note(1, "draft"), note(2, work.BODY))
        longer = work.longer_history(original, 20_000)
        self.assertGreaterEqual(len(longer), 20_000)
        before, after = parse_notes(original), parse_notes(longer)
        digests = [item.stored_record_sha256 for _, item in after]
        self.assertEqual(digests[:2], [item.stored_record_sha256 for _, item in before])
        self.assertEqual([item.revision for _, item in after], list(range(1, len(after) + 1)))
        self.assertEqual({(item.title, item.body) for _, item in after[1:]}, {(work.TITLE, work.BODY)})

    def test_an_added_record_is_what_the_writer_stores(self):
        longer = work.longer_history(snapshot(note(1, work.BODY)), 700)
        self.assertTrue(longer.endswith(note(2, work.BODY)))

    def test_rejects_other_stores(self):
        other = profile_record(8, 1, "other", b"<!--nagi:block-id=a44b-->\nx\n")
        for store in (snapshot(), snapshot(note(1, "a"), other), b"not a store"):
            with self.subTest(store=store[:20]), self.assertRaises(DataError):
                work.longer_history(store, 1_000)


class SavedWorkImageTests(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.scratch = Path(scratch.name)
        tree = self.scratch / "tree"
        (tree / ROOT[1:]).mkdir(parents=True)
        hidden = tree / "profile-files-v1" / NEIGHBOUR / "root" / work.HIDDEN
        hidden.parent.mkdir(parents=True)
        hidden.write_bytes(b"neighbour\n")
        hidden.chmod(0o600)
        store = tree / STORE[1:]
        store.parent.mkdir(parents=True)
        store.write_bytes(snapshot(note(1, work.BODY)))
        store.chmod(0o600)
        self.data = self.scratch / "data.raw"
        subprocess.run(["mke2fs", "-q", "-F", "-t", "ext4", "-d", str(tree), str(self.data), "32M"],
                       check=True, capture_output=True)
        self.edit(f"sif {STORE} uid 0", f"sif {STORE} gid 0")

    def edit(self, *commands):
        scenarios.debugfs(self.data, *commands, write=True)

    def identify(self, path, number, version=1):
        value = self.scratch / "identity"
        value.write_bytes(bytes([version]) + bytes([number]) * 16)
        self.edit(f'ea_set -f {value} "{ROOT}/{path}" {work.IDENTITY_ATTRIBUTE}')

    def save(self, *records):
        value = self.scratch / "store"
        value.write_bytes(snapshot(*records))
        self.replace_store(value)

    def replace_store(self, value):
        self.edit(f"rm {STORE}", f'write "{value}" {STORE}', f"sif {STORE} uid 0",
                  f"sif {STORE} gid 0", f"sif {STORE} mode 0100600")

    def test_reads_identities_and_rejects_bad_or_missing_ones(self):
        self.edit(f'mkdir "{ROOT}/b-twin copy"', f"mkdir {ROOT}/plain", f"mkdir {ROOT}/bad")
        self.identify("b-twin copy", 5)
        self.assertEqual(work.read_identities(self.data, PROFILE, ("b-twin copy", "plain")),
                         {"b-twin copy": "05" * 16, "plain": None})
        for path in ("bad", "absent"):
            if path == "bad":
                self.identify(path, 5, version=2)
            with self.subTest(path=path), self.assertRaises(DataError):
                work.read_identities(self.data, PROFILE, (path,))

    def run_scenario(self, *, locale="en", frames=(), moved_id=4, twin_id=3, on_refusal=None,
                     again=work.BODY + work.AFTER, exit_codes=(0, 0, 0, 0),
                     unregistered=None):
        empty = search_reply_frame((166, "No matching files or folders"))
        shown = {
            "create-prompt": search_prompt_frame(), "create-prompt-allow": search_prompt_frame(156),
            "create-prompt-closed": empty, "created-match": matched(work.SOURCE),
            "change-prompt": search_prompt_frame(), "change-prompt-allow": search_prompt_frame(156),
            "change-prompt-closed": empty,
            "moved-match": matched(f"{work.PARENT}/{work.MOVED}"),
            "old-name": empty, "neighbour-name": empty, "unknown-name": empty,
            "save-refused": notes_frame(work.BODY + work.TYPED), **dict(frames),
        }
        s = Mock(locale=locale, data=self.data, info={}, bundle=Path("bundle"))

        def shot(_guest, name, _step, *, expected_frame=None):
            if expected_frame is not None and not expected_frame(shown[name]):
                raise scenarios.FlowError("screen did not settle before the capture deadline")
            return shown.get(name, b"")

        def typed(text):
            # The index pass after the first search gives every entry its ID.
            if text == work.SOURCE and not self.created:
                self.created = True
                self.edit(*(f'mkdir "{ROOT}/{name}"' for name in
                            (work.PARENT, work.TWIN, f"{work.TWIN} copy", work.SOURCE)))
                for number, name in ((1, work.PARENT), (2, work.TWIN), (twin_id, f"{work.TWIN} copy"),
                                     (4, work.SOURCE)):
                    self.identify(name, number)

        def change():
            self.edit(f"rmdir {ROOT}/{work.SOURCE}", f"mkdir {ROOT}/{work.PARENT}/{work.MOVED}")
            self.identify(f"{work.PARENT}/{work.MOVED}", moved_id)

        def save_again():
            store = self.scratch / "current"
            scenarios.debugfs(self.data, f"dump {STORE} {store}")
            saved = store.read_bytes()
            count = len(parse_notes(saved))
            payload = saved[SNAPSHOT_HEADER.size + len(PROFILE_NOTES_MAGIC) + 4:]
            index = (PROFILE_NOTES_MAGIC + struct.pack(">I", count + 1) + payload
                     + note(count + 1, again))
            store.write_bytes(SNAPSHOT_HEADER.pack(SNAPSHOT_MAGIC, 4, len(index)) + index)
            self.replace_store(store)

        self.created = False
        guests = []
        for phase, code, at_stop in zip(work.PHASES, exit_codes, (None, change, on_refusal, save_again)):
            guest = Mock()
            guest.lines.return_value = [] if phase == unregistered else [f"[1.0] {SECOND_PROFILE_READY}"]
            guest.boot_media.return_value = ["system", "data"]
            guest.process.returncode = code
            guest.stop.side_effect = at_stop
            guest.type.side_effect = typed
            guests.append(guest)
        s.boot.side_effect = guests
        s.shot.side_effect = shot
        return s, guests

    def test_four_boots_pass_and_publish_only_fixed_evidence(self):
        s, guests = self.run_scenario()
        checks = scenarios.SCENARIOS["saved-work"](s)
        self.assertEqual(checks, dict.fromkeys(work.CHECKS, True))
        for guest in guests:
            guest.stop.assert_called_once_with()
        self.assertEqual(s.register.call_count, 1)
        self.assertEqual(s.verify_data_identity.call_count, 4)
        space = s.info["Notes save space"]
        self.assertGreater(space["Notes store bytes"], space["free bytes before the save"])

        raw = {"scope": "development_guest", "scenario": "saved-work", "source": SOURCE_COMMIT,
               "passed": True, "release_accepted": False, "checks": checks,
               "recorded": {**s.info, "private": "/tmp/fixture.raw"}}
        public = scenarios.files_public_result("saved-work", SOURCE_COMMIT, raw)
        self.assertTrue(public["passed"])
        self.assertEqual(public["save_space"], space)
        self.assertEqual(set(public["frame_sha256"]), set(work.FRAMES))
        self.assertNotIn("fixture.raw", str(public))
        media, frames = s.info["Saved work boot media"], s.info["Saved work frames"]
        for name, invalid in (
            ("Saved work boot media", {**media, "no_space": ["system"]}),
            ("Saved work frames", {**frames, "save-refused": "/tmp/fixture.raw"}),
            ("Saved work frames", {key: frames[key] for key in work.FRAMES[1:]}),
            ("Notes save space", {**space, "free bytes after the refused save": space["Notes store bytes"]}),
            ("Notes save space", None),
        ):
            with self.subTest(name=name, invalid=invalid):
                public = scenarios.files_public_result("saved-work", SOURCE_COMMIT, {
                    **raw, "recorded": {**raw["recorded"], name: invalid}})
                self.assertFalse(public["passed"])
                self.assertNotIn("boot_media", public)
                self.assertNotIn("fixture.raw", str(public))

    def failed(self, s):
        return [name for name, passed in scenarios.SCENARIOS["saved-work"](s).items() if not passed]

    def test_a_new_identity_after_the_move_fails(self):
        s, _ = self.run_scenario(moved_id=9)
        self.assertEqual(self.failed(s), [work.CHECKS[0]])

    def test_a_duplicate_that_shares_an_identity_fails(self):
        s, _ = self.run_scenario(twin_id=2)
        self.assertEqual(self.failed(s), [work.CHECKS[1]])

    def test_any_difference_between_hidden_and_unknown_names_fails(self):
        empty = search_reply_frame((166, "No matching files or folders"))
        changed = bytearray(empty)
        changed[15 + 3 * (320 * 5 + 5)] ^= 1
        s, _ = self.run_scenario(frames={"neighbour-name": bytes(changed)})
        self.assertEqual(self.failed(s), [work.CHECKS[4]])

    def test_a_shown_hidden_name_or_a_missing_warning_stops_the_run(self):
        for stage, frame in (
            ("neighbour-name", matched(work.HIDDEN)),
            ("old-name", matched(work.SOURCE)),
            ("change-prompt", matched(work.MOVED)),
            ("save-refused", notes_frame(work.BODY + work.TYPED, ())),
        ):
            with self.subTest(stage=stage):
                shutil.copyfile(self.data, self.scratch / "original")
                s, guests = self.run_scenario(frames={stage: frame})
                with self.assertRaisesRegex(scenarios.FlowError, f"evidence at {stage}$"):
                    scenarios.SCENARIOS["saved-work"](s)
                self.assertNotIn("Saved work frames", s.info)
                self.assertEqual(sum(guest.stop.called for guest in guests), s.boot.call_count)
                shutil.copyfile(self.scratch / "original", self.data)

    def test_a_refused_save_that_changed_data_fails(self):
        s, _ = self.run_scenario(on_refusal=lambda: self.save(note(1, work.BODY), note(2, "other")))
        # Data then has room again, so the refusal had another cause.
        with self.assertRaisesRegex(DataError, "room for the save"):
            scenarios.SCENARIOS["saved-work"](s)

        def append_revision():
            store = self.scratch / "current"
            scenarios.debugfs(self.data, f"dump {STORE} {store}")
            saved = bytearray(store.read_bytes())
            # Change the last record in place: same size, other text.
            count = len(parse_notes(bytes(saved)))
            last = note(count, "lost body")
            self.assertEqual(len(last), len(note(count, work.BODY)))
            saved[-len(last):] = last
            store.write_bytes(saved)
            self.replace_store(store)

        self.setUp()
        s, _ = self.run_scenario(on_refusal=append_revision)
        self.assertIn(work.CHECKS[6], self.failed(s))

    def test_a_later_save_must_hold_the_new_text(self):
        s, _ = self.run_scenario(again=work.BODY)
        self.assertEqual(self.failed(s), [work.CHECKS[7]])

    def test_an_unclean_guest_exit_stops_the_run(self):
        s, _ = self.run_scenario(exit_codes=(0, 1, 0, 0))
        with self.assertRaisesRegex(scenarios.FlowError, "change did not stop cleanly"):
            scenarios.SCENARIOS["saved-work"](s)
        self.assertEqual(s.boot.call_count, 2)

    def test_a_boot_without_the_second_profile_stops_the_run(self):
        for boot, phase in enumerate(work.PHASES[:2], 1):
            shutil.copyfile(self.data, self.scratch / "original")
            with self.subTest(phase=phase):
                s, _ = self.run_scenario(unregistered=phase)
                with self.assertRaisesRegex(scenarios.FlowError, f"{phase} did not register"):
                    scenarios.SCENARIOS["saved-work"](s)
                self.assertEqual(s.boot.call_count, boot)
            shutil.copyfile(self.scratch / "original", self.data)

    def test_the_two_profiles_are_told_apart_by_the_hidden_file(self):
        self.assertEqual(work.owner_and_neighbour(self.data), (PROFILE, NEIGHBOUR))
        hidden = f"/profile-files-v1/{NEIGHBOUR}/root/{work.HIDDEN}"
        body = self.scratch / "hidden"
        body.write_bytes(b"neighbour\n")
        for change in (
            (f"rm {hidden}",),
            (f"write {body} {hidden}", f"sif {hidden} mode 0100600",
             f"write {body} {ROOT}/{work.HIDDEN}", f"sif {ROOT}/{work.HIDDEN} mode 0100600"),
            (f"rm {ROOT}/{work.HIDDEN}", "mkdir /profile-files-v1/profile_third"),
        ):
            self.edit(*change)
            with self.subTest(change=change), self.assertRaisesRegex(DataError, "second Profile"):
                work.owner_and_neighbour(self.data)

    def test_japanese_is_refused_before_a_boot(self):
        s, _ = self.run_scenario(locale="ja")
        with self.assertRaisesRegex(scenarios.FlowError, "English"):
            scenarios.SCENARIOS["saved-work"](s)
        s.boot.assert_not_called()


if __name__ == "__main__":
    unittest.main()
