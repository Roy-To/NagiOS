import hashlib
import json
from contextlib import contextmanager
from pathlib import Path
import tempfile
import unittest
from unittest.mock import Mock, patch

import run_package_bootstrap_interrupt as runner
from main_image_data import DataError


LOGIN_INVENTORY = {
    "org.nagi.login": {
        "generation": 1, "signed_package_sha256": "a" * 64, "executable_sha256": "b" * 64,
    }
}
LOGIN_WITNESS = f"{runner.PACKAGE_LOGIN_WITNESS} 1 {'a' * 64} {'b' * 64}"


class PackageBootstrapInterruptRunnerTests(unittest.TestCase):
    def test_live_login_must_match_one_exact_installed_generation(self):
        runner.require_login_package_witness(["before", LOGIN_WITNESS, "after"], LOGIN_INVENTORY)
        for lines in (
            [], [LOGIN_WITNESS, LOGIN_WITNESS],
            [LOGIN_WITNESS.replace(" 1 ", " 2 ")],
            [LOGIN_WITNESS.replace("a" * 64, "c" * 64)],
            [LOGIN_WITNESS.replace("b" * 64, "c" * 64)],
        ):
            with self.subTest(lines=lines), self.assertRaisesRegex(DataError, "signed inventory"):
                runner.require_login_package_witness(lines, LOGIN_INVENTORY)

    def test_stopped_interrupt_is_observed_before_recovery_and_readback(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            bundle = root / "bundle"
            scratch = root / "scratch"
            bundle.mkdir()
            scratch.mkdir()
            (bundle / "data-template.raw").write_bytes(b"data fixture")
            (bundle / "build.json").write_text(json.dumps({
                "package_bootstrap_interrupt": True, "package_login_witness": True,
            }))
            identity = {
                "source": "1" * 40,
                "artifacts": {"data-template.raw": hashlib.sha256(b"data fixture").hexdigest()},
            }

            events = []
            media = ["system", "data"]
            guests = {boot: Mock() for boot in (1, 2, 3)}
            for boot, guest in guests.items():
                guest.boot_media.return_value = media
                guest.stop.side_effect = lambda boot=boot: events.append(("stop", boot))
                guest.lines.return_value = [runner.PAUSE] if boot == 1 else [LOGIN_WITNESS]
            guests[1].process.kill.side_effect = lambda: events.append(("cut", 1))

            @contextmanager
            def pinned(path):
                self.assertEqual(path, scratch / "data.raw")
                self.assertEqual(path.read_bytes(), b"data fixture")
                yield Mock()

            flow = Mock()
            flow.register_and_unlock.side_effect = lambda guest: events.append(("recover", guest))
            flow.unlock.side_effect = lambda guest, _: events.append(("reopen", guest))

            with patch.object(runner, "evidence", return_value=identity), \
                 patch.object(runner, "pin_notification_data", pinned), \
                 patch.object(runner, "Guest", side_effect=lambda _, __, boot: guests[boot]), \
                 patch.object(runner, "Flow", return_value=flow), \
                 patch.object(runner, "require_unpublished_bootstrap_index",
                              side_effect=lambda _: events.append(("staging", 1))), \
                 patch.object(runner, "read_installed_inventory",
                              side_effect=lambda *a, **kw: events.append(("inventory", kw)) or LOGIN_INVENTORY), \
                 patch.object(runner, "require_inventory_readback") as check:
                result = runner.run(bundle, scratch, identity["source"], root / "key", root / "tool")
            self.assertEqual(events, [
                ("cut", 1), ("stop", 1), ("staging", 1),
                ("recover", guests[2]), ("stop", 2), ("inventory", {"require_bootstrap_recovery": True}),
                ("reopen", guests[3]), ("stop", 3), ("inventory", {"require_bootstrap_recovery": True}),
            ])
            check.assert_called_once_with(
                {"initial_boot": LOGIN_INVENTORY, "same_data_reboot": LOGIN_INVENTORY},
                include_home=False,
            )
            self.assertFalse(result["release_accepted"])
            self.assertTrue(result["same_data_inventory_preserved"])
            self.assertTrue(result["login_used_recovered_package"])

    def test_contradictory_witness_cannot_cut_or_boot_recovery(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "data-template.raw").write_bytes(b"")
            (root / "build.json").write_text(json.dumps({"package_bootstrap_interrupt": True}))

            @contextmanager
            def pinned(_):
                yield Mock()

            identity = {"artifacts": {"data-template.raw": hashlib.sha256(b"").hexdigest()}}
            for lines, error in (
                ([runner.PAUSE, runner.PAUSE], "single unpublished"),
                ([runner.PAUSE, LOGIN_WITNESS], "Login ran before"),
            ):
                with self.subTest(lines=lines):
                    first = Mock()
                    first.lines.return_value = lines
                    with patch.object(runner, "evidence", return_value=identity), \
                         patch.object(runner, "pin_notification_data", pinned), \
                         patch.object(runner, "Guest", return_value=first) as guest, \
                         self.assertRaisesRegex(DataError, error):
                        runner.run(root, root, "1" * 40, root / "key", root / "tool")
                    guest.assert_called_once()
                    first.process.kill.assert_not_called()
                    first.stop.assert_called_once()
