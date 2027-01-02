from copy import deepcopy
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
from subprocess import CompletedProcess
import tempfile
import unittest
from contextlib import contextmanager
from unittest.mock import patch

from main_image_data import DataError
from package_inventory_observation import (
    ADMITTED, BASE_APPS, BOOTSTRAP_PAYLOAD, BOOTSTRAP_STAGE, SDK_SAMPLE_ID, SDK_SAMPLE_PACKAGE,
    admitted_packages, empty_index, package_receipt, read_installed_inventory,
    require_inventory_readback, require_unpublished_bootstrap_index, seed_bootstrap_residue,
)


def receipt(identifier, package, key_digest):
    return (
        f'identifier="{identifier}"\nversion="0.1.0"\ngeneration=3\n'
        f'signed_package_bytes={len(package)}\n'
        f'signed_package_sha256={hashlib.sha256(package).hexdigest()}\n'
        f'executable_bytes=4\nexecutable_sha256={"a" * 64}\n'
        f'trusted_public_key_sha256={key_digest}\n'
    )


def system_receipt(identifier, package, key_digest):
    return receipt(identifier, package, key_digest).replace("generation=3\n", "")


def boot_log(packages, executable="a" * 64):
    return ["nagi-init: started", *(
        f"{ADMITTED}org.nagi.{app} {number} {hashlib.sha256(package).hexdigest()} {executable}\r"
        for number, (app, package) in enumerate(packages.items(), start=1)
    )]


class PackageInventoryObservationTests(unittest.TestCase):
    def test_boot_log_must_name_each_system_package_once(self):
        lines = boot_log({"notes": b"n", "files": b"f"})
        self.assertEqual({name: entry["generation"] for name, entry in admitted_packages(lines).items()},
                         {"org.nagi.notes": 1, "org.nagi.files": 2})
        home = lambda generation: [*lines, f"{ADMITTED}org.nagi.home {generation} {'a' * 64} {'b' * 64}"]
        self.assertEqual(admitted_packages(home(2**64 - 2))["org.nagi.home"]["generation"], 2**64 - 2)
        for broken in (lines + lines[-1:], home(0), home(2**64 - 1), home(2**64),
                       [*lines, lines[-1].strip() + " extra"]):
            with self.subTest(lines=broken), self.assertRaisesRegex(DataError, "one exact line"):
                admitted_packages(broken)

    def test_system_receipt_must_match_what_pid1_admitted(self):
        package = b"synthetic package payload"
        admitted = admitted_packages(boot_log({"notes": package}))["org.nagi.notes"]
        arguments = (system_receipt("org.nagi.notes", package, "b" * 64), "org.nagi.notes", package, "b" * 64)
        self.assertEqual(package_receipt(*arguments, admitted)["generation"], 1)
        for field in ("signed_package_sha256", "executable_sha256"):
            with self.subTest(field=field), self.assertRaisesRegex(ValueError, "PID 1 admitted"):
                package_receipt(*arguments, {**admitted, field: "c" * 64})
        # Neither kind of receipt may stand in for the other.
        with self.assertRaisesRegex(ValueError, "receipt fields"):
            package_receipt(*arguments)
        with self.assertRaisesRegex(ValueError, "receipt fields"):
            package_receipt(receipt("org.nagi.notes", package, "b" * 64), *arguments[1:], admitted)

    def test_receipt_must_match_package_identity_bytes_and_key(self):
        package = b"synthetic package payload"
        actual = receipt("org.nagi.notes", package, "b" * 64)
        self.assertEqual(package_receipt(actual, "org.nagi.notes", package, "b" * 64)["generation"], 3)
        for broken in (
            actual.replace("org.nagi.notes", "org.nagi.files"),
            actual.replace("generation=3", "generation=0"),
            actual.replace("generation=3", f"generation={2**64 - 1}"),
            actual.replace("generation=3", f"generation={2**64}"),
            actual.replace(hashlib.sha256(package).hexdigest(), "c" * 64),
            actual.replace("b" * 64, "d" * 64),
            actual + "unexpected=metadata\n",
        ):
            with self.subTest(receipt=broken), self.assertRaises(ValueError):
                package_receipt(broken, "org.nagi.notes", package, "b" * 64)

    def test_readback_uses_the_owner_tool_for_each_fixed_system_package(self):
        with tempfile.TemporaryDirectory() as folder:
            tree = Path(folder)
            store = tree / "package-store"
            store.mkdir()
            data = tree / "data.raw"
            system = tree / "system.raw"
            public = tree / "test-public.raw"
            public.write_bytes(bytes(32))
            tool = tree / "installed_package_receipt"
            packages = {app: f"synthetic {app} package".encode() for app in (*BASE_APPS, "home")}
            lines = boot_log(packages)
            index = store / "package-digest-index.v1"
            index.write_bytes(empty_index())

            @contextmanager
            def extracted(image, *, validate_image, expected_identity):
                self.assertEqual(image, data)
                self.assertIsNone(expected_identity)
                self.assertEqual(validate_image.__name__, "require_guest_package_store")
                yield tree, 0, []

            def run(argv, **kwargs):
                if argv[0] == "debugfs":
                    self.assertEqual(argv[-1], str(system))
                    app = argv[2].removeprefix("cat /").removesuffix(".xapp")
                    return CompletedProcess(argv, 0, stdout=packages[app])
                key_digest = hashlib.sha256(bytes(32)).hexdigest()
                if argv[1] != "--system-package":
                    self.assertEqual(argv, [str(tool), str(store), str(store.stat().st_uid),
                                            str(public), SDK_SAMPLE_ID, "1"])
                    return CompletedProcess(
                        argv, 0, stdout=receipt(SDK_SAMPLE_ID, packages[SDK_SAMPLE_PACKAGE], key_digest))
                _, _, file, key, identifier = argv
                app = identifier.removeprefix("org.nagi.")
                self.assertEqual((Path(file).read_bytes(), key), (packages[app], str(public)))
                return CompletedProcess(argv, 0, stdout=system_receipt(identifier, packages[app], key_digest))

            with patch("package_inventory_observation.read_data_tree", extracted), patch(
                "package_inventory_observation.subprocess.run", side_effect=run
            ) as dispatch:
                entries = read_installed_inventory(data, system, public, tool, lines, include_home=True)
                for wrong in (lines[:-1], [*lines, f"{ADMITTED}org.nagi.extra 9 {'a' * 64} {'b' * 64}"]):
                    with self.assertRaisesRegex(DataError, "exactly the fixed System packages"):
                        read_installed_inventory(data, system, public, tool, wrong, include_home=True)
                index.write_bytes(b"another index")
                with self.assertRaisesRegex(DataError, "must not install the built-in packages"):
                    read_installed_inventory(data, system, public, tool, lines, include_home=True)
                index.write_bytes(empty_index())
                body = store / f"package-{'a' * 64}.xapp"
                body.write_bytes(b"body")
                with self.assertRaisesRegex(DataError, "must not install the built-in packages"):
                    read_installed_inventory(data, system, public, tool, lines, include_home=True)
                body.unlink()

            self.assertEqual(dispatch.call_count, 2 * len(packages))
            self.assertEqual(set(entries), {f"org.nagi.{app}" for app in packages})
            for app, package in packages.items():
                self.assertEqual(entries[f"org.nagi.{app}"]["signed_package_sha256"],
                                 hashlib.sha256(package).hexdigest())

            build_manifest = system.with_name("build.json")
            pinned = {
                f"{app}.xapp": {
                    "signed_package_sha256": hashlib.sha256(package).hexdigest(),
                    "executable_sha256": "a" * 64,
                }
                for app, package in packages.items()
            }
            with patch("package_inventory_observation.read_data_tree", extracted), patch(
                "package_inventory_observation.subprocess.run", side_effect=run
            ):
                build_manifest.write_text(json.dumps({"system_packages": pinned}))
                self.assertEqual(read_installed_inventory(
                    data, system, public, tool, lines, include_home=True), entries)
                pinned["home.xapp"]["executable_sha256"] = "c" * 64
                build_manifest.write_text(json.dumps({"system_packages": pinned}))
                with self.assertRaisesRegex(DataError, "installed package evidence: org.nagi.home"):
                    read_installed_inventory(data, system, public, tool, lines, include_home=True)
                del pinned["home.xapp"]
                build_manifest.write_text(json.dumps({"system_packages": pinned}))
                with self.assertRaisesRegex(DataError, "fixed System package set"):
                    read_installed_inventory(data, system, public, tool, lines, include_home=True)

                # The SDK sample is the one package that is installed on Data.
                build_manifest.unlink()
                del packages["home"]
                sample_log = boot_log(packages)
                packages[SDK_SAMPLE_PACKAGE] = b"synthetic sample package"
                index.write_bytes(b"index with the sample")
                entries = read_installed_inventory(
                    data, system, public, tool, sample_log, include_sdk_sample=True)
                self.assertEqual(entries[SDK_SAMPLE_ID]["generation"], 3)
                self.assertEqual(entries["org.nagi.login"]["generation"], 1)

    @unittest.skipUnless(all(shutil.which(tool) for tool in ("mke2fs", "debugfs", "e2fsck")),
                         "ext4 tools are required")
    def test_the_ext4_readback_does_not_modify_guest_data(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            data_tree = root / "data-tree"
            (data_tree / "package-store").mkdir(parents=True, mode=0o700)
            (data_tree / "package-store" / "package-digest-index.v1").write_bytes(empty_index())
            system_tree = root / "system-tree"
            system_tree.mkdir()
            packages = {app: f"synthetic {app} package".encode() for app in BASE_APPS}
            for app, package in packages.items():
                (system_tree / f"{app}.xapp").write_bytes(package)
            data = root / "data.raw"
            system = root / "system.raw"
            for image, tree in ((data, data_tree), (system, system_tree)):
                with image.open("wb") as stream:
                    stream.truncate(8 * 1024 * 1024)
                subprocess.run(["mke2fs", "-q", "-t", "ext4", "-d", str(tree), str(image)], check=True)
            for field in ("uid", "gid"):
                subprocess.run(
                    ["debugfs", "-w", "-R", f"sif /package-store {field} 0", str(data)],
                    check=True, capture_output=True,
                )
            public = root / "test-public.raw"
            public.write_bytes(bytes(32))
            tool = root / "installed_package_receipt"
            run_real = subprocess.run
            before = hashlib.sha256(data.read_bytes()).digest()

            def run(argv, **kwargs):
                if argv[0] != str(tool):
                    return run_real(argv, **kwargs)
                _, mode, file, _, identifier = argv
                app = identifier.removeprefix("org.nagi.")
                self.assertEqual((mode, Path(file).read_bytes()), ("--system-package", packages[app]))
                return CompletedProcess(
                    argv, 0,
                    stdout=system_receipt(identifier, packages[app], hashlib.sha256(bytes(32)).hexdigest()))

            with patch("package_inventory_observation.subprocess.run", side_effect=run):
                entries = read_installed_inventory(data, system, public, tool, boot_log(packages))

            self.assertEqual(set(entries), {f"org.nagi.{app}" for app in packages})
            self.assertEqual(hashlib.sha256(data.read_bytes()).digest(), before)

            for field, value in (("uid", "1001"), ("mode", "040775")):
                with self.subTest(field=field):
                    malformed = root / f"bad-{field}.raw"
                    shutil.copyfile(data, malformed)
                    subprocess.run(
                        ["debugfs", "-w", "-R", f"sif /package-store {field} {value}", str(malformed)],
                        check=True, capture_output=True,
                    )
                    with patch("package_inventory_observation.subprocess.run", side_effect=run):
                        with self.assertRaisesRegex(DataError, "package store is not root-owned mode 0700"):
                            read_installed_inventory(malformed, system, public, tool, boot_log(packages))

    def test_same_data_reboot_requires_the_full_unchanged_inventory(self):
        entry = {"version": "0.1.0", "generation": 2,
                 "signed_package_sha256": "a" * 64, "executable_sha256": "b" * 64}
        initial = {f"org.nagi.{app}": dict(entry) for app in BASE_APPS}
        result = {"initial_boot": initial, "same_data_reboot": deepcopy(initial)}
        require_inventory_readback(result, include_home=False)
        with self.assertRaisesRegex(ValueError, "both boots"):
            require_inventory_readback({"initial_boot": initial}, include_home=False)
        result["same_data_reboot"]["org.nagi.notes"]["generation"] += 1
        with self.assertRaisesRegex(ValueError, "changed after"):
            require_inventory_readback(result, include_home=False)

    @unittest.skipUnless(all(shutil.which(tool) for tool in ("mke2fs", "debugfs", "e2fsck")),
                         "ext4 tools are required")
    def test_unpublished_bootstrap_index_requires_exact_staged_bytes_and_no_commit(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            image = root / "data.raw"
            with image.open("wb") as stream:
                stream.truncate(8 * 1024 * 1024)
            subprocess.run(["mke2fs", "-q", "-t", "ext4", str(image)], check=True)
            seed_bootstrap_residue(image)
            directory = "/package-store"
            stage = f"{directory}/{BOOTSTRAP_STAGE}"
            lock = root / "empty"
            lock.touch()
            staged_index = root / "staged-index"

            def write_lines(*commands):
                script = root / "commands"
                script.write_text("\n".join(commands) + "\n", encoding="ascii")
                subprocess.run(["debugfs", "-w", "-f", str(script), str(image)],
                               check=True, capture_output=True)

            write_lines(f'write "{lock}" {directory}/.package-store.lock')
            with self.assertRaisesRegex(DataError, "does not contain"):
                require_unpublished_bootstrap_index(image)

            header = bytes.fromhex("4e47504b4944583100000000")
            staged_index.write_bytes(header + hashlib.sha256(header).digest())
            write_lines(f"rm {stage}", f'write "{staged_index}" {stage}',
                        f"sif {stage} uid 0", f"sif {stage} gid 0", f"sif {stage} mode 0100600")
            before = hashlib.sha256(image.read_bytes()).digest()
            require_unpublished_bootstrap_index(image)
            self.assertEqual(hashlib.sha256(image.read_bytes()).digest(), before)

            index = f"{directory}/package-digest-index.v1"
            write_lines(f'write "{staged_index}" {index}')
            with self.assertRaisesRegex(DataError, "only the staging file and lock"):
                require_unpublished_bootstrap_index(image)

    @unittest.skipUnless(all(shutil.which(tool) for tool in ("mke2fs", "debugfs", "e2fsck")),
                         "ext4 tools are required")
    def test_bootstrap_fixture_targets_only_a_fresh_data_copy(self):
        with tempfile.TemporaryDirectory() as folder:
            original = Path(folder) / "template.raw"
            data = Path(folder) / "data.raw"
            with original.open("wb") as stream:
                stream.truncate(8 * 1024 * 1024)
            subprocess.run(["mke2fs", "-q", "-t", "ext4", str(original)], check=True)
            before = hashlib.sha256(original.read_bytes()).digest()
            shutil.copyfile(original, data)
            seed_bootstrap_residue(data)
            stage = subprocess.run(
                ["debugfs", "-R", f"cat /package-store/{BOOTSTRAP_STAGE}", str(data)],
                check=True, capture_output=True,
            )
            self.assertEqual(stage.stdout, BOOTSTRAP_PAYLOAD)
            public = Path(folder) / "test-public.raw"
            public.write_bytes(bytes(32))
            with self.assertRaisesRegex(DataError, "residue remains"):
                read_installed_inventory(data, Path(folder) / "system.raw", public,
                                         Path(folder) / "unused", [], require_bootstrap_recovery=True)
            self.assertEqual(hashlib.sha256(original.read_bytes()).digest(), before)
            with self.assertRaisesRegex(DataError, "fresh package store"):
                seed_bootstrap_residue(data)
