#!/usr/bin/env python3
"""Host tests for check_product_app_elfs.py (no Cargo)."""

import importlib.util
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import build_main_image
import check_product_app_elfs as subject

HOST = "x86_64-unknown-linux-gnu"


class RecipeTests(unittest.TestCase):
    def test_apps_are_the_std_apps_of_the_boot_image(self):
        self.assertEqual([app[3] for app in subject.checked_apps()],
                         ["nagi-notes-linux-product", "nagi-settings", "nagi-calendar-product"])

    def test_terminal_is_checked_without_adding_it_to_the_boot_image(self):
        terminal = ("user/nagi-terminal/Cargo.toml", "nagi-terminal-product", "linux-product-entry")
        self.assertIn(terminal, subject.executable_recipes())
        self.assertFalse(any(app[3] == terminal[1] for app in build_main_image.APPS))

    def test_build_settings_match_the_boot_image(self):
        """A flag changed in only one of the two scripts must fail here."""
        built = {}

        class Stop(Exception):
            pass

        def record(_repo, _manifest, binary, features, env, extra=()):
            if binary == "nagi-init":
                raise Stop
            built[binary] = (features, env)
            return elf

        def rustc(argv, **_kwargs):
            return subprocess.CompletedProcess(argv, 0, stdout="/toolchain\n")

        with tempfile.TemporaryDirectory() as scratch:
            work = Path(scratch)
            elf = work / "elf"
            elf.write_bytes(b"\x01" * 64)
            with mock.patch.object(build_main_image, "cargo_build", record), \
                    mock.patch.object(build_main_image, "run", rustc), \
                    mock.patch.object(build_main_image, "check_rustflags", create=True):
                with self.assertRaises(Stop):
                    build_main_image.build_executables(work, work, work / "public.raw")
            with mock.patch.dict("os.environ", {"RUSTFLAGS": "-C link-self-contained=no"}):
                env = subject.app_environment(subject.os.environ, "/toolchain", HOST, work / "target")
        self.assertNotIn("RUSTFLAGS", env)
        for _, _, _, binary, features in subject.checked_apps():
            with self.subTest(binary=binary):
                self.assertEqual(built[binary][0], features)
                self.assertEqual(env, built[binary][1])


class HostTests(unittest.TestCase):
    def test_host_triple_comes_from_rustc(self):
        self.assertEqual(subject.host_triple(f"rustc 1.90.0-nightly\nbinary: rustc\nhost: {HOST}\n"), HOST)


class StartTests(unittest.TestCase):
    def start(self, code):
        return subject.start_failure([sys.executable, "-I", "-c", code])

    def test_only_an_error_status_is_accepted(self):
        self.assertIsNone(self.start("raise SystemExit(78)"))
        self.assertIn("success", self.start("pass"))
        self.assertIn("signal", self.start("import os; os.kill(os.getpid(), 9)"))

    def test_terminal_must_reach_the_missing_surface_check(self):
        expected = "nagi-terminal: inherited surface fd 3:"
        command = [sys.executable, "-I", "-c"]
        self.assertIsNone(subject.start_failure(
            [*command, f"print({expected!r}); raise SystemExit(1)"], expected
        ))
        self.assertIn("expected startup diagnostic", subject.start_failure(
            [*command, "print('nagi-terminal: could not add the seccomp filter'); raise SystemExit(1)"],
            expected,
        ))

    def test_surface_descriptors_are_closed(self):
        self.assertIsNone(self.start("import os\ntry: os.fstat(3)\nexcept OSError: raise SystemExit(1)"))

    def test_an_app_that_keeps_running_is_a_failure(self):
        with mock.patch.object(subject, "START_TIMEOUT_SECONDS", 0.2):
            self.assertIn("still running", self.start("import time; time.sleep(30)"))


class FailureTests(unittest.TestCase):
    def test_terminal_startup_failure_reaches_the_workflow_exit_code(self):
        executable = Path("/test/nagi-terminal-product")
        recipe = ("user/nagi-terminal/Cargo.toml", executable.name, "linux-product-entry")
        failure = "exited without the expected startup diagnostic"
        with mock.patch.object(subject, "executable_recipes", return_value=[recipe]), \
                mock.patch.object(subject, "cargo_build", return_value=executable), \
                mock.patch.object(subject, "rustc_output", return_value=f"host: {HOST}\n"), \
                mock.patch.object(subject.platform, "system", return_value="Linux"), \
                mock.patch.object(subject.platform, "machine", return_value="x86_64"), \
                mock.patch.object(subject.subprocess, "run", return_value=mock.Mock(returncode=0)), \
                mock.patch.object(subject, "start_failure", return_value=failure) as start:
            self.assertEqual(subject.main([".", "."]), 1)
        start.assert_called_once_with(
            [executable, "--locale", "en-US"], "nagi-terminal: inherited surface fd 3:"
        )

    def test_an_executable_without_an_entry_point_fails_the_check(self):
        repo = Path(subject.__file__).resolve().parents[2]
        spec = importlib.util.spec_from_file_location("checker", repo / subject.CHECKER)
        checker = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(checker)
        with tempfile.TemporaryDirectory() as scratch:
            bad = Path(scratch) / "app"
            text = (checker.PF_R | checker.PF_X, 0x200000, 0x1000, 0x1000)
            bad.write_bytes(checker.synthetic_elf(0, [text]))  # as in issue #1095
            with mock.patch.object(subject, "cargo_build", return_value=bad) as build, \
                    mock.patch.object(subject, "rustc_output", return_value=f"host: {HOST}\n"), \
                    mock.patch.object(subject, "start_failure") as start:
                self.assertEqual(subject.main([str(repo), scratch]), 1)
        self.assertEqual(build.call_count, len(list(subject.executable_recipes())))
        start.assert_not_called()


if __name__ == "__main__":
    unittest.main()
