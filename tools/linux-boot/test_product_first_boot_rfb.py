from __future__ import annotations

import hashlib
import json
import os
import signal
import socket
import struct
import tempfile
import threading
import time
import unittest
import zlib
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

import product_first_boot_rfb as runner


def recv_exact(connection: socket.socket, size: int) -> bytes:
    data = bytearray()
    while len(data) < size:
        part = connection.recv(size - len(data))
        if not part:
            raise AssertionError("client disconnected early")
        data.extend(part)
    return bytes(data)


def desktop_digest(rgb: bytes) -> str:
    return hashlib.sha256(runner.png_bytes(runner.CapturedFrame(len(rgb) // 3, 1, rgb))).hexdigest()


def authenticated_evidence(rgb: bytes = bytes(3)) -> runner.EvidenceTracker:
    evidence = runner.EvidenceTracker()
    evidence.record_capture("boot_screen")
    evidence.text_entered("username")
    evidence.text_entered("password")
    evidence.submit("login")
    evidence.record_capture("login")
    desktop_png_sha = desktop_digest(rgb)
    evidence.record_capture("desktop", image_sha256=desktop_png_sha)
    evidence.confirm_measurement_screen(desktop_png_sha)
    return evidence


def quiet_no_input_control(
    frame: runner.CapturedFrame,
    target_region: tuple[int, int, int, int],
) -> runner.NoInputControlObservation:
    frame_sha = hashlib.sha256(frame.rgb).hexdigest()
    region_sha = runner._region_sha256(frame, target_region)
    return runner.NoInputControlObservation(
        "quiet",
        100,
        300_000_100,
        300_000_000,
        300_000_000,
        100_000_000,
        (frame_sha, frame_sha, frame_sha, frame_sha),
        (region_sha, region_sha, region_sha, region_sha),
        (100, 100_000_100, 200_000_100, 300_000_100),
        (0, 0, 0),
        (0, 0, 0),
        0,
    )


class FragmentedSocket:
    """Force short reads while leaving the test's socketpair transport intact."""

    def __init__(self, connection: socket.socket, max_chunk: int):
        self.connection = connection
        self.max_chunk = max_chunk
        self.sent: list[bytes] = []

    def recv(self, size: int) -> bytes:
        return self.connection.recv(min(size, self.max_chunk))

    def sendall(self, payload: bytes) -> None:
        self.sent.append(payload)
        self.connection.sendall(payload)

    def settimeout(self, timeout: float | None) -> None:
        self.connection.settimeout(timeout)

    def close(self) -> None:
        self.connection.close()


class CandidateBindingTests(unittest.TestCase):
    def test_unbound_template_refuses_preflight_and_start_before_io(self) -> None:
        with tempfile.TemporaryDirectory() as temporary, patch.object(
            runner.subprocess, "Popen"
        ) as spawn:
            output = Path(temporary) / "unused"
            with self.assertRaisesRegex(runner.RunnerError, "unbound"):
                runner.prepare(output)
            with patch.object(runner, "CANDIDATE_SOURCE", "a" * 40):
                with self.assertRaisesRegex(runner.RunnerError, "unbound"):
                    runner.run_interactive(SimpleNamespace())
            self.assertFalse(output.exists())
            spawn.assert_not_called()


class RfbPeerTests(unittest.TestCase):
    def setUp(self):
        self.conn = Mock()
        self.conn.getsockname.return_value = ("127.0.0.1", 50001)
        self.conn.getpeername.return_value = ("127.0.0.1", runner.RFB_PORT)
        self.conn.fileno.return_value = 8
        self.pid = os.getpid() + 1
        self.session = runner.RfbSession(self.conn, 1, 1)
        self.client = f"p{os.getpid()}\nf8\nn127.0.0.1:50001->127.0.0.1:{runner.RFB_PORT}\n"
        self.server = f"p{self.pid}\nf9\nn127.0.0.1:{runner.RFB_PORT}->127.0.0.1:50001\n"

    def test_exact_pair_both_orders_and_bounded_deadline(self):
        with patch.object(runner.subprocess, "run") as inspect, patch.object(runner.time, "monotonic", return_value=5):
            for output in (self.server + self.client, self.client + self.server):
                inspect.return_value = runner.subprocess.CompletedProcess([], 0, output, "")
                self.session.bind_owner(self.pid, 6)
                self.assertIn("-sTCP:ESTABLISHED", inspect.call_args.args[0])
                self.assertIn(f"-iTCP:{runner.RFB_PORT}", inspect.call_args.args[0])
                self.assertNotIn("-p", inspect.call_args.args[0])
                self.assertEqual(inspect.call_args.kwargs["timeout"], 1)
            with self.assertRaises(runner.RfbPeerError):
                self.session.check_peer(4)
            self.assertEqual(inspect.call_count, 2)

    def test_extra_or_unverified_peer_blocks_sends(self):
        pair = self.client + self.server
        other = pair.replace("50001", "50002")
        for output in ("", self.client, self.server, pair + other, other,
                       pair.replace("f8\n", "f7\n"), pair.replace(f"p{self.pid}\n", "p0\n"),
                       pair.replace("f9\n", "f\n"), pair + "unexpected\n"):
            with self.subTest(output=output), patch.object(runner.subprocess, "run") as inspect:
                inspect.return_value = runner.subprocess.CompletedProcess([], 0, output, "")
                with self.assertRaises(runner.RfbPeerError):
                    self.session.bind_owner(self.pid, time.monotonic()+2)
        for error in (OSError(), runner.subprocess.TimeoutExpired("lsof", 2)):
            with patch.object(runner.subprocess, "run", side_effect=error):
                with self.assertRaises(runner.RfbPeerError):
                    self.session.tap(ord("a"))
        self.conn.sendall.assert_not_called()

    def test_recheck_ordinary_press_release_and_full_frame_retry(self):
        order = []
        self.conn.sendall.side_effect = lambda data: order.append(data[0])
        with patch.object(runner, "_require_sole_rfb_peer", side_effect=lambda *args: order.append("check")):
            self.session.bind_owner(self.pid, time.monotonic()+5)
            self.session.tap(ord("a"), 0)
            # An empty complete update permits a second full request.
            self.conn.recv.side_effect = [bytes(1), bytes(1), bytes(2), b""]
            with self.assertRaisesRegex(runner.RfbError, "disconnected"):
                self.session.capture_full()
        self.assertEqual(order, ["check", "check", 4, "check", 4, "check", 3, "check", 3])

    def test_incremental_stops_at_first_failed_check(self):
        for sent in range(3):
            with self.subTest(sent=sent), patch.object(runner, "_require_sole_rfb_peer",
                    side_effect=[None] * (sent+1) + [runner.RfbPeerError("stop")]):
                self.conn.reset_mock()
                self.session.bind_owner(self.pid, time.monotonic()+5)
                with self.assertRaises(runner.RfbPeerError):
                    self.session.measure_key_to_incremental_update(
                        runner.KEYSYMS["down"], baseline_frame=runner.CapturedFrame(1, 1, bytes(3)),
                        target_region=(0, 0, 1, 1), timeout_seconds=2)
                self.assertEqual(self.conn.sendall.call_count, sent)
                self.conn.recv.assert_not_called()

    def test_control_peer_error_is_never_classified_as_quiet(self):
        with patch.object(runner, "_require_sole_rfb_peer", side_effect=[None, runner.RfbPeerError("stop")]):
            self.session.bind_owner(self.pid, time.monotonic()+5)
            with self.assertRaises(runner.RfbPeerError):
                self.session.capture_no_input_control(
                    runner.CapturedFrame(1, 1, bytes(3)), (0, 0, 1, 1))
        self.conn.sendall.assert_not_called()


class RfbProtocolTests(unittest.TestCase):
    def test_l11_7_contract_records_dec116_targets_and_repetitions(self) -> None:
        contract = runner.L11_7_MEASUREMENT_CONTRACT
        self.assertEqual(contract["schema"], "nagi-l11-7-rfb-measurement/v4")
        self.assertEqual(
            contract["dec116_targets"],
            {
                "power_on_to_login_seconds": 20,
                "login_to_usable_desktop_seconds": 5,
                "key_to_display_milliseconds": 50,
                "native_app_launch_seconds": 1,
            },
        )
        self.assertEqual(contract["repetitions"], {"cold_boot": 5, "same_data_reboot": 5})
        self.assertIn("key-press KeyEvent", contract["key_to_display"]["start"])
        self.assertIn("all bytes", contract["key_to_display"]["end"])
        self.assertIn("reference only", contract["key_to_display"]["dec116_50ms_target"])
        self.assertIn("operator command label", contract["phase_source"])
        self.assertIn("operator confirms", contract["key_to_display"]["valid_sample"])
        self.assertIn("absolute", contract["key_to_display"]["deadline"])
        self.assertIn("three complete forced full-frame refreshes", contract["key_to_display"]["baseline"])
        self.assertIn("incremental=0", contract["key_to_display"]["pre_key_control"]["method"])
        self.assertIn("never reissued", contract["key_to_display"]["pre_key_control"]["partial_or_timeout"])

    def test_calendar_commit_synthetic_frames_distinguish_detail_desktop_and_unchanged(self) -> None:
        screens = {
            "calendar_form": runner.CapturedFrame(
                2, 2, bytes((20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120, 130))
            ),
            "calendar_detail_success": runner.CapturedFrame(
                2, 2, bytes((140, 10, 20, 30, 150, 40, 50, 60, 160, 70, 80, 170))
            ),
            "desktop_return": runner.CapturedFrame(
                2, 2, bytes((180, 190, 10, 20, 30, 200, 210, 40, 50, 220, 230, 60))
            ),
        }
        expected_hashes = {
            hashlib.sha256(frame.rgb).hexdigest(): state for state, frame in screens.items()
        }
        full_request = struct.pack(">BBHHHH", 3, 0, 0, 0, 2, 2)

        def update(frame: runner.CapturedFrame) -> bytes:
            raw_pixels = b"".join(
                bytes((frame.rgb[offset + 2], frame.rgb[offset + 1], frame.rgb[offset], 0))
                for offset in range(0, len(frame.rgb), 3)
            )
            rectangle = struct.pack(">HHHHi", 0, 0, frame.width, frame.height, runner.RFB_ENCODING_RAW)
            return b"\x00\x00\x00\x01" + rectangle + raw_pixels

        def observe_after_enter(
            post_state: str,
        ) -> tuple[runner.CapturedFrame, runner.CapturedFrame, list[bytes]]:
            client, server = socket.socketpair()
            errors: list[BaseException] = []
            key_down = struct.pack(">BBHI", 4, 1, 0, runner.KEYSYMS["enter"])
            key_up = struct.pack(">BBHI", 4, 0, 0, runner.KEYSYMS["enter"])

            def serve() -> None:
                try:
                    server.settimeout(2)
                    self.assertEqual(recv_exact(server, 10), full_request)
                    server.sendall(update(screens["calendar_form"]))
                    self.assertEqual(recv_exact(server, 8), key_down)
                    self.assertEqual(recv_exact(server, 8), key_up)
                    self.assertEqual(recv_exact(server, 10), full_request)
                    server.sendall(update(screens[post_state]))
                except BaseException as error:
                    errors.append(error)
                finally:
                    server.close()

            thread = threading.Thread(target=serve, daemon=True)
            thread.start()
            session = runner.RfbSession(FragmentedSocket(client, 3), 2, 2)
            try:
                before = session.capture_full(timeout=2)
                session.key(runner.KEYSYMS["enter"])
                after = session.capture_full(timeout=2)
                sent = list(session.connection.sent)
            finally:
                session.close()
            thread.join(timeout=3)
            self.assertFalse(thread.is_alive())
            self.assertEqual(errors, [])
            self.assertEqual(sent, [full_request, key_down, key_up, full_request])
            return before, after, sent

        outcomes = (
            ("calendar_detail_success", "calendar_detail_success"),
            ("desktop_return", "desktop_return"),
            ("calendar_form", "unchanged_calendar_form"),
        )
        records: list[dict[str, str]] = []
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            captures = root / "captures"
            captures.mkdir()
            for index, (post_state, expected_outcome) in enumerate(outcomes, start=1):
                before, after, _ = observe_after_enter(post_state)
                before_sha = hashlib.sha256(before.rgb).hexdigest()
                after_sha = hashlib.sha256(after.rgb).hexdigest()
                outcome = (
                    "unchanged_calendar_form"
                    if after_sha == before_sha
                    else expected_hashes.get(after_sha, "unrecognized_full_frame")
                )
                before_record = runner._capture_evidence_record(
                    captures, "calendar", before, index=index * 2 - 1,
                    host_monotonic_seconds=float(index),
                )
                after_record = runner._capture_evidence_record(
                    captures, "calendar_readback", after, index=index * 2,
                    host_monotonic_seconds=float(index) + 0.1,
                )
                self.assertTrue(before_record["image_saved"])
                self.assertTrue(after_record["image_saved"])
                self.assertTrue(before_record["complete_full_frame"])
                self.assertTrue(after_record["complete_full_frame"])
                self.assertEqual(
                    before_record["sha256"],
                    hashlib.sha256(Path(before_record["path"]).read_bytes()).hexdigest(),
                )
                self.assertEqual(
                    after_record["sha256"],
                    hashlib.sha256(Path(after_record["path"]).read_bytes()).hexdigest(),
                )
                records.append(
                    {
                        "expected_outcome": expected_outcome,
                        "observed_outcome": outcome,
                        "pre_frame_rgb_sha256": before_sha,
                        "post_frame_rgb_sha256": after_sha,
                    }
                )

            receipt = root / "synthetic-calendar-observations.json"
            receipt.write_text(json.dumps(records, sort_keys=True) + "\n", encoding="utf-8")
            saved_records = json.loads(receipt.read_text(encoding="utf-8"))
            self.assertEqual(
                [record["observed_outcome"] for record in saved_records],
                [expected_outcome for _, expected_outcome in outcomes],
            )
            self.assertEqual(len(list(captures.glob("*.png"))), 6)

    def test_run12_notes_readback_keeps_a_complete_visual_frame(self) -> None:
        evidence = runner.EvidenceTracker()
        evidence.record_capture("boot_screen")
        evidence.text_entered("username")
        evidence.text_entered("password")
        evidence.submit("registration")
        evidence.record_capture("registration")
        evidence.record_capture("unlock")
        evidence.text_entered("password")
        evidence.submit("unlock")
        evidence.record_capture("login")
        evidence.record_capture("desktop")
        evidence.begin_run12()
        evidence.record_capture("notes")
        evidence.record_capture("calendar")
        evidence.record_capture("logout")
        evidence.record_capture("relogin_unlock")
        evidence.text_entered("password")
        evidence.submit("relogin")
        evidence.record_capture("relogin")
        evidence.record_capture("desktop_relogin")
        self.assertTrue(evidence.can_capture("notes_readback"))

        body_pattern = bytes((20, 40, 60, 80, 100, 120, 140, 160, 180, 200, 220, 240))
        frame = runner.CapturedFrame(2, 2, body_pattern)
        evidence.record_capture("notes_readback")

        with tempfile.TemporaryDirectory() as temporary:
            captures = Path(temporary) / "captures"
            captures.mkdir()
            record = runner._capture_evidence_record(
                captures,
                "notes_readback",
                frame,
                index=1,
                host_monotonic_seconds=12.5,
            )
            image_path = Path(record["path"])
            self.assertEqual(record["label"], "notes_readback")
            self.assertTrue(record["image_saved"])
            self.assertTrue(record["complete_full_frame"])
            self.assertEqual((record["width"], record["height"]), (2, 2))
            self.assertEqual(record["sha256"], hashlib.sha256(image_path.read_bytes()).hexdigest())
            encoded = image_path.read_bytes()
            self.assertTrue(encoded.startswith(b"\x89PNG\r\n\x1a\n"))
            offset = 8
            compressed: list[bytes] = []
            while offset < len(encoded):
                size = struct.unpack_from(">I", encoded, offset)[0]
                kind = encoded[offset + 4 : offset + 8]
                if kind == b"IDAT":
                    compressed.append(encoded[offset + 8 : offset + 8 + size])
                offset += 12 + size
            expected_rows = b"".join(
                b"\x00" + body_pattern[row * 6 : (row + 1) * 6] for row in range(2)
            )
            self.assertEqual(zlib.decompress(b"".join(compressed)), expected_rows)
            self.assertEqual(image_path.name, "01-notes_readback.png")

    def test_input_latency_waits_for_complete_fragmented_incremental_update(self) -> None:
        client, server = socket.socketpair()
        errors: list[BaseException] = []
        key_down = struct.pack(">BBHI", 4, 1, 0, runner.KEYSYMS["tab"])
        key_up = struct.pack(">BBHI", 4, 0, 0, runner.KEYSYMS["tab"])
        request = struct.pack(">BBHHHH", 3, 1, 0, 0, 2, 1)

        def serve() -> None:
            try:
                server.settimeout(2)
                self.assertEqual(recv_exact(server, 8), key_down)
                self.assertEqual(recv_exact(server, 8), key_up)
                self.assertEqual(recv_exact(server, 10), request)
                rectangles = (
                    struct.pack(">HHHHi", 0, 0, 1, 1, 0) + bytes((1, 2, 3, 0)),
                    struct.pack(">HHHHi", 1, 0, 1, 1, 0) + bytes((4, 5, 6, 0)),
                )
                response = b"\x00\x00\x00\x02" + b"".join(rectangles)
                for offset in range(0, len(response), 3):
                    server.sendall(response[offset : offset + 3])
            except BaseException as error:
                errors.append(error)
            finally:
                server.close()

        thread = threading.Thread(target=serve, daemon=True)
        thread.start()
        session = runner.RfbSession(FragmentedSocket(client, 2), 2, 1)
        clock_calls = 0
        try:
            def clock() -> int:
                nonlocal clock_calls
                clock_calls += 1
                if clock_calls == 1:
                    self.assertEqual(session.connection.sent, [])
                    return 100
                if clock_calls == 2:
                    self.assertEqual(session.connection.sent, [key_down])
                    return 125
                self.assertEqual(session.connection.sent, [key_down, key_up, request])
                return 275

            with patch.object(runner.time, "monotonic_ns", side_effect=clock):
                sample = session.measure_key_to_incremental_update(
                    runner.KEYSYMS["tab"],
                    baseline_frame=runner.CapturedFrame(2, 1, bytes(6)),
                    target_region=(0, 0, 2, 1),
                    timeout_seconds=1,
                )
            self.assertEqual(sample.status, "candidate")
            self.assertEqual(sample.input_sent_monotonic_ns, 100)
            self.assertEqual(sample.input_send_completed_monotonic_ns, 125)
            self.assertEqual(sample.update_received_monotonic_ns, 275)
            self.assertIsNone(sample.latency_ns)
            self.assertEqual(sample.candidate_latency_ns, 175)
            self.assertEqual(sample.rectangle_count, 2)
            self.assertEqual(sample.response_bytes_received, 36)
            self.assertEqual(sample.changed_pixel_count, 2)
            self.assertNotEqual(sample.baseline_region_sha256, sample.updated_region_sha256)
            self.assertEqual(sample.updated_frame.rgb, bytes((3, 2, 1, 6, 5, 4)))
            self.assertEqual(clock_calls, 3)
        finally:
            session.close()
        thread.join(timeout=3)
        self.assertFalse(thread.is_alive())
        self.assertEqual(errors, [])

    def test_single_absolute_deadline_includes_key_and_request_sends(self) -> None:
        for request_duration in (0.6, 0.4):
            with self.subTest(request_duration=request_duration):
                self.check_update_deadline(request_duration)

    def check_update_deadline(self, request_duration: float) -> None:
        class AdvancingSocket:
            def __init__(self) -> None:
                self.now = 0.0
                self.sent: list[bytes] = []
                self.timeouts: list[float] = []
                self.recv_timeouts: list[float | None] = []
                self.send_timeouts: list[float | None] = []
                self.timeout: float | None = None

            def settimeout(self, timeout: float) -> None:
                self.timeouts.append(timeout)
                self.timeout = timeout

            def sendall(self, payload: bytes) -> None:
                self.sent.append(payload)
                duration = request_duration if payload[0] == 3 else 0.2
                self.send_timeouts.append(self.timeout)
                if self.timeout is not None and duration > self.timeout:
                    self.now += self.timeout
                    raise socket.timeout("simulated send timeout")
                self.now += duration

            def recv(self, size: int) -> bytes:
                self.recv_timeouts.append(self.timeout)
                self.now += self.timeout or 0
                raise socket.timeout("simulated receive timeout")

            def close(self) -> None:
                return None

        connection = AdvancingSocket()
        session = runner.RfbSession(connection, 1, 1)
        try:
            with (
                patch.object(runner.time, "monotonic", side_effect=lambda: connection.now),
                patch.object(runner.time, "monotonic_ns", side_effect=[100, 120]),
            ):
                sample = session.measure_key_to_incremental_update(
                    runner.KEYSYMS["tab"],
                    baseline_frame=runner.CapturedFrame(1, 1, bytes(3)),
                    target_region=(0, 0, 1, 1),
                    timeout_seconds=1,
                )
            self.assertEqual(sample.status, "quiet_timeout")
            self.assertEqual(sample.input_sent_monotonic_ns, 100)
            self.assertEqual(sample.input_send_completed_monotonic_ns, 120)
            self.assertEqual(
                connection.sent,
                [
                    struct.pack(">BBHI", 4, 1, 0, runner.KEYSYMS["tab"]),
                    struct.pack(">BBHI", 4, 0, 0, runner.KEYSYMS["tab"]),
                    struct.pack(">BBHHHH", 3, 1, 0, 0, 1, 1),
                ],
            )
            self.assertEqual(len(connection.send_timeouts), 3)
            self.assertAlmostEqual(connection.send_timeouts[0], 1.0)
            self.assertAlmostEqual(connection.send_timeouts[1], 0.8)
            self.assertAlmostEqual(connection.send_timeouts[2], 0.6)
            if request_duration == 0.6:
                self.assertEqual(connection.recv_timeouts, [])
            else:
                self.assertEqual(len(connection.recv_timeouts), 1)
                self.assertAlmostEqual(connection.recv_timeouts[0], 0.2)
            self.assertAlmostEqual(connection.now, 1.0)
        finally:
            session.close()

    def test_target_region_change_is_measured_after_quiet_no_input_control(self) -> None:
        client, server = socket.socketpair()
        errors: list[BaseException] = []
        key_down = struct.pack(">BBHI", 4, 1, 0, runner.KEYSYMS["tab"])
        key_up = struct.pack(">BBHI", 4, 0, 0, runner.KEYSYMS["tab"])
        request = struct.pack(">BBHHHH", 3, 1, 0, 0, 2, 1)

        def serve() -> None:
            try:
                server.settimeout(2)
                full = struct.pack(">HHHHi", 0, 0, 2, 1, 0) + bytes(8)
                for _ in range(runner.L11_7_NO_INPUT_CONTROL_SAMPLE_COUNT + 1):
                    self.assertEqual(recv_exact(server, 10), struct.pack(">BBHHHH", 3, 0, 0, 0, 2, 1))
                    server.sendall(b"\x00\x00\x00\x01" + full)
                self.assertEqual(recv_exact(server, 8), key_down)
                self.assertEqual(recv_exact(server, 8), key_up)
                self.assertEqual(recv_exact(server, 10), request)
                changed = struct.pack(">HHHHi", 0, 0, 1, 1, 0) + bytes((0, 0, 255, 0))
                server.sendall(b"\x00\x00\x00\x01" + changed)
            except BaseException as error:
                errors.append(error)
            finally:
                server.close()

        thread = threading.Thread(target=serve, daemon=True)
        thread.start()
        session = runner.RfbSession(client, 2, 1)
        evidence = runner.EvidenceTracker()
        evidence.record_capture("boot_screen")
        evidence.text_entered("username")
        evidence.text_entered("password")
        evidence.submit("login")
        evidence.record_capture("login")
        desktop_png_sha = desktop_digest(bytes(6))
        evidence.record_capture("desktop", image_sha256=desktop_png_sha)
        evidence.confirm_measurement_screen(desktop_png_sha)
        try:
            baseline, sample = runner.measure_on_authenticated_screen(
                session,
                evidence,
                runner.KEYSYMS["tab"],
                (0, 0, 1, 1),
                1,
            )
            self.assertEqual(baseline.rgb, bytes(6))
            self.assertEqual(sample.status, "candidate")
            self.assertEqual(sample.no_input_control.status, "quiet")
            self.assertEqual(sample.changed_pixel_count, 1)
            self.assertIsNotNone(sample.candidate_latency_ns)
            self.assertTrue(evidence.keyboard_input_seen)
        finally:
            session.close()
        thread.join(timeout=3)
        self.assertFalse(thread.is_alive())
        self.assertEqual(errors, [])

    def test_silent_no_change_response_waits_after_key_and_sends_one_request(self) -> None:
        client, server = socket.socketpair()
        request_received = threading.Event()
        allow_server_close = threading.Event()
        errors: list[BaseException] = []
        key_down = struct.pack(">BBHI", 4, 1, 0, runner.KEYSYMS["tab"])
        key_up = struct.pack(">BBHI", 4, 0, 0, runner.KEYSYMS["tab"])
        request = struct.pack(">BBHHHH", 3, 1, 0, 0, 1, 1)

        def serve() -> None:
            try:
                server.settimeout(2)
                self.assertEqual(recv_exact(server, 8), key_down)
                self.assertEqual(recv_exact(server, 8), key_up)
                self.assertEqual(recv_exact(server, 10), request)
                server.sendall(b"\x02")  # An asynchronous Bell is not update progress.
                request_received.set()
                allow_server_close.wait(timeout=2)
            except BaseException as error:
                errors.append(error)
            finally:
                server.close()

        thread = threading.Thread(target=serve, daemon=True)
        thread.start()
        session = runner.RfbSession(FragmentedSocket(client, 2), 1, 1)
        try:
            sample = session.measure_key_to_incremental_update(
                runner.KEYSYMS["tab"],
                baseline_frame=runner.CapturedFrame(1, 1, bytes(3)),
                target_region=(0, 0, 1, 1),
                timeout_seconds=0.03,
            )
            self.assertTrue(request_received.is_set())
            self.assertEqual(sample.status, "quiet_timeout")
            self.assertEqual(sample.response_bytes_received, 0)
            self.assertIsNone(sample.latency_ns)
            self.assertTrue(session._framebuffer_update_request_pending)
            with self.assertRaisesRegex(runner.RfbError, "remains unresolved"):
                session.capture_full()
            sends_before_retry = list(session.connection.sent)
            with self.assertRaisesRegex(runner.RfbError, "remains unresolved"):
                session.measure_key_to_incremental_update(
                    runner.KEYSYMS["tab"],
                    baseline_frame=runner.CapturedFrame(1, 1, bytes(3)),
                    target_region=(0, 0, 1, 1),
                    timeout_seconds=0.03,
                )
            self.assertEqual(session.connection.sent, sends_before_retry)
            self.assertEqual(sum(packet[0] == 3 for packet in session.connection.sent), 1)
        finally:
            session.close()
            allow_server_close.set()
        thread.join(timeout=3)
        self.assertFalse(thread.is_alive())
        self.assertEqual(errors, [])

    def test_control_deadline_includes_final_pixel_comparison(self):
        for delta in (-1, 0, 1):
            with self.subTest(delta_ns=delta):
                clock = Mock()
                now = 1_000_000_000
                cutoff = now + int(runner.L11_7_NO_INPUT_CONTROL_MAX_SECONDS * 1e9)
                clock.monotonic_ns.side_effect = lambda: now
                clock.monotonic.side_effect = lambda: now / 1e9

                def advance(seconds):
                    nonlocal now
                    now += max(1, round(seconds * 1e9))

                clock.sleep.side_effect = advance
                comparisons = 0

                def compare(*args):
                    nonlocal comparisons, now
                    comparisons += 1
                    if comparisons == 2 * runner.L11_7_NO_INPUT_CONTROL_SAMPLE_COUNT:
                        now = cutoff + delta
                    return 0

                session = runner.RfbSession(Mock(), 1, 1)
                frame = runner.CapturedFrame(1, 1, bytes(3))
                with (patch.object(runner, "time", clock),
                      patch.object(runner, "_changed_pixel_count", side_effect=compare),
                      patch.object(session, "capture_full", return_value=frame)):
                    control = session.capture_no_input_control(frame, (0, 0, 1, 1))
                self.assertEqual(control.completed_monotonic_ns, cutoff + delta)
                self.assertEqual(control.status, "quiet" if delta < 0 else "control_window_timeout")

    def test_authenticated_full_baseline_and_quiet_control_precede_key(self) -> None:
        client, server = socket.socketpair()
        errors: list[BaseException] = []
        key_down = struct.pack(">BBHI", 4, 1, 0, runner.KEYSYMS["tab"])
        key_up = struct.pack(">BBHI", 4, 0, 0, runner.KEYSYMS["tab"])
        full_request = struct.pack(">BBHHHH", 3, 0, 0, 0, 2, 1)
        incremental_request = struct.pack(">BBHHHH", 3, 1, 0, 0, 2, 1)

        def serve() -> None:
            try:
                server.settimeout(2)
                before_key = struct.pack(">HHHHi", 0, 0, 2, 1, 0) + bytes((0, 0, 255, 0, 0, 255, 0, 0))
                for _ in range(runner.L11_7_NO_INPUT_CONTROL_SAMPLE_COUNT + 1):
                    self.assertEqual(recv_exact(server, 10), full_request)
                    server.sendall(b"\x00\x00\x00\x01" + before_key)
                self.assertEqual(recv_exact(server, 8), key_down)
                self.assertEqual(recv_exact(server, 8), key_up)
                self.assertEqual(recv_exact(server, 10), incremental_request)
                changed = struct.pack(">HHHHi", 1, 0, 1, 1, 0) + bytes((0, 0, 0, 0))
                server.sendall(b"\x00\x00\x00\x01" + changed)
            except BaseException as error:
                errors.append(error)
            finally:
                server.close()

        thread = threading.Thread(target=serve, daemon=True)
        thread.start()
        session = runner.RfbSession(client, 2, 1)
        evidence = runner.EvidenceTracker()
        evidence.record_capture("boot_screen")
        evidence.text_entered("username")
        evidence.text_entered("password")
        evidence.submit("login")
        evidence.record_capture("login")
        desktop_png_sha = desktop_digest(bytes((255, 0, 0, 0, 255, 0)))
        evidence.record_capture("desktop", image_sha256=desktop_png_sha)
        evidence.confirm_measurement_screen(desktop_png_sha)
        try:
            baseline, sample = runner.measure_on_authenticated_screen(
                session,
                evidence,
                runner.KEYSYMS["tab"],
                (1, 0, 1, 1),
                1,
            )
            self.assertEqual(baseline.rgb, bytes((255, 0, 0, 0, 255, 0)))
            self.assertEqual(sample.status, "candidate")
            self.assertEqual(sample.changed_pixel_count, 1)
            self.assertEqual(sample.no_input_control.status, "quiet")
            self.assertGreaterEqual(sample.no_input_control.actual_window_ns, 300_000_000)
            completed = sample.no_input_control.sample_completed_monotonic_ns
            self.assertEqual(len(completed), runner.L11_7_NO_INPUT_CONTROL_SAMPLE_COUNT + 1)
            self.assertTrue(
                all(
                    later - earlier >= sample.no_input_control.sample_interval_ns
                    for earlier, later in zip(completed, completed[1:])
                )
            )
            self.assertTrue(evidence.keyboard_input_seen)
        finally:
            session.close()
        thread.join(timeout=3)
        self.assertFalse(thread.is_alive())
        self.assertEqual(errors, [])

    def test_no_input_control_uses_finite_full_refreshes_before_target_transition(self) -> None:
        client, server = socket.socketpair()
        errors: list[BaseException] = []
        full_request = struct.pack(">BBHHHH", 3, 0, 0, 0, 1, 1)
        incremental_request = struct.pack(">BBHHHH", 3, 1, 0, 0, 1, 1)
        key_down = struct.pack(">BBHI", 4, 1, 0, runner.KEYSYMS["tab"])
        key_up = struct.pack(">BBHI", 4, 0, 0, runner.KEYSYMS["tab"])
        unchanged = b"\x00\x00\x00\x01" + struct.pack(">HHHHi", 0, 0, 1, 1, 0) + bytes(4)

        def serve() -> None:
            try:
                server.settimeout(2)
                for _ in range(runner.L11_7_NO_INPUT_CONTROL_SAMPLE_COUNT + 1):
                    self.assertEqual(recv_exact(server, 10), full_request)
                    server.sendall(unchanged)
                self.assertEqual(recv_exact(server, 8), key_down)
                self.assertEqual(recv_exact(server, 8), key_up)
                self.assertEqual(recv_exact(server, 10), incremental_request)
                changed = b"\x00\x00\x00\x01" + struct.pack(">HHHHi", 0, 0, 1, 1, 0) + bytes((0, 0, 255, 0))
                server.sendall(changed)
            except BaseException as error:
                errors.append(error)
            finally:
                server.close()

        thread = threading.Thread(target=serve, daemon=True)
        thread.start()
        session = runner.RfbSession(FragmentedSocket(client, 2), 1, 1)
        evidence = authenticated_evidence()
        try:
            with patch.object(runner.time, "sleep", return_value=None):
                baseline, sample = runner.measure_on_authenticated_screen(
                    session, evidence, runner.KEYSYMS["tab"], (0, 0, 1, 1), 1
                )
            self.assertEqual(baseline.rgb, bytes(3))
            self.assertEqual(sample.no_input_control.status, "quiet")
            self.assertEqual(len(sample.no_input_control.frame_sha256s), runner.L11_7_NO_INPUT_CONTROL_SAMPLE_COUNT + 1)
            self.assertEqual(sample.status, "candidate")
            self.assertEqual(sample.changed_pixel_count, 1)
            self.assertFalse(session._framebuffer_update_request_pending)
            self.assertEqual(sum(packet[0] == 3 for packet in session.connection.sent), runner.L11_7_NO_INPUT_CONTROL_SAMPLE_COUNT + 2)
            self.assertTrue(evidence.keyboard_input_seen)
        finally:
            session.close()
        thread.join(timeout=3)
        self.assertFalse(thread.is_alive())
        self.assertEqual(errors, [])

    def test_stable_but_different_desktop_is_rejected_before_control(self):
        evidence = authenticated_evidence()
        rfb = Mock(width=1, height=1)
        frame = runner.CapturedFrame(1, 1, bytes((1, 0, 0)))
        rfb.capture_full.return_value = frame
        rfb.capture_no_input_control.return_value = quiet_no_input_control(frame, (0, 0, 1, 1))
        rfb.measure_key_to_incremental_update.return_value = runner.DisplayLatencySample(
            "candidate", 1, 2, None, 1, candidate_latency_ns=1
        )
        with self.assertRaisesRegex(runner.RunnerError, "confirmed Desktop"):
            runner.measure_on_authenticated_screen(rfb, evidence, runner.KEYSYMS["tab"], (0, 0, 1, 1), 1)
        rfb.capture_no_input_control.assert_not_called()
        rfb.measure_key_to_incremental_update.assert_not_called()
        self.assertFalse(evidence.can_measure())
        self.assertFalse(evidence.keyboard_input_seen)

    def test_intervening_capture_invalidates_desktop_confirmation(self):
        evidence = authenticated_evidence()
        evidence.record_capture("notes")
        self.assertFalse(evidence.can_measure())
        with self.assertRaisesRegex(runner.RunnerError, "latest authenticated Desktop"):
            evidence.confirm_measurement_screen(desktop_digest(bytes(3)))

    def test_pre_input_frame_change_is_not_quiet_and_sends_no_measured_key(self) -> None:
        client, server = socket.socketpair()
        errors: list[BaseException] = []
        full_request = struct.pack(">BBHHHH", 3, 0, 0, 0, 1, 1)
        unchanged = b"\x00\x00\x00\x01" + struct.pack(">HHHHi", 0, 0, 1, 1, 0) + bytes(4)
        changed = b"\x00\x00\x00\x01" + struct.pack(">HHHHi", 0, 0, 1, 1, 0) + bytes((0, 0, 255, 0))

        def serve() -> None:
            try:
                server.settimeout(2)
                self.assertEqual(recv_exact(server, 10), full_request)
                server.sendall(unchanged)
                self.assertEqual(recv_exact(server, 10), full_request)
                server.sendall(changed)
            except BaseException as error:
                errors.append(error)
            finally:
                server.close()

        thread = threading.Thread(target=serve, daemon=True)
        thread.start()
        session = runner.RfbSession(FragmentedSocket(client, 2), 1, 1)
        evidence = authenticated_evidence()
        try:
            with patch.object(runner.time, "sleep", return_value=None):
                _baseline, sample = runner.measure_on_authenticated_screen(
                    session, evidence, runner.KEYSYMS["tab"], (0, 0, 1, 1), 1
                )
            self.assertEqual(sample.status, "baseline_unstable")
            self.assertEqual(sample.no_input_control.status, "pre_input_activity")
            self.assertEqual(sample.no_input_control.changed_pixel_counts, (1,))
            self.assertIsNone(sample.input_sent_monotonic_ns)
            self.assertFalse(evidence.keyboard_input_seen)
            self.assertFalse(evidence.can_measure())
            self.assertEqual([packet[0] for packet in session.connection.sent], [3, 3])
        finally:
            session.close()
        thread.join(timeout=3)
        self.assertFalse(thread.is_alive())
        self.assertEqual(errors, [])

    def test_incomplete_control_never_retries_or_sends_key_even_if_next_frame_matches(self):
        request = struct.pack(">BBHHHH", 3, 0, 0, 0, 2, 1)
        header = b"\x00\x00\x00\x01"
        full = header + struct.pack(">HHHHi", 0, 0, 2, 1, 0) + bytes(8)
        partial = header + struct.pack(">HHHHi", 0, 0, 1, 1, 0) + bytes(4)
        resize = header + struct.pack(">HHHHi", 0, 0, 2, 1, runner.RFB_ENCODING_DESKTOP_SIZE)
        for bad in (partial, resize, bytes(4)):
            for position in (1, 2, 3):
                with self.subTest(update=bad, position=position):
                    client, server = socket.socketpair()
                    session = runner.RfbSession(FragmentedSocket(client, 2), 2, 1)
                    evidence = authenticated_evidence(bytes(6))
                    with client, server, patch.object(runner, "L11_7_NO_INPUT_CONTROL_SAMPLE_INTERVAL_SECONDS", 0):
                        # A retry would conceal this response and allow the key.
                        server.sendall(full * position + bad + full * 4)
                        _, sample = runner.measure_on_authenticated_screen(
                            session, evidence, runner.KEYSYMS["tab"], (0, 0, 1, 1), 1
                        )
                        self.assertEqual(session.connection.sent, [request] * (position + 1))
                        self.assertEqual(sample.status, "baseline_control_timeout")
                        self.assertEqual(sample.no_input_control.status, "incomplete_full_frame")
                        self.assertEqual(len(sample.no_input_control.frames), position - 1)
                        self.assertEqual(sample.no_input_control.response_bytes_received,
                                         len(full) * position + len(bad))
                        self.assertFalse(session._framebuffer_update_request_pending)
                        self.assertFalse(evidence.can_measure())
                        self.assertFalse(evidence.keyboard_input_seen)

    def test_partial_no_input_full_update_is_not_quiet_and_cannot_be_reissued(self) -> None:
        client, server = socket.socketpair()
        request_seen = threading.Event()
        allow_close = threading.Event()
        errors: list[BaseException] = []
        full_request = struct.pack(">BBHHHH", 3, 0, 0, 0, 2, 1)
        full = b"\x00\x00\x00\x01" + struct.pack(">HHHHi", 0, 0, 2, 1, 0) + bytes(8)

        def serve() -> None:
            try:
                server.settimeout(2)
                self.assertEqual(recv_exact(server, 10), full_request)
                server.sendall(full)
                self.assertEqual(recv_exact(server, 10), full_request)
                server.sendall(b"\x00\x00\x00\x01" + struct.pack(">HHHHi", 0, 0, 1, 1, 0) + b"\x01\x02")
                request_seen.set()
                allow_close.wait(timeout=2)
            except BaseException as error:
                errors.append(error)
            finally:
                server.close()

        thread = threading.Thread(target=serve, daemon=True)
        thread.start()
        session = runner.RfbSession(FragmentedSocket(client, 2), 2, 1)
        evidence = authenticated_evidence(bytes(6))
        try:
            with patch.object(runner, "L11_7_NO_INPUT_CONTROL_SAMPLE_COUNT", 1), patch.object(
                runner, "L11_7_NO_INPUT_CONTROL_CAPTURE_TIMEOUT_SECONDS", 0.03
            ), patch.object(runner.time, "sleep", return_value=None):
                _baseline, sample = runner.measure_on_authenticated_screen(
                    session, evidence, runner.KEYSYMS["tab"], (0, 0, 1, 1), 1
                )
            self.assertTrue(request_seen.is_set())
            self.assertEqual(sample.status, "baseline_control_timeout")
            self.assertEqual(sample.no_input_control.status, "partial_full_update")
            self.assertGreater(sample.no_input_control.response_bytes_received, 0)
            self.assertTrue(session._framebuffer_update_request_pending)
            sent_before_retry = list(session.connection.sent)
            with self.assertRaisesRegex(runner.RfbError, "remains unresolved"):
                session.capture_full()
            self.assertEqual(session.connection.sent, sent_before_retry)
            self.assertFalse(evidence.keyboard_input_seen)
            self.assertEqual(sum(packet[0] == 3 for packet in session.connection.sent), 2)
        finally:
            session.close()
            allow_close.set()
        thread.join(timeout=3)
        self.assertFalse(thread.is_alive())
        self.assertEqual(errors, [])

    def test_formal_l11_7_summary_keeps_diagnostics_and_transition_profiles_separate(self) -> None:
        quiet_profile = runner.transition_profile_sha256("tab", runner.KEYSYMS["tab"], (10, 20, 30, 40), "next glyph")
        other_profile = runner.transition_profile_sha256("enter", runner.KEYSYMS["enter"], (10, 20, 30, 40), "open app")
        observations = [
            {
                "status": "observed",
                "formal_sample_eligible": True,
                "no_input_control": {"status": "quiet"},
                "transition_profile_sha256": quiet_profile,
                "latency_ns": 100,
            },
            {
                "status": "baseline_unstable",
                "formal_sample_eligible": False,
                "no_input_control": {"status": "pre_input_activity"},
                "transition_profile_sha256": quiet_profile,
                "latency_ns": None,
            },
            {
                "status": "observed",
                "formal_sample_eligible": True,
                "no_input_control": {"status": "quiet"},
                "transition_profile_sha256": other_profile,
                "latency_ns": 900,
            },
        ]
        summary = runner.summarize_display_measurements(observations)
        self.assertEqual(summary["observed_count"], 2)
        self.assertEqual(summary["diagnostic_no_input_control_counts"]["pre_input_activity"], 1)
        self.assertEqual(summary["formal_profile_count"], 2)
        counts = {item["transition_profile_sha256"]: item["sample_count"] for item in summary["formal_profiles"]}
        self.assertEqual(counts, {quiet_profile: 1, other_profile: 1})

    def test_incremental_update_outside_target_region_is_not_a_latency_candidate(self) -> None:
        client, server = socket.socketpair()
        errors: list[BaseException] = []
        key_down = struct.pack(">BBHI", 4, 1, 0, runner.KEYSYMS["tab"])
        key_up = struct.pack(">BBHI", 4, 0, 0, runner.KEYSYMS["tab"])
        request = struct.pack(">BBHHHH", 3, 1, 0, 0, 2, 1)

        def serve() -> None:
            try:
                server.settimeout(2)
                self.assertEqual(recv_exact(server, 8), key_down)
                self.assertEqual(recv_exact(server, 8), key_up)
                self.assertEqual(recv_exact(server, 10), request)
                rect = struct.pack(">HHHHi", 0, 0, 1, 1, 0) + bytes((0, 0, 255, 0))
                server.sendall(b"\x00\x00\x00\x01" + rect)
            except BaseException as error:
                errors.append(error)
            finally:
                server.close()

        thread = threading.Thread(target=serve, daemon=True)
        thread.start()
        session = runner.RfbSession(client, 2, 1)
        try:
            with patch.object(runner.time, "monotonic_ns", side_effect=[90, 100, 250]):
                sample = session.measure_key_to_incremental_update(
                    runner.KEYSYMS["tab"],
                    baseline_frame=runner.CapturedFrame(2, 1, bytes(6)),
                    target_region=(1, 0, 1, 1),
                    timeout_seconds=1,
                )
            self.assertEqual(sample.status, "unrelated_update")
            self.assertEqual(sample.rectangle_count, 1)
            self.assertEqual(sample.changed_pixel_count, 0)
            self.assertIsNone(sample.candidate_latency_ns)
            self.assertIsNone(sample.latency_ns)
            self.assertNotEqual(sample.baseline_frame_sha256, sample.updated_frame_sha256)
            self.assertEqual(sample.baseline_region_sha256, sample.updated_region_sha256)
        finally:
            session.close()
        thread.join(timeout=3)
        self.assertFalse(thread.is_alive())
        self.assertEqual(errors, [])

    def test_empty_incremental_update_is_not_a_sample_and_resolves_before_next_key(self) -> None:
        client, server = socket.socketpair()
        errors: list[BaseException] = []
        key_down = struct.pack(">BBHI", 4, 1, 0, runner.KEYSYMS["tab"])
        key_up = struct.pack(">BBHI", 4, 0, 0, runner.KEYSYMS["tab"])
        request = struct.pack(">BBHHHH", 3, 1, 0, 0, 1, 1)

        def serve() -> None:
            try:
                server.settimeout(2)
                for _ in range(2):
                    self.assertEqual(recv_exact(server, 8), key_down)
                    self.assertEqual(recv_exact(server, 8), key_up)
                    self.assertEqual(recv_exact(server, 10), request)
                    if _ == 0:
                        server.sendall(b"\x00\x00\x00\x00")
                    else:
                        rect = struct.pack(">HHHHi", 0, 0, 1, 1, 0) + bytes((9, 8, 7, 0))
                        server.sendall(b"\x00\x00\x00\x01" + rect)
            except BaseException as error:
                errors.append(error)
            finally:
                server.close()

        thread = threading.Thread(target=serve, daemon=True)
        thread.start()
        session = runner.RfbSession(FragmentedSocket(client, 2), 1, 1)
        try:
            with patch.object(runner.time, "monotonic_ns", side_effect=[10, 11, 12, 20, 21, 30]):
                first = session.measure_key_to_incremental_update(
                    runner.KEYSYMS["tab"],
                    baseline_frame=runner.CapturedFrame(1, 1, bytes(3)),
                    target_region=(0, 0, 1, 1),
                    timeout_seconds=1,
                )
                self.assertFalse(session._framebuffer_update_request_pending)
                second = session.measure_key_to_incremental_update(
                    runner.KEYSYMS["tab"],
                    baseline_frame=runner.CapturedFrame(1, 1, bytes(3)),
                    target_region=(0, 0, 1, 1),
                    timeout_seconds=1,
                )
            self.assertEqual(first.status, "no_change")
            self.assertEqual(first.response_bytes_received, 4)
            self.assertIsNone(first.latency_ns)
            self.assertEqual(second.status, "candidate")
            self.assertEqual(second.rectangle_count, 1)
            self.assertEqual(second.response_bytes_received, 20)
            self.assertEqual(sum(packet[0] == 3 for packet in session.connection.sent), 2)
        finally:
            session.close()
        thread.join(timeout=3)
        self.assertFalse(thread.is_alive())
        self.assertEqual(errors, [])

    def test_partial_incremental_update_is_missing_and_cannot_be_reissued(self) -> None:
        client, server = socket.socketpair()
        request_received = threading.Event()
        allow_server_close = threading.Event()
        errors: list[BaseException] = []
        key_down = struct.pack(">BBHI", 4, 1, 0, runner.KEYSYMS["tab"])
        key_up = struct.pack(">BBHI", 4, 0, 0, runner.KEYSYMS["tab"])
        request = struct.pack(">BBHHHH", 3, 1, 0, 0, 2, 1)

        def serve() -> None:
            try:
                server.settimeout(2)
                self.assertEqual(recv_exact(server, 8), key_down)
                self.assertEqual(recv_exact(server, 8), key_up)
                self.assertEqual(recv_exact(server, 10), request)
                response_prefix = b"\x00\x00\x00\x01" + struct.pack(">HHHHi", 0, 0, 1, 1, 0) + b"\x01\x02"
                server.sendall(response_prefix)
                request_received.set()
                allow_server_close.wait(timeout=2)
            except BaseException as error:
                errors.append(error)
            finally:
                server.close()

        thread = threading.Thread(target=serve, daemon=True)
        thread.start()
        session = runner.RfbSession(FragmentedSocket(client, 2), 2, 1)
        try:
            sample = session.measure_key_to_incremental_update(
                runner.KEYSYMS["tab"],
                baseline_frame=runner.CapturedFrame(2, 1, bytes(6)),
                target_region=(0, 0, 2, 1),
                timeout_seconds=0.03,
            )
            self.assertTrue(request_received.is_set())
            self.assertEqual(sample.status, "partial_update_timeout")
            self.assertEqual(sample.response_bytes_received, 18)
            self.assertIsNone(sample.update_received_monotonic_ns)
            self.assertIsNone(sample.latency_ns)
            sends_before_retry = list(session.connection.sent)
            with self.assertRaisesRegex(runner.RfbError, "remains unresolved"):
                session.measure_key_to_incremental_update(
                    runner.KEYSYMS["tab"],
                    baseline_frame=runner.CapturedFrame(2, 1, bytes(6)),
                    target_region=(0, 0, 2, 1),
                    timeout_seconds=0.03,
                )
            self.assertEqual(session.connection.sent, sends_before_retry)
            self.assertEqual(sum(packet[0] == 3 for packet in session.connection.sent), 1)
        finally:
            session.close()
            allow_server_close.set()
        thread.join(timeout=3)
        self.assertFalse(thread.is_alive())
        self.assertEqual(errors, [])

    def test_language_screen_diagnostic_sequences_complete_frames_without_credentials(self) -> None:
        listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        listener.bind(("127.0.0.1", 0))
        listener.listen(1)
        port = listener.getsockname()[1]
        errors: list[BaseException] = []
        full_request = struct.pack(">BBHHHH", 3, 0, 0, 0, 2, 1)
        keys = (runner.KEYSYMS["down"], runner.KEYSYMS["enter"])

        def serve() -> None:
            try:
                connection, _ = listener.accept()
                with connection:
                    connection.settimeout(2)
                    connection.sendall(b"RFB 003.008\n")
                    self.assertEqual(recv_exact(connection, 12), b"RFB 003.008\n")
                    connection.sendall(b"\x01\x01")
                    self.assertEqual(recv_exact(connection, 1), b"\x01")
                    connection.sendall(b"\x00\x00\x00\x00")
                    self.assertEqual(recv_exact(connection, 1), b"\x01")
                    pixel_format = struct.pack(">BBBBHHHBBBxxx", 32, 24, 0, 1, 255, 255, 255, 16, 8, 0)
                    connection.sendall(struct.pack(">HH", 2, 1) + pixel_format + struct.pack(">I", 4) + b"test")
                    set_format = recv_exact(connection, 20)
                    self.assertEqual(set_format[:4], b"\x00\x00\x00\x00")
                    self.assertEqual(set_format[4:], pixel_format)
                    encodings = recv_exact(connection, 12)
                    self.assertEqual(
                        encodings,
                        struct.pack(">BBHii", 2, 0, 2, runner.RFB_ENCODING_RAW, runner.RFB_ENCODING_DESKTOP_SIZE),
                    )
                    request = recv_exact(connection, 10)
                    self.assertEqual(request, full_request)
                    frames = (
                        bytes((0, 0, 255, 0, 0, 255, 0, 0)),
                        bytes((255, 0, 0, 0, 255, 0, 0, 0)),
                        bytes((0, 255, 0, 0, 0, 255, 0, 0)),
                        bytes((255, 255, 0, 0, 255, 255, 0, 0)),
                        bytes((255, 0, 255, 0, 255, 0, 255, 0)),
                    )

                    def send_frame(index: int) -> None:
                        rect = struct.pack(">HHHHi", 0, 0, 2, 1, 0) + frames[index]
                        connection.sendall(b"\x00\x00\x00\x01" + rect)

                    send_frame(0)
                    for index, keysym in enumerate(keys):
                        self.assertEqual(recv_exact(connection, 8), struct.pack(">BBHI", 4, 1, 0, keysym))
                        self.assertEqual(recv_exact(connection, 8), struct.pack(">BBHI", 4, 0, 0, keysym))
                        self.assertEqual(recv_exact(connection, 10), full_request)
                        send_frame(1 + 2 * index)
                        self.assertEqual(recv_exact(connection, 10), full_request)
                        send_frame(2 + 2 * index)
            except BaseException as error:
                errors.append(error)
            finally:
                listener.close()

        thread = threading.Thread(target=serve, daemon=True)
        thread.start()
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            (directory / "captures").mkdir()
            serial = directory / "serial.raw.tmp"
            serial.write_bytes(b"boot noise\nNAGI_LINUX_OWNER_REGISTRATION_WAITING_FOR_INPUT_EXTRA\n")

            class RunningChild:
                def __init__(self) -> None:
                    self.poll_count = 0

                def poll(self) -> None:
                    self.poll_count += 1
                    if self.poll_count == 1:
                        with serial.open("ab") as output:
                            output.write(b"NAGI_LINUX_OWNER_REGISTRATION_WAITING_FOR_INPUT\r\n")
                    return None

            child = RunningChild()
            session = runner.RfbSession.connect_local(port, timeout=2)
            tracker = runner.EvidenceTracker()
            try:
                with patch.object(runner, "owned_loopback_listener", return_value=True) as listener_check:
                    diagnostic = runner._run_language_screen_diagnostic(
                        directory,
                        session,
                        tracker,
                        123,
                        time.monotonic() + 2,
                        serial,
                        child,
                    )
                self.assertGreaterEqual(child.poll_count, 1)
                listener_timeouts = [call.kwargs["timeout"] for call in listener_check.call_args_list]
                self.assertTrue(listener_timeouts)
                self.assertTrue(all(0 < timeout <= 2.0 for timeout in listener_timeouts))
                self.assertGreaterEqual(sum(timeout <= 0.1 for timeout in listener_timeouts), 2)
                self.assertEqual(diagnostic["status"], "captured")
                self.assertEqual(diagnostic["schema"], "nagi-language-screen-diagnostic/v2")
                self.assertEqual(
                    diagnostic["registration_wait"]["marker"],
                    "NAGI_LINUX_OWNER_REGISTRATION_WAITING_FOR_INPUT",
                )
                self.assertTrue(diagnostic["registration_wait"]["confirmed"])
                self.assertEqual(diagnostic["registration_wait"]["keys_sent_before_marker"], 0)
                self.assertGreaterEqual(diagnostic["registration_wait"]["wait_seconds"], 0)
                self.assertEqual(
                    diagnostic["sequence"],
                    [
                        "initial_full_frame",
                        "down_key_press_release",
                        "full_frame_after_down",
                        "no_key_wait_after_down_500ms",
                        "full_frame_after_down_no_input_wait",
                        "enter_key_press_release",
                        "full_frame_after_enter",
                        "no_key_wait_after_enter_500ms",
                        "full_frame_after_enter_no_input_wait",
                    ],
                )
                self.assertFalse(diagnostic["credential_input_enabled"])
                self.assertFalse(diagnostic["credential_submit_enabled"])
                self.assertEqual(len(diagnostic["captures"]), 5)
                self.assertEqual(len({item["sha256"] for item in diagnostic["captures"]}), 5)
                self.assertEqual(diagnostic["no_input_settle_seconds"], 0.5)
                self.assertEqual(
                    [item["after_key"] for item in diagnostic["settle_observations"]],
                    ["down", "enter"],
                )
                self.assertTrue(all(item["actual_wait_seconds"] >= 0.5 for item in diagnostic["settle_observations"]))
                self.assertTrue(all(item["keys_sent_during_wait"] == 0 for item in diagnostic["settle_observations"]))
                self.assertEqual(tracker.captures, ["boot_screen"])
                self.assertEqual(tracker.pending_fields, set())
                self.assertIsNone(tracker.submitted_context)
                self.assertFalse(tracker.can_capture("boot_screen"))
                self.assertFalse(tracker.can_capture("registration"))
                events = [
                    json.loads(line)
                    for line in (directory / "events.jsonl").read_text().splitlines()
                ]
                self.assertEqual(events[0]["event"], "language_diagnostic_registration_wait")
                self.assertEqual([event["status"] for event in events[:2]], ["waiting", "confirmed"])
                self.assertEqual(events[1]["keys_sent_before_marker"], 0)
                self.assertFalse(any(event["event"] in ("credential_text_sent", "credential_submit") for event in events))
                self.assertEqual(
                    [event["key"] for event in events if event["event"] == "language_diagnostic_key"],
                    ["down", "enter"],
                )
                waits = [event for event in events if event["event"] == "language_diagnostic_no_input_wait"]
                self.assertEqual([event["after_key"] for event in waits], ["down", "enter"])
                self.assertTrue(all(event["keys_sent_during_wait"] == 0 for event in waits))
                event_names = [
                    event["event"]
                    + ":"
                    + str(event.get("stage", event.get("key", event.get("after_key", ""))))
                    for event in events
                ]
                self.assertLess(
                    event_names.index("language_diagnostic_frame:after-down"),
                    event_names.index("language_diagnostic_no_input_wait:down"),
                )
                self.assertLess(
                    event_names.index("language_diagnostic_no_input_wait:down"),
                    event_names.index("language_diagnostic_frame:after-down-delayed"),
                )
                self.assertLess(
                    event_names.index("language_diagnostic_frame:after-down-delayed"),
                    event_names.index("language_diagnostic_key:enter"),
                )
                self.assertLess(
                    event_names.index("language_diagnostic_frame:after-enter"),
                    event_names.index("language_diagnostic_no_input_wait:enter"),
                )
                self.assertLess(
                    event_names.index("language_diagnostic_no_input_wait:enter"),
                    event_names.index("language_diagnostic_frame:after-enter-delayed"),
                )
            finally:
                session.close()
        thread.join(timeout=3)
        self.assertFalse(thread.is_alive())
        self.assertEqual(errors, [])

    def test_language_screen_diagnostic_sends_no_keys_or_frames_without_wait_marker(self) -> None:
        class ProbeSession:
            def __init__(self) -> None:
                self.keys: list[int] = []
                self.capture_calls = 0

            def tap(self, keysym: int) -> None:
                self.keys.append(keysym)

            def capture_full(self, timeout: float) -> runner.CapturedFrame:
                self.capture_calls += 1
                return runner.CapturedFrame(1, 1, bytes(3))

        class RunningChild:
            @staticmethod
            def poll() -> None:
                return None

        class ExitedChild:
            @staticmethod
            def poll() -> int:
                return 0

        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            (directory / "captures").mkdir()
            serial = directory / "serial.raw.tmp"
            serial.write_bytes(b"NAGI_LINUX_OWNER_REGISTRATION_WAITING_FOR_INPUT_EXTRA\n")
            session = ProbeSession()
            tracker = runner.EvidenceTracker()
            clock = [0.0]

            def monotonic() -> float:
                return clock[0]

            def sleep(seconds: float) -> None:
                clock[0] += seconds

            with patch.object(runner, "owned_loopback_listener", return_value=True):
                with patch.object(runner.time, "monotonic", side_effect=monotonic):
                    with patch.object(runner.time, "sleep", side_effect=sleep):
                        with self.assertRaisesRegex(runner.RunnerError, "deadline expired before the registration-wait marker"):
                            runner._run_language_screen_diagnostic(
                                directory,
                                session,
                                tracker,
                                123,
                                0.15,
                                serial,
                                RunningChild(),
                            )
            self.assertEqual(session.keys, [])
            self.assertEqual(session.capture_calls, 0)
            self.assertEqual(tracker.captures, [])
            self.assertFalse(tracker.keyboard_input_seen)
            events = [json.loads(line) for line in (directory / "events.jsonl").read_text().splitlines()]
            self.assertEqual([event["status"] for event in events], ["waiting", "not_confirmed"])
            self.assertEqual(events[-1]["reason"], "deadline_expired")
            self.assertEqual(events[-1]["keys_sent"], 0)

        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            (directory / "captures").mkdir()
            serial = directory / "serial.raw.tmp"
            serial.write_bytes(b"booting without the target marker\n")
            session = ProbeSession()
            tracker = runner.EvidenceTracker()
            with patch.object(runner, "owned_loopback_listener", return_value=True):
                with self.assertRaisesRegex(runner.RunnerError, "child runner exited before the registration-wait marker"):
                    runner._run_language_screen_diagnostic(
                        directory,
                        session,
                        tracker,
                        123,
                        time.monotonic() + 2,
                        serial,
                        ExitedChild(),
                    )
            self.assertEqual(session.keys, [])
            self.assertEqual(session.capture_calls, 0)
            self.assertEqual(tracker.captures, [])
            self.assertFalse(tracker.keyboard_input_seen)
            events = [json.loads(line) for line in (directory / "events.jsonl").read_text().splitlines()]
            self.assertEqual([event["status"] for event in events], ["waiting", "not_confirmed"])
            self.assertEqual(events[-1]["reason"], "child_exited")
            self.assertEqual(events[-1]["keys_sent"], 0)

    def test_language_screen_diagnostic_deadline_during_no_input_wait_sends_no_next_key(self) -> None:
        class ProbeSession:
            def __init__(self) -> None:
                self.keys: list[int] = []
                self.capture_calls = 0

            def tap(self, keysym: int) -> None:
                self.keys.append(keysym)

            def capture_full(self, timeout: float) -> runner.CapturedFrame:
                self.capture_calls += 1
                return runner.CapturedFrame(1, 1, bytes(3))

        class RunningChild:
            @staticmethod
            def poll() -> None:
                return None

        class FakeClock:
            def __init__(self) -> None:
                self.now = 0.0
                self.sleep_calls = 0

            def monotonic(self) -> float:
                return self.now

            def sleep(self, seconds: float) -> None:
                self.sleep_calls += 1
                self.now += seconds
                if self.sleep_calls == 1:
                    self.now += 0.8

        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            (directory / "captures").mkdir()
            serial = directory / "serial.raw.tmp"
            serial.write_bytes(b"NAGI_LINUX_OWNER_REGISTRATION_WAITING_FOR_INPUT\n")
            session = ProbeSession()
            tracker = runner.EvidenceTracker()
            clock = FakeClock()

            with patch.object(runner, "owned_loopback_listener", return_value=True):
                with patch.object(runner, "time", clock):
                    with self.assertRaisesRegex(runner.RunnerError, "deadline expired during the no-input wait"):
                        runner._run_language_screen_diagnostic(
                            directory,
                            session,
                            tracker,
                            123,
                            0.75,
                            serial,
                            RunningChild(),
                        )
            self.assertEqual(session.keys, [runner.KEYSYMS["down"]])
            self.assertEqual(session.capture_calls, 2)
            self.assertEqual(tracker.captures, ["boot_screen"])
            events = [json.loads(line) for line in (directory / "events.jsonl").read_text().splitlines()]
            self.assertFalse(any(event["event"] == "language_diagnostic_no_input_wait" for event in events))

    def test_language_screen_diagnostic_does_not_enter_after_partial_post_down_frame(self) -> None:
        class PartialAfterDownSession:
            def __init__(self) -> None:
                self.capture_calls = 0
                self.keys: list[int] = []

            def capture_full(self, timeout: float) -> runner.CapturedFrame:
                self.capture_calls += 1
                if self.capture_calls == 1:
                    return runner.CapturedFrame(2, 1, bytes((0, 0, 0, 255, 255, 255)))
                raise runner.RfbError("full framebuffer update was incomplete before its deadline")

            def tap(self, keysym: int) -> None:
                self.keys.append(keysym)

        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            (directory / "captures").mkdir()
            serial = directory / "serial.raw.tmp"
            serial.write_bytes(b"NAGI_LINUX_OWNER_REGISTRATION_WAITING_FOR_INPUT\n")

            class RunningChild:
                @staticmethod
                def poll() -> None:
                    return None

            session = PartialAfterDownSession()
            tracker = runner.EvidenceTracker()
            with patch.object(runner, "owned_loopback_listener", return_value=True):
                with self.assertRaisesRegex(runner.RfbError, "incomplete"):
                    runner._run_language_screen_diagnostic(
                        directory,
                        session,
                        tracker,
                        123,
                        time.monotonic() + 2,
                        serial,
                        RunningChild(),
                    )
            self.assertEqual(session.keys, [runner.KEYSYMS["down"]])
            self.assertEqual(session.capture_calls, 2)
            self.assertEqual(tracker.captures, ["boot_screen"])
            self.assertTrue(tracker.keyboard_input_seen)
            self.assertFalse(tracker.pending_fields)
            self.assertIsNone(tracker.submitted_context)
            events = [json.loads(line) for line in (directory / "events.jsonl").read_text().splitlines()]
            self.assertFalse(any(event["event"] in ("credential_text_sent", "credential_submit") for event in events))
            self.assertEqual(
                [event["key"] for event in events if event["event"] == "language_diagnostic_key"],
                ["down"],
            )

    def test_rfb_requests_desktop_size_and_recaptures_after_display_resize(self) -> None:
        listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        listener.bind(("127.0.0.1", 0))
        listener.listen(1)
        port = listener.getsockname()[1]
        errors: list[BaseException] = []
        received_encodings: list[int] = []

        def serve() -> None:
            try:
                connection, _ = listener.accept()
                with connection:
                    connection.settimeout(2)
                    connection.sendall(b"RFB 003.008\n")
                    self.assertEqual(recv_exact(connection, 12), b"RFB 003.008\n")
                    connection.sendall(b"\x01\x01")
                    self.assertEqual(recv_exact(connection, 1), b"\x01")
                    connection.sendall(b"\x00\x00\x00\x00")
                    self.assertEqual(recv_exact(connection, 1), b"\x01")
                    pixel_format = struct.pack(">BBBBHHHBBBxxx", 32, 24, 0, 1, 255, 255, 255, 16, 8, 0)
                    connection.sendall(struct.pack(">HH", 2, 2) + pixel_format + struct.pack(">I", 4) + b"test")
                    set_format = recv_exact(connection, 20)
                    self.assertEqual(set_format[:4], b"\x00\x00\x00\x00")
                    self.assertEqual(set_format[4:], pixel_format)
                    encoding_header = recv_exact(connection, 4)
                    encoding_count = struct.unpack_from(">H", encoding_header, 2)[0]
                    received_encodings.extend(struct.unpack(f">{encoding_count}i", recv_exact(connection, encoding_count * 4)))
                    old_request = recv_exact(connection, 10)
                    self.assertEqual(old_request, struct.pack(">BBHHHH", 3, 0, 0, 0, 2, 2))
                    pixels = bytes((0, 0, 255, 0, 0, 0, 255, 0))
                    if -223 in received_encodings:
                        stale_pixels = struct.pack(">HHHHi", 0, 0, 2, 1, runner.RFB_ENCODING_RAW) + bytes(8)
                        resize = struct.pack(">HHHHi", 0, 0, 1, 2, runner.RFB_ENCODING_DESKTOP_SIZE)
                        connection.sendall(b"\x00\x00\x00\x02" + stale_pixels + resize)
                        new_request = recv_exact(connection, 10)
                        self.assertEqual(new_request, struct.pack(">BBHHHH", 3, 0, 0, 0, 1, 2))
                        full_frame = struct.pack(">HHHHi", 0, 0, 1, 2, 0) + pixels
                        connection.sendall(b"\x00\x00\x00\x01" + full_frame)
                    else:
                        for attempt in range(4):
                            partial = struct.pack(">HHHHi", 0, 0, 1, 2, 0) + pixels
                            connection.sendall(b"\x00\x00\x00\x01" + partial)
                            if attempt < 3:
                                self.assertEqual(recv_exact(connection, 10), old_request)
            except BaseException as error:
                errors.append(error)
            finally:
                listener.close()

        thread = threading.Thread(target=serve, daemon=True)
        thread.start()
        session = runner.RfbSession.connect_local(port, timeout=2)
        try:
            frame = session.capture_full(timeout=2)
            self.assertEqual((session.width, session.height), (1, 2))
            self.assertEqual((frame.width, frame.height), (1, 2))
            self.assertEqual(frame.rgb, bytes((255, 0, 0, 255, 0, 0)))
            self.assertEqual(frame.request_count, 2)
            self.assertIn(-223, received_encodings)
        finally:
            session.close()
        thread.join(timeout=3)
        self.assertFalse(thread.is_alive())
        self.assertEqual(errors, [])

    def test_partial_raw_updates_without_desktop_resize_never_form_a_full_frame(self) -> None:
        client, server = socket.socketpair()
        errors: list[BaseException] = []
        full_request = struct.pack(">BBHHHH", 3, 0, 0, 0, 2, 2)
        partial = struct.pack(">HHHHi", 0, 0, 1, 2, 0) + bytes(8)

        def serve() -> None:
            try:
                server.settimeout(2)
                for _ in range(4):
                    self.assertEqual(recv_exact(server, 10), full_request)
                    server.sendall(b"\x00\x00\x00\x01" + partial)
            except BaseException as error:
                errors.append(error)
            finally:
                server.close()

        thread = threading.Thread(target=serve, daemon=True)
        thread.start()
        session = runner.RfbSession(FragmentedSocket(client, 2), 2, 2)
        try:
            with self.assertRaisesRegex(
                runner.RfbError,
                r"full framebuffer update was incomplete after the response limit; responses=4 "
                r"display=2x2 last_rectangles=1 covered_pixels=2/4 resize_events=0",
            ):
                session.capture_full(timeout=2)
            self.assertEqual((session.width, session.height), (2, 2))
            self.assertFalse(session._framebuffer_update_request_pending)
        finally:
            session.close()
        thread.join(timeout=3)
        self.assertFalse(thread.is_alive())
        self.assertEqual(errors, [])

    def test_measurement_reports_display_resize_as_non_sample(self) -> None:
        client, server = socket.socketpair()
        errors: list[BaseException] = []
        key_down = struct.pack(">BBHI", 4, 1, 0, runner.KEYSYMS["tab"])
        key_up = struct.pack(">BBHI", 4, 0, 0, runner.KEYSYMS["tab"])
        request = struct.pack(">BBHHHH", 3, 1, 0, 0, 2, 2)
        resize = b"\x00\x00\x00\x01" + struct.pack(">HHHHi", 0, 0, 1, 2, runner.RFB_ENCODING_DESKTOP_SIZE)

        def serve() -> None:
            try:
                server.settimeout(2)
                self.assertEqual(recv_exact(server, 8), key_down)
                self.assertEqual(recv_exact(server, 8), key_up)
                self.assertEqual(recv_exact(server, 10), request)
                server.sendall(resize)
            except BaseException as error:
                errors.append(error)
            finally:
                server.close()

        thread = threading.Thread(target=serve, daemon=True)
        thread.start()
        session = runner.RfbSession(FragmentedSocket(client, 2), 2, 2)
        try:
            sample = session.measure_key_to_incremental_update(
                runner.KEYSYMS["tab"],
                baseline_frame=runner.CapturedFrame(2, 2, bytes(12)),
                target_region=(0, 0, 1, 1),
                timeout_seconds=1,
            )
            self.assertEqual(sample.status, "framebuffer_resized")
            self.assertIsNone(sample.latency_ns)
            self.assertIsNone(sample.candidate_latency_ns)
            self.assertEqual((session.width, session.height), (1, 2))
            self.assertFalse(session._framebuffer_update_request_pending)
            self.assertEqual(sum(packet[0] == 3 for packet in session.connection.sent), 1)
            summary = runner.summarize_display_measurements([{"status": sample.status}])
            self.assertEqual(summary["status_counts"]["framebuffer_resized"], 1)
            self.assertEqual(summary["observed_count"], 0)
        finally:
            session.close()
        thread.join(timeout=3)
        self.assertFalse(thread.is_alive())
        self.assertEqual(errors, [])

    def test_png_contains_full_rgb_frame(self) -> None:
        encoded = runner.png_bytes(runner.CapturedFrame(2, 1, bytes((255, 0, 0, 0, 255, 0))))
        self.assertTrue(encoded.startswith(b"\x89PNG\r\n\x1a\n"))
        offset = 8
        chunks: dict[bytes, bytes] = {}
        while offset < len(encoded):
            size = struct.unpack_from(">I", encoded, offset)[0]
            kind = encoded[offset + 4 : offset + 8]
            chunks[kind] = encoded[offset + 8 : offset + 8 + size]
            offset += 12 + size
        self.assertEqual(struct.unpack(">II", chunks[b"IHDR"][:8]), (2, 1))
        self.assertEqual(zlib.decompress(chunks[b"IDAT"]), b"\x00\xff\x00\x00\x00\xff\x00")


class SensitiveCapturePersistenceTests(unittest.TestCase):
    @staticmethod
    def _dummy_account_screen() -> runner.CapturedFrame:
        glyphs = {
            "A": ("010", "101", "111", "101", "101"),
            "E": ("111", "100", "110", "100", "111"),
            "P": ("110", "101", "110", "100", "100"),
            "R": ("110", "101", "110", "101", "101"),
            "S": ("011", "100", "010", "001", "110"),
            "U": ("101", "101", "101", "101", "111"),
            "1": ("010", "110", "010", "010", "111"),
            "2": ("110", "001", "010", "100", "111"),
            "4": ("101", "101", "111", "001", "001"),
            "7": ("111", "001", "010", "010", "010"),
        }
        width, height, scale = 64, 24, 2
        background = (0x20, 0x20, 0x20)
        pixels = bytearray(background * (width * height))
        for line_index, text in enumerate(("USER42", "PASS17")):
            for char_index, char in enumerate(text):
                for row_index, row in enumerate(glyphs[char]):
                    for column_index, enabled in enumerate(row):
                        if enabled != "1":
                            continue
                        for dy in range(scale):
                            for dx in range(scale):
                                x = (char_index * 4 + column_index) * scale + dx
                                y = line_index * 12 + row_index * scale + dy
                                offset = (y * width + x) * 3
                                pixels[offset : offset + 3] = b"\xff\xff\xff"
        return runner.CapturedFrame(width, height, bytes(pixels))

    def test_sensitive_stage_captures_record_confirmation_without_saving_frame(self) -> None:
        frame = self._dummy_account_screen()
        self.assertIn(b"\xff\xff\xff", frame.rgb)
        labels = ("registration", "unlock", "logout", "relogin_unlock", "logout_after_apps")

        with tempfile.TemporaryDirectory() as temporary:
            captures_dir = Path(temporary) / "captures"
            captures_dir.mkdir()
            event_path = Path(temporary) / "events.jsonl"
            with patch.object(runner, "png_bytes", side_effect=AssertionError("sensitive frame encoded")), patch.object(
                runner, "_write_new", side_effect=AssertionError("sensitive frame stored")
            ):
                entries = [
                    runner._capture_evidence_record(
                        captures_dir,
                        label,
                        frame,
                        index=index,
                        host_monotonic_seconds=1.25,
                    )
                    for index, label in enumerate(labels, start=1)
                ]
            for entry in entries:
                runner._safe_write_event(event_path, {"event": "frame_capture", **entry})

            self.assertEqual(list(captures_dir.iterdir()), [])
            for label, entry in zip(labels, entries, strict=True):
                with self.subTest(label=label):
                    self.assertEqual(entry["label"], label)
                    self.assertFalse(entry["image_saved"])
                    self.assertTrue(entry["complete_full_frame"])
                    self.assertEqual(entry["screen_confirmation"], "operator_confirmed_empty_form")
                    self.assertEqual((entry["width"], entry["height"]), (64, 24))
                    self.assertFalse({"path", "sha256", "bytes", "rgb", "pixels"} & set(entry))

            evidence_bytes = event_path.read_bytes()
            self.assertNotIn(b"USER42", evidence_bytes)
            self.assertNotIn(b"PASS17", evidence_bytes)
            self.assertNotIn(b'"path"', evidence_bytes)
            self.assertNotIn(b'"sha256"', evidence_bytes)

    def test_non_sensitive_capture_still_saves_a_full_frame(self) -> None:
        frame = runner.CapturedFrame(2, 1, b"\x10\x20\x30\x40\x50\x60")
        with tempfile.TemporaryDirectory() as temporary:
            captures_dir = Path(temporary) / "captures"
            captures_dir.mkdir()
            entry = runner._capture_evidence_record(
                captures_dir,
                "login",
                frame,
                index=1,
                host_monotonic_seconds=2.5,
            )

            self.assertTrue(entry["image_saved"])
            self.assertEqual(entry["complete_full_frame"], True)
            self.assertTrue(Path(entry["path"]).is_file())
            self.assertEqual(entry["sha256"], hashlib.sha256(Path(entry["path"]).read_bytes()).hexdigest())


class EvidenceGateTests(unittest.TestCase):
    def test_measurement_refusal_sends_no_key_and_captures_no_frame(self) -> None:
        class FakeRfb:
            def __init__(self) -> None:
                self.capture_calls = 0
                self.measure_calls = 0

            def capture_full(self, timeout: float) -> runner.CapturedFrame:
                self.capture_calls += 1
                return runner.CapturedFrame(1, 1, bytes(3))

            def measure_key_to_incremental_update(self, *args: object, **kwargs: object) -> str:
                self.measure_calls += 1
                return "measured"

        rfb = FakeRfb()
        evidence = runner.EvidenceTracker()
        with self.subTest("before authentication"):
            with self.assertRaisesRegex(runner.RunnerError, "authenticated Desktop"):
                runner.measure_on_authenticated_screen(rfb, evidence, runner.KEYSYMS["tab"], (0, 0, 1, 1), 1)
        evidence.record_capture("boot_screen")
        evidence.text_entered("username")
        evidence.text_entered("password")
        evidence.submit("login")
        evidence.record_capture("login")
        with self.subTest("before the known Desktop capture"):
            with self.assertRaisesRegex(runner.RunnerError, "authenticated Desktop"):
                runner.measure_on_authenticated_screen(rfb, evidence, runner.KEYSYMS["tab"], (0, 0, 1, 1), 1)
        evidence.record_capture("desktop")
        with self.subTest("during new credential entry"):
            evidence.text_entered("password")
            with self.assertRaisesRegex(runner.RunnerError, "authenticated Desktop"):
                runner.measure_on_authenticated_screen(rfb, evidence, runner.KEYSYMS["tab"], (0, 0, 1, 1), 1)
        self.assertEqual(rfb.capture_calls, 0)
        self.assertEqual(rfb.measure_calls, 0)

    def test_measurement_is_enabled_only_after_operator_confirms_authenticated_desktop(self) -> None:
        class FakeRfb:
            width = 1
            height = 1

            def __init__(self) -> None:
                self.capture_calls = 0
                self.measure_calls = 0

            def capture_full(self, timeout: float) -> runner.CapturedFrame:
                self.capture_calls += 1
                return runner.CapturedFrame(1, 1, bytes((1, 2, 3)))

            def capture_no_input_control(
                self,
                baseline_frame: runner.CapturedFrame,
                target_region: tuple[int, int, int, int],
                **kwargs: object,
            ) -> runner.NoInputControlObservation:
                return quiet_no_input_control(baseline_frame, target_region)

            def measure_key_to_incremental_update(self, keysym: int, **kwargs: object) -> runner.DisplayLatencySample:
                self.measure_calls += 1
                self.assert_baseline = kwargs["baseline_frame"]
                return runner.DisplayLatencySample(
                    "candidate", 10, 15, None, 1,
                    input_send_completed_monotonic_ns=12,
                    candidate_latency_ns=5,
                )

        rfb = FakeRfb()
        evidence = runner.EvidenceTracker()
        evidence.record_capture("boot_screen")
        evidence.text_entered("username")
        evidence.text_entered("password")
        evidence.submit("login")
        evidence.record_capture("login")
        desktop_png_sha = desktop_digest(bytes((1, 2, 3)))
        evidence.record_capture("desktop", image_sha256=desktop_png_sha)
        self.assertFalse(evidence.can_measure())
        evidence.confirm_measurement_screen(desktop_png_sha)
        self.assertTrue(evidence.can_measure())
        baseline, sample = runner.measure_on_authenticated_screen(
            rfb,
            evidence,
            runner.KEYSYMS["tab"],
            (0, 0, 1, 1),
            1,
        )
        self.assertEqual(baseline, rfb.assert_baseline)
        self.assertEqual(sample.status, "candidate")
        self.assertEqual((rfb.capture_calls, rfb.measure_calls), (1, 1))
        self.assertTrue(evidence.keyboard_input_seen)
        self.assertFalse(evidence.can_measure())
        with self.assertRaisesRegex(runner.RunnerError, "authenticated Desktop"):
            runner.measure_on_authenticated_screen(rfb, evidence, runner.KEYSYMS["tab"], (0, 0, 1, 1), 1)
        self.assertEqual((rfb.capture_calls, rfb.measure_calls), (1, 1))
        with self.assertRaisesRegex(runner.RunnerError, "latest authenticated Desktop image"):
            evidence.confirm_measurement_screen(desktop_png_sha)

    def test_overall_deadline_after_baseline_prevents_a_late_measured_key(self) -> None:
        class FakeRfb:
            width = 1
            height = 1

            def __init__(self) -> None:
                self.now = 0.0
                self.measure_calls = 0

            def capture_full(self, timeout: float) -> runner.CapturedFrame:
                self.now += timeout + 0.1
                return runner.CapturedFrame(1, 1, bytes(3))

            def capture_no_input_control(
                self,
                baseline_frame: runner.CapturedFrame,
                target_region: tuple[int, int, int, int],
                **kwargs: object,
            ) -> runner.NoInputControlObservation:
                return quiet_no_input_control(baseline_frame, target_region)

            def measure_key_to_incremental_update(self, *args: object, **kwargs: object) -> runner.DisplayLatencySample:
                self.measure_calls += 1
                return runner.DisplayLatencySample("candidate", 1, 2, None, 1, candidate_latency_ns=1)

        rfb = FakeRfb()
        evidence = runner.EvidenceTracker()
        evidence.record_capture("boot_screen")
        evidence.text_entered("username")
        evidence.text_entered("password")
        evidence.submit("login")
        evidence.record_capture("login")
        desktop_png_sha = desktop_digest(bytes(3))
        evidence.record_capture("desktop", image_sha256=desktop_png_sha)
        evidence.confirm_measurement_screen(desktop_png_sha)
        with patch.object(runner.time, "monotonic", side_effect=lambda: rfb.now):
            with self.assertRaisesRegex(runner.RunnerError, "before the measured key event"):
                runner.measure_on_authenticated_screen(
                    rfb,
                    evidence,
                    runner.KEYSYMS["tab"],
                    (0, 0, 1, 1),
                    2,
                    overall_deadline=1.0,
                )
        self.assertEqual(rfb.measure_calls, 0)
        self.assertFalse(evidence.keyboard_input_seen)

    def test_visual_confirmation_is_required_before_counting_a_candidate(self) -> None:
        profile_sha = "a" * 64
        observations = [
            {
                "measurement_id": "l11-7-001",
                "status": "awaiting_visual_confirmation",
                "candidate_latency_ns": 1250,
                "latency_ns": None,
                "no_input_control": {"status": "quiet"},
                "transition_profile_sha256": profile_sha,
            }
        ]
        runner.confirm_display_measurement(observations, "l11-7-001", decision="yes")
        self.assertEqual(observations[0]["status"], "observed")
        self.assertEqual(observations[0]["latency_ns"], 1250)
        self.assertTrue(observations[0]["formal_sample_eligible"])

        rejected = [
            {
                "measurement_id": "l11-7-002",
                "status": "awaiting_visual_confirmation",
                "candidate_latency_ns": 900,
                "latency_ns": None,
                "no_input_control": {"status": "quiet"},
                "transition_profile_sha256": profile_sha,
            }
        ]
        runner.confirm_display_measurement(rejected, "l11-7-002", decision="no")
        self.assertEqual(rejected[0]["status"], "rejected_visual_change")
        self.assertIsNone(rejected[0]["latency_ns"])

        uncertain = [
            {
                "measurement_id": "l11-7-003",
                "status": "awaiting_visual_confirmation",
                "candidate_latency_ns": 700,
                "latency_ns": None,
                "no_input_control": {"status": "quiet"},
                "transition_profile_sha256": profile_sha,
            }
        ]
        runner.confirm_display_measurement(uncertain, "l11-7-003", decision="unsure")
        self.assertEqual(uncertain[0]["status"], "unconfirmed")
        self.assertIsNone(uncertain[0]["latency_ns"])
        self.assertEqual(runner.summarize_display_measurements(uncertain)["observed_count"], 0)

        unconfirmed = [
            {
                "measurement_id": "l11-7-004",
                "status": "awaiting_visual_confirmation",
                "candidate_latency_ns": 700,
                "latency_ns": None,
            }
        ]
        self.assertEqual(runner.finalize_unconfirmed_measurements(unconfirmed), ["l11-7-004"])
        self.assertEqual(unconfirmed[0]["status"], "unconfirmed")
        self.assertEqual(runner.summarize_display_measurements(unconfirmed)["observed_count"], 0)

    def test_visual_confirmation_rejects_candidates_without_quiet_control_or_profile_pin(self) -> None:
        for control, profile in (
            ({"status": "pre_input_activity"}, "a" * 64),
            ({"status": "quiet"}, None),
        ):
            with self.subTest(control=control, profile=profile):
                observations = [
                    {
                        "measurement_id": "l11-7-guard",
                        "status": "awaiting_visual_confirmation",
                        "candidate_latency_ns": 10,
                        "no_input_control": control,
                        "transition_profile_sha256": profile,
                    }
                ]
                with self.assertRaisesRegex(runner.RunnerError, "quiet no-input control"):
                    runner.confirm_display_measurement(observations, "l11-7-guard", decision="yes")
                self.assertEqual(observations[0]["status"], "awaiting_visual_confirmation")
                self.assertIsNone(observations[0].get("latency_ns"))

    def test_full_capture_is_denied_until_submission_and_ordered_through_logout(self) -> None:
        evidence = runner.EvidenceTracker()
        self.assertTrue(evidence.can_capture("boot_screen"))
        evidence.record_capture("boot_screen")
        self.assertFalse(evidence.can_capture("login"))
        with self.assertRaises(runner.RunnerError):
            evidence.record_capture("login")
        evidence.text_entered("username")
        evidence.text_entered("password")
        evidence.submit("registration")
        self.assertTrue(evidence.can_capture("registration"))
        evidence.record_capture("registration")
        evidence.text_entered("username")
        evidence.text_entered("password")
        evidence.submit("login")
        self.assertTrue(evidence.can_capture("login"))
        evidence.record_capture("login")
        evidence.record_capture("desktop")
        for label in runner.APP_ORDER:
            self.assertTrue(evidence.can_capture(label))
            evidence.record_capture(label)
        self.assertTrue(evidence.can_capture("logout"))
        evidence.record_capture("logout")
        evidence.complete()

    def test_initial_screen_must_be_captured_before_keyboard_or_credentials(self) -> None:
        with self.subTest("keyboard input"):
            evidence = runner.EvidenceTracker()
            evidence.key_sent()
            self.assertFalse(evidence.can_capture("boot_screen"))
            with self.assertRaisesRegex(runner.RunnerError, "current UI stage"):
                evidence.record_capture("boot_screen")

        with self.subTest("credential input"):
            evidence = runner.EvidenceTracker()
            evidence.text_entered("username")
            self.assertFalse(evidence.can_capture("boot_screen"))
            with self.assertRaisesRegex(runner.RunnerError, "current UI stage"):
                evidence.record_capture("boot_screen")

    def test_credential_submission_requires_initial_screen_capture(self) -> None:
        evidence = runner.EvidenceTracker()
        evidence.text_entered("username")
        evidence.text_entered("password")
        with self.assertRaisesRegex(runner.RunnerError, "initial boot screen"):
            evidence.submit("login")

    def test_typing_new_credentials_closes_the_capture_gate_again(self) -> None:
        evidence = runner.EvidenceTracker()
        evidence.record_capture("boot_screen")
        evidence.text_entered("username")
        evidence.text_entered("password")
        evidence.submit("login")
        self.assertTrue(evidence.can_capture("login"))
        evidence.text_entered("password")
        self.assertFalse(evidence.can_capture("login"))

    def test_password_only_unlock_preserves_two_field_login_and_hidden_capture_gate(self) -> None:
        evidence = runner.EvidenceTracker()
        evidence.record_capture("boot_screen")
        evidence.text_entered("username")
        evidence.text_entered("password")
        evidence.submit("registration")
        evidence.record_capture("registration")
        self.assertTrue(evidence.can_capture("unlock"))
        evidence.record_capture("unlock")
        evidence.text_entered("password")
        self.assertFalse(evidence.can_capture("unlock"))
        with self.assertRaisesRegex(runner.RunnerError, "username and password"):
            evidence.submit("login")
        evidence.submit("unlock")
        self.assertTrue(evidence.can_capture("login"))
        evidence.record_capture("login")
        evidence.record_capture("desktop")
        evidence.begin_run12()
        evidence.record_capture("notes")
        self.assertTrue(evidence.can_send_application_test_text())

    def test_language_selection_registration_unlock_and_settings_capture_order(self) -> None:
        evidence = runner.EvidenceTracker()
        self.assertTrue(evidence.can_capture("boot_screen"))
        evidence.record_capture("boot_screen")

        for key_name in ("down", "enter"):
            self.assertIn(key_name, runner.KEYSYMS)
            evidence.key_sent()
        self.assertFalse(evidence.can_capture("registration"))
        with self.assertRaisesRegex(runner.RunnerError, "current UI stage"):
            evidence.record_capture("registration")

        for field in ("username", "password", "confirm"):
            evidence.text_entered(field)
        evidence.submit("registration")
        self.assertTrue(evidence.can_capture("registration"))
        evidence.record_capture("registration")
        self.assertTrue(evidence.can_capture("unlock"))
        evidence.record_capture("unlock")

        evidence.text_entered("password")
        evidence.submit("unlock")
        self.assertTrue(evidence.can_capture("login"))
        evidence.record_capture("login")
        evidence.record_capture("desktop")

        with self.assertRaisesRegex(runner.RunnerError, "current UI stage"):
            evidence.record_capture("settings")
        for label in ("notes", "files"):
            self.assertTrue(evidence.can_capture(label))
            evidence.record_capture(label)
        self.assertTrue(evidence.can_capture("settings"))
        evidence.record_capture("settings")

    def test_run12_notes_calendar_relogin_readback_files_settings_final_signout_order(self) -> None:
        evidence = runner.EvidenceTracker()
        evidence.record_capture("boot_screen")
        evidence.text_entered("username")
        evidence.text_entered("password")
        evidence.submit("registration")
        evidence.record_capture("registration")
        evidence.record_capture("unlock")
        evidence.text_entered("password")
        evidence.submit("unlock")
        evidence.record_capture("login")
        evidence.record_capture("desktop")
        evidence.begin_run12()

        for label in ("calendar", "files", "settings"):
            with self.subTest(out_of_scope_capture=label), self.assertRaisesRegex(
                runner.RunnerError, "current UI stage"
            ):
                evidence.record_capture(label)
        evidence.record_capture("notes")
        evidence.record_capture("calendar")
        self.assertTrue(evidence.can_capture("logout"))
        evidence.record_capture("logout")
        self.assertFalse(evidence.can_send_application_test_text())
        self.assertTrue(evidence.can_capture("relogin_unlock"))
        evidence.record_capture("relogin_unlock")
        evidence.text_entered("password")
        self.assertFalse(evidence.can_capture("relogin_unlock"))
        with self.assertRaisesRegex(runner.RunnerError, "password-only"):
            evidence.submit("unlock")
        evidence.submit("relogin")
        self.assertFalse(evidence.can_send_application_test_text())
        evidence.record_capture("relogin")
        evidence.record_capture("desktop_relogin")
        with self.assertRaisesRegex(runner.RunnerError, "current UI stage"):
            evidence.record_capture("calendar_readback")
        with self.assertRaisesRegex(runner.RunnerError, "current UI stage"):
            evidence.record_capture("files")
        with self.assertRaisesRegex(runner.RunnerError, "current UI stage"):
            evidence.record_capture("settings")
        with self.assertRaisesRegex(runner.RunnerError, "run12 complete"):
            evidence.complete()
        evidence.record_capture("notes_readback")
        with self.assertRaisesRegex(runner.RunnerError, "current UI stage"):
            evidence.record_capture("settings")
        evidence.record_capture("calendar_readback")
        evidence.record_capture("files")
        with self.assertRaisesRegex(runner.RunnerError, "current UI stage"):
            evidence.record_capture("logout_after_apps")
        evidence.record_capture("settings")
        with self.assertRaisesRegex(runner.RunnerError, "run12 complete"):
            evidence.complete()
        self.assertIn("logout_after_apps", runner.SENSITIVE_CAPTURE_LABELS)
        evidence.record_capture("logout_after_apps")
        self.assertFalse(evidence.can_send_application_test_text())
        evidence.complete()
        self.assertEqual(
            evidence.captures,
            [
                "boot_screen",
                "registration",
                "unlock",
                "login",
                "desktop",
                "notes",
                "calendar",
                "logout",
                "relogin_unlock",
                "relogin",
                "desktop_relogin",
                "notes_readback",
                "calendar_readback",
                "files",
                "settings",
                "logout_after_apps",
            ],
        )

    def test_run12_files_settings_save_full_frames_only_after_both_readbacks(self) -> None:
        evidence = runner.EvidenceTracker()
        evidence.record_capture("boot_screen")
        evidence.text_entered("username")
        evidence.text_entered("password")
        evidence.submit("registration")
        evidence.record_capture("registration")
        evidence.record_capture("unlock")
        evidence.text_entered("password")
        evidence.submit("unlock")
        evidence.record_capture("login")
        evidence.record_capture("desktop")
        evidence.begin_run12()
        evidence.record_capture("notes")
        evidence.record_capture("calendar")
        evidence.record_capture("logout")
        evidence.record_capture("relogin_unlock")
        evidence.text_entered("password")
        evidence.submit("relogin")
        evidence.record_capture("relogin")
        evidence.record_capture("desktop_relogin")

        self.assertTrue(evidence.can_capture("notes_readback"))
        for label in ("calendar_readback", "files", "settings"):
            with self.subTest(early_capture=label), self.assertRaisesRegex(
                runner.RunnerError, "current UI stage"
            ):
                evidence.record_capture(label)
        evidence.record_capture("notes_readback")
        for label in ("files", "settings"):
            with self.subTest(readback_incomplete=label), self.assertRaisesRegex(
                runner.RunnerError, "current UI stage"
            ):
                evidence.record_capture(label)
        evidence.record_capture("calendar_readback")

        frame = runner.CapturedFrame(2, 1, b"\x10\x20\x30\x40\x50\x60")
        with tempfile.TemporaryDirectory() as temporary:
            captures_dir = Path(temporary) / "captures"
            captures_dir.mkdir()
            for index, label in enumerate(("files", "settings"), start=1):
                with self.subTest(post_readback_capture=label):
                    self.assertTrue(evidence.can_capture(label))
                    evidence.record_capture(label)
                    entry = runner._capture_evidence_record(
                        captures_dir,
                        label,
                        frame,
                        index=index,
                        host_monotonic_seconds=float(index),
                    )
                    image_path = Path(entry["path"])
                    self.assertTrue(entry["image_saved"])
                    self.assertTrue(entry["complete_full_frame"])
                    self.assertEqual(entry["label"], label)
                    self.assertTrue(image_path.is_file())
                    self.assertTrue(image_path.read_bytes().startswith(b"\x89PNG\r\n\x1a\n"))
                    self.assertEqual(
                        entry["sha256"],
                        hashlib.sha256(image_path.read_bytes()).hexdigest(),
                    )

            self.assertTrue(evidence.can_capture("logout_after_apps"))
            evidence.record_capture("logout_after_apps")
            with patch.object(runner, "png_bytes", side_effect=AssertionError("final signout frame encoded")), patch.object(
                runner, "_write_new", side_effect=AssertionError("final signout frame stored")
            ):
                final_entry = runner._capture_evidence_record(
                    captures_dir,
                    "logout_after_apps",
                    frame,
                    index=3,
                    host_monotonic_seconds=3.0,
                )
            self.assertFalse(final_entry["image_saved"])
            self.assertFalse({"path", "sha256", "bytes", "rgb", "pixels"} & set(final_entry))
            self.assertEqual(sorted(path.name for path in captures_dir.iterdir()), ["01-files.png", "02-settings.png"])

        evidence.complete()

    def test_app_test_text_uses_ascii_key_events_after_authenticated_app_capture(self) -> None:
        evidence = authenticated_evidence()
        self.assertFalse(evidence.can_send_application_test_text())
        evidence.record_capture("notes")
        self.assertTrue(evidence.can_send_application_test_text())

        class FakeRfb:
            def __init__(self) -> None:
                self.keysyms: list[int] = []

            def tap(self, keysym: int, delay_seconds: float = 0.05) -> None:
                self.keysyms.append(keysym)

        rfb = FakeRfb()
        with patch.object(runner, "owned_loopback_listener", return_value=True):
            count = runner.send_application_test_text(
                rfb,
                evidence,
                "note91",
                qemu_pid=123,
                deadline=time.monotonic() + 2,
            )

        self.assertEqual(count, 6)
        self.assertEqual(rfb.keysyms, [ord(char) for char in "note91"])
        self.assertFalse(evidence.can_send_application_test_text())
        self.assertTrue(evidence.keyboard_input_seen)

    def test_app_test_text_is_disarmed_by_navigation_and_credentials(self) -> None:
        evidence = authenticated_evidence()
        evidence.record_capture("notes")
        self.assertTrue(evidence.can_send_application_test_text())
        evidence.key_sent()
        self.assertFalse(evidence.can_send_application_test_text())
        evidence.record_capture("notes")
        self.assertTrue(evidence.can_send_application_test_text())
        evidence.text_entered("password")
        self.assertFalse(evidence.can_send_application_test_text())
        with self.assertRaisesRegex(runner.RunnerError, "authenticated app screen"):
            runner.send_application_test_text(
                object(),
                evidence,
                "body91",
                qemu_pid=123,
                deadline=time.monotonic() + 2,
            )

    def test_app_test_text_requires_login_and_desktop_captures_for_current_login(self) -> None:
        evidence = authenticated_evidence()
        evidence.record_capture("notes")
        self.assertTrue(evidence.can_send_application_test_text())

        evidence.text_entered("username")
        evidence.text_entered("password")
        evidence.submit("login")
        evidence.record_capture("notes")
        self.assertFalse(evidence.can_send_application_test_text())

        evidence.record_capture("login")
        evidence.record_capture("desktop")
        evidence.record_capture("notes")
        self.assertTrue(evidence.can_send_application_test_text())

    def test_app_test_text_parser_accepts_only_bounded_ascii_alphanumeric_and_spaces(self) -> None:
        self.assertEqual(runner.parse_application_test_text_command('app-test-text "plan 91"'), "plan 91")
        for command in (
            'app-test-text "password!"',
            'app-test-text "two words\\nnext"',
            'app-test-text "メモ"',
            'app-test-text 123',
        ):
            with self.subTest(command=command):
                with self.assertRaises(runner.RunnerError):
                    runner.parse_application_test_text_command(command)

    def test_board_requires_selected_slot_and_exact_candidate_start_permission(self) -> None:
        with self.assertRaisesRegex(runner.RunnerError, "slot 1 assigned"):
            runner.validate_board_authorization("QEMU 枠1：空き｜QEMU 枠2：空き\n")
        with self.assertRaisesRegex(runner.RunnerError, "explicitly authorize"):
            runner.validate_board_authorization("QEMU 枠1：SDK/QEMU｜QEMU 枠2：空き\n枠1 reservation only\n")
        runner.validate_board_authorization(
            "QEMU 枠1：SDK/QEMU｜QEMU 枠2：空き\n"
            f"{runner.CANDIDATE_SOURCE} 枠1 起動許可\n"
        )
        with self.assertRaisesRegex(runner.RunnerError, "slot 2 assigned"):
            runner.validate_board_authorization(
                "QEMU 枠1：空き｜QEMU 枠2：空き\n"
                f"{runner.CANDIDATE_SOURCE} 枠2 起動許可\n",
                slot=2,
            )
        with self.assertRaisesRegex(runner.RunnerError, "explicitly authorize.*slot 2"):
            runner.validate_board_authorization(
                "QEMU 枠1：SDK/QEMU｜QEMU 枠2：SDK/QEMU\n"
                f"{runner.CANDIDATE_SOURCE} 枠1 起動許可\n",
                slot=2,
            )
        runner.validate_board_authorization(
            "QEMU 枠1：SDK/QEMU｜QEMU 枠2：SDK/QEMU\n"
            f"{runner.CANDIDATE_SOURCE} 枠2 起動許可\n",
            slot=2,
        )

    def test_lsof_parser_requires_exact_listener_owned_by_qemu_pid(self) -> None:
        self.assertEqual(
            runner._listener_names("p123\nf12\nn127.0.0.1:5968\n", 123),
            ["127.0.0.1:5968"],
        )
        with self.assertRaisesRegex(runner.RunnerError, "not bound to the QEMU child"):
            runner._listener_names("p124\nf12\nn127.0.0.1:5968\n", 123)
        completed = runner.subprocess.CompletedProcess(
            ["lsof"], 0, "p123\nf12\nn127.0.0.1:5968\n", ""
        )
        with patch.object(runner.subprocess, "run", return_value=completed) as lsof_run:
            self.assertTrue(runner.owned_loopback_listener(123, 5968, timeout=0.04))
        self.assertEqual(lsof_run.call_args.kwargs["timeout"], 0.04)

    def test_run_child_contract_is_bounded_and_uses_operator_stop(self) -> None:
        command = runner.child_runner_argv(["/qemu", "-nic", "none"], Path("/tmp/serial.raw"), Path("/tmp/qemu.log"))
        self.assertIn("operator-stop", command)
        self.assertIn("600", command)
        self.assertNotIn("--qmp-socket", command)
        self.assertEqual(command[command.index("--") + 1 :], ["/qemu", "-nic", "none"])

    def test_hidden_input_obeys_the_absolute_run_deadline(self) -> None:
        with patch.object(runner.getpass, "getpass", side_effect=lambda _prompt: time.sleep(2)):
            with self.assertRaisesRegex(runner.RunnerError, "input deadline expired"):
                runner.hidden_input("hidden: ", time.monotonic() + 0.05)

    def test_qemu_argv_pins_ro_system_rw_data_and_loopback_display(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            qemu = Path("/opt/qemu")
            staged = {
                "kernel": {"path": (directory / "kernel").as_posix()},
                "initramfs": {"path": (directory / "cpio").as_posix()},
                "system": {"path": (directory / "system").as_posix()},
                "data": {"path": (directory / "data").as_posix()},
            }
            argv = runner.qemu_argv(qemu, staged, directory)
            runner.validate_qemu_argv(argv, qemu=qemu, output_dir=directory)
            self.assertEqual(argv[argv.index("-machine") + 1], "q35")
            self.assertEqual(argv[argv.index("-display") + 1], "vnc=127.0.0.1:68,ipv4=on,ipv6=off")
            devices = [argv[index + 1] for index, value in enumerate(argv[:-1]) if value == "-device"]
            self.assertEqual(devices[:2], ["virtio-blk-pci,drive=systemdisk", "virtio-blk-pci,drive=datadisk"])
            self.assertIn("readonly=on", argv[argv.index("-drive") + 1])
            unsupported_readonly = list(argv)
            unsupported_readonly[unsupported_readonly.index("-device") + 1] += ",readonly=on"
            with self.assertRaisesRegex(runner.RunnerError, "fixed virtio devices"):
                runner.validate_qemu_argv(unsupported_readonly, qemu=qemu, output_dir=directory)
            with self.assertRaisesRegex(runner.RunnerError, "no QMP"):
                runner.validate_qemu_argv(argv + ["-qmp", "unix:/tmp/qmp"], qemu=qemu, output_dir=directory)
            changed = list(argv)
            changed[changed.index("-nic") + 1] = "user"
            with self.assertRaisesRegex(runner.RunnerError, "disable all network"):
                runner.validate_qemu_argv(changed, qemu=qemu, output_dir=directory)

    def test_serial_secret_redaction_removes_raw_temporary_and_writes_private_log(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            raw = root / "serial.raw.tmp"
            final = root / "serial.log"
            raw.write_bytes(b"boot user=alice\n")
            os.chmod(raw, 0o600)
            digest, size, redacted, raw_size, truncated, _ = runner._redact_and_store_serial(raw, final, ["alice"])
            content = final.read_bytes()
            self.assertNotIn(b"alice", content)
            self.assertEqual(redacted, 1)
            self.assertEqual(size, len(content))
            self.assertEqual(raw_size, len(b"boot user=alice\n"))
            self.assertFalse(truncated)
            self.assertEqual(digest, hashlib.sha256(content).hexdigest())
            self.assertFalse(raw.exists())
            self.assertEqual(final.stat().st_mode & 0o777, 0o600)

    def test_oversized_serial_is_private_truncated_and_marked(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            raw = root / "serial.raw.tmp"
            final = root / "serial.log"
            raw.write_bytes(b"password=" + b"x" * (runner.MAX_SERIAL_BYTES + 32))
            os.chmod(raw, 0o600)
            digest, size, redacted, raw_size, truncated, _ = runner._redact_and_store_serial(raw, final, ["password"])
            content = final.read_bytes()
            self.assertTrue(truncated)
            self.assertEqual(raw_size, runner.MAX_SERIAL_BYTES + 41)
            self.assertEqual(size, runner.MAX_SERIAL_BYTES)
            self.assertEqual(redacted, 1)
            self.assertNotIn(b"password", content)
            self.assertEqual(digest, hashlib.sha256(content).hexdigest())
            self.assertFalse(raw.exists())


class LiveSerialReadTests(unittest.TestCase):
    def _read_with_interleaved_change(self, serial: Path, change) -> bytes:
        original_read = os.read
        changed = False

        def interleaved_read(fd: int, size: int) -> bytes:
            nonlocal changed
            chunk = original_read(fd, size)
            if chunk and not changed:
                changed = True
                change()
            return chunk

        with patch.object(runner.os, "read", side_effect=interleaved_read):
            return runner._read_serial(serial)

    def test_live_append_to_same_private_serial_is_read_as_one_snapshot(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            serial = Path(temporary) / "serial.raw.tmp"
            serial.write_bytes(b"kernel started\n")
            os.chmod(serial, 0o600)

            def append() -> None:
                with serial.open("ab") as output:
                    output.write(b"registration waiting\n")

            self.assertEqual(
                self._read_with_interleaved_change(serial, append),
                b"kernel started\nregistration waiting\n",
            )

    def test_serial_truncation_during_read_remains_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            serial = Path(temporary) / "serial.raw.tmp"
            serial.write_bytes(b"kernel started\n")
            os.chmod(serial, 0o600)

            def truncate() -> None:
                with serial.open("wb"):
                    pass

            with self.assertRaisesRegex(runner.RunnerError, "changed while being read"):
                self._read_with_interleaved_change(serial, truncate)

    def test_serial_path_replacement_during_read_remains_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            serial = root / "serial.raw.tmp"
            replacement = root / "replacement"
            serial.write_bytes(b"kernel started\n")
            replacement.write_bytes(b"replacement data\n")
            os.chmod(serial, 0o600)
            os.chmod(replacement, 0o600)

            def replace() -> None:
                os.replace(replacement, serial)

            with self.assertRaisesRegex(runner.RunnerError, "changed while being read"):
                self._read_with_interleaved_change(serial, replace)

    def test_serial_permission_change_during_read_remains_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            serial = Path(temporary) / "serial.raw.tmp"
            serial.write_bytes(b"kernel started\n")
            os.chmod(serial, 0o600)

            def change_permissions() -> None:
                os.chmod(serial, 0o400)

            with self.assertRaisesRegex(runner.RunnerError, "changed while being read"):
                self._read_with_interleaved_change(serial, change_permissions)

    def test_in_place_serial_rewrite_during_read_remains_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            serial = Path(temporary) / "serial.raw.tmp"
            serial.write_bytes(b"kernel started\n")
            os.chmod(serial, 0o600)

            def rewrite() -> None:
                fd = os.open(serial, os.O_WRONLY)
                try:
                    os.pwrite(fd, b"changed", 0)
                finally:
                    os.close(fd)

            with self.assertRaisesRegex(runner.RunnerError, "changed while being read"):
                self._read_with_interleaved_change(serial, rewrite)

    def test_stable_serial_identity_includes_uid_and_gid(self) -> None:
        metadata = SimpleNamespace(
            st_dev=1,
            st_ino=2,
            st_mode=0o100600,
            st_nlink=1,
            st_uid=100,
            st_gid=200,
        )
        for owner_field in ("st_uid", "st_gid"):
            fields = {
                name: getattr(metadata, name)
                for name in ("st_dev", "st_ino", "st_mode", "st_nlink", "st_uid", "st_gid")
            }
            fields[owner_field] += 1
            changed = SimpleNamespace(**fields)
            with self.subTest(owner_field=owner_field):
                self.assertNotEqual(runner._identity_stable(metadata), runner._identity_stable(changed))


class LoginPhaseTests(unittest.TestCase):
    def unlock(self, phase):
        tracker = runner.LoginTracker(phase)
        tracker.record_capture("boot_screen")
        if phase == "prepare":
            self.assertFalse(tracker.can_capture("unlock"))
            tracker.text_entered("username")
            tracker.text_entered("password")
            tracker.submit("registration")
            tracker.record_capture("registration")
        tracker.record_capture("unlock")
        with self.assertRaises(runner.RunnerError):
            tracker.text_entered("username")
        tracker.text_entered("password")
        for label in (*runner.CAPTURE_ORDER, "unlock", "registration"):
            self.assertFalse(tracker.can_capture(label))
        tracker.submit("unlock")
        return tracker

    def test_only_current_confirmed_desktop_can_finish(self):
        for phase in ("prepare", "cold_boot", "same_data_reboot"):
            tracker = self.unlock(phase)
            with self.assertRaises(runner.RunnerError):
                tracker.begin_run12()
            self.assertFalse(tracker.can_capture("logout"))
            tracker.record_capture("desktop", image_sha256="a"*64)
            with self.assertRaises(runner.RunnerError):
                tracker.confirm_measurement_screen("b"*64)
            tracker.confirm_measurement_screen("a"*64)
            self.assertFalse(tracker.can_capture("notes"))
            self.assertFalse(tracker.can_capture("logout"))
            with self.assertRaises(runner.RunnerError):
                tracker.check_key("enter")
            tracker.navigation_sent("up")
            self.assertFalse(tracker.can_capture("logout"))
            tracker.navigation_sent("enter")
            with self.assertRaises(runner.RunnerError):
                tracker.complete()
            tracker.record_capture("logout")
            tracker.complete()
            self.assertFalse(tracker.can_capture("desktop"))
            with self.assertRaises(runner.RunnerError):
                tracker.text_entered("password")

    def test_reject_other_generation_and_repeated_submit(self):
        tracker = self.unlock("cold_boot")
        with self.assertRaises(runner.RunnerError):
            tracker.submit("unlock")
        tracker.record_capture("desktop", image_sha256="a"*64)
        tracker.auth_context_generation += 1
        with self.assertRaises(runner.RunnerError):
            tracker.confirm_measurement_screen("a"*64)

    def test_login_timing_uses_receive_boundary_not_png_or_confirmation(self):
        for phase in ("prepare", "cold_boot", "same_data_reboot"):
            tracker = self.unlock(phase)
            tracker.sent_ns = 100
            tracker.serial_ns = 150
            tracker.received_ns = 260
            tracker.record_capture("desktop", image_sha256="a"*64)
            self.assertIsNone(tracker.observation()["elapsed_ns"])
            tracker.confirm_measurement_screen("a"*64)
            with self.assertRaises(runner.RunnerError):
                tracker.check_key("enter")
            tracker.navigation_sent("up")
            self.assertFalse(tracker.can_capture("logout"))
            tracker.navigation_sent("enter")
            tracker.record_capture("logout")
            self.assertEqual(tracker.observation()["elapsed_ns"], None if phase == "prepare" else 160)
            self.assertFalse(tracker.observation()["usability_verified"])

    def test_registration_and_password_only_stay_separate(self):
        for phase in ("prepare", "cold_boot"):
            tracker = runner.LoginTracker(phase)
            tracker.record_capture("boot_screen")
            with self.assertRaises(runner.RunnerError):
                tracker.submit("unlock")
            if phase == "cold_boot":
                with self.assertRaises(runner.RunnerError):
                    tracker.text_entered("password")
                self.assertFalse(tracker.can_capture("registration"))


    def test_automatic_first_desktop_and_state_only_logout(self):
        desktop = runner.CapturedFrame(640, 480, b"abc" * (640*480), 300)
        empty = runner.CapturedFrame(640, 480, b"def" * (640*480), 50)
        title = runner.CapturedFrame(640, 20, b"def" * (640*20))
        title_sha = hashlib.sha256(runner.png_bytes(title)).hexdigest()
        digest = hashlib.sha256(runner.png_bytes(desktop)).hexdigest()
        markers = (b"nagi-init: release Login session committed\r\n"
                   b"nagi-init: release Desktop initial frame committed\r\n")
        for phase in ("prepare", "cold_boot", "same_data_reboot"):
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                (root / "captures").mkdir()
                commands = ["capture boot_screen"]
                if phase == "prepare":
                    commands += ["type username", "key Tab", "type password", "submit registration",
                                 "capture registration"]
                commands += ["capture unlock", "type password", "submit unlock",
                             "confirm-measurement-screen " + digest, "key Up", "key Enter",
                             "capture logout", "complete"]
                tracker = runner.LoginTracker(phase)
                frames = []
                serial = root / "serial.raw.tmp"
                serial.touch()
                keys = []
                def enter(key):
                    sent = time.monotonic_ns()
                    keys.append(key)
                    serial.write_bytes(markers)
                    return sent
                images = iter([empty] * (3 if phase == "prepare" else 2) + [desktop, empty])
                rfb = SimpleNamespace(key=enter, tap=lambda *a, **kw: None, capture_full=lambda timeout: next(images))
                with (patch.object(runner, "LOGIN_DESKTOP_PNG", {digest}),
                      patch.object(runner, "UNLOCK_HEADING_PNG", title_sha),
                      patch.object(runner.sys, "stdin") as tty,
                      patch.object(runner.selectors, "DefaultSelector") as selector,
                      patch.object(runner, "owned_loopback_listener", return_value=True),
                      patch.object(runner, "hidden_input", return_value="hidden-synthetic"),
                      patch.object(runner.time, "monotonic_ns", side_effect=[100, 200]),
                      patch("builtins.print")):
                    tty.readline.side_effect = commands
                    selector.return_value.select.return_value = [True]
                    runner._interactive_commands(root, rfb, tracker, [], frames, [],
                                                 SimpleNamespace(poll=lambda: None), 1, time.monotonic()+5)
                self.assertEqual(keys, [runner.KEYSYMS["enter"]])
                self.assertEqual([f["label"] for f in frames if f["image_saved"]], ["desktop"])
                self.assertEqual(len(list((root / "captures").iterdir())), 1)
                self.assertNotIn("hidden-synthetic", (root / "events.jsonl").read_text())
                self.assertEqual(tracker.observation()["elapsed_ns"], None if phase == "prepare" else 200)

    def test_stale_unlock_or_unchanged_desktop_rejected_before_storage(self):
        tracker = self.unlock("cold_boot")
        empty = runner.CapturedFrame(640, 480, b"def" * (640*480))
        desktop = runner.CapturedFrame(640, 480, b"abc" * (640*480))
        title = runner.CapturedFrame(640, 20, b"def" * (640*20))
        with (patch.object(runner, "UNLOCK_HEADING_PNG", hashlib.sha256(runner.png_bytes(title)).hexdigest()),
              patch.object(runner, "_write_new") as write):
            tracker.check_frame("unlock", empty)
            for label, stale in (("desktop", empty), ("logout", desktop),
                                 ("logout", runner.replace(empty, rgb=empty.rgb[:-1]+b"x"))):
                with self.assertRaises(runner.RunnerError):
                    tracker.check_frame(label, stale)
            write.assert_not_called()
            with self.assertRaises(runner.RunnerError):
                tracker.complete()

    def test_missing_stale_or_reversed_serial_cannot_count(self):
        login = b"nagi-init: release Login session committed\n"
        desktop = b"nagi-init: release Desktop initial frame committed\n"
        for before, after in [(login, login+desktop), (b"", desktop+login), (b"", login+desktop[:-1])]:
            tracker = self.unlock("cold_boot")
            with (patch.object(runner, "_read_serial", side_effect=[before, after]),
                  patch.object(runner.time, "sleep"),
                  patch.object(runner, "RfbSession") as rfb,
                  patch.object(runner.subprocess, "Popen") as child):
                child.poll.side_effect = [None, None, 0]
                with self.assertRaises(runner.RunnerError):
                    runner._unlock_desktop(tracker, rfb, Path("unused"), child, 1, time.monotonic()+5)
                rfb.capture_full.assert_not_called()
                self.assertIsNone(tracker.observation()["elapsed_ns"])

    def test_pinned_phase_and_reaped_data_chain(self):
        with tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp).resolve()
            data = d / "data.raw"
            data.write_bytes(b"registered")
            data.chmod(0o600)
            frozen = runner._freeze_login_data(d)
            self.assertEqual(data.stat().st_mode & 0o777, 0o400)
            prior = dict(status="PASS", flow_mode="l11_7_login", slot=2, qemu_started=True,
                         candidate_source_commit=runner.CANDIDATE_SOURCE, kernel_sha256=runner.KERNEL_SHA256,
                         initramfs_sha256=runner.CPIO_SHA256, system_sha256=runner.SYSTEM_SHA256,
                         data_filesystem_uuid="fixed", post_data=frozen, child_runner_exit=0,
                         stop_reason="operator_logout_complete", serial_truncated=False, serial_sha256="a"*64,
                         qemu_child_reaped_by_runner=True, qemu_child_exit=0,
                         l11_7=dict(phase="cold_boot", pair=2, generation=1),
                         child_runner_result=dict(operator_stopped=True, stop_reason="operator_complete",
                                                  qemu_exit=0, timed_out=False, cancelled=False),
                         login_observation=dict(confirmed_desktop_sha256=next(iter(runner.LOGIN_DESKTOP_PNG))),
                         captures=[dict(label="logout", complete_full_frame=True, screen_confirmation="operator_confirmed_empty_form",
                                        image_saved=False)])
            digest, _ = runner._write_final_run_receipt(d, prior)
            pin = dict(path=str(d / "run-receipt.json"), sha256=digest)
            phase = dict(phase="same_data_reboot", pair=2, generation=2,
                         previous_run=pin, data_sha256=frozen["sha256"])
            source = dict(approved_scope="l11_7_login", l11_7=phase,
                          inputs=dict(data=dict(bytes=frozen["bytes"])), filesystem_uuid="fixed")
            self.assertEqual(runner._login_data(source, runner._login_input(source)), frozen)
            for change in (dict(pair=1), dict(generation=1), dict(data_sha256="a"*64),
                           dict(previous_run=dict(pin, sha256="b"*64)), dict(pair=True)):
                with self.assertRaises(runner.RunnerError):
                    runner._login_data(source, runner._login_input(dict(source, l11_7=dict(phase, **change))))
            for change in (dict(qemu_child_reaped_by_runner=False), dict(child_runner_exit=1),
                           dict(child_runner_exit=False),
                           dict(child_runner_result=dict(prior["child_runner_result"], timed_out=True))):
                with self.subTest(fields=change):
                    self.assertFalse(runner._login_retired(dict(prior, **change)))
            for outer, inner in ((-9, -9), (1, 1), (-15, -15), (0, -9), (1, 0),
                                 (False, 0), (0, False), (None, 0), (0, None)):
                invalid = dict(prior, qemu_child_exit=outer,
                               child_runner_result=dict(prior["child_runner_result"], qemu_exit=inner))
                with self.subTest(outer=outer, inner=inner):
                    self.assertFalse(runner._login_retired(invalid))
                with (self.subTest(reuse=(outer, inner)),
                      patch.object(runner, "_read_bytes", return_value=runner._canonical_json(invalid)),
                      self.assertRaisesRegex(runner.RunnerError, "retirement")):
                    runner._login_data(source, phase)
            data.chmod(0o600)
            with self.assertRaises(runner.RunnerError):
                runner._login_data(source, phase)
            with self.assertRaises(runner.RunnerError):
                runner._login_input(dict(source, approved_scope="first_boot_only"))


class ResponsivenessTests(unittest.TestCase):
    @staticmethod
    def frame(v, ns=10):
        return runner.CapturedFrame(640, 480, bytes([v, 4, 5]) * (640 * 480), ns)

    def test_scope_and_profile_are_both_pinned(self):
        phase = dict(phase="cold_boot", pair=1, generation=1, previous_run={}, data_sha256="1"*64,
                     profile=runner.RESPONSIVENESS["schema"])
        source = dict(approved_scope="l11_7_responsiveness", l11_7=phase)
        self.assertEqual(runner._login_input(source), phase)
        for bad in [dict(source, approved_scope="l11_7_login"),
                    dict(source, l11_7=dict(phase, profile="other")),
                    dict(source, l11_7=dict(phase, phase="prepare")),
                    dict(source, l11_7=dict(phase, generation=2))]:
            with self.assertRaises(runner.RunnerError):
                runner._login_input(bad)

    def test_no_power_sample_without_matching_spawn_and_retirement(self):
        tracker = runner.ResponsivenessTracker("cold_boot")
        tracker.unlock_ns, tracker.sent_ns = 23, 40
        child = dict(qemu_spawn_pid=77, qemu_spawn_monotonic_ns=5)
        self.assertIsNone(tracker.timings(child, 77, True)["power_to_unlock_ns"])
        tracker.unlock_confirmed = True
        for pid, retired, ns in [(77, False, 5), (76, True, 5), (77, True, 24), (77, True, None)]:
            self.assertIsNone(tracker.timings(dict(child, qemu_spawn_monotonic_ns=ns), pid, retired)["power_to_unlock_ns"])
        self.assertEqual(tracker.timings(child, 77, True)["power_to_unlock_ns"], 18)

    def test_mismatched_pid_or_failed_reap_invalidates_app_timing(self):
        tracker = runner.ResponsivenessTracker("cold_boot")
        tracker.unlock_confirmed = True
        tracker.unlock_ns, tracker.sent_ns = 15, 30
        tracker.apps["notes"] = dict(enter_ns=70, received_ns=100, confirmed=True)
        child = dict(qemu_spawn_pid=14, qemu_spawn_monotonic_ns=4)
        for retired, pid in [(True, 15), (False, 14)]:
            result = tracker.timings(child, pid, retired)
            self.assertIsNone(result["power_to_unlock_ns"])
            self.assertIsNone(result["applications"]["notes"]["latency_ns"])

    def test_unconfirmed_and_pending_credentials_cannot_measure(self):
        tracker = runner.ResponsivenessTracker("same_data_reboot")
        tracker.record_capture("boot_screen")
        tracker.record_capture("unlock")
        with self.assertRaises(runner.RunnerError):
            tracker.text_entered("password")
        tracker.unlock_confirmed = True
        tracker.text_entered("password")
        self.assertFalse(tracker.can_measure())
        with self.assertRaises(runner.RunnerError):
            runner._measure_app(tracker, "notes", None, None, None, 2, 0)
        with self.assertRaises(runner.RunnerError):
            runner._observe_unlock(tracker, None, None, 0, None, [])
        with self.assertRaises(runner.RunnerError):
            tracker.check_key("enter")

    def test_no_partial_or_late_frame_and_no_duplicate_request(self):
        child = SimpleNamespace(poll=lambda: None)
        with patch.object(runner, "RfbSession") as rfb:
            rfb.capture_full.side_effect = runner.RfbUpdateTimeout("partial", response_bytes_received=1)
            with self.assertRaises(runner.RfbUpdateTimeout):
                runner._first_matching_frame(rfb, child, time.monotonic()+2, lambda _: True)
            rfb.capture_full.assert_called_once()
            rfb.capture_full.side_effect = None
            rfb.capture_full.return_value = self.frame(1, time.monotonic_ns()+10**10)
            with self.assertRaises(runner.RunnerError):
                runner._first_matching_frame(rfb, child, time.monotonic()+2, lambda _: True)

    def test_calendar_ignores_only_date_pixels(self):
        frame = self.frame(1)
        index = (149 * 640 + 231) * 3
        rgb = bytearray(frame.rgb)
        rgb[index] = 7
        changed = runner.replace(frame, rgb=bytes(rgb))
        rgb[0] = 2
        other = runner.replace(frame, rgb=bytes(rgb))
        self.assertNotEqual(runner._screen_hash(changed, "calendar"), "")
        self.assertNotEqual(runner._screen_hash(changed, "calendar"), runner._screen_hash(other, "calendar"))
        rgb[index] = 8
        self.assertEqual(runner._screen_hash(other, "calendar"),
                         runner._screen_hash(runner.replace(frame, rgb=bytes(rgb)), "calendar"))

    def test_unverified_escape_response_cannot_be_used_or_retried(self):
        tracker = runner.ResponsivenessTracker("cold_boot")
        tracker.submitted_context = "unlock"
        tracker.desktop_capture_generation = tracker.auth_context_generation
        tracker.focus_verified = True
        child = SimpleNamespace(poll=lambda: None)
        with tempfile.TemporaryDirectory() as tmp, patch.object(runner, "RfbSession") as rfb, \
                patch.object(runner, "owned_loopback_listener", return_value=True):
            root = Path(tmp)
            (root/"captures").mkdir()
            with patch.object(runner, "_first_matching_frame", side_effect=[
                    self.frame(1), self.frame(2), runner.RfbUpdateTimeout("timeout")]):
                for expected in (runner.RfbUpdateTimeout, runner.RunnerError):
                    with self.assertRaises(expected):
                        runner._measure_app(tracker, "notes", root, rfb, child, 5, time.monotonic()+3)
            self.assertEqual(rfb.key.call_count, 3)
            self.assertIsNone(tracker.timings({}, 5, False)["applications"]["notes"]["latency_ns"])

    def test_full_timing_sequence_binds_each_app_and_one_visual_focus(self):
        def png(frame):
            return hashlib.sha256(runner.png_bytes(frame)).hexdigest()

        names = list(runner.APP_RGB)
        shell = {n: self.frame(i+10) for i,n in enumerate([*names, "logout"])}
        apps = {n: self.frame(i+20) for i,n in enumerate(names)}
        # Give Calendar a nonblank variable date.
        apps["calendar"] = runner.replace(apps["calendar"], rgb=b"abcxyz" * (640*480//2))
        empty = self.frame(7)
        title = runner.CapturedFrame(640, 20, empty.rgb[640*3*170:640*3*190])
        tracker = runner.ResponsivenessTracker("same_data_reboot")
        screens = [self.frame(0), empty, shell["notes"], shell["notes"]]
        commands = ["confirm-unlock", "type password", "submit unlock",
                    "confirm-measurement-screen " + png(shell["notes"]),
                    "measure-focus", "confirm-measurement l11-7-001 yes"]
        for name in names:
            screens += [shell[name], shell[name], apps[name], shell[name]]
            commands += [f"measure-app {name}", f"confirm-app {name} {png(apps[name])} {png(shell[name])}"]
        screens += [shell["settings"], shell["logout"], empty]
        commands += ["key Down", "key Enter", "capture logout", "complete"]
        captures, display, keys = [], [], []
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "captures").mkdir()
            serial = root / "serial.raw.tmp"
            serial.touch()

            def key(k):
                sent = time.monotonic_ns()
                if not keys:
                    serial.write_bytes(b"nagi-init: release Login session committed\n"
                                       b"nagi-init: release Desktop initial frame committed\n")
                keys.append(k)
                return sent

            def capture(timeout):
                return runner.replace(screens.pop(0), completed_monotonic_ns=time.monotonic_ns())

            def measure(k, **kwargs):
                self.assertEqual(k, runner.KEYSYMS["down"])
                self.assertEqual(kwargs["target_region"], runner.FOCUS_REGION)
                end = time.monotonic_ns()
                return runner.DisplayLatencySample(
                    "candidate", end-30, end, None, 2, input_send_completed_monotonic_ns=end-25,
                    candidate_latency_ns=30, changed_pixel_count=4, target_region=runner.FOCUS_REGION,
                    updated_frame=shell["calendar"], baseline_frame=shell["notes"])

            def control(frame, region, **kwargs):
                return runner.replace(quiet_no_input_control(frame, region), frames=(frame,)*3)

            rfb = SimpleNamespace(width=640, height=480, key=key, tap=lambda *a, **kw: None,
                                  capture_full=capture, measure_key_to_incremental_update=measure,
                                  capture_no_input_control=control)
            with (patch.object(runner, "LOGIN_DESKTOP_PNG", {png(shell["notes"])}),
                  patch.object(runner, "SHELL_RGB", {n: hashlib.sha256(f.rgb).hexdigest() for n,f in shell.items()}),
                  patch.object(runner, "APP_RGB", {n: runner._screen_hash(f, n) for n,f in apps.items()}),
                  patch.object(runner, "UNLOCK_HEADING_PNG", png(title)),
                  patch.object(runner.sys, "stdin") as tty,
                  patch.object(runner.selectors, "DefaultSelector") as selector,
                  patch.object(runner, "owned_loopback_listener", return_value=True),
                  patch.object(runner, "hidden_input", return_value="hidden-synthetic"),
                  patch("builtins.print")):
                tty.readline.side_effect = commands
                selector.return_value.select.return_value = [True]
                runner._interactive_commands(root, rfb, tracker, [], captures, display,
                                             SimpleNamespace(poll=lambda: None), 12, time.monotonic()+10)
            self.assertEqual(screens, [])
            self.assertEqual(len(display), 1)
            self.assertEqual(display[0]["latency_ns"], 30)
            for line in (root / "events.jsonl").read_text().splitlines():
                event = json.loads(line)
                self.assertIsNone(event.get("latency_ns"))
                self.assertIsNone(event.get("candidate_latency_ns"))
            self.assertEqual(display[0]["phase"], "same_data_reboot")
            self.assertEqual(display[0]["transition_profile_sha256"], runner.FOCUS_PROFILE)
            self.assertEqual(list(tracker.apps), names)
            self.assertEqual(keys.count(runner.KEYSYMS["enter"]), 5)
            self.assertEqual(keys.count(runner.KEYSYMS["escape"]), 4)
            self.assertEqual([c["label"] for c in captures if c["image_saved"]], ["desktop"])
            self.assertNotIn("hidden-synthetic", (root/"events.jsonl").read_text())
            self.assertNotIn(png(empty), (root/"events.jsonl").read_text())
            for name, item in tracker.timings(dict(qemu_spawn_pid=12, qemu_spawn_monotonic_ns=1),
                                              12, True)["applications"].items():
                self.assertTrue(item["confirmed"])
                self.assertEqual(item["latency_ns"], item["received_ns"] - item["enter_ns"])
                self.assertLess(item["received_ns"], item["escape_ns"])


class InteractiveDeadlineTests(unittest.TestCase):
    def run_command(self, directory, rfb, command, values, *, remaining=1.0, secret=""):
        with (patch.object(runner.sys, "stdin") as tty,
              patch.object(runner.selectors, "DefaultSelector") as selector,
              patch.object(runner, "owned_loopback_listener", return_value=True),
              patch.object(runner, "hidden_input", return_value=secret),
              patch.object(runner.time, "monotonic", return_value=0.0) as clock,
              patch("builtins.print")):
            def read():
                clock.return_value = 1.0 - remaining
                return command
            tty.readline.side_effect = read
            selector.return_value.select.return_value = [True]
            runner._interactive_commands(directory, rfb, runner.EvidenceTracker(), values, [], [],
                                         SimpleNamespace(poll=lambda: None), 1, 1.0)

    def test_capture_checks_remaining_time_after_command_input(self):
        with tempfile.TemporaryDirectory() as tmp:
            for remaining in (-1.0, 0.0, 0.03125, 1.0):
                with self.subTest(remaining=remaining):
                    rfb = Mock()
                    rfb.capture_full.side_effect = runner.RunnerError("capture stopped")
                    with self.assertRaises(runner.RunnerError):
                        self.run_command(Path(tmp), rfb, "capture boot_screen", [], remaining=remaining)
                    if remaining <= 0:
                        rfb.capture_full.assert_not_called()
                    else:
                        rfb.capture_full.assert_called_once_with(timeout=remaining)

    def test_interrupted_send_redacts_full_value_and_partial_echo(self):
        for initial in ("a", "b"):
            with tempfile.TemporaryDirectory() as tmp:
                raw, final = Path(tmp) / "serial.raw.tmp", Path(tmp) / "serial.log"
                secret = initial + os.urandom(12).hex()
                values = []
                rfb = Mock()
                rfb.tap.side_effect = [None, None, OSError("send interrupted")]
                with self.assertRaises(OSError):
                    self.run_command(Path(tmp), rfb, "type password", values, secret=secret)
                self.assertEqual(rfb.tap.call_count, 3)
                self.assertTrue(secret in values)
                raw.write_bytes(b"boot nagi-init: startup failed\n" + secret.encode()
                                + b"\n" + secret[:2].encode() + b"\n" + secret[:3].encode())
                result = runner._redact_and_store_serial(raw, final, values)
                self.assertTrue(final.read_bytes() == b"[serial withheld: credential input interrupted]\n")
                self.assertEqual(result[-1], "nagi-init: startup failed")
                self.assertFalse(raw.exists())

    def test_credential_deadline_registers_redaction_before_first_tap(self):
        with tempfile.TemporaryDirectory() as tmp:
            values = []
            rfb = Mock()
            secret = os.urandom(12).hex()
            with self.assertRaisesRegex(runner.RunnerError, "during credential input"):
                self.run_command(Path(tmp), rfb, "type password", values, remaining=0, secret=secret)
            self.assertTrue(secret in values)
            rfb.tap.assert_not_called()


class FinalizationTests(unittest.TestCase):
    def fake_run(self, directory, *, serial=b"ok", cleanup=None, late_peer=False, interrupt=None):
        raw = directory / "serial.raw.tmp"
        command = ["synthetic"]
        child = runner.child_runner_argv(command, raw, directory / "qemu.log")
        args = SimpleNamespace(slot=2, output_dir=directory, receipt_sha256="a" * 64,
                               integration_receipt_sha256="b" * 64)
        process = Mock(returncode=0)
        process.poll.return_value = None if cleanup else 0

        def start(*args, **kwargs):
            os.write(kwargs["stdout"], b"qemu_child_started pid=42\n")
            raw.write_bytes(serial)
            return process

        def commands(root, rfb, tracker, values, captures, observations, *args):
            rfb.bind_owner.assert_called_once_with(42, runner.TIMEOUT_SECONDS)
            if late_peer:
                tracker.sent_ns, tracker.received_ns, tracker.confirmed_sha = 100, 200, "c" * 64
                observations.append(dict(status="observed", latency_ns=100, candidate_latency_ns=100))
                rfb.check_peer.side_effect = runner.RfbPeerError("unexpected shared connection")
            if interrupt:
                values.append("startup")
                signal.raise_signal(interrupt)
                self.fail("first interrupt was ignored")
            if cleanup:
                clock.return_value = runner.TIMEOUT_SECONDS + 1
                raise runner.RunnerError("observation expired")
            captures.append({"label": "logout"})
            values.append("startup")  # Redaction must not hide a late failure.
            with (directory / "supervisor.log").open("ab") as log:
                log.write(b'{"operator_stopped":true,"qemu_exit":0}\n')

        with (patch.object(runner, "OUT_ROOT", directory.parent),
              patch.object(runner, "_require_bound_inputs"),
              patch.object(runner, "_verify_prepared", return_value=(
                  {"qemu_argv_sha256": "c" * 64, "data_filesystem_uuid": "fixture",
                   "l11_7": {"phase": "cold_boot", "profile": "fixture"} if late_peer else None},
                  {"child_runner_argv": {"sha256": "d" * 64}})),
              patch.object(runner, "_validate_start_gate", return_value=({}, "e" * 64)),
              patch.object(runner, "_port_is_free", return_value=True),
              patch.object(runner, "_read_bytes", side_effect=[json.dumps(a).encode() for a in (child, command)]),
              patch.object(runner.subprocess, "Popen", side_effect=start),
              patch.object(runner, "owned_loopback_listener", return_value=True),
              patch.object(runner.RfbSession, "connect_local"),
              patch.object(runner, "_interactive_commands", side_effect=commands),
              patch.object(runner.time, "monotonic", return_value=0.0) as clock,
              patch("builtins.print")):
            process.wait.side_effect = cleanup
            return runner.run_interactive(args)

    def test_late_peer_invalidates_all_timing_without_losing_reap(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(runner, "_freeze_login_data") as freeze:
            directory = Path(tmp).resolve()
            self.fake_run(directory, late_peer=True)
            result = json.loads((directory / "run-receipt.json").read_text())
            self.assertEqual(result["status"], "INCOMPLETE")
            self.assertEqual(result["error_type"], "RfbPeerError")
            self.assertTrue(result["rfb_peer_check_failed"])
            self.assertTrue(result["qemu_child_reaped_by_runner"])
            self.assertEqual(result["rfb_access"], runner.RFB_ACCESS_CONTRACT)
            self.assertFalse(result["login_observation"])
            self.assertNotIn("responsiveness", result)
            self.assertEqual(result["l11_7_display_measurements"]["observations"], [])
            self.assertEqual(result["l11_7_display_measurements"]["formal_profiles"], [])
            freeze.assert_not_called()

    def test_final_serial_failure_blocks_pass_even_when_redacted(self):
        for marker in (b"", b"nagi-init: startup failed"):
            with self.subTest(marker=marker), tempfile.TemporaryDirectory() as tmp:
                result = self.fake_run(Path(tmp).resolve(), serial=b"boot\n" + marker)
                self.assertEqual(result["status"], "INCOMPLETE" if marker else "PASS")
                self.assertEqual(result["failure_marker"], marker.decode() or None)

    def test_language_diagnostic_cannot_succeed_with_failure_marker(self):
        result = dict(status="INCOMPLETE", language_screen_diagnostic={"status": "captured"},
                      stop_reason="language_screen_diagnostic_complete", child_runner_exit=0,
                      child_runner_result=dict(qemu_exit=0, operator_stopped=True, timed_out=False, cancelled=False),
                      qemu_child_reaped_by_runner=True, serial_truncated=False, failure_marker=None)
        with (patch.object(runner.argparse.ArgumentParser, "parse_args", return_value=SimpleNamespace(command="run")),
              patch.object(runner, "run_interactive", return_value=result)):
            self.assertEqual(runner.main(), 0)
            result["failure_marker"] = runner.FAILURE_MARKERS[0].decode()
            self.assertEqual(runner.main(), 1)

    def test_parent_signal_and_repeated_interrupts_during_reap(self):
        def unexpected(*args):
            raise AssertionError("old handler ran before finalization")

        for sig in (signal.SIGTERM, signal.SIGINT):
            with self.subTest(sig=sig), tempfile.TemporaryDirectory() as tmp:
                directory = Path(tmp).resolve()
                seen = []

                def cleanup(timeout):
                    signal.raise_signal(signal.SIGINT)
                    signal.raise_signal(signal.SIGINT)
                    signal.raise_signal(signal.SIGTERM)
                    self.assertFalse((directory / "run-receipt.json").exists())
                    seen.append(timeout)
                    return 0

                previous = {s: signal.signal(s, unexpected) for s in (signal.SIGTERM, signal.SIGINT)}
                try:
                    result = self.fake_run(directory, serial=b"startup", cleanup=cleanup, interrupt=sig)
                    for s in previous:
                        self.assertIs(signal.getsignal(s), unexpected)
                finally:
                    for s, handler in previous.items():
                        signal.signal(s, handler)
                self.assertEqual(seen, [runner.SUPERVISOR_CLEANUP_SECONDS])
                self.assertEqual(result["status"], "INCOMPLETE")
                self.assertEqual(result["stop_reason"], "operator_interrupt")
                self.assertFalse((directory / "serial.raw.tmp").exists())
                self.assertEqual((directory / "serial.log").read_bytes(), b"*******")

    def test_expired_observation_still_waits_for_owned_cleanup(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp).resolve()
            def cleanup(timeout):
                self.assertGreater(timeout, 5)
                (directory / "serial.raw.tmp").write_bytes(b"last bytes")
                return 0
            result = self.fake_run(directory, cleanup=cleanup)
            self.assertEqual(result["status"], "INCOMPLETE")
            self.assertEqual((directory / "serial.log").read_bytes(), b"last bytes")

    def test_unconfirmed_cleanup_never_finalizes_live_artifacts(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp).resolve()
            with self.assertRaisesRegex(runner.RunnerError, "cleanup"):
                self.fake_run(directory, cleanup=runner.subprocess.TimeoutExpired("synthetic", 10))
            self.assertFalse((directory / "serial.log").exists())
            self.assertFalse((directory / "run-receipt.json").exists())


class RunReceiptClassificationTests(unittest.TestCase):
    def test_guest_natural_exit_requires_clean_uncancelled_child_completion(self) -> None:
        self.assertTrue(
            runner._guest_natural_exit(
                {
                    "qemu_exit": 0,
                    "timed_out": False,
                    "cancelled": False,
                    "operator_stopped": False,
                }
            )
        )
        self.assertFalse(
            runner._guest_natural_exit(
                {
                    "qemu_exit": 0,
                    "timed_out": False,
                    "cancelled": True,
                    "cancel_signal": 15,
                    "operator_stopped": False,
                }
            )
        )
        self.assertFalse(
            runner._guest_natural_exit(
                {
                    "qemu_exit": 0,
                    "timed_out": True,
                    "cancelled": False,
                    "operator_stopped": False,
                }
            )
        )
        self.assertFalse(
            runner._guest_natural_exit(
                {
                    "qemu_exit": 0,
                    "timed_out": False,
                    "cancelled": False,
                    "operator_stopped": True,
                }
            )
        )
        self.assertFalse(runner._guest_natural_exit(None))
        for code in (False, True, None, 0.0, "0", [], {}):
            with self.subTest(code=code):
                self.assertFalse(runner._guest_natural_exit(dict(
                    qemu_exit=code, timed_out=False, cancelled=False, operator_stopped=False)))


if __name__ == "__main__":
    unittest.main()
