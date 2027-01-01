import copy
import os
import hashlib
import json
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest

import test_home_search_frames as search_frames
from build_main_image import newc
from home_search_frames import CANVAS, PRIMARY, SECONDARY, SURFACE
from home_search_receipt import (
    XAPP_V1_HEADER, complete, require_bundle_home_manifest, verify_search_state_captures,
)
from test_home_search_destinations import synthetic_frame
from main_image_evidence import BUNDLE_FILES, INPUT_ACCEPTANCE_PACKAGES


def write_search_state_captures(captures, locale):
    cases = {
        "initial": ((), ("Files", "Notes")),
        "notes_enabled": ((search_frames.NOTE,), ("Files",)),
        "both_enabled": ((search_frames.FILE, search_frames.FOLDER, search_frames.NOTE), ()),
        "files_revoked": ((search_frames.NOTE,), ("Files",)),
        "notes_revoked": ((search_frames.FILE, search_frames.FOLDER), ("Notes",)),
        "after_relogin": ((), ("Files", "Notes")),
        "other_profile_initial": ((), ("Files", "Notes")),
    }
    digests = {}
    for phase, (rows, unavailable) in cases.items():
        frame = search_frames.HomeSearchFramesTest.frame(rows, locale=locale, unavailable=unavailable)
        (captures / f"{phase}.ppm").write_bytes(frame)
        digests[phase] = hashlib.sha256(frame).hexdigest()
    return digests


def write_profile_search_captures(captures, locale):
    cases = {
        "a_own": ((search_frames.FILE, search_frames.FOLDER, search_frames.NOTE), "crosscheck"),
        "b_own": ((("secondproof-note", "Notes"),), "secondproof"),
        "a_sees_b": ((), "secondproof"),
        "b_sees_a": ((), "crosscheck"),
    }
    digests = {}
    for phase, (rows, query) in cases.items():
        frame = search_frames.HomeSearchFramesTest.frame(rows, locale=locale, query=query)
        (captures / f"{phase}.ppm").write_bytes(frame)
        digests[phase] = hashlib.sha256(frame).hexdigest()
    return digests


class HomeSearchReceiptTest(unittest.TestCase):
    @unittest.skipUnless(shutil.which("mke2fs") and shutil.which("debugfs"), "requires ext4 tools")
    def test_bundle_with_control_package_cannot_pose_as_search_bundle(self):
        manifests = Path(__file__).resolve().parents[2] / "user/nagi-init/manifests"
        control = (manifests / "org.nagi.home.manifest").read_bytes()
        search = (manifests / "org.nagi.home.search-dev.manifest").read_bytes()
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            system_files = root / "files"
            system_files.mkdir()
            # Only the ext4 readback and manifest framing are under test here.
            xapp = XAPP_V1_HEADER.pack(b"XAPP", 1, 1, len(control), 1, 0, 0, 0, 64, 0)
            (system_files / "home.xapp").write_bytes(xapp + control + b"P" + bytes(64))
            subprocess.run([
                "mke2fs", "-q", "-F", "-t", "ext4", "-d", str(system_files),
                str(root / "system.raw"), "8M",
            ], check=True, capture_output=True)
            build = root / "build.json"
            control_sha = hashlib.sha256(control).hexdigest()
            build.write_text(json.dumps({"home_manifest_sha256": control_sha}))
            self.assertEqual(require_bundle_home_manifest(root, "control"), control_sha)
            with self.assertRaisesRegex(ValueError, "search build does not identify"):
                require_bundle_home_manifest(root, "search")
            build.write_text(json.dumps({"home_manifest_sha256": hashlib.sha256(search).hexdigest()}))
            with self.assertRaisesRegex(ValueError, "search System Home package manifest differs"):
                require_bundle_home_manifest(root, "search")

    def inputs(self):
        source = "1" * 40
        artifact_names = (*BUNDLE_FILES, "init")
        identities = {
            "search": {"source": source, "artifacts": dict.fromkeys(artifact_names, "a" * 64)},
            "control": {"source": source, "artifacts": dict.fromkeys(artifact_names, "b" * 64)},
        }
        for identity in identities.values():
            identity["artifacts"]["kernel.bzImage"] = "e" * 64
        manifests = {"search": "c" * 64, "control": "d" * 64}
        reports = {
            mode: {**identity, "scope": "development_home_search", "mode": mode,
                   "locale": "ja", "boot_media": ["system", "data"],
                   "home_manifest_sha256": manifests[mode], "passed": True,
                   "release_accepted": False}
            for mode, identity in identities.items()
        }
        reports["search"]["observations"] = {
            "initial": {"files": 0, "notes": 0},
            "notes_enabled": {"files": 0, "notes": 1},
            "both_enabled": {"files": 2, "notes": 1},
            "files_revoked": {"files": 0, "notes": 1},
            "notes_revoked": {"files": 2, "notes": 0},
            "after_relogin": {"files": 0, "notes": 0},
            "other_profile_initial": {"files": 0, "notes": 0},
            "opened": {"file_preview": True, "folder_first_page": True, "note": True},
            "revoked_home_retired": {"files": True, "notes": True},
            "standalone_files_opened": True,
            "profiles": {"a_own": True, "b_own": True, "a_sees_b": False, "b_sees_a": False},
        }
        reports["control"]["observations"] = {
            "app_search_and_open": True,
            "files": 0, "notes": 0,
            "resource_open": False,
            "consent_dialogs": {"files": False, "notes": False},
        }
        return reports, identities, manifests

    def test_repeated_combined_search_keeps_the_control_and_candidate_separate(self):
        reports, identities, manifests = self.inputs()
        receipt = complete(reports, identities, manifests)
        self.assertEqual(receipt["scope"], "development_home_search")
        self.assertFalse(receipt["release_accepted"])
        self.assertEqual(receipt["observations"]["search"]["both_enabled"], {"files": 2, "notes": 1})
        self.assertEqual(len(set(receipt["system_sha256"].values())), 2)
        self.assertEqual(receipt["kernel_sha256"], identities["search"]["artifacts"]["kernel.bzImage"])

    def test_generic_completion_or_pre_permission_evidence_is_insufficient(self):
        reports, identities, manifests = self.inputs()
        for key in ("opened", "files_revoked", "profiles", "after_relogin"):
            with self.subTest(key=key):
                incomplete = copy.deepcopy(reports)
                del incomplete["search"]["observations"][key]
                with self.assertRaises(ValueError):
                    complete(incomplete, identities, manifests)

    def test_wrong_runtime_identity_or_control_cannot_pass(self):
        reports, identities, manifests = self.inputs()
        for field, value in (("locale", "en"), ("source", "e" * 40), ("mode", "search"),
                             ("home_manifest_sha256", manifests["search"]),
                             ("artifacts", identities["search"]["artifacts"]),
                             ("boot_media", ["system", "data", "extra"])):
            with self.subTest(field=field):
                bad = copy.deepcopy(reports)
                bad["control"][field] = value
                with self.assertRaises(ValueError):
                    complete(bad, identities, manifests)

    def test_same_system_init_or_manifest_is_rejected_even_with_matching_report(self):
        for name in ("system.raw", "init", "home_manifest_sha256"):
            with self.subTest(name=name):
                reports, identities, manifests = self.inputs()
                if name == "home_manifest_sha256":
                    manifests["control"] = manifests["search"]
                    reports["control"][name] = manifests["control"]
                else:
                    identities["control"]["artifacts"][name] = identities["search"]["artifacts"][name]
                    reports["control"]["artifacts"] = identities["control"]["artifacts"].copy()
                with self.assertRaisesRegex(ValueError, "expected distinct Home manifests"):
                    complete(reports, identities, manifests)

    def test_different_control_kernel_is_rejected_with_a_matching_control_report(self):
        reports, identities, manifests = self.inputs()
        identities["control"]["artifacts"]["kernel.bzImage"] = "f" * 64
        reports["control"]["artifacts"] = identities["control"]["artifacts"].copy()
        with self.assertRaisesRegex(ValueError, "same kernel"):
            complete(reports, identities, manifests)

    def test_denial_and_isolation_observations_require_exact_values(self):
        reports, identities, manifests = self.inputs()
        for mode, key, value in (
            ("search", "initial", {"files": False, "notes": 0}),
            ("search", "profiles", {"a_own": False, "b_own": True, "a_sees_b": False, "b_sees_a": False}),
            ("search", "opened", {"file_preview": True, "folder_first_page": 1, "note": True}),
            ("control", "resource_open", True),
            ("control", "unscoped_text", "fixture string"),
        ):
            with self.subTest(mode=mode, key=key):
                bad = copy.deepcopy(reports)
                bad[mode]["observations"][key] = value
                with self.assertRaises(ValueError):
                    complete(bad, identities, manifests)

    def test_search_state_captures_match_the_expected_consent_phase(self):
        with tempfile.TemporaryDirectory() as temp:
            captures = Path(temp)
            for locale in ("en", "ja"):
                with self.subTest(locale=locale):
                    digests = write_search_state_captures(captures, locale)
                    self.assertEqual(verify_search_state_captures(captures, digests, locale, set()), digests)

                    relogin = captures / "after_relogin.ppm"
                    relogin.write_bytes(search_frames.HomeSearchFramesTest.frame(locale=locale))
                    with self.assertRaisesRegex(ValueError, "after_relogin"):
                        verify_search_state_captures(captures, digests, locale, set())
                    relogin.write_bytes((captures / "notes_enabled.ppm").read_bytes())
                    with self.assertRaisesRegex(ValueError, "after_relogin"):
                        verify_search_state_captures(captures, digests, locale, set())

    @unittest.skipUnless(shutil.which("mke2fs") and shutil.which("debugfs"), "requires e2fsprogs")
    def test_cli_checks_actual_bundle_digests_before_writing(self):
        def fixture_package(manifest):
            executable = b"synthetic executable"
            signature_placeholder = bytes(64)
            return (struct.pack("<4sHHHIHHHHH", b"XAPP", 1, 1, len(manifest), len(executable),
                                0, 0, 0, len(signature_placeholder), 0)
                    + manifest + executable + signature_placeholder)

        reports, identities, _ = self.inputs()
        source = identities["search"]["source"]
        script = Path(__file__).with_name("home_search_receipt.py")
        manifests = script.resolve().parents[2] / "user/nagi-init/manifests"
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            output = root / "completed.json"
            reference = root / "notes-reference.ppm"
            opened = root / "notes-from-home.ppm"
            heading = (12, 12, "Minagi メモ", PRIMARY, CANVAS, 296)
            title = (28, 88, "crosscheck-note", PRIMARY, SURFACE, 264)
            body = (28, 120, "Home Notes witness body", PRIMARY, SURFACE, 264)
            frame = synthetic_frame(heading, title, body)
            reference.write_bytes(frame)
            opened_frame = frame[:-1] + bytes([frame[-1] ^ 1])
            opened.write_bytes(opened_frame)
            preview = root / "files-preview.ppm"
            page = root / "files-first-page.ppm"
            preview_frame = synthetic_frame(
                (6, 122, "プレビュー", SECONDARY, CANVAS, 308),
                (6, 134, "crosscheck.txt", SECONDARY, CANVAS, 308),
                (6, 146, "Home file preview fixture", SECONDARY, CANVAS, 308),
            )
            page_frame = synthetic_frame(
                (5, 2, "ホーム - crosscheck-dir", SECONDARY, CANVAS, 310),
                (94, 44, "F: page1.txt", PRIMARY, SURFACE, 118),
            )
            preview.write_bytes(preview_frame)
            page.write_bytes(page_frame)
            home_frame = search_frames.HomeSearchFramesTest.frame(
                (search_frames.FOLDER, search_frames.NOTE, search_frames.FILE), locale="ja",
            )
            pre_click = {role: root / f"{role}-before.ppm"
                         for role in ("file_preview", "folder_first_page", "note")}
            pre_click_frames = {}
            for index, (role, path) in enumerate(pre_click.items()):
                pre_click_frames[role] = home_frame[:-1] + bytes((index,))
                path.write_bytes(pre_click_frames[role])
            click_digests = {role: hashlib.sha256(data).hexdigest()
                             for role, data in pre_click_frames.items()}
            command = [sys.executable, "-B", str(script), "--source", source, "--output", str(output),
                       "--notes-reference", str(reference), "--notes-from-home", str(opened),
                       "--files-preview", str(preview), "--files-first-page", str(page)]
            for mode, filename in (("search", "org.nagi.home.search-dev.manifest"),
                                   ("control", "org.nagi.home.manifest")):
                bundle = root / mode
                bundle.mkdir()
                packages = root / (mode + "-packages")
                packages.mkdir()
                for name in INPUT_ACCEPTANCE_PACKAGES:
                    (packages / name).write_text(f"{mode} {name}", encoding="utf-8")
                manifest = (manifests / filename).read_bytes()
                (packages / "home.xapp").write_bytes(fixture_package(manifest))
                subprocess.run(["mke2fs", "-q", "-t", "ext4", "-b", "4096", "-d",
                                str(packages), str(bundle / "system.raw"), "2048"],
                               check=True, capture_output=True)
                init = mode.encode("ascii")
                (bundle / "initramfs.cpio").write_bytes(newc([("init", 0o100755, init)], {}))
                for name in ("kernel.bzImage", "data-template.raw"):
                    (bundle / name).write_bytes(name.encode("ascii"))
                artifacts = {
                    name: hashlib.sha256((bundle / name).read_bytes()).hexdigest()
                    for name in BUNDLE_FILES
                }
                artifacts["init"] = hashlib.sha256(init).hexdigest()
                manifest_sha = hashlib.sha256(manifest).hexdigest()
                (bundle / "build.json").write_text(
                    json.dumps({"source": source, "home_manifest_sha256": manifest_sha, **artifacts}),
                    encoding="utf-8",
                )
                reports[mode].update(artifacts=artifacts, home_manifest_sha256=manifest_sha)
                report = root / (mode + ".json")
                report.write_text(json.dumps(reports[mode]), encoding="utf-8")
                command.extend((f"--{mode}-bundle", str(bundle), f"--{mode}-report", str(report)))

            subprocess.run(command, check=True, capture_output=True)
            receipt = json.loads(output.read_text(encoding="utf-8"))
            self.assertFalse(receipt["release_accepted"])
            self.assertEqual(receipt["source"], source)
            self.assertEqual(receipt["init_sha256"]["search"], reports["search"]["artifacts"]["init"])

            self.assertNotIn("pre_click_sha256", receipt)
            self.assertTrue(receipt["notes_display_match"])
            self.assertEqual(receipt["files_display_match"], {"preview": True, "first_page": True})
            self.assertEqual(receipt["capture_sha256"], {
                "notes_reference": hashlib.sha256(frame).hexdigest(),
                "notes_from_home": hashlib.sha256(opened_frame).hexdigest(),
                "files_preview": hashlib.sha256(preview_frame).hexdigest(),
                "files_first_page": hashlib.sha256(page_frame).hexdigest(),
            })
            search_state_dir = root / "search-states"
            search_state_dir.mkdir()
            search_state_digests = write_search_state_captures(search_state_dir, "ja")
            state_output = root / "search-states.json"
            state_command = command.copy()
            state_command[state_command.index("--output") + 1] = str(state_output)
            state_command.extend(("--search-state-captures", str(search_state_dir)))
            report_path = root / "search.json"

            no_record = subprocess.run(state_command, capture_output=True, text=True)
            self.assertNotEqual(no_record.returncode, 0)
            self.assertIn("state digests for all seven phases", no_record.stderr)
            self.assertFalse(state_output.exists())

            reports["search"]["search_state_sha256"] = search_state_digests
            report_path.write_text(json.dumps(reports["search"]), encoding="utf-8")
            accepted = subprocess.run(state_command, capture_output=True, text=True)
            self.assertEqual(accepted.returncode, 0, accepted.stderr)
            self.assertEqual(json.loads(state_output.read_text())["search_state_sha256"],
                             search_state_digests)
            state_output.unlink()

            relogin = search_state_dir / "after_relogin.ppm"
            relogin_frame = relogin.read_bytes()
            relogin.write_bytes(relogin_frame[:-1] + bytes([relogin_frame[-1] ^ 1]))
            different = subprocess.run(state_command, capture_output=True, text=True)
            self.assertNotEqual(different.returncode, 0)
            self.assertIn("after_relogin search state capture digest", different.stderr)
            self.assertFalse(state_output.exists())

            no_captures = subprocess.run(state_command[:-2], capture_output=True, text=True)
            self.assertNotEqual(no_captures.returncode, 0)
            self.assertIn("expected a directory", no_captures.stderr)
            self.assertFalse(state_output.exists())
            del reports["search"]["search_state_sha256"]

            profile_digests = write_profile_search_captures(search_state_dir, "ja")
            profile_command = state_command[:-2] + ["--profile-search-captures", str(search_state_dir)]
            reports["search"]["profile_search_sha256"] = profile_digests
            report_path.write_text(json.dumps(reports["search"]), encoding="utf-8")
            accepted = subprocess.run(profile_command, capture_output=True, text=True)
            self.assertEqual(accepted.returncode, 0, accepted.stderr)
            self.assertEqual(json.loads(state_output.read_text())["profile_search_sha256"], profile_digests)
            state_output.unlink()

            stopped_data = root / "stopped.raw"
            missing_capture = subprocess.run(
                state_command[:-2] + ["--stopped-profile-data", str(stopped_data)],
                capture_output=True, text=True,
            )
            self.assertIn("stopped Profile Data requires Profile search captures", missing_capture.stderr)
            missing_report = subprocess.run(
                profile_command + ["--stopped-profile-data", str(stopped_data)],
                capture_output=True, text=True,
            )
            self.assertIn("invalid stopped Profile Data evidence", missing_report.stderr)
            reports["search"]["stopped_profile_data"] = {
                "sha256": "f" * 64, "profile_a": "profile_first", "profile_b": "profile_second",
            }
            report_path.write_text(json.dumps(reports["search"]), encoding="utf-8")
            missing_image = subprocess.run(profile_command, capture_output=True, text=True)
            self.assertIn("expected the stopped Profile Data image", missing_image.stderr)
            self.assertFalse(state_output.exists())
            del reports["search"]["stopped_profile_data"]
            report_path.write_text(json.dumps(reports["search"]), encoding="utf-8")

            cross = search_state_dir / "a_sees_b.ppm"
            cross.unlink()
            cross.hardlink_to(search_state_dir / "b_own.ppm")
            invalid = subprocess.run(profile_command, capture_output=True, text=True)
            self.assertNotEqual(invalid.returncode, 0)
            self.assertIn("separate file for the a_sees_b profile search", invalid.stderr)
            self.assertFalse(state_output.exists())
            cross.unlink()

            leaked = (search_state_dir / "b_own.ppm").read_bytes()
            cross.write_bytes(leaked)
            profile_digests["a_sees_b"] = hashlib.sha256(leaked).hexdigest()
            report_path.write_text(json.dumps(reports["search"]), encoding="utf-8")
            invalid = subprocess.run(profile_command, capture_output=True, text=True)
            self.assertNotEqual(invalid.returncode, 0)
            self.assertIn("a_sees_b capture does not show", invalid.stderr)
            self.assertFalse(state_output.exists())
            del reports["search"]["profile_search_sha256"]

            pointer_command = command.copy()
            pointer_output = root / "pointer.json"
            pointer_command[pointer_command.index("--output") + 1] = str(pointer_output)
            for role, path in pre_click.items():
                pointer_command.extend((f"--before-{role.replace('_', '-')}", str(path)))
            reports["search"]["pre_click_sha256"] = click_digests
            reports["search"]["destination_sha256"] = {
                role: hashlib.sha256(data).hexdigest() for role, data in (
                    ("file_preview", preview_frame), ("folder_first_page", page_frame), ("note", opened_frame),
                )
            }
            report_path.write_text(json.dumps(reports["search"]), encoding="utf-8")
            accepted = subprocess.run(pointer_command, capture_output=True, text=True)
            self.assertEqual(accepted.returncode, 0, accepted.stderr)
            self.assertEqual(json.loads(pointer_output.read_text())["pre_click_sha256"], click_digests)
            self.assertEqual(json.loads(pointer_output.read_text())["destination_sha256"],
                             reports["search"]["destination_sha256"])
            pointer_output.unlink()

            relogin.write_bytes(relogin_frame)
            reports["search"]["search_state_sha256"] = search_state_digests
            reports["search"]["profile_search_sha256"] = write_profile_search_captures(
                search_state_dir, "ja",
            )
            report_path.write_text(json.dumps(reports["search"]), encoding="utf-8")
            full_command = pointer_command + [
                "--require-full-captures", "--search-state-captures", str(search_state_dir),
                "--profile-search-captures", str(search_state_dir),
            ]
            accepted = subprocess.run(full_command, capture_output=True, text=True)
            self.assertEqual(accepted.returncode, 0, accepted.stderr)
            full_receipt = json.loads(pointer_output.read_text())
            for field in ("pre_click_sha256", "destination_sha256",
                          "search_state_sha256", "profile_search_sha256"):
                self.assertEqual(full_receipt[field], reports["search"][field])
            self.assertFalse(full_receipt["release_accepted"])
            pointer_output.unlink()

            for missing_option in ("--before-note", "--search-state-captures", "--profile-search-captures"):
                with self.subTest(missing_option=missing_option):
                    index = full_command.index(missing_option)
                    incomplete = full_command[:index] + full_command[index + 2:]
                    rejected = subprocess.run(incomplete, capture_output=True, text=True)
                    self.assertNotEqual(rejected.returncode, 0)
                    self.assertIn("full capture evidence requires", rejected.stderr)
                    self.assertFalse(pointer_output.exists())
            del reports["search"]["search_state_sha256"]
            del reports["search"]["profile_search_sha256"]
            report_path.write_text(json.dumps(reports["search"]), encoding="utf-8")

            # The same document can pass the visual check yet come from a
            # different screenshot than the one observed after the click.
            opened.write_bytes(frame)
            different = subprocess.run(pointer_command, capture_output=True, text=True)
            self.assertNotEqual(different.returncode, 0)
            self.assertIn("note destination capture digest", different.stderr)
            self.assertFalse(pointer_output.exists())
            opened.write_bytes(opened_frame)

            destination_digests = reports["search"].pop("destination_sha256")
            report_path.write_text(json.dumps(reports["search"]), encoding="utf-8")
            missing = subprocess.run(pointer_command, capture_output=True, text=True)
            self.assertNotEqual(missing.returncode, 0)
            self.assertIn("destination digests for all three targets", missing.stderr)
            self.assertFalse(pointer_output.exists())
            reports["search"]["destination_sha256"] = destination_digests
            report_path.write_text(json.dumps(reports["search"]), encoding="utf-8")

            partial = subprocess.run(pointer_command[:-2], capture_output=True, text=True)
            self.assertNotEqual(partial.returncode, 0)
            self.assertIn("capture for each of the three targets", partial.stderr)
            self.assertFalse(pointer_output.exists())
            pre_click["note"].unlink()
            pre_click["note"].hardlink_to(pre_click["folder_first_page"])
            duplicate = subprocess.run(pointer_command, capture_output=True, text=True)
            self.assertNotEqual(duplicate.returncode, 0)
            self.assertIn("separate file for the note pre-click capture", duplicate.stderr)
            self.assertFalse(pointer_output.exists())
            pre_click["note"].unlink()
            pre_click["note"].write_bytes(pre_click_frames["folder_first_page"])
            rejected = subprocess.run(pointer_command, capture_output=True, text=True)
            self.assertNotEqual(rejected.returncode, 0)
            self.assertIn("note pre-click capture digest", rejected.stderr)
            self.assertFalse(pointer_output.exists())

            note_only = search_frames.HomeSearchFramesTest.frame((search_frames.NOTE,), locale="ja")
            pre_click["file_preview"].write_bytes(note_only)
            click_digests["file_preview"] = hashlib.sha256(note_only).hexdigest()
            report_path.write_text(json.dumps(reports["search"]), encoding="utf-8")
            rejected = subprocess.run(pointer_command, capture_output=True, text=True)
            self.assertNotEqual(rejected.returncode, 0)
            self.assertIn("file_preview pre-click capture", rejected.stderr)
            self.assertFalse(pointer_output.exists())
            del reports["search"]["pre_click_sha256"]
            del reports["search"]["destination_sha256"]
            report_path.write_text(json.dumps(reports["search"]), encoding="utf-8")

            command[command.index("--output") + 1] = str(root / "bad-files.json")
            for path, wrong, right, kind in (
                (preview, page_frame, preview_frame, "preview"),
                (page, preview_frame, page_frame, "first page"),
            ):
                with self.subTest(kind=kind):
                    path.write_bytes(wrong)
                    invalid = subprocess.run(command, capture_output=True, text=True)
                    self.assertNotEqual(invalid.returncode, 0)
                    self.assertIn(f"Files {kind} capture does not show the fixed destination", invalid.stderr)
                    self.assertFalse((root / "bad-files.json").exists())
                    path.write_bytes(right)

            page.unlink()
            page.symlink_to(preview)
            invalid = subprocess.run(command, capture_output=True, text=True)
            self.assertNotEqual(invalid.returncode, 0)
            self.assertIn("expected a separate file for the Files first page capture", invalid.stderr)
            self.assertFalse((root / "bad-files.json").exists())

            page.unlink()
            os.mkfifo(page)
            invalid = subprocess.run(command, capture_output=True, text=True, timeout=5)
            self.assertNotEqual(invalid.returncode, 0)
            self.assertIn("expected a regular Files first page capture", invalid.stderr)
            self.assertFalse((root / "bad-files.json").exists())
            page.unlink()
            page.write_bytes(page_frame)

            command[command.index("--output") + 1] = str(root / "bad-captures.json")
            for captured in (reference, opened):
                with self.subTest(captured=captured.name):
                    captured.write_bytes(synthetic_frame(heading, title))
                    invalid = subprocess.run(command, capture_output=True, text=True)
                    self.assertNotEqual(invalid.returncode, 0)
                    self.assertIn("Notes capture does not show the fixed document", invalid.stderr)
                    self.assertFalse((root / "bad-captures.json").exists())
                    captured.write_bytes(frame)

            opened.unlink()
            opened.hardlink_to(reference)
            invalid = subprocess.run(command, capture_output=True, text=True)
            self.assertNotEqual(invalid.returncode, 0)
            self.assertIn("expected a separate file for the Notes capture", invalid.stderr)
            self.assertFalse((root / "bad-captures.json").exists())
            opened.unlink()
            opened.write_bytes(frame)

            invalid_output = root / "invalid.json"
            command[command.index("--output") + 1] = str(invalid_output)
            control_kernel = root / "control" / "kernel.bzImage"
            original_kernel = control_kernel.read_bytes()
            control_build = root / "control" / "build.json"
            control_report = root / "control.json"

            def replace_control_kernel(payload):
                control_kernel.write_bytes(payload)
                new_digest = hashlib.sha256(payload).hexdigest()
                build = json.loads(control_build.read_text(encoding="utf-8"))
                build["kernel.bzImage"] = new_digest
                control_build.write_text(json.dumps(build), encoding="utf-8")
                reports["control"]["artifacts"]["kernel.bzImage"] = new_digest
                control_report.write_text(json.dumps(reports["control"]), encoding="utf-8")

            replace_control_kernel(b"synthetic differently built control kernel")
            invalid = subprocess.run(command, capture_output=True, text=True)
            self.assertNotEqual(invalid.returncode, 0)
            self.assertIn("same kernel", invalid.stderr)
            self.assertFalse(invalid_output.exists())
            replace_control_kernel(original_kernel)

            system = root / "search" / "system.raw"
            packages = root / "search-packages"
            wrong_manifests = ((manifests / "org.nagi.home.manifest").read_bytes(), None)
            for manifest in wrong_manifests:
                with self.subTest(embedded_manifest=manifest is not None):
                    output = root / f"bad-{manifest is not None}.json"
                    command[command.index("--output") + 1] = str(output)
                    (packages / "home.xapp").write_bytes(
                        fixture_package(manifest) if manifest is not None else b"plain text"
                    )
                    subprocess.run(["mke2fs", "-q", "-F", "-t", "ext4", "-b", "4096", "-d",
                                    str(packages), str(system), "2048"],
                                   check=True, capture_output=True)
                    actual = hashlib.sha256(system.read_bytes()).hexdigest()
                    build_path = root / "search" / "build.json"
                    build = json.loads(build_path.read_text(encoding="utf-8"))
                    build["system.raw"] = actual
                    build_path.write_text(json.dumps(build), encoding="utf-8")
                    reports["search"]["artifacts"]["system.raw"] = actual
                    (root / "search.json").write_text(json.dumps(reports["search"]), encoding="utf-8")
                    invalid = subprocess.run(command, capture_output=True, text=True)
                    self.assertNotEqual(invalid.returncode, 0)
                    self.assertIn("System Home package manifest", invalid.stderr)
                    self.assertFalse(output.exists())

            command[command.index("--output") + 1] = str(invalid_output)
            (root / "search" / "kernel.bzImage").write_bytes(b"changed synthetic input")
            invalid = subprocess.run(command, capture_output=True, text=True)
            self.assertNotEqual(invalid.returncode, 0)
            self.assertIn("bundle digest mismatch", invalid.stderr)
            self.assertFalse(invalid_output.exists())


class PinnedHomePairTests(unittest.TestCase):
    EXPECTED_RUNS = {"search": (101, 1), "control": (102, 1)}

    def pinned_receipts(self, root):
        from pinned_candidate_receipt import ARTIFACTS, HOME_SEARCH_SCENARIOS, begin, complete
        from run_main_image_scenarios import HOME_PUBLIC_CHECKS

        receipts = {}
        for index, (mode, scenario) in enumerate(HOME_SEARCH_SCENARIOS.items()):
            directory = root / mode
            directory.mkdir()
            begin(directory, "1" * 40, "2" * 40, 101 + index, 1)
            digests = dict.fromkeys(ARTIFACTS, "a" * 64)
            digests.update({"system.raw": "bc"[index] * 64, "init": "de"[index] * 64})
            manifest = "ef"[index] * 64
            result = {"scope": "development_guest", "scenario": scenario, "locale": "en",
                      "source": "1" * 40, "passed": True, "release_accepted": False,
                      "checks": dict.fromkeys(HOME_PUBLIC_CHECKS[scenario], True),
                      "home_manifest_sha256": manifest, "kernel_sha256": "a" * 64}
            if mode == "search":
                result["after_relogin_media"] = ["system", "data"]
            receipts[mode] = complete(directory, 101 + index, 1, "success",
                                      {"source": "1" * 40, **digests, "home_manifest_sha256": manifest},
                                      {"home-search": result}, digests, home_search=mode)
        return receipts

    def test_pinned_pair_validates_independent_successful_runs(self):
        from home_search_receipt import complete_pinned_pair

        with tempfile.TemporaryDirectory() as scratch:
            receipts = self.pinned_receipts(Path(scratch))
        result = complete_pinned_pair(receipts, "1" * 40, "2" * 40, self.EXPECTED_RUNS)
        self.assertEqual(result["runs"], {
            "search": {"run_id": 101, "run_attempt": 1},
            "control": {"run_id": 102, "run_attempt": 1},
        })
        self.assertEqual(result["kernel_sha256"], "a" * 64)
        self.assertEqual(result["init_sha256"], {"search": "d" * 64, "control": "e" * 64})
        self.assertIs(result["release_accepted"], False)
        self.assertNotIn("home_search", result)

    def test_pinned_pair_rejects_mismatched_or_incomplete_evidence(self):
        from home_search_receipt import complete_pinned_pair

        with tempfile.TemporaryDirectory() as scratch:
            receipts = self.pinned_receipts(Path(scratch))
        for group, key, value in (
            (None, "workflow_source", "3" * 40),
            (None, "source", "3" * 40),
            (None, "run_id", 101),
            (None, "run_attempt", True),
            (None, "outcome", "failed"),
            (None, "guest_flows", {"home-search": 1}),
            (None, "screen", "unexpected"),
            ("artifacts", "system.raw", "b" * 64),
            ("artifacts", "init", "d" * 64),
            ("artifacts", "kernel.bzImage", "b" * 64),
            ("home_search", "scenario", "home-search-setup"),
            ("home_search", "home_manifest_sha256", "e" * 64),
            ("home_search", "checks", {}),
            ("home_search", "screenshot", "unexpected"),
        ):
            with self.subTest(group=group, key=key), self.assertRaises(ValueError):
                changed = copy.deepcopy(receipts)
                control = changed["control"]
                target = control[group] if group else control
                target[key] = value
                complete_pinned_pair(changed, "1" * 40, "2" * 40, self.EXPECTED_RUNS)
        for invalid in (None, ["system"]):
            with self.subTest(third_boot_media=invalid), self.assertRaisesRegex(
                ValueError, "invalid pinned search Home observations",
            ):
                changed = copy.deepcopy(receipts)
                result = changed["search"]["home_search"]
                if invalid is None:
                    del result["after_relogin_media"]
                else:
                    result["after_relogin_media"] = invalid
                complete_pinned_pair(changed, "1" * 40, "2" * 40, self.EXPECTED_RUNS)
        with self.assertRaisesRegex(ValueError, "two separate pinned runs"):
            same_run = copy.deepcopy(receipts)
            same_run["control"]["run_id"] = 101
            same_run["control"]["run_attempt"] = 2
            complete_pinned_pair(same_run, "1" * 40, "2" * 40, {"search": (101, 1), "control": (101, 2)})
        different_kernel = copy.deepcopy(receipts)
        different_kernel["control"]["artifacts"]["kernel.bzImage"] = "b" * 64
        different_kernel["control"]["home_search"]["kernel_sha256"] = "b" * 64
        with self.assertRaisesRegex(ValueError, "same kernel"):
            complete_pinned_pair(different_kernel, "1" * 40, "2" * 40, self.EXPECTED_RUNS)

    def test_pinned_pair_cli_writes_only_after_validation(self):
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            self.pinned_receipts(root)
            output = root / "paired.json"
            command = [
                sys.executable, "-B", str(Path(__file__).with_name("home_search_receipt.py")),
                "--pinned-pair", "--source", "1" * 40, "--workflow-source", "2" * 40,
                "--search-run", "101", "1", "--control-run", "102", "1",
                "--search-completed", str(root / "search" / "completed.json"),
                "--control-completed", str(root / "control" / "completed.json"),
                "--output", str(output),
            ]
            wrong_source = command.copy()
            wrong_source[wrong_source.index("--source") + 1] = "3" * 40
            failed = subprocess.run(wrong_source, capture_output=True, text=True, timeout=10)
            self.assertNotEqual(failed.returncode, 0)
            self.assertFalse(output.exists())

            control = root / "control" / "completed.json"
            original = json.dumps(json.loads(control.read_text()))
            for field, conflicting in (("release_accepted", "true"), ("passed", "false")):
                # Keep the valid value last so a last-value-wins loader would accept the receipt.
                with self.subTest(duplicate=field):
                    label = json.dumps(field) + ": "
                    self.assertIn(label, original)
                    control.write_text(original.replace(label, f"{label}{conflicting}, {label}", 1))
                    duplicate = subprocess.run(command, capture_output=True, text=True, timeout=10)
                    produced_output = output.exists()
                    output.unlink(missing_ok=True)
                    self.assertNotEqual(duplicate.returncode, 0)
                    self.assertIn("duplicate Home search JSON field", duplicate.stderr)
                    self.assertFalse(produced_output)
            control.write_text(original)

            for field, unexpected in (("run_id", 103), ("run_attempt", 2)):
                with self.subTest(unexpected_identity=field):
                    other_run = json.loads(original)
                    other_run[field] = unexpected
                    control.write_text(json.dumps(other_run))
                    rejected = subprocess.run(command, capture_output=True, text=True, timeout=10)
                    produced_output = output.exists()
                    output.unlink(missing_ok=True)
                    self.assertNotEqual(rejected.returncode, 0)
                    self.assertIn("control Home run identity differs", rejected.stderr)
                    self.assertFalse(produced_output)
            control.write_text(original)

            passed = subprocess.run(command, capture_output=True, text=True, timeout=10)
            self.assertEqual(passed.returncode, 0, passed.stderr)
            self.assertFalse(json.loads(output.read_text())["release_accepted"])
