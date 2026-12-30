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
    BASE_APPS, BOOTSTRAP_PAYLOAD, BOOTSTRAP_STAGE, package_receipt, read_installed_inventory,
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


class PackageInventoryObservationTests(unittest.TestCase):
    def test_receipt_must_match_package_identity_bytes_and_key(self):
        package = b"synthetic package payload"
        actual = receipt("org.nagi.notes", package, "b" * 64)
        self.assertEqual(package_receipt(actual, "org.nagi.notes", package, "b" * 64)["generation"], 3)
        for broken in (
            actual.replace("org.nagi.notes", "org.nagi.files"),
            actual.replace("generation=3", "generation=0"),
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
                self.assertEqual(argv[:4], [str(tool), str(store), str(store.stat().st_uid), str(public)])
                identifier, expected_count = argv[-2:]
                self.assertEqual(expected_count, str(len(packages)))
                app = identifier.removeprefix("org.nagi.")
                return CompletedProcess(
                    argv, 0, stdout=receipt(identifier, packages[app], hashlib.sha256(bytes(32)).hexdigest())
                )

            with patch("package_inventory_observation.read_data_tree", extracted), patch(
                "package_inventory_observation.subprocess.run", side_effect=run
            ) as dispatch:
                entries = read_installed_inventory(data, system, public, tool, include_home=True)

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
                    data, system, public, tool, include_home=True), entries)
                pinned["home.xapp"]["executable_sha256"] = "c" * 64
                build_manifest.write_text(json.dumps({"system_packages": pinned}))
                with self.assertRaisesRegex(DataError, "installed package evidence: org.nagi.home"):
                    read_installed_inventory(data, system, public, tool, include_home=True)
                del pinned["home.xapp"]
                build_manifest.write_text(json.dumps({"system_packages": pinned}))
                with self.assertRaisesRegex(DataError, "fixed System package set"):
                    read_installed_inventory(data, system, public, tool, include_home=True)

    @unittest.skipUnless(all(shutil.which(tool) for tool in ("mke2fs", "debugfs", "e2fsck")),
                         "ext4 tools are required")
    def test_the_ext4_readback_does_not_modify_guest_data(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            data_tree = root / "data-tree"
            (data_tree / "package-store").mkdir(parents=True, mode=0o700)
            (data_tree / "package-store" / "package-digest-index.v1").write_bytes(b"owner snapshot")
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
                self.assertEqual((Path(argv[1]) / "package-digest-index.v1").read_bytes(), b"owner snapshot")
                identifier, expected_count = argv[-2:]
                self.assertEqual(expected_count, str(len(packages)))
                app = identifier.removeprefix("org.nagi.")
                return CompletedProcess(
                    argv, 0, stdout=receipt(identifier, packages[app], hashlib.sha256(bytes(32)).hexdigest())
                )

            with patch("package_inventory_observation.subprocess.run", side_effect=run):
                entries = read_installed_inventory(data, system, public, tool)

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
                            read_installed_inventory(malformed, system, public, tool)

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
                                         Path(folder) / "unused", require_bootstrap_recovery=True)
            self.assertEqual(hashlib.sha256(original.read_bytes()).digest(), before)
            with self.assertRaisesRegex(DataError, "fresh package store"):
                seed_bootstrap_residue(data)
