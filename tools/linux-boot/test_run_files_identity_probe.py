#!/usr/bin/env python3
"""Host tests for the Files identity probe image mode and runner (no QEMU)."""

import contextlib
import hashlib
import itertools
import json
import re
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import build_main_image as image
import main_image_evidence as bundle_evidence
import run_files_identity_probe as subject

REPO = Path(__file__).resolve().parents[2]
FORGED = [f"idprobe-{launch}-refused-1ff" for launch in range(4)]
CRASHED = [f"idprobe-crash-{crash}" for crash in range(3)]
IN_ORDER = [*FORGED, *CRASHED, "idprobe-finished"]
PASSING = set(IN_ORDER)
ENDS = ("stopped", "killed", "stopped", "stopped", "crashed", "crashed", "crashed")


def app_launches(ends=ENDS, first=2, still_open=True):
    lines = [f"nagi-init: release app launch={number} {event}" for number, end in enumerate(ends, first)
             for event in ("start", f"exit={end}")]
    return lines + [f"nagi-init: release app launch={first + len(ends)} start"] * still_open


def identity(*events):
    return [f"nagi-init: service-lifecycle service=nagi.identity catalog_generation=1 "
            f"launch_generation=1 event={event}" for event in events]


SERIAL = [*identity("starting", "ready"), *app_launches()]
PRINTK = "[   42.000001] random: crng reseeded"


def interrupted(line):
    """The line with a kernel line written into it, at every position."""
    for cut in range(1, len(line) + 1):
        yield cut, [line[:cut] + PRINTK, line[cut:]]


def failed(inside, elsewhere=()):
    return {name for name, passed in subject.judge(set(inside), set(elsewhere)).items() if not passed}


class JudgeTests(unittest.TestCase):
    def test_complete_records_pass_every_check(self):
        checks = subject.judge(PASSING, set())
        self.assertEqual(len(checks), 9 + 4 + 2)
        self.assertEqual(set(checks) | set(subject.CRASH_CHECKS), subject.expected_check_names())
        self.assertEqual({type(value) for value in checks.values()}, {bool})
        self.assertTrue(all(checks.values()))

    def test_an_accepted_request_fails_only_its_own_check(self):
        for bit, request in enumerate(subject.REFUSED_REQUESTS):
            names = PASSING - {"idprobe-2-refused-1ff"} | {f"idprobe-2-refused-{0x1ff & ~(1 << bit):03x}"}
            with self.subTest(request=request):
                self.assertEqual(failed(names), {f"refused: {request}"})

    def test_an_answered_forged_request_fails(self):
        for end in ("forged", "answered", "after"):
            with self.subTest(end=end):
                self.assertEqual(failed(PASSING | {f"idprobe-1-{end}"}), {
                    "channel ended without an answer after a forged user",
                    "the Files root holds only the probe records",
                })

    def test_a_missing_later_launch_is_not_an_ended_channel(self):
        self.assertIn("channel ended without an answer after a forged session", failed(PASSING - {"idprobe-finished"}))
        stopped = failed({"idprobe-0-refused-1ff"})
        self.assertIn("channel ended without an answer after a forged app_id", stopped)
        self.assertIn("refused: list an absolute path", stopped)

    def test_empty_duplicate_and_escaped_records_fail(self):
        self.assertEqual(len(failed(())), 9 + 4 + 1)
        self.assertIn("the Files root holds only the probe records",
                      failed(PASSING | {"idprobe-0-refused-1fe"}))
        for name in CRASHED:
            self.assertEqual(failed(PASSING - {name}), {"the Files root holds only the probe records"})
        self.assertEqual(failed(PASSING, {"profile-files-v1/idprobe-outside"}),
                         {"no probe name outside the Files root"})

    def test_names_match_the_guest_client(self):
        client = (REPO / "apps/nagi-files/dev/identity_probe.rs").read_text()
        fields = client.split("FORGED_CALLER_FIELDS: ", 1)[1].split("];", 1)[0]
        self.assertEqual(tuple(re.findall(r'\("(\w+)", ', fields)), subject.FORGED_CALLER_FIELDS)
        self.assertIn(f"-> [Request; {len(subject.REFUSED_REQUESTS)}]", client)
        self.assertIn(f'PREFIX: &str = "{subject.PREFIX}"', client)
        self.assertEqual(image.FILES_IDENTITY_PROBE_MARKER.decode(), subject.PREFIX)
        self.assertIn(f"CRASHES: usize = {subject.CRASHES};", client)


class CrashTests(unittest.TestCase):
    CRASHES, NO_RELAUNCH, REOPENED, IDENTITY = subject.CRASH_CHECKS

    def failed(self, inside=PASSING, lines=SERIAL, unprompted=False):
        checks = subject.judge_crashes(set(inside), list(lines), unprompted)
        self.assertEqual(set(checks), set(subject.CRASH_CHECKS))
        self.assertEqual({type(value) for value in checks.values()}, {bool})
        return {name for name, passed in checks.items() if not passed}

    def test_three_crashes_without_a_relaunch_pass(self):
        self.assertEqual(self.failed(), set())
        # A surface error while the app dies is logged, but starts nothing.
        self.assertEqual(self.failed(lines=[
            *SERIAL, "nagi-init: release application rejected (TransportFailure)"]), set())

    def test_an_end_that_is_not_a_crash_is_not_counted_as_one(self):
        every_crash = {self.CRASHES, self.REOPENED, self.IDENTITY}
        for end in ("stopped", "killed", "exit_unknown"):
            for position in range(4, 7):
                ends = [*ENDS[:position], end, *ENDS[position + 1:]]
                with self.subTest(end=end, position=position):
                    self.assertEqual(self.failed(lines=[*identity("starting", "ready"), *app_launches(ends)]),
                                     every_crash)
        self.assertEqual(self.failed(lines=[
            *identity("starting", "ready"), *app_launches(["crashed", *ENDS[1:]])]), every_crash)
        self.assertEqual(self.failed(PASSING - {"idprobe-crash-1"}), every_crash)

    def test_a_relaunch_without_a_key_fails(self):
        self.assertEqual(self.failed(unprompted=True), {self.NO_RELAUNCH})
        self.assertIn(self.NO_RELAUNCH, self.failed(lines=[
            *identity("starting", "ready"), *app_launches([*ENDS, "crashed"])]))
        # A launch attempt that left no exit line still used a number.
        gap = app_launches(ENDS[:5]) + app_launches(ENDS[5:], first=8)
        self.assertEqual(self.failed(lines=[*identity("starting", "ready"), *gap]), {self.NO_RELAUNCH})
        # A relaunch that is still open has a start line and no exit line.
        self.assertEqual(self.failed(lines=[*SERIAL, "nagi-init: release app launch=10 start"]),
                         {self.NO_RELAUNCH})
        self.assertEqual(self.failed(lines=()), set(subject.CRASH_CHECKS))

    def test_a_relaunch_line_cut_by_the_kernel_fails(self):
        for cut, parts in interrupted("nagi-init: release app launch=10 start"):
            with self.subTest(cut=cut):
                self.assertEqual(self.failed(lines=[*SERIAL, *parts]), {self.NO_RELAUNCH})
        # Joined to the output of another process, or not finished.
        for line in ("worker: nagi-init: release app launch=10 start",
                     "nagi-init: release app launch=10 sta"):
            with self.subTest(line=line):
                self.assertEqual(self.failed(lines=[*SERIAL, line]), {self.NO_RELAUNCH})

    def test_records_cut_any_number_of_times_fail(self):
        start = "nagi-init: release app launch=10 start"
        for record, check, part, whole in (
                (start, self.NO_RELAUNCH, subject.APP_PART, subject.APP_LINE),
                (identity("crashed")[0], self.IDENTITY, subject.SERVICE_PART, subject.SERVICE_LINE)):
            self.assertFalse(subject.damaged([*SERIAL, PRINTK, record, PRINTK], part, whole))
            for first, second in itertools.combinations(range(1, len(record) + 1), 2):
                lines = [record[:first] + PRINTK, record[first:second] + PRINTK, record[second:]]
                self.assertTrue(subject.damaged(lines, part, whole), lines)
            pieces = [letter + PRINTK for letter in record]
            self.assertEqual(self.failed(lines=[*SERIAL, *pieces]), {check})
            # Two kernel lines at the same place, and the parts that hide every name.
            self.assertEqual(self.failed(lines=[
                *SERIAL, record[:20] + PRINTK, PRINTK, record[20:32] + PRINTK, record[32:]]), {check})

    def test_an_identity_line_cut_by_the_kernel_fails(self):
        for cut, parts in interrupted(identity("crashed")[0]):
            with self.subTest(cut=cut):
                self.assertEqual(self.failed(lines=[*SERIAL, *parts]), {self.IDENTITY})

    def test_other_pid1_and_kernel_lines_are_not_damage(self):
        self.assertEqual(self.failed(lines=[
            *SERIAL, PRINTK, "nagi-init: release app keyboard sync losses=0",
            "nagi-init: release app worker still draining after cancellation",
            "nagi-init: service-lifecycle service=nagi.notes catalog_generation=1 "
            "launch_generation=1 event=retired",
            "NAGI_DEV_EXAMPLE service=nagi.identity catalog_generation=1 launch_instance_id=1"]), set())

    def test_files_and_identity_must_outlive_the_crashes(self):
        self.assertEqual(self.failed(PASSING - {"idprobe-finished"}), {self.REOPENED})
        for events in ((), ("starting",), ("starting", "ready", "starting", "ready"),
                       *(("starting", "ready", end) for end in (
                           "stopped", "crashed", "exit_unknown", "quarantined", "retired",
                           "retirement_unresolved"))):
            with self.subTest(events=events):
                self.assertEqual(self.failed(lines=[*identity(*events), *app_launches()]), {self.IDENTITY})

    def test_the_exit_line_matches_pid1(self):
        source = (REPO / "user/nagi-init/src/linux_service_lifecycle_log.rs").read_text()
        self.assertIn('"nagi-init: release app launch={} {}"', source)
        for end in ("stopped", "killed", "crashed", "exit_unknown"):
            self.assertIn(f'"exit={end}"', source)
        for event in re.search(r"event=\(([a-z_|]+)\)", subject.SERVICE_LINE.pattern)[1].split("|"):
            self.assertIn(f'=> "{event}"', source)
        desktop = (REPO / "user/nagi-init/src/linux_release_desktop.rs").read_text()
        # The start line comes before the only call that launches an app.
        self.assertEqual(desktop.count("let chosen = match launch("), 1)
        self.assertLess(desktop.index("app_start_line("), desktop.index("let chosen = match launch("))
        self.assertIn("app_exit_line(", desktop)


class DataTests(unittest.TestCase):
    def test_probe_names_are_split_by_the_files_root(self):
        with tempfile.TemporaryDirectory() as directory:
            tree = Path(directory)
            root = tree / "profile-files-v1/profile_a/root"
            (root / ".nagi-files/trash/idprobe-trashed").mkdir(parents=True)
            (root / "idprobe-finished").mkdir()
            (tree / "profile-notes-v1/idprobe-outside").mkdir(parents=True)
            reader = mock.Mock(return_value=contextlib.nullcontext((tree, 1, [])))
            with mock.patch.object(subject, "read_data_tree", reader):
                inside, elsewhere, fixed = subject.probe_paths(tree)
            self.assertEqual(inside, {"idprobe-finished"})
            self.assertEqual(elsewhere, {
                "profile-files-v1/profile_a/root/.nagi-files/trash/idprobe-trashed",
                "profile-notes-v1/idprobe-outside",
            })
            self.assertEqual(fixed, [])


class LaunchTests(unittest.TestCase):
    def drive(self, respond):
        """respond(names, press) is the guest: it may add names to Data. Each name
        is one launch, and every launch but the last one ends."""
        names, presses = set(), []

        def lines():
            ended = min(len(names), 7)
            return app_launches(ENDS[:ended], still_open=len(names) > ended)

        def keys(key):
            self.assertEqual(key, "ret")
            presses.append(key)
            respond(names, len(presses))

        guest = mock.Mock()
        guest.keys.side_effect = keys
        guest.lines.side_effect = lines
        with mock.patch.object(subject, "probe_paths", lambda _: (set(names), set(), [])):
            unprompted = subject.launch_probes(guest, Path("data"), timeout=0, quiet=0)
        return names, len(presses), unprompted

    @staticmethod
    def next_record(names):
        names.add(IN_ORDER[len(names)])

    def test_every_launch_and_a_lost_key(self):
        self.assertEqual(self.drive(lambda names, _: self.next_record(names)), (PASSING, 8, False))
        # The third Return reaches the window that is still open.
        self.assertEqual(self.drive(lambda names, press: press == 3 or self.next_record(names)),
                         (PASSING, 9, False))

    def test_a_record_without_a_key_after_a_crash_stops_the_launches(self):
        for crash in range(3):
            def respond(names, press, crash=crash):
                self.next_record(names)
                if press == 5 + crash:  # PID 1 opens Files again by itself.
                    self.next_record(names)

            with self.subTest(crash=crash):
                names, presses, unprompted = self.drive(respond)
                self.assertEqual((len(names), presses, unprompted), (6 + crash, 5 + crash, True))

    def quiet_time(self, relaunch):
        """Crash launches against a guest whose Data is unreadable while quiet."""
        names, readable = set(), [True]
        guest = mock.Mock()

        def keys(_):
            readable[0] = True
            self.next_record(names)

        def paths(_):
            if not readable[0]:
                raise subject.DataError("torn copy")
            return set(names), set(), []

        def lines():
            ended = min(len(names), 7)
            found = app_launches(ENDS[:ended], still_open=len(names) > ended)
            if ended == 7 and len(names) == 7:
                found.extend(relaunch)
            return found

        def sleep(seconds):
            readable[0] = seconds != 5

        guest.keys.side_effect, guest.lines.side_effect = keys, lines
        with mock.patch.object(subject, "probe_paths", paths), \
             mock.patch.object(subject.time, "sleep", sleep):
            return subject.launch_probes(guest, Path("data"), timeout=0, quiet=5)

    def test_unreadable_data_does_not_hide_a_relaunch_after_the_last_crash(self):
        start = "nagi-init: release app launch=9 start"
        self.assertIs(self.quiet_time(relaunch=()), False)
        self.assertIs(self.quiet_time(relaunch=[start]), True)
        for cut, parts in interrupted(start):
            with self.subTest(cut=cut):
                self.assertIs(self.quiet_time(relaunch=parts), True)

    def test_a_launch_without_an_exit_line_stops_the_run(self):
        guest = mock.Mock()
        guest.lines.return_value = app_launches(ENDS[:1])
        with self.assertRaisesRegex(subject.FlowError, "end of Files launch 2"):
            subject.wait_for_exit(guest, 2, 0)

    def test_a_window_that_stays_open_stops_the_run(self):
        with self.assertRaisesRegex(subject.FlowError, "launch 2"):
            self.drive(lambda names, press: press > 1 or self.next_record(names))


class RunTests(unittest.TestCase):
    LOG = ("[    0.000000] Linux version 6.18.63-nagi (x86_64)", "nagi-init: started", *SERIAL)

    def run_once(self, names, *, clean=True, installed="e" * 64, fixed=(), log=LOG,
                 unprompted=False):
        with tempfile.TemporaryDirectory() as directory:
            bundle, scratch = Path(directory) / "bundle", Path(directory) / "scratch"
            bundle.mkdir()
            scratch.mkdir()
            (bundle / "data-template.raw").write_bytes(b"data")
            (bundle / "build.json").write_text(json.dumps(
                {"system_packages": {"files.xapp": {"executable_sha256": "e" * 64}}}))
            identity = {"source": "a" * 40, "artifacts": {
                "data-template.raw": hashlib.sha256(b"data").hexdigest()}}
            guest = mock.Mock()
            guest.stop.return_value = clean
            guest.lines.return_value = list(log)
            guest.boot_media.return_value = ["system", "data"]
            with mock.patch.object(subject, "evidence", return_value=identity) as evidence, \
                 mock.patch.object(subject, "Guest", return_value=guest) as boot, \
                 mock.patch.object(subject, "Flow"), \
                 mock.patch.object(subject, "launch_probes", return_value=unprompted), \
                 mock.patch.object(subject, "read_installed_inventory", return_value={
                     subject.FILES_ID: {"executable_sha256": installed}}), \
                 mock.patch.object(subject, "probe_paths", return_value=(names, set(), list(fixed))):
                result = subject.run(bundle, scratch, "a" * 40, Path("key"), Path("tool"))
            self.assertEqual(boot.call_count, 1)
            for call in evidence.call_args_list:
                self.assertIs(call.kwargs["files_identity_probe"], True)
            return result

    def test_receipt_is_a_development_result_of_one_boot(self):
        result = self.run_once(PASSING)
        self.assertIs(result["passed"], True)
        self.assertIs(result["release_accepted"], False)
        self.assertEqual((result["scope"], result["boot_count"]), (subject.SCOPE, 1))
        self.assertEqual(set(result["checks"]), subject.expected_check_names())
        self.assertIs(self.run_once(PASSING - {"idprobe-finished"})["passed"], False)
        self.assertIs(self.run_once(PASSING, unprompted=True)["passed"], False)
        self.assertIs(self.run_once(PASSING, log=self.LOG[:-1])["passed"], False)

    def test_unclean_stop_other_executable_and_repairs_give_no_receipt(self):
        for options in ({"clean": False}, {"installed": "f" * 64}, {"fixed": ["inode 12"]}):
            with self.subTest(options=options), self.assertRaises((ValueError, subject.DataError)):
                self.run_once(PASSING, **options)


    def test_a_restart_or_crash_during_the_launches_gives_no_receipt(self):
        for log in ((), self.LOG * 2, ("Linux version 6.18.63-nagi (x86_64)", *self.LOG[1:]),
                    (*self.LOG, "Kernel panic - not syncing: Attempted to kill init!"),
                    (*self.LOG, "thread 'nagi-files' panicked at src/owner.rs:1:1:")):
            with self.subTest(log=log), self.assertRaisesRegex(ValueError, "one PID 1"):
                self.run_once(PASSING, log=log)


class ImageModeTests(unittest.TestCase):
    def build(self, work, *, enabled, marker, **options):
        ordinary, files = work / "ordinary.elf", work / "files.elf"
        ordinary.write_bytes(bytes(24) + b"\1" + bytes(7))
        files.write_bytes(ordinary.read_bytes() + (b"idprobe-" if marker else b""))

        def cargo(_repo, _manifest, binary, *_):
            return files if binary.startswith("nagi-files") else ordinary

        with mock.patch.object(image, "run", return_value=mock.Mock(stdout="/tmp/rust")), \
             mock.patch.object(image, "cargo_build", side_effect=cargo) as built, \
             mock.patch.object(image, "check_rustflags"), \
             mock.patch.object(image, "validate_marker_counts"), \
             mock.patch.object(image, "validate_login_markers"):
            image.build_executables(REPO, work, work / "public", files_identity_probe=enabled, **options)
        return built.call_args_list

    def test_only_the_files_executable_changes(self):
        with tempfile.TemporaryDirectory() as directory:
            ordinary = self.build(Path(directory), enabled=False, marker=False)
            probe = self.build(Path(directory), enabled=True, marker=True)
        changed = [(before.args[2:4], after.args[2:4]) for before, after in zip(ordinary, probe, strict=True)
                   if before != after]
        self.assertEqual(changed, [(("nagi-files-linux-product", "linux-product"),
                                    ("nagi-files-linux-identity-probe", "linux-identity-probe"))])

    def test_the_executable_must_match_the_mode(self):
        with tempfile.TemporaryDirectory() as directory:
            for enabled in (False, True):
                with self.subTest(enabled=enabled), self.assertRaisesRegex(RuntimeError, "Files executable"):
                    self.build(Path(directory), enabled=enabled, marker=not enabled)

    def test_the_mode_is_refused_with_any_other_mode(self):
        for option in ("include_home", "include_terminal", "sdk_sample", "notification_reboot",
                       "home_notification_display", "package_bootstrap_interrupt"):
            with self.subTest(option=option):
                with self.assertRaisesRegex(ValueError, "separate base development image"):
                    image.build_executables(REPO, REPO, REPO, files_identity_probe=True, **{option: True})
                with mock.patch.object(image, "Signer") as signer, \
                     self.assertRaisesRegex(ValueError, "separate base development image"):
                    image.build(REPO, REPO, REPO, REPO, files_identity_probe=True, **{option: True})
                signer.assert_not_called()

    def test_other_runners_refuse_the_bundle(self):
        with tempfile.TemporaryDirectory() as directory:
            bundle, source = Path(directory), "a" * 40
            init = b"init"
            build = {"source": source, "init": hashlib.sha256(init).hexdigest()}
            for name in bundle_evidence.BUNDLE_FILES:
                contents = (image.newc([("init", 0o100755, init)], {})
                            if name == "initramfs.cpio" else name.encode())
                (bundle / name).write_bytes(contents)
                build[name] = hashlib.sha256(contents).hexdigest()
            for recorded in (False, True):
                (bundle / "build.json").write_text(json.dumps(dict(build, files_identity_probe=recorded)))
                bundle_evidence.evidence(bundle, source, files_identity_probe=recorded)
                with self.assertRaisesRegex(ValueError, "identity probe runner"):
                    bundle_evidence.evidence(bundle, source, files_identity_probe=not recorded)
            (bundle / "build.json").write_text(json.dumps(build))
            bundle_evidence.evidence(bundle, source)
            for malformed in (1, 0, "true", None, [], {}):
                (bundle / "build.json").write_text(json.dumps(dict(build, files_identity_probe=malformed)))
                for requested in (False, True):
                    with (self.subTest(malformed=malformed, requested=requested),
                          self.assertRaisesRegex(ValueError, "must be true or false")):
                        bundle_evidence.evidence(bundle, source, files_identity_probe=requested)


class WorkflowTests(unittest.TestCase):
    def test_pinned_workflow_routes_only_the_fixed_candidate_through_the_probe(self):
        workflow = (REPO / ".github/workflows/qemu-pinned-candidate.yml").read_text(encoding="utf-8")
        self.assertIn("files_identity_probe:", workflow)
        self.assertIn("FILES_IDENTITY_PROBE: ${{ inputs.files_identity_probe }}", workflow)
        self.assertIn("if: github.ref == 'refs/heads/main'", workflow)
        self.assertIn("permissions:\n  contents: read", workflow)
        self.assertIn("id: files_identity_probe\n        if: inputs.files_identity_probe", workflow)
        self.assertIn("$RUNNER_TEMP/candidate/tools/linux-boot/run_files_identity_probe.py", workflow)
        self.assertIn("--public-key \"$RUNNER_TEMP/work/test-public.raw\"", workflow)
        self.assertIn("--receipt-tool \"$RUNNER_TEMP/inventory-tool/debug/examples/installed_package_receipt\"", workflow)
        self.assertEqual(workflow.count("--files-identity-probe"), 3)
        self.assertIn("!inputs.files_identity_probe", workflow)
        self.assertIn("candidate-complete-${{ github.run_id }}-${{ github.run_attempt }}", workflow)
        self.assertNotIn("secrets.", workflow)


if __name__ == "__main__":
    unittest.main()
