"""Tests for building the generated template outside the repository (host-only).

The build tests run the real generator, Git and Cargo without network access. They
are skipped, never passed, when Cargo or the real `nagi-pkg` is not available.
"""
import json
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import external_build
import generated_check
import validate

CARGO = shutil.which("cargo") is not None
REAL_VALIDATOR = validate.VALIDATOR.is_file() and not validate.VALIDATOR.is_symlink()


class BoundaryTests(unittest.TestCase):
    def test_only_a_full_commit_sha_is_accepted_and_nothing_runs_otherwise(self):
        with patch.object(validate.subprocess, "Popen",
                          side_effect=AssertionError("no process may start")):
            for revision in ("main", "aa2d6970", "A" * 40, "g" * 40, "", "a" * 40 + "\n"):
                with self.subTest(revision=revision):
                    result = external_build.check_external(revision)
                    self.assertEqual(("failed", "full_sdk_commit_sha_required", False),
                                     (result["status"], result["reason"], result["built"]))

    def test_missing_cargo_is_unavailable_not_passed(self):
        with patch.object(external_build.shutil, "which", return_value=None):
            self.assertEqual("unavailable", external_build.check_external()["status"])
            self.assertEqual(2, external_build.main([]))

    def test_packages_outside_the_pinned_sdk_are_rejected(self):
        reference, revision = {"git": "https://example.invalid/sdk"}, "a" * 40
        source = "git+https://example.invalid/sdk?rev={0}#{0}".format(revision)
        good = [{"name": "level-zero", "source": None},
                {"name": "nagi-sdk", "source": source}, {"name": "nagi-model", "source": source}]
        external_build._check_packages(json.dumps({"packages": good}), reference, revision)
        for bad in (good[:2], good + [{"name": "nagi-init", "source": source}],
                    good[:2] + [{"name": "nagi-model", "source": None}]):
            with self.assertRaisesRegex(external_build.StepFailed, "^unexpected_dependency$"):
                external_build._check_packages(json.dumps({"packages": bad}), reference, revision)

    def test_caller_settings_do_not_reach_the_build(self):
        with tempfile.TemporaryDirectory() as directory, patch.dict(
                external_build.os.environ, {"RUSTC_WRAPPER": "x", "RUSTFLAGS": "x",
                                            "CARGO_HOME": "x", "GIT_DIR": "x"}):
            env = external_build._environment(Path(directory))
        self.assertFalse({"RUSTC_WRAPPER", "RUSTFLAGS", "GIT_DIR"} & set(env))
        self.assertEqual(str(Path(directory) / "cargo"), env["CARGO_HOME"])


@unittest.skipUnless(REAL_VALIDATOR, "nagi-pkg is not built; packaging was NOT tested")
class SyntheticPackageTests(unittest.TestCase):
    def test_generated_manifest_with_synthetic_payload(self):
        generator = generated_check.load_generator()
        inputs = dict(generated_check.DEFAULT_INPUTS, output_dir=external_build.PROJECT,
                      sdk_rev="a" * 40)
        files = generator.contract_module.preview(inputs)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            manifest = root / generated_check.MANIFEST_NAME
            manifest.write_text(files[manifest.name], encoding="utf-8")
            payload = root / "synthetic.bin"
            data = bytes(range(256))
            payload.write_bytes(data)
            output = root / "demo.xapp"

            def cli(*args):
                return subprocess.run([validate.VALIDATOR, *args], cwd=root, timeout=30,
                                      stdin=subprocess.DEVNULL, capture_output=True, check=True)

            cli("build", manifest, payload, output)
            info = cli("info", output).stdout.decode().split()
            self.assertEqual(info, [inputs["app_id"], json.loads(files[manifest.name])["version"],
                                    str(len(data))])
            # XAPP v1: 24-byte header, flat manifest, executable and no other sections.
            raw = output.read_bytes()
            self.assertEqual(raw[:4], b"XAPP")
            length, size, resources, schemas, license_size, signature = struct.unpack_from(
                "<HIHHHH", raw, 8)
            self.assertEqual((size, resources, schemas, license_size, signature),
                             (len(data), 0, 0, 0, 0))
            fields = raw[24:24 + length].decode().splitlines()
            self.assertIn("entry=" + inputs["package_name"], fields)
            self.assertFalse(any(line.startswith("grant=") for line in fields))
            self.assertEqual(raw[24 + length:], data)


@unittest.skipUnless(CARGO, "cargo is not on PATH; the external build was NOT run")
class RealBuildTests(unittest.TestCase):
    def test_template_builds_from_the_public_sdk_alone(self):
        result = external_build.check_external()
        self.assertTrue(result["built"], result)
        self.assertEqual("local_snapshot", result["sdk_source"])
        self.assertEqual(("not_run", "not_run"), (result["package"], result["target_acceptance"]))
        self.assertEqual("no_entrypoint_payload", result["package_reason"])
        if not REAL_VALIDATOR:
            self.assertEqual("unavailable", result["status"])
            self.skipTest("nagi-pkg is not built; the Manifest was NOT validated")
        self.assertEqual(("passed", "passed"), (result["status"], result["manifest"]), result)

    def test_sdk_crate_missing_from_the_snapshot_fails_without_leaking_paths(self):
        with patch.object(external_build, "SDK_CRATES", {"nagi-sdk": "sdk/rust"}):
            result = external_build.check_external()
        self.assertEqual(("failed", "build_failed", False),
                         (result["status"], result["reason"], result["built"]))
        self.assertIn("nagi-model", result["detail"])
        self.assertNotIn(str(validate.REPO), result["detail"])
        self.assertNotIn("nagi-ndp-external-", result["detail"])


if __name__ == "__main__":
    unittest.main()
