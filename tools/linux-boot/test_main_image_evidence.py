"""Host-only tests for fixed test-bundle evidence."""
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from build_main_image import newc
from main_image_evidence import (
    BUNDLE_FILES, FOCUS_PAINT_MARKER, PACKAGE_LOGIN_WITNESS, evidence, input_acceptance_preflight, require_guest_check,
    require_input_acceptance,
)


class EvidenceTests(unittest.TestCase):
    def test_home_focus_witness_requires_matching_init_manifest_and_runner(self):
        with tempfile.TemporaryDirectory() as tmp:
            bundle = Path(tmp)
            source = "a" * 40
            for linked, recorded, display, requested, rejected_mode in (
                (False, False, True, False, None),
                (True, True, True, True, None),
                (True, False, True, False, "pinned init"),
                (False, True, True, True, "pinned init"),
                (True, True, False, True, "Home notification"),
                (True, True, True, False, "enabled together"),
                (False, False, True, True, "enabled together"),
            ):
                with self.subTest(linked=linked, recorded=recorded, display=display,
                                  requested=requested):
                    init = FOCUS_PAINT_MARKER if linked else b"init"
                    build = {"source": source, "init": hashlib.sha256(init).hexdigest(),
                             "home_notification_display": display}
                    for name in BUNDLE_FILES:
                        contents = (newc([("init", 0o100755, init)], {})
                                    if name == "initramfs.cpio" else name.encode())
                        (bundle / name).write_bytes(contents)
                        build[name] = hashlib.sha256(contents).hexdigest()
                    if recorded:
                        build["home_focus_witness"] = True
                    (bundle / "build.json").write_text(json.dumps(build))
                    if rejected_mode:
                        with self.assertRaisesRegex(ValueError, rejected_mode):
                            evidence(bundle, source, home_focus_cycle=requested)
                    else:
                        self.assertEqual(
                            evidence(bundle, source, home_focus_cycle=requested)["artifacts"]["init"],
                            build["init"],
                        )

    def test_login_witness_capability_matches_the_pinned_init(self):
        with tempfile.TemporaryDirectory() as tmp:
            bundle = Path(tmp)
            source = "a" * 40
            for linked, recorded, interrupt in (
                (False, False, False), (False, False, True), (True, True, True),
                (True, False, True), (False, True, True), (True, True, False),
            ):
                with self.subTest(linked=linked, recorded=recorded, interrupt=interrupt):
                    init = PACKAGE_LOGIN_WITNESS.encode("ascii") if linked else b"init"
                    build = {"source": source, "init": hashlib.sha256(init).hexdigest()}
                    for name in BUNDLE_FILES:
                        contents = (newc([("init", 0o100755, init)], {})
                                    if name == "initramfs.cpio" else name.encode())
                        (bundle / name).write_bytes(contents)
                        build[name] = hashlib.sha256(contents).hexdigest()
                    if recorded:
                        build["package_login_witness"] = True
                    if interrupt:
                        build["package_bootstrap_interrupt"] = True
                    (bundle / "build.json").write_text(json.dumps(build))
                    if linked == recorded and (not linked or interrupt):
                        self.assertEqual(evidence(bundle, source)["artifacts"]["init"], build["init"])
                    else:
                        with self.assertRaisesRegex(ValueError, "Login witness"):
                            evidence(bundle, source)

    def test_pinned_source_overrides_workflow_sha_for_both_input_routes(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            bundle = root / "bundle"
            bundle.mkdir()
            source = "a" * 40
            (bundle / "build.json").write_text(json.dumps({"source": source}))
            report = root / "report"
            runner = Path(__file__).with_name("run_main_image_flow.py")
            result = subprocess.run(
                [sys.executable, "-B", str(runner), str(bundle), str(report),
                 "--locale", "en", "--both-inputs", "--include-home", "--source", source],
                env={**os.environ, "GITHUB_SHA": "b" * 40},
                capture_output=True, text=True, check=False,
            )
            self.assertEqual(result.returncode, 1, result.stderr)
            routes = json.loads(result.stdout)["routes"]
            for device in ("keyboard", "pointer"):
                self.assertIn("kernel.bzImage", routes[device]["error"])

    def test_input_acceptance_requires_both_paths_for_each_app_and_fixed_bundle(self):
        from copy import deepcopy

        identity = {"source": "a" * 40,
                    "artifacts": {name: "b" * 64 for name in (*BUNDLE_FILES, "init")}}
        receipt = {**identity, "scope": "development_guest_input", "passed": True,
                   "home_close_inputs": {"keyboard": "escape", "pointer": "escape"},
                   "criteria": {
                       app: {device: {"opened": True, "acted": True, "returned": True}
                             for device in ("keyboard", "pointer")}
                       for app in ("calendar", "files", "home", "notes", "settings")
                   }}
        require_input_acceptance(receipt, identity)

        false_pointer_close = dict(receipt, home_close_inputs={"keyboard": "escape", "pointer": "pointer"})
        with self.assertRaisesRegex(ValueError, "Home close"):
            require_input_acceptance(false_pointer_close, identity)

        keyboard_only = deepcopy(receipt)
        del keyboard_only["criteria"]["home"]["pointer"]
        with self.assertRaisesRegex(ValueError, "home"):
            require_input_acceptance(keyboard_only, identity)
        visited_only = deepcopy(receipt)
        visited_only["criteria"]["settings"]["pointer"]["acted"] = False
        with self.assertRaisesRegex(ValueError, "settings.*pointer"):
            require_input_acceptance(visited_only, identity)
        missing_app = deepcopy(receipt)
        del missing_app["criteria"]["calendar"]
        with self.assertRaisesRegex(ValueError, "five"):
            require_input_acceptance(missing_app, identity)
        wrong_bundle = deepcopy(receipt)
        wrong_bundle["artifacts"]["system.raw"] = "c" * 64
        with self.assertRaisesRegex(ValueError, "fixed source and artifacts"):
            require_input_acceptance(wrong_bundle, identity)
        host_preflight = dict(receipt, scope="input_acceptance_preflight")
        with self.assertRaisesRegex(ValueError, "successful development guest input"):
            require_input_acceptance(host_preflight, identity)

    @unittest.skipUnless(shutil.which("mke2fs") and shutil.which("debugfs"), "requires e2fsprogs")
    def test_input_preflight_requires_all_five_regular_nonempty_packages(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            bundle = root / "bundle"
            apps = root / "apps"
            bundle.mkdir()
            apps.mkdir()
            for name in ("calendar", "files", "notes", "settings"):
                (apps / f"{name}.xapp").write_bytes(name.encode())
            build = {"source": "a" * 40, "init": hashlib.sha256(b"init").hexdigest()}
            for name in BUNDLE_FILES:
                if name != "system.raw":
                    contents = (newc([("init", 0o100755, b"init")], {})
                                if name == "initramfs.cpio" else name.encode())
                    (bundle / name).write_bytes(contents)
                    build[name] = hashlib.sha256(contents).hexdigest()

            def rebuild_system():
                system = bundle / "system.raw"
                system.unlink(missing_ok=True)
                subprocess.run(
                    ["mke2fs", "-q", "-t", "ext4", "-b", "4096", "-d", str(apps),
                     str(system), "1024"], check=True, capture_output=True,
                )
                build["system.raw"] = hashlib.sha256(system.read_bytes()).hexdigest()
                (bundle / "build.json").write_text(json.dumps(build))

            home = apps / "home.xapp"
            rebuild_system()
            with self.assertRaisesRegex(ValueError, "home.xapp"):
                input_acceptance_preflight(bundle, build["source"])
            home.mkdir()
            rebuild_system()
            with self.assertRaisesRegex(ValueError, "home.xapp"):
                input_acceptance_preflight(bundle, build["source"])
            home.rmdir()
            home.touch()
            rebuild_system()
            with self.assertRaisesRegex(ValueError, "home.xapp"):
                input_acceptance_preflight(bundle, build["source"])

            home.write_bytes(b"synthetic Home")
            rebuild_system()
            result = input_acceptance_preflight(bundle, build["source"])
            self.assertEqual(result["scope"], "input_acceptance_preflight")
            self.assertEqual(
                result["packages"],
                ["calendar.xapp", "files.xapp", "home.xapp", "notes.xapp", "settings.xapp"],
            )
            self.assertEqual(result["artifacts"]["system.raw"], build["system.raw"])
            with self.assertRaisesRegex(ValueError, "successful development guest check"):
                require_guest_check(result, result)
            with self.assertRaisesRegex(ValueError, "source"):
                input_acceptance_preflight(bundle, "c" * 40)
            with (bundle / "system.raw").open("ab") as stream:
                stream.write(b"modified")
            with self.assertRaisesRegex(ValueError, "bundle digest mismatch: system.raw"):
                input_acceptance_preflight(bundle, build["source"])

    def test_hash_must_match_the_bytes_and_the_checkout(self):
        with tempfile.TemporaryDirectory() as tmp:
            bundle = Path(tmp)
            build = {"source": "a" * 40, "init": hashlib.sha256(b"init").hexdigest()}
            for name in BUNDLE_FILES:
                contents = (newc([("init", 0o100755, b"init")], {})
                            if name == "initramfs.cpio" else name.encode())
                (bundle / name).write_bytes(contents)
                build[name] = hashlib.sha256(contents).hexdigest()
            (bundle / "build.json").write_text(json.dumps(build))
            result = evidence(bundle, build["source"])
            self.assertEqual(result["artifacts"]["initramfs.cpio"], build["initramfs.cpio"])
            with self.assertRaises(ValueError):
                evidence(bundle, "c" * 40)
            (bundle / "system.raw").write_bytes(b"modified")
            with self.assertRaises(ValueError):
                evidence(bundle, build["source"])

    def test_host_or_unidentified_results_cannot_qualify_as_guest_checks(self):
        for scope in ("host_fixture", "product_acceptance", None):
            with self.subTest(scope=scope), self.assertRaises(ValueError):
                require_guest_check({"scope": scope, "passed": True}, {})
        with self.assertRaises(ValueError):
            require_guest_check({"scope": "development_guest", "passed": True}, {})

    def test_qualified_bundle_run_stays_a_development_guest_check(self):
        identity = {"source": "a" * 40,
                    "artifacts": {name: "b" * 64 for name in (*BUNDLE_FILES, "init")}}
        result = {**identity, "scope": "development_guest", "passed": True,
                  "criteria": {f"{stage}_{app}": True
                               for stage in ("reopened", "stored")
                               for app in ("notes", "calendar", "files")}}
        require_guest_check(result, identity)
        for key in result["criteria"]:
            missing = dict(result["criteria"])
            missing.pop(key)
            with self.subTest(missing=key), self.assertRaises(ValueError):
                require_guest_check({**result, "criteria": missing}, identity)
        invalid = dict(result["criteria"], stored_notes=False)
        with self.assertRaises(ValueError):
            require_guest_check({**result, "criteria": invalid}, identity)

    def test_incomplete_observation_exits_unsuccessfully_and_saves_failure(self):
        from unittest.mock import patch
        import run_main_image_flow as flow

        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            bundle = base / "bundle"
            output = base / "output"
            bundle.mkdir()
            (bundle / "data-template.raw").write_bytes(b"synthetic")
            identity = {"source": "a" * 40,
                        "artifacts": {name: "b" * 64 for name in (*BUNDLE_FILES, "init")}}
            identity["artifacts"]["data-template.raw"] = hashlib.sha256(b"synthetic").hexdigest()
            with (
                patch.object(flow, "evidence", return_value=identity),
                patch.object(flow, "Guest") as guest,
                patch.object(flow.Flow, "first_boot"),
                patch.object(flow.Flow, "second_boot", return_value={"notes": True}),
                patch.object(flow, "saved_text", return_value={
                    "notes": True, "calendar": True, "files": True,
                }),
                patch("sys.argv", ["flow", str(bundle), str(output), "--locale", "en"]),
                self.assertRaises(SystemExit) as termination,
            ):
                flow.main()
            self.assertEqual(termination.exception.code, 1)
            self.assertEqual(guest.call_count, 2)
            saved = json.loads((output / "result.json").read_text())
            self.assertIs(saved["passed"], False)
            self.assertIn("guest criteria were not all observed", saved["error"])

    def test_failed_boot_preflight_writes_a_receipt_and_never_constructs_guest(self):
        from unittest.mock import patch
        import run_main_image_flow as flow

        for failure in ("bundle", "data"):
            with self.subTest(failure=failure), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                bundle = root / "bundle"
                bundle.mkdir()
                identity = {"source": "a" * 40, "artifacts": {}}
                with (
                    patch.object(flow, "evidence", return_value=identity,
                                 side_effect=ValueError("bad bundle") if failure == "bundle" else None),
                    patch.object(flow, "Guest") as guest,
                ):
                    outcome = flow.Flow(bundle, root / "report", "en").run()
                guest.assert_not_called()
                self.assertIs(outcome["passed"], False)
                self.assertIn("bad bundle" if failure == "bundle" else "data-template.raw",
                              outcome["error"])
                self.assertEqual(json.loads((root / "report/result.json").read_text()), outcome)

    def test_an_unverified_data_copy_cannot_be_used_to_boot(self):
        from unittest.mock import patch
        import run_main_image_flow as flow

        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            bundle = base / "bundle"
            bundle.mkdir()
            (bundle / "data-template.raw").write_bytes(b"verified")
            identity = {"source": "a" * 40, "artifacts": {
                "data-template.raw": hashlib.sha256(b"verified").hexdigest(),
            }}
            with (
                patch.object(flow, "evidence", return_value=identity),
                patch.object(flow, "Guest") as guest,
                patch.object(flow.shutil, "copyfile",
                             side_effect=lambda _src, dest: dest.write_bytes(b"wrong")),
            ):
                result = flow.Flow(bundle, base / "report", "en").run()
            guest.assert_not_called()
            self.assertIs(result["passed"], False)
            self.assertIn("Data copy", result["error"])

    def test_guest_cleanup_cannot_hide_the_failed_boot(self):
        from unittest.mock import patch
        import run_main_image_flow as flow

        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            bundle = base / "bundle"
            bundle.mkdir()
            initial = b"synthetic"
            (bundle / "data-template.raw").write_bytes(initial)
            identity = {"source": "a" * 40, "artifacts": {
                "data-template.raw": hashlib.sha256(initial).hexdigest(),
            }}
            with (
                patch.object(flow, "evidence", return_value=identity),
                patch.object(flow, "Guest") as guest,
                patch.object(flow.Flow, "first_boot",
                             side_effect=flow.FlowError("guest stopped before READY")),
                patch.object(flow.Flow, "second_boot") as second_boot,
            ):
                guest.return_value.stop.side_effect = OSError("serial capture unavailable")
                result = flow.Flow(bundle, base / "report", "en").run()
            guest.return_value.stop.assert_called_once_with()
            second_boot.assert_not_called()
            self.assertIs(result["passed"], False)
            self.assertEqual(result["error"], "guest stopped before READY")
            self.assertEqual(result["cleanup_error"], "serial capture unavailable")

    def test_inventory_readback_rejects_a_byte_identical_replacement_data_disk(self):
        from unittest.mock import patch
        import run_main_image_flow as flow

        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            bundle = base / "bundle"
            bundle.mkdir()
            initial = b"synthetic"
            (bundle / "data-template.raw").write_bytes(initial)
            identity = {"source": "a" * 40, "artifacts": {
                "data-template.raw": hashlib.sha256(initial).hexdigest(),
            }}
            output = base / "report"

            def replace_after_stop():
                replacement = output / "replacement.raw"
                replacement.write_bytes(initial)
                replacement.replace(output / "run/data.raw")

            with (
                patch.object(flow, "evidence", return_value=identity),
                patch.object(flow, "Guest") as guest,
                patch.object(flow.Flow, "first_boot"),
                patch.object(flow.Flow, "second_boot") as second_boot,
                patch.object(flow, "read_installed_inventory") as readback,
            ):
                guest.return_value.stop.side_effect = replace_after_stop
                result = flow.Flow(bundle, output, "en", source=identity["source"],
                                   inventory_inputs=(base / "key.raw", base / "receipt")).run()
            self.assertEqual(result["error"], "the original Data copy was replaced")
            readback.assert_not_called()
            second_boot.assert_not_called()
            self.assertFalse(result["passed"])
            self.assertNotIn("package_inventory", result)

    def test_a_nonobject_bundle_manifest_fails_with_a_receipt(self):
        from unittest.mock import patch
        import run_main_image_flow as flow

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            bundle = root / "bundle"
            bundle.mkdir()
            (bundle / "build.json").write_text("[]")
            with (
                patch.dict(flow.os.environ, {"GITHUB_SHA": "a" * 40}),
                patch.object(flow, "Guest") as guest,
            ):
                result = flow.Flow(bundle, root / "report", "en").run()
            guest.assert_not_called()
            self.assertIs(result["passed"], False)
            self.assertEqual(result["error"], "bundle manifest must be a JSON object")
            self.assertEqual(json.loads((root / "report/result.json").read_text()), result)
