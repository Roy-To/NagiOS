"""Focused process and QMP supervision regressions for run_qemu_child.py."""

from __future__ import annotations

import importlib.util
import io
import json
import os
import select
import signal
import socket
import subprocess
import sys
import tempfile
import time
import unittest
from contextlib import contextmanager
from pathlib import Path
from unittest.mock import Mock, patch


TOOLS = Path(__file__).parent
RUNNER = TOOLS / "run_qemu_child.py"
SPEC = importlib.util.spec_from_file_location("run_qemu_child", RUNNER)
assert SPEC is not None and SPEC.loader is not None
run_qemu_child = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(run_qemu_child)

# The stand-in runs in a separate session. Even if its supervisor is
# forcibly killed, it must not keep sleeping until the test timeout.
SLEEPING_CHILD = """
import os, time
parent = os.getppid()
deadline = time.monotonic() + 30
while parent > 1 and os.getppid() == parent and time.monotonic() < deadline:
    time.sleep(0.05)
"""
EXITING_CHILD = "raise SystemExit(0)"


class FakeConnection:
    def __init__(self, incoming: list[bytes | BaseException]) -> None:
        self.incoming = list(incoming)
        self.outgoing: list[bytes] = []
        self.timeouts: list[float] = []
        self.closed = False

    def connect(self, _path: str) -> None:
        return None

    def settimeout(self, timeout: float) -> None:
        self.timeouts.append(timeout)

    def recv(self, _size: int) -> bytes:
        if not self.incoming:
            raise AssertionError("unexpected additional QMP read")
        value = self.incoming.pop(0)
        if isinstance(value, BaseException):
            raise value
        return value

    def sendall(self, payload: bytes) -> None:
        self.outgoing.append(payload)

    def close(self) -> None:
        self.closed = True


class RunQemuChildTests(unittest.TestCase):
    def make_command(
        self, directory: Path, child_code: str, timeout: int = 30
    ) -> tuple[list[str], Path, Path]:
        qmp_socket = directory / "qmp.sock"
        qemu_log = directory / "qemu.log"
        qmp_argument = f"unix:{qmp_socket},server=on,wait=off"
        command = [
            sys.executable,
            str(RUNNER),
            "--timeout-seconds",
            str(timeout),
            "--qmp-socket",
            str(qmp_socket),
            "--qemu-log",
            str(qemu_log),
            "--",
            sys.executable,
            "-c",
            child_code,
            "-qmp",
            qmp_argument,
        ]
        return command, qmp_socket, qemu_log

    def result_json(self, output: str) -> dict[str, object]:
        result_lines = [line for line in output.splitlines() if line.startswith("{")]
        self.assertTrue(result_lines, output)
        return json.loads(result_lines[-1])

    def test_normal_foreground_child_start_and_exit(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            command, qmp_socket, qemu_log = self.make_command(directory, EXITING_CHILD)
            completed = subprocess.run(
                command,
                text=True,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                timeout=5,
                check=False,
            )
            self.assertEqual(completed.returncode, 0, completed.stderr + completed.stdout)
            result = self.result_json(completed.stdout)
            self.assertEqual(result["qemu_exit"], 0)
            self.assertFalse(result["timed_out"])
            self.assertFalse(result["cancelled"])
            self.assertTrue(qemu_log.exists())
            self.assertFalse(qmp_socket.exists())

    def test_qmp_greeting_and_command_responses_complete_normally(self) -> None:
        connection = FakeConnection(
            [
                b'{"QMP":{}}\r\n',
                b'{"return":{}}\r\n',
                b'{"return":{}}\r\n',
            ]
        )
        with patch.object(run_qemu_child.socket, "socket", return_value=connection):
            run_qemu_child.qmp_command(Path("fake.sock"), "quit", timeout=1.0)
        self.assertEqual(
            connection.outgoing,
            [b'{"execute":"qmp_capabilities"}\r\n', b'{"execute":"quit"}\r\n'],
        )
        self.assertTrue(connection.closed)

    def test_qmp_command_forwards_structured_arguments(self) -> None:
        connection = FakeConnection(
            [
                b'{"QMP":{}}\r\n',
                b'{"return":{}}\r\n',
                b'{"return":""}\r\n',
            ]
        )
        with patch.object(run_qemu_child.socket, "socket", return_value=connection):
            run_qemu_child.qmp_command(
                Path("fake.sock"),
                "human-monitor-command",
                timeout=1.0,
                arguments={"command-line": "sendkey tab"},
            )
        self.assertEqual(
            json.loads(connection.outgoing[1]),
            {
                "execute": "human-monitor-command",
                "arguments": {"command-line": "sendkey tab"},
            },
        )
        self.assertTrue(connection.closed)

    def test_qmp_sendkey_rejects_unlisted_controls_before_connecting(self) -> None:
        with patch.object(run_qemu_child.socket, "socket") as make_socket:
            with self.assertRaises(ValueError):
                run_qemu_child.qmp_sendkey(Path("fake.sock"), "tab; quit")
        make_socket.assert_not_called()

    def test_silent_qmp_greeting_is_bounded(self) -> None:
        self.assert_silent_qmp_is_bounded([socket.timeout("no greeting")], writes=0)

    def test_silent_qmp_command_response_is_bounded(self) -> None:
        self.assert_silent_qmp_is_bounded(
            [b'{"QMP":{}}\r\n', socket.timeout("no command response")], writes=1
        )

    def test_qmp_events_do_not_restart_the_command_deadline(self) -> None:
        connection = FakeConnection(
            [
                b'{"QMP":{}}\r\n',
                b'{"return":{}}\r\n',
                b'{"event":"CLOCK_TICK"}\r\n',
                b'{"event":"CLOCK_TICK"}\r\n',
                b'{"return":{}}\r\n',
            ]
        )
        monotonic = iter([0.0, 0.2, 0.3, 0.4, 0.6, 0.75, 1.1])
        with patch.object(run_qemu_child.socket, "socket", return_value=connection):
            with patch.object(run_qemu_child.time, "monotonic", side_effect=monotonic):
                with self.assertRaises(TimeoutError):
                    run_qemu_child.qmp_command(Path("fake.sock"), "quit", timeout=1.0)
        self.assertEqual(
            connection.outgoing,
            [b'{"execute":"qmp_capabilities"}\r\n', b'{"execute":"quit"}\r\n'],
        )
        self.assertTrue(connection.closed)

    def assert_silent_qmp_is_bounded(
        self, incoming: list[bytes | BaseException], *, writes: int
    ) -> None:
        connection = FakeConnection(incoming)
        with patch.object(run_qemu_child.socket, "socket", return_value=connection):
            with self.assertRaises(TimeoutError):
                run_qemu_child.qmp_command(Path("fake.sock"), "quit", timeout=0.05)
        self.assertEqual(len(connection.outgoing), writes)
        self.assertTrue(connection.closed)

    @contextmanager
    def supervised_fixture(self, command: list[str]):
        with subprocess.Popen(
            command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            text=True, start_new_session=True,
        ) as runner:
            try:
                yield runner
            finally:
                if runner.poll() is None:
                    # The runner owns a separate child session. Let its signal
                    # handler terminate and reap that child before escalation.
                    runner.terminate()
                    try:
                        runner.communicate(timeout=8)
                    except subprocess.TimeoutExpired:
                        if runner.poll() is None:
                            os.killpg(runner.pid, signal.SIGKILL)
                        runner.communicate(timeout=2)

    def await_startup(
        self, runner: subprocess.Popen, pid_file: Path | None = None, *, timeout: float = 10.0,
    ) -> str:
        assert runner.stdout is not None
        deadline = time.monotonic() + timeout
        line = bytearray()
        while not line.endswith(b"\n"):
            remaining = deadline - time.monotonic()
            if remaining <= 0 or not select.select([runner.stdout], [], [], remaining)[0]:
                raise TimeoutError("startup line deadline expired")
            # Read exactly through LF without a blocking readline on a fragment
            # or buffering bytes belonging to the final JSON result.
            byte = os.read(runner.stdout.fileno(), 1)
            if not byte:
                self.fail("runner exited or closed stdout before startup")
            line.extend(byte)
            self.assertLessEqual(len(line), 80)
        startup = line.decode("ascii")
        self.assertRegex(startup, r"^qemu_child_started pid=[1-9][0-9]*\n$")
        if pid_file is not None:
            while not pid_file.is_file():
                if runner.poll() is not None:
                    self.fail(f"runner exited before PID publication (exit {runner.returncode})")
                if time.monotonic() >= deadline:
                    raise TimeoutError("startup PID deadline expired")
                time.sleep(0.01)
            self.assertEqual(pid_file.read_text(), startup.strip().split("=")[1])
        return startup

    def test_sigint_and_sigterm_cancellation_are_nonzero_and_recorded(self) -> None:
        for cancel_signal in (signal.SIGINT, signal.SIGTERM):
            with self.subTest(signal=cancel_signal.name):
                self.assert_cancel_is_nonzero_and_reaped(cancel_signal)

    def assert_cancel_is_nonzero_and_reaped(self, cancel_signal: int) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            command, qmp_socket, _ = self.make_command(directory, SLEEPING_CHILD)
            with self.supervised_fixture(command) as runner:
                self.await_startup(runner)
                runner.send_signal(cancel_signal)
                stdout, stderr = runner.communicate(timeout=6)
            self.assertEqual(runner.returncode, 128 + cancel_signal, stderr + stdout)
            result = self.result_json(stdout)
            self.assertTrue(result["cancelled"])
            self.assertEqual(result["cancel_signal"], cancel_signal)
            self.assertNotEqual(runner.returncode, 0)
            self.assertFalse(qmp_socket.exists())

    def test_timeout_reaps_foreground_child_when_qmp_is_unavailable(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            command, qmp_socket, _ = self.make_command(directory, SLEEPING_CHILD, timeout=1)
            with self.supervised_fixture(command) as runner:
                stdout, stderr = runner.communicate(timeout=8)
            self.assertEqual(runner.returncode, 124, stderr + stdout)
            self.assertTrue(self.result_json(stdout)["timed_out"])
            self.assertFalse(qmp_socket.exists())

    def test_daemonize_is_rejected_before_launch(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            qmp_socket = directory / "qmp.sock"
            qemu_log = directory / "qemu.log"
            qmp_argument = f"unix:{qmp_socket},server=on,wait=off"
            command = [
                sys.executable,
                str(RUNNER),
                "--timeout-seconds",
                "1",
                "--qmp-socket",
                str(qmp_socket),
                "--qemu-log",
                str(qemu_log),
                "--",
                "qemu-system-x86_64",
                "-qmp",
                qmp_argument,
                "-daemonize",
            ]
            completed = subprocess.run(
                command,
                text=True,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                timeout=4,
                check=False,
            )
            self.assertEqual(completed.returncode, 2)
            self.assertIn("-daemonize is incompatible", completed.stderr)
            self.assertFalse(qemu_log.exists())
            self.assertFalse(qmp_socket.exists())

    def assert_pid_reaped(self, pid_file: Path) -> None:
        pid = int(pid_file.read_text(encoding="utf-8"))
        with self.assertRaises(ProcessLookupError):
            os.kill(pid, 0)

    def make_operator_stop_command(
        self, directory: Path, timeout: int = 30
    ) -> tuple[list[str], Path]:
        serial_log = directory / "serial.log"
        qemu_log = directory / "qemu.log"
        pid_file = directory / "child.pid"
        child_code = (
            "import os,sys,time; from pathlib import Path; "
            "pid = Path(sys.argv[1]); tmp = pid.with_suffix('.tmp'); "
            "tmp.write_text(str(os.getpid())); tmp.replace(pid)\n" + SLEEPING_CHILD
        )
        command = [
            sys.executable,
            str(RUNNER),
            "--shutdown-mode",
            "operator-stop",
            "--timeout-seconds",
            str(timeout),
            "--serial-log",
            str(serial_log),
            "--qemu-log",
            str(qemu_log),
            "--",
            sys.executable,
            "-c",
            child_code,
            str(pid_file),
            "-serial",
            f"file:{serial_log}",
            "-monitor",
            "none",
        ]
        return command, pid_file

    def test_partial_startup_line_times_out_and_reaps_runner(self) -> None:
        command = [sys.executable, "-c", "import time; print('partial', end='', flush=True); time.sleep(30)"]
        with self.assertRaisesRegex(TimeoutError, "startup"):
            with self.supervised_fixture(command) as runner:
                self.await_startup(runner, timeout=0.25)
        self.assertIsNotNone(runner.poll())

    def test_early_runner_exit_rejects_missing_pid_without_waiting_for_timeout(self) -> None:
        command = [sys.executable, "-c", "print('qemu_child_started pid=1'); raise SystemExit(2)"]
        with tempfile.TemporaryDirectory() as tmp, self.supervised_fixture(command) as runner:
            with self.assertRaisesRegex(AssertionError, "exited"):
                self.await_startup(runner, Path(tmp) / "child.pid")

    def test_outer_timeout_allows_supervisor_to_reap_stand_in(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            command, pid_file = self.make_operator_stop_command(Path(tmp))
            with self.assertRaises(subprocess.TimeoutExpired):
                with self.supervised_fixture(command) as runner:
                    self.await_startup(runner, pid_file)
                    runner.communicate(timeout=0.05)
            self.assertEqual(runner.returncode, 128 + signal.SIGTERM)
            self.assert_pid_reaped(pid_file)

    def test_cleanup_keeps_signal_handlers_until_child_is_reaped(self):
        for sig in (signal.SIGINT, signal.SIGTERM):
            with self.subTest(signal=sig), tempfile.TemporaryDirectory() as tmp:
                command, _ = self.make_operator_stop_command(Path(tmp))
                previous = signal.getsignal(sig)
                with (patch.object(sys, "argv", command[1:]), patch.object(sys, "stdout", io.StringIO()),
                      patch.object(subprocess, "Popen") as spawn,
                      patch.object(run_qemu_child.selectors, "DefaultSelector") as selector):
                    child = spawn.return_value
                    child.poll.side_effect = [None, None, None, 0]
                    selector.return_value.select.side_effect = RuntimeError("fixture exit")
                    installed = []
                    child.terminate.side_effect = lambda: installed.append(signal.getsignal(sig))
                    with self.assertRaisesRegex(RuntimeError, "fixture exit"):
                        run_qemu_child.main()
                    child.wait.assert_called_once()
                    self.assertEqual(len(installed), 1)
                    self.assertIsNot(installed[0], previous)
                    self.assertIs(signal.getsignal(sig), previous)

    def test_natural_exit_during_complete_read_is_not_operator_stop(self):
        with tempfile.TemporaryDirectory() as tmp:
            command, _ = self.make_operator_stop_command(Path(tmp))
            with (patch.object(sys, "argv", command[1:]), patch.object(sys, "stdout", io.StringIO()) as out,
                  patch.object(subprocess, "Popen") as spawn,
                  patch.object(run_qemu_child.selectors, "DefaultSelector") as selector):
                child = spawn.return_value
                child.pid = 123
                child.poll.side_effect = [None, 0, 0, 0]
                child.wait.return_value = 0
                key = Mock()
                key.fileobj.readline.return_value = "COMPLETE"
                selector.return_value.select.return_value = [(key, 1)]
                self.assertEqual(run_qemu_child.main(), 1)
                result = self.result_json(out.getvalue())
                self.assertFalse(result["operator_stopped"])
                self.assertIsNone(result["stop_reason"])
                child.terminate.assert_not_called()

    def test_operator_complete_stops_and_reaps_only_the_owned_child_without_qmp(self) -> None:
        self.check_operator_completion("raise SystemExit(0)", 0)

    def test_operator_complete_rejects_abnormal_exit_after_reaping(self) -> None:
        for action, expected in (
            ("raise SystemExit(1)", 1),
            ("return", -signal.SIGKILL),  # Ignore TERM until the supervisor escalates.
            (None, -signal.SIGTERM),
        ):
            with self.subTest(expected=expected):
                self.check_operator_completion(action, expected)

    def check_operator_completion(self, action: str | None, expected: int) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            command, pid_file = self.make_operator_stop_command(directory)
            if action is not None:
                # Install the handler before publishing the PID to the test.
                index = command.index("-c") + 1
                command[index] = (
                    f"import signal\ndef stop(*_): {action}\n"
                    "signal.signal(signal.SIGTERM, stop)\n" + command[index]
                )
            before_ns = time.monotonic_ns()
            with self.supervised_fixture(command) as runner:
                startup = self.await_startup(runner, pid_file)
                remaining, error = runner.communicate(input="COMPLETE\n", timeout=12)

            result = self.result_json(startup + remaining)
            self.assertEqual(result["qemu_spawn_pid"], int(pid_file.read_text()))
            self.assertLessEqual(before_ns, result["qemu_spawn_monotonic_ns"])
            self.assertLessEqual(result["qemu_spawn_monotonic_ns"], time.monotonic_ns())
            self.assertTrue(result["operator_stopped"])
            self.assertEqual(result["stop_reason"], "operator_complete")
            self.assertFalse(result["timed_out"])
            self.assertFalse(result["cancelled"])
            self.assertEqual(result["qemu_exit"], expected)
            self.assertTrue((directory / "qemu.log").is_file())
            self.assert_pid_reaped(pid_file)
            if expected == 0:
                self.assertEqual(runner.returncode, 0, error + startup + remaining)
            else:
                self.assertNotEqual(runner.returncode, 0, error + startup + remaining)

    def test_operator_stop_timeout_is_nonzero_and_reaps_the_owned_child(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            command, pid_file = self.make_operator_stop_command(directory, timeout=1)
            with self.supervised_fixture(command) as runner:
                stdout, stderr = runner.communicate(timeout=8)
            self.assertEqual(runner.returncode, 124, stderr + stdout)
            result = self.result_json(stdout)
            self.assertTrue(result["timed_out"])
            self.assertFalse(result["operator_stopped"])
            self.assertFalse(result["cancelled"])
            self.assert_pid_reaped(pid_file)

    def test_operator_stop_argv_requires_no_qmp_and_file_serial(self) -> None:
        qemu_argv = ["qemu", "-serial", "file:serial.log", "-monitor", "none"]
        run_qemu_child.validate_qemu_argv(qemu_argv, None, "file:serial.log")
        with self.assertRaisesRegex(ValueError, "must not configure QMP"):
            run_qemu_child.validate_qemu_argv(
                qemu_argv + ["-qmp", "unix:socket"], None, "file:serial.log"
            )
        with self.assertRaisesRegex(ValueError, "file serial log"):
            run_qemu_child.validate_qemu_argv(
                ["qemu", "-serial", "stdio", "-monitor", "none"],
                None,
                "file:serial.log",
            )

    def test_shutdown_mode_requires_only_its_own_control_arguments(self) -> None:
        for argv in (
            [str(RUNNER), "--qemu-log", "qemu.log"],
            [
                str(RUNNER),
                "--shutdown-mode",
                "qmp",
                "--qmp-socket",
                "qmp.sock",
                "--serial-log",
                "serial.log",
                "--qemu-log",
                "qemu.log",
            ],
            [
                str(RUNNER),
                "--shutdown-mode",
                "operator-stop",
                "--qemu-log",
                "qemu.log",
            ],
        ):
            with self.subTest(argv=argv):
                with patch.object(run_qemu_child.sys, "argv", argv):
                    with patch("sys.stderr", new_callable=io.StringIO):
                        with self.assertRaises(SystemExit) as failure:
                            run_qemu_child.main()
                self.assertEqual(failure.exception.code, 2)


if __name__ == "__main__":
    unittest.main()
