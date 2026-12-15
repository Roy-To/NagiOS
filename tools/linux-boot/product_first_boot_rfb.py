#!/usr/bin/env python3
"""Prepare and supervise the approved product first-boot RFB observation.

This runner deliberately has no development-control hooks. Its only guest input
is RFB KeyEvent traffic to an owned IPv4 loopback VNC listener. The initial
screen and explicit empty Unlock screens may be captured before input; other
full-frame captures remain stage-gated and are denied while a credential field
is incomplete. Registration, Unlock and logout-stage captures record only the
operator's empty-form confirmation and frame geometry; their pixels are never
encoded or persisted. Synthetic app text uses a separate bounded command after
an authenticated app screen capture; hidden credential input remains isolated.
The run12 flow captures Notes then Calendar before Sign out, supports password-only
relogin and both readbacks, then captures ordinary Files/Settings screens before a
state-only final Sign out. The QEMU child runner owns the QEMU process and deadline.
"""

from __future__ import annotations

import argparse
import getpass
import hashlib
import json
import os
import re
import selectors
import shutil
import signal
import socket
import statistics
import stat
import struct
import subprocess
import sys
import time
import zlib
from dataclasses import dataclass, replace
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Iterable


REPO_ROOT = Path(__file__).resolve().parents[2]
TOOLS_ROOT = REPO_ROOT / "tools" / "linux-boot"
OUT_ROOT = TOOLS_ROOT / "out"
CHILD_RUNNER = TOOLS_ROOT / "run_qemu_child.py"
# Distribution template. Bind these paths and digests together in a reviewed
# candidate bundle. Neither the environment nor the CLI may supply trust pins.
BINDING_ROOT = OUT_ROOT / "approved-inputs"
DEFAULT_SOURCE_RECEIPT = BINDING_ROOT / "first-boot-source-inputs.json"
DEFAULT_SOURCE_OBSERVATION_PLAN = BINDING_ROOT / "first-boot-observation-plan.md"
DEFAULT_OBSERVATION_PLAN = BINDING_ROOT / "observation-binding.md"
DEFAULT_BASE_OBSERVATION_PLAN = BINDING_ROOT / "base-observation-plan.md"
DEFAULT_BOARD = BINDING_ROOT / "board.md"
QEMU_PATH = BINDING_ROOT / "qemu-system-x86_64"
CANDIDATE_SOURCE = "UNBOUND"
SOURCE_RECEIPT_SHA256 = "UNBOUND"
SOURCE_OBSERVATION_PLAN_SHA256 = "UNBOUND"
BASE_OBSERVATION_PLAN_SHA256 = "UNBOUND"
OBSERVATION_PLAN_SHA256 = "UNBOUND"
CPIO_SHA256 = "UNBOUND"
PID1_SHA256 = "UNBOUND"
KERNEL_SHA256 = "UNBOUND"
SYSTEM_SHA256 = "UNBOUND"
DATA_SHA256 = "UNBOUND"
SELECTION_SHA256 = "UNBOUND"
SYSTEM_METADATA_SHA256 = "UNBOUND"
PAIRED_PREFLIGHT_SHA256 = "UNBOUND"
QEMU_SHA256 = "UNBOUND"
TIMEOUT_SECONDS = 600
# Operator-stop supervision allows five seconds for TERM before KILL and wait().
SUPERVISOR_CLEANUP_SECONDS = 10.0
RFB_PORT = 5968
RFB_ACCESS_CONTRACT = {
    "requires": "trusted dedicated host, IPv4 loopback only",
    "check": "sole established runner socket and reverse QEMU peer before each KeyEvent and frame request",
    "scope": "point-in-time checks, no continuous exclusion; in-interval checks contribute to latency",
    "failure": "INCOMPLETE, no measurement results",
}
RFB_WIDTH = 640
RFB_HEIGHT = 480
MAX_SERIAL_BYTES = 16 * 1024 * 1024
LANGUAGE_DIAGNOSTIC_REGISTRATION_MARKER = b"NAGI_LINUX_OWNER_REGISTRATION_WAITING_FOR_INPUT"
LANGUAGE_DIAGNOSTIC_SETTLE_SECONDS = 0.5
MAX_FRAME_PIXELS = 4096 * 4096
RFB_ENCODING_RAW = 0
RFB_ENCODING_DESKTOP_SIZE = -223
RFB_ENCODING_LAST_RECT = -224
L11_7_UPDATE_TIMEOUT_SECONDS = 2.0
L11_7_NO_INPUT_CONTROL_SAMPLE_COUNT = 3
L11_7_NO_INPUT_CONTROL_SAMPLE_INTERVAL_SECONDS = 0.1
L11_7_NO_INPUT_CONTROL_CAPTURE_TIMEOUT_SECONDS = 2.0
L11_7_NO_INPUT_CONTROL_MAX_SECONDS = 7.0
L11_7_MEASUREMENT_CONTRACT = {
    "schema": "nagi-l11-7-rfb-measurement/v4",
    "dec116_targets": {
        "power_on_to_login_seconds": 20,
        "login_to_usable_desktop_seconds": 5,
        "key_to_display_milliseconds": 50,
        "native_app_launch_seconds": 1,
    },
    "repetitions": {"cold_boot": 5, "same_data_reboot": 5},
    "key_to_display": {
        "start": "host CLOCK_MONOTONIC immediately before sending the RFB key-press KeyEvent",
        "end": "host CLOCK_MONOTONIC immediately after all bytes of one requested incremental FramebufferUpdate are received",
        "request": "RFB FramebufferUpdateRequest incremental=1 over the existing product RFB connection",
        "baseline": "complete full-frame capture after operator confirms the authenticated Desktop, followed by three complete forced full-frame refreshes on the same authenticated RFB session before the measured key",
        "target_region": "operator-selected rectangle whose expected key-specific visible change is inspected in the saved before/after images",
        "valid_sample": "quiet no-input control passes, target-region pixels differ from the pre-key baseline, the complete update is received, and the operator confirms the expected key-specific visible change",
        "non_samples": ["baseline_unstable", "baseline_control_timeout", "unrelated_update", "no_change", "framebuffer_resized", "quiet_timeout", "partial_update_timeout", "send_timeout", "unconfirmed", "rejected_visual_change"],
        "per_update_timeout_seconds": L11_7_UPDATE_TIMEOUT_SECONDS,
        "pre_key_control": {
            "method": "with no input sent, issue three incremental=0 full-frame refreshes at 100 ms intervals; require every response to complete and cover the full frame",
            "quiet": "all three complete snapshots have byte-identical full RGB pixels to the baseline; only then may the measured key be sent",
            "activity": "any changed pixel before the key is pre_input_activity, invalidates Desktop confirmation, and sends no measured key",
            "partial_or_timeout": "partial, incomplete, or timed-out full refresh is not quiet; no key is sent; an unresolved request is never reissued and the RFB session is ended",
            "window": "at least 300 ms from the initial baseline completion through the third refresh schedule, bounded by the 7 second control deadline and enclosing run deadline",
            "diagnostic_only": ["control status", "complete-frame count", "full-frame and target-region SHA-256 values", "changed-pixel counts", "completion timestamps", "response bytes", "saved no-input snapshots"],
            "formal_aggregation": "control diagnostics are never latency samples; aggregate only operator-confirmed target transitions with quiet control, a complete incremental update, target-region pixel change, and an identical transition-profile SHA-256",
        },
        "formal_aggregation": "group only identical transition profiles (key, keysym, target region, expected change); never combine profile hashes; cold 5 and same-Data reboot 5 are a plan, not execution or Data-identity evidence",
        "deadline": "one absolute host monotonic deadline covers key press send, press-send completion, key release send, measured incremental request send, and the complete fragmented response",
        "input_send_completion": "host CLOCK_MONOTONIC immediately after the key-press KeyEvent sendall returns",
        "aggregate": "only operator-confirmed observed samples have latency_ns; missing, unrelated, and unconfirmed observations are excluded",
        "scope": "host RFB round trip plus guest processing; excludes guest evdev-to-present clock and physical scanout",
        "dec116_50ms_target": "reference only; this RFB interval does not assert the in-guest input-to-present target",
    },
    "phase_source": "operator command label; this runner does not prove cross-run Data identity or reboot pairing",
}
CAPTURE_ORDER = ("boot_screen", "login", "desktop", "notes", "files", "settings", "calendar", "logout")
SENSITIVE_CAPTURE_LABELS = frozenset(
    {"registration", "unlock", "logout", "relogin_unlock", "logout_after_apps"}
)
APP_ORDER = ("notes", "files", "settings", "calendar")
RUN12_INITIAL_APP_ORDER = ("notes", "calendar")
RUN12_READBACK_ORDER = ("notes_readback", "calendar_readback")
RUN12_POST_READBACK_APP_ORDER = ("files", "settings")
RUN12_REQUIRED_CAPTURE_ORDER = (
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
    *RUN12_POST_READBACK_APP_ORDER,
    "logout_after_apps",
)
KEYSYMS = {
    "tab": 0xFF09,
    "enter": 0xFF0D,
    "escape": 0xFF1B,
    "backspace": 0xFF08,
    "space": 0x20,
    "left": 0xFF51,
    "up": 0xFF52,
    "right": 0xFF53,
    "down": 0xFF54,
}
FAILURE_MARKERS = (
    b"Kernel panic - not syncing:",
    b"nagi-init: startup failed",
    b"nagi-init: lifecycle failure (",
    b"nagi-init: state=failed",
)


class RunnerError(RuntimeError):
    """Pinned inputs, RFB transport, or the first-boot observation contract failed."""


def _identity(metadata: os.stat_result) -> tuple[int, ...]:
    return (
        metadata.st_dev,
        metadata.st_ino,
        metadata.st_mode,
        metadata.st_nlink,
        metadata.st_uid,
        metadata.st_size,
        metadata.st_mtime_ns,
        metadata.st_ctime_ns,
    )


def _identity_stable(metadata: os.stat_result) -> tuple[int, ...]:
    """Return identity fields that must stay fixed while a private serial grows."""
    return (
        metadata.st_dev,
        metadata.st_ino,
        metadata.st_mode,
        metadata.st_nlink,
        metadata.st_uid,
        metadata.st_gid,
    )


def _regular_file(path: Path, name: str, *, executable: bool = False) -> Path:
    try:
        resolved = path.resolve(strict=True)
        metadata = path.lstat()
    except OSError as error:
        raise RunnerError(f"{name} is unavailable ({error.__class__.__name__})") from None
    if path != resolved or stat.S_ISLNK(metadata.st_mode) or not stat.S_ISREG(metadata.st_mode):
        raise RunnerError(f"{name} must be a canonical regular file")
    if metadata.st_size <= 0:
        raise RunnerError(f"{name} must not be empty")
    if executable and not os.access(path, os.X_OK):
        raise RunnerError(f"{name} is not executable")
    return path


def hash_file(path: Path, name: str) -> tuple[str, int]:
    path = _regular_file(path, name)
    flags = os.O_RDONLY | getattr(os, "O_CLOEXEC", 0) | getattr(os, "O_NOFOLLOW", 0)
    try:
        fd = os.open(path, flags)
    except OSError as error:
        raise RunnerError(f"{name} cannot be opened ({error.__class__.__name__})") from None
    digest = hashlib.sha256()
    size = 0
    try:
        before = os.fstat(fd)
        if not stat.S_ISREG(before.st_mode):
            raise RunnerError(f"{name} changed to a non-regular file")
        identity = _identity(before)
        while True:
            chunk = os.read(fd, 1024 * 1024)
            if not chunk:
                break
            size += len(chunk)
            digest.update(chunk)
        after = os.fstat(fd)
        try:
            path_after = path.lstat()
        except OSError as error:
            raise RunnerError(f"{name} path changed ({error.__class__.__name__})") from None
        if _identity(after) != identity or _identity(path_after) != identity:
            raise RunnerError(f"{name} changed while being hashed")
        return digest.hexdigest(), size
    finally:
        os.close(fd)


def _read_bytes(path: Path, expected_sha256: str, name: str, limit: int) -> bytes:
    digest, size = hash_file(path, name)
    if digest != expected_sha256 or size > limit:
        raise RunnerError(f"{name} does not match its fixed digest or size limit")
    flags = os.O_RDONLY | getattr(os, "O_CLOEXEC", 0) | getattr(os, "O_NOFOLLOW", 0)
    fd = os.open(path, flags)
    try:
        before = os.fstat(fd)
        payload = bytearray()
        while len(payload) <= limit:
            chunk = os.read(fd, min(65536, limit + 1 - len(payload)))
            if not chunk:
                break
            payload.extend(chunk)
        after = os.fstat(fd)
        if _identity(before) != _identity(after) or len(payload) != size or hashlib.sha256(payload).hexdigest() != expected_sha256:
            raise RunnerError(f"{name} changed while being read")
        return bytes(payload)
    finally:
        os.close(fd)


def _json_object(payload: bytes, name: str) -> dict[str, Any]:
    try:
        value = json.loads(payload.decode("utf-8"))
    except (UnicodeError, json.JSONDecodeError):
        raise RunnerError(f"{name} is not valid UTF-8 JSON") from None
    if not isinstance(value, dict):
        raise RunnerError(f"{name} must be a JSON object")
    return value


def _json_value(payload: bytes, name: str) -> Any:
    try:
        return json.loads(payload.decode("utf-8"))
    except (UnicodeError, json.JSONDecodeError):
        raise RunnerError(f"{name} is not valid UTF-8 JSON") from None


def _verify_external_pin(record: dict[str, Any], name: str, expected_sha: str) -> dict[str, Any]:
    if not isinstance(record, dict) or not {"path", "sha256"}.issubset(record):
        raise RunnerError(f"{name} pin is incomplete")
    path = Path(record["path"])
    digest, size = hash_file(path, name)
    if digest != expected_sha or digest != record["sha256"]:
        raise RunnerError(f"{name} does not match the fixed pin")
    if "bytes" in record and record["bytes"] != size:
        raise RunnerError(f"{name} size does not match the fixed pin")
    return {"path": path.as_posix(), "sha256": digest, "bytes": size}


def _copy_pinned(source: Path, destination: Path, expected_sha: str, expected_size: int, *, private: bool) -> dict[str, Any]:
    source = _regular_file(source, "pinned input")
    in_flags = os.O_RDONLY | getattr(os, "O_CLOEXEC", 0) | getattr(os, "O_NOFOLLOW", 0)
    out_flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_CLOEXEC", 0) | getattr(os, "O_NOFOLLOW", 0)
    try:
        input_fd = os.open(source, in_flags)
        output_fd = os.open(destination, out_flags, 0o600 if private else 0o400)
    except OSError as error:
        try:
            os.close(input_fd)
        except (OSError, UnboundLocalError):
            pass
        raise RunnerError(f"pinned input cannot be copied ({error.__class__.__name__})") from None
    digest = hashlib.sha256()
    copied = 0
    try:
        before = os.fstat(input_fd)
        source_identity = _identity(before)
        while True:
            chunk = os.read(input_fd, 1024 * 1024)
            if not chunk:
                break
            digest.update(chunk)
            copied += len(chunk)
            view = memoryview(chunk)
            while view:
                written = os.write(output_fd, view)
                view = view[written:]
        after = os.fstat(input_fd)
        path_after = source.lstat()
        if _identity(after) != source_identity or _identity(path_after) != source_identity:
            raise RunnerError("pinned input changed while being copied")
        actual = digest.hexdigest()
        if actual != expected_sha or copied != expected_size:
            raise RunnerError("pinned input copy does not match its source digest and size")
        os.fsync(output_fd)
        os.fchmod(output_fd, 0o600 if private else 0o444)
    finally:
        os.close(input_fd)
        os.close(output_fd)
    return {"path": destination.as_posix(), "sha256": digest.hexdigest(), "bytes": copied, "mode": "0600" if private else "0444"}


def _write_new(path: Path, payload: bytes, mode: int = 0o600) -> tuple[str, int]:
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_CLOEXEC", 0) | getattr(os, "O_NOFOLLOW", 0)
    try:
        fd = os.open(path, flags, mode)
    except OSError as error:
        raise RunnerError(f"refusing to overwrite {path.name} ({error.__class__.__name__})") from None
    try:
        view = memoryview(payload)
        while view:
            written = os.write(fd, view)
            view = view[written:]
        os.fsync(fd)
        os.fchmod(fd, mode)
    finally:
        os.close(fd)
    return hashlib.sha256(payload).hexdigest(), len(payload)


def _canonical_json(value: Any) -> bytes:
    return (json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False) + "\n").encode("utf-8")


def transition_profile_sha256(
    key_name: str,
    keysym: int,
    target_region: tuple[int, int, int, int],
    expected_change: str,
) -> str:
    profile = {
        "schema": "nagi-l11-7-visible-transition/v1",
        "key": key_name,
        "keysym": keysym,
        "target_region": list(target_region),
        "expected_change": expected_change,
    }
    return hashlib.sha256(_canonical_json(profile)).hexdigest()


def _login_input(source: dict[str, Any]) -> dict[str, Any] | None:
    """The pinned source receipt selects the flow. There is no runtime override."""
    if source.get("approved_scope") == "first_boot_only" and "l11_7" not in source:
        return None
    phase = source.get("l11_7")
    extended = source.get("approved_scope") == "l11_7_responsiveness"
    fields = {"phase", "pair", "generation", "previous_run", "data_sha256"}
    if extended:
        fields.add("profile")
        if (not isinstance(phase, dict) or phase.get("profile") != RESPONSIVENESS["schema"]
                or phase.get("phase") == "prepare"):
            raise RunnerError("timing profile requires a registered Data pair")
    if (source.get("approved_scope") not in ("l11_7_login", "l11_7_responsiveness")
            or not isinstance(phase, dict) or set(phase) != fields
            or type(phase["pair"]) is not int or type(phase["generation"]) is not int):
        raise RunnerError("invalid L11-7 input receipt")
    name, pair, generation = phase["phase"], phase["pair"], phase["generation"]
    if name == "prepare":
        if (pair, generation, phase["previous_run"], phase["data_sha256"]) != (0, 0, None, DATA_SHA256):
            raise RunnerError("preparation requires the original unused Data")
    elif (not 1 <= pair <= 5 or (name, generation) not in (("cold_boot", 1), ("same_data_reboot", 2))
          or not isinstance(phase["previous_run"], dict)):
        raise RunnerError("invalid L11-7 pair or generation")
    return phase


def _login_data(source: dict[str, Any], phase: dict[str, Any]) -> dict[str, Any]:
    original = source["inputs"]["data"]
    if phase["phase"] == "prepare":
        return original
    pin = phase["previous_run"]
    if set(pin) != {"path", "sha256"} or not isinstance(pin["path"], str):
        raise RunnerError("missing previous L11-7 receipt pin")
    receipt_path = Path(pin["path"])
    previous = _json_object(_read_bytes(receipt_path, pin["sha256"], "previous run", 1024*1024), "previous run")
    source_pair = 0 if phase["phase"] == "cold_boot" else phase["pair"]
    expected_phase = "prepare" if source_pair == 0 else "cold_boot"
    prior = previous.get("l11_7")
    if (receipt_path.name != "run-receipt.json" or not isinstance(prior, dict)
            or type(prior.get("pair")) is not int or type(prior.get("generation")) is not int
            or prior.get("phase") != expected_phase or prior.get("pair") != source_pair
            or prior.get("generation") != phase["generation"] - 1
            or (source_pair != 0 and prior.get("profile") != phase.get("profile"))
            or not _login_retired(previous) or previous.get("status") != "PASS"
            or previous.get("candidate_source_commit") != CANDIDATE_SOURCE
            or previous.get("data_filesystem_uuid") != source["filesystem_uuid"]
            or previous.get("initramfs_sha256") != CPIO_SHA256
            or previous.get("system_sha256") != SYSTEM_SHA256
            or previous.get("kernel_sha256") != KERNEL_SHA256):
        raise RunnerError("wrong prior login run, candidate, pair, generation or retirement")
    frozen = previous.get("post_data")
    path = receipt_path.parent / "data.raw"
    if (not isinstance(frozen, dict) or frozen.get("path") != str(path)
            or frozen.get("bytes") != original["bytes"] or phase["data_sha256"] == DATA_SHA256
            or path.stat().st_mode & 0o222 or path.stat().st_nlink != 1):
        raise RunnerError("login requires a frozen registered Data image from the preceding run")
    return _verify_external_pin(frozen, "registered Data", phase["data_sha256"])


def _validate_pair(source_receipt: dict[str, Any], receipt_path: Path) -> tuple[dict[str, Any], dict[str, Any], dict[str, Any]]:
    if source_receipt.get("schema") != "nagi-product-first-boot-source-inputs/v1":
        raise RunnerError("source input receipt schema is not supported")
    _login_input(source_receipt)
    if source_receipt.get("source_head") != CANDIDATE_SOURCE:
        raise RunnerError("source receipt does not pin the approved first-boot candidate")
    if source_receipt.get("first_boot_runner") is not None:
        raise RunnerError("source receipt already names a different first-boot runner")
    if source_receipt.get("status") != "WAITING_SDK_RUNNER" or source_receipt.get("qemu_started") is not False or source_receipt.get("launch_authorized") is not False:
        raise RunnerError("source receipt is not an unstarted SDK-runner handoff")
    source_plan_pin = _verify_external_pin(
        source_receipt.get("observation_plan"),
        "Integration first-boot observation plan",
        SOURCE_OBSERVATION_PLAN_SHA256,
    )
    if Path(source_plan_pin["path"]) != DEFAULT_SOURCE_OBSERVATION_PLAN:
        raise RunnerError("Integration first-boot observation plan path differs from the fixed candidate")

    expected_inputs = {
        "pid1": PID1_SHA256,
        "initramfs": CPIO_SHA256,
        "kernel": KERNEL_SHA256,
        "system": SYSTEM_SHA256,
        "data": DATA_SHA256,
        "selection": SELECTION_SHA256,
        "system_signed_metadata": SYSTEM_METADATA_SHA256,
    }
    inputs = source_receipt.get("inputs")
    if not isinstance(inputs, dict) or set(inputs) != set(expected_inputs):
        raise RunnerError("source receipt input names differ from the fixed candidate")
    verified: dict[str, Any] = {}
    for name, expected in expected_inputs.items():
        verified[name] = _verify_external_pin(inputs[name], f"input {name}", expected)

    pair_pin = source_receipt.get("official_paired_preflight")
    pair_manifest_pin = source_receipt.get("paired_manifest")
    assembly_pin = source_receipt.get("assembly")
    if not isinstance(pair_pin, dict) or pair_pin.get("sha256") != PAIRED_PREFLIGHT_SHA256:
        raise RunnerError("official paired-preflight receipt is not fixed")
    pair_path = Path(pair_pin["path"])
    pair_bytes = _read_bytes(pair_path, PAIRED_PREFLIGHT_SHA256, "official paired-preflight receipt", 1024 * 1024)
    pair = _json_object(pair_bytes, "official paired-preflight receipt")
    if (
        pair.get("preflight") != "PASS"
        or pair.get("qemu_started") is not False
        or pair.get("interactive_start_authorized") is not False
        or pair.get("qmp_enabled") is not False
        or pair.get("same_data_work_copy") is not True
        or pair.get("same_system_candidate") is not True
        or pair.get("serial_files_separate") is not True
        or pair.get("candidate_source_commit") != CANDIDATE_SOURCE
        or pair.get("initramfs_sha256") != CPIO_SHA256
        or pair.get("kernel_sha256") != KERNEL_SHA256
        or pair.get("system_sha256") != SYSTEM_SHA256
    ):
        raise RunnerError("official paired-preflight receipt does not pass the fixed no-start contract")

    if not isinstance(pair_manifest_pin, dict):
        raise RunnerError("paired request manifest pin is missing")
    manifest_pin = _verify_external_pin(pair_manifest_pin, "paired request manifest", pair_manifest_pin.get("sha256", ""))
    manifest = _json_object(_read_bytes(Path(manifest_pin["path"]), manifest_pin["sha256"], "paired request manifest", 1024 * 1024), "paired request manifest")
    if manifest.get("schema") != "nagi-task24-paired-run-preflight/v1" or manifest.get("candidate_source_commit") != CANDIDATE_SOURCE:
        raise RunnerError("paired request manifest is for a different schema or candidate")
    phases = manifest.get("phases")
    if not isinstance(phases, dict) or set(phases) != {"save", "read"}:
        raise RunnerError("paired manifest does not contain the exact save/read phases")
    for phase_name, phase in phases.items():
        if (
            not isinstance(phase, dict)
            or phase.get("qmp_enabled") is not False
            or phase.get("monitor") != "none"
            or phase.get("start_authorized") is not False
            or phase.get("timeout_seconds") != TIMEOUT_SECONDS
            or phase.get("system_read_only") is not True
            or phase.get("data_read_only") is not False
        ):
            raise RunnerError(f"paired manifest {phase_name} phase violates the pinned no-start contract")
    if manifest["data_work_copy"].get("filesystem_uuid") != source_receipt.get("filesystem_uuid"):
        raise RunnerError("paired manifest Data UUID differs from the source receipt")
    if Path(manifest["data_work_copy"].get("path", "")) != Path(source_receipt["paired_preflight_copy"]["path"]):
        raise RunnerError("paired manifest Data workcopy path differs from source receipt")
    if (
        source_receipt["paired_preflight_copy"].get("sha256") != DATA_SHA256
        or source_receipt["paired_preflight_copy"].get("bytes") != verified["data"]["bytes"]
        or manifest.get("artifacts", {}).get("initramfs", {}).get("sha256") != CPIO_SHA256
        or manifest.get("artifacts", {}).get("kernel", {}).get("sha256") != KERNEL_SHA256
        or manifest.get("artifacts", {}).get("system_image", {}).get("sha256") != SYSTEM_SHA256
    ):
        raise RunnerError("paired manifest artifact or Data-copy digest differs from the fixed source receipt")
    for phase_name, phase in phases.items():
        if (
            phase.get("filesystem_uuid") != source_receipt.get("filesystem_uuid")
            or Path(phase.get("data_image", "")) != Path(source_receipt["paired_preflight_copy"]["path"])
            or phase.get("kernel", {}).get("sha256") != KERNEL_SHA256
            or phase.get("initramfs", {}).get("sha256") != CPIO_SHA256
            or phase.get("system_image", {}).get("sha256") != SYSTEM_SHA256
        ):
            raise RunnerError(f"paired manifest {phase_name} paths or hashes differ from the fixed inputs")

    if not isinstance(assembly_pin, dict):
        raise RunnerError("assembly receipt pin is missing")
    assembly_digest = assembly_pin.get("sha256")
    assembly = _json_object(_read_bytes(Path(assembly_pin["path"]), assembly_digest, "assembly receipt", 4 * 1024 * 1024), "assembly receipt")
    if (
        assembly.get("host_verified") is not True
        or assembly.get("initramfs_sha256") != CPIO_SHA256
        or assembly.get("data_uuid") != source_receipt.get("filesystem_uuid")
        or assembly.get("data_work_copy", {}).get("sha256") != DATA_SHA256
    ):
        raise RunnerError("assembly receipt does not match the pinned product inputs")
    if source_receipt.get("filesystem_uuid") != pair.get("data_filesystem_uuid"):
        raise RunnerError("paired preflight Data UUID differs from source receipt")
    return verified, pair, {"manifest": manifest, "manifest_pin": manifest_pin, "assembly": assembly}


def qemu_argv(qemu: Path, staged: dict[str, Any], output_dir: Path) -> list[str]:
    serial_raw = output_dir / "serial.raw.tmp"
    data_copy = Path(staged["data"]["path"])
    system = Path(staged["system"]["path"])
    kernel = Path(staged["kernel"]["path"])
    cpio = Path(staged["initramfs"]["path"])
    path_values = (qemu.as_posix(), serial_raw.as_posix(), data_copy.as_posix(), system.as_posix(), kernel.as_posix(), cpio.as_posix())
    if any("," in value or "\n" in value or "\r" in value for value in path_values):
        raise RunnerError("QEMU paths must not contain commas or line breaks")
    return [
        qemu.as_posix(),
        "-name", f"nagi-product-first-boot-{CANDIDATE_SOURCE[:8]}",
        "-machine", "q35",
        "-accel", "tcg,thread=multi",
        "-cpu", "max",
        "-smp", "4",
        "-m", "8192",
        "-kernel", kernel.as_posix(),
        "-initrd", cpio.as_posix(),
        "-append", "console=ttyS0 rdinit=/init",
        "-drive", f"if=none,file={system.as_posix()},format=raw,readonly=on,id=systemdisk",
        "-device", "virtio-blk-pci,drive=systemdisk",
        "-drive", f"if=none,file={data_copy.as_posix()},format=raw,id=datadisk",
        "-device", "virtio-blk-pci,drive=datadisk",
        "-device", f"VGA,xres={RFB_WIDTH},yres={RFB_HEIGHT},edid=on",
        "-display", f"vnc=127.0.0.1:{RFB_PORT - 5900},ipv4=on,ipv6=off",
        "-nic", "none",
        "-serial", f"file:{serial_raw.as_posix()}",
        "-monitor", "none",
        "-no-reboot",
    ]


def validate_qemu_argv(argv: list[str], *, qemu: Path, output_dir: Path, port: int = RFB_PORT) -> None:
    if not argv or Path(argv[0]) != qemu:
        raise RunnerError("QEMU argv executable differs from the pinned QEMU")
    pairs = list(zip(argv, argv[1:]))
    if "-qmp" in argv or "-monitor" not in argv or argv[argv.index("-monitor") + 1] != "none":
        raise RunnerError("first-boot QEMU argv must have no QMP and -monitor none")
    if "-nic" not in argv or argv[argv.index("-nic") + 1] != "none":
        raise RunnerError("first-boot QEMU argv must disable all network devices")
    if "-smp" not in argv or argv[argv.index("-smp") + 1] != "4" or "-m" not in argv or argv[argv.index("-m") + 1] != "8192":
        raise RunnerError("first-boot QEMU argv must pin 4 vCPU and 8 GiB")
    if "-machine" not in argv or argv[argv.index("-machine") + 1] != "q35" or "-accel" not in argv or argv[argv.index("-accel") + 1] != "tcg,thread=multi":
        raise RunnerError("first-boot QEMU argv must pin q35/TCG")
    if "-display" not in argv or argv[argv.index("-display") + 1] != f"vnc=127.0.0.1:{port - 5900},ipv4=on,ipv6=off":
        raise RunnerError("first-boot RFB display must bind only to IPv4 loopback")
    if "-serial" not in argv or argv[argv.index("-serial") + 1] != f"file:{(output_dir / 'serial.raw.tmp').as_posix()}":
        raise RunnerError("first-boot serial must use the run-owned private file")
    drive_args = [argv[index + 1] for index, value in enumerate(argv[:-1]) if value == "-drive"]
    if len(drive_args) != 2 or "readonly=on" not in drive_args[0] or "readonly=on" in drive_args[1]:
        raise RunnerError("first-boot QEMU must use read-only System and writable Data")
    device_args = [argv[index + 1] for index, value in enumerate(argv[:-1]) if value == "-device"]
    expected_disks = ["virtio-blk-pci,drive=systemdisk", "virtio-blk-pci,drive=datadisk"]
    if len(device_args) != 3 or device_args[:2] != expected_disks:
        raise RunnerError("first-boot QEMU must attach read-only System and writable Data through fixed virtio devices")
    if not device_args[2].startswith("VGA,"):
        raise RunnerError("first-boot QEMU must provide a VGA framebuffer for RFB")


def child_runner_argv(argv: list[str], serial_path: Path, qemu_log: Path) -> list[str]:
    return [
        sys.executable, "-B", CHILD_RUNNER.as_posix(),
        "--shutdown-mode", "operator-stop",
        "--timeout-seconds", str(TIMEOUT_SECONDS),
        "--serial-log", serial_path.as_posix(),
        "--qemu-log", qemu_log.as_posix(),
        "--", *argv,
    ]


def _port_is_free(port: int) -> bool:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 0)
        try:
            sock.bind(("127.0.0.1", port))
        except OSError:
            return False
        return True


def _require_bound_inputs() -> None:
    digests = (
        SOURCE_RECEIPT_SHA256,
        SOURCE_OBSERVATION_PLAN_SHA256,
        BASE_OBSERVATION_PLAN_SHA256,
        OBSERVATION_PLAN_SHA256,
        CPIO_SHA256,
        PID1_SHA256,
        KERNEL_SHA256,
        SYSTEM_SHA256,
        DATA_SHA256,
        SELECTION_SHA256,
        SYSTEM_METADATA_SHA256,
        PAIRED_PREFLIGHT_SHA256,
        QEMU_SHA256,
        UNLOCK_HEADING_PNG,
        *LOGIN_DESKTOP_PNG,
        *SHELL_RGB.values(),
        *APP_RGB.values(),
    )
    if not LOGIN_DESKTOP_PNG or not re.fullmatch(r"[0-9a-f]{40}", CANDIDATE_SOURCE) or not all(
        re.fullmatch(r"[0-9a-f]{64}", digest) for digest in digests
    ):
        raise RunnerError("candidate inputs are unbound")


def prepare(output_dir: Path) -> dict[str, Any]:
    _require_bound_inputs()
    output_dir = Path(output_dir)
    if not output_dir.is_absolute():
        output_dir = REPO_ROOT / output_dir
    try:
        canonical_out = OUT_ROOT.resolve(strict=True)
        resolved_parent = output_dir.parent.resolve(strict=True)
        if resolved_parent != canonical_out or output_dir.exists() or output_dir.is_symlink():
            raise RunnerError("output directory must be a new direct child of the SDK tools/linux-boot/out directory")
        output_dir = canonical_out / output_dir.name
        output_dir.mkdir(mode=0o700)
        os.chmod(output_dir, 0o700)
    except OSError as error:
        raise RunnerError(f"cannot reserve SDK output directory ({error.__class__.__name__})") from None

    receipt_bytes = _read_bytes(DEFAULT_SOURCE_RECEIPT, SOURCE_RECEIPT_SHA256, "fixed source input receipt", 64 * 1024)
    source_receipt = _json_object(receipt_bytes, "fixed source input receipt")
    external_inputs, pair, paired = _validate_pair(source_receipt, DEFAULT_SOURCE_RECEIPT)
    login_input = _login_input(source_receipt)
    if login_input:
        external_inputs["data"] = _login_data(source_receipt, login_input)
    binding_bytes = _read_bytes(DEFAULT_OBSERVATION_PLAN, OBSERVATION_PLAN_SHA256, "candidate-bound L11-7 observation plan", 128 * 1024)
    base_plan_bytes = _read_bytes(DEFAULT_BASE_OBSERVATION_PLAN, BASE_OBSERVATION_PLAN_SHA256, "formal L11-7 observation plan", 128 * 1024)
    source_plan_pin = _verify_external_pin(source_receipt["observation_plan"], "Integration first-boot observation plan", SOURCE_OBSERVATION_PLAN_SHA256)
    source_plan_bytes = _read_bytes(Path(source_plan_pin["path"]), SOURCE_OBSERVATION_PLAN_SHA256, "Integration first-boot observation plan", 128 * 1024)
    binding_text = binding_bytes.decode("utf-8", errors="strict")
    for fixed_text in (CANDIDATE_SOURCE, CPIO_SHA256, SOURCE_RECEIPT_SHA256, BASE_OBSERVATION_PLAN_SHA256):
        if fixed_text not in binding_text:
            raise RunnerError("candidate-bound L11-7 observation plan does not bind every fixed input")
    qemu_pin = _verify_external_pin(source_receipt["host_qemu_candidate"], "pinned host QEMU", QEMU_SHA256)
    _regular_file(QEMU_PATH, "pinned host QEMU", executable=True)
    if Path(qemu_pin["path"]) != QEMU_PATH:
        raise RunnerError("QEMU path differs from the fixed candidate")
    child_hash, child_size = hash_file(CHILD_RUNNER, "SDK QEMU child runner")
    runner_hash, runner_size = hash_file(Path(__file__), "SDK first-boot runner")
    if not _port_is_free(RFB_PORT):
        raise RunnerError("fixed IPv4 loopback RFB port is already in use")

    captures_dir = output_dir / "captures"
    captures_dir.mkdir(mode=0o700)
    os.chmod(captures_dir, 0o700)
    copied: dict[str, Any] = {}
    names = {
        "pid1": "pid1.elf",
        "initramfs": "initramfs.cpio",
        "kernel": "kernel.bzImage",
        "system": "system.raw",
        "data": "data.raw",
        "selection": "nagi-data-selection.signed",
        "system_signed_metadata": "nagi-system-boot-metadata.signed",
    }
    for name, entry in external_inputs.items():
        target = output_dir / names[name]
        copied[name] = _copy_pinned(Path(entry["path"]), target, entry["sha256"], entry["bytes"], private=(name == "data"))
    plan_copy_sha, plan_copy_size = _write_new(output_dir / "observation-plan.md", binding_bytes, 0o444)
    base_plan_copy_sha, base_plan_copy_size = _write_new(output_dir / "base-observation-plan.md", base_plan_bytes, 0o444)
    source_plan_copy_sha, source_plan_copy_size = _write_new(output_dir / "source-observation-plan.md", source_plan_bytes, 0o444)
    source_copy_sha, source_copy_size = _write_new(output_dir / "source-inputs.json", receipt_bytes, 0o444)

    staged = {name: {"path": (output_dir / names[name]).as_posix(), "sha256": copied[name]["sha256"], "bytes": copied[name]["bytes"]} for name in copied}
    argv = qemu_argv(QEMU_PATH, staged, output_dir)
    validate_qemu_argv(argv, qemu=QEMU_PATH, output_dir=output_dir)
    runner_command = child_runner_argv(argv, output_dir / "serial.raw.tmp", output_dir / "qemu.log")
    argv_json = _canonical_json(argv)
    runner_json = _canonical_json(runner_command)
    argv_sha, argv_size = _write_new(output_dir / "qemu-argv.json", argv_json, 0o444)
    runner_sha, runner_size = _write_new(output_dir / "child-runner-argv.json", runner_json, 0o444)

    output_manifest = {
        "schema": "nagi-product-first-boot-rfb-manifest/v1",
        "candidate_source_commit": CANDIDATE_SOURCE,
        "source_input_receipt_sha256": SOURCE_RECEIPT_SHA256,
        "paired_preflight_sha256": PAIRED_PREFLIGHT_SHA256,
        "observation_plan_sha256": OBSERVATION_PLAN_SHA256,
        "base_observation_plan_sha256": BASE_OBSERVATION_PLAN_SHA256,
        "source_observation_plan_sha256": SOURCE_OBSERVATION_PLAN_SHA256,
        "filesystem_uuid": source_receipt["filesystem_uuid"],
        "qemu_path": QEMU_PATH.as_posix(),
        "qemu_sha256": QEMU_SHA256,
        "child_runner_path": CHILD_RUNNER.as_posix(),
        "child_runner_sha256": child_hash,
        "child_runner_bytes": child_size,
        "runner_sha256": runner_hash,
        "runner_bytes": runner_size,
        "artifacts": copied,
        "copied_observation_plan": {"path": (output_dir / "observation-plan.md").as_posix(), "sha256": plan_copy_sha, "bytes": plan_copy_size},
        "copied_base_observation_plan": {"path": (output_dir / "base-observation-plan.md").as_posix(), "sha256": base_plan_copy_sha, "bytes": base_plan_copy_size},
        "copied_source_observation_plan": {"path": (output_dir / "source-observation-plan.md").as_posix(), "sha256": source_plan_copy_sha, "bytes": source_plan_copy_size},
        "copied_source_receipt": {"path": (output_dir / "source-inputs.json").as_posix(), "sha256": source_copy_sha, "bytes": source_copy_size},
        "qemu_argv": {"path": (output_dir / "qemu-argv.json").as_posix(), "sha256": argv_sha, "bytes": argv_size},
        "child_runner_argv": {"path": (output_dir / "child-runner-argv.json").as_posix(), "sha256": runner_sha, "bytes": runner_size},
        "run_contract": {
            "rfb_access": RFB_ACCESS_CONTRACT,
            "timeout_seconds": TIMEOUT_SECONDS,
            "shutdown_mode": "operator-stop",
            "completion": "interactive mode: COMPLETE follows the required Logout capture; language diagnostic mode: COMPLETE stops after the fixed bounded diagnostic and remains INCOMPLETE",
            "reap": "run_qemu_child owns, terminates, waits for, and reports the QEMU child",
            "serial_transport": "private file; credential values are redacted before final evidence is retained",
            "display": f"127.0.0.1:{RFB_PORT}",
            "input": "RFB KeyEvent only; no pointer, clipboard, QMP, HMP, or development-control input",
            "screenshots": "interactive mode: initial full framebuffer before input; later frames after credential submission. Optional language-screen diagnostic: initial, post-Down, and post-Enter complete full frames only",
            "language_screen_diagnostic": {
                "flag": "--language-screen-diagnostic",
                "sequence": ["initial_full_frame", "Down press/release", "full_frame_after_down", "Enter press/release", "full_frame_after_enter"],
                "credential_input_and_submission": "disabled; the fixed diagnostic bypasses the interactive command loop",
                "frame_requirement": "each frame is returned by RfbSession.capture_full; partial framebuffers abort the diagnostic before the next key",
                "normal_interactive_flow": "unchanged unless the explicit diagnostic flag is supplied",
                "acceptance": "diagnostic-only; overall run status remains INCOMPLETE and does not prove guest key acceptance or product readiness",
            },
        },
        "l11_7_measurement_contract": L11_7_MEASUREMENT_CONTRACT,
        "qemu_started": False,
        "interactive_start_authorized": False,
        "integration_no_start": "WAITING_FOR_INTEGRATION",
        "firmware": "not used; fixed Linux kernel is loaded directly with -kernel",
    }
    if login_input:
        output_manifest["l11_7"] = login_input
        output_manifest["run_contract"].update(
            completion="confirmed Desktop, Sign out, empty Unlock (state only), COMPLETE, owned child reaped",
            screenshots="only the first full Desktop after session and Desktop serial commits",
            language_screen_diagnostic=None,
        )
        if "profile" in login_input:
            output_manifest["responsiveness"] = RESPONSIVENESS
            output_manifest["run_contract"].update(
                screenshots="state-only Unlock, authenticated Desktop and fixed focus/app observations",
                completion="confirmed focus transition and four app responses, Sign out, empty Unlock, reap",
            )
    manifest_sha, manifest_size = _write_new(output_dir / "output-manifest.json", _canonical_json(output_manifest), 0o444)
    preflight_receipt = {
        "schema": "nagi-product-first-boot-sdk-no-start/v1",
        "status": "PASS",
        "candidate_source_commit": CANDIDATE_SOURCE,
        "input_receipt_sha256": SOURCE_RECEIPT_SHA256,
        "paired_preflight_sha256": PAIRED_PREFLIGHT_SHA256,
        "observation_plan_sha256": OBSERVATION_PLAN_SHA256,
        "base_observation_plan_sha256": BASE_OBSERVATION_PLAN_SHA256,
        "source_observation_plan_sha256": SOURCE_OBSERVATION_PLAN_SHA256,
        "output_manifest_sha256": manifest_sha,
        "output_manifest_bytes": manifest_size,
        "qemu_argv_sha256": argv_sha,
        "child_runner_argv_sha256": runner_sha,
        "child_runner_sha256": child_hash,
        "runner_sha256": runner_hash,
        "qemu_sha256": QEMU_SHA256,
        "data_work_copy_sha256": copied["data"]["sha256"],
        "data_work_copy_bytes": copied["data"]["bytes"],
        "data_filesystem_uuid": source_receipt["filesystem_uuid"],
        "qemu_started": False,
        "interactive_start_authorized": False,
        "qmp_enabled": False,
        "network_enabled": False,
        "system_read_only": True,
        "data_read_only": False,
        "timeout_seconds": TIMEOUT_SECONDS,
        "rfb_access": RFB_ACCESS_CONTRACT,
        "rfb_endpoint": f"127.0.0.1:{RFB_PORT}",
        "screenshots_before_credentials_submitted": True,
        "l11_7_measurement_contract": L11_7_MEASUREMENT_CONTRACT,
        "credential_values_logged": False,
        "output_directory": output_dir.as_posix(),
        "integration_no_start": "WAITING_FOR_INTEGRATION",
    }
    if login_input:
        preflight_receipt["l11_7"] = login_input
        preflight_receipt["screenshots_before_credentials_submitted"] = False
        if "profile" in login_input:
            preflight_receipt["responsiveness"] = RESPONSIVENESS
    receipt_sha, receipt_size = _write_new(output_dir / "sdk-no-start-receipt.json", _canonical_json(preflight_receipt), 0o444)
    result = dict(preflight_receipt)
    result["receipt_sha256"] = receipt_sha
    result["receipt_bytes"] = receipt_size
    return result


def _listener_names(stdout: str, expected_pid: int) -> list[str]:
    current_pid: int | None = None
    names: list[str] = []
    file_count = 0
    name_count = 0
    for line in stdout.splitlines():
        if line.startswith("p"):
            if current_pid is not None or not line[1:].isdecimal():
                raise RunnerError("lsof returned an invalid QEMU process record")
            current_pid = int(line[1:])
        elif line.startswith("f"):
            if current_pid != expected_pid or file_count != name_count:
                raise RunnerError("lsof listener file record is not bound to the QEMU child")
            file_count += 1
        elif line.startswith("n"):
            if current_pid != expected_pid or file_count != name_count + 1:
                raise RunnerError("lsof listener name is not bound to the QEMU child")
            names.append(line[1:])
            name_count += 1
        elif line:
            raise RunnerError("lsof returned an unsupported record")
    if current_pid != expected_pid or file_count == 0 or file_count != name_count:
        raise RunnerError("lsof did not return the exact QEMU listener")
    return names


def owned_loopback_listener(pid: int, port: int, *, timeout: float = 2.0) -> bool:
    lsof = shutil.which("lsof") or "/usr/sbin/lsof"
    command = [lsof, "-nP", "-a", "-p", str(pid), f"-iTCP:{port}", "-sTCP:LISTEN", "-Fpfn"]
    if timeout <= 0:
        raise RunnerError("QEMU listener ownership check timeout must be positive")
    try:
        completed = subprocess.run(command, capture_output=True, text=True, timeout=timeout, check=False)
    except (OSError, subprocess.TimeoutExpired) as error:
        raise RunnerError(f"QEMU listener ownership check failed ({error.__class__.__name__})") from None
    if completed.returncode == 1 and not completed.stdout.strip():
        return False
    if completed.returncode != 0:
        raise RunnerError("lsof could not verify the owned QEMU listener")
    return _listener_names(completed.stdout, pid) == [f"127.0.0.1:{port}"]


class RfbError(RunnerError):
    """The loopback peer did not satisfy the raw framebuffer/key-only protocol."""


class RfbPeerError(RfbError):
    """The dedicated loopback connection could not be verified."""


def _require_sole_rfb_peer(connection: socket.socket, pid: int, deadline: float) -> None:
    # Inspect both directions, including other clients on this port. One TCP
    # connection has two records, in arbitrary process order. Never log them.
    message = "cannot establish sole runner connection to the owned QEMU RFB port"
    try:
        local_host, local_port = connection.getsockname()
        fd = connection.fileno()
        if (fd < 0 or local_host != "127.0.0.1" or not 0 < local_port <= 65535
                or connection.getpeername() != ("127.0.0.1", RFB_PORT)):
            raise RfbPeerError(message)
        command = [shutil.which("lsof") or "/usr/sbin/lsof", "-nP", "-a",
                   f"-iTCP:{RFB_PORT}", "-sTCP:ESTABLISHED", "-Fpfn"]
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise RfbPeerError(message)
        check = subprocess.run(command, capture_output=True, text=True,
                               timeout=min(2.0, remaining), check=False)
    except (OSError, ValueError, subprocess.SubprocessError):
        raise RfbPeerError(message) from None
    client, server = f"127.0.0.1:{local_port}", f"127.0.0.1:{RFB_PORT}"
    lines = check.stdout.splitlines()
    if (check.returncode or check.stderr or len(lines) != 6 or time.monotonic() >= deadline):
        raise RfbPeerError(message)
    if lines[0] == f"p{pid}":
        lines = lines[3:] + lines[:3]
    if (lines[:3] != [f"p{os.getpid()}", f"f{fd}", f"n{client}->{server}"]
            or lines[3] != f"p{pid}" or not re.fullmatch(r"f[0-9]+", lines[4])
            or lines[5] != f"n{server}->{client}"):
        raise RfbPeerError(message)


class IncompleteFullFrame(RfbError):
    """A complete response did not provide a full image at stable geometry."""

    def __init__(self, message: str, response_bytes_received: int):
        super().__init__(message)
        self.response_bytes_received = response_bytes_received


class RfbUpdateTimeout(RfbError):
    """A requested RFB update did not finish before its absolute deadline."""

    def __init__(self, message: str, *, response_bytes_received: int = 0):
        super().__init__(message)
        self.response_bytes_received = response_bytes_received


@dataclass(frozen=True)
class CapturedFrame:
    width: int
    height: int
    rgb: bytes
    completed_monotonic_ns: int | None = None
    response_bytes_received: int = 0
    rectangle_count: int = 0
    request_count: int = 0


@dataclass(frozen=True)
class NoInputControlObservation:
    status: str
    started_monotonic_ns: int
    completed_monotonic_ns: int
    actual_window_ns: int
    requested_window_ns: int
    sample_interval_ns: int
    frame_sha256s: tuple[str, ...]
    region_sha256s: tuple[str, ...]
    sample_completed_monotonic_ns: tuple[int, ...]
    changed_pixel_counts: tuple[int, ...]
    target_changed_pixel_counts: tuple[int, ...]
    response_bytes_received: int
    frames: tuple[CapturedFrame, ...] = ()

    def as_json(self) -> dict[str, Any]:
        return {
            "status": self.status,
            "started_monotonic_ns": self.started_monotonic_ns,
            "completed_monotonic_ns": self.completed_monotonic_ns,
            "actual_window_ns": self.actual_window_ns,
            "requested_window_ns": self.requested_window_ns,
            "sample_interval_ns": self.sample_interval_ns,
            "complete_frame_count": len(self.frame_sha256s),
            "frame_sha256s": list(self.frame_sha256s),
            "target_region_sha256s": list(self.region_sha256s),
            "sample_completed_monotonic_ns": list(self.sample_completed_monotonic_ns),
            "changed_pixel_counts": list(self.changed_pixel_counts),
            "target_changed_pixel_counts": list(self.target_changed_pixel_counts),
            "response_bytes_received": self.response_bytes_received,
        }


@dataclass(frozen=True)
class ReceivedFramebufferUpdate:
    rectangles: tuple[tuple[int, int, int, int, bytes], ...]
    completed_monotonic_ns: int
    response_bytes_received: int
    desktop_size: tuple[int, int] | None = None


@dataclass(frozen=True)
class DisplayLatencySample:
    status: str
    input_sent_monotonic_ns: int | None
    update_received_monotonic_ns: int | None
    latency_ns: int | None
    rectangle_count: int
    response_bytes_received: int = 0
    input_send_completed_monotonic_ns: int | None = None
    candidate_latency_ns: int | None = None
    target_region: tuple[int, int, int, int] | None = None
    changed_pixel_count: int = 0
    no_input_control: NoInputControlObservation | None = None
    initial_baseline_frame_sha256: str | None = None
    baseline_frame_sha256: str | None = None
    updated_frame_sha256: str | None = None
    baseline_region_sha256: str | None = None
    updated_region_sha256: str | None = None
    baseline_frame: CapturedFrame | None = None
    updated_frame: CapturedFrame | None = None

    def as_json(self) -> dict[str, Any]:
        return {
            "status": self.status,
            "input_sent_monotonic_ns": self.input_sent_monotonic_ns,
            "update_received_monotonic_ns": self.update_received_monotonic_ns,
            "input_send_completed_monotonic_ns": self.input_send_completed_monotonic_ns,
            "latency_ns": self.latency_ns,
            "rectangle_count": self.rectangle_count,
            "response_bytes_received": self.response_bytes_received,
            "candidate_latency_ns": self.candidate_latency_ns,
            "target_region": list(self.target_region) if self.target_region is not None else None,
            "changed_pixel_count": self.changed_pixel_count,
            "no_input_control": self.no_input_control.as_json() if self.no_input_control is not None else None,
            "initial_baseline_frame_sha256": self.initial_baseline_frame_sha256,
            "baseline_frame_sha256": self.baseline_frame_sha256,
            "updated_frame_sha256": self.updated_frame_sha256,
            "baseline_region_sha256": self.baseline_region_sha256,
            "updated_region_sha256": self.updated_region_sha256,
        }


class RfbSession:
    """Small RFB 3.8 client: raw framebuffer requests and keyboard events only."""

    def __init__(self, connection: socket.socket, width: int, height: int):
        self.connection = connection
        self.width = width
        self.height = height
        self._framebuffer_update_request_pending = False
        self._owner: tuple[int, float] | None = None

    def bind_owner(self, pid: int, deadline: float) -> None:
        self._owner = pid, deadline
        self.check_peer()

    def check_peer(self, deadline: float | None = None) -> None:
        # Only protocol fixtures operate without the supervised child.
        if self._owner is not None:
            pid, limit = self._owner
            _require_sole_rfb_peer(self.connection, pid, limit if deadline is None else min(limit, deadline))

    @classmethod
    def connect_local(cls, port: int, timeout: float) -> "RfbSession":
        connection = socket.create_connection(("127.0.0.1", port), timeout=timeout)
        connection.settimeout(timeout)
        session = cls(connection, 0, 0)
        try:
            peer = connection.getpeername()
            if not isinstance(peer, tuple) or peer[:2] != ("127.0.0.1", port):
                raise RfbError("RFB peer is not the exact IPv4 loopback endpoint")
            session._initialize()
        except BaseException:
            connection.close()
            raise
        return session

    def _read_exact(
        self,
        size: int,
        *,
        deadline: float | None = None,
        response_byte_counter: list[int] | None = None,
    ) -> bytes:
        def timeout() -> RfbUpdateTimeout:
            return RfbUpdateTimeout(
                "RFB framebuffer update deadline expired",
                response_bytes_received=response_byte_counter[0] if response_byte_counter is not None else 0,
            )

        result = bytearray()
        while len(result) < size:
            if deadline is not None:
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise timeout()
                self.connection.settimeout(remaining)
            try:
                chunk = self.connection.recv(size - len(result))
            except socket.timeout:
                if deadline is not None:
                    raise timeout() from None
                raise RfbError("RFB read failed (TimeoutError)") from None
            except OSError as error:
                raise RfbError(f"RFB read failed ({error.__class__.__name__})") from None
            if not chunk:
                raise RfbError("RFB server disconnected")
            result.extend(chunk)
            if response_byte_counter is not None:
                response_byte_counter[0] += len(chunk)
        return bytes(result)

    def _send_framebuffer_update_request(self, payload: bytes, deadline: float) -> None:
        if self._framebuffer_update_request_pending:
            raise RfbError("previous RFB framebuffer update request remains unresolved")
        self.check_peer(deadline)
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise RfbUpdateTimeout("RFB framebuffer update deadline expired before request send")
        self.connection.settimeout(remaining)
        # Mark pending before sendall: a socket failure can follow a partial write.
        self._framebuffer_update_request_pending = True
        self.connection.sendall(payload)

    def _initialize(self) -> None:
        server_version = self._read_exact(12)
        if server_version != b"RFB 003.008\n":
            raise RfbError("expected RFB 3.8")
        self.connection.sendall(b"RFB 003.008\n")
        security_count = self._read_exact(1)[0]
        if security_count == 0 or 1 not in self._read_exact(security_count):
            raise RfbError("expected local RFB security type None")
        self.connection.sendall(b"\x01")
        if self._read_exact(4) != b"\x00\x00\x00\x00":
            raise RfbError("RFB security negotiation failed")
        self.connection.sendall(b"\x01")
        server_init = self._read_exact(24)
        self.width, self.height = struct.unpack_from(">HH", server_init)
        name_length = struct.unpack_from(">I", server_init, 20)[0]
        if not self.width or not self.height or self.width * self.height > MAX_FRAME_PIXELS or name_length > 1024 * 1024:
            raise RfbError("RFB ServerInit dimensions or name length are invalid")
        self._read_exact(name_length)
        pixel_format = struct.pack(">BBBBHHHBBBxxx", 32, 24, 0, 1, 255, 255, 255, 16, 8, 0)
        self.connection.sendall(b"\x00\x00\x00\x00" + pixel_format)
        self.connection.sendall(
            struct.pack(">BBHii", 2, 0, 2, RFB_ENCODING_RAW, RFB_ENCODING_DESKTOP_SIZE)
        )

    def _send_key_event(self, keysym: int, down: bool) -> int:
        if keysym not in KEYSYMS.values() and not 0x20 <= keysym <= 0x7E:
            raise RfbError("unsupported RFB keysym")
        self.check_peer()
        started = time.monotonic_ns()
        self.connection.sendall(struct.pack(">BBHI", 4, int(down), 0, keysym))
        return started

    def key(self, keysym: int) -> int:
        started = self._send_key_event(keysym, True)
        self._send_key_event(keysym, False)
        return started

    def measure_key_to_incremental_update(
        self,
        keysym: int,
        *,
        baseline_frame: CapturedFrame,
        target_region: tuple[int, int, int, int],
        timeout_seconds: float,
        absolute_deadline: float | None = None,
    ) -> DisplayLatencySample:
        if timeout_seconds <= 0:
            raise RfbError("incremental framebuffer update timeout must be positive")
        if self._framebuffer_update_request_pending:
            raise RfbError("previous RFB framebuffer update request remains unresolved")
        _validate_frame(baseline_frame, self.width, self.height)
        _validate_target_region(target_region, self.width, self.height)
        request = struct.pack(">BBHHHH", 3, 1, 0, 0, self.width, self.height)

        operation_started = time.monotonic()
        deadline = operation_started + timeout_seconds
        if absolute_deadline is not None:
            deadline = min(deadline, absolute_deadline)

        def send_before_deadline(payload: bytes) -> None:
            self.check_peer(deadline)
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise RfbUpdateTimeout("RFB framebuffer update deadline expired during input send")
            self.connection.settimeout(remaining)
            self.connection.sendall(payload)

        initial_baseline_sha = hashlib.sha256(baseline_frame.rgb).hexdigest()
        baseline_region_sha = _region_sha256(baseline_frame, target_region)
        input_sent_ns: int | None = None
        input_send_completed_ns: int | None = None
        waiting_for_update = False

        try:
            self.check_peer(deadline)
            press_remaining = deadline - time.monotonic()
            if press_remaining <= 0:
                raise RfbUpdateTimeout("RFB framebuffer update deadline expired before the key event")
            self.connection.settimeout(press_remaining)
            input_sent_ns = time.monotonic_ns()
            self.connection.sendall(struct.pack(">BBHI", 4, 1, 0, keysym))
            input_send_completed_ns = time.monotonic_ns()
            send_before_deadline(struct.pack(">BBHI", 4, 0, 0, keysym))
            self._send_framebuffer_update_request(request, deadline)
            waiting_for_update = True
            update = self._next_update(deadline)
        except (socket.timeout, RfbUpdateTimeout) as error:
            # The stream may still contain a late response. The caller must end
            # this RFB session instead of issuing a duplicate request or
            # attributing a late/partial response to another key.
            response_bytes = (
                error.response_bytes_received if isinstance(error, RfbUpdateTimeout) else 0
            )
            status = (
                "quiet_timeout" if response_bytes == 0 else "partial_update_timeout"
            ) if waiting_for_update else "send_timeout"
            return DisplayLatencySample(
                status, input_sent_ns, None, None, 0,
                response_bytes_received=response_bytes,
                input_send_completed_monotonic_ns=input_send_completed_ns,
                target_region=target_region,
                initial_baseline_frame_sha256=initial_baseline_sha,
                baseline_frame_sha256=initial_baseline_sha,
                baseline_region_sha256=baseline_region_sha,
                baseline_frame=baseline_frame,
            )
        update_received_ns = update.completed_monotonic_ns
        rectangle_count = len(update.rectangles)
        if update.desktop_size is not None:
            return DisplayLatencySample(
                "framebuffer_resized",
                input_sent_ns,
                update_received_ns,
                None,
                rectangle_count,
                response_bytes_received=update.response_bytes_received,
                input_send_completed_monotonic_ns=input_send_completed_ns,
                target_region=target_region,
                initial_baseline_frame_sha256=initial_baseline_sha,
                baseline_frame_sha256=initial_baseline_sha,
                baseline_region_sha256=baseline_region_sha,
                baseline_frame=baseline_frame,
            )
        if rectangle_count == 0:
            return DisplayLatencySample(
                "no_change", input_sent_ns, update_received_ns, None, 0,
                response_bytes_received=update.response_bytes_received,
                input_send_completed_monotonic_ns=input_send_completed_ns,
                target_region=target_region,
                initial_baseline_frame_sha256=initial_baseline_sha,
                baseline_frame_sha256=initial_baseline_sha,
                updated_frame_sha256=initial_baseline_sha,
                baseline_region_sha256=baseline_region_sha,
                updated_region_sha256=baseline_region_sha,
                baseline_frame=baseline_frame,
                updated_frame=baseline_frame,
            )
        updated_frame = _apply_raw_rectangles(baseline_frame, update.rectangles)
        updated_sha = hashlib.sha256(updated_frame.rgb).hexdigest()
        updated_region_sha = _region_sha256(updated_frame, target_region)
        changed_pixels = _changed_pixel_count(baseline_frame, updated_frame, target_region)
        status = "candidate" if changed_pixels else "unrelated_update"
        return DisplayLatencySample(
            status,
            input_sent_ns,
            update_received_ns,
            None,
            rectangle_count,
            response_bytes_received=update.response_bytes_received,
            input_send_completed_monotonic_ns=input_send_completed_ns,
            candidate_latency_ns=update_received_ns - input_sent_ns if changed_pixels else None,
            target_region=target_region,
            changed_pixel_count=changed_pixels,
            initial_baseline_frame_sha256=initial_baseline_sha,
            baseline_frame_sha256=initial_baseline_sha,
            updated_frame_sha256=updated_sha,
            baseline_region_sha256=baseline_region_sha,
            updated_region_sha256=updated_region_sha,
            baseline_frame=baseline_frame,
            updated_frame=updated_frame,
        )

    def tap(self, keysym: int, delay_seconds: float = 0.05) -> None:
        self.key(keysym)
        if delay_seconds:
            time.sleep(delay_seconds)

    def capture_full(self, timeout: float = 10.0, *, single_response: bool = False) -> CapturedFrame:
        if timeout <= 0:
            raise RfbError("frame deadline must be positive")
        deadline = time.monotonic() + timeout
        attempts = 0
        responses_received = 0
        response_bytes_received = 0
        rectangle_count = 0
        resize_events = 0
        last_coverage = 0
        last_pixel_count = self.width * self.height
        last_rectangle_count = 0
        if self._framebuffer_update_request_pending:
            raise RfbError("previous RFB framebuffer update request remains unresolved")
        # A scheduled control refresh must stand on its first response.
        limit = 1 if single_response else 4
        while attempts < limit and time.monotonic() < deadline:
            attempts += 1
            self._send_framebuffer_update_request(
                struct.pack(">BBHHHH", 3, 0, 0, 0, self.width, self.height), deadline
            )
            update = self._next_update(deadline)
            responses_received += 1
            response_bytes_received += update.response_bytes_received
            rectangle_count += len(update.rectangles)
            last_rectangle_count = len(update.rectangles)
            if update.desktop_size is not None:
                # RFB invalidates the prior framebuffer after DesktopSize. Any
                # raw rectangles in the same update use the old geometry and
                # cannot contribute to a complete image of the new display.
                resize_events += 1
                continue
            pixel_count = self.width * self.height
            last_pixel_count = pixel_count
            rgb = bytearray(pixel_count * 3)
            covered = bytearray(pixel_count)
            for x, y, width, height, pixels in update.rectangles:
                if x + width > self.width or y + height > self.height or width * height > pixel_count:
                    raise RfbError("framebuffer rectangle is outside the advertised display")
                expected_bytes = width * height * 4
                if len(pixels) != expected_bytes:
                    raise RfbError("raw framebuffer rectangle has an invalid byte count")
                for row in range(height):
                    dest_pixel = (y + row) * self.width + x
                    source_offset = row * width * 4
                    for column in range(width):
                        raw = int.from_bytes(pixels[source_offset + column * 4 : source_offset + column * 4 + 4], "little")
                        dest_offset = (dest_pixel + column) * 3
                        rgb[dest_offset] = (raw >> 16) & 0xFF
                        rgb[dest_offset + 1] = (raw >> 8) & 0xFF
                        rgb[dest_offset + 2] = raw & 0xFF
                        covered[dest_pixel + column] = 1
            last_coverage = sum(covered)
            if all(covered):
                return CapturedFrame(
                    self.width,
                    self.height,
                    bytes(rgb),
                    update.completed_monotonic_ns,
                    response_bytes_received,
                    rectangle_count,
                    attempts,
                )
        reason = "after the response limit" if attempts == limit else "before its deadline"
        raise IncompleteFullFrame(
            "full framebuffer update was incomplete "
            f"{reason}; responses={responses_received} display={self.width}x{self.height} "
            f"last_rectangles={last_rectangle_count} covered_pixels={last_coverage}/{last_pixel_count} "
            f"resize_events={resize_events} response_bytes={response_bytes_received}",
            response_bytes_received,
        )

    def capture_no_input_control(
        self,
        baseline_frame: CapturedFrame,
        target_region: tuple[int, int, int, int],
        *,
        overall_deadline: float | None = None,
    ) -> NoInputControlObservation:
        if self._framebuffer_update_request_pending:
            raise RfbError("previous RFB framebuffer update request remains unresolved")
        _validate_frame(baseline_frame, self.width, self.height)
        _validate_target_region(target_region, self.width, self.height)
        baseline_completed_ns = baseline_frame.completed_monotonic_ns or time.monotonic_ns()
        started_ns = baseline_completed_ns
        requested_window_ns = int(
            L11_7_NO_INPUT_CONTROL_SAMPLE_INTERVAL_SECONDS
            * L11_7_NO_INPUT_CONTROL_SAMPLE_COUNT
            * 1_000_000_000
        )
        sample_interval_ns = int(L11_7_NO_INPUT_CONTROL_SAMPLE_INTERVAL_SECONDS * 1_000_000_000)
        control_deadline = time.monotonic() + L11_7_NO_INPUT_CONTROL_MAX_SECONDS
        if overall_deadline is not None:
            control_deadline = min(control_deadline, overall_deadline)

        frames: list[CapturedFrame] = []
        frame_sha256s = [hashlib.sha256(baseline_frame.rgb).hexdigest()]
        region_sha256s = [_region_sha256(baseline_frame, target_region)]
        sample_completed_ns = [baseline_completed_ns]
        changed_pixel_counts: list[int] = []
        target_changed_pixel_counts: list[int] = []
        response_bytes_received = baseline_frame.response_bytes_received
        previous_frame = baseline_frame
        previous_completed_ns = baseline_completed_ns

        def result(status: str, *, failed_response_bytes: int = 0) -> NoInputControlObservation:
            completed_ns = time.monotonic_ns()
            # The last comparison can finish after the final frame arrived.
            if status == "quiet" and completed_ns >= control_deadline * 1_000_000_000:
                status = "control_window_timeout"
            return NoInputControlObservation(
                status=status,
                started_monotonic_ns=started_ns,
                completed_monotonic_ns=completed_ns,
                actual_window_ns=max(0, completed_ns - started_ns),
                requested_window_ns=requested_window_ns,
                sample_interval_ns=sample_interval_ns,
                frame_sha256s=tuple(frame_sha256s),
                region_sha256s=tuple(region_sha256s),
                sample_completed_monotonic_ns=tuple(sample_completed_ns),
                changed_pixel_counts=tuple(changed_pixel_counts),
                target_changed_pixel_counts=tuple(target_changed_pixel_counts),
                response_bytes_received=response_bytes_received + failed_response_bytes,
                frames=tuple(frames),
            )

        for sample_index in range(1, L11_7_NO_INPUT_CONTROL_SAMPLE_COUNT + 1):
            scheduled_at = previous_completed_ns + sample_interval_ns
            while True:
                now_ns = time.monotonic_ns()
                control_remaining = control_deadline - time.monotonic()
                if control_remaining <= 0:
                    return result("control_window_timeout")
                wait_seconds = (scheduled_at - now_ns) / 1_000_000_000
                if wait_seconds <= 0:
                    break
                time.sleep(min(wait_seconds, control_remaining))

            remaining = control_deadline - time.monotonic()
            if remaining <= 0:
                return result("control_window_timeout")
            try:
                frame = self.capture_full(
                    timeout=min(L11_7_NO_INPUT_CONTROL_CAPTURE_TIMEOUT_SECONDS, remaining),
                    single_response=True,
                )
            except RfbUpdateTimeout as error:
                status = "partial_full_update" if error.response_bytes_received else "full_update_timeout"
                return result(status, failed_response_bytes=error.response_bytes_received)
            except socket.timeout:
                return result("full_update_send_timeout")
            except IncompleteFullFrame as error:
                return result("incomplete_full_frame", failed_response_bytes=error.response_bytes_received)

            frames.append(frame)
            frame_sha256s.append(hashlib.sha256(frame.rgb).hexdigest())
            region_sha256s.append(_region_sha256(frame, target_region))
            sample_completed_ns.append(frame.completed_monotonic_ns or time.monotonic_ns())
            previous_completed_ns = sample_completed_ns[-1]
            response_bytes_received += frame.response_bytes_received
            full_region = (0, 0, self.width, self.height)
            changed = _changed_pixel_count(previous_frame, frame, full_region)
            target_changed = _changed_pixel_count(previous_frame, frame, target_region)
            changed_pixel_counts.append(changed)
            target_changed_pixel_counts.append(target_changed)
            if changed:
                return result("pre_input_activity")
            previous_frame = frame

        return result("quiet")

    def _next_update(self, deadline: float) -> ReceivedFramebufferUpdate:
        if not self._framebuffer_update_request_pending:
            raise RfbError("RFB framebuffer update requested without a pending request")
        response_byte_counter = [0]

        def read_untracked(size: int) -> bytes:
            return self._read_exact(size, deadline=deadline)

        def read_update_exact(size: int) -> bytes:
            return self._read_exact(
                size,
                deadline=deadline,
                response_byte_counter=response_byte_counter,
            )

        while True:
            if time.monotonic() >= deadline:
                raise RfbUpdateTimeout(
                    "RFB framebuffer update deadline expired",
                    response_bytes_received=response_byte_counter[0],
                )
            message_type = read_untracked(1)[0]
            if message_type == 0:
                # Count only bytes from the requested FramebufferUpdate. A
                # Bell or other asynchronous server message must not turn a
                # still-silent update into a partial update timeout.
                response_byte_counter[0] = 1
                _padding = read_update_exact(1)
                rectangle_count = struct.unpack(">H", read_update_exact(2))[0]
                if rectangle_count > 4096:
                    raise RfbError("RFB update contains too many rectangles")
                rectangles: list[tuple[int, int, int, int, bytes]] = []
                desktop_size: tuple[int, int] | None = None
                for rectangle_index in range(rectangle_count):
                    header = read_update_exact(12)
                    x, y, width, height, encoding = struct.unpack(">HHHHi", header)
                    if encoding == RFB_ENCODING_LAST_RECT:
                        continue
                    if encoding == RFB_ENCODING_DESKTOP_SIZE:
                        if rectangle_index != rectangle_count - 1:
                            raise RfbError("RFB DesktopSize pseudo-rectangle was not last in its update")
                        if not width or not height or width * height > MAX_FRAME_PIXELS:
                            raise RfbError("RFB DesktopSize dimensions are invalid")
                        desktop_size = (width, height)
                        continue
                    if encoding != RFB_ENCODING_RAW:
                        raise RfbError("RFB server sent an encoding other than requested raw pixels")
                    if not width or not height or width * height > self.width * self.height:
                        raise RfbError("RFB rectangle dimensions are invalid")
                    if x + width > self.width or y + height > self.height:
                        raise RfbError("RFB rectangle is outside the advertised display")
                    rectangles.append((x, y, width, height, read_update_exact(width * height * 4)))
                self._framebuffer_update_request_pending = False
                if desktop_size is not None:
                    self.width, self.height = desktop_size
                return ReceivedFramebufferUpdate(
                    tuple(rectangles),
                    time.monotonic_ns(),
                    response_byte_counter[0],
                    desktop_size,
                )
            if message_type == 1:  # SetColorMapEntries; true-colour mode does not use it.
                read_untracked(1)
                _first, count = struct.unpack(">HH", read_untracked(4))
                read_untracked(count * 6)
                continue
            if message_type == 2:  # Bell.
                continue
            if message_type == 3:  # ServerCutText; discard without exposing clipboard content.
                read_untracked(3)
                length = struct.unpack(">I", read_untracked(4))[0]
                if length > 1024 * 1024:
                    raise RfbError("RFB server clipboard payload exceeds the discard limit")
                read_untracked(length)
                continue
            raise RfbError("RFB server sent an unsupported message type")

    def close(self) -> None:
        try:
            self.connection.close()
        except OSError:
            pass


def png_bytes(frame: CapturedFrame) -> bytes:
    if frame.width <= 0 or frame.height <= 0 or len(frame.rgb) != frame.width * frame.height * 3:
        raise RunnerError("captured framebuffer has an invalid shape")
    raw = bytearray()
    stride = frame.width * 3
    for row in range(frame.height):
        raw.append(0)
        raw.extend(frame.rgb[row * stride : (row + 1) * stride])

    def chunk(kind: bytes, data: bytes) -> bytes:
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body) & 0xFFFFFFFF)

    header = struct.pack(">IIBBBBB", frame.width, frame.height, 8, 2, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(bytes(raw), 9)) + chunk(b"IEND", b"")


def _capture_evidence_record(
    captures_dir: Path,
    label: str,
    frame: CapturedFrame,
    *,
    index: int,
    host_monotonic_seconds: float,
    state_only: bool = False,
) -> dict[str, Any]:
    """Persist only an observed-state record for stages that can show account data."""
    if frame.width <= 0 or frame.height <= 0 or len(frame.rgb) != frame.width * frame.height * 3:
        raise RunnerError("captured framebuffer has an invalid shape")
    if state_only or label in SENSITIVE_CAPTURE_LABELS:
        return {
            "label": label,
            "image_saved": False,
            "complete_full_frame": True,
            "screen_confirmation": "initial_frame" if label == "boot_screen" else "operator_confirmed_empty_form",
            "width": frame.width,
            "height": frame.height,
            "host_monotonic_seconds": host_monotonic_seconds,
        }

    png = png_bytes(frame)
    capture_path = captures_dir / f"{index:02d}-{label}.png"
    image_sha, image_bytes = _write_new(capture_path, png, 0o600)
    return {
        "label": label,
        "image_saved": True,
        "complete_full_frame": True,
        "path": capture_path.as_posix(),
        "sha256": image_sha,
        "bytes": image_bytes,
        "width": frame.width,
        "height": frame.height,
        "host_monotonic_seconds": host_monotonic_seconds,
    }


def _validate_frame(frame: CapturedFrame, width: int, height: int) -> None:
    if frame.width != width or frame.height != height or len(frame.rgb) != width * height * 3:
        raise RfbError("framebuffer baseline does not match the advertised display")


def _validate_target_region(region: tuple[int, int, int, int], width: int, height: int) -> None:
    if (
        not isinstance(region, tuple)
        or len(region) != 4
        or any(not isinstance(value, int) or isinstance(value, bool) for value in region)
    ):
        raise RfbError("measurement target region must be integer x,y,width,height")
    x, y, region_width, region_height = region
    if x < 0 or y < 0 or region_width <= 0 or region_height <= 0 or x + region_width > width or y + region_height > height:
        raise RfbError("measurement target region is outside the advertised display")


def _validate_expected_change_tag(value: str) -> str:
    tag = value.lower()
    if re.fullmatch(r"[a-z0-9][a-z0-9_-]{0,63}", tag) is None:
        raise RunnerError("expected visible change must be a short lowercase tag, not free text")
    return tag


def _region_bytes(frame: CapturedFrame, region: tuple[int, int, int, int]) -> bytes:
    x, y, width, height = region
    stride = frame.width * 3
    row_bytes = width * 3
    return b"".join(frame.rgb[(y + row) * stride + x * 3 : (y + row) * stride + x * 3 + row_bytes] for row in range(height))


def _region_sha256(frame: CapturedFrame, region: tuple[int, int, int, int]) -> str:
    return hashlib.sha256(_region_bytes(frame, region)).hexdigest()


def _changed_pixel_count(before: CapturedFrame, after: CapturedFrame, region: tuple[int, int, int, int]) -> int:
    if before.width != after.width or before.height != after.height:
        raise RfbError("framebuffer update changed the display dimensions")
    x, y, width, height = region
    return sum(
        before.rgb[offset : offset + 3] != after.rgb[offset : offset + 3]
        for offset in (
            (y + row) * before.width * 3 + (x + column) * 3
            for row in range(height)
            for column in range(width)
        )
    )


def _apply_raw_rectangles(
    baseline: CapturedFrame,
    rectangles: tuple[tuple[int, int, int, int, bytes], ...],
) -> CapturedFrame:
    rgb = bytearray(baseline.rgb)
    for x, y, width, height, pixels in rectangles:
        if x + width > baseline.width or y + height > baseline.height or len(pixels) != width * height * 4:
            raise RfbError("raw framebuffer rectangle does not fit the measured baseline")
        for row in range(height):
            dest_pixel = (y + row) * baseline.width + x
            source_offset = row * width * 4
            for column in range(width):
                raw = int.from_bytes(pixels[source_offset + column * 4 : source_offset + column * 4 + 4], "little")
                dest_offset = (dest_pixel + column) * 3
                rgb[dest_offset] = (raw >> 16) & 0xFF
                rgb[dest_offset + 1] = (raw >> 8) & 0xFF
                rgb[dest_offset + 2] = raw & 0xFF
    return CapturedFrame(baseline.width, baseline.height, bytes(rgb))


class EvidenceTracker:
    def __init__(self) -> None:
        self.submitted_context: str | None = None
        self.pending_fields: set[str] = set()
        self.captures: list[str] = []
        self.registration_seen = False
        self.keyboard_input_seen = False
        self.measurement_screen_confirmed = False
        self.desktop_capture_current = False
        self.desktop_capture_sha256: str | None = None
        self.application_test_text_capture_ready = False
        self.auth_context_generation = 0
        self.login_capture_generation: int | None = None
        self.desktop_capture_generation: int | None = None
        self.relogin_capture_generation: int | None = None
        self.relogin_desktop_capture_generation: int | None = None
        self.flow_mode: str | None = None

    def key_sent(self) -> None:
        self.keyboard_input_seen = True
        self.application_test_text_capture_ready = False
        self.invalidate_measurement_screen()

    def invalidate_measurement_screen(self) -> None:
        self.measurement_screen_confirmed = False
        self.desktop_capture_current = False
        self.desktop_capture_sha256 = None

    def text_entered(self, field: str) -> None:
        if field not in ("username", "password", "confirm"):
            raise RunnerError("credential text field is unsupported")
        self.application_test_text_capture_ready = False
        self.submitted_context = None
        self.pending_fields.add(field)
        self.measurement_screen_confirmed = False
        self.desktop_capture_current = False
        self.desktop_capture_sha256 = None

    def submit(self, context: str) -> None:
        if context not in ("registration", "login", "unlock", "relogin"):
            raise RunnerError("submit context must be registration, login, unlock, or relogin")
        if "boot_screen" not in self.captures:
            raise RunnerError("capture the initial boot screen before entering credentials")
        if context in ("registration", "login") and not {"username", "password"}.issubset(self.pending_fields):
            raise RunnerError("username and password must be entered before submission")
        if context == "unlock" and (
            self.pending_fields != {"password"}
            or "registration" not in self.captures
            or "unlock" not in self.captures
            or "login" in self.captures
        ):
            raise RunnerError("password-only Unlock requires the captured empty Unlock screen and only a password field")
        if context == "relogin" and (
            self.flow_mode != "run12"
            or self.pending_fields != {"password"}
            or "logout" not in self.captures
            or "relogin_unlock" not in self.captures
            or "relogin" in self.captures
        ):
            raise RunnerError("password-only relogin requires the run12 logout and captured empty Unlock screen")
        self.application_test_text_capture_ready = False
        self.auth_context_generation += 1
        self.login_capture_generation = None
        self.desktop_capture_generation = None
        self.relogin_capture_generation = None
        self.relogin_desktop_capture_generation = None
        self.pending_fields.clear()
        self.submitted_context = context
        self.measurement_screen_confirmed = False
        self.desktop_capture_current = False
        self.desktop_capture_sha256 = None

    def begin_run12(self) -> None:
        if (
            self.flow_mode is not None
            or self.submitted_context != "unlock"
            or not {"boot_screen", "registration", "unlock", "login", "desktop"}.issubset(self.captures)
            or self.pending_fields
            or self.login_capture_generation != self.auth_context_generation
            or self.desktop_capture_generation != self.auth_context_generation
        ):
            raise RunnerError("run12 requires the current password-only Unlock login and Desktop captures")
        self.flow_mode = "run12"
        self.application_test_text_capture_ready = False

    def can_capture(self, label: str) -> bool:
        if label == "boot_screen":
            return (
                not self.captures
                and not self.keyboard_input_seen
                and not self.pending_fields
                and self.submitted_context is None
            )
        if self.pending_fields:
            return False
        if label == "unlock":
            return (
                self.submitted_context == "registration"
                and "registration" in self.captures
                and "login" not in self.captures
                and "unlock" not in self.captures
            )
        if label == "relogin_unlock":
            return (
                self.flow_mode == "run12"
                and self.submitted_context is None
                and "logout" in self.captures
                and "relogin_unlock" not in self.captures
                and "relogin" not in self.captures
            )
        if label == "relogin":
            return self.flow_mode == "run12" and self.submitted_context == "relogin"
        if label == "desktop_relogin":
            return (
                self.flow_mode == "run12"
                and self.submitted_context == "relogin"
                and self.relogin_capture_generation == self.auth_context_generation
            )
        if label in RUN12_READBACK_ORDER:
            if (
                self.flow_mode != "run12"
                or self.submitted_context != "relogin"
                or self.relogin_desktop_capture_generation != self.auth_context_generation
                or not {"calendar", "notes"}.issubset(self.captures)
            ):
                return False
            prior = RUN12_READBACK_ORDER[: RUN12_READBACK_ORDER.index(label)]
            return all(item in self.captures for item in prior)
        if self.flow_mode == "run12" and label in RUN12_POST_READBACK_APP_ORDER:
            if (
                self.submitted_context != "relogin"
                or self.relogin_desktop_capture_generation != self.auth_context_generation
                or not set(RUN12_READBACK_ORDER).issubset(self.captures)
            ):
                return False
            prior = RUN12_POST_READBACK_APP_ORDER[: RUN12_POST_READBACK_APP_ORDER.index(label)]
            return all(item in self.captures for item in prior)
        if label == "logout_after_apps":
            return (
                self.flow_mode == "run12"
                and self.submitted_context == "relogin"
                and self.relogin_desktop_capture_generation == self.auth_context_generation
                and all(item in self.captures for item in RUN12_POST_READBACK_APP_ORDER)
                and label not in self.captures
            )
        if self.submitted_context is None:
            return False
        if label == "registration":
            return self.submitted_context == "registration" and not self.registration_seen
        if label == "login":
            return self.submitted_context in ("login", "unlock")
        if label == "desktop":
            return "login" in self.captures and self.submitted_context in ("login", "unlock")
        if self.flow_mode == "run12":
            if label in RUN12_INITIAL_APP_ORDER:
                if (
                    self.submitted_context != "unlock"
                    or "desktop" not in self.captures
                    or self.desktop_capture_generation != self.auth_context_generation
                ):
                    return False
                prior = RUN12_INITIAL_APP_ORDER[: RUN12_INITIAL_APP_ORDER.index(label)]
                return all(item in self.captures for item in prior)
            if label == "logout":
                return (
                    self.submitted_context == "unlock"
                    and all(item in self.captures for item in RUN12_INITIAL_APP_ORDER)
                    and "logout" not in self.captures
                )
            return False
        if label in APP_ORDER:
            prior = APP_ORDER[: APP_ORDER.index(label)]
            return "desktop" in self.captures and all(item in self.captures for item in prior)
        if label == "logout":
            return all(item in self.captures for item in CAPTURE_ORDER[:-1])
        return False

    def record_capture(self, label: str, *, image_sha256: str | None = None) -> None:
        capture_labels = (
            "registration",
            "unlock",
            "relogin_unlock",
            "relogin",
            "desktop_relogin",
            *RUN12_READBACK_ORDER,
            *RUN12_POST_READBACK_APP_ORDER,
            "logout_after_apps",
            *CAPTURE_ORDER,
        )
        if label not in capture_labels or not self.can_capture(label):
            raise RunnerError(f"capture {label!r} is not allowed at the current UI stage")
        self.application_test_text_capture_ready = False
        if label == "registration":
            self.registration_seen = True
        self.captures.append(label)
        if label == "login" and self.submitted_context in ("login", "unlock"):
            self.login_capture_generation = self.auth_context_generation
        if label == "relogin":
            self.relogin_capture_generation = self.auth_context_generation
        if label == "desktop_relogin":
            self.relogin_desktop_capture_generation = (
                self.auth_context_generation
                if self.relogin_capture_generation == self.auth_context_generation
                else None
            )
        if label == "desktop":
            self.desktop_capture_generation = (
                self.auth_context_generation
                if self.submitted_context in ("login", "unlock")
                and self.login_capture_generation == self.auth_context_generation
                else None
            )
        if label in APP_ORDER and self.flow_mode is None:
            self.application_test_text_capture_ready = (
                self.submitted_context in ("login", "unlock")
                and not self.pending_fields
                and self.login_capture_generation == self.auth_context_generation
                and self.desktop_capture_generation == self.auth_context_generation
            )
        if label in RUN12_INITIAL_APP_ORDER and self.flow_mode == "run12":
            self.application_test_text_capture_ready = (
                self.submitted_context == "unlock"
                and not self.pending_fields
                and self.login_capture_generation == self.auth_context_generation
                and self.desktop_capture_generation == self.auth_context_generation
            )
        if label == "desktop":
            self.measurement_screen_confirmed = False
            self.desktop_capture_current = True
            self.desktop_capture_sha256 = image_sha256
        else:
            self.invalidate_measurement_screen()
        if label == "logout" and self.flow_mode == "run12":
            self.submitted_context = None
            self.invalidate_measurement_screen()
        if label == "logout_after_apps" and self.flow_mode == "run12":
            self.submitted_context = "logout_after_apps"
            self.invalidate_measurement_screen()

    def can_send_application_test_text(self) -> bool:
        return (
            self.application_test_text_capture_ready
            and self.submitted_context in ("login", "unlock")
            and not (self.flow_mode == "run12" and "logout" in self.captures)
            and not self.pending_fields
            and self.login_capture_generation == self.auth_context_generation
            and self.desktop_capture_generation == self.auth_context_generation
        )

    def confirm_measurement_screen(self, image_sha256: str) -> None:
        if (
            self.pending_fields
            or self.submitted_context != "login"
            or "login" not in self.captures
            or "desktop" not in self.captures
            or not self.desktop_capture_current
            or not isinstance(image_sha256, str)
            or re.fullmatch(r"[0-9a-f]{64}", image_sha256) is None
            or image_sha256 != self.desktop_capture_sha256
        ):
            raise RunnerError("measurement screen confirmation must match the latest authenticated Desktop image SHA-256")
        self.measurement_screen_confirmed = True

    def can_measure(self) -> bool:
        return (
            self.measurement_screen_confirmed
            and self.desktop_capture_current
            and self.submitted_context == "login"
            and not self.pending_fields
            and "login" in self.captures
            and "desktop" in self.captures
        )

    def complete(self) -> None:
        if self.flow_mode == "run12":
            progress = 0
            for label in self.captures:
                if progress < len(RUN12_REQUIRED_CAPTURE_ORDER) and label == RUN12_REQUIRED_CAPTURE_ORDER[progress]:
                    progress += 1
            missing = list(RUN12_REQUIRED_CAPTURE_ORDER[progress:])
            if missing or self.pending_fields or self.submitted_context != "logout_after_apps":
                if not missing:
                    missing = ["final Sign out after Files and Settings"]
                raise RunnerError("run12 complete is unavailable until required captures exist: " + ",".join(missing))
            return
        missing = [label for label in CAPTURE_ORDER if label not in self.captures]
        if missing:
            raise RunnerError("complete is unavailable until required captures exist: " + ",".join(missing))


# Bind only the English Desktop and the Unlock heading, never account pixels.
LOGIN_DESKTOP_PNG = frozenset({"UNBOUND"})
UNLOCK_HEADING_PNG = "UNBOUND"


class LoginTracker(EvidenceTracker):
    """Single Unlock and Sign out, selected only by a pinned L11-7 input."""

    def __init__(self, phase: str):
        super().__init__()
        self.phase = phase
        self.flow_mode = "l11_7_login"
        self.sent_ns = self.serial_ns = self.received_ns = None
        self.confirmed_sha = None
        self.signout_keys = []
        self.empty_unlock = None

    def check_frame(self, label: str, frame: CapturedFrame) -> None:
        if label == "boot_screen":
            return
        _validate_frame(frame, RFB_WIDTH, RFB_HEIGHT)
        if label == "desktop":
            if hashlib.sha256(png_bytes(frame)).hexdigest() not in LOGIN_DESKTOP_PNG:
                raise RunnerError("first post-commit frame is not a known Desktop; image discarded")
            return
        if not _matches_unlock_heading(frame):
            raise RunnerError("expected the empty Unlock screen; image discarded")
        if label == "unlock":
            self.empty_unlock = hashlib.sha256(frame.rgb).digest()
        if label == "logout":
            if self.empty_unlock != hashlib.sha256(frame.rgb).digest():
                raise RunnerError("Sign out did not return to the same empty Unlock screen")
            self.empty_unlock = None

    def check_field(self, field: str) -> None:
        registering = self.phase == "prepare" and self.captures == ["boot_screen"] and self.submitted_context is None
        unlocking = self.captures[-1:] == ["unlock"] and self.submitted_context != "unlock"
        if field in self.pending_fields or not (registering or (unlocking and field == "password")):
            raise RunnerError("credential field not allowed in this login phase")

    def text_entered(self, field: str) -> None:
        self.check_field(field)
        super().text_entered(field)

    def submit(self, context: str) -> None:
        if context == "registration" and self.phase == "prepare" and self.captures == ["boot_screen"]:
            return super().submit(context)
        if context != "unlock" or self.captures[-1:] != ["unlock"] or self.pending_fields != {"password"}:
            raise RunnerError("expected one password-only submission after empty Unlock")
        if self.phase == "prepare":
            return super().submit(context)
        self.pending_fields.clear()
        self.auth_context_generation += 1
        self.submitted_context = "unlock"

    def can_capture(self, label: str) -> bool:
        if self.pending_fields:
            return False
        if label == "boot_screen":
            return super().can_capture(label)
        if label == "registration":
            return self.phase == "prepare" and super().can_capture(label)
        if label == "unlock":
            return super().can_capture(label) if self.phase == "prepare" else self.captures == ["boot_screen"]
        if label == "desktop":
            return self.submitted_context == "unlock" and self.captures[-1:] == ["unlock"]
        if label == "logout":
            return (self.captures[-1:] == ["desktop"] and self.signout_keys == ["up", "enter"]
                    and self.desktop_capture_generation == self.auth_context_generation)
        return False

    def record_capture(self, label: str, *, image_sha256: str | None = None) -> None:
        super().record_capture(label, image_sha256=image_sha256)
        if label == "desktop":
            # The first full frame after the two serial commits is the sole
            # candidate. Do not fetch a second image to label the same login.
            self.desktop_capture_generation = self.auth_context_generation
        if label == "logout":
            self.submitted_context = None

    def confirm_measurement_screen(self, image_sha256: str) -> None:
        if (self.submitted_context != "unlock" or self.pending_fields or not self.desktop_capture_current
                or self.desktop_capture_generation != self.auth_context_generation
                or not re.fullmatch(r"[0-9a-f]{64}", image_sha256)
                or image_sha256 != self.desktop_capture_sha256):
            raise RunnerError("confirm the first Desktop PNG of the current Unlock")
        self.confirmed_sha = image_sha256

    def check_key(self, key: str) -> None:
        if self.submitted_context == "unlock":
            expected = ["up", "enter"][len(self.signout_keys):]
            if not self.confirmed_sha or not expected or key != expected[0]:
                raise RunnerError("confirm Desktop then select Sign out with Up and Enter")
        elif (self.captures[-1:] == ["logout"] or self.submitted_context == "registration"
              or (key == "enter" and (self.pending_fields or "unlock" in self.captures))):
            raise RunnerError("unexpected key during login observation")

    def navigation_sent(self, key: str) -> None:
        if self.confirmed_sha:
            self.signout_keys.append(key)
        super().key_sent()

    def complete(self) -> None:
        if self.captures[-1:] != ["logout"] or self.pending_fields:
            raise RunnerError("confirm empty Unlock after Sign out before completion")

    def observation(self) -> dict[str, Any]:
        elapsed = None
        if self.confirmed_sha and self.phase != "prepare" and self.received_ns is not None and self.sent_ns is not None:
            elapsed = self.received_ns - self.sent_ns
        return dict(clock="host_monotonic_ns", enter_send_ns=self.sent_ns,
                    serial_commits_observed_ns=self.serial_ns, desktop_received_ns=self.received_ns,
                    confirmed_desktop_sha256=self.confirmed_sha, elapsed_ns=elapsed,
                    usability_verified=False)


# Bind English 640x480 empty-account references for the reviewed candidate.
# Focus variants use the same shell pixels with only the two tile borders
# changed. Order is the shell's keyboard order, not the visual tile layout.
SHELL_RGB = {
    "notes": "UNBOUND",
    "calendar": "UNBOUND",
    "files": "UNBOUND",
    "settings": "UNBOUND",
    "logout": "UNBOUND",
}
APP_RGB = {
    "notes": "UNBOUND",
    "calendar": "UNBOUND",
    "files": "UNBOUND",
    "settings": "UNBOUND",
}
FOCUS_REGION = (168, 164, 96, 70)
FOCUS_CHANGE = "notes_to_calendar"
FOCUS_PROFILE = transition_profile_sha256("down", KEYSYMS["down"], FOCUS_REGION, FOCUS_CHANGE)
RESPONSIVENESS = {
    "schema": "nagi-l11-7-responsiveness/v1",
    "clock": "host_monotonic_ns",
    "power_on": "owned QEMU Popen to first full English Unlock, heading only; no account pixels saved",
    "focus": FOCUS_PROFILE,
    "launch": "Enter to first matching full app frame; verify Escape returns to same focused tile",
    "apps": list(APP_RGB),
    "phase_source": "pinned registered Data pair and generation",
}


def _screen_hash(frame: CapturedFrame, target: str) -> str:
    _validate_frame(frame, RFB_WIDTH, RFB_HEIGHT)
    if target != "calendar":
        return hashlib.sha256(frame.rgb).hexdigest()
    # Only the YYYY-MM-DD field varies. Require visible date ink and retain
    # the unmodified image for inspection, including the date.
    pixels = bytearray(frame.rgb)
    date = _region_bytes(frame, (228, 146, 73, 14))
    if date == date[:3] * (73 * 14):
        return ""
    for y in range(146, 160):
        begin = (y * RFB_WIDTH + 228) * 3
        pixels[begin:begin + 73*3] = bytes(73*3)
    return hashlib.sha256(pixels).hexdigest()


class ResponsivenessTracker(LoginTracker):
    """Only for a new pinned timing run on a registered, empty test profile."""

    def __init__(self, phase: str):
        if phase not in ("cold_boot", "same_data_reboot"):
            raise RunnerError("timing requires registered Data")
        super().__init__(phase)
        self.unlock_ns = None
        self.unlock_confirmed = False
        self.focus_started = False
        self.focus_verified = False
        self.apps = {}

    def check_field(self, field: str) -> None:
        if not self.unlock_confirmed:
            raise RunnerError("confirm the initial empty Unlock before input")
        super().check_field(field)

    def check_key(self, key: str) -> None:
        if len(self.apps) != len(APP_RGB) or not all(a.get("confirmed") for a in self.apps.values()):
            raise RunnerError("only the fixed timing sequence may send keys")
        if (self.signout_keys, key) not in [([], "down"), (["down"], "enter")]:
            raise RunnerError("select Sign out from Settings with Down then Enter")

    def can_capture(self, label: str) -> bool:
        if label == "logout":
            return (not self.pending_fields and self.signout_keys == ["down", "enter"]
                    and self.submitted_context == "unlock" and self.captures[-1:] == ["desktop"])
        return super().can_capture(label)

    def can_measure(self) -> bool:
        return bool(self.confirmed_sha and self.desktop_capture_current and not self.pending_fields
                    and self.desktop_capture_generation == self.auth_context_generation
                    and self.submitted_context == "unlock" and not self.focus_started)

    def timings(self, child: dict[str, Any], pid: int | None, retired: bool) -> dict[str, Any]:
        start = child.get("qemu_spawn_monotonic_ns")
        valid = (retired and self.unlock_confirmed and type(pid) is int and pid > 0
                 and type(child.get("qemu_spawn_pid")) is int and child["qemu_spawn_pid"] == pid
                 and type(start) is int
                 and type(self.unlock_ns) is int and type(self.sent_ns) is int
                 and 0 < start <= self.unlock_ns <= self.sent_ns)
        return {
            "clock": "host_monotonic_ns",
            "qemu_spawn_ns": start, "unlock_received_ns": self.unlock_ns,
            "unlock_heading_png_sha256": UNLOCK_HEADING_PNG if self.unlock_ns else None,
            "power_to_unlock_ns": self.unlock_ns - start if valid else None,
            "applications": {
                name: {**item, "latency_ns": item["received_ns"] - item["enter_ns"]
                       if valid and item.get("confirmed") else None}
                for name in APP_RGB for item in [self.apps.get(name, {})]
            },
        }


def _first_matching_frame(rfb, child, deadline, matches, *, boot=False):
    # No key repeats. Every request must finish before another can be sent.
    limit = min(deadline, time.monotonic() + (60 if boot else 10))
    while child.poll() is None:
        remaining = limit - time.monotonic()
        if remaining <= 0:
            break
        frame = rfb.capture_full(timeout=remaining)
        end = frame.completed_monotonic_ns
        if type(end) is not int or end <= 0 or end > limit * 1e9:
            raise RunnerError("invalid full-frame completion timestamp")
        if (frame.width, frame.height) != (RFB_WIDTH, RFB_HEIGHT) and boot:
            continue
        _validate_frame(frame, RFB_WIDTH, RFB_HEIGHT)
        if matches(frame):
            return frame
    raise RunnerError("target screen missing before child exit or deadline")


def _observe_unlock(tracker, rfb, child, deadline, directory, captures):
    if tracker.captures or tracker.pending_fields or tracker.keyboard_input_seen:
        raise RunnerError("Unlock observation must precede all input")
    frame = _first_matching_frame(rfb, child, deadline, _matches_unlock_heading, boot=True)
    tracker.check_frame("unlock", frame)
    tracker.unlock_ns = frame.completed_monotonic_ns
    tracker.record_capture("boot_screen")
    tracker.record_capture("unlock")
    entry = _capture_evidence_record(directory / "captures", "unlock", frame, index=1,
                                     host_monotonic_seconds=tracker.unlock_ns/1e9, state_only=True)
    entry["screen_confirmation"] = "heading_match_only"
    captures.append(entry)
    _safe_write_event(directory / "events.jsonl", {"event": "frame_capture", **entry})


def _measure_app(tracker, app, directory, rfb, child, pid, deadline):
    index = len(tracker.apps)
    if (not tracker.focus_verified or tracker.pending_fields or tracker.submitted_context != "unlock"
            or tracker.desktop_capture_generation != tracker.auth_context_generation
            or tracker.signout_keys or not all(a.get("confirmed") for a in tracker.apps.values())
            or list(APP_RGB)[index:index+1] != [app]):
        raise RunnerError("application timing is out of order")

    def ready():
        if (child.poll() is not None or not owned_loopback_listener(pid, RFB_PORT)
                or time.monotonic() >= deadline):
            raise RunnerError("application observation lost the child, listener or deadline")

    def save(frame, label):
        entry = _capture_evidence_record(directory / "captures", label, frame, index=index+1,
                                         host_monotonic_seconds=frame.completed_monotonic_ns/1e9)
        _safe_write_event(directory / "events.jsonl", {"event": "timing_frame", **entry})
        return entry["sha256"]

    def focused(frame):
        return _screen_hash(frame, "desktop") == SHELL_RGB[app]

    # The measured Down selected Calendar. Return to Notes, then move one
    # step per application. Always inspect the actual focus before Enter.
    ready()
    rfb.key(KEYSYMS["up" if index == 0 else "down"])
    focus = _first_matching_frame(rfb, child, deadline, focused)
    item = {"focus_png": save(focus, app + "-focus"), "confirmed": False}
    tracker.apps[app] = item
    ready()
    item["enter_ns"] = rfb.key(KEYSYMS["enter"])
    item["enter_sent_ns"] = time.monotonic_ns()
    screen = _first_matching_frame(rfb, child, deadline,
                                   lambda f: _screen_hash(f, app) == APP_RGB[app])
    item["received_ns"] = screen.completed_monotonic_ns
    item["screen_png"] = save(screen, app + "-open")
    ready()
    item["escape_ns"] = rfb.key(KEYSYMS["escape"])
    back = _first_matching_frame(rfb, child, deadline, focused)
    item["return_ns"] = back.completed_monotonic_ns
    if not (focus.completed_monotonic_ns <= item["enter_ns"] <= item["enter_sent_ns"]
            <= item["received_ns"] <= item["escape_ns"] <= item["return_ns"]):
        raise RunnerError("inconsistent application response timestamps")
    item["return_png"] = save(back, app + "-return")
    _safe_write_event(directory / "events.jsonl", {"event": "app_response", "app": app, **item})
    print(f"Inspect {app} and Escape return, then confirm-app {app} {item['screen_png']} {item['return_png']}")


def _matches_unlock_heading(frame: CapturedFrame) -> bool:
    stride = frame.width * 3
    heading = CapturedFrame(frame.width, 20, frame.rgb[170*stride:190*stride])
    return hashlib.sha256(png_bytes(heading)).hexdigest() == UNLOCK_HEADING_PNG


def _unlock_desktop(tracker: LoginTracker, rfb: RfbSession, serial: Path,
                    child: subprocess.Popen, pid: int, deadline: float) -> CapturedFrame:
    login = b"nagi-init: release Login session committed"
    desktop = b"nagi-init: release Desktop initial frame committed"
    before = _read_serial(serial)
    if login in before or desktop in before or _serial_failure(before):
        raise RunnerError("unexpected session or failed serial before Unlock")
    if time.monotonic() >= deadline or child.poll() is not None:
        raise RunnerError("Unlock deadline or child exit")
    tracker.sent_ns = rfb.key(KEYSYMS["enter"])
    while time.monotonic() < deadline and child.poll() is None:
        current = _read_serial(serial)
        if not current.startswith(before) or _serial_failure(current):
            raise RunnerError("serial changed or failed during Unlock")
        markers = [line for line in current.rpartition(b"\n")[0].splitlines() if line in (login, desktop)]
        if markers:
            if markers != [login, desktop][:len(markers)]:
                raise RunnerError("unexpected login or Desktop commit order")
            if len(markers) == 2:
                tracker.serial_ns = time.monotonic_ns()
                if not owned_loopback_listener(pid, RFB_PORT):
                    raise RunnerError("RFB ownership changed before Desktop")
                frame = rfb.capture_full(timeout=min(15.0, deadline - time.monotonic()))
                end = frame.completed_monotonic_ns
                if end is None or not tracker.sent_ns <= tracker.serial_ns <= end <= deadline * 1e9:
                    raise RunnerError("invalid Desktop receive time")
                tracker.received_ns = end
                return frame
        time.sleep(0.01)
    raise RunnerError("missing Login and Desktop commits before deadline or child exit")


def parse_application_test_text_command(command_line: str) -> str:
    command, separator, payload = command_line.partition(" ")
    if command.lower() != "app-test-text" or not separator or len(payload) > 1024:
        raise RunnerError("app-test-text requires one bounded JSON string")
    try:
        value = json.loads(payload)
    except json.JSONDecodeError:
        raise RunnerError("app-test-text requires one bounded JSON string") from None
    if (
        not isinstance(value, str)
        or not 1 <= len(value) <= 256
        or any(not character.isascii() or not (character.isalnum() or character == " ") for character in value)
    ):
        raise RunnerError("app-test-text accepts 1-256 ASCII letters, digits, and spaces")
    return value


def send_application_test_text(
    rfb: RfbSession,
    tracker: EvidenceTracker,
    value: str,
    *,
    qemu_pid: int,
    deadline: float,
) -> int:
    if (
        not isinstance(value, str)
        or not 1 <= len(value) <= 256
        or any(not character.isascii() or not (character.isalnum() or character == " ") for character in value)
    ):
        raise RunnerError("app-test-text accepts 1-256 ASCII letters, digits, and spaces")
    if not tracker.can_send_application_test_text():
        raise RunnerError("app-test-text requires a fresh authenticated app screen capture")
    if time.monotonic() >= deadline:
        raise RunnerError("first-boot input deadline expired before app-test-text")
    if not owned_loopback_listener(qemu_pid, RFB_PORT):
        raise RunnerError("RFB listener ownership changed before app-test-text")
    tracker.key_sent()
    for character in value:
        if time.monotonic() >= deadline:
            raise RunnerError("first-boot input deadline expired during app-test-text")
        rfb.tap(ord(character), delay_seconds=0.05)
    return len(value)


def measure_on_authenticated_screen(
    rfb: RfbSession,
    tracker: EvidenceTracker,
    keysym: int,
    target_region: tuple[int, int, int, int],
    timeout_seconds: float,
    *,
    baseline_timeout_seconds: float = 15.0,
    overall_deadline: float | None = None,
) -> tuple[CapturedFrame, DisplayLatencySample]:
    if not tracker.can_measure():
        raise RunnerError("measurement requires the operator-confirmed authenticated Desktop")
    _validate_target_region(target_region, rfb.width, rfb.height)
    if overall_deadline is not None:
        baseline_timeout_seconds = min(baseline_timeout_seconds, overall_deadline - time.monotonic())
        if baseline_timeout_seconds <= 0:
            raise RunnerError("first-boot deadline expired before the measurement baseline")
    baseline = rfb.capture_full(timeout=baseline_timeout_seconds)
    if hashlib.sha256(png_bytes(baseline)).hexdigest() != tracker.desktop_capture_sha256:
        tracker.invalidate_measurement_screen()
        raise RunnerError("measurement baseline differs from the confirmed Desktop")
    control = rfb.capture_no_input_control(
        baseline,
        target_region,
        overall_deadline=overall_deadline,
    )
    if isinstance(tracker, ResponsivenessTracker):
        if (hashlib.sha256(baseline.rgb).hexdigest() != SHELL_RGB["notes"]
                or any(hashlib.sha256(f.rgb).hexdigest() != SHELL_RGB["notes"] for f in control.frames)):
            tracker.invalidate_measurement_screen()
            raise RunnerError("timing baseline changed; no measured key or images")
        tracker.focus_started = True
    if control.status != "quiet":
        tracker.invalidate_measurement_screen()
        status = "baseline_unstable" if control.status == "pre_input_activity" else "baseline_control_timeout"
        baseline_sha = hashlib.sha256(baseline.rgb).hexdigest()
        sample = DisplayLatencySample(
            status,
            None,
            None,
            None,
            0,
            target_region=target_region,
            no_input_control=control,
            initial_baseline_frame_sha256=baseline_sha,
            baseline_frame_sha256=baseline_sha,
            baseline_region_sha256=_region_sha256(baseline, target_region),
            baseline_frame=baseline,
        )
        return baseline, sample
    if overall_deadline is not None:
        timeout_seconds = min(timeout_seconds, overall_deadline - time.monotonic())
        if timeout_seconds <= 0:
            raise RunnerError("first-boot deadline expired before the measured key event")
    sample = rfb.measure_key_to_incremental_update(
        keysym,
        baseline_frame=baseline,
        target_region=target_region,
        timeout_seconds=timeout_seconds,
        absolute_deadline=overall_deadline,
    )
    sample = replace(sample, no_input_control=control)
    if sample.input_sent_monotonic_ns is not None:
        tracker.key_sent()
    if sample.status in ("send_timeout", "quiet_timeout", "partial_update_timeout"):
        tracker.invalidate_measurement_screen()
    return baseline, sample


def confirm_display_measurement(observations: list[dict[str, Any]], measurement_id: str, *, decision: str) -> None:
    if decision not in ("yes", "no", "unsure"):
        raise RunnerError("visual confirmation decision must be yes, no, or unsure")
    matches = [item for item in observations if item.get("measurement_id") == measurement_id]
    if len(matches) != 1:
        raise RunnerError("measurement confirmation id is unknown or ambiguous")
    observation = matches[0]
    if observation.get("status") != "awaiting_visual_confirmation":
        raise RunnerError("measurement is not awaiting visual confirmation")
    candidate_latency = observation.get("candidate_latency_ns")
    if not isinstance(candidate_latency, int) or isinstance(candidate_latency, bool) or candidate_latency < 0:
        raise RunnerError("measurement candidate has no valid monotonic latency")
    control = observation.get("no_input_control")
    profile_sha = observation.get("transition_profile_sha256")
    if (
        not isinstance(control, dict)
        or control.get("status") != "quiet"
        or not isinstance(profile_sha, str)
        or re.fullmatch(r"[0-9a-f]{64}", profile_sha) is None
    ):
        raise RunnerError("formal measurement requires quiet no-input control and a fixed transition-profile SHA-256")
    observation["visual_confirmation"] = {
        "yes": "operator_confirmed_expected_change",
        "no": "operator_rejected_expected_change",
        "unsure": "operator_uncertain",
    }[decision]
    observation["status"] = {"yes": "observed", "no": "rejected_visual_change", "unsure": "unconfirmed"}[decision]
    observation["latency_ns"] = candidate_latency if decision == "yes" else None
    observation["formal_sample_eligible"] = decision == "yes"


def finalize_unconfirmed_measurements(observations: list[dict[str, Any]]) -> list[str]:
    pending: list[str] = []
    for observation in observations:
        if observation.get("status") == "awaiting_visual_confirmation":
            observation["status"] = "unconfirmed"
            observation["visual_confirmation"] = "not_received"
            observation["latency_ns"] = None
            pending.append(str(observation.get("measurement_id", "")))
    return pending


def summarize_display_measurements(observations: list[dict[str, Any]]) -> dict[str, Any]:
    statuses = (
        "observed",
        "baseline_control_timeout",
        "baseline_unstable",
        "unrelated_update",
        "no_change",
        "framebuffer_resized",
        "timeout",
        "quiet_timeout",
        "partial_update_timeout",
        "send_timeout",
        "unconfirmed",
        "run_incomplete",
        "rejected_visual_change",
        "awaiting_visual_confirmation",
    )
    status_counts = {status: sum(item.get("status") == status for item in observations) for status in statuses}
    control_statuses = (
        "quiet",
        "pre_input_activity",
        "partial_full_update",
        "full_update_timeout",
        "full_update_send_timeout",
        "incomplete_full_frame",
        "control_window_timeout",
    )
    control_counts = {
        status: sum(
            isinstance(item.get("no_input_control"), dict)
            and item["no_input_control"].get("status") == status
            for item in observations
        )
        for status in control_statuses
    }
    profile_samples: dict[str, list[int]] = {}
    for item in observations:
        profile_sha = item.get("transition_profile_sha256")
        latency = item.get("latency_ns")
        control = item.get("no_input_control")
        if (
            item.get("status") == "observed"
            and item.get("formal_sample_eligible") is True
            and isinstance(control, dict)
            and control.get("status") == "quiet"
            and isinstance(profile_sha, str)
            and re.fullmatch(r"[0-9a-f]{64}", profile_sha) is not None
            and isinstance(latency, int)
            and not isinstance(latency, bool)
            and latency >= 0
        ):
            profile_samples.setdefault(profile_sha, []).append(latency)
    formal_profiles = [
        {
            "transition_profile_sha256": profile_sha,
            "sample_count": len(values),
            "median_latency_ns": statistics.median(values),
            "min_latency_ns": min(values),
            "max_latency_ns": max(values),
        }
        for profile_sha, values in sorted(profile_samples.items())
    ]
    return {
        "observations": observations,
        "observed_count": status_counts["observed"],
        "no_change_count": status_counts["no_change"],
        "timeout_count": sum(
            status_counts[status]
            for status in ("timeout", "quiet_timeout", "partial_update_timeout", "send_timeout")
        ),
        "quiet_timeout_count": status_counts["quiet_timeout"],
        "partial_update_timeout_count": status_counts["partial_update_timeout"],
        "send_timeout_count": status_counts["send_timeout"],
        "unrelated_update_count": status_counts["unrelated_update"],
        "missing_or_unconfirmed_count": sum(status_counts[status] for status in statuses if status != "observed"),
        "status_counts": status_counts,
        "diagnostic_no_input_control_counts": control_counts,
        "formal_profile_count": len(formal_profiles),
        "formal_profiles": formal_profiles,
    }


def hidden_input(prompt: str, deadline: float) -> str:
    remaining = deadline - time.monotonic()
    if remaining <= 0:
        raise RunnerError("first-boot input deadline expired")
    if not hasattr(signal, "SIGALRM") or not hasattr(signal, "setitimer"):
        raise RunnerError("this host cannot enforce the hidden-input deadline")
    previous_handler = signal.getsignal(signal.SIGALRM)
    previous_timer = signal.getitimer(signal.ITIMER_REAL)

    def expired(_signum: int, _frame: object) -> None:
        raise RunnerError("first-boot input deadline expired")

    signal.signal(signal.SIGALRM, expired)
    signal.setitimer(signal.ITIMER_REAL, remaining)
    try:
        return getpass.getpass(prompt)
    finally:
        signal.setitimer(signal.ITIMER_REAL, *previous_timer)
        signal.signal(signal.SIGALRM, previous_handler)


def _safe_write_event(path: Path, event: dict[str, Any]) -> None:
    payload = _canonical_json(event)
    flags = os.O_WRONLY | os.O_APPEND | os.O_CREAT | getattr(os, "O_NOFOLLOW", 0)
    fd = os.open(path, flags, 0o600)
    try:
        view = memoryview(payload)
        while view:
            written = os.write(fd, view)
            view = view[written:]
        os.fsync(fd)
    finally:
        os.close(fd)


def _read_serial(path: Path) -> bytes:
    try:
        path_before = path.lstat()
    except OSError:
        return b""
    if (
        stat.S_ISLNK(path_before.st_mode)
        or not stat.S_ISREG(path_before.st_mode)
        or path_before.st_size > MAX_SERIAL_BYTES
    ):
        raise RunnerError("private serial file is not a bounded regular file")
    flags = os.O_RDONLY | getattr(os, "O_CLOEXEC", 0) | getattr(os, "O_NOFOLLOW", 0)
    fd = os.open(path, flags)
    try:
        before = os.fstat(fd)
        if (
            not stat.S_ISREG(before.st_mode)
            or _identity_stable(before) != _identity_stable(path_before)
        ):
            raise RunnerError("private serial file changed while being read")

        data = bytearray()
        observed_size = before.st_size
        while True:
            current = os.fstat(fd)
            path_current = path.lstat()
            if (
                not stat.S_ISREG(current.st_mode)
                or stat.S_ISLNK(path_current.st_mode)
                or not stat.S_ISREG(path_current.st_mode)
                or _identity_stable(before) != _identity_stable(current)
                or _identity_stable(current) != _identity_stable(path_current)
            ):
                raise RunnerError("private serial file changed while being read")
            if current.st_size > MAX_SERIAL_BYTES or path_current.st_size > MAX_SERIAL_BYTES:
                raise RunnerError("private serial file is not a bounded regular file")
            if current.st_size < observed_size or current.st_size < len(data):
                raise RunnerError("private serial file changed while being read")

            observed_size = current.st_size
            if len(data) < observed_size:
                chunk = os.read(fd, min(65536, observed_size - len(data)))
                if not chunk:
                    raise RunnerError("private serial file changed while being read")
                data.extend(chunk)
                if len(data) > MAX_SERIAL_BYTES:
                    raise RunnerError("private serial file is not a bounded regular file")
                continue

            # Check that bytes already read were not rewritten in place. A growing
            # file is allowed, but a shrinking size or changed prefix is not.
            os.lseek(fd, 0, os.SEEK_SET)
            verified = bytearray()
            while len(verified) < len(data):
                chunk = os.read(fd, min(65536, len(data) - len(verified)))
                if not chunk:
                    raise RunnerError("private serial file changed while being read")
                verified.extend(chunk)
            if verified != data:
                raise RunnerError("private serial file changed while being read")

            after = os.fstat(fd)
            path_after = path.lstat()
            if (
                not stat.S_ISREG(after.st_mode)
                or stat.S_ISLNK(path_after.st_mode)
                or not stat.S_ISREG(path_after.st_mode)
                or _identity_stable(before) != _identity_stable(after)
                or _identity_stable(after) != _identity_stable(path_after)
            ):
                raise RunnerError("private serial file changed while being read")
            if after.st_size > MAX_SERIAL_BYTES or path_after.st_size > MAX_SERIAL_BYTES:
                raise RunnerError("private serial file is not a bounded regular file")
            if after.st_size < observed_size or after.st_size < len(data):
                raise RunnerError("private serial file changed while being read")
            if after.st_size > len(data):
                observed_size = after.st_size
                continue
            return bytes(data)
    finally:
        os.close(fd)


def _wait_for_language_diagnostic_registration_marker(
    serial_path: Path,
    child_runner: subprocess.Popen,
    deadline: float,
    event_path: Path,
) -> dict[str, Any]:
    """Wait for the exact normal-serial registration marker before any diagnostic RFB action."""
    marker = LANGUAGE_DIAGNOSTIC_REGISTRATION_MARKER
    marker_text = marker.decode("ascii")
    started = time.monotonic()
    _safe_write_event(
        event_path,
        {
            "event": "language_diagnostic_registration_wait",
            "status": "waiting",
            "marker": marker_text,
            "serial_scan_from_byte_zero": True,
            "keys_sent": 0,
            "frame_captures": 0,
        },
    )

    def stop(reason: str, message: str) -> None:
        _safe_write_event(
            event_path,
            {
                "event": "language_diagnostic_registration_wait",
                "status": "not_confirmed",
                "marker": marker_text,
                "reason": reason,
                "keys_sent": 0,
                "frame_captures": 0,
            },
        )
        raise RunnerError(message)

    descriptor: int | None = None
    consumed = 0
    line = bytearray()
    discard_line = False
    try:
        while True:
            if descriptor is None:
                try:
                    path_metadata = serial_path.lstat()
                except FileNotFoundError:
                    path_metadata = None
                except OSError as error:
                    stop("serial_unavailable", f"private raw serial is unavailable ({error.__class__.__name__})")
                if path_metadata is not None:
                    if stat.S_ISLNK(path_metadata.st_mode) or not stat.S_ISREG(path_metadata.st_mode):
                        stop("serial_invalid", "private raw serial is not a regular file")
                    try:
                        descriptor = os.open(
                            serial_path,
                            os.O_RDONLY | getattr(os, "O_CLOEXEC", 0) | getattr(os, "O_NOFOLLOW", 0),
                        )
                    except OSError as error:
                        stop("serial_unavailable", f"private raw serial is unavailable ({error.__class__.__name__})")
                    opened = os.fstat(descriptor)
                    try:
                        current = serial_path.lstat()
                    except OSError as error:
                        stop("serial_unavailable", f"private raw serial is unavailable ({error.__class__.__name__})")
                    if (
                        not stat.S_ISREG(opened.st_mode)
                        or _identity_stable(opened) != _identity_stable(current)
                        or opened.st_uid != os.getuid()
                        or opened.st_nlink != 1
                        or opened.st_size > MAX_SERIAL_BYTES
                    ):
                        stop("serial_invalid", "private raw serial changed or exceeded its bound")

            if descriptor is not None:
                before = os.fstat(descriptor)
                try:
                    path_current = serial_path.lstat()
                except OSError as error:
                    stop("serial_unavailable", f"private raw serial is unavailable ({error.__class__.__name__})")
                if (
                    not stat.S_ISREG(before.st_mode)
                    or _identity_stable(before) != _identity_stable(path_current)
                    or before.st_size > MAX_SERIAL_BYTES
                ):
                    stop("serial_invalid", "private raw serial changed or exceeded its bound")
                chunk = os.read(descriptor, min(4096, MAX_SERIAL_BYTES + 1 - consumed))
                after = os.fstat(descriptor)
                try:
                    path_after = serial_path.lstat()
                except OSError as error:
                    stop("serial_unavailable", f"private raw serial is unavailable ({error.__class__.__name__})")
                if (
                    not stat.S_ISREG(after.st_mode)
                    or _identity_stable(before) != _identity_stable(after)
                    or _identity_stable(after) != _identity_stable(path_after)
                    or after.st_size > MAX_SERIAL_BYTES
                ):
                    stop("serial_invalid", "private raw serial changed or exceeded its bound")
                consumed += len(chunk)
                if consumed > MAX_SERIAL_BYTES:
                    stop("serial_invalid", "private raw serial exceeded its bound")
                for value in chunk:
                    if value == 0x0A:
                        candidate = bytes(line)
                        if candidate.endswith(b"\r"):
                            candidate = candidate[:-1]
                        if candidate == marker:
                            observed = time.monotonic()
                            if observed >= deadline:
                                stop("deadline_expired", "deadline expired before the registration-wait marker was confirmed")
                            wait = round(max(0.0, observed - started), 6)
                            _safe_write_event(
                                event_path,
                                {
                                    "event": "language_diagnostic_registration_wait",
                                    "status": "confirmed",
                                    "marker": marker_text,
                                    "wait_seconds": wait,
                                    "keys_sent_before_marker": 0,
                                    "frame_captures_before_marker": 0,
                                },
                            )
                            return {
                                "marker": marker_text,
                                "confirmed": True,
                                "keys_sent_before_marker": 0,
                                "wait_seconds": wait,
                            }
                        line.clear()
                        discard_line = False
                    elif not discard_line:
                        line.append(value)
                        if len(line) > len(marker) + 1:
                            line.clear()
                            discard_line = True

            if child_runner.poll() is not None:
                stop("child_exited", "child runner exited before the registration-wait marker was confirmed")
            now = time.monotonic()
            remaining = deadline - now
            if remaining <= 0:
                stop("deadline_expired", "deadline expired before the registration-wait marker was confirmed")
            time.sleep(min(0.05, remaining))
    finally:
        if descriptor is not None:
            os.close(descriptor)


def _serial_failure(serial: bytes) -> str | None:
    for marker in FAILURE_MARKERS:
        if marker in serial:
            return marker.decode("ascii")
    return None


def _child_pid(supervisor_log: Path) -> int | None:
    try:
        lines = supervisor_log.read_text(encoding="utf-8", errors="replace").splitlines()
    except FileNotFoundError:
        return None
    entries = [line for line in lines if line.startswith("qemu_child_started pid=")]
    if not entries:
        return None
    if len(entries) != 1:
        raise RunnerError("child runner did not identify exactly one QEMU child")
    match = re.fullmatch(r"qemu_child_started pid=([1-9][0-9]*)", entries[0])
    if match is None:
        raise RunnerError("child runner PID record is malformed")
    return int(match.group(1))


def _redact_and_store_serial(
    raw_path: Path, final_path: Path, secrets: Iterable[str | None],
) -> tuple[str, int, int, int, bool, str | None]:
    try:
        metadata = raw_path.lstat()
    except OSError as error:
        raise RunnerError(f"private raw serial is unavailable ({error.__class__.__name__})") from None
    if stat.S_ISLNK(metadata.st_mode) or not stat.S_ISREG(metadata.st_mode):
        raise RunnerError("private raw serial is not a regular file")
    raw_size = metadata.st_size
    truncated = raw_size > MAX_SERIAL_BYTES
    flags = os.O_RDONLY | getattr(os, "O_CLOEXEC", 0) | getattr(os, "O_NOFOLLOW", 0)
    fd = os.open(raw_path, flags)
    try:
        before = os.fstat(fd)
        limit = min(raw_size, MAX_SERIAL_BYTES)
        data = bytearray()
        while len(data) < limit:
            chunk = os.read(fd, min(65536, limit - len(data)))
            if not chunk:
                break
            data.extend(chunk)
        after = os.fstat(fd)
        current = raw_path.lstat()
        if _identity(before) != _identity(after) or _identity(after) != _identity(current):
            raise RunnerError("private raw serial changed during final redaction")
        raw = bytes(data)
    finally:
        os.close(fd)
    # Match the final, stable bytes before a value can mask part of a marker.
    failure_marker = _serial_failure(raw)
    redacted = 0
    values = set(secrets)
    if None in values:
        # Masking short prefixes in predictable boot text can reveal the prefix.
        raw = b"[serial withheld: credential input interrupted]\n"
        redacted = 1
    else:
        for value in sorted((v for v in values if v), key=len, reverse=True):
            encoded = value.encode("ascii", errors="ignore")
            if not encoded:
                continue
            count = raw.count(encoded)
            if count:
                raw = raw.replace(encoded, b"*" * len(encoded))
                redacted += 1
    sha, size = _write_new(final_path, raw, 0o600)
    raw_path.unlink(missing_ok=True)
    return sha, size, redacted, raw_size, truncated, failure_marker


def _validate_integration_receipt(path: Path, expected_sha: str, sdk_receipt: dict[str, Any], sdk_receipt_sha: str) -> dict[str, Any]:
    payload = _read_bytes(path, expected_sha, "Integration no-start receipt", 1024 * 1024)
    value = _json_object(payload, "Integration no-start receipt")
    required = {
        "schema": "nagi-product-first-boot-integration-no-start/v1",
        "status": "PASS",
        "qemu_started": False,
        "interactive_start_authorized": False,
        "candidate_source_commit": CANDIDATE_SOURCE,
        "source_input_receipt_sha256": SOURCE_RECEIPT_SHA256,
        "sdk_receipt_sha256": sdk_receipt_sha,
        "runner_sha256": sdk_receipt["runner_sha256"],
        "child_runner_sha256": sdk_receipt["child_runner_sha256"],
        "argv_sha256": sdk_receipt["qemu_argv_sha256"],
    }
    for key, expected in required.items():
        if value.get(key) != expected:
            raise RunnerError(f"Integration no-start receipt field {key} does not match")
    return value


def validate_board_authorization(board_text: str, *, slot: int = 1) -> None:
    if slot not in (1, 2):
        raise RunnerError("QEMU slot must be 1 or 2")
    lines = board_text.splitlines()[:12]
    first_line = lines[0] if lines else ""
    match = re.search(rf"(?:^|[｜|])\s*QEMU\s*枠{slot}\s*[:：]\s*([^｜|\n]+)", first_line)
    if not match or "空き" in match.group(1):
        raise RunnerError(f"board does not show QEMU slot {slot} assigned")
    authorized = any(
        CANDIDATE_SOURCE in line
        and f"枠{slot}" in line
        and ("起動許可" in line or "起動を許可" in line or "start allowed" in line.lower())
        for line in lines
    )
    if not authorized:
        raise RunnerError(f"board does not explicitly authorize this candidate to start in slot {slot}")


def _validate_start_gate(args: argparse.Namespace, sdk_receipt: dict[str, Any]) -> tuple[dict[str, Any], str]:
    if not args.authorize_start or args.slot not in (1, 2):
        raise RunnerError("first-boot start requires explicit authorization and reserved QEMU slot 1 or 2")
    if not re.fullmatch(r"[0-9a-f]{64}", args.board_readback_sha256 or ""):
        raise RunnerError("a fresh board readback SHA-256 is required")
    board_digest, _ = hash_file(Path(args.board), "current board readback")
    if board_digest != args.board_readback_sha256:
        raise RunnerError("current board.md does not match the supplied fresh readback SHA")
    board_text = _read_bytes(Path(args.board), board_digest, "current board readback", 2 * 1024 * 1024).decode("utf-8", errors="strict")
    validate_board_authorization(board_text, slot=args.slot)
    integration = _validate_integration_receipt(Path(args.integration_receipt), args.integration_receipt_sha256, sdk_receipt, args.receipt_sha256)
    return integration, board_digest


def _verify_prepared(directory: Path, expected_receipt_sha: str) -> tuple[dict[str, Any], dict[str, Any]]:
    try:
        directory_metadata = directory.lstat()
    except OSError as error:
        raise RunnerError(f"SDK run directory is unavailable ({error.__class__.__name__})") from None
    if stat.S_ISLNK(directory_metadata.st_mode) or not stat.S_ISDIR(directory_metadata.st_mode) or stat.S_IMODE(directory_metadata.st_mode) != 0o700 or directory_metadata.st_uid != os.getuid():
        raise RunnerError("SDK run directory must be a private, non-symlink directory")
    receipt_path = directory / "sdk-no-start-receipt.json"
    receipt_bytes = _read_bytes(receipt_path, expected_receipt_sha, "SDK no-start receipt", 1024 * 1024)
    receipt = _json_object(receipt_bytes, "SDK no-start receipt")
    if (
        receipt.get("schema") != "nagi-product-first-boot-sdk-no-start/v1"
        or receipt.get("status") != "PASS"
        or receipt.get("qemu_started") is not False
        or receipt.get("interactive_start_authorized") is not False
        or receipt.get("candidate_source_commit") != CANDIDATE_SOURCE
        or receipt.get("output_directory") != directory.as_posix()
        or receipt.get("rfb_access") != RFB_ACCESS_CONTRACT
    ):
        raise RunnerError("SDK receipt is not the fixed unstarted first-boot preparation")
    if (
        receipt.get("observation_plan_sha256") != OBSERVATION_PLAN_SHA256
        or receipt.get("base_observation_plan_sha256") != BASE_OBSERVATION_PLAN_SHA256
        or receipt.get("source_observation_plan_sha256") != SOURCE_OBSERVATION_PLAN_SHA256
    ):
        raise RunnerError("SDK receipt does not pin all observation-plan layers")
    manifest_sha, _ = hash_file(directory / "output-manifest.json", "SDK output manifest")
    if manifest_sha != receipt.get("output_manifest_sha256"):
        raise RunnerError("SDK output manifest digest changed")
    manifest = _json_object(_read_bytes(directory / "output-manifest.json", manifest_sha, "SDK output manifest", 1024 * 1024), "SDK output manifest")
    if manifest.get("schema") != "nagi-product-first-boot-rfb-manifest/v1":
        raise RunnerError("SDK output manifest schema is not supported")
    for field, expected_sha in (
        ("copied_observation_plan", OBSERVATION_PLAN_SHA256),
        ("copied_base_observation_plan", BASE_OBSERVATION_PLAN_SHA256),
        ("copied_source_observation_plan", SOURCE_OBSERVATION_PLAN_SHA256),
    ):
        record = manifest.get(field)
        if not isinstance(record, dict):
            raise RunnerError(f"SDK manifest is missing {field}")
        plan_path = Path(record.get("path", ""))
        if plan_path.parent != directory or plan_path.is_symlink():
            raise RunnerError(f"SDK manifest {field} path is outside the private run directory")
        metadata = plan_path.lstat()
        if not stat.S_ISREG(metadata.st_mode) or stat.S_IMODE(metadata.st_mode) != 0o444 or metadata.st_nlink != 1 or metadata.st_uid != os.getuid():
            raise RunnerError(f"SDK manifest {field} is not a private read-only copy")
        digest, size = hash_file(plan_path, field)
        if digest != expected_sha or digest != record.get("sha256") or size != record.get("bytes"):
            raise RunnerError(f"SDK manifest {field} changed after preflight")
    for name, record in manifest.get("artifacts", {}).items():
        artifact_path = Path(record["path"])
        artifact_meta = artifact_path.lstat()
        expected_mode = 0o600 if name == "data" else 0o444
        if (
            stat.S_ISLNK(artifact_meta.st_mode)
            or not stat.S_ISREG(artifact_meta.st_mode)
            or stat.S_IMODE(artifact_meta.st_mode) != expected_mode
            or artifact_meta.st_nlink != 1
            or artifact_meta.st_uid != os.getuid()
        ):
            raise RunnerError(f"staged input {name} does not have its pinned private/read-only mode")
        digest, size = hash_file(artifact_path, f"staged {name}")
        if digest != record["sha256"] or size != record["bytes"]:
            raise RunnerError(f"staged input {name} changed after preflight")
    runner_sha, _ = hash_file(Path(__file__), "SDK first-boot runner")
    child_sha, _ = hash_file(CHILD_RUNNER, "SDK QEMU child runner")
    qemu_sha, _ = hash_file(QEMU_PATH, "pinned host QEMU")
    if runner_sha != receipt.get("runner_sha256") or child_sha != receipt.get("child_runner_sha256") or qemu_sha != QEMU_SHA256:
        raise RunnerError("runner, child runner, or QEMU bytes differ from the no-start receipt")
    argv_sha, _ = hash_file(directory / "qemu-argv.json", "fixed QEMU argv")
    if argv_sha != receipt.get("qemu_argv_sha256"):
        raise RunnerError("fixed QEMU argv changed after preflight")
    argv = _json_value(_read_bytes(directory / "qemu-argv.json", argv_sha, "fixed QEMU argv", 128 * 1024), "fixed QEMU argv")
    if not isinstance(argv, list) or not all(isinstance(item, str) for item in argv):
        raise RunnerError("fixed QEMU argv is invalid")
    validate_qemu_argv(argv, qemu=QEMU_PATH, output_dir=directory)
    source = _json_object(_read_bytes(directory / "source-inputs.json", SOURCE_RECEIPT_SHA256,
                                      "fixed source inputs", 64*1024), "source inputs")
    phase = _login_input(source)
    if receipt.get("l11_7") != phase or manifest.get("l11_7") != phase:
        raise RunnerError("login phase differs from fixed input")
    expected = RESPONSIVENESS if phase and "profile" in phase else None
    if any(record.get("responsiveness") != expected for record in (receipt, manifest)):
        raise RunnerError("timing profile differs from fixed input")
    if phase:
        data = _login_data(source, phase)
        staged = manifest["artifacts"]["data"]
        if (staged["path"] != str(directory / "data.raw") or staged["sha256"] != data["sha256"]
                or receipt.get("data_work_copy_sha256") != data["sha256"]
                or Path(staged["path"]).samefile(data["path"])
                or argv != qemu_argv(QEMU_PATH, manifest["artifacts"], directory)):
            raise RunnerError("login run requires its own exact Data copy and argv")
    return receipt, manifest


def _write_final_run_receipt(directory: Path, value: dict[str, Any]) -> tuple[str, int]:
    return _write_new(directory / "run-receipt.json", _canonical_json(value), 0o600)


def _guest_natural_exit(supervisor_result: dict[str, Any] | None) -> bool:
    if not isinstance(supervisor_result, dict):
        return False
    return (
        type(supervisor_result.get("qemu_exit")) is int
        and supervisor_result["qemu_exit"] == 0
        and supervisor_result.get("timed_out") is False
        and supervisor_result.get("cancelled") is False
        and supervisor_result.get("operator_stopped") is False
    )


def _login_retired(result: dict[str, Any]) -> bool:
    child = result.get("child_runner_result")
    return (
        result.get("flow_mode") == "l11_7_login" and result.get("slot") == 2
        and result.get("qemu_started") is True
        and type(result.get("child_runner_exit")) is int and result["child_runner_exit"] == 0
        and type(result.get("qemu_child_exit")) is int and result["qemu_child_exit"] == 0
        and result.get("qemu_child_reaped_by_runner") is True
        and result.get("stop_reason") == "operator_logout_complete"
        and result.get("serial_truncated") is False and bool(result.get("serial_sha256"))
        and result.get("failure_marker") is None
        and isinstance(child, dict) and type(child.get("qemu_exit")) is int
        and child["qemu_exit"] == result["qemu_child_exit"]
        and child.get("operator_stopped") is True and child.get("stop_reason") == "operator_complete"
        and child.get("timed_out") is False and child.get("cancelled") is False
        and result.get("login_observation", {}).get("confirmed_desktop_sha256") in LOGIN_DESKTOP_PNG
        and bool(result.get("captures"))
        and result["captures"][-1].get("label") == "logout"
        and result["captures"][-1].get("screen_confirmation") == "operator_confirmed_empty_form"
        and result["captures"][-1].get("image_saved") is False
        and result["captures"][-1].get("complete_full_frame") is True
    )


def _freeze_login_data(directory: Path) -> dict[str, Any]:
    path = _regular_file(directory / "data.raw", "completed login Data")
    with path.open("rb") as stream:
        meta = os.fstat(stream.fileno())
        if meta.st_nlink != 1 or meta.st_uid != os.getuid() or stat.S_IMODE(meta.st_mode) != 0o600:
            raise RunnerError("completed login Data is not the private work copy")
        os.fchmod(stream.fileno(), 0o400)
    digest, size = hash_file(path, "completed login Data")
    return dict(path=str(path), sha256=digest, bytes=size)


class _RunCancellation:
    """Interrupt observation once, never lose ownership during spawn or reap."""

    def __init__(self) -> None:
        self.interruptible = False
        self.requested = False

    def request(self, signum: int, frame: object) -> None:
        if self.requested:
            return
        self.requested = True
        if self.interruptible:
            raise KeyboardInterrupt


def run_interactive(args: argparse.Namespace) -> dict[str, Any]:
    cancellation = _RunCancellation()
    previous = {}
    try:
        for sig in (signal.SIGTERM, signal.SIGINT):
            previous[sig] = signal.signal(sig, cancellation.request)
        return _run_supervised(args, cancellation)
    finally:
        for sig, handler in previous.items():
            signal.signal(sig, handler)


def _run_supervised(args: argparse.Namespace, cancellation: _RunCancellation) -> dict[str, Any]:
    _require_bound_inputs()
    directory = Path(args.output_dir)
    if not directory.is_absolute():
        directory = REPO_ROOT / directory
    try:
        resolved_directory = directory.resolve(strict=True)
        metadata = directory.lstat()
    except OSError as error:
        raise RunnerError(f"SDK run directory is unavailable ({error.__class__.__name__})") from None
    if directory != resolved_directory or stat.S_ISLNK(metadata.st_mode):
        raise RunnerError("SDK run directory must not be reached through a symlink")
    directory = resolved_directory
    if directory.parent != OUT_ROOT.resolve(strict=True):
        raise RunnerError("run directory must be a direct child of SDK tools/linux-boot/out")
    receipt, manifest = _verify_prepared(directory, args.receipt_sha256)
    login_input = receipt.get("l11_7")
    if login_input and (args.slot != 2 or getattr(args, "language_screen_diagnostic", False)):
        raise RunnerError("L11-7 login requires the dedicated interactive slot 2")
    integration, board_sha = _validate_start_gate(args, receipt)
    if not _port_is_free(RFB_PORT):
        raise RunnerError("fixed IPv4 loopback RFB port became occupied before start")
    raw_serial = directory / "serial.raw.tmp"
    final_serial = directory / "serial.log"
    supervisor_log = directory / "supervisor.log"
    qemu_log = directory / "qemu.log"
    for path in (raw_serial, final_serial, supervisor_log, qemu_log, directory / "events.jsonl", directory / "run-receipt.json"):
        if path.exists() or path.is_symlink():
            raise RunnerError(f"refusing to reuse run artifact {path.name}")
    if raw_serial.exists() or raw_serial.is_symlink():
        raise RunnerError("refusing to reuse the private raw serial path")
    supervisor_fd = os.open(supervisor_log, os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_NOFOLLOW", 0), 0o600)
    child_argv = _json_value(_read_bytes(directory / "child-runner-argv.json", manifest["child_runner_argv"]["sha256"], "fixed child-runner argv", 256 * 1024), "fixed child-runner argv")
    # The prepared argv is immutable, but the output directory was already
    # checked above; rederive from the canonical QEMU argv to avoid accepting a
    # command that could name a different child or serial file.
    qemu_argv_value = _json_value(_read_bytes(directory / "qemu-argv.json", receipt["qemu_argv_sha256"], "fixed QEMU argv", 128 * 1024), "fixed QEMU argv")
    command = child_runner_argv(qemu_argv_value, raw_serial, qemu_log)
    if command != child_argv:
        os.close(supervisor_fd)
        raise RunnerError("child-runner command differs from the fixed prepared contract")

    process: subprocess.Popen | None = None
    rfb: RfbSession | None = None
    if login_input and "profile" in login_input:
        tracker = ResponsivenessTracker(login_input["phase"])
    else:
        tracker = LoginTracker(login_input["phase"]) if login_input else EvidenceTracker()
    typed_values: list[str | None] = []
    events_path = directory / "events.jsonl"
    captures: list[dict[str, Any]] = []
    display_latency_observations: list[dict[str, Any]] = []
    started_monotonic = time.monotonic()
    deadline = started_monotonic + TIMEOUT_SECONDS
    stop_reason = "not_started"
    exception_name: str | None = None
    peer_failed = False
    supervisor_result: dict[str, Any] | None = None
    supervisor_exit: int | None = None
    qemu_pid: int | None = None
    rfb_error: str | None = None
    language_screen_diagnostic: dict[str, Any] | None = None
    completion_stop_reason: str | None = None
    try:
        if cancellation.requested:
            raise KeyboardInterrupt
        old_umask = os.umask(0o077)
        try:
            process = subprocess.Popen(
                command,
                cwd=directory,
                stdin=subprocess.PIPE,
                stdout=supervisor_fd,
                stderr=subprocess.STDOUT,
                start_new_session=True,
            )
        finally:
            os.umask(old_umask)
        os.close(supervisor_fd)
        supervisor_fd = -1
        cancellation.interruptible = True
        if cancellation.requested:
            raise KeyboardInterrupt
        print(f"first_boot_runner_started pid={process.pid}; QEMU start is now owned by run_qemu_child")
        while time.monotonic() < deadline:
            qemu_pid = _child_pid(supervisor_log)
            if qemu_pid is not None:
                break
            if process.poll() is not None:
                raise RunnerError("QEMU child runner exited before starting its owned QEMU child")
            time.sleep(0.05)
        if qemu_pid is None:
            raise RunnerError("QEMU child PID did not appear before the boot deadline")
        while time.monotonic() < deadline and not owned_loopback_listener(qemu_pid, RFB_PORT):
            if process.poll() is not None:
                raise RunnerError("QEMU child runner exited before opening its exact loopback RFB listener")
            time.sleep(0.05)
        if not owned_loopback_listener(qemu_pid, RFB_PORT):
            raise RunnerError("owned QEMU did not bind the exact loopback RFB listener")
        rfb = RfbSession.connect_local(RFB_PORT, timeout=min(5.0, max(0.1, deadline - time.monotonic())))
        if not owned_loopback_listener(qemu_pid, RFB_PORT):
            raise RunnerError("QEMU RFB listener ownership changed after handshake")
        rfb.bind_owner(qemu_pid, deadline)
        screenshot_mode = (
            "language-diagnostic-full-frames"
            if getattr(args, "language_screen_diagnostic", False)
            else "post-credential-submit"
        )
        print(f"rfb_connected=127.0.0.1:{RFB_PORT}; input=RFB-KeyEvent-only; screenshots={screenshot_mode}")
        stop_reason = "operator_abort"
        if getattr(args, "language_screen_diagnostic", False):
            if process is None:
                raise RunnerError("owned child runner is unavailable for the language-screen diagnostic")
            language_screen_diagnostic = _run_language_screen_diagnostic(
                directory,
                rfb,
                tracker,
                qemu_pid,
                deadline,
                raw_serial,
                process,
            )
            completion_stop_reason = "language_screen_diagnostic_complete"
        else:
            _interactive_commands(
                directory,
                rfb,
                tracker,
                typed_values,
                captures,
                display_latency_observations,
                process,
                qemu_pid,
                deadline,
            )
            completion_stop_reason = (
                "operator_run12_complete" if tracker.flow_mode == "run12" else "operator_logout_complete"
            )
        rfb.check_peer()
        if process.stdin is None:
            raise RunnerError("owned child runner control pipe is unavailable")
        process.stdin.write(b"COMPLETE\n")
        process.stdin.flush()
        process.stdin.close()
        process.wait(timeout=max(0.0, deadline - time.monotonic()))
        supervisor_exit = process.returncode
        stop_reason = completion_stop_reason if supervisor_exit == 0 else "runner_exit_nonzero"
    except KeyboardInterrupt:
        exception_name = "KeyboardInterrupt"
        stop_reason = "operator_interrupt"
    except BaseException as error:
        exception_name = error.__class__.__name__
        peer_failed = isinstance(error, RfbPeerError)
        if isinstance(error, RunnerError):
            rfb_error = str(error)
        stop_reason = "runner_error"
    finally:
        cancellation.interruptible = False
        if rfb is not None:
            rfb.close()
        if supervisor_fd >= 0:
            os.close(supervisor_fd)
        if process is not None:
            if process.poll() is None:
                process.send_signal(signal.SIGTERM)
                try:
                    process.wait(timeout=SUPERVISOR_CLEANUP_SECONDS)
                except subprocess.TimeoutExpired:
                    # Never publish a receipt or consume a potentially live serial.
                    raise RunnerError("child runner cleanup unconfirmed; run artifacts not finalized") from None
            supervisor_exit = process.returncode

    if cancellation.requested:
        stop_reason = "operator_interrupt"
    serial_sha = None
    serial_bytes = 0
    serial_raw_bytes = 0
    serial_truncated = False
    redacted = 0
    failure_marker = None
    if raw_serial.exists():
        serial_sha, serial_bytes, redacted, serial_raw_bytes, serial_truncated, failure_marker = (
            _redact_and_store_serial(raw_serial, final_serial, typed_values)
        )
    if supervisor_log.exists():
        raw_text = supervisor_log.read_text(encoding="utf-8", errors="replace")
        json_lines = [line for line in raw_text.splitlines() if line.startswith("{") and line.endswith("}")]
        if json_lines:
            try:
                candidate = json.loads(json_lines[-1])
                if isinstance(candidate, dict):
                    supervisor_result = candidate
            except json.JSONDecodeError:
                pass
    if peer_failed:
        display_latency_observations.clear()
    for measurement_id in finalize_unconfirmed_measurements(display_latency_observations):
        _safe_write_event(
            events_path,
            {
                "event": "l11_7_visual_confirmation_missing",
                "measurement_id": measurement_id,
                "status": "unconfirmed",
                "latency_ns": None,
                "host_monotonic_seconds": round(time.monotonic(), 6),
            },
        )
    qemu_log_sha = hash_file(qemu_log, "QEMU output log")[0] if qemu_log.exists() else None
    supervisor_sha = hash_file(supervisor_log, "QEMU child-runner output")[0] if supervisor_log.exists() else None
    elapsed = time.monotonic() - started_monotonic
    flow_completed = (
        stop_reason == "operator_run12_complete" and tracker.flow_mode == "run12"
    ) or (stop_reason == "operator_logout_complete" and tracker.flow_mode in (None, "l11_7_login"))
    result = {
        "schema": "nagi-product-first-boot-run/v1",
        "status": "PASS" if (
            flow_completed and supervisor_exit == 0 and supervisor_result
            and supervisor_result.get("operator_stopped") is True
            and not serial_truncated and failure_marker is None
            and sum(x["label"] == "logout" for x in captures) == 1
        ) else "INCOMPLETE",
        "candidate_source_commit": CANDIDATE_SOURCE,
        "sdk_preflight_receipt_sha256": args.receipt_sha256,
        "integration_no_start_receipt_sha256": args.integration_receipt_sha256,
        "board_readback_sha256": board_sha,
        "slot": args.slot,
        "qemu_child_pid": qemu_pid,
        "qemu_child_exit": supervisor_result.get("qemu_exit") if supervisor_result else None,
        "qemu_child_reaped_by_runner": supervisor_result is not None,
        "child_runner_exit": supervisor_exit,
        "child_runner_result": supervisor_result,
        "elapsed_seconds": round(elapsed, 3),
        "stop_reason": stop_reason,
        "timed_out": bool(supervisor_result and supervisor_result.get("timed_out")),
        "cancelled": bool(supervisor_result and supervisor_result.get("cancelled")),
        "guest_natural_exit": _guest_natural_exit(supervisor_result),
        "serial_sha256": serial_sha,
        "serial_bytes": serial_bytes,
        "serial_raw_bytes": serial_raw_bytes,
        "serial_truncated": serial_truncated,
        "serial_secret_values_redacted": redacted,
        "qemu_log_sha256": qemu_log_sha,
        "supervisor_log_sha256": supervisor_sha,
        "captures": captures,
        "flow_mode": tracker.flow_mode or "legacy-full-capture",
        "run12_relogin": (
            {
                "status": (
                    "completed"
                    if all(label in tracker.captures for label in RUN12_READBACK_ORDER)
                    else "incomplete"
                ),
                "context": "password-only relogin after Sign out",
                "same_qemu_child_for_both_sessions": True,
                "readback_capture_labels": list(RUN12_READBACK_ORDER),
                "data_identity_independently_verified_by_runner": False,
            }
            if tracker.flow_mode == "run12"
            else None
        ),
        "language_screen_diagnostic": language_screen_diagnostic,
        "l11_7_measurement_contract": L11_7_MEASUREMENT_CONTRACT,
        "l11_7_display_measurements": summarize_display_measurements(display_latency_observations),
        "event_log_sha256": hash_file(events_path, "first-boot event log")[0] if events_path.exists() else None,
        "failure_marker": failure_marker,
        "rfb_access": RFB_ACCESS_CONTRACT,
        "rfb_peer_check_failed": peer_failed,
        "error_type": exception_name,
        "error": rfb_error,
        "credential_values_logged": False,
        "qmp_enabled": False,
        "network_enabled": False,
        "input_transport": "RFB-KeyEvent-only",
        "qemu_started": qemu_pid is not None,
    }
    if isinstance(tracker, LoginTracker):
        result.update(l11_7=login_input, login_observation={} if peer_failed else tracker.observation(),
                      data_filesystem_uuid=receipt["data_filesystem_uuid"],
                      initramfs_sha256=CPIO_SHA256, system_sha256=SYSTEM_SHA256, kernel_sha256=KERNEL_SHA256)
        if result["status"] == "PASS" and _login_retired(result):
            try:
                result["post_data"] = _freeze_login_data(directory)
            except (OSError, RunnerError):
                result.update(status="INCOMPLETE", error="cannot freeze completed Data")
        else:
            result["status"] = "INCOMPLETE"
    if isinstance(tracker, ResponsivenessTracker) and not peer_failed:
        timing = tracker.timings(supervisor_result or {}, qemu_pid, result["status"] == "PASS")
        result["responsiveness"] = timing
        if (timing["power_to_unlock_ns"] is None or not tracker.focus_verified
                or any(a["latency_ns"] is None for a in timing["applications"].values())):
            result["status"] = "INCOMPLETE"
            result["responsiveness"] = tracker.timings(supervisor_result or {}, qemu_pid, False)
            for item in display_latency_observations:
                if item["status"] == "observed":
                    item.update(status="run_incomplete", latency_ns=None, formal_sample_eligible=False)
            result["l11_7_display_measurements"] = summarize_display_measurements(display_latency_observations)
    run_sha, run_bytes = _write_final_run_receipt(directory, result)
    result["run_receipt_sha256"] = run_sha
    result["run_receipt_bytes"] = run_bytes
    print(json.dumps(result, sort_keys=True))
    return result


def _run_language_screen_diagnostic(
    directory: Path,
    rfb: RfbSession,
    tracker: EvidenceTracker,
    qemu_pid: int,
    deadline: float,
    serial_path: Path,
    child_runner: subprocess.Popen,
) -> dict[str, Any]:
    """Capture the credential-free language flow without opening the command loop."""
    event_path = directory / "events.jsonl"
    registration_wait = _wait_for_language_diagnostic_registration_marker(
        serial_path,
        child_runner,
        deadline,
        event_path,
    )
    captures: list[dict[str, Any]] = []
    sequence: list[str] = []
    settle_observations: list[dict[str, Any]] = []

    def require_listener(
        deadline_message: str,
        ownership_message: str,
        *,
        timeout_cap: float = 2.0,
    ) -> None:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise RunnerError(deadline_message)
        try:
            owned = owned_loopback_listener(
                qemu_pid,
                RFB_PORT,
                timeout=min(timeout_cap, remaining),
            )
        except RunnerError:
            if time.monotonic() >= deadline:
                raise RunnerError(deadline_message) from None
            raise
        if time.monotonic() >= deadline:
            raise RunnerError(deadline_message)
        if not owned:
            raise RunnerError(ownership_message)

    def capture(stage: str, *, initial: bool = False) -> None:
        if initial and not tracker.can_capture("boot_screen"):
            raise RunnerError("language diagnostic requires an uncaptured screen before keyboard input")
        require_listener(
            "language-screen diagnostic deadline expired before a full frame",
            "RFB listener ownership changed before language diagnostic capture",
        )
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise RunnerError("language-screen diagnostic deadline expired before a full frame")
        frame = rfb.capture_full(timeout=min(15.0, remaining))
        png = png_bytes(frame)
        path = directory / "captures" / f"language-diagnostic-{stage}.png"
        image_sha, image_bytes = _write_new(path, png, 0o600)
        if initial:
            tracker.record_capture("boot_screen", image_sha256=image_sha)
        entry = {
            "stage": stage,
            "path": path.as_posix(),
            "sha256": image_sha,
            "bytes": image_bytes,
            "width": frame.width,
            "height": frame.height,
            "host_monotonic_seconds": round(time.monotonic(), 6),
            "complete_full_frame": True,
        }
        captures.append(entry)
        _safe_write_event(event_path, {"event": "language_diagnostic_frame", **entry})
        sequence.append({
            "initial": "initial_full_frame",
            "after-down": "full_frame_after_down",
            "after-down-delayed": "full_frame_after_down_no_input_wait",
            "after-enter": "full_frame_after_enter",
            "after-enter-delayed": "full_frame_after_enter_no_input_wait",
        }[stage])

    def key(key_name: str, keysym: int) -> None:
        require_listener(
            "language-screen diagnostic deadline expired before a key event",
            "RFB listener ownership changed before language diagnostic key event",
        )
        rfb.tap(keysym)
        tracker.key_sent()
        _safe_write_event(
            event_path,
            {
                "event": "language_diagnostic_key",
                "key": key_name,
                "client_press_release_sent": True,
                "guest_input_acceptance": "not_observed",
                "client_send_completed_monotonic_seconds": round(time.monotonic(), 6),
            },
        )
        sequence.append({"down": "down_key_press_release", "enter": "enter_key_press_release"}[key_name])

    def wait_without_input(after_key: str) -> None:
        started = time.monotonic()
        target = started + LANGUAGE_DIAGNOSTIC_SETTLE_SECONDS
        if target >= deadline:
            raise RunnerError("language-screen diagnostic deadline expired before the no-input wait")
        while True:
            if child_runner.poll() is not None:
                raise RunnerError("child runner exited during the language-screen diagnostic no-input wait")
            require_listener(
                "language-screen diagnostic deadline expired during the no-input wait",
                "RFB listener ownership changed during the language-screen diagnostic no-input wait",
                timeout_cap=0.1,
            )
            now = time.monotonic()
            remaining_run = deadline - now
            if remaining_run <= 0:
                raise RunnerError("language-screen diagnostic deadline expired during the no-input wait")
            remaining_wait = target - now
            if remaining_wait <= 0:
                break
            time.sleep(min(0.05, remaining_wait, remaining_run))
        observation = {
            "after_key": after_key,
            "requested_wait_seconds": LANGUAGE_DIAGNOSTIC_SETTLE_SECONDS,
            "actual_wait_seconds": round(now - started, 6),
            "keys_sent_during_wait": 0,
            "complete_frame_preceded_wait": True,
        }
        settle_observations.append(observation)
        _safe_write_event(
            event_path,
            {
                "event": "language_diagnostic_no_input_wait",
                **observation,
                "wait_started_monotonic_seconds": round(started, 6),
                "wait_completed_monotonic_seconds": round(now, 6),
            },
        )
        sequence.append(f"no_key_wait_after_{after_key}_{int(LANGUAGE_DIAGNOSTIC_SETTLE_SECONDS * 1000)}ms")

    capture("initial", initial=True)
    key("down", KEYSYMS["down"])
    capture("after-down")
    wait_without_input("down")
    capture("after-down-delayed")
    key("enter", KEYSYMS["enter"])
    capture("after-enter")
    wait_without_input("enter")
    capture("after-enter-delayed")
    result = {
        "schema": "nagi-language-screen-diagnostic/v2",
        "status": "captured",
        "registration_wait": registration_wait,
        "no_input_settle_seconds": LANGUAGE_DIAGNOSTIC_SETTLE_SECONDS,
        "settle_observations": settle_observations,
        "sequence": sequence,
        "captures": captures,
        "complete_full_frames_only": True,
        "credential_input_enabled": False,
        "credential_submit_enabled": False,
        "credentials_typed": False,
        "credential_submit_sent": False,
        "guest_input_acceptance": "not_observed",
        "acceptance_boundary": "RFB client press/release sends and complete framebuffer receipt only; no guest acceptance or registration result is claimed",
    }
    print("language_screen_diagnostic_captured frames=5; no_input_settle_waits=2; credentials=disabled; guest_key_acceptance=unverified")
    return result


def _interactive_commands(
    directory: Path,
    rfb: RfbSession,
    tracker: EvidenceTracker,
    typed_values: list[str | None],
    captures: list[dict[str, Any]],
    display_latency_observations: list[dict[str, Any]],
    child: subprocess.Popen,
    qemu_pid: int,
    deadline: float,
) -> None:
    if not sys.stdin.isatty():
        raise RunnerError("first-boot input requires an interactive controlling TTY")
    event_path = directory / "events.jsonl"
    command_selector = selectors.DefaultSelector()
    command_selector.register(sys.stdin, selectors.EVENT_READ)
    try:
        extended = isinstance(tracker, ResponsivenessTracker)
        if extended:
            _observe_unlock(tracker, rfb, child, deadline, directory, captures)
            print("Check empty Unlock: confirm-unlock; type password; submit unlock; "
                  "confirm-measurement-screen SHA256; measure-focus; confirm-measurement ID yes|no|unsure; "
                  "measure-app NAME then confirm-app NAME OPEN_SHA RETURN_SHA for notes/calendar/files/settings; "
                  "key Down; check Sign out focus; key Enter; capture logout; complete")
        elif isinstance(tracker, LoginTracker):
            print("Login phase", tracker.phase, "capture boot_screen; preparation only: register and capture registration; "
                  "capture unlock on empty form; type password; submit unlock (automatic Desktop); "
                  "confirm-measurement-screen SHA256; key Up; check Sign out focus; key Enter; "
                  "confirm empty Unlock with capture logout; complete")
        else:
            print("Commands: capture LABEL (registration/unlock/logout/relogin_unlock record empty-form status only) | begin-run12 | confirm-measurement-screen DESKTOP_PNG_SHA256 | key Tab/Enter/Escape/Backspace/Arrow/Space | app-test-text JSON_ASCII_STRING | measure cold|same-data-reboot KEY X Y WIDTH HEIGHT EXPECTED_CHANGE | confirm-measurement ID yes|no|unsure | type username/password/confirm | submit registration/login/unlock/relogin | status | complete | abort")
        while time.monotonic() < deadline:
            serial = _read_serial(directory / "serial.raw.tmp")
            failure = _serial_failure(serial)
            if failure:
                raise RunnerError(f"guest serial failure marker: {failure}")
            if child.poll() is not None:
                raise RunnerError("QEMU child runner exited before the operator completed first-boot observations")
            ready = command_selector.select(timeout=min(0.25, max(0.0, deadline - time.monotonic())))
            if not ready:
                continue
            line = sys.stdin.readline()
            if not line:
                raise RunnerError("interactive command input closed")
            command_line = line.strip()
            pieces = command_line.split()
            if not pieces:
                continue
            action = pieces[0].lower()
            now = round(time.monotonic(), 6)
            login_flow = isinstance(tracker, LoginTracker)
            if extended:
                if action == "confirm-unlock" and len(pieces) == 1:
                    if tracker.unlock_confirmed or tracker.pending_fields or tracker.unlock_ns is None:
                        raise RunnerError("initial Unlock cannot be confirmed twice")
                    tracker.unlock_confirmed = True
                    _safe_write_event(event_path, {"event": "empty_unlock_confirmed", "received_ns": tracker.unlock_ns})
                    continue
                if action == "measure-focus" and len(pieces) == 1:
                    phase_key = "cold" if tracker.phase == "cold_boot" else "same-data-reboot"
                    action = "measure"
                    pieces = [action, phase_key, "down", *map(str, FOCUS_REGION), FOCUS_CHANGE]
                elif action == "measure-app" and len(pieces) == 2:
                    _measure_app(tracker, pieces[1], directory, rfb, child, qemu_pid, deadline)
                    continue
                elif action == "confirm-app" and len(pieces) == 4:
                    item = tracker.apps.get(pieces[1])
                    if (not item or item["confirmed"] or tracker.pending_fields
                            or pieces[2:] != [item["screen_png"], item["return_png"]]):
                        raise RunnerError("inspect the pending app and return frames before confirming")
                    item["confirmed"] = True
                    _safe_write_event(event_path, {"event": "app_confirmed", "app": pieces[1], **item})
                    continue
                elif action not in ("status", "abort", "complete", "key", "type", "submit", "capture",
                                    "confirm-measurement-screen", "confirm-measurement"):
                    raise RunnerError("command is outside the fixed timing sequence")
            if login_flow and action == "key" and len(pieces) == 2:
                tracker.check_key(pieces[1].lower())
            if action == "status" and len(pieces) == 1:
                print(json.dumps({"captures": [x["label"] for x in captures], "submitted_context": tracker.submitted_context, "flow_mode": tracker.flow_mode or "legacy-full-capture", "measurement_screen_confirmed": tracker.can_measure(), "seconds_remaining": round(deadline - time.monotonic(), 3)}))
                continue
            if action == "begin-run12" and len(pieces) == 1:
                tracker.begin_run12()
                _safe_write_event(
                    event_path,
                    {
                        "event": "run12_flow_started",
                        "initial_app_capture_order": list(RUN12_INITIAL_APP_ORDER),
                        "post_relogin_readback_order": list(RUN12_READBACK_ORDER),
                        "post_readback_app_capture_order": list(RUN12_POST_READBACK_APP_ORDER),
                        "final_signout_capture": "logout_after_apps",
                        "host_monotonic_seconds": now,
                    },
                )
                print("run12_flow_started; order=Notes,Calendar,Sign out,password-only relogin,readback,Files,Settings,Sign out")
                continue
            if action == "key" and len(pieces) == 2:
                key_name = pieces[1].lower()
                if key_name in KEYSYMS:
                    keysym = KEYSYMS[key_name]
                elif len(pieces[1]) == 1 and pieces[1].isascii() and pieces[1].isprintable():
                    raise RunnerError("printable app input must use app-test-text; credentials use hidden type")
                else:
                    raise RunnerError("key is outside the supported navigation set")
                if not owned_loopback_listener(qemu_pid, RFB_PORT):
                    raise RunnerError("RFB listener ownership changed before a key event")
                if extended and key_name == "enter":
                    _first_matching_frame(
                        rfb, child, deadline,
                        lambda f: _screen_hash(f, "desktop") == SHELL_RGB["logout"],
                    )
                rfb.tap(keysym)
                if login_flow:
                    tracker.navigation_sent(key_name)
                else:
                    tracker.key_sent()
                _safe_write_event(event_path, {"event": "key", "key": key_name, "host_monotonic_seconds": now})
                continue
            if action == "app-test-text":
                value = parse_application_test_text_command(command_line)
                character_count = send_application_test_text(
                    rfb,
                    tracker,
                    value,
                    qemu_pid=qemu_pid,
                    deadline=deadline,
                )
                _safe_write_event(
                    event_path,
                    {
                        "event": "application_test_text_key_events_sent",
                        "character_count": character_count,
                        "host_monotonic_seconds": now,
                    },
                )
                print(f"application_test_text_key_events_sent characters={character_count}; value=omitted")
                continue
            if action == "confirm-measurement-screen" and len(pieces) == 2:
                image_sha256 = pieces[1].lower()
                if re.fullmatch(r"[0-9a-f]{64}", image_sha256) is None:
                    raise RunnerError("measurement screen confirmation requires a PNG SHA-256")
                tracker.confirm_measurement_screen(image_sha256)
                _safe_write_event(
                    event_path,
                    {
                        "event": "measurement_screen_confirmed",
                        "desktop_png_sha256": image_sha256,
                        "host_monotonic_seconds": now,
                    },
                )
                print("measurement_screen_confirmed; the inspected Desktop PNG SHA-256 is bound to this stage")
                continue
            if action == "measure" and len(pieces) == 8:
                phase_labels = {"cold": "cold_boot", "same-data-reboot": "same_data_reboot"}
                phase = phase_labels.get(pieces[1].lower())
                if phase is None:
                    raise RunnerError("measurement phase must be cold or same-data-reboot")
                key_name = pieces[2].lower()
                if key_name in KEYSYMS:
                    keysym = KEYSYMS[key_name]
                elif len(pieces[2]) == 1 and pieces[2].isascii() and pieces[2].isprintable():
                    raise RunnerError("printable app input must use app-test-text; credentials use hidden type")
                else:
                    raise RunnerError("measurement key is outside the supported navigation set")
                try:
                    target_region = tuple(int(value, 10) for value in pieces[3:7])
                except ValueError:
                    raise RunnerError("measurement target region must be integer x,y,width,height") from None
                expected_change = _validate_expected_change_tag(pieces[7])
                transition_profile = {
                    "schema": "nagi-l11-7-visible-transition/v1",
                    "key": key_name,
                    "keysym": keysym,
                    "target_region": list(target_region),
                    "expected_change": expected_change,
                }
                transition_profile_sha = transition_profile_sha256(
                    key_name, keysym, target_region, expected_change
                )
                if not tracker.can_measure():
                    raise RunnerError("measurement requires the operator-confirmed authenticated Desktop")
                if any(item.get("status") == "awaiting_visual_confirmation" for item in display_latency_observations):
                    raise RunnerError("confirm or reject the prior measurement before starting another")
                _validate_target_region(target_region, rfb.width, rfb.height)
                if not owned_loopback_listener(qemu_pid, RFB_PORT):
                    raise RunnerError("RFB listener ownership changed before a measured key event")
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise RunnerError("first-boot measurement deadline expired before the key event")
                measurement_id = f"l11-7-{len(display_latency_observations) + 1:03d}"
                baseline, sample = measure_on_authenticated_screen(
                    rfb,
                    tracker,
                    keysym,
                    target_region,
                    min(L11_7_UPDATE_TIMEOUT_SECONDS, remaining),
                    baseline_timeout_seconds=min(15.0, remaining),
                    overall_deadline=deadline,
                )
                if extended and sample.updated_frame is not None:
                    observed = hashlib.sha256(sample.updated_frame.rgb).hexdigest()
                    if (observed != SHELL_RGB["calendar"] or sample.status != "candidate"
                            or not (sample.input_sent_monotonic_ns <= sample.input_send_completed_monotonic_ns
                                    <= sample.update_received_monotonic_ns <= deadline * 1e9)):
                        sample = replace(sample, status="no_change" if sample.status == "no_change" else "unrelated_update",
                                         updated_frame=None,
                                         candidate_latency_ns=None, updated_frame_sha256=None,
                                         updated_region_sha256=None)
                initial_baseline_path = directory / "captures" / f"{measurement_id}-initial.png"
                initial_baseline_png_sha, initial_baseline_png_bytes = _write_new(
                    initial_baseline_path, png_bytes(baseline), 0o600
                )
                initial_baseline_image = {
                    "path": initial_baseline_path.as_posix(),
                    "png_sha256": initial_baseline_png_sha,
                    "bytes": initial_baseline_png_bytes,
                }

                def image_record(path: Path, digest: str, byte_count: int) -> dict[str, Any]:
                    return {"path": path.as_posix(), "png_sha256": digest, "bytes": byte_count}

                measurement_baseline_image = None
                measurement_baseline_path: Path | None = None
                measurement_baseline_frame = sample.baseline_frame
                if measurement_baseline_frame is not None:
                    if measurement_baseline_frame.rgb == baseline.rgb:
                        measurement_baseline_path = initial_baseline_path
                        measurement_baseline_image = image_record(
                            initial_baseline_path, initial_baseline_png_sha, initial_baseline_png_bytes
                        )
                    else:
                        measurement_baseline_path = directory / "captures" / f"{measurement_id}-baseline.png"
                        digest, byte_count = _write_new(
                            measurement_baseline_path, png_bytes(measurement_baseline_frame), 0o600
                        )
                        measurement_baseline_image = image_record(measurement_baseline_path, digest, byte_count)

                no_input_control_images = []
                control = sample.no_input_control
                if control is not None:
                    for index, frame in enumerate(control.frames, start=1):
                        path = directory / "captures" / f"{measurement_id}-no-input-{index:02d}.png"
                        digest, byte_count = _write_new(path, png_bytes(frame), 0o600)
                        no_input_control_images.append(
                            {
                                **image_record(path, digest, byte_count),
                                "frame_sha256": hashlib.sha256(frame.rgb).hexdigest(),
                                "sample_completed_monotonic_ns": control.sample_completed_monotonic_ns[index],
                            }
                        )
                updated_path = None
                updated_png_sha = None
                updated_png_bytes = None
                if (
                    sample.input_send_completed_monotonic_ns is not None
                    and sample.updated_frame is not None
                    and sample.rectangle_count > 0
                ):
                    updated_path = directory / "captures" / f"{measurement_id}-update.png"
                    updated_png_sha, updated_png_bytes = _write_new(updated_path, png_bytes(sample.updated_frame), 0o600)
                status = "awaiting_visual_confirmation" if sample.status == "candidate" else sample.status
                entry = {
                    "event": "l11_7_display_measurement",
                    "measurement": "rfb_key_event_send_to_complete_incremental_framebuffer_update_receive",
                    "measurement_id": measurement_id,
                    "phase": phase,
                    "phase_source": "pinned_data_pair" if extended else "operator_label",
                    "key": key_name,
                    "expected_change": expected_change,
                    "transition_profile": transition_profile,
                    "transition_profile_sha256": transition_profile_sha,
                    **sample.as_json(),
                    "status": status,
                    "latency_ns": None,
                    "formal_sample_eligible": False,
                    "visual_confirmation": "pending" if status == "awaiting_visual_confirmation" else None,
                    "initial_baseline_image": initial_baseline_image,
                    "baseline_image": measurement_baseline_image,
                    "no_input_control_images": no_input_control_images,
                    "updated_image": (
                        {
                            "path": updated_path.as_posix(),
                            "png_sha256": updated_png_sha,
                            "bytes": updated_png_bytes,
                        }
                        if updated_path is not None
                        else None
                    ),
                }
                if status != "awaiting_visual_confirmation":
                    entry["candidate_latency_ns"] = sample.candidate_latency_ns
                    entry["latency_ns"] = None
                display_latency_observations.append(entry)
                # A subsequent peer failure invalidates even confirmed samples.
                # Publish latency values only in the final run receipt.
                provisional = dict(entry, candidate_latency_ns=None, latency_ns=None)
                _safe_write_event(event_path, provisional)
                print(json.dumps(provisional, sort_keys=True))
                if status == "awaiting_visual_confirmation":
                    print(
                        f"inspect baseline={measurement_baseline_path.as_posix()} update={updated_path.as_posix()} "
                        f"for expected_change={expected_change} from key={key_name} in ROI={target_region}; "
                        f"then enter confirm-measurement {measurement_id} yes|no|unsure"
                    )
                if sample.status in ("quiet_timeout", "partial_update_timeout", "send_timeout"):
                    # A late framebuffer update could otherwise be mistaken for
                    # the next command's response. End the session, preserving
                    # an explicit missing sample and response-byte count.
                    raise RunnerError(
                        f"incremental RFB measurement ended with {sample.status}; "
                        "display latency is missing and the session cannot issue another request"
                    )
                if sample.status == "baseline_control_timeout" and rfb._framebuffer_update_request_pending:
                    raise RunnerError(
                        "no-input full-frame control did not complete; the unresolved request cannot be reissued"
                    )
                continue
            if action == "confirm-measurement" and len(pieces) == 3 and pieces[2].lower() in ("yes", "no", "unsure"):
                measurement_id = pieces[1]
                confirm_display_measurement(
                    display_latency_observations,
                    measurement_id,
                    decision=pieces[2].lower(),
                )
                entry = next(item for item in display_latency_observations if item["measurement_id"] == measurement_id)
                _safe_write_event(
                    event_path,
                    {
                        "event": "l11_7_visual_confirmation",
                        "measurement_id": measurement_id,
                        "decision": pieces[2].lower(),
                        "status": entry["status"],
                        "latency_ns": None,
                        "host_monotonic_seconds": now,
                    },
                )
                if extended:
                    tracker.focus_verified = entry["status"] == "observed"
                print(json.dumps({"measurement_id": measurement_id, "status": entry["status"], "latency_ns": None}, sort_keys=True))
                continue
            if action == "type" and len(pieces) == 2 and pieces[1].lower() in ("username", "password", "confirm"):
                field = pieces[1].lower()
                if login_flow:
                    tracker.check_field(field)
                value = hidden_input(f"{field} (hidden; ASCII): ", deadline)
                if not 1 <= len(value) <= 128 or not value.isascii() or any(not char.isprintable() for char in value):
                    raise RunnerError("credential text must be 1-128 printable ASCII characters")
                if not owned_loopback_listener(qemu_pid, RFB_PORT):
                    raise RunnerError("RFB listener ownership changed before credential input")
                typed_values.append(value)
                # Keep the withholding sentinel until the entire send succeeds.
                typed_values.append(None)
                for char in value:
                    if time.monotonic() >= deadline:
                        raise RunnerError("first-boot input deadline expired during credential input")
                    rfb.tap(ord(char), delay_seconds=0.05)
                typed_values.pop()
                tracker.text_entered(field)
                _safe_write_event(event_path, {"event": "credential_text_sent", "field": field, "character_count": len(value), "host_monotonic_seconds": now})
                continue
            if action == "submit" and len(pieces) == 2:
                context = pieces[1].lower()
                tracker.submit(context)
                if not owned_loopback_listener(qemu_pid, RFB_PORT):
                    raise RunnerError("RFB listener ownership changed before credential submission")
                if not login_flow or context != "unlock":
                    rfb.tap(KEYSYMS["enter"])
                    _safe_write_event(event_path, {"event": "credential_submit", "context": context, "host_monotonic_seconds": now})
                    print("credential_submission_sent; subsequent full-frame captures are enabled")
                    continue
                frame = _unlock_desktop(tracker, rfb, directory / "serial.raw.tmp", child, qemu_pid, deadline)
                label = "desktop"
                _safe_write_event(event_path, {"event": "credential_submit", "context": context,
                                               "host_monotonic_ns": tracker.sent_ns})
            elif action == "capture" and len(pieces) == 2:
                label = pieces[1].lower()
                if not tracker.can_capture(label) or (login_flow and label == "desktop"):
                    raise RunnerError(f"capture {label!r} is not allowed before required credential submission or UI stage")
                if not owned_loopback_listener(qemu_pid, RFB_PORT):
                    raise RunnerError("RFB listener ownership changed before framebuffer capture")
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise RunnerError("first-boot observation deadline expired before capture")
                frame = rfb.capture_full(timeout=min(15.0, remaining))
            elif action == "complete" and len(pieces) == 1:
                tracker.complete()
                return
            elif action == "abort" and len(pieces) == 1:
                raise RunnerError("operator aborted the first-boot observation")
            else:
                raise RunnerError("unsupported first-boot command")
            if login_flow:
                tracker.check_frame(label, frame)
                now = frame.completed_monotonic_ns / 1e9
                if label == "desktop":
                    print("credential_submission_sent; full Desktop received")
            index = len(captures) + 1
            entry = _capture_evidence_record(
                directory / "captures",
                label,
                frame,
                index=index,
                host_monotonic_seconds=now,
                state_only=login_flow and label == "boot_screen",
            )
            tracker.record_capture(label, image_sha256=entry.get("sha256"))
            del frame
            captures.append(entry)
            _safe_write_event(event_path, {"event": "frame_capture", **entry})
            if entry["image_saved"]:
                print(f"frame_saved label={label} path={entry['path']} sha256={entry['sha256']} size={entry['width']}x{entry['height']}")
            elif label == "boot_screen":
                print("initial_frame_observed image_saved=no")
            else:
                print(f"empty_form_observed label={label} complete_full_frame=yes image_saved=no size={entry['width']}x{entry['height']}")
            if label == "desktop":
                print("inspect this authenticated Desktop image, then run confirm-measurement-screen with its PNG SHA-256")
            continue
        raise RunnerError("first-boot observation deadline expired")
    finally:
        command_selector.close()


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    subparsers = parser.add_subparsers(dest="command", required=True)
    prepare_parser = subparsers.add_parser("prepare", help="verify and stage the fixed first-boot inputs without starting QEMU")
    prepare_parser.add_argument("--output-dir", type=Path, required=True)
    run_parser = subparsers.add_parser("run", help="run the operator-directed first-boot RFB observation after all start gates pass")
    run_parser.add_argument("--output-dir", type=Path, required=True)
    run_parser.add_argument("--receipt-sha256", required=True)
    run_parser.add_argument("--integration-receipt", type=Path, required=True)
    run_parser.add_argument("--integration-receipt-sha256", required=True)
    run_parser.add_argument("--authorize-start", action="store_true")
    run_parser.add_argument("--slot", type=int, required=True)
    run_parser.add_argument("--board-readback-sha256", required=True)
    run_parser.add_argument("--board", type=Path, default=DEFAULT_BOARD)
    run_parser.add_argument(
        "--language-screen-diagnostic",
        action="store_true",
        help="run only the credential-free initial/Down/Enter full-frame diagnostic; this is not product acceptance",
    )
    args = parser.parse_args()
    try:
        if args.command == "prepare":
            result = prepare(args.output_dir)
            print(json.dumps(result, sort_keys=True))
            return 0
        result = run_interactive(args)
        diagnostic = result.get("language_screen_diagnostic")
        diagnostic_completed = (
            isinstance(diagnostic, dict)
            and diagnostic.get("status") == "captured"
            and result.get("stop_reason") == "language_screen_diagnostic_complete"
            and result.get("child_runner_exit") == 0
            and isinstance(result.get("child_runner_result"), dict)
            and result["child_runner_result"].get("qemu_exit") == 0
            and result["child_runner_result"].get("operator_stopped") is True
            and result["child_runner_result"].get("timed_out") is False
            and result["child_runner_result"].get("cancelled") is False
            and result.get("qemu_child_reaped_by_runner") is True
            and result.get("serial_truncated") is False
            and result.get("failure_marker") is None
        )
        return 0 if result["status"] == "PASS" or diagnostic_completed else 1
    except (RunnerError, OSError, subprocess.SubprocessError) as error:
        print(f"product first-boot runner failed ({error.__class__.__name__}): {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
