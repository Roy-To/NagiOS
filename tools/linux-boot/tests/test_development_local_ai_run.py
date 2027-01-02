"""Host tests for E-4 preflight and its own development QEMU inputs."""

import hashlib
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import development_local_ai_run as local_ai
from build_main_image import newc
from development_local_ai_bundle import CPIO_DESCRIPTOR, CPIO_MOUNT, DOMAIN, IMAGE_NAME
from main_image_evidence import BUNDLE_FILES
from run_main_image_flow import qemu_argv


def home_capture(*, prompt_x=12, prompt=None, prompt_rows=9, body_x=None, footer=False,
                 broken_border=False, control_x=8):
    canvas = b"\xf3\xf7\xf7"
    border = b"\x4d\x5e\x65"
    ink = b"\x19\x25\x2b"
    pixels = bytearray(canvas * (320 * 200))

    def paint(x, y, color):
        offset = 3 * (320 * y + x)
        pixels[offset:offset + 3] = color

    for x in range(8, 312):
        for y in (38, 56):
            paint(x, y, border)
    for y in range(39, 56):
        for x in (8, 311):
            paint(x, y, border)
    if broken_border:
        paint(8, 38, canvas)
    paint(8, 7, ink)
    if prompt is None:
        if prompt_x is not None:
            paint(prompt_x, 43, ink)
    else:
        band = local_ai.expected_prompt_pixels(prompt)
        for y in range(min(prompt_rows, 9)):
            for x in range(296):
                offset = (y * 296 + x) * 3
                if band[offset:offset + 3] == ink:
                    paint(12 + x, 43 + y, ink)
    paint(control_x, 183, border)
    if body_x is not None:
        paint(body_x, 66, ink)
    if footer:
        paint(32, 160, ink)
    return b"P6\n320 200\n255\n" + pixels


class LocalAiRunTests(unittest.TestCase):
    def setUp(self):
        self.enterContext(patch.object(local_ai, "kvm_available", return_value=True))
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.bundle = Path(temp.name)
        self.source = "1" * 40
        self.receipt_sha = "2" * 64
        self.media = b"model media"
        self.media_sha = hashlib.sha256(self.media).hexdigest()
        self.model = {"sha256": "3" * 64, "size_bytes": 100}
        for filename in ("kernel.bzImage", "system.raw", "data-template.raw"):
            (self.bundle / filename).write_bytes(filename.encode())
        self.system_sha = hashlib.sha256((self.bundle / "system.raw").read_bytes()).hexdigest()
        self.descriptor = {
            "generation": 1,
            "image": {"sha256": self.media_sha, "size_bytes": len(self.media)},
            "system_image_sha256": self.system_sha,
            "model": {"id": "granite_4_2_3b", "file": self.model},
            "workers": {"baseline": {"sha256": "5" * 64}, "avx2": {"sha256": "6" * 64}},
        }
        self.manifest = {
            IMAGE_NAME: self.media_sha,
            "local_ai_receipt_sha256": self.receipt_sha,
        }
        (self.bundle / IMAGE_NAME).write_bytes(self.media)
        self.write_cpio(self.descriptor)

    def write_cpio(self, descriptor):
        payload = json.dumps(descriptor).encode()
        (self.bundle / "initramfs.cpio").write_bytes(newc([
            ("init", 0o100755, b"init"),
            (CPIO_MOUNT, 0o40755, b""),
            (CPIO_DESCRIPTOR, 0o100644, payload + b"s" * 64),
        ], {}))
        self.preimage = DOMAIN + payload

    def check(self, *, pinned_preimage=None):
        self.manifest.update({
            filename: hashlib.sha256((self.bundle / filename).read_bytes()).hexdigest()
            for filename in BUNDLE_FILES
        })
        self.manifest.update(source=self.source, init=hashlib.sha256(b"init").hexdigest())
        (self.bundle / "build.json").write_text(json.dumps(self.manifest))
        return local_ai.preflight(self.bundle, self.source, self.receipt_sha,
                                  pinned_preimage or self.preimage)

    def test_preflight_binds_media_to_reviewed_receipt_and_running_system(self):
        result = self.check()
        self.assertEqual(result["artifacts"][IMAGE_NAME], self.media_sha)
        self.assertEqual(result["generation"], 1)
        self.assertEqual(result["model_sha256"], self.model["sha256"])
        self.assertEqual(result["worker_sha256"], {"baseline": "5" * 64, "avx2": "6" * 64})
        self.assertFalse(result["guest_started"])

    def test_manifest_and_descriptor_substitution_are_rejected(self):
        self.manifest["local_ai_receipt_sha256"] = "f" * 64
        with self.assertRaisesRegex(ValueError, "receipt"):
            self.check()
        self.manifest["local_ai_receipt_sha256"] = self.receipt_sha
        pinned = self.preimage
        self.write_cpio({**self.descriptor, "generation": 2})
        with self.assertRaisesRegex(ValueError, "descriptor"):
            self.check(pinned_preimage=pinned)
        self.write_cpio({**self.descriptor, "system_image_sha256": "e" * 64})
        with self.assertRaisesRegex(ValueError, "System"):
            self.check()

    def test_media_tamper_and_symlink_are_rejected(self):
        (self.bundle / IMAGE_NAME).write_bytes(self.media[::-1])
        with self.assertRaisesRegex(ValueError, "media digest"):
            self.check()
        (self.bundle / IMAGE_NAME).rename(self.bundle / "other.raw")
        (self.bundle / IMAGE_NAME).symlink_to(self.bundle / "other.raw")
        with self.assertRaises(OSError):
            self.check()

    def test_only_development_launch_uses_kvm_and_adds_a_third_readonly_disk(self):
        normal = qemu_argv(self.bundle)
        configured = local_ai.development_argv(self.bundle)
        self.assertEqual(configured[configured.index("-accel") + 1], "kvm")
        self.assertEqual(configured[configured.index("-cpu") + 1], "host")
        self.assertEqual(normal[normal.index("-accel") + 1], "tcg,thread=multi")
        normal[normal.index("-accel") + 1] = "kvm"
        normal[normal.index("-cpu") + 1] = "host"
        self.assertEqual(configured[:-4], normal)
        self.assertEqual(configured[-4:], [
            "-drive", f"if=none,file={self.bundle / IMAGE_NAME},format=raw,readonly=on,id=modeldisk",
            "-device", "virtio-blk-pci,drive=modeldisk",
        ])

    def test_recording_without_kvm_retains_a_no_start_receipt(self):
        identity = self.check()
        output = self.bundle / "no-kvm"
        env = {
            "GITHUB_ACTIONS": "true", "RUNNER_OS": "Linux", "GITHUB_EVENT_NAME": "workflow_dispatch",
            "GITHUB_RUN_ATTEMPT": "1", "GITHUB_REF": "refs/heads/main",
            "GITHUB_SHA": identity["source"],
        }
        with patch.dict(local_ai.os.environ, env, clear=True), patch.object(
            local_ai, "kvm_available", return_value=False,
        ), patch.object(local_ai, "DevelopmentGuest") as guest, patch.object(
            local_ai.shutil, "copyfile",
        ) as copy:
            result = local_ai.run_recording(self.bundle, output, identity, question_locale="ja")
        self.assertEqual(result["question_locale"], "ja")
        guest.assert_not_called()
        copy.assert_not_called()
        self.assertEqual(result["no_start_reason"], "kvm_unavailable")
        self.assertFalse(result["guest_started"])
        self.assertFalse(result["observations_complete"])
        self.assertEqual(json.loads((output / "result.json").read_text()), result)

    def test_answer_reports_only_observed_stage_timing(self):
        guest = Mock()
        guest.process.poll.return_value = None
        guest.serial = self.bundle / "serial.log"
        prefix = "NAGI_DEV_LOCAL_AI"
        guest.serial.write_text(
            f"{prefix} worker=started home_launch=1 attempt=1 worker_pid=2 media_generation=1"
            f" worker_file=engine-x86_64 worker_sha256={'0' * 64}\n"
            f"{prefix} owner=accepted home_launch=1 attempt=1\n"
            f"{prefix} owner=answer_written home_launch=1 attempt=1\n"
        )
        timings = {"worker_started_observed_ms": None, "answer_written_observed_ms": None}
        with patch.object(local_ai.time, "monotonic", side_effect=(5, 5, 5.25, 5.5)):
            local_ai.wait_home_answer(guest, 2, timings=timings, submitted_at=5)
        self.assertEqual(timings, {
            "worker_started_observed_ms": 250, "answer_written_observed_ms": 250,
        })

    def test_failure_timing_requires_a_worker_from_the_accepted_request(self):
        guest = Mock()
        guest.process.poll.return_value = None
        guest.serial = self.bundle / "serial.log"
        prefix = "NAGI_DEV_LOCAL_AI"
        request = "home_launch=1 attempt=1"
        accepted = f"{prefix} owner=accepted {request}\n"
        started = (
            f"{prefix} worker=started {request} worker_pid=2 media_generation=1"
            f" worker_file=engine-x86_64 worker_sha256={'0' * 64}\n"
        )
        failed = (
            f"{prefix} failure_stage=worker_exchange_deadline {request}\n"
            f"{prefix} owner=failed {request}\n"
        )
        cases = (
            (accepted + started + failed, 250),
            (accepted + started.replace("attempt=1", "attempt=2") + failed, None),
            (accepted + started.replace("home_launch=1", "home_launch=2") + failed, None),
            (accepted + failed + started, None),
            (accepted + accepted + started + failed, None),
        )
        for serial, expected in cases:
            with self.subTest(serial=serial):
                guest.serial.write_text(serial)
                timings = {"worker_started_observed_ms": None, "answer_written_observed_ms": None}
                with patch.object(local_ai.time, "monotonic", side_effect=(5, 5, 5.25)):
                    with self.assertRaises(local_ai.HomeRequestFailed):
                        local_ai.wait_home_answer(guest, 2, timings=timings, submitted_at=5)
                self.assertEqual(timings["worker_started_observed_ms"], expected)
                self.assertIsNone(timings["answer_written_observed_ms"])

    def test_runtime_must_observe_exact_three_disks(self):
        run = self.bundle / "run"
        observed = [
            {"device": name, "qdev": f"/pci/{name}", "inserted": {
                "file": str(path), "ro": readonly, "drv": "raw", "backing_file_depth": 0,
            }}
            for name, path, readonly in [
                ("systemdisk", self.bundle / "system.raw", True),
                ("datadisk", run / "data.raw", False),
                ("modeldisk", self.bundle / IMAGE_NAME, True),
            ]
        ]
        self.assertEqual(local_ai.require_boot_disks(observed, self.bundle, run),
                         ["system", "data", "model"])
        with self.assertRaisesRegex(ValueError, "missing"):
            local_ai.require_boot_disks(observed[:-1], self.bundle, run)
        for delta in ({"ro": False}, {"file": str(run / "data.raw")}, {"backing_file_depth": 1}):
            other = {**observed[-1], "inserted": {**observed[-1]["inserted"], **delta}}
            with self.subTest(delta=delta), self.assertRaisesRegex(ValueError, "modeldisk"):
                local_ai.require_boot_disks([*observed[:-1], other], self.bundle, run)
        with self.assertRaisesRegex(ValueError, "unexpected or duplicate"):
            local_ai.require_boot_disks([*observed, observed[-1]], self.bundle, run)

    def test_same_launch_attempt_and_worker_must_reap_before_delivery(self):
        prefix = "NAGI_DEV_LOCAL_AI "
        lines = [
            prefix + "owner=accepted home_launch=2 attempt=1",
            prefix + "worker=started home_launch=2 attempt=1 worker_pid=13 media_generation=1"
            + " worker_file=engine-x86_64-avx2 worker_sha256=" + "6" * 64,
            prefix + "worker=reaped home_launch=2 attempt=1 worker_pid=13",
            prefix + "owner=answer_written home_launch=2 attempt=1",
        ]
        pins = {"baseline": "5" * 64, "avx2": "6" * 64}
        check = lambda values: local_ai.require_lifecycle("\n".join(values) + "\n", 1, pins)
        self.assertEqual(check(lines), {
            "home_launch": 2, "attempt": 1, "worker_pid": 13, "media_generation": 1,
            "worker_profile": "avx2", "worker_sha256": "6" * 64,
            "generated_tokens": None, "reap_was_pending": False,
        })
        self.assertEqual(check([*lines[:2], lines[2] + " generated_tokens=5", lines[3]])[
            "generated_tokens"], 5)
        self.assertEqual(check([*lines[:2], lines[2] + " generated_tokens=64", lines[3]])[
            "generated_tokens"], 64)
        self.assertEqual(check([lines[1], lines[0], *lines[2:]]), check(lines))
        pending = lines[2].replace("worker=reaped", "worker=reap_pending")
        delayed = check([*lines[:2], pending, lines[2] + " generated_tokens=5", lines[3]])
        self.assertEqual(delayed, dict(check(lines), reap_was_pending=True, generated_tokens=5))
        mutations = {
            "pending before start": [lines[0], pending, *lines[1:]],
            "pending after reap": [*lines[:3], pending, lines[3]],
            "pending wrong PID": [*lines[:2], pending.replace("worker_pid=13", "worker_pid=14"),
                                  *lines[2:]],
            "pending wrong attempt": [*lines[:2], pending.replace("attempt=1", "attempt=2"), *lines[2:]],
            "pending wrong Home": [*lines[:2], pending.replace("home_launch=2", "home_launch=3"),
                                   *lines[2:]],
            "duplicate pending": [*lines[:2], pending, pending, *lines[2:]],
            "mixed Home": [*lines[:3], lines[3].replace("home_launch=2", "home_launch=3")],
            "mixed PID": [*lines[:2], lines[2].replace("worker_pid=13", "worker_pid=14"), lines[3]],
            "mixed media": [lines[0], lines[1].replace("media_generation=1", "media_generation=2"), *lines[2:]],
            "wrong worker profile": [lines[0], lines[1].replace("-avx2", ""), *lines[2:]],
            "wrong worker digest": [lines[0], lines[1].replace("6" * 64, "5" * 64), *lines[2:]],
            "wrong token count": [*lines[:2], lines[2] + " generated_tokens=65", lines[3]],
            "unreaped count": [*lines[:2], lines[2].replace("reaped", "reap_pending")
                               + " generated_tokens=5", lines[3]],
            "reap pending": [*lines[:2], lines[2].replace("reaped", "reap_pending"), lines[3]],
            "wrong order": [*lines[:2], lines[3], lines[2]],
            "duplicate": [*lines, lines[-1]],
        }
        for name, mutation in mutations.items():
            with self.subTest(name=name), self.assertRaises(ValueError):
                check(mutation)
        diagnostics = {
            "missing development AI lifecycle event": [*lines[:2], lines[3]],
            "development AI worker reap remained pending": mutations["reap pending"],
            "duplicate development AI lifecycle event: owner=answer_written": mutations["duplicate"],
            "unexpected development AI lifecycle event: unknown": [*lines, prefix + "synthetic-marker"],
            "unexpected development AI lifecycle event: failure_stage": [
                *lines, prefix + "failure_stage=synthetic-stage home_launch=2 attempt=1",
            ],
        }
        for expected, values in diagnostics.items():
            with self.subTest(expected=expected):
                with self.assertRaises(ValueError) as caught:
                    check(values)
                self.assertEqual(str(caught.exception), expected)
        with self.assertRaisesRegex(ValueError, "^development AI worker reap remained pending$"):
            check([*lines[:2], pending])
        with self.assertRaisesRegex(ValueError, "^development AI pending reap identity or sequence differs$"):
            check([*lines[:2], pending.replace("worker_pid=13", "worker_pid=14")])
        with self.assertRaises(ValueError):
            local_ai.require_lifecycle("\n".join(lines), 1, pins)  # truncated last serial record

    def test_lifecycle_records_require_a_serial_line_boundary(self):
        events = [
            "owner=accepted home_launch=2 attempt=1",
            "worker=started home_launch=2 attempt=1 worker_pid=13 media_generation=1"
            + " worker_file=engine-x86_64 worker_sha256=" + "5" * 64,
            "worker=reaped home_launch=2 attempt=1 worker_pid=13",
            "owner=answer_written home_launch=2 attempt=1",
        ]
        lines = ["NAGI_DEV_LOCAL_AI " + event for event in events]
        pins = {"baseline": "5" * 64}
        for newline in ("\n", "\r\n"):
            serial = newline.join(lines) + newline
            self.assertEqual(local_ai.require_lifecycle(serial, 1, pins)["worker_pid"], 13)
        for unframed in ("\r", "\v", "\x85", "\u2028"):
            serial = "\n".join(["unrelated" + unframed + line for line in lines[:-1]] + lines[-1:])
            with self.subTest(unframed=unframed), self.assertRaisesRegex(ValueError, "lifecycle"):
                local_ai.require_lifecycle(serial + "\n", 1, pins)

    def test_disk_model_cli_rejects_qemu_parameter_separator_in_bundle_path(self):
        with self.assertRaisesRegex(ValueError, "bundle path"):
            local_ai.development_argv(self.bundle / "has,comma")

    def test_visible_home_body_changes_and_persists_with_same_question(self):
        question = home_capture()
        pending = home_capture(body_x=15)
        reply = home_capture(body_x=16)
        self.assertEqual(local_ai.require_visible_home_change(question, pending, reply, reply), {
            "question_unchanged": True, "body_changed_after_pending": True,
            "body_stable": True, "human_visual_review_required": True,
        })
        for message, frames in (
            ("did not replace", (question, pending, home_capture(body_x=15, footer=True), pending)),
            ("did not replace", (question, pending, question, question)),
            ("did not replace", (question, question, reply, reply)),
            ("not stable", (question, pending, reply, pending)),
            ("question changed", (question, pending, reply, home_capture(prompt_x=13, body_x=16))),
            ("missing or clipped", (question, pending, reply, home_capture(broken_border=True))),
            ("centered Home", (question, pending, reply, b"not an image")),
        ):
            with self.subTest(message=message), self.assertRaisesRegex(ValueError, message):
                local_ai.require_visible_home_change(*frames)

    def test_japanese_question_capture_requires_the_complete_fixed_rendering(self):
        question = local_ai.JAPANESE_FIXED_QUESTION
        exact = home_capture(prompt=question)
        self.assertTrue(local_ai.question_form_matches(
            exact, lambda _identity, _body: True, expected_prompt=question,
        ))

        wrong_text = home_capture(prompt="2たす3はいくつですか!")
        clipped = home_capture(prompt=question, prompt_rows=4)
        one_pixel = home_capture()
        for frame in (wrong_text, clipped, one_pixel):
            self.assertFalse(local_ai.question_form_matches(
                frame, lambda _identity, _body: True, expected_prompt=question,
            ))

    def test_operator_submits_one_question_and_waits_for_ready_controls(self):
        guest, flow = Mock(), Mock()
        guest.process.poll.return_value = None
        # The owner can finish before the observer reads serial for a frame
        # already captured with the in-flight controls.
        answer = "NAGI_DEV_LOCAL_AI owner=answer_written home_launch=2 attempt=1"
        guest.serial = self.bundle / "serial.log"
        prior = "guest opened Home\n"
        guest.serial.write_text(prior)
        guest.lines.side_effect = lambda: guest.serial.read_text().splitlines()

        def key(name):
            if name == "ret":
                guest.serial.write_text(prior + answer + "\n")

        guest.keys.side_effect = key
        question = home_capture()
        pending = home_capture(body_x=15, control_x=10)
        reply = home_capture(body_x=17)
        guest.ppm_frame.side_effect = [
            b"ordinary Home",
            home_capture(prompt_x=None),
            question,
            pending,
            home_capture(body_x=16, control_x=10),
            reply,
            reply,
        ]
        with patch.object(local_ai, "home_footer_point", return_value=(156, 190)), patch.object(
            local_ai.time, "sleep",
        ):
            observed_serial, observed_frames = local_ai.record_home(guest, flow, self.bundle)
        flow.register_and_unlock.assert_called_once_with(guest)
        flow.opened_app.assert_called_once()
        guest.type.assert_called_once_with(local_ai.SYNTHETIC_QUESTION)
        self.assertEqual([entry.args for entry in guest.keys.call_args_list], [("q",), ("ret",)])
        self.assertEqual(observed_serial, (prior + answer + "\n").encode())
        self.assertEqual(set(observed_frames), set(local_ai.HOME_FRAME_NAMES))
        for name, frame in (("question", question), ("pending", pending),
                            ("reply", reply), ("reply-stable", reply)):
            self.assertEqual((self.bundle / f"{name}.ppm").read_bytes(), frame)
            self.assertEqual(observed_frames[f"{name}.ppm"], hashlib.sha256(frame).hexdigest())

    def test_japanese_operator_opens_the_fixed_visible_question_and_submits_once(self):
        guest, flow = Mock(), Mock()
        flow.locale = "ja"
        guest.process.poll.return_value = None
        guest.serial = self.bundle / "serial.log"
        guest.serial.write_text("guest opened Home\n")
        guest.lines.side_effect = lambda: guest.serial.read_text().splitlines()

        def key(name):
            if name == "ret":
                guest.serial.write_text(
                    "guest opened Home\nNAGI_DEV_LOCAL_AI owner=answer_written "
                    "home_launch=2 attempt=1\n"
                )

        guest.keys.side_effect = key
        fixed_question = local_ai.JAPANESE_FIXED_QUESTION
        question = home_capture(prompt=fixed_question)
        reply = home_capture(prompt=fixed_question, body_x=17)
        guest.ppm_frame.side_effect = [
            b"ordinary Home", question,
            home_capture(prompt=fixed_question, body_x=15, control_x=10), reply, reply,
        ]
        with patch.object(local_ai, "home_footer_point", return_value=(156, 190)), patch.object(
            local_ai.time, "sleep",
        ):
            local_ai.record_home(guest, flow, self.bundle)
        self.assertEqual([entry.args for entry in guest.keys.call_args_list], [("j",), ("ret",)])
        guest.type.assert_not_called()
        self.assertEqual((self.bundle / "question.ppm").read_bytes(), question)

    def test_operator_rejects_a_home_answer_already_in_serial_before_submission(self):
        guest, flow = Mock(), Mock()
        guest.process.poll.return_value = None
        guest.lines.return_value = []
        guest.serial = self.bundle / "serial.log"
        guest.serial.write_text("NAGI_DEV_LOCAL_AI owner=answer_written home_launch=2 attempt=1\n")
        guest.ppm_frame.side_effect = [
            b"ordinary Home", home_capture(prompt_x=None), home_capture(),
            home_capture(body_x=15, control_x=10), home_capture(body_x=17), home_capture(body_x=17),
        ]
        with patch.object(local_ai, "home_footer_point", return_value=(156, 190)), patch.object(
            local_ai.time, "sleep",
        ), self.assertRaisesRegex(ValueError, "Home request evidence preceded question submission"):
            local_ai.record_home(guest, flow, self.bundle)
        guest.keys.assert_called_once_with("q")
        self.assertFalse((self.bundle / "pending.ppm").exists())

    def test_answer_wait_preserves_the_submission_boundary(self):
        guest = Mock()
        guest.process.poll.return_value = None
        guest.serial = self.bundle / "serial.log"
        answer = b"NAGI_DEV_LOCAL_AI owner=answer_written home_launch=2 attempt=1\n"
        for before, final, error in (
            (b"before question\n", answer, "serial history changed after question submission"),
            (b"NAGI_DEV_LOCAL_", answer, "Home request evidence preceded question submission"),
        ):
            with self.subTest(before=before):
                guest.serial.write_bytes(final)
                with self.assertRaisesRegex(ValueError, error):
                    local_ai.wait_home_answer(guest, 1, before_submission=before)

    def test_guest_failure_during_answer_wait_prevents_reply_capture(self):
        guest, flow = Mock(), Mock()
        guest.process.poll.return_value = None
        guest.lines.return_value = []
        guest.serial = self.bundle / "serial.log"
        guest.serial.write_bytes(b"")

        def key(name):
            if name == "ret":
                guest.serial.write_text(
                    "NAGI_DEV_LOCAL_AI owner=answer_written home_launch=2 attempt=1\n"
                    "Out of memory: Killed process"
                )

        guest.keys.side_effect = key
        guest.ppm_frame.side_effect = [
            b"ordinary Home", home_capture(prompt_x=None), home_capture(),
            home_capture(body_x=15, control_x=10), home_capture(body_x=17), home_capture(body_x=17),
        ]
        with patch.object(local_ai, "home_footer_point", return_value=(156, 190)), patch.object(
            local_ai.time, "sleep",
        ):
            with self.assertRaisesRegex(ValueError, "guest failure while waiting for the Home answer"):
                local_ai.record_home(guest, flow, self.bundle)

        self.assertEqual(guest.ppm_frame.call_count, 4)
        self.assertFalse((self.bundle / "reply.ppm").exists())

    def test_answer_wait_reports_a_terminal_owner_failure_without_waiting(self):
        guest = Mock()
        guest.process.poll.return_value = None
        guest.serial = self.bundle / "serial.log"
        for outcome in ("failed", "cancelled"):
            with self.subTest(outcome=outcome):
                guest.serial.write_text(
                    f"NAGI_DEV_LOCAL_AI owner={outcome} home_launch=2 attempt=1\n"
                    "NAGI_DEV_LOCAL_AI owner=answer_written home_launch=2 attempt=1\n"
                )
                with patch.object(local_ai.time, "sleep") as sleep:
                    with self.assertRaisesRegex(ValueError, f"Home request {outcome}"):
                        local_ai.wait_home_answer(guest, 1)
                sleep.assert_not_called()

    def test_failed_receipt_projects_only_one_matching_fixed_stage(self):
        identity = self.check()
        env = {
            "GITHUB_ACTIONS": "true", "RUNNER_OS": "Linux", "GITHUB_EVENT_NAME": "workflow_dispatch",
            "GITHUB_RUN_ATTEMPT": "1", "GITHUB_REF": "refs/heads/main",
            "GITHUB_SHA": identity["source"],
        }
        accepted = "NAGI_DEV_LOCAL_AI owner=accepted home_launch=2 attempt=1\n"
        failed = "NAGI_DEV_LOCAL_AI owner=failed home_launch=2 attempt=1\n"
        phase = "NAGI_DEV_LOCAL_AI failure_stage=worker_descriptors home_launch=2 attempt=1\n"
        exited = phase.replace("worker_descriptors", "worker_exited")
        cleanup_identity = phase.replace("worker_descriptors", "worker_cleanup_identity")
        cases = (
            (phase + accepted + failed, "worker_descriptors", None),
            (accepted + phase.replace("attempt=1", "attempt=2") + failed, "unknown", None),
            (accepted + phase.replace("worker_descriptors", "unlisted_value") + failed, "unknown", None),
            (accepted + phase + phase + failed, "unknown", None),
            (accepted + failed + phase, "unknown", None),
            (phase + failed, "unknown", None),
            (accepted + exited.rstrip("\n") + " worker_checkpoint=generating\n" + failed,
             "worker_exited", "generating"),
            (accepted + cleanup_identity + failed, "worker_cleanup_identity", None),
            (accepted + exited.rstrip("\n") + " worker_checkpoint=loading_model\n"
             + cleanup_identity + failed, "worker_cleanup_identity", None),
            (accepted + cleanup_identity + exited + failed, "unknown", None),
            (accepted + exited + cleanup_identity + cleanup_identity + failed, "unknown", None),
            (accepted + phase.replace("worker_descriptors", "media_revalidation_deadline") + failed,
             "media_revalidation_deadline", None),
            (accepted + phase.replace("worker_descriptors", "worker_launch_deadline") + failed,
             "worker_launch_deadline", None),
            (accepted + phase.replace("worker_descriptors", "worker_exchange_deadline").rstrip("\n")
             + " worker_checkpoint=loading_model\n" + failed, "worker_exchange_deadline", "loading_model"),
            (accepted + phase.replace("worker_descriptors", "request_deadline") + failed,
             "request_deadline", None),
        )
        for index, (serial, expected, checkpoint) in enumerate(cases):
            with self.subTest(expected=expected, index=index):
                output = self.bundle / f"stage-{index}"
                serial_path = self.bundle / "serial.log"
                serial_path.write_text(serial + "private text must not appear in a receipt\n")

                def wait(guest, *_args, **_kwargs):
                    local_ai.wait_home_answer(guest, 1)

                with patch.dict(local_ai.os.environ, env, clear=True), patch.object(
                    local_ai, "DevelopmentGuest",
                ) as guest, patch.object(local_ai, "query_block_devices"), patch.object(
                    local_ai, "require_boot_disks", return_value=["system", "data", "model"],
                ), patch.object(local_ai, "record_home", side_effect=wait):
                    guest.return_value.process.poll.return_value = None
                    guest.return_value.serial = serial_path
                    result = local_ai.run_recording(self.bundle, output, identity)

                self.assertEqual(result["request_failure_stage"], expected)
                self.assertEqual(result.get("last_worker_checkpoint"), checkpoint)
                self.assertFalse(result["observations_complete"])
                self.assertEqual(result["error"], "Home request failed")
                self.assertNotIn("private text", (output / "result.json").read_text())

    def test_worker_failure_preserves_only_the_correlated_fixed_checkpoint(self):
        guest = Mock()
        guest.process.poll.return_value = None
        guest.serial = self.bundle / "serial.log"
        accepted = "NAGI_DEV_LOCAL_AI owner=accepted home_launch=9 attempt=1\n"
        terminal = "NAGI_DEV_LOCAL_AI owner=failed home_launch=9 attempt=1\n"
        cases = [
            ("worker_exited", 1, "awaiting_worker_stage", "worker_exited", "awaiting_worker_stage"),
            ("worker_exited", 1, "checking_model", "worker_exited", "checking_model"),
            ("worker_exited", 1, "loading_model", "worker_exited", "loading_model"),
            ("worker_exited", 1, "generating", "worker_exited", "generating"),
            ("worker_exited", 1, "untrusted_raw_detail", "worker_exited", None),
            ("worker_exited", 2, "loading_model", "unknown", None),
            ("model_memory", 1, "generating", "model_memory", None),
            ("worker_exchange_deadline", 1, "checking_model", "worker_exchange_deadline", "checking_model"),
            ("worker_exchange_deadline", 1, "untrusted_raw_detail", "worker_exchange_deadline", None),
            ("worker_exchange_deadline", 2, "generating", "unknown", None),
            ("worker_launch_deadline", 1, "generating", "worker_launch_deadline", None),
        ]
        for reason, attempt, checkpoint, stage, expected in cases:
            with self.subTest(reason=reason, attempt=attempt, checkpoint=checkpoint):
                marker = (f"NAGI_DEV_LOCAL_AI failure_stage={reason} home_launch=9 attempt={attempt}"
                          f" worker_checkpoint={checkpoint}\n")
                guest.serial.write_text(accepted + marker + terminal)
                with self.assertRaises(local_ai.HomeRequestFailed) as failure:
                    local_ai.wait_home_answer(guest, 1)
                self.assertEqual(failure.exception.stage, stage)
                self.assertEqual(failure.exception.worker_checkpoint, expected)

    def test_answer_wait_requires_a_complete_serial_record(self):
        guest = Mock()
        guest.process.poll.return_value = None
        guest.serial = self.bundle / "serial.log"
        answer = "NAGI_DEV_LOCAL_AI owner=answer_written home_launch=2 attempt=1"
        guest.serial.write_text("prefix " + answer + "\n" + answer)

        def finish_record(_delay):
            with guest.serial.open("a") as serial:
                serial.write("\n")

        with patch.object(local_ai.time, "sleep", side_effect=finish_record) as sleep:
            local_ai.wait_home_answer(guest, 1)
        sleep.assert_called_once()

    def test_home_entry_stops_before_the_next_input_when_the_guest_reports_oom(self):
        for during_open in (False, True):
            with self.subTest(during_open=during_open):
                guest, flow = Mock(), Mock()
                guest.process.poll.return_value = None
                oom = ["Out of memory: Killed process"]
                guest.lines.side_effect = [[], oom] if during_open else [oom, oom]
                with patch.object(local_ai, "home_footer_point", return_value=(156, 190)):
                    with self.assertRaisesRegex(ValueError, "guest failure before"):
                        local_ai.record_home(guest, flow, self.bundle)
                self.assertEqual(flow.opened_app.call_count, int(during_open))
                guest.keys.assert_not_called()
                guest.type.assert_not_called()

    def test_rejected_model_media_prevents_opening_home(self):
        guest, flow = Mock(), Mock()
        guest.process.poll.return_value = None
        guest.lines.return_value = ["NAGI_DEV_LOCAL_AI_MEDIA_UNAVAILABLE reason=synthetic-private-detail"]
        flow.opened_app.side_effect = AssertionError("Home opened after model media rejection")
        with self.assertRaisesRegex(ValueError, "^guest rejected the development model media$"):
            local_ai.record_home(guest, flow, self.bundle)
        flow.register_and_unlock.assert_called_once_with(guest)
        flow.opened_app.assert_not_called()
        guest.keys.assert_not_called()
        guest.type.assert_not_called()

    def test_guest_failure_during_question_capture_prevents_submission(self):
        guest, flow = Mock(), Mock()
        guest.process.poll.return_value = None
        guest.lines.side_effect = [[], [], [], ["Out of memory: Killed process"]]
        guest.ppm_frame.side_effect = [
            b"ordinary Home", home_capture(prompt_x=None), home_capture(),
            home_capture(body_x=15, control_x=10), home_capture(body_x=17), home_capture(body_x=17),
        ]
        with patch.object(local_ai, "home_footer_point", return_value=(156, 190)), patch.object(
            local_ai.time, "sleep",
        ):
            with self.assertRaisesRegex(ValueError, "guest failure during Home capture"):
                local_ai.record_home(guest, flow, self.bundle)

        guest.keys.assert_called_once_with("q")
        self.assertEqual(guest.ppm_frame.call_count, 2)
        self.assertFalse((self.bundle / "question.ppm").exists())

    def test_home_answer_read_does_not_accept_a_guest_that_exits_during_the_read(self):
        guest = Mock()
        guest.process.poll.return_value = None
        guest.serial = self.bundle / "serial.log"
        answer = b"NAGI_DEV_LOCAL_AI owner=answer_written home_launch=2 attempt=1\n"

        def read_serial(*_args):
            guest.process.poll.return_value = 0
            return answer

        with patch.object(local_ai, "read_bounded", side_effect=read_serial):
            with self.assertRaisesRegex(ValueError, "guest exited while waiting for the Home answer"):
                local_ai.wait_home_answer(guest, 1)


    def test_home_capture_and_reply_must_be_observed_before_their_deadline(self):
        guest = Mock()
        guest.process.poll.return_value = None
        guest.lines.return_value = []
        guest.ppm_frame.return_value = b"matching frame"
        guest.serial = self.bundle / "serial.log"
        guest.serial.write_text("NAGI_DEV_LOCAL_AI owner=answer_written home_launch=2 attempt=1\n")

        polls = (
            (lambda: local_ai.wait_home_capture(guest, lambda _: True, 5), b"matching frame",
             "Home capture did not reach"),
            (lambda: local_ai.wait_home_answer(guest, 5), guest.serial.read_bytes(), "Home answer was not recorded"),
        )
        for observe, expected, error in polls:
            for observed_at in (4.9, 5.0, 5.1):
                with self.subTest(operation=error, observed_at=observed_at), patch.object(
                    local_ai.time, "monotonic", side_effect=[0.0, 1.0, observed_at],
                ):
                    if observed_at < 5.0:
                        self.assertEqual(observe(), expected)
                    else:
                        with self.assertRaisesRegex(ValueError, error):
                            observe()


    def test_registration_and_unlock_stop_before_keyboard_input_on_guest_failure(self):
        for phase, failure in (
            ("language", "Kernel panic - not syncing: synthetic"),
            ("create-account", "Out of memory: Killed process"),
            ("create-account-filled", "Out of memory: Killed process"),
            ("unlock", "Out of memory: Killed process"),
            ("unlock", "exit during serial read"),
            ("unlock", None),
        ):
            with self.subTest(phase=phase, failure=failure):
                guest = object.__new__(local_ai.DevelopmentGuest)
                guest.process = Mock()
                guest.process.poll.return_value = None
                guest.serial = self.bundle / "serial.log"
                guest.serial.write_text("")
                guest.wait_for = Mock()
                guest.pause = Mock()
                flow = local_ai.Flow(self.bundle, self.bundle, "en")
                flow.password = "test"
                sent_at_capture = None

                def capture(path, *, require_stable):
                    nonlocal sent_at_capture
                    if path.stem.split("-", 1)[1] == phase:
                        sent_at_capture = transport.call_count
                        if failure and failure != "exit during serial read":
                            guest.serial.write_text(failure)
                    return b"synthetic frame"

                def read_serial():
                    if sent_at_capture is not None and failure == "exit during serial read":
                        guest.process.poll.return_value = 0
                    return local_ai.Guest.lines(guest)

                guest.settle = Mock(side_effect=capture)
                guest.lines = read_serial
                with patch.object(local_ai.Guest, "keys", autospec=True) as transport:
                    if failure:
                        reason = "guest exited" if failure == "exit during serial read" else "guest failure"
                        with self.assertRaisesRegex(ValueError, reason + " before E-4 keyboard input"):
                            flow.register_and_unlock(guest)
                        self.assertIsNotNone(sent_at_capture)
                        self.assertEqual(transport.call_count, sent_at_capture)
                    else:
                        flow.register_and_unlock(guest)
                        self.assertEqual(transport.call_count, sent_at_capture + len(flow.password) + 1)
                        transport.assert_called_with(guest, "ret")


    def test_typing_checks_health_between_keys(self):
        for failure in ("guest failure", "guest exited", None):
            with self.subTest(failure=failure):
                guest = object.__new__(local_ai.DevelopmentGuest)
                guest.process = Mock()
                guest.process.poll.return_value = None
                guest.serial = self.bundle / "serial.log"
                guest.serial.write_text("")
                guest.socket = self.bundle / "qmp.sock"
                guest.before_key = None
                sent = []

                def send_key(socket, command, timeout, *, arguments):
                    self.assertEqual(command, "send-key")
                    sent.append(arguments["keys"][0]["data"])
                    if failure == "guest failure":
                        guest.serial.write_text("Out of memory: Killed process")
                    elif failure == "guest exited":
                        guest.process.poll.return_value = 0

                with patch("run_main_image_flow.qmp_command", side_effect=send_key), patch(
                    "run_main_image_flow.time.sleep"
                ):
                    if failure is None:
                        guest.type("abc")
                        self.assertEqual(sent, ["a", "b", "c"])
                    else:
                        with self.assertRaisesRegex(ValueError, failure + " before E-4 keyboard input"):
                            guest.type("abc")
                        self.assertEqual(sent, ["a"])

    def test_home_tile_click_checks_health_after_desktop_capture(self):
        for failure in ("OOM", "exit", None):
            with self.subTest(failure=failure):
                guest = object.__new__(local_ai.DevelopmentGuest)
                guest.run = self.bundle
                guest.process = Mock()
                guest.process.poll.return_value = None
                guest.serial = self.bundle / "serial.log"
                guest.serial.write_text("")
                guest.move_pointer = Mock()
                flow = local_ai.Flow(self.bundle, self.bundle, "en", pointer_launch=True)

                def capture(*args, **kwargs):
                    if failure == "OOM":
                        guest.serial.write_text("Out of memory: Killed process")
                    return b"synthetic frame"

                def read_serial():
                    if failure == "exit":
                        guest.process.poll.return_value = 0
                    return local_ai.Guest.lines(guest)

                guest.settle = Mock(side_effect=capture)
                guest.lines = read_serial
                with patch.object(local_ai.Guest, "click_pointer", autospec=True) as transport:
                    if failure:
                        reason = "guest failure" if failure == "OOM" else "guest exited"
                        with self.assertRaisesRegex(ValueError, reason + " before E-4 pointer click"):
                            flow.open_app(guest, "home")
                        transport.assert_not_called()
                    else:
                        flow.open_app(guest, "home")
                        transport.assert_called_once_with(guest)
                guest.move_pointer.assert_called_once()
                guest.settle.assert_called_once()


    def test_failure_while_reading_a_matching_home_frame_blocks_input(self):
        for failed_capture in (2, 3):
            for exited in (False, True):
                with self.subTest(failed_capture=failed_capture, exited=exited):
                    guest, flow = Mock(), Mock()
                    guest.process.poll.return_value = None
                    guest.lines.return_value = []
                    frames = iter((b"ordinary Home", home_capture(prompt_x=None), home_capture()))

                    def read_frame():
                        frame = next(frames)
                        if guest.ppm_frame.call_count == failed_capture:
                            if exited:
                                guest.process.poll.return_value = -9
                            else:
                                guest.lines.return_value = ["Out of memory: Killed process"]
                        return frame

                    guest.ppm_frame.side_effect = read_frame
                    with patch.object(local_ai, "home_footer_point", return_value=(156, 190)):
                        detail = "guest exited" if exited else "guest failure"
                        with self.assertRaisesRegex(ValueError, f"{detail} during Home capture"):
                            local_ai.record_home(guest, flow, self.bundle)

                    guest.keys.assert_called_once_with("q")
                    self.assertEqual(guest.type.call_count, int(failed_capture == 3))
                    self.assertFalse((self.bundle / "question.ppm").exists())


    def test_matching_home_frame_requires_guest_alive_after_serial_read(self):
        for serial_failure in (False, True):
            with self.subTest(serial_failure=serial_failure):
                guest = Mock()
                guest.process.poll.return_value = None
                guest.ppm_frame.return_value = b"matching frame"

                def read_serial():
                    if guest.ppm_frame.called:
                        guest.process.poll.return_value = 0
                        if serial_failure:
                            return ["Out of memory: Killed process"]
                    return []

                guest.lines.side_effect = read_serial
                detail = "guest failure" if serial_failure else "guest exited"
                with self.assertRaisesRegex(ValueError, f"{detail} during Home capture"):
                    local_ai.wait_home_capture(guest, lambda frame: frame == b"matching frame")
                guest.ppm_frame.assert_called_once()


    def test_recording_runs_once_and_reaps_after_failure(self):
        identity = self.check()
        output = self.bundle / "recording"
        env = {
            "GITHUB_ACTIONS": "true", "RUNNER_OS": "Linux", "GITHUB_EVENT_NAME": "workflow_dispatch",
            "GITHUB_RUN_ATTEMPT": "1", "GITHUB_REF": "refs/heads/main",
            "GITHUB_SHA": identity["source"],
        }
        with patch.dict(local_ai.os.environ, {**env, "GITHUB_RUN_ATTEMPT": "2"}, clear=True):
            with self.assertRaisesRegex(ValueError, "first-attempt"):
                local_ai.run_recording(self.bundle, output, identity)
        self.assertFalse(output.exists())
        with patch.dict(local_ai.os.environ, env, clear=True), patch.object(
            local_ai, "DevelopmentGuest",
        ) as guest, patch.object(
            local_ai, "query_block_devices", side_effect=ValueError("synthetic device failure"),
        ):
            result = local_ai.run_recording(self.bundle, output, identity)
            with self.assertRaises(FileExistsError):
                local_ai.run_recording(self.bundle, output, identity)
        guest.assert_called_once_with(self.bundle, output, 1)
        guest.return_value.stop.assert_called_once()
        self.assertTrue(result["guest_started"])
        self.assertFalse(result["observations_complete"])
        self.assertFalse(result["formal_e4_accepted"])
        self.assertEqual(result["error"], "synthetic device failure")
        self.assertFalse((output / "data.raw").exists())
        self.assertEqual(json.loads((output / "result.json").read_text()), result)

    def test_recording_does_not_publish_a_partial_result(self):
        identity = self.check()
        output = self.bundle / "partial-result"
        env = {
            "GITHUB_ACTIONS": "true", "RUNNER_OS": "Linux", "GITHUB_EVENT_NAME": "workflow_dispatch",
            "GITHUB_RUN_ATTEMPT": "1", "GITHUB_REF": "refs/heads/main",
            "GITHUB_SHA": identity["source"],
        }
        original_write_text = Path.write_text

        def fail_result_write(path, content, *args, **kwargs):
            if path.name == "result.json":
                original_write_text(path, content[:8], *args, **kwargs)
                raise OSError("synthetic partial receipt write")
            return original_write_text(path, content, *args, **kwargs)

        with patch.dict(local_ai.os.environ, env, clear=True), patch.object(
            local_ai, "DevelopmentGuest",
        ) as guest, patch.object(
            local_ai, "query_block_devices", side_effect=ValueError("synthetic device failure"),
        ), patch.object(Path, "write_text", fail_result_write):
            with self.assertRaisesRegex(OSError, "synthetic partial receipt write"):
                local_ai.run_recording(self.bundle, output, identity)

        guest.return_value.stop.assert_called_once()
        self.assertFalse((output / "data.raw").exists())
        self.assertFalse((output / "result.json").exists())
        self.assertEqual(list(output.glob(".receipt-*")), [])

    def test_recording_keeps_the_primary_error_when_cleanup_also_fails(self):
        identity = self.check()
        env = {
            "GITHUB_ACTIONS": "true", "RUNNER_OS": "Linux", "GITHUB_EVENT_NAME": "workflow_dispatch",
            "GITHUB_RUN_ATTEMPT": "1", "GITHUB_REF": "refs/heads/main",
            "GITHUB_SHA": identity["source"],
        }
        for capture_failed, returncode in ((True, -9), (False, 0), (True, None)):
            with self.subTest(capture_failed=capture_failed, returncode=returncode):
                output = self.bundle / f"cleanup-{capture_failed}-{returncode}"
                with patch.dict(local_ai.os.environ, env, clear=True), patch.object(
                    local_ai, "DevelopmentGuest",
                ) as guest, patch.object(
                    local_ai, "query_block_devices",
                ), patch.object(
                    local_ai, "require_boot_disks", return_value=["system", "data", "model"],
                ), patch.object(
                    local_ai, "record_home",
                    side_effect=local_ai.HomeRequestFailed("worker_exited", "loading_model")
                    if capture_failed else None,
                    return_value=(b"observed serial", {}),
                ), patch.object(local_ai, "inspect_recording") as inspect:
                    guest.return_value.process.returncode = returncode
                    guest.return_value.stop.side_effect = OSError("synthetic cleanup failure")
                    result = local_ai.run_recording(self.bundle, output, identity)

                guest.return_value.stop.assert_called_once()
                inspect.assert_not_called()
                self.assertFalse(result["observations_complete"])
                self.assertEqual(result["error"], "Home request failed" if capture_failed
                                 else "synthetic cleanup failure")
                if capture_failed:
                    self.assertEqual(result["request_failure_stage"], "worker_exited")
                    self.assertEqual(result["last_worker_checkpoint"], "loading_model")
                if returncode is None:
                    self.assertNotIn("qemu_returncode", result)
                else:
                    self.assertEqual(result["qemu_returncode"], returncode)
                self.assertEqual(result["guest_cleanup_error_type"], "OSError")
                self.assertEqual(json.loads((output / "result.json").read_text()), result)

    def test_secret_scrub_discards_stale_request_failure_diagnostics(self):
        identity = self.check()
        env = {
            "GITHUB_ACTIONS": "true", "RUNNER_OS": "Linux", "GITHUB_EVENT_NAME": "workflow_dispatch",
            "GITHUB_RUN_ATTEMPT": "1", "GITHUB_REF": "refs/heads/main",
            "GITHUB_SHA": identity["source"],
        }
        output = self.bundle / "secret-scrubbed-failure"
        with patch.dict(local_ai.os.environ, env, clear=True), patch.object(
            local_ai, "DevelopmentGuest",
        ) as guest, patch.object(
            local_ai, "query_block_devices",
        ), patch.object(
            local_ai, "require_boot_disks", return_value=["system", "data", "model"],
        ), patch.object(
            local_ai, "record_home",
            side_effect=local_ai.HomeRequestFailed("worker_exited", "loading_model"),
        ), patch.object(
            local_ai, "scrub_secret", return_value=["serial.log"],
        ) as scrub:
            guest.return_value.process.returncode = 0
            result = local_ai.run_recording(self.bundle, output, identity)

        scrub.assert_called_once()
        self.assertFalse(result["observations_complete"])
        self.assertIsNone(result["generated_tokens"])
        self.assertNotIn("recording", result)
        self.assertNotIn("request_failure_stage", result)
        self.assertNotIn("last_worker_checkpoint", result)
        self.assertEqual(json.loads((output / "result.json").read_text()), result)

    def test_recording_rejects_same_bytes_on_a_different_data_inode(self):
        identity = self.check()
        env = {
            "GITHUB_ACTIONS": "true", "RUNNER_OS": "Linux", "GITHUB_EVENT_NAME": "workflow_dispatch",
            "GITHUB_RUN_ATTEMPT": "1", "GITHUB_REF": "refs/heads/main",
            "GITHUB_SHA": identity["source"],
        }
        file_digest = hashlib.file_digest
        for phase in ("initial-hash", "media-check"):
            with self.subTest(phase=phase):
                output = self.bundle / phase
                data = output / "data.raw"

                def replace_data():
                    replacement = output / "replacement.raw"
                    replacement.write_bytes(data.read_bytes())
                    replacement.replace(data)

                def digest(file, algorithm):
                    result = file_digest(file, algorithm)
                    if Path(file.name) == data and phase == "initial-hash":
                        replace_data()
                    return result

                def check_media(*_args):
                    if phase == "media-check":
                        replace_data()
                    return ["system", "data", "model"]

                with patch.dict(local_ai.os.environ, env, clear=True), patch.object(
                    hashlib, "file_digest", side_effect=digest,
                ), patch.object(local_ai, "DevelopmentGuest") as guest, patch.object(
                    local_ai, "query_block_devices",
                ), patch.object(
                    local_ai, "require_boot_disks", side_effect=check_media,
                ), patch.object(local_ai, "record_home") as record_home:
                    guest.return_value.process.returncode = 0
                    result = local_ai.run_recording(self.bundle, output, identity)

                if phase == "initial-hash":
                    guest.assert_not_called()
                else:
                    guest.assert_called_once_with(self.bundle, output, 1)
                    guest.return_value.stop.assert_called_once()
                record_home.assert_not_called()
                self.assertNotIn("boot_media", result)
                self.assertFalse(result["observations_complete"])
                self.assertIn("Data copy was replaced", result["error"])

    def test_recording_requires_observed_token_count_and_clean_final_serial(self):
        identity = self.check()
        env = {
            "GITHUB_ACTIONS": "true", "RUNNER_OS": "Linux", "GITHUB_EVENT_NAME": "workflow_dispatch",
            "GITHUB_RUN_ATTEMPT": "1", "GITHUB_REF": "refs/heads/main",
            "GITHUB_SHA": identity["source"],
        }
        cases = (
            ("complete", 5, ""),
            ("pending-then-reaped", 5, ""),
            ("healthy-append", 5, "guest stopped"),
            ("replacement", 5, ""),
            ("truncation", 5, ""),
            ("missing-count", None, ""),
            ("unwitnessed-exit", 5, ""),
            ("frame-replacement", 5, ""),
            ("kernel-panic", 5, "Kernel panic - not syncing: synthetic"),
            ("pid1-failure", 5, "nagi-init: startup failed"),
            ("guest-oom", 5, "Out of memory: Killed process"),
        )
        for name, token_count, final_line in cases:
            with self.subTest(name=name):
                output = self.bundle / name
                count_field = "" if token_count is None else f" generated_tokens={token_count}"
                lines = [
                    "owner=accepted home_launch=2 attempt=1",
                    "worker=started home_launch=2 attempt=1 worker_pid=13 media_generation=1"
                    " worker_file=engine-x86_64-avx2 worker_sha256=" + identity["worker_sha256"]["avx2"],
                    "worker=reaped home_launch=2 attempt=1 worker_pid=13" + count_field,
                    "owner=answer_written home_launch=2 attempt=1",
                ]

                if name == "pending-then-reaped":
                    lines.insert(2, "worker=reap_pending home_launch=2 attempt=1 worker_pid=13")

                observed = ("original boot trace\n"
                            + "".join(f"NAGI_DEV_LOCAL_AI {line}\n" for line in lines)).encode()

                def capture_home(_guest, _flow, path, *, timings):
                    (path / "serial.log").write_bytes(observed)
                    frames = (
                        ("question", home_capture()),
                        ("pending", home_capture(body_x=15, control_x=10)),
                        ("reply", home_capture(body_x=16)),
                        ("reply-stable", home_capture(body_x=16)),
                    )
                    for name, frame in frames:
                        (path / f"{name}.ppm").write_bytes(frame)
                    return observed, {f"{name}.ppm": hashlib.sha256(frame).hexdigest()
                                      for name, frame in frames}

                def stop_guest():
                    final = observed
                    if name == "replacement":
                        final = observed.replace(b"original boot trace", b"replaced boot trace")
                    elif name == "truncation":
                        final = observed.removeprefix(b"original boot trace\n")
                    if name == "frame-replacement":
                        for frame_name in ("reply", "reply-stable"):
                            (output / f"{frame_name}.ppm").write_bytes(
                                home_capture(body_x=16, control_x=10),
                            )
                    if final_line:
                        final += (final_line + "\n").encode()
                    (output / "serial.log").write_bytes(final)
                    return name != "unwitnessed-exit"

                with patch.dict(local_ai.os.environ, env, clear=True), patch.object(
                    local_ai, "DevelopmentGuest",
                ) as guest, patch.object(
                    local_ai, "query_block_devices",
                ), patch.object(
                    local_ai, "require_boot_disks", return_value=["system", "data", "model"],
                ), patch.object(local_ai, "record_home", side_effect=capture_home):
                    guest.return_value.process.returncode = 0
                    guest.return_value.stop.side_effect = stop_guest
                    result = local_ai.run_recording(self.bundle, output, identity)

                guest.return_value.stop.assert_called_once()
                receipt = json.loads((output / "result.json").read_text())
                self.assertEqual(receipt, result)
                self.assertIs(receipt["qemu_clean_stop"], name != "unwitnessed-exit")
                if name == "unwitnessed-exit":
                    self.assertEqual(receipt["qemu_returncode"], 0)
                    self.assertFalse(receipt["observations_complete"])
                    self.assertIsNone(receipt["generated_tokens"])
                    self.assertNotIn("recording", receipt)
                    self.assertIn("witnessed QMP quit", receipt["error"])
                    continue
                if name in {"replacement", "truncation"}:
                    self.assertFalse(receipt["observations_complete"])
                    self.assertIsNone(receipt["generated_tokens"])
                    self.assertNotIn("recording", receipt)
                    self.assertIn("final serial does not preserve", receipt["error"])
                    continue
                if name == "frame-replacement":
                    self.assertFalse(receipt["observations_complete"])
                    self.assertIsNone(receipt["generated_tokens"])
                    self.assertNotIn("recording", receipt)
                    self.assertIn("final Home frames differ from the observed capture", receipt["error"])
                    continue
                if final_line and name != "healthy-append":
                    self.assertFalse(receipt["observations_complete"])
                    self.assertFalse(receipt["formal_e4_accepted"])
                    self.assertIsNone(receipt["generated_tokens"])
                    self.assertNotIn("recording", receipt)
                    self.assertIn("guest failure in final serial", receipt["error"])
                    continue
                self.assertEqual(receipt["generated_tokens"], token_count)
                lifecycle = receipt["recording"]["lifecycle"]
                self.assertEqual(lifecycle["generated_tokens"], token_count)
                self.assertEqual(lifecycle["reap_was_pending"], name == "pending-then-reaped")
                self.assertEqual((lifecycle["home_launch"], lifecycle["attempt"], lifecycle["worker_pid"]),
                                 (2, 1, 13))
                self.assertEqual(receipt["observations_complete"], token_count is not None)
                self.assertFalse(receipt["formal_e4_accepted"])
                if token_count is None:
                    self.assertIn("no generated token count", receipt["error"])
                else:
                    self.assertNotIn("error", receipt)


if __name__ == "__main__":
    unittest.main()
