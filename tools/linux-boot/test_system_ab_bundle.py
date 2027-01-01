from dataclasses import replace
import errno
import hashlib
from io import StringIO
import json
import os
from pathlib import Path
import shutil
import subprocess
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import Mock, patch
from uuid import UUID

from build_main_image import (
    APPS, CATALOG_DOMAIN, IDENTITY_EXECUTABLE, SELECTION_DOMAIN, SYSTEM_DOMAIN,
    BootIdentityFixture, BuiltinAppFixture, Signer, newc, prepare_data_fixture,
)
from build_system_ab_pair import (
    SystemPair, build_pair, check_shared_system_packages, read_identity_inputs, shared_app_inputs,
)
from main_image_evidence import BUNDLE_FILES, evidence
from run_system_ab_flow import (
    WITNESS, WITNESS_PATH, main, publish_receipt, run_identity_trial_pair, run_pair,
)
from run_system_ab_guest import DESKTOP_READY, GuestStartupFailure, observe_guest, wait_for_ready
from release_system_image import DATA_BLOCK_SIZE, MIN_DATA_BLOCKS, describe_image, encode_metadata
from system_ab_bundle import SYSTEM_ENTRY, verify_bundle
from system_ab_update import BootHealth, SystemUpdate
from system_verity import VerityError


class SystemABCommandTest(unittest.TestCase):
    def run_checkout_preflight(self, output, replies, *, source_a="a" * 40):
        root = output.parent
        arguments = [
            str(root / "checkout-a"), source_a, str(root / "checkout-b"), "b" * 40,
            str(root / "assets"), str(output),
        ]
        with (
            patch("sys.argv", ["run_system_ab_flow.py", *arguments]),
            patch("sys.stderr", new_callable=StringIO) as stderr,
            patch("run_system_ab_flow.subprocess.check_output",
                  side_effect=replies) as git,
            patch("run_system_ab_flow.build_pair") as build,
            patch("run_system_ab_flow.run_pair") as boot,
        ):
            with self.assertRaises((SystemExit, subprocess.CalledProcessError)) as raised:
                main()
            build.assert_not_called()
            boot.assert_not_called()
        return raised.exception, git.call_count, stderr.getvalue()

    def test_invalid_checkout_writes_bounded_failure_before_build(self):
        root = Path(self.enterContext(TemporaryDirectory())).resolve()
        status = b"?? private fixture path"
        git_error = subprocess.CalledProcessError(128, ["git", "private fixture path"])
        for name, replies, calls in (
            ("wrong-a", ["c" * 40], 1),
            ("dirty-b", ["a" * 40, b"", "b" * 40, status], 4),
            ("git-error", ["a" * 40, git_error], 2),
        ):
            with self.subTest(name=name):
                output = root / name
                error, actual_calls, _ = self.run_checkout_preflight(output, replies)
                self.assertEqual(actual_calls, calls)
                if name == "git-error":
                    self.assertIs(error, git_error)
                else:
                    self.assertEqual(error.code, 2)
                self.assertEqual(list(output.iterdir()), [output / "run"])
                self.assertEqual(
                    list((output / "run").iterdir()), [output / "run" / "failure.json"],
                )
                receipt = (output / "run" / "failure.json").read_text(encoding="utf-8")
                self.assertEqual(json.loads(receipt), {
                    "scope": "development_system_ab",
                    "release_accepted": False,
                    "sources": ["a" * 40, "b" * 40],
                    "boots": [],
                    "failure": {
                        "phase": "verify-inputs",
                        "reason": "source-verification-failed",
                        "last_pid1_checkpoint": "none-observed",
                    },
                })

    def test_preflight_does_not_overwrite_an_existing_output(self):
        root = Path(self.enterContext(TemporaryDirectory())).resolve()
        output = root / "output"
        receipt = output / "run" / "failure.json"
        receipt.parent.mkdir(parents=True)
        receipt.write_bytes(b"earlier receipt")
        error, calls, diagnostic = self.run_checkout_preflight(output, ["c" * 40])
        self.assertEqual(error.code, 2)
        self.assertEqual(calls, 1)
        self.assertEqual(receipt.read_bytes(), b"earlier receipt")
        self.assertIn("development checkout does not match the fixed source ID", diagnostic)
        self.assertIn("Could not save the System A/B failure receipt", diagnostic)
        self.assertNotIn(str(output), diagnostic)

    def test_preflight_rejects_non_source_input_before_recording(self):
        root = Path(self.enterContext(TemporaryDirectory())).resolve()
        output = root / "output"
        error, calls, _ = self.run_checkout_preflight(
            output, [""], source_a="private fixture text",
        )
        self.assertEqual(error.code, 2)
        self.assertEqual(calls, 0)
        self.assertFalse(output.exists())

    def test_build_failure_retains_bounded_receipt_without_booting(self):
        root = Path(self.enterContext(TemporaryDirectory())).resolve()
        source_a, source_b = "a" * 40, "b" * 40
        output = root / "output"
        arguments = [
            str(root / "checkout-a"), source_a, str(root / "checkout-b"), source_b,
            str(root / "assets"), str(output), "--trial-identity-generation", "3",
        ]
        failure = subprocess.CalledProcessError(1, ["build", "private fixture path"])
        with patch("sys.argv", ["run_system_ab_flow.py", *arguments]), \
                patch("run_system_ab_flow.subprocess.check_output",
                      side_effect=[source_a, "", source_b, ""]), \
                patch("run_system_ab_flow.build_pair", side_effect=failure), \
                patch("run_system_ab_flow.run_identity_trial_pair") as run:
            with self.assertRaises(subprocess.CalledProcessError) as raised:
                main()
        self.assertIs(raised.exception, failure)
        run.assert_not_called()
        self.assertFalse((output / "result.json").exists())
        receipt = (output / "run" / "failure.json").read_text(encoding="utf-8")
        self.assertNotIn("private fixture path", receipt)
        self.assertEqual(json.loads(receipt), {
            "scope": "development_system_ab",
            "release_accepted": False,
            "sources": [source_a, source_b],
            "boots": [],
            "failure": {
                "phase": "build-pair",
                "reason": "system-pair-build-failed",
                "last_pid1_checkpoint": "none-observed",
            },
        })

    def test_receipt_stays_at_its_last_complete_value_until_replacement(self):
        root = Path(self.enterContext(TemporaryDirectory())).resolve()
        receipt = root / "failure.json"
        publish_receipt(receipt, {"phase": "stage-update"})
        original = receipt.read_bytes()
        error = OSError(errno.EIO, "synthetic publication failure")

        with patch.object(Path, "replace", autospec=True, side_effect=error):
            with self.assertRaises(OSError) as raised:
                publish_receipt(receipt, {"phase": "write-result"})
        self.assertIs(raised.exception, error)
        self.assertEqual(receipt.read_bytes(), original)
        self.assertEqual(list(root.iterdir()), [receipt])

        publish_receipt(receipt, {"phase": "write-result"})
        self.assertEqual(json.loads(receipt.read_bytes()), {"phase": "write-result"})
        self.assertEqual(list(root.iterdir()), [receipt])

    def test_result_write_failure_keeps_only_the_bounded_failure_receipt(self):
        root = Path(self.enterContext(TemporaryDirectory())).resolve()
        source_a, source_b = "a" * 40, "b" * 40
        pair = SystemPair(
            a=root / "a", b=root / "b",
            a_identity={"source": source_a}, b_identity={"source": source_b},
            public_key=b"", data_selection=b"", data=root / "data",
            identity_sha256={"executable": "c" * 64},
        )
        output = root / "output"
        arguments = [
            str(pair.a), source_a, str(pair.b), source_b,
            str(root / "assets"), str(output),
        ]
        complete_boot = {"phase": "initial-a", "outcome": "ready", "slot": "A", "trial": False}
        result = {"sources": [source_a, source_b], "boots": [complete_boot], "slots": ["A"]}
        failure = OSError(errno.ENOSPC, "synthetic private path")
        original_write = Path.write_text

        def partial_write(path, text, *args, **kwargs):
            if path.name == "result.json":
                original_write(path, text[:10], *args, **kwargs)
                raise failure
            return original_write(path, text, *args, **kwargs)

        with (
            patch("sys.argv", ["run_system_ab_flow.py", *arguments]),
            patch("run_system_ab_flow.subprocess.check_output",
                  side_effect=[source_a, "", source_b, ""]),
            patch("run_system_ab_flow.build_pair", return_value=pair),
            patch("run_system_ab_flow.run_pair", return_value=result),
            patch.object(Path, "write_text", autospec=True, side_effect=partial_write),
        ):
            with self.assertRaises(OSError) as raised:
                main()

        self.assertIs(raised.exception, failure)
        self.assertEqual({entry.name for entry in output.iterdir()}, {"run"})
        receipt = (output / "run" / "failure.json").read_text(encoding="utf-8")
        self.assertNotIn("synthetic private path", receipt)
        self.assertEqual(json.loads(receipt), {
            "scope": "development_system_ab",
            "assessment": "system_switch_rollback_and_data_only",
            "shared_a_identity_sha256": pair.identity_sha256,
            "release_accepted": False,
            "sources": [source_a, source_b],
            "boots": [complete_boot],
            "failure": {
                "phase": "write-result",
                "reason": "result-receipt-write-failed",
                "last_pid1_checkpoint": "none-observed",
            },
        })

    def test_unavailable_data_retains_failure_receipt_before_staging(self):
        root = Path(self.enterContext(TemporaryDirectory())).resolve()
        source_a, source_b = "a" * 40, "b" * 40
        pair = SystemPair(
            a=root / "a", b=root / "b",
            a_identity={"source": source_a}, b_identity={"source": source_b},
            public_key=b"", data_selection=b"", data=root / "missing-synthetic-data",
            identity_sha256={"executable": "c" * 64},
        )
        output = root / "run"

        with (
            patch("run_system_ab_flow.SystemUpdate") as update,
            patch("run_system_ab_flow.observe_guest") as observe,
        ):
            with self.assertRaises(FileNotFoundError) as raised:
                run_pair(pair, output)

        self.assertEqual(raised.exception.filename, str(pair.data))
        update.assert_not_called()
        observe.assert_not_called()
        self.assertFalse((output / "system-store").exists())
        receipt = (output / "failure.json").read_text(encoding="utf-8")
        self.assertNotIn(pair.data.name, receipt)
        self.assertEqual(json.loads(receipt), {
            "scope": "development_system_ab",
            "assessment": "system_switch_rollback_and_data_only",
            "shared_a_identity_sha256": pair.identity_sha256,
            "release_accepted": False,
            "sources": [source_a, source_b],
            "boots": [],
            "failure": {
                "phase": "open-data",
                "reason": "data-image-unavailable",
                "last_pid1_checkpoint": "none-observed",
            },
        })


    def test_uuid_read_from_a_different_data_file_is_rejected_before_staging(self):
        root = Path(self.enterContext(TemporaryDirectory())).resolve()
        filesystem = UUID("12345678-9abc-4def-8012-abcdef123456")
        header = bytearray(1024 + 120)
        header[1024 + 56:1024 + 58] = b"\x53\xef"
        header[1024 + 104:1024 + 120] = filesystem.bytes
        data = root / "data.raw"
        other = root / "other-data.raw"
        data.write_bytes(header)
        other.write_bytes(header)
        pair = SystemPair(
            a=root / "a", b=root / "b",
            a_identity={"source": "a" * 40}, b_identity={"source": "b" * 40},
            public_key=b"", data_selection=f"filesystem-uuid={filesystem}\n".encode(),
            data=data, identity_sha256={},
        )
        output = root / "run"
        real_open = Path.open
        data_opens = 0

        def open_fixture(path, *args, **kwargs):
            nonlocal data_opens
            if path == data:
                data_opens += 1
                if data_opens == 2:
                    return real_open(other, *args, **kwargs)
            return real_open(path, *args, **kwargs)

        with (
            patch.object(Path, "open", open_fixture),
            patch("run_system_ab_flow.SystemUpdate") as update,
            patch("run_system_ab_flow.observe_guest") as observe,
            patch("run_system_ab_flow.subprocess.run") as command,
        ):
            with self.assertRaisesRegex(ValueError, "Data image was replaced before staging"):
                run_pair(pair, output)

        self.assertEqual(data_opens, 2)
        update.return_value.initialize.assert_not_called()
        observe.assert_not_called()
        command.assert_not_called()
        receipt = json.loads((output / "failure.json").read_text())
        self.assertEqual(receipt["boots"], [])
        self.assertEqual(receipt["failure"], {
            "phase": "initialize-a",
            "reason": "system-initialization-failed",
            "last_pid1_checkpoint": "none-observed",
        })


@unittest.skipUnless(shutil.which("openssl"), "OpenSSL is required for the development test key")
class SystemABBundleTest(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory()))
        self.signer = Signer()
        self.addCleanup(self.signer.close)
        self.source = "1" * 40
        self.selection = (
            b"nagi-data-selection 1\nmode=identity\n"
            b"filesystem-uuid=12345678-9abc-4def-8012-abcdef123456\n"
            b"accounts=accounts\nsnapshots=snapshots\n"
        )

    def bundle(self, name, *, wrong_image=False, data_fixture=None):
        path = self.root / name
        path.mkdir(exist_ok=data_fixture is not None)
        with (path / "system.raw").open("w+b") as image:
            image.write(path.name.encode())
            image.truncate(MIN_DATA_BLOCKS * DATA_BLOCK_SIZE)
            metadata = describe_image(image, MIN_DATA_BLOCKS, bytes(32), generate=True)
            if wrong_image:
                image.seek(0)
                image.write(b"x")
        metadata_bytes = encode_metadata(metadata)
        signed_system = metadata_bytes + self.signer.sign(SYSTEM_DOMAIN + metadata_bytes)
        if data_fixture is None:
            signed_selection = self.selection + self.signer.sign(SELECTION_DOMAIN + self.selection)
            (path / "data-template.raw").write_bytes(b"synthetic template")
        else:
            signed_selection = data_fixture.signed_selection
        initial = b"synthetic init"
        archive = newc([
            ("init", 0o100755, initial),
            (SYSTEM_ENTRY, 0o100644, signed_system),
            ("nagi-data-selection.signed", 0o100644, signed_selection),
        ], {})
        (path / "initramfs.cpio").write_bytes(archive)
        (path / "kernel.bzImage").write_bytes(b"synthetic kernel")
        record = {}
        for name in BUNDLE_FILES:
            with (path / name).open("rb") as artifact:
                record[name] = hashlib.file_digest(artifact, "sha256").hexdigest()
        record["init"] = hashlib.sha256(initial).hexdigest()
        record["source"] = self.source
        (path / "build.json").write_text(json.dumps(record), encoding="utf-8")
        return path, evidence(path, self.source)

    def test_two_signed_candidates_can_share_data_and_have_distinct_digests(self):
        a, pin_a = self.bundle("A")
        b, pin_b = self.bundle("B")
        actual_a = verify_bundle(a, pin_a, self.signer.public, self.selection)
        actual_b = verify_bundle(b, pin_b, self.signer.public, self.selection)
        self.assertNotEqual(actual_a, actual_b)

    def test_rejects_wrong_pin_key_data_and_system_bytes(self):
        bundle, pinned = self.bundle("A")
        _, other = self.bundle("B")
        with self.assertRaisesRegex(ValueError, "fixed System identity"):
            verify_bundle(bundle, other, self.signer.public, self.selection)
        with self.assertRaisesRegex(ValueError, "development trust anchor"):
            verify_bundle(bundle, pinned, bytes(32), self.selection)
        with self.assertRaisesRegex(ValueError, "same Data"):
            verify_bundle(bundle, pinned, self.signer.public, self.selection + b"another selection")
        wrong, pin_wrong = self.bundle("C", wrong_image=True)
        with self.assertRaisesRegex(VerityError, "tree mismatch"):
            verify_bundle(wrong, pin_wrong, self.signer.public, self.selection)


    @unittest.skipUnless(shutil.which("mke2fs") and shutil.which("debugfs"), "ext4 tools are required")
    def test_shared_identity_must_match_the_signed_catalog_and_packaged_bytes(self):
        bundle = self.root / "system"
        bundle.mkdir()
        work = self.root / "work"
        work.mkdir()
        executable = b"test Identity"
        identity = work / IDENTITY_EXECUTABLE
        identity.write_bytes(executable)
        image = bundle / "system.raw"
        with image.open("xb") as stream:
            stream.truncate(8 * 1024 * 1024)
        subprocess.run(["mke2fs", "-q", "-t", "ext4", image], check=True, capture_output=True)
        subprocess.run(
            ["debugfs", "-w", "-R", f"write {IDENTITY_EXECUTABLE} /{IDENTITY_EXECUTABLE}", image],
            cwd=work, check=True, capture_output=True,
        )
        package = b"test signed package bytes"
        (work / "identity.xapp").write_bytes(package)
        package_path = f"package-store/package-{hashlib.sha256(package).hexdigest()}.xapp"
        descriptor = {"executable": {"expected_sha256": hashlib.sha256(executable).hexdigest()}}
        preimage = json.dumps({"descriptor_json": json.dumps(descriptor)}).encode()
        catalog = preimage + self.signer.sign(CATALOG_DOMAIN + preimage)

        def write_archive(signed_catalog, signed_package):
            (bundle / "initramfs.cpio").write_bytes(newc([
                ("init", 0o100755, b"synthetic init"),
                ("catalog.bin", 0o100600, signed_catalog),
                (package_path, 0o100600, signed_package),
            ], {}))

        write_archive(catalog, package)
        self.assertEqual(read_identity_inputs(bundle, work, self.signer.public),
                         BootIdentityFixture(executable, package, catalog))
        write_archive(catalog, b"different signed package")
        with self.assertRaisesRegex(ValueError, "exact Identity package"):
            read_identity_inputs(bundle, work, self.signer.public)
        write_archive(catalog + b"x", package)
        with self.assertRaisesRegex(ValueError, "signature did not verify"):
            read_identity_inputs(bundle, work, self.signer.public)

        descriptor["executable"]["expected_sha256"] = "0" * 64
        preimage = json.dumps({"descriptor_json": json.dumps(descriptor)}).encode()
        write_archive(preimage + self.signer.sign(CATALOG_DOMAIN + preimage), package)
        with self.assertRaisesRegex(ValueError, "executable differs"):
            read_identity_inputs(bundle, work, self.signer.public)

    @unittest.skipUnless(shutil.which("mke2fs") and shutil.which("debugfs"), "ext4 tools are required")
    def test_trial_pair_requires_new_signed_generation_and_identity(self):
        repo = Path(__file__).resolve().parents[2]
        expected_apps = {
            name: BuiltinAppFixture(name.encode("ascii"), "0" * 64) for name, *_ in APPS
        }

        def fixture(executable, package, generation):
            descriptor = {"generation": generation}
            payload = json.dumps({"descriptor_json": json.dumps(descriptor)}).encode()
            return BootIdentityFixture(executable, package, payload + self.signer.sign(CATALOG_DOMAIN + payload))

        for label, generation, elf, package, expected_error in (
            ("valid", 3, b"ELF B", b"package B", None),
            ("older", 1, b"ELF B", b"package B", "generation"),
            ("unexpected", 4, b"ELF B", b"package B", "generation"),
            ("same-elf", 3, b"ELF A", b"package B", "Identity payload"),
            ("same-package", 3, b"ELF B", b"package A", "Identity payload"),
        ):
            with self.subTest(label=label):
                self.signer = Signer()
                self.addCleanup(self.signer.close)
                confirmed = fixture(b"ELF A", b"package A", 2)
                trial = fixture(elf, package, generation)
                fixtures = []

                def build_fixture(_repo, _assets, _work, output, *, shared_signer, data_fixture=None,
                                  shared_apps=None, shared_identity=None, trial_identity_generation=None):
                    self.assertIs(shared_signer, self.signer)
                    self.assertIsNone(shared_identity)
                    self.assertEqual(trial_identity_generation, 3 if fixtures else None)
                    self.assertEqual(data_fixture, fixtures[0] if fixtures else None)
                    self.assertEqual(shared_apps, expected_apps if fixtures else None)
                    output.mkdir()
                    data = prepare_data_fixture(output / "data-template.raw", shared_signer, data_fixture)
                    fixtures.append(data)
                    self.bundle(output, data_fixture=data)
                    return data

                output = self.root / label
                with (patch("build_system_ab_pair.Signer", return_value=self.signer),
                      patch("build_system_ab_pair.build", side_effect=build_fixture),
                      patch("build_system_ab_pair.check_shared_system_packages"),
                      patch("build_system_ab_pair.shared_app_inputs", return_value=expected_apps),
                      patch("build_system_ab_pair.read_identity_inputs", side_effect=[confirmed, trial])):
                    if expected_error is not None:
                        with self.assertRaisesRegex(ValueError, expected_error):
                            build_pair(repo, self.source, repo, self.source, self.root, output,
                                       trial_identity_generation=3)
                        self.assertFalse((output / "data.raw").exists())
                        continue
                    pair = build_pair(repo, self.source, repo, self.source, self.root, output,
                                      trial_identity_generation=3)
                self.assertEqual(pair.data.read_bytes(), fixtures[0].template.read_bytes())
                self.assertEqual(pair.trial_identity.a_generation, 2)
                self.assertEqual(pair.trial_identity.b_generation, 3)
                self.assertEqual(pair.trial_identity.b_sha256["executable"], hashlib.sha256(elf).hexdigest())
                with self.assertRaisesRegex(ValueError, "first-stage"):
                    run_pair(pair, self.root / "must-not-boot")
                self.assertFalse((self.root / "must-not-boot").exists())
                self.check_trial_guest_flow(pair)

    def check_trial_guest_flow(self, pair):
        seen = []

        def simulated_observer(plan, directory, *, commit_ready, projected_trial):
            process = Mock()
            process.poll.return_value = None
            process.wait.return_value = 0
            expected = projected_trial.expected_readback
            seen.append((directory.name, plan.journal_attempt, expected, plan.data))

            def launch(_argv, *, cwd, **_options):
                serial = DESKTOP_READY + "\n"
                if expected and not (omit_retry and directory.name == "healthy-b-retry"):
                    serial += expected + "\n"
                (cwd / "serial.log").write_text(serial, encoding="utf-8")
                return process

            with (
                patch("run_system_ab_guest.subprocess.Popen", side_effect=launch) as starter,
                patch("run_system_ab_guest.qmp_command") as quit_command,
            ):
                health = observe_guest(plan, directory, commit_ready=commit_ready,
                                       projected_trial=projected_trial)
            argv = starter.call_args.args[0]
            endpoint = argv[argv.index("-qmp") + 1]
            socket = starter.call_args.kwargs["cwd"] / endpoint.removeprefix("unix:").split(",", 1)[0]
            self.assertLess(len(os.fsencode(socket)), 104)
            quit_command.assert_called_once_with(socket, "quit", 5)
            process.wait.assert_called_once_with(timeout=20)
            if socket.parent != directory:
                self.assertFalse(socket.parent.exists())
            return health

        pristine = self.root / "trial-pristine.raw"
        shutil.copyfile(pair.data, pristine)
        omit_retry = False
        with patch("run_system_ab_flow.observe_guest", side_effect=simulated_observer):
            result = run_identity_trial_pair(pair, self.root / ("trial-" + "x" * 110))
        self.assertEqual(result["slots"], ["A", "B", "A", "B", "B"])
        self.assertEqual(result["assessment"], "system_switch_rollback_with_trial_identity_readback")
        self.assertEqual(result["identity_catalog_generations"], [2, 3])
        self.assertFalse(result["release_accepted"])
        self.assertEqual(len(set(result["synthetic_witness_sha256"])), 1)
        first, unconfirmed, fallback, retry, confirmed = seen
        self.assertEqual(first[1:3], (None, None))
        self.assertEqual(fallback[1:3], (None, None))
        self.assertNotEqual(unconfirmed[1], retry[1])
        self.assertEqual(retry[1], confirmed[1])
        self.assertEqual(retry[2].replace(" mode=trial ", " mode=confirmed "), confirmed[2])
        self.assertEqual({item[3] for item in seen}, {pair.data.resolve()})
        self.assertEqual(result["boots"][-1]["c3_journal_attempt"], str(retry[1]))

        omit_retry = True
        failed = self.root / "trial-without-readback"
        with patch("run_system_ab_flow.observe_guest", side_effect=simulated_observer):
            with self.assertRaisesRegex(GuestStartupFailure, "exact C3 journal readback"):
                run_identity_trial_pair(replace(pair, data=pristine), failed)
        state = SystemUpdate(failed / "system-store", pristine, pair.public_key, pair.data_selection)
        self.assertEqual(state.state.read().confirmed.slot, "A")
        with state.boot() as fallback:
            self.assertEqual(fallback.bundle.slot, "A")
            self.assertIsNone(fallback.journal_attempt)

        seen.clear()
        omit_retry = False
        journal_data = self.root / "missing-confirmed-journal.raw"
        shutil.copyfile(pair.a / "data-template.raw", journal_data)
        output = self.root / "missing-confirmed-journal"
        select_boot = SystemUpdate._select_boot

        def omit_confirmed_journal(update, state):
            plan = select_boot(update, state)
            if plan.bundle.slot == "B" and plan.attempt is None:
                return replace(plan, journal_attempt=None)
            return plan

        with (
            patch.object(SystemUpdate, "_select_boot", autospec=True,
                         side_effect=omit_confirmed_journal),
            patch("run_system_ab_flow.observe_guest", side_effect=simulated_observer),
        ):
            with self.assertRaisesRegex(ValueError, "did not reopen the promoted Identity"):
                run_identity_trial_pair(replace(pair, data=journal_data), output)
        failure = self.check_final_validation_failure(output, "identity-journal-mismatch")
        self.assertEqual([boot["phase"] for boot in failure["boots"]], [item[0] for item in seen])
        self.assertIn("c3_journal_attempt", failure["boots"][-2])
        self.assertNotIn("c3_journal_attempt", failure["boots"][-1])

    @unittest.skipUnless(shutil.which("mke2fs") and shutil.which("debugfs"), "ext4 tools are required")
    def test_pair_shares_the_signer_and_real_ext4_data_template(self):
        generated = []
        expected_identity = BootIdentityFixture(b"test ELF", b"test package", b"test catalog")
        expected_apps = {
            name: BuiltinAppFixture(name.encode("ascii"), "0" * 64) for name, *_ in APPS
        }

        def build_fixture(_repo, _assets, _work, output, *, shared_signer, data_fixture=None,
                          shared_apps=None, shared_identity=None, trial_identity_generation=None):
            self.assertIsNone(trial_identity_generation)
            self.assertIs(shared_identity, expected_identity if generated else None)
            self.assertEqual(shared_apps, expected_apps if generated else None)
            self.assertIs(shared_signer, self.signer)
            self.assertEqual(data_fixture, generated[0] if generated else None)
            output.mkdir()
            fixture = prepare_data_fixture(output / "data-template.raw", shared_signer, data_fixture)
            generated.append(fixture)
            self.bundle(output, data_fixture=fixture)
            return fixture

        with patch("build_system_ab_pair.Signer", return_value=self.signer), \
                patch("build_system_ab_pair.build", side_effect=build_fixture), \
                patch("build_system_ab_pair.check_shared_system_packages"), \
                patch("build_system_ab_pair.shared_app_inputs", return_value=expected_apps), \
                patch("build_system_ab_pair.read_identity_inputs",
                      return_value=expected_identity):
            repo = Path(__file__).resolve().parents[2]
            pair = build_pair(repo, self.source, repo, self.source, self.root, self.root / "pair")
        self.assertFalse(self.signer.directory.exists())
        self.assertEqual(generated[0].signed_selection, generated[1].signed_selection)
        self.assertEqual(pair.a_identity["artifacts"]["data-template.raw"],
                         pair.b_identity["artifacts"]["data-template.raw"])
        self.assertNotEqual(pair.a_identity["artifacts"]["system.raw"],
                            pair.b_identity["artifacts"]["system.raw"])
        self.assertIn(b"filesystem-uuid=", pair.data_selection)
        with pair.data.open("rb") as data:
            self.assertEqual(hashlib.file_digest(data, "sha256").hexdigest(),
                             pair.a_identity["artifacts"]["data-template.raw"])

        seen = []

        def observe(plan, _directory, *, commit_ready):
            seen.append((plan.bundle.slot, plan.data))
            if commit_ready and plan.attempt is not None:
                return BootHealth(plan.bundle, plan.attempt)
            return None

        run_command = subprocess.run
        media = pair.data.stat()
        fd_commands = []

        def check_ext4_access(argv, *args, **kwargs):
            if argv[0] == "debugfs":
                writing = argv[1] == "-w"
                if writing:
                    self.assertFalse(seen, "host must seed Data before any guest runs")
                inherited = kwargs.get("pass_fds", ())
                self.assertEqual(len(inherited), 1, "witness I/O must inherit the checked Data FD")
                (fd,) = inherited
                self.assertEqual(argv[-1], f"/dev/fd/{fd}")
                self.assertTrue(os.path.samestat(media, os.fstat(fd)))
                fd_commands.append(writing)
            return run_command(argv, *args, **kwargs)

        def observe_seeded_data(plan, directory, *, commit_ready):
            if not seen:
                stored = run_command(
                    ["debugfs", "-R", f"cat {WITNESS_PATH}", plan.data],
                    check=True, capture_output=True,
                )
                self.assertEqual(stored.stdout, WITNESS)
            return observe(plan, directory, commit_ready=commit_ready)

        with patch("run_system_ab_flow.subprocess.run", side_effect=check_ext4_access), \
                patch("run_system_ab_flow.observe_guest", side_effect=observe_seeded_data):
            receipt = run_pair(pair, self.root / "run")
        self.assertEqual(fd_commands, [True] + [False] * 6)
        self.assertEqual(receipt["slots"], [slot for slot, _ in seen])
        self.assertEqual({data for _, data in seen}, {pair.data.resolve()})
        self.assertEqual(len(receipt["synthetic_witness_sha256"]), 4)
        self.assertEqual(len(set(receipt["synthetic_witness_sha256"])), 1)

        self.assertFalse(receipt["release_accepted"])
        self.assertEqual(receipt["assessment"], "system_switch_rollback_and_data_only")
        self.assertEqual(receipt["shared_a_identity_sha256"], {
            "executable": hashlib.sha256(expected_identity.executable).hexdigest(),
            "signed_package": hashlib.sha256(expected_identity.signed_package).hexdigest(),
            "signed_catalog": hashlib.sha256(expected_identity.signed_catalog).hexdigest(),
        })
        initial, unconfirmed, recovered, healthy, stable = receipt["boots"]
        self.assertEqual([boot["phase"] for boot in receipt["boots"]], [
            "initial-a", "unconfirmed-b", "fallback-a", "healthy-b-retry", "confirmed-b",
        ])
        self.assertEqual([boot["trial"] for boot in receipt["boots"]],
                         [False, True, False, True, False])
        self.assertEqual(initial["system_receipt_sha256"], recovered["system_receipt_sha256"])
        self.assertEqual(unconfirmed["system_receipt_sha256"], healthy["system_receipt_sha256"])
        self.assertEqual(healthy["system_receipt_sha256"], stable["system_receipt_sha256"])
        self.assertNotEqual(initial["system_receipt_sha256"], stable["system_receipt_sha256"])
        self.assertNotIn("synthetic_witness_sha256", initial)
        self.assertEqual([boot["synthetic_witness_sha256"] for boot in receipt["boots"][1:]],
                         receipt["synthetic_witness_sha256"])

        self.check_preboot_failures(pair)
        self.check_stage_failures(pair, receipt["boots"])
        self.check_system_transition_failure(pair, receipt["boots"], observe)

        failed_trial_data = self.root / "failed-trial-data.raw"
        shutil.copyfile(pair.a / "data-template.raw", failed_trial_data)
        observed_failure = self.root / "startup-failed.log"
        observed_failure.write_text(
            "nagi-init: devtmpfs mounted before service startup\n"
            "nagi-init: package-store restore/admission unavailable (fixture detail)\n"
            "nagi-init: startup failed\n",
            encoding="utf-8",
        )
        process = Mock()
        process.poll.return_value = 1

        attempted = []

        def fail_first_trial(plan, directory, *, commit_ready):
            attempted.append((plan.bundle.slot, commit_ready))
            if plan.attempt is not None and not commit_ready:
                wait_for_ready(process, observed_failure, timeout=1)
            return observe(plan, directory, commit_ready=commit_ready)

        with patch("run_system_ab_flow.observe_guest", side_effect=fail_first_trial):
            with self.assertRaisesRegex(GuestStartupFailure, "startup failure"):
                run_pair(replace(pair, data=failed_trial_data), self.root / "failed-trial-run")
        self.assertEqual(attempted, [("A", True), ("B", False)])
        self.assertEqual(unconfirmed["outcome"], "readiness-withheld")
        receipt_text = (self.root / "failed-trial-run" / "failure.json").read_text()
        self.assertNotIn("fixture detail", receipt_text)
        self.assertEqual(json.loads(receipt_text), {
            "scope": "development_system_ab",
            "assessment": "system_switch_rollback_and_data_only",
            "shared_a_identity_sha256": pair.identity_sha256,
            "release_accepted": False,
            "sources": receipt["sources"],
            "boots": [receipt["boots"][0]],
            "failure": {
                "phase": "unconfirmed-b",
                "reason": "pid1:package-store-restore",
                "last_pid1_checkpoint": "devtmpfs-mounted",
            },
        })

        post_ready_data = self.root / "post-ready-data.raw"
        shutil.copyfile(pair.a / "data-template.raw", post_ready_data)
        attempted.clear()
        stopped = Mock()
        stopped.poll.return_value = None
        stopped.wait.return_value = 7

        def launch_trial(_argv, *, cwd, **_options):
            (cwd / "serial.log").write_text(
                "nagi-init: boot service package verified generation=fixture detail\n"
                f"{DESKTOP_READY}\n", encoding="utf-8",
            )
            return stopped

        def fail_after_ready(plan, directory, *, commit_ready):
            attempted.append((plan.bundle.slot, commit_ready))
            if plan.attempt is not None:
                with patch("run_system_ab_guest.subprocess.Popen", side_effect=launch_trial):
                    return observe_guest(plan, directory, commit_ready=commit_ready)
            return observe(plan, directory, commit_ready=commit_ready)

        post_ready_run = self.root / "post-ready-run"
        with patch("run_system_ab_flow.observe_guest", side_effect=fail_after_ready):
            with self.assertRaisesRegex(RuntimeError, "QEMU did not exit successfully"):
                run_pair(replace(pair, data=post_ready_data), post_ready_run)
        stopped.wait.assert_called_once_with(timeout=20)
        self.assertEqual(attempted, [("A", True), ("B", False)])
        post_ready_text = (post_ready_run / "failure.json").read_text()
        self.assertNotIn("fixture detail", post_ready_text)
        post_ready_receipt = json.loads(post_ready_text)
        self.assertEqual(post_ready_receipt["boots"], [receipt["boots"][0]])
        self.assertEqual(post_ready_receipt["failure"], {
            "phase": "unconfirmed-b",
            "reason": "exit-after-readiness",
            "last_pid1_checkpoint": "boot-service-verified",
        })

        for label, failure in (("timeout", TimeoutError("readiness deadline")),
                               ("exit", RuntimeError("QEMU exited before readiness"))):
            with self.subTest(label=label):
                halted_data = self.root / f"{label}-data.raw"
                shutil.copyfile(pair.a / "data-template.raw", halted_data)
                attempted.clear()

                def fail_guest(plan, directory, *, commit_ready):
                    attempted.append((plan.bundle.slot, commit_ready))
                    if plan.attempt is not None:
                        raise failure
                    return observe(plan, directory, commit_ready=commit_ready)

                with patch("run_system_ab_flow.observe_guest", side_effect=fail_guest):
                    with self.assertRaises(type(failure)) as caught:
                        run_pair(replace(pair, data=halted_data), self.root / f"{label}-run")
                self.assertIs(caught.exception, failure)
                self.assertIn("System A/B phase: unconfirmed-b", caught.exception.__notes__)
                self.assertEqual(attempted, [("A", True), ("B", False)])

        def fail_confirming_trial(plan, directory, *, commit_ready):
            if plan.attempt is not None and commit_ready:
                wait_for_ready(process, observed_failure, timeout=1)
            return observe(plan, directory, commit_ready=commit_ready)

        retry_data = self.root / "failed-retry-data.raw"
        shutil.copyfile(pair.a / "data-template.raw", retry_data)
        with patch("run_system_ab_flow.observe_guest", side_effect=fail_confirming_trial):
            with self.assertRaisesRegex(RuntimeError, "startup failure"):
                run_pair(replace(pair, data=retry_data), self.root / "failed-retry-run")

        def replace_data(plan, _directory, *, commit_ready):
            if plan.attempt is not None and commit_ready:
                replacement = plan.data.with_suffix(".replacement")
                shutil.copyfile(plan.data, replacement)
                replacement.replace(plan.data)
                return BootHealth(plan.bundle, plan.attempt)
            return None

        pristine = self.root / "pristine-data.raw"
        shutil.copyfile(pair.a / "data-template.raw", pristine)
        with patch("run_system_ab_flow.observe_guest", side_effect=replace_data):
            with self.assertRaisesRegex(ValueError, "Data image was replaced after healthy-b-retry"):
                run_pair(replace(pair, data=pristine), self.root / "replaced-run")

        for phase, completed, confirmed in (("healthy-b-retry", 3, "A"),
                                            ("confirmed-b", 4, "B")):
            with self.subTest(phase=phase):
                data = self.root / f"{phase}.raw"
                output = self.root / f"{phase}-run"
                shutil.copyfile(pair.a / "data-template.raw", data)
                original_inode = data.stat().st_ino
                current_phase = None

                def track_phase(plan, directory, *, commit_ready):
                    nonlocal current_phase
                    current_phase = directory.name
                    return observe(plan, directory, commit_ready=commit_ready)

                def replace_after_read(argv, *args, **kwargs):
                    result = run_command(argv, *args, **kwargs)
                    if current_phase == phase and argv[:3] == [
                        "debugfs", "-R", f"cat {WITNESS_PATH}",
                    ]:
                        replacement = data.with_suffix(".replacement")
                        shutil.copyfile(data, replacement)
                        replacement.replace(data)
                    return result

                with patch("run_system_ab_flow.observe_guest", side_effect=track_phase), \
                        patch("run_system_ab_flow.subprocess.run", side_effect=replace_after_read):
                    with self.assertRaisesRegex(
                        ValueError, f"Data image was replaced after {phase} witness read",
                    ):
                        run_pair(replace(pair, data=data), output)
                self.assertNotEqual(data.stat().st_ino, original_inode)
                failed = json.loads((output / "failure.json").read_text())
                self.assertEqual(failed["boots"], receipt["boots"][:completed])
                self.assertEqual(failed["failure"], {
                    "phase": phase,
                    "reason": "boot-observation-failed",
                    "last_pid1_checkpoint": "none-observed",
                })
                update = SystemUpdate(output / "system-store", data, pair.public_key,
                                      pair.data_selection)
                with update.state.locked() as state:
                    self.assertEqual(state.read().confirmed.slot, confirmed)

    def check_final_validation_failure(self, output, reason):
        failure = json.loads((output / "failure.json").read_text())
        self.assertFalse(failure["release_accepted"])
        self.assertEqual(len(failure["boots"]), 5)
        self.assertEqual(failure["failure"], {
            "phase": "validate-completed-sequence",
            "reason": reason,
            "last_pid1_checkpoint": "none-observed",
        })
        return failure

    def check_system_transition_failure(self, pair, completed_boots, observe):
        select_boot = SystemUpdate._select_boot
        data = self.root / "different-confirmed-system.raw"
        output = self.root / "different-confirmed-system"
        shutil.copyfile(pair.a / "data-template.raw", data)
        wrong_digest = "0" * 64

        def change_confirmed_receipt(update, state):
            plan = select_boot(update, state)
            if plan.bundle.slot == "B" and plan.attempt is None:
                return replace(plan, bundle=replace(plan.bundle, receipt_digest=wrong_digest))
            return plan

        with (
            patch.object(SystemUpdate, "_select_boot", autospec=True,
                         side_effect=change_confirmed_receipt),
            patch("run_system_ab_flow.observe_guest", side_effect=observe),
        ):
            with self.assertRaisesRegex(ValueError, "transitions differ from the fixed staged"):
                run_pair(replace(pair, data=data), output)
        failure = self.check_final_validation_failure(output, "system-transition-mismatch")
        expected = [*completed_boots[:-1], {
            **completed_boots[-1], "system_receipt_sha256": wrong_digest,
        }]
        self.assertEqual(failure["boots"], expected)

    def check_preboot_failures(self, pair):
        initialize = SystemUpdate.initialize
        run_command = subprocess.run
        for phase, reason in (
            ("initialize-a", "system-initialization-failed"),
            ("seed-data-witness", "data-witness-seed-failed"),
        ):
            with self.subTest(preboot=phase):
                data = self.root / f"{phase}.raw"
                output = self.root / phase
                shutil.copyfile(pair.a / "data-template.raw", data)
                error = OSError("internal preboot fixture detail")

                def initialize_or_stop(update, source, identity):
                    if phase == "initialize-a":
                        raise error
                    return initialize(update, source, identity)

                def seed_or_stop(argv, *args, **kwargs):
                    if argv[:2] == ["debugfs", "-w"]:
                        raise error
                    return run_command(argv, *args, **kwargs)

                with (
                    patch.object(SystemUpdate, "initialize", autospec=True,
                                 side_effect=initialize_or_stop),
                    patch("run_system_ab_flow.subprocess.run", side_effect=seed_or_stop),
                    patch("run_system_ab_flow.observe_guest") as observe,
                ):
                    with self.assertRaises(OSError) as caught:
                        run_pair(replace(pair, data=data), output)
                self.assertIs(caught.exception, error)
                observe.assert_not_called()
                failure_text = (output / "failure.json").read_text()
                self.assertNotIn("internal preboot fixture detail", failure_text)
                failure = json.loads(failure_text)
                self.assertFalse(failure["release_accepted"])
                self.assertEqual(failure["boots"], [])
                self.assertEqual(failure["failure"], {
                    "phase": phase,
                    "reason": reason,
                    "last_pid1_checkpoint": "none-observed",
                })

    def check_stage_failures(self, pair, completed_boots):
        stage_update = SystemUpdate.stage_update
        for stage, completed, phase in ((1, 1, "stage-initial-b"), (2, 3, "stage-retry-b")):
            with self.subTest(stage=stage):
                data = self.root / f"{phase}.raw"
                output = self.root / phase
                shutil.copyfile(pair.a / "data-template.raw", data)
                actual_stages = 0
                error = OSError("internal staging fixture detail")

                def stage_or_stop(update, source, identity):
                    nonlocal actual_stages
                    actual_stages += 1
                    if actual_stages == stage:
                        raise error
                    stage_update(update, source, identity)

                with patch.object(SystemUpdate, "stage_update", autospec=True,
                                  side_effect=stage_or_stop), \
                        patch("run_system_ab_flow.observe_guest", return_value=None) as observe:
                    with self.assertRaises(OSError) as caught:
                        run_pair(replace(pair, data=data), output)
                self.assertIs(caught.exception, error)
                self.assertEqual(actual_stages, stage)
                self.assertEqual(observe.call_count, completed)
                failure_text = (output / "failure.json").read_text()
                self.assertNotIn("internal staging fixture detail", failure_text)
                failure = json.loads(failure_text)
                self.assertFalse(failure["release_accepted"])
                self.assertEqual(failure["boots"], completed_boots[:completed])
                self.assertEqual(failure["failure"], {
                    "phase": phase,
                    "reason": "stage-update-failed",
                    "last_pid1_checkpoint": "none-observed",
                })

    @unittest.skipUnless(shutil.which("mke2fs") and shutil.which("debugfs"), "ext4 tools are required")
    def test_same_data_requires_the_exact_same_builtin_package_bytes(self):
        staging = self.root / "package-fixtures"
        staging.mkdir()
        for name, *_ in APPS:
            (staging / name).write_bytes(name.encode("ascii"))
        image_a = self.root / "slot-a"
        image_b = self.root / "slot-b"
        for bundle in (image_a, image_b):
            bundle.mkdir()
            image = bundle / "system.raw"
            image.touch()
            subprocess.run(
                ["mke2fs", "-q", "-t", "ext4", "-b", "4096", "-d", staging, image, "4096"],
                check=True, capture_output=True, timeout=20,
            )
        check_shared_system_packages(image_a, image_b)
        recorded = {
            name: {
                "executable_sha256": "0" * 64,
                "signed_package_sha256": hashlib.sha256(name.encode("ascii")).hexdigest(),
            }
            for name, *_ in APPS
        }
        receipt = image_a / "build.json"
        receipt.write_text(json.dumps({"system_packages": recorded}))
        self.assertEqual(shared_app_inputs(image_a), {
            name: BuiltinAppFixture(name.encode("ascii"), "0" * 64) for name, *_ in APPS
        })
        recorded["files.xapp"]["signed_package_sha256"] = "0" * 64
        receipt.write_text(json.dumps({"system_packages": recorded}))
        with self.assertRaisesRegex(ValueError, r"receipt differs from the signed package: files\.xapp"):
            shared_app_inputs(image_a)
        (staging / "files.xapp").write_bytes(b"changed Files bytes")
        subprocess.run(
            ["debugfs", "-w", "-R", "rm /files.xapp", image_b / "system.raw"],
            check=True, capture_output=True, timeout=20,
        )
        with self.assertRaisesRegex(ValueError, "package set"):
            check_shared_system_packages(image_a, image_b)
        subprocess.run(
            ["debugfs", "-w", "-R", "write files.xapp /files.xapp", image_b / "system.raw"],
            cwd=staging, check=True, capture_output=True, timeout=20,
        )
        with self.assertRaisesRegex(ValueError, r"package differs: files\.xapp"):
            check_shared_system_packages(image_a, image_b)

    def update_store(self):
        store = self.root / "store"
        store.mkdir(mode=0o700)
        data = self.root.resolve() / "data.raw"
        data.write_bytes(b"current Data")
        return SystemUpdate(store, data, self.signer.public, self.selection), data

    def test_stage_trial_and_reopen_confirmed_system_with_the_same_data_file(self):
        a, pin_a = self.bundle("A")
        b, pin_b = self.bundle("B")
        update, data = self.update_store()
        update.initialize(a, pin_a)
        with update.boot() as first:
            self.assertEqual(first.bundle.slot, "A")
            self.assertEqual(first.data, data)
            self.assertIsNone(first.attempt)
        update.stage_update(b, pin_b)
        with update.boot() as trial:
            self.assertEqual(trial.bundle.slot, "B")
            self.assertNotEqual(first.system, trial.system)
            self.assertEqual(trial.data, data)
            self.assertIsNotNone(trial.attempt)
            trial.data.write_bytes(b"changed during trial")
        reopened = SystemUpdate(update.directory, data, self.signer.public, self.selection)
        with reopened.boot() as fallback:
            self.assertEqual(fallback, first)
            self.assertEqual(fallback.data.read_bytes(), b"changed during trial")

    def test_only_current_trial_readiness_is_committed_before_reopening(self):
        a, pin_a = self.bundle("A")
        b, pin_b = self.bundle("B")
        update, data = self.update_store()
        update.initialize(a, pin_a)
        update.stage_update(b, pin_b)
        crashed = update.run_boot(lambda plan: None)
        self.assertEqual(crashed.bundle.slot, "B")
        self.assertEqual(update.run_boot(lambda plan: None).bundle.slot, "A")

        update.stage_update(b, pin_b)
        with self.assertRaisesRegex(ValueError, "active trial boot"):
            update.run_boot(lambda plan: BootHealth(crashed.bundle, crashed.attempt))
        self.assertEqual(update.run_boot(lambda plan: None).bundle.slot, "A")

        update.stage_update(b, pin_b)
        healthy = update.run_boot(lambda plan: BootHealth(plan.bundle, plan.attempt))
        self.assertEqual(healthy.bundle.slot, "B")
        self.assertNotEqual(healthy.attempt, crashed.attempt)
        reopened = SystemUpdate(update.directory, data, self.signer.public, self.selection)
        confirmed = reopened.run_boot(lambda plan: None)
        self.assertEqual(confirmed.bundle, healthy.bundle)
        self.assertIsNone(confirmed.attempt)
        self.assertEqual(healthy.journal_attempt, healthy.attempt)
        self.assertEqual(confirmed.journal_attempt, healthy.attempt)

    def test_invalid_reverse_trial_preserves_confirmed_journal_attempt(self):
        a, pin_a = self.bundle("A")
        b, pin_b = self.bundle("B")
        update, _ = self.update_store()
        update.initialize(a, pin_a)
        update.stage_update(b, pin_b)
        healthy = update.run_boot(lambda plan: BootHealth(plan.bundle, plan.attempt))
        update.stage_update(a, pin_a)
        trial_bundle = update.state.read().trial.bundle
        identity = update._path(trial_bundle.receipt_digest) / "identity.json"
        identity.unlink()
        recovered = update.run_boot(lambda plan: None)
        self.assertEqual(recovered.bundle, healthy.bundle)
        self.assertIsNone(recovered.attempt)
        self.assertEqual(recovered.journal_attempt, healthy.attempt)
        self.assertTrue(recovered.rejected_trial)

    def test_failed_staged_readback_preserves_selection(self):
        a, pin_a = self.bundle("A")
        b, pin_b = self.bundle("B")
        update, _ = self.update_store()
        update.initialize(a, pin_a)
        with patch.object(update, "_verify", side_effect=["b" * 64, ValueError("copy mismatch")]):
            with self.assertRaisesRegex(ValueError, "copy mismatch"):
                update.stage_update(b, pin_b)
        self.assertIsNone(update.state.read().trial)
        self.assertFalse((update.directory / ("system-" + "b" * 64)).exists())
        self.assertEqual(list(update.directory.glob(".stage-*")), [])

    def test_invalid_trial_bundle_is_discarded_before_launch(self):
        a, pin_a = self.bundle("A")
        b, pin_b = self.bundle("B")
        update, _ = self.update_store()
        update.initialize(a, pin_a)
        update.stage_update(b, pin_b)
        trial = update.state.read().trial
        image = update._path(trial.bundle.receipt_digest) / "system.raw"
        image.chmod(0o600)
        with image.open("r+b") as stream:
            stream.write(b"changed")
        with update.boot() as recovered:
            self.assertEqual(recovered.bundle.slot, "A")
            self.assertTrue(recovered.rejected_trial)
        self.assertIsNone(update.state.read().trial)

    def test_invalid_trial_identity_recovers_confirmed_system_on_same_data(self):
        a, pin_a = self.bundle("A")
        b, pin_b = self.bundle("B")
        update, data = self.update_store()
        update.initialize(a, pin_a)
        before_data = data.stat()
        with update.boot() as first:
            pass
        update.stage_update(b, pin_b)
        trial = update.state.read().trial
        identity = update._path(trial.bundle.receipt_digest) / "identity.json"
        identity.chmod(0o600)
        identity.write_text("{}", encoding="utf-8")

        with update.boot() as recovered:
            self.assertEqual(recovered, replace(first, rejected_trial=True))
        reopened = SystemUpdate(update.directory, data, self.signer.public, self.selection)
        with reopened.boot() as confirmed:
            self.assertEqual(confirmed, first)
            self.assertEqual(confirmed.data.read_bytes(), b"current Data")
            current_data = confirmed.data.stat()
            self.assertEqual(
                (current_data.st_dev, current_data.st_ino),
                (before_data.st_dev, before_data.st_ino),
            )
        self.assertIsNone(reopened.state.read().trial)

    def test_trial_identity_io_error_recovers_only_after_confirmed_verifies(self):
        a, pin_a = self.bundle("A")
        b, pin_b = self.bundle("B")
        update, data = self.update_store()
        update.initialize(a, pin_a)
        before_data = data.stat()
        with update.boot() as first:
            pass
        update.stage_update(b, pin_b)
        selected = update.state.read()
        trial_identity = update._path(selected.trial.bundle.receipt_digest) / "identity.json"
        confirmed_identity = first.system / "identity.json"
        unreadable = {trial_identity, confirmed_identity}
        read_text = Path.read_text

        def read_with_fault(path, *args, **kwargs):
            if path in unreadable:
                raise OSError(errno.EIO, "synthetic staged identity read failure", path)
            return read_text(path, *args, **kwargs)

        with patch.object(Path, "read_text", read_with_fault):
            with self.assertRaisesRegex(
                ValueError, "cannot read staged System identity"
            ) as failure:
                with update.boot():
                    self.fail("an unreadable confirmed System was selected")
            self.assertEqual(failure.exception.__cause__.filename, confirmed_identity)
            self.assertEqual(update.state.read(), selected)

            unreadable.remove(confirmed_identity)
            with update.boot() as recovered:
                self.assertEqual(recovered, replace(first, rejected_trial=True))

        reopened = SystemUpdate(update.directory, data, self.signer.public, self.selection)
        self.assertIsNone(reopened.state.read().trial)
        with reopened.boot() as confirmed:
            self.assertEqual(confirmed, first)
            self.assertEqual(confirmed.data.read_bytes(), b"current Data")
            current_data = confirmed.data.stat()
            self.assertEqual(
                (current_data.st_dev, current_data.st_ino),
                (before_data.st_dev, before_data.st_ino),
            )

    def test_reopen_rejects_an_invalid_confirmed_identity(self):
        a, pin_a = self.bundle("A")
        update, _ = self.update_store()
        update.initialize(a, pin_a)
        selected = update.state.read()
        identity = update._path(selected.confirmed.receipt_digest) / "identity.json"
        identity.chmod(0o600)
        identity.write_text('{"source": 3}', encoding="utf-8")

        with self.assertRaisesRegex(ValueError, "invalid System identity"):
            with update.boot():
                self.fail("invalid confirmed identity was selected")
        self.assertEqual(update.state.read(), selected)

    def test_trial_system_read_error_requires_a_verified_confirmed_medium(self):
        a, pin_a = self.bundle("A")
        b, pin_b = self.bundle("B")
        update, data = self.update_store()
        update.initialize(a, pin_a)
        original_data = data.stat()
        with update.boot() as initial:
            pass
        update.stage_update(b, pin_b)
        selected = update.state.read()
        trial_image = update._path(selected.trial.bundle.receipt_digest) / "system.raw"
        confirmed_image = initial.system / "system.raw"
        errors = {trial_image: errno.EACCES}
        open_path = Path.open

        def open_with_fault(path, *args, **kwargs):
            if path in errors:
                raise OSError(errors[path], "synthetic System medium read failure", path)
            return open_path(path, *args, **kwargs)

        with patch.object(Path, "open", open_with_fault):
            with self.assertRaises(PermissionError) as access_denied:
                with update.boot():
                    self.fail("an inaccessible trial System was selected")
            self.assertEqual(access_denied.exception.filename, trial_image)
            self.assertEqual(update.state.read(), selected)

            errors.update({trial_image: errno.EIO, confirmed_image: errno.EIO})
            with self.assertRaisesRegex(ValueError, "cannot verify staged System bundle") as broken:
                with update.boot():
                    self.fail("an unreadable confirmed System was selected")
            self.assertEqual(broken.exception.__cause__.filename, confirmed_image)
            self.assertEqual(update.state.read(), selected)

            del errors[confirmed_image]
            with update.boot() as recovered:
                self.assertEqual(recovered, replace(initial, rejected_trial=True))

        reopened = SystemUpdate(update.directory, data, self.signer.public, self.selection)
        self.assertIsNone(reopened.state.read().trial)
        with reopened.boot() as confirmed:
            self.assertEqual(confirmed, initial)
            reopened_data = confirmed.data.stat()
            self.assertEqual(
                (reopened_data.st_dev, reopened_data.st_ino),
                (original_data.st_dev, original_data.st_ino),
            )
            self.assertEqual(confirmed.data.read_bytes(), b"current Data")

    def test_verifier_workspace_io_error_preserves_the_trial_for_retry(self):
        a, pin_a = self.bundle("A")
        b, pin_b = self.bundle("B")
        update, _ = self.update_store()
        update.initialize(a, pin_a)
        update.stage_update(b, pin_b)
        selected = update.state.read()
        error = OSError(errno.EIO, "synthetic verifier workspace failure")

        with patch("system_ab_bundle.verified_payload", side_effect=error) as verify:
            with self.assertRaises(OSError) as caught:
                with update.boot():
                    self.fail("a System was selected despite an unavailable verifier")
        self.assertIs(caught.exception, error)
        self.assertEqual(verify.call_count, 1)
        self.assertEqual(update.state.read(), selected)

        with update.boot() as trial:
            self.assertEqual(trial.bundle, selected.trial.bundle)
            self.assertIsNotNone(trial.attempt)

    def test_reopen_rejects_a_modified_staged_system(self):
        a, pin_a = self.bundle("A")
        update, _ = self.update_store()
        update.initialize(a, pin_a)
        with update.boot() as confirmed:
            image = confirmed.system / "system.raw"
        image.chmod(0o600)
        with image.open("r+b") as stream:
            stream.write(b"changed")
        with self.assertRaisesRegex(ValueError, "bundle digest mismatch"):
            with update.boot():
                self.fail("modified image was selected")


if __name__ == "__main__":
    unittest.main()
