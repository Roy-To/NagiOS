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
import payload
import validate

CARGO = shutil.which("cargo") is not None
REAL_VALIDATOR = validate.VALIDATOR.is_file() and not validate.VALIDATOR.is_symlink()


def rust_target_installed():
    if not CARGO:
        return False
    contract = generated_check.load_generator().contract_module.load_contract()
    with tempfile.TemporaryDirectory() as directory:
        scratch = Path(directory)
        try:
            return external_build._target_installed(
                contract["profiles"][external_build.EXECUTABLE]["rustTarget"], scratch,
                external_build._environment(scratch), scratch, 60, None)
        except external_build.StepFailed:
            return False


def elf(kind=2, machine=62, entry=0x400078, segments=((1, 5),), body=b"\x90" * 16):
    """A minimal ELF64 file. `segments` are (type, flags) pairs that map the whole file."""
    size = 64 + 56 * len(segments) + len(body)
    header = payload.HEADER.pack(b"\x7fELF\x02\x01\x01", kind, machine, 1, entry, 64, 0, 0,
                                 64, 56, len(segments), 0, 0, 0)
    return header + b"".join(
        payload.PROGRAM_HEADER.pack(segment, flags, 0, 0x400000, 0x400000, size, size, 4096)
        for segment, flags in segments) + body


class PayloadTests(unittest.TestCase):
    def test_a_static_x86_64_executable_is_accepted(self):
        self.assertIsNone(payload.payload_problem(elf()))
        self.assertIsNone(payload.payload_problem(elf(segments=((1, 4), (1, 5), (6, 4)))))

    def test_other_artifacts_are_rejected_with_their_reason(self):
        good = elf()
        cases = {
            "payload_truncated": [b"", good[:63]],
            "payload_not_elf64": [b"NAPP\x01\x01\x02\x00hi" + bytes(64), b"MZ" + good[2:],
                                  b"\x7fELF\x01" + good[5:]],
            "payload_wrong_architecture": [elf(machine=183)],
            "payload_not_static_executable": [elf(kind=3), elf(kind=1)],
            "payload_dynamically_linked": [elf(segments=((1, 5), (3, 4))),
                                           elf(segments=((1, 5), (2, 6)))],
            "payload_malformed": [good[:-1], good[:100], elf(segments=())],
            "payload_entry_not_executable": [elf(entry=0), elf(segments=((1, 4),))],
        }
        for reason, payloads in cases.items():
            for index, data in enumerate(payloads):
                with self.subTest(reason=reason, index=index):
                    self.assertEqual(reason, payload.payload_problem(data))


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


@unittest.skipUnless(REAL_VALIDATOR, "nagi-pkg is not built; packaging was NOT tested")
class PackageStepTests(unittest.TestCase):
    """The package step with a synthetic ELF, so it needs no Linux Rust target."""

    def setUp(self):
        holder = tempfile.TemporaryDirectory()
        self.addCleanup(holder.cleanup)
        self.root = Path(holder.name).resolve()
        generator = generated_check.load_generator()
        files = generator.contract_module.preview(
            dict(generated_check.DEFAULT_INPUTS, output_dir=external_build.PROJECT,
                 sdk_rev="a" * 40, profile=external_build.EXECUTABLE))
        self.source = json.loads(files["manifest.json"])
        self.manifest, self.executable = self.root / "manifest.json", self.root / "level-zero"
        self.output = self.root / "level-zero.xapp"
        self.executable.write_bytes(elf())

    def package(self, **changes):
        self.manifest.write_text(json.dumps({**self.source, **changes}), encoding="utf-8")
        return external_build.package(self.manifest, self.executable, self.output, None,
                                      self.root, 30)

    def test_package_keeps_the_identity_and_the_exact_payload(self):
        info = self.package()
        self.assertEqual(("com.example.level-zero", "0.1.0", "level-zero", 0, 0),
                         tuple(info[name] for name in ("id", "version", "entry",
                                                       "signature_bytes", "grant_count")))
        self.assertTrue(self.output.read_bytes().endswith(elf()))
        self.assertEqual(info["package_bytes"], self.output.stat().st_size)

    def test_invalid_manifests_stop_without_a_package(self):
        capability = [{"id": "storage.read"}]
        for changes in ({"id": "Not An Id"}, {"schemaVersion": 2}, {"origin": "first-party"},
                        {"entrypoint": {"kind": "native", "target": "../level-zero"}},
                        {"entrypoint": {"kind": "native", "target": "a/b/level-zero"}},
                        {"id": "com.example." + "a" * 60}, {"requestedCapabilities": capability}):
            with self.subTest(changes=changes):
                with self.assertRaises(external_build.StepFailed) as caught:
                    self.package(**changes)
                self.assertEqual("package_build_failed", caught.exception.reason)
                self.assertTrue(caught.exception.detail)
                self.assertNotIn(str(self.root), caught.exception.detail)
                self.assertEqual({self.manifest, self.executable}, set(self.root.iterdir()))

    def test_a_payload_above_the_package_limit_stops_without_a_package(self):
        self.executable.write_bytes(elf(body=bytes(1_048_576)))
        with self.assertRaisesRegex(external_build.StepFailed, "^package_build_failed$"):
            self.package()
        self.assertFalse(self.output.exists())

    def test_an_existing_output_is_kept(self):
        self.output.write_bytes(b"mine")
        with self.assertRaisesRegex(external_build.StepFailed, "^package_build_failed$"):
            self.package()
        self.assertEqual(b"mine", self.output.read_bytes())


@unittest.skipUnless(CARGO, "cargo is not on PATH; the external build was NOT run")
class RealBuildTests(unittest.TestCase):
    @unittest.skipUnless(rust_target_installed() and REAL_VALIDATOR,
                         "the Linux Rust target or nagi-pkg is missing; the template was NOT packaged")
    def test_template_is_built_tested_and_packaged_outside_the_repository(self):
        result = external_build.check_external()
        self.assertEqual(["passed"] * 5, [result[name] for name in (
            "status", "tests", "manifest", "payload", "package")], result)
        self.assertEqual("package_verified", result["reason"])
        self.assertEqual(("com.example.level-zero", "level-zero"),
                         (result["package_info"]["id"], result["package_info"]["entry"]))
        self.assertLessEqual(result["package_info"]["package_bytes"], 1_048_576)
        self.assertEqual((False, "not_run"), (result["signed"], result["target_acceptance"]))

    @unittest.skipUnless(REAL_VALIDATOR, "nagi-pkg is not built; the Manifest was NOT validated")
    def test_missing_rust_target_is_unavailable_and_nothing_is_packaged(self):
        with patch.object(external_build, "_target_installed", return_value=False), \
                patch.object(external_build, "package", side_effect=AssertionError("package")):
            result = external_build.check_external()
        self.assertEqual(("unavailable", "rust_target_unavailable", "unavailable", "not_run"),
                         tuple(result[name] for name in ("status", "reason", "payload", "package")))
        self.assertEqual(("passed", "passed"), (result["tests"], result["manifest"]))

    @unittest.skipUnless(REAL_VALIDATOR, "nagi-pkg is not built; the Manifest was NOT validated")
    def test_invalid_manifest_stops_before_the_executable_is_built(self):
        generator = generated_check.load_generator()
        generate = generator.generate

        def generate_invalid(inputs, root):
            result = generate(inputs, root)
            path = root / inputs["output_dir"] / generated_check.MANIFEST_NAME
            path.write_text(path.read_text(encoding="utf-8").replace(
                '"id": "com.example.level-zero"', '"id": "Not An Id"'), encoding="utf-8")
            return result

        with patch.object(generator, "generate", generate_invalid), \
                patch.object(generated_check, "load_generator", return_value=generator), \
                patch.object(external_build, "_build_payload", side_effect=AssertionError("build")):
            result = external_build.check_external()
        self.assertEqual(("failed", "failed", "not_run", "not_run"), tuple(
            result[name] for name in ("status", "manifest", "payload", "package")), result)

    def test_library_template_builds_from_the_public_sdk_alone(self):
        result = external_build.check_external(library_only=True)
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
            result = external_build.check_external(library_only=True)
        self.assertEqual(("failed", "build_failed", False),
                         (result["status"], result["reason"], result["built"]))
        self.assertIn("nagi-model", result["detail"])
        self.assertNotIn(str(validate.REPO), result["detail"])
        self.assertNotIn("nagi-ndp-external-", result["detail"])


if __name__ == "__main__":
    unittest.main()
