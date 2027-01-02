#!/usr/bin/env python3
"""Host tests for build_main_image.py (no Cargo or QEMU)."""

import json
import subprocess
import tempfile
import struct
import tomllib
import unittest
from pathlib import Path
from unittest import mock

import build_main_image as subject
import main_image_data as data
import run_main_image_flow as flow
import run_main_image_longrun as longrun
import run_main_image_scenarios as scenarios
from boot_acceptance import _parse_newc_records


class IdentityTrialImageTests(unittest.TestCase):
    def test_trial_generation_requires_paired_development_inputs(self):
        unused = Path("unused")
        signer = mock.Mock()
        paired = {
            "shared_signer": signer,
            "data_fixture": mock.sentinel.data,
            "shared_apps": {name: mock.sentinel.app for name, *_ in subject.APPS},
        }
        for options in ({}, {**paired, "shared_identity": mock.sentinel.identity},
                        {**paired, "notification_reboot": True}, {**paired, "include_home": True}):
            with self.subTest(options=options), self.assertRaisesRegex(ValueError, "Identity trial"):
                subject.build(unused, unused, unused, unused, trial_identity_generation=3, **options)
        signer.sign.assert_not_called()

    def test_trial_rebuilds_identity_and_admits_new_signed_inputs(self):
        class StoreReached(Exception):
            pass

        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            key = root / subject.KEY_FILE
            key.parent.mkdir(parents=True)
            key.write_bytes(b"original anchor")
            elf = root / "candidate.elf"
            elf.write_bytes(b"candidate Identity")
            signer = mock.Mock(public=b"test anchor", sign=mock.Mock(return_value=b"signature"))
            apps = {name: subject.BuiltinAppFixture(b"shared app", "0" * 64)
                    for name, *_ in subject.APPS}

            def run(argv, **kwargs):
                if argv[0] == "cargo":
                    return
                if argv[1] == "trial-catalog-preimage":
                    self.assertEqual(argv[4], "3")
                    self.assertEqual(argv[2].read_bytes(), elf.read_bytes())
                    argv[-1].write_bytes(b"trial catalog payload")
                    return
                self.assertEqual(argv[1], "store")
                self.assertEqual(argv[2].read_bytes(), b"trial catalog payloadsignature")
                self.assertEqual(argv[3].read_bytes(), b"trial package")
                raise StoreReached

            def package(_tool, _signer, _public, _work, mode, executable, output):
                self.assertEqual(mode, "identity-region")
                self.assertEqual(executable.read_bytes(), elf.read_bytes())
                output.write_bytes(b"trial package")

            with (mock.patch.object(subject, "build_executables",
                                    return_value={subject.IDENTITY_EXECUTABLE: elf}) as build_executables,
                  mock.patch.object(subject, "package", side_effect=package),
                  mock.patch.object(subject, "run", side_effect=run),
                  self.assertRaises(StoreReached)):
                subject.build(root, root, root, root / "out", shared_signer=signer,
                              data_fixture=mock.sentinel.data, shared_apps=apps,
                              trial_identity_generation=3)
            self.assertTrue(build_executables.call_args.kwargs["reuse_builtin_apps"])
            self.assertFalse(build_executables.call_args.kwargs["reuse_boot_identity"])
            self.assertTrue(build_executables.call_args.kwargs["development_ab_identity"])
            signer.sign.assert_called_once_with(subject.CATALOG_DOMAIN + b"trial catalog payload")
            self.assertEqual(key.read_bytes(), b"original anchor")


class UnsignedOutputProjectionTests(unittest.TestCase):
    def test_m29_pid1_key_placeholder_replacement_is_exact(self):
        placeholder = subject.M29_PID1_KEY_PLACEHOLDER
        public_key = bytes(reversed(range(32)))
        self.assertNotEqual(placeholder, public_key)
        linked_image = b"prefix" + placeholder + b"middle" + placeholder + b"suffix"

        replaced, occurrences = subject._replace_m29_pid1_key_placeholder(
            linked_image, public_key,
        )

        self.assertEqual(occurrences, 2)
        self.assertEqual(replaced, b"prefix" + public_key + b"middle" + public_key + b"suffix")
        with self.assertRaisesRegex(RuntimeError, "placeholder is missing"):
            subject._replace_m29_pid1_key_placeholder(b"no placeholder", public_key)
        with self.assertRaisesRegex(ValueError, "distinct 32-byte"):
            subject._replace_m29_pid1_key_placeholder(linked_image, placeholder)

    def test_initramfs_projection_omits_signed_payloads_and_keeps_unsigned_entries(self):
        files = [
            ("dev", 0o40755, b""),
            ("catalog.bin", 0o100600, b"key-dependent catalog signature"),
            ("nagi-data-selection.signed", 0o100644, b"selection and signature"),
            ("nagi-system-boot-metadata.signed", 0o100644, b"metadata and signature"),
            ("package-store/package-random.xapp", 0o100600, b"key-dependent package"),
            ("init", 0o100755, b"stable init:" + bytes(range(32)) + b":end"),
            ("lib/init.so", 0o100755, b"stable module"),
        ]
        records = subject._parse_newc_records(
            subject.newc(files, {}), retain_payloads=None,
        )[1]
        projected = subject.unsigned_initramfs_projection(
            records, bytes(range(32)),
        )
        self.assertEqual([entry["name"] for entry in projected], ["dev", "init", "lib/init.so"])
        self.assertEqual(projected[2], {
            "inode": 7, "name": "lib/init.so", "mode": 0o100755,
            "uid": 0, "gid": 0, "nlink": 1,
            "mtime": 0, "devmajor": 0, "devminor": 0,
            "size": len(b"stable module"), "rdevmajor": 0, "rdevminor": 0,
            "namesize": len("lib/init.so") + 1, "check": 0,
            "sha256": subject.sha256(b"stable module"),
        })
        records[-2][1][5] = 1234
        self.assertEqual(
            subject.unsigned_initramfs_projection(records, bytes(range(32)))[2]["mtime"],
            1234,
        )

    def test_projection_contains_unsigned_regions_and_full_fixed_data_template(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            repo, assets, work, output = (root / name for name in ("repo", "assets", "work", "out"))
            for directory in (repo, assets, work, output):
                directory.mkdir()
            (assets / "kernel.bzImage").write_bytes(b"stable kernel")
            (output / "data-template.raw").write_bytes(b"fixed-time fixed-uuid ext4 image")
            (work / "org.nagi.files.manifest").write_bytes(b"files manifest\n")
            built = {subject.IDENTITY_EXECUTABLE: root / "identity.elf"}
            built[subject.IDENTITY_EXECUTABLE].write_bytes(b"identity ELF")
            (work / "identity.xapp.region").write_bytes(b"unsigned identity XAPP")
            for name, manifest, *_ in subject.APPS:
                if manifest is not None:
                    path = repo / manifest
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_bytes(f"manifest for {name}\n".encode())
                region = work / f"{name}.region"
                region.write_bytes(f"unsigned region {name}\n".encode())
                executable = root / f"{name}.elf"
                executable.write_bytes(f"ELF {name}\n".encode())
                built[name] = executable
            data = subject.DataFixture(
                output / "data-template.raw", b"fixed selection preimage\n" + bytes(64),
            )
            public_key = bytes(range(32))
            init_payload = b"stable init:" + public_key + b":end"
            records = subject._parse_newc_records(
                subject.newc(
                    [("nagi-data-selection.signed", 0o100644, b"random signature"),
                     ("init", 0o100755, init_payload)],
                    {},
                ),
                retain_payloads=None,
            )[1]

            projection = subject.unsigned_output_projection(
                repo, assets, work, output, built, records,
                public_key=public_key, data=data, source_commit="a" * 40,
                test_filesystem_uuid="b31f0417-8624-4768-a80d-c9d555bc060a",
                test_e2fs_time=1_700_000_000,
            )
            self.assertEqual(projection["schema"], "nagi-main-image-unsigned-projection-v1")
            self.assertEqual(projection["data_template_sha256"],
                             subject.sha256(b"fixed-time fixed-uuid ext4 image"))
            self.assertEqual(projection["data_selection_preimage_sha256"],
                             subject.sha256(b"fixed selection preimage\n"))
            self.assertEqual(projection["initramfs_unsigned_entries"][0]["sha256"],
                             subject.sha256(b"stable init:" + bytes(32) + b":end"))
            self.assertEqual(projection["initramfs_unsigned_entries"][0]
                             ["public_key_occurrences_zeroed"], 1)
            self.assertEqual(set(projection["packages"]), {name for name, *_ in subject.APPS})
            self.assertNotIn("signatures", json.dumps(projection))

    def test_data_uuid_and_e2fs_time_are_explicit_test_inputs(self):
        with tempfile.TemporaryDirectory() as folder:
            template = Path(folder) / "data-template.raw"
            signer = mock.Mock()
            signer.sign.return_value = bytes(64)
            with mock.patch.object(subject, "DATA_TEMPLATE_BYTES", 16), \
                 mock.patch.object(subject, "run") as run:
                fixture = subject.prepare_data_fixture(
                    template, signer, None,
                    test_filesystem_uuid="b31f0417-8624-4768-a80d-c9d555bc060a",
                    test_e2fs_time=1_700_000_000,
                )
            self.assertIn("-U", run.call_args_list[0].args[0])
            self.assertIn("b31f0417-8624-4768-a80d-c9d555bc060a",
                          run.call_args_list[0].args[0])
            self.assertTrue(any(f"hash_seed={subject.REPRO_TEST_EXT4_HASH_SEED}" in argument
                                for argument in run.call_args_list[0].args[0]))
            for call in run.call_args_list:
                self.assertEqual(call.kwargs["env"]["E2FSPROGS_FAKE_TIME"], "1700000000")
            self.assertIn(b"filesystem-uuid=b31f0417-8624-4768-a80d-c9d555bc060a\n",
                          fixture.signed_selection)


class SdkSampleImageTests(unittest.TestCase):
    def test_build_receipt_distinguishes_signed_package_and_executable(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            staged = root / "staged"
            staged.mkdir()
            executable = root / "example.elf"
            executable.write_bytes(b"compiled example")
            package = staged / "example.xapp"
            package.write_bytes(b"signed example")
            (staged / "identity.elf").write_bytes(b"an unpackaged ELF")
            self.assertEqual(subject.staged_package_digests(staged, {package.name: executable}), {
                package.name: {
                    "signed_package_sha256": subject.sha256(package.read_bytes()),
                    "executable_sha256": subject.sha256(executable.read_bytes()),
                },
            })

    def test_paired_build_skips_rebuilding_the_shared_app_executables(self):
        repo = Path(__file__).resolve().parents[2]
        with tempfile.TemporaryDirectory() as folder:
            work = Path(folder)
            executable = work / "fixture.elf"
            executable.write_bytes(b"\0" * 24 + b"\1" + b"\0" * 7)
            with mock.patch.object(subject, "run", return_value=mock.Mock(stdout="/tmp/rust")), \
                 mock.patch.object(subject, "cargo_build", return_value=executable) as cargo, \
                 mock.patch.object(subject, "check_rustflags"), \
                 mock.patch.object(subject, "validate_marker_counts"), \
                 mock.patch.object(subject, "validate_login_markers"):
                built = subject.build_executables(
                    repo, work, work / "public", reuse_builtin_apps=True,
                )
            self.assertEqual(set(built), {"init", "task24-identity-ready.elf"})
            self.assertEqual(cargo.call_count, 2)
            self.assertNotIn("nagi_dev_ab_identity", cargo.call_args.args[-1])

            staging = work / "system"
            staging.mkdir()
            app = subject.BuiltinAppFixture(b"shared signed package", "d" * 64)
            (staging / "files.xapp").write_bytes(app.package)
            self.assertEqual(subject.staged_package_digests(staging, built, {"files.xapp": app}), {
                "files.xapp": {
                    "signed_package_sha256": subject.sha256(app.package),
                    "executable_sha256": app.executable_sha256,
                },
            })

    def test_sdk_sample_is_opt_in_and_requires_matching_pid1(self):
        repo = Path(__file__).resolve().parents[2]
        for enabled, marker_present in ((False, False), (True, True), (False, True), (True, False)):
            with self.subTest(enabled=enabled, marker_present=marker_present):
                with tempfile.TemporaryDirectory() as tmp:
                    work = Path(tmp)
                    elf = work / "fixture.elf"
                    sample_marker = subject.SDK_SAMPLE_PACKAGE.encode("ascii") if marker_present else b""
                    elf.write_bytes(b"\0" * 24 + b"\1" + b"\0" * 7 + sample_marker)
                    with mock.patch.object(subject, "run", return_value=mock.Mock(stdout="/tmp/rust")), \
                         mock.patch.object(subject, "cargo_build", return_value=elf) as cargo, \
                         mock.patch.object(subject, "build_sdk_sample", return_value=elf) as sample, \
                         mock.patch.object(subject, "check_rustflags"), \
                         mock.patch.object(subject, "validate_marker_counts"), \
                         mock.patch.object(subject, "validate_login_markers"):
                        if enabled != marker_present:
                            with self.assertRaisesRegex(RuntimeError, "SDK sample installer does not match"):
                                subject.build_executables(repo, work, work / "public", sdk_sample=enabled)
                        else:
                            built = subject.build_executables(repo, work, work / "public", sdk_sample=enabled)
                            self.assertEqual(subject.SDK_SAMPLE_PACKAGE in built, enabled)
                        self.assertEqual(sample.call_count, int(enabled))
                        self.assertEqual("nagi_dev_sdk_sample" in cargo.call_args.args[5], enabled)

    def test_optional_child_failure_requires_the_development_sdk_sample(self):
        repo = Path("unused")
        with self.assertRaisesRegex(ValueError, "requires the development SDK sample"):
            subject.build_executables(repo, repo, repo, optional_child_failure=True)

    def test_optional_child_failure_requires_a_matching_pid1_marker(self):
        repo = Path(__file__).resolve().parents[2]
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            elf = work / "fixture.elf"
            sdk_elf = b"\0" * 24 + b"\1" + b"\0" * 7 + subject.SDK_SAMPLE_PACKAGE.encode("ascii")
            options = {"sdk_sample": True, "optional_child_failure": True}
            with mock.patch.object(subject, "run", return_value=mock.Mock(stdout="/tmp/rust")), \
                 mock.patch.object(subject, "cargo_build", return_value=elf) as cargo, \
                 mock.patch.object(subject, "build_sdk_sample", return_value=elf), \
                 mock.patch.object(subject, "check_rustflags"), \
                 mock.patch.object(subject, "validate_marker_counts"), \
                 mock.patch.object(subject, "validate_login_markers"):
                elf.write_bytes(sdk_elf)
                with self.assertRaisesRegex(RuntimeError, "optional child failure does not match"):
                    subject.build_executables(repo, work, work / "public", **options)
                elf.write_bytes(sdk_elf + b"nagi-init: development optional child exact reap exit=29")
                subject.build_executables(repo, work, work / "public", **options)
                self.assertIn("nagi_dev_optional_child_failure", cargo.call_args.args[5])
                with self.assertRaisesRegex(RuntimeError, "optional child failure does not match"):
                    subject.build_executables(repo, work, work / "public", sdk_sample=True)

    def test_sdk_sample_requires_a_separate_development_run(self):
        repo = Path(__file__).resolve().parents[2]
        for mode in ("package_bootstrap_interrupt", "notification_reboot",
                     "home_notification_display", "include_terminal"):
            with self.subTest(mode=mode), self.assertRaisesRegex(ValueError, "separate development run"):
                subject.build_executables(repo, repo, repo, sdk_sample=True, **{mode: True})

    def test_native_manifest_matches_the_public_sample_projection(self):
        repo = Path(__file__).resolve().parents[2]
        sdk = json.loads((repo / "samples/hello-nagi/manifest.json").read_text())
        native = dict(line.split("=", 1) for line in
                      (repo / subject.SDK_SAMPLE_MANIFEST).read_text().splitlines())
        self.assertEqual(native, {"id": sdk["id"], "name": sdk["displayName"]["en-US"],
                                  "version": sdk["version"], "entry": subject.SDK_SAMPLE_BINARY,
                                  "surfaces": "compact"})
        self.assertEqual(sdk["requestedCapabilities"], [])


class HomeImageTests(unittest.TestCase):
    def test_home_search_development_image_cannot_reuse_ab_inputs(self):
        repo = Path(__file__).resolve().parents[2]
        for option in ("shared_signer", "data_fixture", "shared_apps"):
            with self.subTest(option=option), mock.patch.object(subject, "Signer") as signer:
                with self.assertRaisesRegex(ValueError, "separate Home Search development image"):
                    subject.build(repo, repo, repo, repo, include_home=True,
                                  home_search_acceptance=True, **{option: mock.sentinel.ab_input})
                signer.assert_not_called()
        with self.assertRaisesRegex(ValueError, "separate Home Search development image"):
            subject.build_executables(repo, repo, repo, include_home=True,
                                      home_search_acceptance=True, reuse_builtin_apps=True)

    def test_home_search_authority_is_only_in_its_development_image(self):
        repo = Path(__file__).resolve().parents[2]
        endpoint = (repo / "user/nagi-init/src/linux_task24_endpoint_launch.rs").read_text()
        for enabled in (False, True):
            with self.subTest(enabled=enabled), tempfile.TemporaryDirectory() as tmp:
                elf = Path(tmp) / "fixture.elf"
                elf.write_bytes(bytes(24) + bytes([1]) + bytes(7))
                packages = subject.app_packages(True, home_search_acceptance=enabled)
                manifest = next(row[1] for row in packages if row[0] == "home.xapp")
                grants = (repo / manifest).read_text().splitlines()
                self.assertEqual("grant=home.resources.search" in grants, enabled)
                self.assertIn(f'include_bytes!("../manifests/{Path(manifest).name}")', endpoint)
                with mock.patch.object(subject, "run", return_value=mock.Mock(stdout="/tmp/rust")), \
                     mock.patch.object(subject, "cargo_build", return_value=elf) as cargo, \
                     mock.patch.object(subject, "validate_marker_counts"), \
                     mock.patch.object(subject, "validate_login_markers"), \
                     mock.patch.object(subject, "check_rustflags"):
                    subject.build_executables(repo, Path(tmp), elf, include_home=True,
                                              home_search_acceptance=enabled)
                self.assertEqual("nagi_dev_home_search_acceptance" in cargo.call_args.args[5], enabled)
        self.assertTrue(all(row[0] != "home.xapp" for row in subject.app_packages(False)))

    def test_build_receipt_cpio_and_signers_follow_the_selected_development_mode(self):
        source = Path(__file__).resolve().parents[2]
        modes = ((False, False, False), (True, False, False), (True, True, False), (True, False, True))
        for include_home, search, servo in modes:
            with self.subTest(include_home=include_home, search=search, servo=servo), \
                 tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                repo, work, assets, output = (root / name for name in ("repo", "work", "assets", "bundle"))
                work.mkdir()
                assets.mkdir()
                for path in (subject.KEY_FILE, subject.HOME_APP[1],
                             subject.HOME_SEARCH_MANIFEST, "user/nagi-isolated-app/manifests/org.nagi.files.manifest"):
                    target = repo / path
                    target.parent.mkdir(parents=True, exist_ok=True)
                    target.write_bytes((source / path).read_bytes())
                (assets / "initramfs.cpio").write_bytes(subject.newc([("init", 0o100755, b"development init")], {}))
                (assets / "kernel.bzImage").write_bytes(b"kernel fixture")
                executable = work / "fixture.elf"
                executable.write_bytes(b"ELF fixture")
                packaged = {}

                def package(_tool, _signer, _public, _work, mode, *args):
                    target = args[-1]
                    payload = args[0].read_bytes()
                    target.write_bytes(payload)
                    if mode == "app-region":
                        packaged[target.name] = payload
                    return target

                def run(args, **_kwargs):
                    if args[1] == "catalog-preimage":
                        args[-1].write_bytes(b"catalog")
                    if args[1] == "store":
                        args[-1].mkdir()
                    if args[0] == subject.sys.executable:
                        stage = work / "system-out"
                        stage.mkdir()
                        (stage / "system.raw").write_bytes(b"system")
                        (stage / "system-boot-metadata.unsigned.json").write_text(
                            json.dumps({"system": {"sha256": subject.sha256(b"system")}})
                        )
                    return mock.Mock(stdout="a" * 40)

                def data_fixture(output, _signer, _reuse):
                    output.write_bytes(b"data")
                    return mock.Mock(signed_selection=b"selection")

                packages = subject.app_packages(include_home, home_search_acceptance=search)
                for _, path, *_ in packages:
                    if path is not None and not (repo / path).exists():
                        target = repo / path
                        target.parent.mkdir(parents=True, exist_ok=True)
                        target.write_bytes((source / path).read_bytes())
                built = dict.fromkeys([*(app[0] for app in packages), "init", "task24-identity-ready.elf"],
                                      executable)
                signer = mock.Mock(public=b"p" * 32, sign=mock.Mock(return_value=b"s" * 64))
                servo_signer = mock.Mock(public=bytes(range(32)))
                descriptor = ("nagi-development-servo-media.signed", 0o100644, b"signed fixture")

                def stage_servo(medium, pin, system_digest, destination, sign):
                    self.assertEqual((medium, pin), (root / "medium", subject.sha256(b"receipt")))
                    self.assertEqual(system_digest, subject.sha256(b"system"))
                    self.assertIs(sign, servo_signer.sign)
                    (destination / subject.SERVO_IMAGE).write_bytes(b"Servo disk fixture")
                    return [("nagi-servo", 0o40755, b""), descriptor]

                with (mock.patch.object(subject, "Signer", side_effect=[signer, servo_signer]),
                      mock.patch.object(subject, "build_executables", return_value=built) as executables,
                      mock.patch.object(subject, "stage_servo_media", side_effect=stage_servo) as stage_disk,
                      mock.patch.object(subject, "package", side_effect=package),
                      mock.patch.object(subject, "prepare_data_fixture", side_effect=data_fixture),
                      mock.patch.object(subject, "run", side_effect=run)):
                    subject.build(repo, assets, work, output, include_home=include_home,
                                  home_search_acceptance=search,
                                  servo_media=root / "medium" if servo else None,
                                  servo_receipt_sha256=subject.sha256(b"receipt") if servo else None)

                record = json.loads((output / "build.json").read_text())
                self.assertEqual(executables.call_args.kwargs["servo_public_key"],
                                 servo_signer.public if servo else None)
                self.assertEqual(stage_disk.call_count, int(servo))
                self.assertEqual(servo_signer.close.call_count, int(servo))
                _, entries = _parse_newc_records((output / "initramfs.cpio").read_bytes(),
                                                 retain_payloads=None)
                cpio = {name: (fields, payload) for name, fields, payload in entries}
                if servo:
                    self.assertEqual(record[subject.SERVO_IMAGE], subject.sha256(b"Servo disk fixture"))
                    self.assertEqual(record["servo_receipt_sha256"], subject.sha256(b"receipt"))
                    self.assertEqual(cpio["nagi-servo"][0][1:4], [0o40755, 0, 0])
                    self.assertEqual(cpio[descriptor[0]][1], descriptor[2])
                else:
                    self.assertNotIn(subject.SERVO_IMAGE, record)
                    self.assertNotIn(descriptor[0], cpio)
                if include_home:
                    manifest = subject.HOME_SEARCH_MANIFEST if search else subject.HOME_APP[1]
                    self.assertEqual(packaged["home.xapp"], (source / manifest).read_bytes())
                    self.assertEqual(record["home_manifest_sha256"], subject.sha256(packaged["home.xapp"]))
                else:
                    self.assertNotIn("home_manifest_sha256", record)

    def test_home_search_acceptance_rejects_mixed_modes_before_building(self):
        path = Path("unused")
        for options in ({}, {"include_home": True, "include_terminal": True},
                        {"include_home": True, "local_ai_media": True}):
            with self.subTest(options=options), self.assertRaisesRegex(ValueError, "separate Home Search"):
                subject.build_executables(path, path, path, home_search_acceptance=True, **options)

    def test_e4_rejects_unpaired_invalid_and_unrelated_inputs_before_building(self):
        path = Path("unused")
        pin = "a" * 64
        for inputs, reason in (
            ({"local_ai_media": path}, "supplied together"),
            ({"local_ai_receipt_sha256": pin}, "supplied together"),
            ({"local_ai_media": path, "local_ai_receipt_sha256": "z" * 64}, "lowercase hexadecimal"),
            ({"local_ai_media": path, "local_ai_receipt_sha256": pin}, "separate Home"),
            ({"local_ai_media": path, "local_ai_receipt_sha256": pin, "include_home": True,
              "sdk_sample": True}, "separate Home"),
        ):
            with self.subTest(inputs=inputs), self.assertRaisesRegex(ValueError, reason):
                subject.build(path, path, path, path, **inputs)

    def test_e4_receiver_requires_explicit_opt_in_and_matching_linked_marker(self):
        path = Path("unused")
        for enabled, marker in ((False, False), (True, True), (False, True), (True, False)):
            with self.subTest(enabled=enabled, marker=marker), tempfile.TemporaryDirectory() as tmp:
                executable = Path(tmp) / "init"
                probe = b"NAGI_DEV_LOCAL_AI_MEDIA_UNAVAILABLE" if marker else b""
                executable.write_bytes(bytes(24) + b"\1" + bytes(7) + probe)
                with mock.patch.object(subject, "run", return_value=mock.Mock(stdout="/tmp/rust")), \
                     mock.patch.object(subject, "cargo_build", return_value=executable) as cargo, \
                     mock.patch.object(subject, "validate_marker_counts"), \
                     mock.patch.object(subject, "validate_login_markers"), \
                     mock.patch.object(subject, "check_rustflags"):
                    if enabled != marker:
                        with self.assertRaisesRegex(RuntimeError, "E-4 media receiver does not match"):
                            subject.build_executables(path, path, path, include_home=True,
                                                      local_ai_media=enabled)
                    else:
                        subject.build_executables(path, path, path, include_home=True,
                                                  local_ai_media=enabled)
                    self.assertEqual("nagi_dev_local_ai" in cargo.call_args.args[5], enabled)

    def test_servo_requires_a_distinct_key_and_an_exclusive_disk_slot(self):
        path = Path("unused")
        pin = "a" * 64
        for options, reason in (
            ({"servo_media": path}, "supplied together"),
            ({"servo_media": path, "servo_receipt_sha256": "X" * 64}, "lowercase hexadecimal"),
            ({"servo_media": path, "servo_receipt_sha256": pin, "local_ai_media": path},
             "separate development image"),
        ):
            with self.subTest(options=options), self.assertRaisesRegex(ValueError, reason):
                subject.build(path, path, path, path, **options)

        with tempfile.TemporaryDirectory() as tmp:
            system_key = Path(tmp) / "system.raw"
            system_key.write_bytes(bytes(32))
            with self.assertRaisesRegex(ValueError, "separate Ed25519"):
                subject.build_executables(path, path, system_key, servo_public_key=bytes(32))
            with self.assertRaisesRegex(ValueError, "same dedicated disk slot"):
                subject.build_executables(
                    path, path, system_key, servo_public_key=bytes(range(32)), local_ai_media=True,
                )

    def test_servo_pid1_requires_explicit_key_and_both_linked_markers(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            system_key = path / "system.raw"
            system_key.write_bytes(bytes(32))
            executable = path / "init"
            entry = bytes(24) + bytes([1]) + bytes(7)
            key = bytes(range(32))
            cases = ((None, (), True),
                     (key, subject.SERVO_MEDIA_MARKERS, True),
                     (None, subject.SERVO_MEDIA_MARKERS, False),
                     (key, subject.SERVO_MEDIA_MARKERS[:1], False))
            for public, markers, allowed in cases:
                with self.subTest(enabled=public is not None, markers=markers):
                    executable.write_bytes(entry + b" ".join(markers))
                    target_flags = "CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS"
                    with (mock.patch.dict(subject.os.environ, {
                              subject.SERVO_KEY_ENV: "ignored", target_flags: "--cfg inherited",
                          }),
                          mock.patch.object(subject, "run", return_value=mock.Mock(stdout="/tmp/rust")),
                          mock.patch.object(subject, "cargo_build", return_value=executable) as cargo,
                          mock.patch.object(subject, "validate_marker_counts"),
                          mock.patch.object(subject, "validate_login_markers"),
                          mock.patch.object(subject, "check_rustflags")):
                        if allowed:
                            subject.build_executables(path, path, system_key, servo_public_key=public)
                        else:
                            with self.assertRaisesRegex(RuntimeError, "Servo media receiver"):
                                subject.build_executables(path, path, system_key, servo_public_key=public)
                    self.assertNotIn("nagi_dev_servo_media", cargo.call_args.args[5])
                    self.assertEqual(cargo.call_args.args[4].get(target_flags),
                                     "--cfg nagi_dev_servo_media" if public is not None else None)
                    self.assertEqual(cargo.call_args.args[4].get(subject.SERVO_KEY_ENV),
                                     key.hex() if public is not None else None)

    def test_home_focus_witness_requires_its_own_preflight_and_elf_marker(self):
        repo = Path(__file__).resolve().parents[2]
        marker = b"NAGI_DEV_HOME_FOCUS_PAINT id_sha256="
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            elf = path / "fixture.elf"
            entry = b"\0" * 24 + b"\1" + b"\0" * 7
            with self.assertRaisesRegex(ValueError, "Focus witness"):
                subject.build_executables(repo, path, path, home_focus_witness=True)
            with mock.patch.object(subject, "run", return_value=mock.Mock(stdout="/tmp/rust")), \
                 mock.patch.object(subject, "cargo_build", return_value=elf) as cargo, \
                 mock.patch.object(subject, "validate_marker_counts"), \
                 mock.patch.object(subject, "validate_login_markers"), \
                 mock.patch.object(subject, "check_rustflags"):
                for enabled, present in ((True, False), (False, True), (True, True), (False, False)):
                    with self.subTest(enabled=enabled, present=present):
                        elf.write_bytes(entry + (marker if present else b""))
                        options = dict(include_home=True, home_notification_display=True,
                                       home_focus_witness=enabled)
                        if enabled != present:
                            with self.assertRaisesRegex(RuntimeError, "Focus witness"):
                                subject.build_executables(repo, path, path, **options)
                        else:
                            subject.build_executables(repo, path, path, **options)
                            self.assertEqual("nagi_dev_home_focus_witness" in cargo.call_args.args[5],
                                             enabled)

    def test_home_package_and_pid1_switch_are_only_used_for_the_five_app_image(self):
        repo = Path(__file__).resolve().parents[2]
        for include_home, notification_reboot, home_notification_display in (
            (False, False, False), (True, False, False), (True, True, False), (True, False, True)
        ):
            with self.subTest(include_home=include_home, notification_reboot=notification_reboot,
                              home_notification_display=home_notification_display), \
                 tempfile.TemporaryDirectory() as tmp:
                elf = Path(tmp) / "fixture.elf"
                probe = b"NAGI_DEV_NOTIFICATION_REBOOT phase=" if notification_reboot else b""
                elf.write_bytes(b"\0" * 24 + b"\1" + b"\0" * 7 + probe)
                with mock.patch.object(subject, "run", return_value=mock.Mock(stdout="/tmp/rust")), \
                     mock.patch.object(subject, "cargo_build", return_value=elf) as cargo, \
                     mock.patch.object(subject, "validate_marker_counts"), \
                     mock.patch.object(subject, "validate_login_markers"), \
                     mock.patch.object(subject, "check_rustflags"):
                    built = subject.build_executables(repo, Path(tmp), Path(tmp) / "public",
                                                      include_home=include_home,
                                                      notification_reboot=notification_reboot,
                                                      home_notification_display=home_notification_display)
                self.assertEqual("home.xapp" in built, include_home)
                self.assertEqual(any(call.args[2] == "nagi-home-product" for call in cargo.call_args_list),
                                 include_home)
                init = cargo.call_args.args
                self.assertEqual("linux-home-app" in init[3].split(","), include_home)
                self.assertEqual("nagi_dev_home_input_acceptance" in init[5], include_home)
                self.assertEqual("linux-notification-owner" in init[3].split(","),
                                 notification_reboot or home_notification_display)
                self.assertEqual("nagi_dev_notification_reboot" in init[5], notification_reboot)
        manifest = repo / "user/nagi-init/manifests/org.nagi.home.manifest"
        self.assertEqual([line for line in manifest.read_text().splitlines()
                          if line.startswith("grant=")], ["grant=apps.discover", "grant=apps.launch"])


    def test_package_bootstrap_interruption_builds_only_the_base_image_with_the_pause(self):
        repo = Path(__file__).resolve().parents[2]
        for interrupt, marker in ((True, True), (False, True), (True, False)):
            with self.subTest(interrupt=interrupt, marker=marker), tempfile.TemporaryDirectory() as tmp:
                elf = Path(tmp) / "fixture.elf"
                probe = b"NAGI_DEV_PACKAGE_BOOTSTRAP staged_before_publish" if marker else b""
                elf.write_bytes(bytes(24) + bytes([1]) + bytes(7) + probe)
                with mock.patch.object(subject, "run", return_value=mock.Mock(stdout="/tmp/rust")), \
                     mock.patch.object(subject, "cargo_build", return_value=elf) as cargo, \
                     mock.patch.object(subject, "validate_marker_counts"), \
                     mock.patch.object(subject, "validate_login_markers"), \
                     mock.patch.object(subject, "check_rustflags"):
                    if interrupt != marker:
                        with self.assertRaisesRegex(RuntimeError, "bootstrap pause does not match"):
                            subject.build_executables(repo, Path(tmp), Path(tmp) / "public",
                                                      package_bootstrap_interrupt=interrupt)
                    else:
                        built = subject.build_executables(repo, Path(tmp), Path(tmp) / "public",
                                                          package_bootstrap_interrupt=interrupt)
                        self.assertNotIn("home.xapp", built)
                        init = cargo.call_args.args
                        self.assertIn("linux-dev-package-bootstrap-interruption", init[3].split(","))
                        self.assertIn("nagi_dev_package_bootstrap_interrupt", init[5])
        with self.assertRaisesRegex(ValueError, "requires the base image"):
            subject.build_executables(repo, repo, repo,
                                      include_home=True, package_bootstrap_interrupt=True)

    def test_terminal_has_no_grants_and_requires_the_development_opt_in(self):
        repo = Path(__file__).resolve().parents[2]
        for include_terminal in (False, True):
            with self.subTest(include_terminal=include_terminal), tempfile.TemporaryDirectory() as tmp:
                work = Path(tmp)
                elf = work / "fixture.elf"
                elf.write_bytes(bytes(24) + bytes([1]) + bytes(7))
                with mock.patch.object(subject, "run", return_value=mock.Mock(stdout="/tmp/rust")), \
                     mock.patch.object(subject, "cargo_build", return_value=elf) as cargo, \
                     mock.patch.object(subject, "validate_marker_counts"), \
                     mock.patch.object(subject, "validate_login_markers"), \
                     mock.patch.object(subject, "check_rustflags"):
                    built = subject.build_executables(
                        repo, work, work / "public", include_terminal=include_terminal,
                    )
                self.assertEqual("terminal.xapp" in built, include_terminal)
                init = cargo.call_args.args
                self.assertEqual("linux-terminal-app" in init[3].split(","), include_terminal)
                self.assertEqual("nagi_dev_terminal_input_acceptance" in init[5], include_terminal)
        packages = subject.app_packages(include_home=False, include_terminal=True)
        _, manifest, _, binary, _ = next(app for app in packages if app[0] == "terminal.xapp")
        self.assertEqual(binary, "nagi-terminal-product")
        fields = (repo / manifest).read_text().splitlines()
        self.assertIn("id=org.nagi.terminal", fields)
        self.assertIn("entry=nagi-terminal-product", fields)
        self.assertEqual([line for line in fields if line.startswith("grant=")], [])
        with self.assertRaisesRegex(ValueError, "requires the base image"):
            subject.build_executables(repo, repo, repo, include_terminal=True,
                                      package_bootstrap_interrupt=True)

    def test_notification_fixture_checks_the_linked_probe(self):
        repo = Path(__file__).resolve().parents[2]
        for notification_reboot in (False, True):
            with self.subTest(notification_reboot=notification_reboot), \
                 tempfile.TemporaryDirectory() as tmp:
                elf = Path(tmp) / "fixture.elf"
                unexpected = b"" if notification_reboot else b"NAGI_DEV_NOTIFICATION_REBOOT phase="
                elf.write_bytes(b"\0" * 24 + b"\1" + b"\0" * 7 + unexpected)
                with mock.patch.object(subject, "run", return_value=mock.Mock(stdout="/tmp/rust")), \
                     mock.patch.object(subject, "cargo_build", return_value=elf), \
                     mock.patch.object(subject, "check_rustflags"):
                    with self.assertRaisesRegex(RuntimeError, "notification probe does not match"):
                        subject.build_executables(repo, Path(tmp), Path(tmp) / "public",
                                                  include_home=True,
                                                  notification_reboot=notification_reboot)


    def test_notification_display_requires_both_localized_lines_in_the_home_strip(self):
        for locale, cell in (("en", 7), ("ja", 10)):
            with self.subTest(locale=locale):
                pixels = bytearray(320 * 200 * 3)

                def set_pixel(x, y, color):
                    start = (y * 320 + x) * 3
                    pixels[start:start + 3] = color

                def frame():
                    return b"P6\n320 200\n255\n" + pixels

                for y in range(176, 200):
                    set_pixel(319, y, bytes((28, 36, 46)))
                expected = flow.HOME_NOTIFICATION_ROWS[locale]
                for (top, ink), rows in zip(flow.HOME_NOTIFICATION_INK, expected):
                    for y, row in enumerate(rows, start=top):
                        for bit in range(row.bit_length()):
                            if row & (1 << bit):
                                set_pixel(4 + bit, y, ink)
                self.assertTrue(flow.has_home_notification(frame(), locale))
                self.assertFalse(flow.has_home_notification(frame(), "ja" if locale == "en" else "en"))

                correct = pixels[:]
                # Swap the first two glyphs without changing the occupied cells.
                for y in range(178, 187):
                    start = (y * 320 + 4) * 3
                    middle = start + cell * 3
                    end = middle + cell * 3
                    pixels[start:end] = pixels[middle:end] + pixels[start:middle]
                self.assertFalse(flow.has_home_notification(frame(), locale))
                self.assertTrue(flow.home_notification_strip_visible(flow.l9_surface_pixels(frame())))
                pixels[:] = correct
                for y in range(189, 198):
                    start = (y * 320 + 4) * 3
                    pixels[start:start + (316 - 4) * 3] = bytes((316 - 4) * 3)
                self.assertFalse(flow.has_home_notification(frame(), locale))

                for y in range(176, 200):
                    set_pixel(319, y, bytes(3))
                self.assertFalse(flow.home_notification_strip_visible(flow.l9_surface_pixels(frame())))
        self.assertFalse(flow.has_home_notification(b"", "en"))


class NewcTests(unittest.TestCase):
    def test_archive_parses_with_device_numbers(self):
        archive = subject.newc(
            [("dev", 0o40755, b""), ("dev/null", 0o20666, b""), ("init", 0o100755, b"\x7fELF")],
            {"dev/null": (1, 3)},
        )
        init, records = _parse_newc_records(archive)
        self.assertEqual(init, b"\x7fELF")
        fields = {name: fields for name, fields, _ in records}
        self.assertEqual((fields["dev/null"][9], fields["dev/null"][10]), (1, 3))
        self.assertEqual(records[-1][0], "TRAILER!!!")


class SignerTests(unittest.TestCase):
    def test_signature_verifies_and_key_is_deleted(self):
        signer = subject.Signer()
        try:
            signature = signer.sign(b"message")
            with tempfile.TemporaryDirectory() as scratch:
                scratch = Path(scratch)
                (scratch / "pub.der").write_bytes(subject_spki(signer.public))
                (scratch / "msg").write_bytes(b"message")
                (scratch / "sig").write_bytes(signature)
                subprocess.run(["openssl", "pkeyutl", "-verify", "-rawin", "-pubin", "-keyform", "DER",
                                "-inkey", scratch / "pub.der", "-in", scratch / "msg",
                                "-sigfile", scratch / "sig"], check=True, capture_output=True)
        finally:
            signer.close()
        self.assertFalse(signer.directory.exists())


    def test_key_directory_is_removed_when_key_generation_fails(self):
        created = []
        real_mkdtemp = tempfile.mkdtemp

        def mkdtemp(**kwargs):
            created.append(Path(real_mkdtemp(**kwargs)))
            return str(created[-1])

        def fail(argv, **_kwargs):
            if argv[1] == "pkey":
                raise subprocess.CalledProcessError(1, argv)
            Path(argv[-1]).write_bytes(b"private")

        with mock.patch.object(subject.tempfile, "mkdtemp", mkdtemp), \
                mock.patch.object(subject, "run", fail):
            with self.assertRaises(subprocess.CalledProcessError):
                subject.Signer()
        self.assertFalse(created[0].exists())


class ScrubTests(unittest.TestCase):
    def test_files_holding_the_password_are_deleted(self):
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            (root / "run").mkdir()
            (root / "run/serial.log").write_bytes(b"boot ... s3cretpw ...")
            (root / "01-language.png").write_bytes(b"png")
            self.assertEqual(flow.scrub_secret(root, "s3cretpw"), ["run/serial.log"])
            self.assertFalse((root / "run/serial.log").exists())
            self.assertTrue((root / "01-language.png").exists())


class KeyTests(unittest.TestCase):
    def test_capitals_and_signs_use_shift_on_the_us_layout(self):
        self.assertEqual([flow.qcode(char) for char in "Q1: a,b!"],
                         ["shift+q", "1", "shift+semicolon", "spc", "a", "comma", "b", "shift+1"])

    def test_a_character_without_a_key_is_refused(self):
        with self.assertRaises(flow.FlowError):
            flow.qcode("\u00e9")


class FilesRootTests(unittest.TestCase):
    LISTING = ("debugfs 1.47.0 (5-Feb-2023)\n"
               "/2/040755/0/0/.//\n/2/040755/0/0/..//\n"
               "/130/040700/1000/1000/3f2a//\n")

    def test_finds_the_only_profile_and_its_owner(self):
        with mock.patch.object(scenarios, "debugfs", return_value=self.LISTING):
            self.assertEqual(scenarios.files_root(Path("data.raw")),
                             ("/profile-files-v1/3f2a/root", "1000", "1000"))

    def test_a_missing_profile_is_reported(self):
        listing = "/profile-files-v1: File not found by ext2_lookup\n"
        with mock.patch.object(scenarios, "debugfs", return_value=listing):
            with self.assertRaises(data.DataError):
                scenarios.files_root(Path("data.raw"))


class FillDataTests(unittest.TestCase):
    def test_a_second_fill_uses_up_the_rest_with_new_names(self):
        with tempfile.TemporaryDirectory() as scratch:
            image = Path(scratch) / "data.raw"
            subprocess.run(["mkfs.ext4", "-q", "-F", str(image), "8M"], check=True)
            scenarios.debugfs(image, "mkdir /profile-files-v1", "mkdir /profile-files-v1/p1",
                              "mkdir /profile-files-v1/p1/root", write=True)
            first, _ = scenarios.fill_data(image, keep_free=40)
            self.assertLessEqual(scenarios.free_blocks(image), 40)
            second, repaired = scenarios.fill_data(image)
            self.assertEqual(scenarios.free_blocks(image), 0)
            self.assertFalse(set(first) & set(second))
            self.assertEqual(repaired, [])
            scenarios.free_space(image, first + second)
            self.assertGreater(scenarios.free_blocks(image), 40)


class KnownFailureTests(unittest.TestCase):
    def result(self, **checks):
        return {"passed": all(checks.values()), "locale": "en", "checks": checks}

    def test_only_the_known_checks_failing_is_not_a_new_failure(self):
        known = self.result(**{"starts with Data full": False,
                               "starts again after space is freed": True,
                               "earlier note still on Data": True})
        self.assertEqual(scenarios.exit_code("data-full-start", known), 0)
        # The start after space is freed works since the #1119 fixes.
        broken = self.result(**{"starts with Data full": False,
                                "starts again after space is freed": False,
                                "earlier note still on Data": True})
        self.assertEqual(scenarios.exit_code("data-full-start", broken), 1)

    def test_fast_typing_fails_only_on_the_32_keys_text_checks_as_known(self):
        known = self.result(**{"at 32 keys/s: note body whole": False,
                               "at 32 keys/s: Files name whole": False,
                               "at 14 keys/s: note body whole": True})
        self.assertEqual(scenarios.exit_code("fast-typing", known), 0)
        slow = self.result(**{"at 14 keys/s: note body whole": False})
        self.assertEqual(scenarios.exit_code("fast-typing", slow), 1)

    def test_fast_typing_fails_when_nothing_is_saved_at_32_keys(self):
        nothing = self.result(**{f"at 32 keys/s: {check}": False for check in (
            "one new note saved", "one new event saved", "one new Files item saved",
            "note title cut at its limit", "note body whole", "event title cut at its limit",
            "Files name whole")})
        self.assertEqual(scenarios.exit_code("fast-typing", nothing), 1)

    def test_fast_typing_fails_when_keys_went_slower_than_asked(self):
        slow = self.result(**{"at 32 keys/s: typed fast enough": False})
        self.assertEqual(scenarios.exit_code("fast-typing", slow), 1)

    def test_typing_speeds_keep_qemu_from_piling_up_keys(self):
        self.assertEqual(scenarios.qemu_key_ms("a", 7), 14)
        self.assertEqual(scenarios.qemu_key_ms("A", 7), 28)
        self.assertFalse(scenarios.keys_keep_up("aA", 20, 32.0))
        for label, hold, rate, prefix in scenarios.TYPING_SPEEDS:
            text = prefix + " title X Word0001 e001-."
            self.assertTrue(scenarios.keys_keep_up(text, hold, rate), label)

    def test_fast_typing_fails_when_keys_pile_up_in_qemu(self):
        piled = self.result(**{"at 32 keys/s: keys did not pile up in QEMU": False})
        self.assertEqual(scenarios.exit_code("fast-typing", piled), 1)

    def run_type_at(self, text, hold, rate, stall_at=None, call_ms=2.0):
        clock = [100.0]
        sent = []

        def send(*args, **kwargs):
            sent.append(clock[0])
            clock[0] += (200.0 if len(sent) - 1 == stall_at else call_ms) / 1000

        guest = mock.Mock(socket="qmp")
        with mock.patch.object(scenarios, "qmp_command", side_effect=send), \
                mock.patch.object(scenarios.time, "monotonic", side_effect=lambda: clock[0]), \
                mock.patch.object(scenarios.time, "sleep",
                                  side_effect=lambda t: clock.__setitem__(0, clock[0] + t)):
            result = scenarios.type_at(guest, text, hold, rate)
        return result, [round((t - 100) * 1000, 3) for t in sent]

    def test_type_at_keeps_to_its_clock(self):
        result, sent = self.run_type_at("abcdef", 7, 32.0)
        self.assertEqual(sent, [round(i * 1000 / 32, 3) for i in range(6)])
        self.assertTrue(result["keep up"])
        self.assertGreaterEqual(result["rate"], 0.9 * 32)
        self.assertEqual(result["latest key (ms)"], 0.0)

    def test_type_at_does_not_bunch_keys_after_a_stall(self):
        result, sent = self.run_type_at("abcdefghij", 7, 32.0, stall_at=2)
        gaps = [later - earlier for earlier, later in zip(sent, sent[1:])]
        self.assertTrue(all(gap >= 2.0 + 14 - 1e-6 for gap in gaps), gaps)
        self.assertTrue(result["keep up"])
        self.assertGreater(result["latest key (ms)"], 150)

    def test_keys_sent_back_to_back_do_not_keep_up(self):
        bunched = [(0.000, 0.002), (0.004, 0.006), (0.040, 0.042)]
        self.assertFalse(scenarios.sends_keep_up(bunched, "abc", 7))
        spaced = [(0.000, 0.002), (0.020, 0.022), (0.050, 0.052)]
        self.assertTrue(scenarios.sends_keep_up(spaced, "abc", 7))
        self.assertFalse(scenarios.sends_keep_up(spaced, "Abc", 7))

    def test_fast_typing_pass_does_not_say_fixed(self):
        with mock.patch("builtins.print") as printed:
            self.assertEqual(scenarios.exit_code("fast-typing", self.result(stored=True)), 0)
        self.assertIn("some runs only", printed.call_args[0][0])

    def test_anything_else_failing_is(self):
        lost = self.result(**{"starts with Data full": False,
                              "earlier note still on Data": False})
        self.assertEqual(scenarios.exit_code("data-full-start", lost), 1)
        self.assertEqual(scenarios.exit_code("edits", self.result(a=False)), 1)


class TrendTests(unittest.TestCase):
    def run_trends(self, boot_times, rss):
        subject = longrun.LongRun(Path("bundle"), Path("out"), "en", len(boot_times))
        subject.timings = [{
            "cycle": number + 1,
            "to display taken": boot,
            "unlock to desktop": boot,
            "qemu rss mib at desktop": memory,
            "open notes": 0.1,
            "open calendar": 0.1,
            "open files": 0.1,
            "qemu rss mib after apps": memory,
        } for number, (boot, memory) in enumerate(zip(boot_times, rss))]
        return subject.trends(), subject.checks

    def test_steady_timings_pass(self):
        _, checks = self.run_trends([6.0] * 12, [900.0] * 12)
        self.assertTrue(all(checks.values()))

    def test_fewer_than_eleven_cycles_are_not_judged(self):
        report, checks = self.run_trends([6.0] * 10, [900.0] * 10)
        self.assertIn("not judged", report)
        self.assertEqual(checks, {})

    def test_a_slowdown_and_growing_memory_fail(self):
        report, checks = self.run_trends([6.0] * 6 + [12.0] * 6, [900.0] * 6 + [1200.0] * 6)
        self.assertFalse(checks["to display taken does not grow with use"])
        self.assertFalse(checks["qemu rss mib at desktop does not grow with use"])
        self.assertEqual(report["to display taken"]["last five"], 12.0)


class CalendarTitleTests(unittest.TestCase):
    def test_reads_titles_from_the_snapshot_without_matching_descriptions(self):
        snapshot = DataTests.calendar_snapshot(title=b"Long event!",
                                               description=b"Long event in the description")
        self.assertEqual(longrun.calendar_title(snapshot, b"Long event"), "Long event!")
        self.assertIsNone(longrun.calendar_title(snapshot, b"Long event in the"))


class ItemKeptTests(unittest.TestCase):
    def test_requires_a_visible_item_that_survived_the_reboot(self):
        self.assertTrue(flow.item_kept(b"note", b"note", b"empty"))
        self.assertFalse(flow.item_kept(b"empty", b"empty", b"empty"))  # nothing saved
        self.assertFalse(flow.item_kept(b"empty", b"note", b"empty"))  # lost on reboot


class DataTests(unittest.TestCase):
    def test_note_records_keep_the_newest_revision_text(self):
        def record(revision, title, body, deleted="false"):
            text = f"<!--nagi:block-id=c2e1ca0ae7385749-->\n{body}\n".encode()
            return (b"\x00binary\x00---\nnagi-notes-version: 3\nobject-id: e074\n"
                    + f'title: "{title}"\nrevision: {revision}\ndeleted: {deleted}\n'.encode()
                    + f"body-byte-length: {len(text)}\n---\n".encode() + text)
        records = data.parse_notes(record(1, "draft", "first") + record(2, "kept", "second", "true"))
        self.assertEqual([note.title for _, note in records], ["draft", "kept"])
        self.assertEqual((records[1][1].body, records[1][1].deleted), ("second", True))

    def test_revisions_show_a_note_that_was_deleted_and_restored(self):
        def note(revision, deleted):
            return data.Note("restore note", "", deleted, revision)
        view = data.DataView(notes={"e074": note(3, False)},
                             history={"e074": [note(1, False), note(2, True), note(3, False)]})
        self.assertEqual([n.deleted for n in view.revisions("restore note")], [False, True, False])
        self.assertEqual(view.revisions("other"), [])

    def test_recounting_free_space_is_not_damage(self):
        report = ("Inode 12 extent tree (at level 1) could be shorter.  Optimize? yes\n\n"
                  "Free blocks count wrong for group #0 (1, counted=2).\nFix? yes\n\n"
                  "Entry 'x' in / (2) has deleted/unused inode 13.\nClear? yes\n")
        self.assertEqual(data.repairs(report),
                         ["Entry 'x' in / (2) has deleted/unused inode 13. Clear? yes"])

    @staticmethod
    def calendar_snapshot(title=b"Quick event!", description=b"project review",
                          interval=(0, 1), weekdays=()):
        def text(value):
            return struct.pack("<I", len(value)) + value

        recurrence = (b"\1\1" + struct.pack("<I", len(weekdays)) + bytes(weekdays)
                      + struct.pack("<IBI", 1, 0, 2)) if weekdays else b"\0"
        payload = (
            struct.pack("<I", 1) + text(b"c1") + text(b"Mine") + b"\x01"
            + struct.pack("<Q", 7) + b"\x01" + struct.pack("<Q", 9)
            + struct.pack("<I", 1) + text(b"e1") + struct.pack("<Qqq", 1, 0, 0)
            + text(b"c1") + text(title) + text(description) + text(b"")
            + b"\0" + struct.pack("<I", 0) + b"\0" + struct.pack("<qq", *interval)
            + recurrence + bytes(20) + b"\0\x01\0"
            + struct.pack("<I", 1) + text(b"c1") + struct.pack("<I", 1) + text(b"e1")
        )
        checksum = 0xcbf29ce484222325
        for byte in payload:
            checksum = ((checksum ^ byte) * 0x100000001b3) & ((1 << 64) - 1)
        snapshot = b"NCS1" + struct.pack("<IIQ", 1, len(payload), checksum) + payload
        return b"NAGSNP01" + struct.pack("<QQ", 2, len(snapshot)) + snapshot

    def test_event_evidence_reads_titles_not_descriptions(self):
        view = data.DataView(calendar=self.calendar_snapshot())
        self.assertEqual(view.event_count(), 1)
        self.assertEqual(data.DataView().event_count(), 0)
        self.assertEqual(view.event_titles("Quick"), ["Quick event!"])
        self.assertTrue(view.event("Quick event!"))
        self.assertFalse(view.event("project review"))
        self.assertEqual(view.event_titles("project"), [])

    def test_event_evidence_rejects_invalid_schedule_with_valid_checksum(self):
        weekly = data.DataView(calendar=self.calendar_snapshot(weekdays=(1, 4)))
        self.assertTrue(weekly.event("Quick event!"))
        for options in (
            {"interval": (2, 1)},
            {"interval": (1, 1)},
            {"interval": (-(1 << 63), 1)},
            {"weekdays": (1, 1)},
        ):
            with self.subTest(options=options), self.assertRaises(data.DataError):
                data.DataView(calendar=self.calendar_snapshot(**options)).event("Quick event!")

    def test_event_evidence_rejects_a_damaged_snapshot(self):
        intact = self.calendar_snapshot()
        for bad in (intact[:-1], intact[:-1] + bytes([intact[-1] ^ 1])):
            with self.assertRaises(data.DataError):
                data.DataView(calendar=bad).event_count()



def subject_spki(raw: bytes) -> bytes:
    return bytes.fromhex("302a300506032b6570032100") + raw


class SecondProfileImageTests(unittest.TestCase):
    REPO = Path(__file__).resolve().parents[2]

    def compile(self, work, *, enabled, marker):
        init, other = work / "init.elf", work / "other.elf"
        other.write_bytes(bytes(24) + b"\1" + bytes(7))
        init.write_bytes(other.read_bytes() + (subject.SECOND_PROFILE_READY.encode() if marker else b""))

        def cargo(_repo, _manifest, binary, *_):
            return init if binary == "nagi-init" else other

        with mock.patch.object(subject, "run", return_value=mock.Mock(stdout="/tmp/rust")), \
             mock.patch.object(subject, "cargo_build", side_effect=cargo) as built, \
             mock.patch.object(subject, "check_rustflags"), \
             mock.patch.object(subject, "validate_marker_counts"), \
             mock.patch.object(subject, "validate_login_markers"):
            subject.build_executables(self.REPO, work, work / "public", second_profile=enabled)
        return built.call_args_list

    def test_only_pid1_changes_and_only_when_asked(self):
        with tempfile.TemporaryDirectory() as directory:
            ordinary = self.compile(Path(directory), enabled=False, marker=False)
            second = self.compile(Path(directory), enabled=True, marker=True)
        # Arguments 4 and 5 are the environment and the compiler flags; only names are compared,
        # so that a failure never prints the environment.
        changed = [(after.args[2], set(after.args[3].split(",")) - set(before.args[3].split(",")),
                    [flag for flag in after.args[5] if flag not in before.args[5]])
                   for before, after in zip(ordinary, second, strict=True) if before != after]
        self.assertEqual(changed, [("nagi-init", {"linux-dev-second-profile"}, ["nagi_dev_second_profile"])])
        for call in ordinary:
            self.assertNotIn("second-profile", call.args[3] or "")

    def test_pid1_must_match_the_mode(self):
        with tempfile.TemporaryDirectory() as directory:
            for enabled in (False, True):
                with self.subTest(enabled=enabled), self.assertRaisesRegex(RuntimeError, "second Profile entry"):
                    self.compile(Path(directory), enabled=enabled, marker=not enabled)

    def test_the_mode_is_refused_with_any_other_mode(self):
        for option in ("include_home", "include_terminal", "sdk_sample", "notification_reboot",
                       "home_notification_display", "package_bootstrap_interrupt", "files_identity_probe"):
            with self.subTest(option=option):
                with self.assertRaisesRegex(ValueError, "separate base development image"):
                    subject.build_executables(self.REPO, self.REPO, self.REPO,
                                              second_profile=True, **{option: True})
                with mock.patch.object(subject, "Signer") as signer, \
                     self.assertRaisesRegex(ValueError, "separate base development image"):
                    subject.build(self.REPO, self.REPO, self.REPO, self.REPO,
                                  second_profile=True, **{option: True})
                signer.assert_not_called()

    def test_the_release_configuration_has_no_entry(self):
        script = (self.REPO / "tools/linux-boot/build_task24_acceptance_elf.sh").read_text()
        self.assertNotRegex(script, r"second[-_]profile")
        manifest = tomllib.loads((self.REPO / "user/nagi-init/Cargo.toml").read_text())
        name = "linux-dev-second-profile"
        users = [feature for feature, needs in manifest["features"].items() if name in needs]
        self.assertEqual(users, [])
        self.assertIn(name, manifest["features"])
        # Every PID 1 use needs both the feature and the compiler cfg.
        sources = list((self.REPO / "user/nagi-init/src").rglob("*.rs"))
        gate = f'#[cfg(all(feature = "{name}", nagi_dev_second_profile))]'
        text = "\n".join(path.read_text() for path in sources)
        self.assertEqual(text.count(gate), 3)
        self.assertEqual(text.count(f'"{name}"'), 4)  # The fourth is the compile_error guard.


class KeySwapTests(unittest.TestCase):
    def test_public_key_is_restored_when_the_build_fails(self):
        with tempfile.TemporaryDirectory() as scratch:
            repo = Path(scratch) / "repo"
            key = repo / subject.KEY_FILE
            key.parent.mkdir(parents=True)
            key.write_bytes(b"k" * 32)
            work = Path(scratch) / "work"
            work.mkdir()
            seen = []

            def fail(_repo, _work, public, *, include_home, notification_reboot,
                     home_notification_display, home_focus_witness, package_bootstrap_interrupt,
                     include_terminal, sdk_sample, optional_child_failure, local_ai_media, home_search_acceptance,
                     reuse_builtin_apps, reuse_boot_identity, development_ab_identity, servo_public_key,
                     files_identity_probe, second_profile):
                self.assertFalse(second_profile)
                self.assertIsNone(servo_public_key)
                self.assertFalse(files_identity_probe)
                self.assertFalse(reuse_builtin_apps)
                self.assertFalse(reuse_boot_identity)
                self.assertFalse(development_ab_identity)
                self.assertFalse(include_terminal)
                self.assertFalse(sdk_sample)
                self.assertFalse(optional_child_failure)
                self.assertFalse(include_home)
                self.assertFalse(notification_reboot)
                self.assertFalse(home_notification_display)
                self.assertFalse(home_focus_witness)
                self.assertFalse(package_bootstrap_interrupt)
                self.assertFalse(local_ai_media)
                self.assertFalse(home_search_acceptance)
                seen.append((key.read_bytes(), public.read_bytes()))
                raise RuntimeError("stop")

            with mock.patch.object(subject, "build_executables", fail):
                with self.assertRaises(RuntimeError):
                    subject.build(repo, Path(scratch), work, Path(scratch) / "out")
            self.assertEqual(key.read_bytes(), b"k" * 32)
            self.assertEqual(seen[0][0], seen[0][1])
            self.assertNotEqual(seen[0][0], b"k" * 32)


if __name__ == "__main__":
    unittest.main()
