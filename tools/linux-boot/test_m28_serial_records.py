"""Records from the M28 wrappers must survive PID 1 logging to the same port."""
import hashlib
import json
import shutil
import socket
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

from m28_real_ai_evidence import APPS, READY, STOPPED, MeasurementRejected, assess
from run_m28_real_ai import MeasurementGuest, run

HERE = Path(__file__).parent
BEFORE_LOAD = "nagi-m28-ai: memory phase=before-load mem_available_kib=7654321\n"
SAMPLES = [f"nagi-m28-ai: sample mem_available_kib=7654321 engine_rss_kib=2345678 output_bytes={i}\n"
           for i in range(1, len(APPS) + 1)]
STOP = f"{STOPPED}\nnagi-m28-ai: memory phase=after-reap mem_available_kib=7654321\n"
RECORDS = [BEFORE_LOAD, READY + "\n", *SAMPLES, STOP]
STORED = dict.fromkeys(("notes", "calendar", "files"), True)
# log_pid1_stderr writes a message of 512 bytes or more and its newline in separate calls.
PID1_MESSAGE, PID1_NEWLINE = b"nagi-init: fixture message", b"\n"

HARNESS = r"""
#include "m28_real_ai_serial.h"
int main(int argc, char **argv) {
    for (int i = 1; i < argc; ++i) serial_record(STDOUT_FILENO, "%s", argv[i]);
    return 0;
}
"""


def emitted_writes(records):
    """Return what serial_record hands to each write(2), one datagram per call."""
    with tempfile.TemporaryDirectory() as tmp:
        source, binary = Path(tmp) / "harness.c", Path(tmp) / "harness"
        source.write_text(HARNESS)
        subprocess.run(["cc", "-std=c11", "-D_POSIX_C_SOURCE=200809L", "-Wall", "-Wextra", "-Werror",
                        "-I", HERE, source, "-o", binary], check=True)
        reader, writer = socket.socketpair(socket.AF_UNIX, socket.SOCK_DGRAM)
        with reader, writer:
            subprocess.run([binary, *records], stdout=writer, check=True, timeout=30)
            reader.setblocking(False)
            writes = []
            while True:
                try:
                    writes.append(reader.recv(4096))
                except BlockingIOError:
                    return writes


def serial_lines(data):
    with tempfile.TemporaryDirectory() as tmp:
        guest = object.__new__(MeasurementGuest)
        guest.serial = Path(tmp) / "serial.log"
        guest.serial.write_bytes(data)
        return guest.lines(final=True)


def app_samples(lines):
    rows = [i for i, line in enumerate(lines) if line.startswith("nagi-m28-ai: sample ")]
    return {app: (row, 0.25, 0.75) for app, row in zip(APPS, rows)}


def with_open_pid1_line(writes, position):
    """PID 1 has written its message but not its newline when one record arrives."""
    return b"".join([*writes[:position], PID1_MESSAGE, writes[position], PID1_NEWLINE,
                     *writes[position + 1:]])


class SerialRecordTest(unittest.TestCase):
    def test_a_record_joined_to_an_open_pid1_line_rejects_the_measurement(self):
        # The former wrapper wrote the bare record. This is the failure to avoid,
        # and the check itself must go on rejecting it.
        writes = [record.encode() for record in RECORDS]
        lines = serial_lines(with_open_pid1_line(writes, 0))
        with self.assertRaises(MeasurementRejected) as caught:
            assess(lines, app_samples(lines), STORED, True)
        self.assertEqual(caught.exception.reason, "memory-phase-order")

    @unittest.skipUnless(shutil.which("cc"), "needs a host C compiler")
    def test_each_record_is_one_write_that_survives_an_open_pid1_line(self):
        writes = emitted_writes(RECORDS)
        self.assertEqual(writes, [b"\n" + record.encode() for record in RECORDS])
        for position in range(len(writes)):
            with self.subTest(position=position):
                lines = serial_lines(with_open_pid1_line(writes, position))
                self.assertIn(PID1_MESSAGE.decode(), lines)
                self.assertTrue(assess(lines, app_samples(lines), STORED, True)["passed"])

    @unittest.skipUnless(shutil.which("cc"), "needs a host C compiler")
    def test_an_oversized_record_is_dropped_instead_of_truncated(self):
        self.assertEqual(emitted_writes(["x" * 254, "x" * 255, "last\n"]),
                         [b"\n" + b"x" * 254, b"\nlast\n"])

    def test_a_kernel_message_inside_a_record_is_still_rejected(self):
        broken = BEFORE_LOAD.replace("mem_available", "mem_[    9.1] fixture\navailable")
        lines = serial_lines("".join([broken, *RECORDS[1:]]).encode())
        with self.assertRaises(MeasurementRejected) as caught:
            assess(lines, app_samples(lines), STORED, True)
        self.assertEqual(caught.exception.reason, "memory-phase-record")

    def test_wrappers_write_serial_only_through_the_shared_record(self):
        for name in ("m28_real_ai_guest.c", "m28_baseline_guest.c"):
            source = (HERE / name).read_text()
            self.assertIn("serial_record(", source)
            self.assertNotIn("dprintf(", source)

    def test_receipt_names_the_rejection_without_the_serial_text(self):
        template = b"fixture template"
        lines = serial_lines(with_open_pid1_line([record.encode() for record in RECORDS], 0))
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "data-template.raw").write_bytes(template)
            flow = Mock(bundle=root, password="fixture text", samples=app_samples(lines))
            flow.registration_screenshots.return_value = {}
            guest = Mock()
            guest.lines.return_value = lines
            guest.boot_media.return_value = ["system", "data", "model"]
            guest.process.returncode = 0
            guest.stop.return_value = True
            guest.failure_progress.return_value = {}
            with (patch("run_m28_real_ai.prepare", return_value={"original_artifacts": {
                      "data-template.raw": hashlib.sha256(template).hexdigest()}}),
                  patch("run_m28_real_ai.MeasurementFlow", return_value=flow),
                  patch("run_m28_real_ai.MeasurementGuest", return_value=guest),
                  patch("run_m28_real_ai.saved_text", return_value=STORED)):
                run(root, root / "wrapper", root / "completion", root / "model",
                    root / "out", "1" * 40, False)
            text = (root / "out/result.json").read_text()
        receipt = json.loads(text)
        self.assertFalse(receipt["passed"])
        self.assertEqual(receipt["failure_stage"], "assessment")
        self.assertEqual(receipt["rejection"], "memory-phase-order")
        self.assertNotIn(PID1_MESSAGE.decode(), text)


if __name__ == "__main__":
    unittest.main()
