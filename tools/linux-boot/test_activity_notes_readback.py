"""Host-only checks of the development Activity reader."""
import hashlib
import io
import json
import struct
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from unittest.mock import Mock, patch
from pathlib import Path

from activity_notes_readback import (
    ACTIVITY_ACTION_MAGIC, ACTIVITY_MAGIC, ACTIVITY_ROW, ActivityReference,
    notes_activity_observations, read_activity_and_notes, read_activity_reference,
)
from main_image_data import DataError, PROFILE_NOTES_MAGIC, SNAPSHOT_HEADER, SNAPSHOT_MAGIC
from test_run_main_audit_checks import profile_record


def deleted_record(record: bytes) -> bytes:
    object_id, revision, _ = struct.unpack_from(">QQI", record)
    header, body = record[20:].split(b"\n---\n", 1)
    metadata = b"\n".join(
        line for line in header.split(b"\n") if not line.startswith(b"document-sha256:")
    ) + b"\n"
    metadata = metadata.replace(b"deleted: false\n", b"deleted: true\n", 1)
    digest = hashlib.sha256(metadata + b"---\n" + body).hexdigest().encode("ascii")
    payload = metadata + b"document-sha256: " + digest + b"\n---\n" + body
    return struct.pack(">QQI", object_id, revision, len(payload)) + payload


class ActivityReadbackTests(unittest.TestCase):
    def test_reads_only_the_owner_reserved_snapshot_in_journal_order(self):
        with tempfile.TemporaryDirectory() as scratch:
            profile = Path(scratch) / "profile_fixture"
            objects = profile / "objects"
            objects.mkdir(parents=True)
            marker = profile / "reservation.v1"
            marker.write_bytes(
                b"NAGI-ACTIVITY-PROFILE-1\n0000000000000001\nprofile_fixture\n"
                b"principal\n0000000000000002\n"
            )
            first = ACTIVITY_ROW.pack(1, 5, 1, 11, 20, 0)
            latest = ACTIVITY_ROW.pack(1, 6, 1, 12, 10, 0)

            def store(payload, revision=1):
                return SNAPSHOT_HEADER.pack(SNAPSHOT_MAGIC, revision, len(payload)) + payload

            snapshot = objects / "snapshot-0000000000000002"
            snapshot.write_bytes(store(ACTIVITY_MAGIC + first + latest))
            (objects / "snapshot-0000000000000003").write_bytes(store(ACTIVITY_MAGIC + first))
            reference = read_activity_reference(profile)
            self.assertEqual((reference.event_id, reference.notes_target), (2, "000000000000000c"))
            self.assertEqual(reference.object_id, "0000000000000002")
            snapshot.write_bytes(store(ACTIVITY_MAGIC + first + latest, revision=2))
            changed = read_activity_reference(profile)
            self.assertEqual(changed.event_id, reference.event_id)
            self.assertEqual(changed.notes_target, reference.notes_target)
            self.assertNotEqual(changed, reference)

            snapshot.write_bytes(store(ACTIVITY_ACTION_MAGIC + first + b"\x00" + latest + b"\x01"))
            upgraded = read_activity_reference(profile)
            self.assertEqual((upgraded.event_id, upgraded.notes_target), (1, "000000000000000b"))
            self.assertNotEqual(upgraded.snapshot_digest, reference.snapshot_digest)
            snapshot.write_bytes(store(ACTIVITY_ACTION_MAGIC + first + b"\x01" + latest + b"\x00"))
            resumed = read_activity_reference(profile)
            self.assertEqual((resumed.event_id, resumed.notes_target), (2, "000000000000000c"))
            snapshot.write_bytes(store(ACTIVITY_ACTION_MAGIC + first + b"\x01"))
            with self.assertRaisesRegex(DataError, "no ordinary Notes edit"):
                read_activity_reference(profile)

            for malformed in (
                store(ACTIVITY_MAGIC + first, 0),
                store(b"UNKNOWN1" + first),
                store(ACTIVITY_ACTION_MAGIC + first + b"\x02"),
                store(ACTIVITY_ACTION_MAGIC + (first + b"\x01") * 129),
                store(ACTIVITY_MAGIC + first[:-1]),
                store(ACTIVITY_MAGIC + ACTIVITY_ROW.pack(1, 6, 1, 0, 10, 0)),
                store(ACTIVITY_MAGIC + ACTIVITY_ROW.pack(1, 6, 1, 12, 10, 1_000_000_000)),
                store(ACTIVITY_MAGIC + first * 129),
            ):
                snapshot.write_bytes(malformed)
                with self.assertRaises(DataError):
                    read_activity_reference(profile)
            snapshot.write_bytes(store(ACTIVITY_MAGIC + first + latest))
            original_marker = marker.read_bytes()
            for invalid_marker in (
                original_marker.replace(b"\n", b"\r\n"),
                original_marker.replace(b"principal", b"invalid principal"),
            ):
                marker.write_bytes(invalid_marker)
                with self.assertRaises(DataError):
                    read_activity_reference(profile)
            marker.write_bytes(original_marker)
            snapshot.rename(objects / "retained-reserved-snapshot")
            with self.assertRaises(DataError):
                read_activity_reference(profile)

    def test_reference_requires_the_edited_live_note_and_an_independent_comparison_note(self):
        with tempfile.TemporaryDirectory() as scratch:
            tree = Path(scratch)
            activity = tree / "profile-activity-v1/profile_fixture"
            notes = tree / "profile-notes-v1/profile_fixture"
            for profile, heading, object_id in (
                (activity, b"NAGI-ACTIVITY-PROFILE-1", "0000000000000002"),
                (notes, b"NAGI-NOTES-PROFILE-2", "0000000000000003"),
            ):
                (profile / "objects").mkdir(parents=True)
                (profile / "reservation.v1").write_bytes(
                    heading + b"\n0000000000000001\nprofile_fixture\nprincipal\n"
                    + object_id.encode("ascii") + b"\n"
                )

            def snapshot(payload):
                return SNAPSHOT_HEADER.pack(SNAPSHOT_MAGIC, 1, len(payload)) + payload

            activity_object = activity / "objects/snapshot-0000000000000002"
            activity_object.write_bytes(snapshot(
                ACTIVITY_MAGIC + ACTIVITY_ROW.pack(1, 6, 1, 12, 10, 0)
            ))

            def index(*records):
                return snapshot(PROFILE_NOTES_MAGIC + struct.pack(">I", len(records))
                                + b"".join(records))

            first = profile_record(12, 1, "Edited note", b"first body")
            edited = profile_record(12, 2, "Edited note", b"edited body")
            other = profile_record(13, 1, "Other note", b"other body")
            # Change the fixture's canonical field and regenerate its digest.
            tombstone = deleted_record(edited)
            reserved = notes / "objects/0000000000000003"
            unchecked = notes / "objects/0000000000000004"
            unchecked.write_bytes(index(first, edited, other))

            def check():
                reference, matches = read_activity_and_notes(
                    tree, "Edited note", "edited body", "Other note",
                )
                self.assertEqual(reference.notes_target, "000000000000000c")
                return matches

            reserved.write_bytes(index(first, edited, other))
            self.assertTrue(check())
            for invalid in (
                index(first, other),
                index(first, edited),
                index(first, edited, profile_record(13, 1, "Unrelated note", b"other body")),
                index(first, profile_record(12, 2, "Edited note", b"wrong body"), other),
                index(first, tombstone, other),
            ):
                reserved.write_bytes(invalid)
                self.assertFalse(check())
            reserved.rename(reserved.with_name(".retained-reserved-notes"))
            with self.assertRaises(DataError):
                check()
            reserved.write_bytes(index(first, edited, other))
            marker = notes / "reservation.v1"
            marker.write_bytes(marker.read_bytes().replace(b"principal", b"other-principal"))
            with self.assertRaises(DataError):
                check()
            notes.rename(notes.with_name("profile_other"))
            with self.assertRaises(DataError):
                check()

    def test_disk_match_alone_cannot_claim_an_activity_ui_open(self):
        def observe(opened, *, search=b"search", comparison=b"other", disk=True):
            return notes_activity_observations(
                edited_note=b"edited", comparison_note=comparison,
                search_before_selection=search, opened_from_activity=opened,
                saved_reference_matches=disk,
            )

        self.assertTrue(all(observe(b"edited").values()))
        for outcome in (
            observe(b"search"),
            observe(b"other"),
            observe(b"edited", search=b"edited"),
            observe(b"edited", comparison=b"edited"),
            observe(b"edited", disk=False),
        ):
            self.assertFalse(all(outcome.values()))
        with self.assertRaises(DataError):
            observe(b"")

    def test_scenario_requires_stable_screen_and_stops_before_readback(self):
        from run_main_image_scenarios import notes_activity

        guest = Mock()
        screen_captures = iter((b"initial", b"original", b"after edit", b"comparison",
                                b"target", b"home", b"search", b"query",
                                b"selected", b"target"))
        guest.settle.side_effect = lambda _, **options: (
            b"pointer ready" if options.get("accept_unchanged") else next(screen_captures)
        )
        guest.run = Path("fixture-run")
        scenario = Mock(steps=[], output=Path("fixture-output"), data=Path("fixture-data"))
        scenario.boot.return_value = guest
        seen = []

        def readback(image, title, body, comparison, *, expected_identity):
            self.assertIsNone(expected_identity)
            self.assertEqual(
                (image, title, body, comparison),
                (scenario.data, "Activity target", "edited activity body", "Comparison note"),
            )
            guest.stop.assert_called_once_with()
            seen.append(True)
            return ActivityReference((b"owner",), "2", b"digest", 1, "12"), True

        with patch("run_main_image_scenarios.read_stopped_activity", side_effect=readback):
            self.assertTrue(all(notes_activity(scenario).values()))
        self.assertEqual(seen, [True])
        self.assertEqual(len(scenario.steps), 10)
        self.assertTrue(all(step["sha256"] for step in scenario.steps))
        self.assertTrue(all(call.kwargs["require_stable"] for call in guest.settle.call_args_list))
        guest.type.assert_any_call("activity")

    def write_sampled_frames(self, guest, frames):
        samples = iter(frames)

        def settle(path, *, accept_unchanged=False, require_stable):
            self.assertTrue(require_stable)
            frame = next(samples)
            if not accept_unchanged:
                path.write_bytes(frame)
            return frame

        guest.settle.side_effect = settle

    def test_reboot_requires_unchanged_reserved_reference_and_same_target_screen(self):
        from run_main_image_scenarios import notes_activity_reboot

        reference = ActivityReference((b"owner",), "2", b"digest", 1, "12")
        changed = reference._replace(snapshot_digest=b"updated")

        for after, reopened, notes_match, expected in (
            (reference, b"target", True, (True, True)),
            (changed, b"target", True, (False, True)),
            (reference, b"comparison", True, (True, False)),
            (reference, b"target", False, (True, False)),
        ):
            with (
                self.subTest(after=after, reopened=reopened, notes_match=notes_match),
                tempfile.TemporaryDirectory() as scratch,
            ):
                first = Mock(run=Path("first"))
                self.write_sampled_frames(first, (
                    b"initial", b"original", b"edited", b"comparison", b"target",
                    b"pointer", b"home", b"search", b"query", b"selection", b"target",
                ))
                second = Mock(run=Path("second"))
                self.write_sampled_frames(second, (
                    b"pointer", b"home", b"search", b"query", b"selection", reopened,
                ))
                for guest in (first, second):
                    guest.process.poll.return_value = None
                    guest.process.returncode = 0
                    guest.stop.return_value = True
                    guest.boot_media.return_value = ["system", "data"]
                scenario = Mock(steps=[], info={}, bundle=Path("fixed-bundle"),
                                output=Path(scratch), data=Path("same-data"))
                scenario.boot.side_effect = (first, second)
                captures = Mock(side_effect=((reference, True), (after, notes_match)))
                checks_at_stop = []

                def finish_guest():
                    checks_at_stop.append(scenario.verify_data_identity.call_count)
                    return True

                first.stop.side_effect = second.stop.side_effect = finish_guest

                def readback(image, title, body, comparison, *, expected_identity):
                    self.assertIs(expected_identity, scenario.data_identity)
                    self.assertEqual(
                        (image, title, body, comparison),
                        (scenario.data, "Activity target", "edited activity body", "Comparison note"),
                    )
                    first.stop.assert_called_once_with()
                    self.assertEqual(second.stop.call_count, captures.call_count)
                    self.assertGreater(scenario.verify_data_identity.call_count, checks_at_stop[-1])
                    return captures(image)

                with patch("run_main_image_scenarios.read_stopped_activity", side_effect=readback):
                    result = notes_activity_reboot(scenario)
                self.assertEqual(scenario.boot.call_count, 2)
                first.boot_media.assert_called_once_with(scenario.bundle)
                second.boot_media.assert_called_once_with(scenario.bundle)
                self.assertEqual(scenario.info["Activity reboot boot media"], {
                    "initial_boot": ["system", "data"],
                    "same_data_reboot": ["system", "data"],
                })
                checks = {
                    "before_input": scenario.verify_data_identity,
                    "before_publish": scenario.verify_data_identity,
                }
                scenario.register.assert_called_once_with(first, **checks)
                scenario.unlock.assert_called_once_with(first, "unlock-activity", **checks)
                scenario.try_start.assert_called_once_with(
                    second, "unlock-activity-reboot", "after the Activity edit", **checks,
                )
                second.stop.assert_called_once_with()
                self.assertEqual(captures.call_count, 2)
                self.assertEqual((
                    result["same reserved Activity event persists across two boots"],
                    result["retained Activity opens the edited Notes screen after reboot"],
                ), expected)

    def test_reboot_refuses_offline_readback_after_guest_or_data_failure(self):
        from run_main_image_scenarios import FlowError, notes_activity_reboot

        reference = ActivityReference((b"owner",), "2", b"digest", 1, "12")
        for boot in (1, 2):
            for failure in ("wrong media", "exited early", "failed stop",
                            "no quit acknowledgement", "replaced Data"):
                with self.subTest(boot=boot, failure=failure), tempfile.TemporaryDirectory() as scratch:
                    first = Mock(run=Path("first"))
                    self.write_sampled_frames(first, (
                        b"initial", b"original", b"edited", b"comparison", b"target",
                        b"pointer", b"home", b"search", b"query", b"selection", b"target",
                    ))
                    second = Mock(run=Path("second"))
                    self.write_sampled_frames(second, (
                        b"pointer", b"home", b"search", b"query", b"selection", b"target",
                    ))
                    guests = (first, second)
                    for guest in guests:
                        guest.process.poll.return_value = None
                        guest.process.returncode = 0
                        guest.stop.return_value = True
                        guest.boot_media.return_value = ["system", "data"]
                    scenario = Mock(steps=[], info={}, bundle=Path("fixed-bundle"),
                                    output=Path(scratch), data=Path("same-data"))
                    scenario.boot.side_effect = guests
                    failed = guests[boot - 1]
                    if failure == "wrong media":
                        error, message = FlowError, "unexpected boot media"
                        failed.boot_media.side_effect = FlowError(message)
                    elif failure == "exited early":
                        failed.process.poll.return_value = 0
                        error, message = FlowError, "exited before stop"
                    elif failure == "failed stop":
                        failed.process.returncode = -9
                        failed.stop.return_value = False
                        error, message = FlowError, "did not stop cleanly"
                    elif failure == "no quit acknowledgement":
                        failed.stop.return_value = False
                        error, message = FlowError, "did not stop cleanly"
                    else:
                        error, message = DataError, "original Data copy was replaced"
                        def stop_with_changed_data():
                            scenario.verify_data_identity.side_effect = DataError(message)
                            return True

                        failed.stop.side_effect = stop_with_changed_data

                    with (
                        patch("run_main_image_scenarios.read_stopped_activity",
                              return_value=(reference, True)) as readback,
                        self.assertRaisesRegex(error, message),
                    ):
                        notes_activity_reboot(scenario)
                    self.assertEqual(scenario.boot.call_count, boot)
                    self.assertEqual(readback.call_count, boot - 1)
                    failed.stop.assert_called_once_with()
                    if failure == "wrong media":
                        failed.boot_media.assert_called_once_with(scenario.bundle)
                        failed.keys.assert_not_called()
                        scenario.try_start.assert_not_called()

    def test_reboot_binds_stopped_data_copy_to_its_opened_inode(self):
        from activity_notes_readback import read_stopped_activity
        from run_main_image_scenarios import Scenario, notes_activity_reboot

        for replaced_boot in (1, 2):
            with self.subTest(boot=replaced_boot), tempfile.TemporaryDirectory() as scratch:
                root = Path(scratch)
                scenario = Scenario(root, root, "en", run=root)
                scenario.data.write_bytes(b"verified Data")
                scenario.data_identity = scenario.data.stat()
                guests = [Mock(run=root), Mock(run=root)]
                self.write_sampled_frames(guests[0], (
                    b"initial", b"original", b"edited", b"comparison", b"target",
                    b"pointer", b"home", b"search", b"query", b"selection", b"target",
                ))
                self.write_sampled_frames(guests[1], (
                    b"pointer", b"home", b"search", b"query", b"selection", b"target",
                ))
                for guest in guests:
                    guest.process.poll.return_value = None
                    guest.stop.return_value = True
                    guest.boot_media.return_value = ["system", "data"]

                def readback(image, *args, **kwargs):
                    if readback_mock.call_count != replaced_boot:
                        return ActivityReference((b"owner",), "2", b"digest", 1, "12"), True
                    guests[replaced_boot - 1].stop.assert_called_once_with()
                    scenario.verify_data_identity()
                    image.rename(root / "saved-original.raw")
                    image.write_bytes(b"replacement Data")
                    return read_stopped_activity(image, *args, **kwargs)

                with (
                    patch.object(scenario, "boot", side_effect=guests) as boot,
                    patch.object(scenario, "register"),
                    patch.object(scenario, "unlock"),
                    patch.object(scenario, "try_start", return_value=True),
                    patch("run_main_image_scenarios.read_stopped_activity", side_effect=readback) as readback_mock,
                    patch("main_image_data.subprocess.run",
                          side_effect=AssertionError("opened replacement Data for offline inspection")) as fsck,
                    self.assertRaisesRegex(DataError, "original Data copy was replaced"),
                ):
                    notes_activity_reboot(scenario)

                self.assertEqual(boot.call_count, replaced_boot)
                self.assertNotIn("Activity reboot boot media", scenario.info)
                fsck.assert_not_called()

    def test_reboot_stops_activity_input_when_data_changes_during_home_wait(self):
        from run_main_image_scenarios import Scenario, notes_activity_reboot

        for changed_boot in (1, 2):
            for wait in ("pending", "activity-selection"):
                with self.subTest(boot=changed_boot, wait=wait), tempfile.TemporaryDirectory() as scratch:
                    root = Path(scratch)
                    output = root / "evidence"
                    output.mkdir()
                    scenario = Scenario(root, output, "en", run=root)
                    scenario.data.write_bytes(b"original Data")
                    scenario.data_identity = scenario.data.stat()
                    first = Mock(run=root)
                    second = Mock(run=root)
                    state_at_replacement = []

                    def state(guest):
                        return (guest.keys.call_count, guest.click_pointer.call_count,
                                len(scenario.steps), set(output.iterdir()))

                    def configure(guest, boot):
                        for_name = {
                            "notes-target": b"edited",
                            "notes-comparison": b"comparison",
                            "activity-result": b"edited",
                        }

                        def settle(path, **_kwargs):
                            name = path.stem if path.stem == "pending" else path.stem.split("-", 1)[1]
                            if boot == changed_boot and name == wait:
                                state_at_replacement.append(state(guest))
                                scenario.data.rename(root / "original.raw")
                                scenario.data.write_bytes(b"replacement Data")
                            frame = for_name.get(name, name.encode())
                            path.write_bytes(frame)
                            return frame

                        guest.settle.side_effect = settle
                        guest.boot_media.return_value = ["system", "data"]
                        guest.stop.return_value = True
                        guest.process.poll.return_value = None

                    configure(first, 1)
                    configure(second, 2)
                    reference = ActivityReference((b"owner",), "2", b"digest", 1, "12")
                    with (
                        patch.object(scenario, "boot", side_effect=(first, second)),
                        patch.object(scenario, "register"),
                        patch.object(scenario, "unlock"),
                        patch.object(scenario, "try_start", return_value=True),
                        patch("run_main_image_scenarios.read_stopped_activity",
                              return_value=(reference, True)) as readback,
                        self.assertRaisesRegex(DataError, "the original Data copy was replaced"),
                    ):
                        notes_activity_reboot(scenario)

                    changed = (first, second)[changed_boot - 1]
                    self.assertEqual(state_at_replacement, [state(changed)])
                    self.assertEqual(readback.call_count, changed_boot - 1)
                    changed.stop.assert_called_once_with()

    def test_reboot_discards_initial_screens_when_data_changes_during_capture(self):
        from run_main_image_scenarios import DISPLAY_READY, Scenario, notes_activity_reboot

        for changed_boot, screen in (
            (1, "language"),
            (1, "unlock-activity"),
            (1, "unlock-activity-desktop"),
            (2, "unlock-activity-reboot"),
            (2, "unlock-activity-reboot-desktop"),
        ):
            with self.subTest(boot=changed_boot, screen=screen), tempfile.TemporaryDirectory() as scratch:
                root = Path(scratch)
                output = root / "evidence"
                output.mkdir()
                scenario = Scenario(root, output, "en", run=root)
                scenario.data.write_bytes(b"original Data")
                scenario.data_identity = scenario.data.stat()
                state_at_replacement = []

                def state(guest):
                    return (guest.keys.call_count, guest.type.call_count,
                            len(scenario.steps), set(output.iterdir()))

                def make_guest(boot):
                    guest = Mock(run=root)
                    guest.lines.return_value = [f"{DISPLAY_READY} result=ok"]
                    guest.process.poll.return_value = None
                    guest.stop.return_value = True

                    def settle(path, **_options):
                        name = path.stem.split("-", 1)[-1]
                        if boot == changed_boot and name == screen:
                            state_at_replacement.append(state(guest))
                            scenario.data.rename(root / "original.raw")
                            scenario.data.write_bytes(b"replacement Data")
                        frame = {
                            "notes-target": b"edited",
                            "activity-result": b"edited",
                        }.get(name, name.encode())
                        path.write_bytes(frame)
                        return frame

                    guest.settle.side_effect = settle
                    return guest

                first, second = make_guest(1), make_guest(2)
                reference = ActivityReference((b"owner",), "2", b"digest", 1, "12")
                with (
                    patch.object(scenario, "boot", side_effect=(first, second)),
                    patch("run_main_image_scenarios.read_stopped_activity",
                          return_value=(reference, True)) as readback,
                    self.assertRaisesRegex(DataError, "the original Data copy was replaced"),
                ):
                    notes_activity_reboot(scenario)

                changed = (first, second)[changed_boot - 1]
                self.assertEqual(state_at_replacement, [state(changed)])
                self.assertEqual(readback.call_count, changed_boot - 1)
                changed.stop.assert_called_once_with()

    def test_reboot_receipt_requires_every_fixed_observation(self):
        from run_main_image_scenarios import main, notes_activity_observations

        source = "1" * 40
        checks = notes_activity_observations(
            edited_note=b"target", comparison_note=b"comparison",
            search_before_selection=b"search", opened_from_activity=b"target",
            saved_reference_matches=True,
        )
        checks["same reserved Activity event persists across two boots"] = True
        checks["retained Activity opens the edited Notes screen after reboot"] = True
        for received, exit_code in (
            (checks, 0),
            ({key: value for key, value in checks.items() if "persists" not in key}, 1),
            ({**checks, "private observation": True}, 1),
        ):
            with self.subTest(exit_code=exit_code), tempfile.TemporaryDirectory() as scratch:
                output = Path(scratch) / "output"
                args = ["runner", scratch, str(output), "--scenario", "notes-activity-reboot",
                        "--locale", "en", "--source", source, "--public-result"]
                result = {"source": source, "scope": "development_guest",
                          "scenario": "notes-activity-reboot", "locale": "en",
                          "passed": True, "release_accepted": False, "checks": received,
                          "recorded": {"private evidence": "unpublished"}}
                with (patch.object(sys, "argv", args),
                      patch("run_main_image_scenarios.run_scenario", return_value=result),
                      self.assertRaises(SystemExit) as status):
                    main()
                public = json.loads((output / "public-result.json").read_text())
                self.assertEqual(status.exception.code, exit_code)
                self.assertEqual(public["passed"], exit_code == 0)
                self.assertEqual(set(public["checks"]), set(checks))
                self.assertNotIn("recorded", public)
                self.assertFalse(public["release_accepted"])

    def test_public_result_withholds_unverified_source_and_private_diagnostics(self):
        from run_main_image_scenarios import main

        source = "1" * 40
        with tempfile.TemporaryDirectory() as scratch:
            output = Path(scratch) / "output"
            args = ["runner", scratch, str(output), "--scenario", "notes-activity",
                    "--locale", "en", "--source", source, "--public-result"]
            stdout = io.StringIO()
            result = {"passed": False, "error": "private diagnostic",
                      "checks": {"unrecognized observation": True}}
            with (patch.object(sys, "argv", args),
                  patch("run_main_image_scenarios.run_scenario", return_value=result),
                  redirect_stdout(stdout), self.assertRaises(SystemExit) as exit_status):
                main()
            self.assertEqual(exit_status.exception.code, 1)
            self.assertEqual(stdout.getvalue(), "")
            public = json.loads((output / "public-result.json").read_text())
            self.assertIsNone(public["source"])
            self.assertFalse(public["passed"])
            self.assertFalse(public["release_accepted"])
            self.assertEqual(len(public["checks"]), 4)
            self.assertFalse(any(public["checks"].values()))
            self.assertNotIn("error", public)


if __name__ == "__main__":
    unittest.main()
