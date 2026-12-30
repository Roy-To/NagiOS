import copy
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

from build_main_image import newc
from home_search_receipt import complete
from main_image_evidence import BUNDLE_FILES, INPUT_ACCEPTANCE_PACKAGES


class HomeSearchReceiptTest(unittest.TestCase):
    def inputs(self):
        source = "1" * 40
        artifact_names = (*BUNDLE_FILES, "init")
        identities = {
            "search": {"source": source, "artifacts": dict.fromkeys(artifact_names, "a" * 64)},
            "control": {"source": source, "artifacts": dict.fromkeys(artifact_names, "b" * 64)},
        }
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
        receipt = complete(*self.inputs())
        self.assertEqual(receipt["scope"], "development_home_search")
        self.assertFalse(receipt["release_accepted"])
        self.assertEqual(receipt["observations"]["search"]["both_enabled"], {"files": 2, "notes": 1})
        self.assertEqual(len(set(receipt["system_sha256"].values())), 2)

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

        same_bundle = {"search": identities["search"], "control": identities["search"]}
        with self.assertRaises(ValueError):
            complete(reports, same_bundle, manifests)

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

    @unittest.skipUnless(shutil.which("mke2fs") and shutil.which("debugfs"), "requires e2fsprogs")
    def test_cli_checks_actual_bundle_digests_before_writing(self):
        reports, identities, _ = self.inputs()
        source = identities["search"]["source"]
        script = Path(__file__).with_name("home_search_receipt.py")
        manifests = script.resolve().parents[2] / "user/nagi-init/manifests"
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            output = root / "completed.json"
            command = [sys.executable, "-B", str(script), "--source", source,
                       "--output", str(output)]
            for mode, filename in (("search", "org.nagi.home.search-dev.manifest"),
                                   ("control", "org.nagi.home.manifest")):
                bundle = root / mode
                bundle.mkdir()
                packages = root / (mode + "-packages")
                packages.mkdir()
                for name in INPUT_ACCEPTANCE_PACKAGES:
                    (packages / name).write_text(f"{mode} {name}", encoding="utf-8")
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
                manifest_sha = hashlib.sha256((manifests / filename).read_bytes()).hexdigest()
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

            invalid_output = root / "invalid.json"
            command[command.index("--output") + 1] = str(invalid_output)
            (root / "search" / "kernel.bzImage").write_bytes(b"changed synthetic input")
            invalid = subprocess.run(command, capture_output=True, text=True)
            self.assertNotEqual(invalid.returncode, 0)
            self.assertIn("bundle digest mismatch", invalid.stderr)
            self.assertFalse(invalid_output.exists())
