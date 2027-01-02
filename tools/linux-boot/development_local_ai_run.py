#!/usr/bin/env python3
"""Preflight or record one E-4 development guest in the approved Actions workflow."""

import argparse
import fcntl
from functools import lru_cache
import hashlib
from io import StringIO
import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
from tempfile import TemporaryDirectory
import time
import tomllib

from boot_acceptance import _parse_newc_records
from development_local_ai_bundle import CPIO_DESCRIPTOR, CPIO_MOUNT, GENERATION, IMAGE_NAME
from main_image_evidence import evidence
from prepare_development_model_media import (
    DOMAIN, MAX_METADATA, MAX_RECEIPT, is_digest, make_preimage, read_bounded,
)
from run_main_image_flow import (
    FAILURE_MARKERS, Flow, Guest, home_footer_point, qemu_argv, query_block_devices, scrub_secret,
)
from task24_rfb_automatic import l9_surface_pixels

MAX_CPIO_BYTES = 128 * 1024 * 1024
MAX_CAPTURE_BYTES = 8 * 1024 * 1024
OOM = re.compile(r"out of memory|oom-kill|oom_reaper", re.I)
MEDIA_UNAVAILABLE = "NAGI_DEV_LOCAL_AI_MEDIA_UNAVAILABLE"
HOME_LIFECYCLE_LINE = re.compile(rb"^NAGI_DEV_LOCAL_AI ", re.MULTILINE)
REQUEST_NUMBER = r"([1-9][0-9]{0,19})"
REQUEST_FIELDS = rf" home_launch={REQUEST_NUMBER} attempt={REQUEST_NUMBER}"
HOME_TERMINAL = re.compile(
    r"^NAGI_DEV_LOCAL_AI owner=(answer_written|failed|cancelled)" + REQUEST_FIELDS + r"\r?\n",
    re.MULTILINE,
)
HOME_ACCEPTED = re.compile(
    r"^NAGI_DEV_LOCAL_AI owner=accepted" + REQUEST_FIELDS + r"\r?\n", re.MULTILINE,
)
HOME_WORKER_STARTED = re.compile(
    r"^NAGI_DEV_LOCAL_AI worker=started" + REQUEST_FIELDS
    + rf" worker_pid={REQUEST_NUMBER} media_generation={REQUEST_NUMBER}"
    + r" worker_file=engine-x86_64(?:-avx2)? worker_sha256=[0-9a-f]{64}\r?\n",
    re.MULTILINE,
)
HOME_FAILURE = re.compile(
    r"^NAGI_DEV_LOCAL_AI failure_stage=([a-z_]+)" + REQUEST_FIELDS
    + r"(?: worker_checkpoint=([a-z_]+))?\r?\n", re.MULTILINE,
)
FAILURE_STAGES = frozenset({
    "answer_validation", "completion_disconnected", "media_revalidation", "media_revalidation_deadline",
    "model_loading", "model_memory", "request_deadline", "session_revalidation",
    "worker_descriptors", "worker_executable", "worker_exchange", "worker_exchange_deadline",
    "worker_cleanup_identity", "worker_exited", "worker_identity", "worker_launch",
    "worker_launch_deadline", "worker_request",
})

WORKER_CHECKPOINTS = frozenset({"awaiting_worker_stage", "checking_model", "loading_model", "generating"})


class HomeRequestFailed(ValueError):
    def __init__(self, stage, worker_checkpoint=None):
        super().__init__("Home request failed")
        self.stage = stage
        self.worker_checkpoint = worker_checkpoint


HOME_CANVAS = b"\xf3\xf7\xf7"
HOME_TEXT = b"\x19\x25\x2b"
EMPTY_BODY = HOME_CANVAS * (304 * 86)
SYNTHETIC_QUESTION = "What color is a clear sky?"
JAPANESE_FIXED_QUESTION = "2たす3はいくつですか？"
HOME_FRAME_NAMES = ("question.ppm", "pending.ppm", "reply.ppm", "reply-stable.ppm")


def pinned_preimage(bundle, receipt, receipt_sha, models_lock):
    """Reconstruct the exact descriptor expected from the reviewed media receipt."""
    build = json.loads((bundle / "build.json").read_text())
    model = tomllib.loads(models_lock.read_text())["models"]["granite_4_2_3b"]
    raw = make_preimage(
        read_bounded(receipt / "readback.json", MAX_RECEIPT), receipt_sha,
        read_bounded(receipt / "geometry" / "system-boot-metadata.unsigned.json", MAX_METADATA),
        build["system.raw"], GENERATION, model["revision"], model["license_reference"],
    )
    if json.loads(raw[len(DOMAIN):])["model"]["file"] != {
        "sha256": model["sha256"], "size_bytes": model["size_bytes"],
    }:
        raise ValueError("development model payload differs from models.lock")
    return raw


def preflight(bundle, source, receipt_sha, expected_preimage):
    """Bind physical inputs and CPIO payload without asserting signature or guest acceptance."""
    for path in ("build.json", "kernel.bzImage", "initramfs.cpio", "system.raw", "data-template.raw"):
        if not stat.S_ISREG((bundle / path).lstat().st_mode):
            raise ValueError(f"expected an ordinary bundle file: {path}")
    build = json.loads((bundle / "build.json").read_text())
    if not is_digest(receipt_sha) or build.get("local_ai_receipt_sha256") != receipt_sha:
        raise ValueError("bundle development receipt SHA-256 differs")
    if not expected_preimage.startswith(DOMAIN):
        raise ValueError("expected a pinned development descriptor preimage")
    expected_payload = expected_preimage[len(DOMAIN):]
    identity = evidence(bundle, source)
    _, records = _parse_newc_records(
        read_bounded(bundle / "initramfs.cpio", MAX_CPIO_BYTES),
        retain_payloads={CPIO_DESCRIPTOR},
    )
    mount = next(((fields[1], data) for name, fields, data in records if name == CPIO_MOUNT), None)
    signed = next(((fields[1], data) for name, fields, data in records if name == CPIO_DESCRIPTOR), None)
    if (
        mount != (0o40755, b"") or signed is None or signed[0] != 0o100644
        or len(signed[1]) != len(expected_payload) + 64 or signed[1][:-64] != expected_payload
    ):
        raise ValueError("development CPIO descriptor or mount differs from the pinned input")
    descriptor = json.loads(expected_payload)
    if descriptor["system_image_sha256"] != identity["artifacts"]["system.raw"]:
        raise ValueError("development descriptor does not bind the running System")
    pinned_image = descriptor["image"]
    fd = os.open(bundle / IMAGE_NAME, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as image:
        info = os.fstat(image.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_size != pinned_image["size_bytes"]:
            raise ValueError("development media differs from the pinned file size or type")
        digest = hashlib.file_digest(image, "sha256").hexdigest()
    if digest != pinned_image["sha256"] or digest != build.get(IMAGE_NAME):
        raise ValueError("development media digest differs from the pinned input")
    return {
        **identity,
        "artifacts": {**identity["artifacts"], IMAGE_NAME: digest},
        "receipt_sha256": receipt_sha,
        "descriptor_sha256": hashlib.sha256(signed[1]).hexdigest(),
        "generation": descriptor["generation"],
        "model_sha256": descriptor["model"]["file"]["sha256"],
        "worker_sha256": {kind: worker["sha256"] for kind, worker in descriptor["workers"].items()},
        "guest_started": False,
    }


def development_argv(bundle):
    """Use the main reference guest with one extra raw disk after System and Data."""
    if "," in str(bundle):
        raise ValueError("bundle path cannot contain QEMU option separators")
    argv = qemu_argv(bundle)
    argv[argv.index("-accel") + 1] = "kvm"
    # Expose real CPU capabilities so the existing guest selector can choose AVX2 or baseline.
    argv[argv.index("-cpu") + 1] = "host"
    return [
        *argv,
        "-drive", f"if=none,file={bundle / IMAGE_NAME},format=raw,readonly=on,id=modeldisk",
        "-device", "virtio-blk-pci,drive=modeldisk",
    ]


def kvm_available():
    """Check the runner's KVM device without starting a VM."""
    try:
        with open("/dev/kvm", "r+b", buffering=0) as device:
            fd = device.fileno()
            # Linux KVM_GET_API_VERSION, _IO(KVMIO, 0x00).
            return stat.S_ISCHR(os.fstat(fd).st_mode) and fcntl.ioctl(fd, 0xAE00) == 12
    except OSError:
        return False


def require_boot_disks(devices, bundle, run):
    """Check the QMP response against the exact runtime disk configuration."""
    expected = {
        "systemdisk": (bundle / "system.raw", True),
        "datadisk": (run / "data.raw", False),
        "modeldisk": (bundle / IMAGE_NAME, True),
    }
    if not isinstance(devices, list):
        raise ValueError("QMP boot media response is not a device list")
    observed = set()
    for device in devices:
        if not isinstance(device, dict):
            raise ValueError("invalid QMP boot media entry")
        if "inserted" not in device:
            continue
        name, qdev, inserted = device.get("device"), device.get("qdev"), device["inserted"]
        if (not isinstance(name, str) or name not in expected or name in observed
                or not isinstance(qdev, str) or not qdev or not isinstance(inserted, dict)):
            raise ValueError("unexpected or duplicate boot media")
        path, readonly = expected[name]
        filename, backing_depth = inserted.get("file"), inserted.get("backing_file_depth")
        if (not isinstance(filename, str) or not filename
                or (run / filename).resolve() != path.resolve()
                or inserted.get("ro") is not readonly or inserted.get("drv") != "raw"
                or type(backing_depth) is not int or backing_depth != 0):
            raise ValueError(f"runtime {name} differs from the fixed boot disk")
        observed.add(name)
    if observed != set(expected):
        raise ValueError("missing fixed System, Data or model disk")
    return ["system", "data", "model"]


def require_lifecycle(serial, media_generation, worker_pins):
    """Require one admitted request, one reaped worker, and one delivered answer."""
    number = REQUEST_NUMBER
    request = REQUEST_FIELDS
    worker = request + rf" worker_pid={number}"
    profiles = {"engine-x86_64": "baseline", "engine-x86_64-avx2": "avx2"}
    records = {
        "owner=accepted": request,
        "worker=started": worker + rf" media_generation={number}"
        + r" worker_file=(engine-x86_64(?:-avx2)?) worker_sha256=([0-9a-f]{64})",
        "worker=reap_pending": worker,
        "worker=reaped": worker + r"(?: generated_tokens=([1-9]|[1-5][0-9]|6[0-4]))?",
        "owner=answer_written": request,
    }
    observed = {}
    prefix = "NAGI_DEV_LOCAL_AI "
    # Match the LF framing used by the live serial observer, retaining CRLF.
    for line in StringIO(serial, newline="\n"):
        if line.startswith(MEDIA_UNAVAILABLE):
            raise ValueError("guest rejected the development model media")
        if not line.startswith(prefix):
            continue
        event = line[len(prefix):].split(" ", 1)[0]
        if event not in records:
            # The failure receipt is public. Report only fixed event names.
            known_failure_events = {"owner=failed", "owner=cancelled"}
            label = event if event in known_failure_events else "unknown"
            if event.startswith("failure_stage="):
                label = "failure_stage"
            raise ValueError(f"unexpected development AI lifecycle event: {label}")
        if event in observed:
            raise ValueError(f"duplicate development AI lifecycle event: {event}")
        match = re.fullmatch(prefix + event + records[event] + r"\r?\n", line)
        if not match:
            raise ValueError("malformed development AI lifecycle event")
        observed[event] = (len(observed), match.groups())
    pending = observed.get("worker=reap_pending")
    started = observed.get("worker=started")
    if pending is not None and started is not None:
        if pending[0] <= started[0] or pending[1] != started[1][:3]:
            raise ValueError("development AI pending reap identity or sequence differs")
        if "worker=reaped" not in observed:
            raise ValueError("development AI worker reap remained pending")
    if records.keys() - {"worker=reap_pending"} - observed.keys():
        raise ValueError("missing development AI lifecycle event")
    admitted_at, admitted = observed["owner=accepted"]
    started_at, (launch, attempt, pid, generation, filename, digest) = observed["worker=started"]
    reaped_at, (*reaped, tokens) = observed["worker=reaped"]
    answered_at, answered = observed["owner=answer_written"]
    if (not (started_at < reaped_at < answered_at and admitted_at < answered_at)
            or admitted != (launch, attempt) or answered != admitted
            or tuple(reaped) != (launch, attempt, pid) or int(generation) != media_generation):
        raise ValueError("development AI lifecycle identity or sequence differs")
    if pending is not None and pending[0] >= reaped_at:
        raise ValueError("development AI pending reap identity or sequence differs")
    profile = profiles[filename]
    if worker_pins.get(profile) != digest:
        raise ValueError("the launched worker differs from its pinned CPU profile")
    return {"home_launch": int(launch), "attempt": int(attempt), "worker_pid": int(pid),
            "media_generation": int(generation), "worker_profile": profile, "worker_sha256": digest,
            "reap_was_pending": pending is not None,
            "generated_tokens": int(tokens) if tokens is not None else None}


@lru_cache(maxsize=2)
def _generated_glyph_table(name):
    font_path = Path(__file__).resolve().parents[2] / "user/nagi-init/src/font_japanese_generated.rs"
    source = font_path.read_text(encoding="utf-8")
    marker = f"const {name}:"
    start = source.index(marker)
    table_start = source.index("= &[", start) + len("= &[")
    table_end = source.index("\n];", table_start)
    table = source[table_start:table_end]
    entries = {}
    for code, rows_source in re.findall(
        r"\(\s*0x([0-9a-fA-F]+),\s*\[(.*?)\]\s*,?\s*\)", table, re.S,
    ):
        rows = tuple(int(value, 16) for value in re.findall(r"0x([0-9a-fA-F]+)", rows_source))
        if len(rows) != 9:
            raise ValueError("generated Home prompt glyph height differs")
        entries[int(code, 16)] = rows
    if not entries:
        raise ValueError("generated Home prompt font table is empty")
    return entries


@lru_cache(maxsize=4)
def expected_prompt_pixels(prompt):
    """Rasterize the fixed Home prompt with the checked-in shared app font."""
    ascii_glyphs = _generated_glyph_table("APP_SMALL_ASCII_GLYPHS_7X9")
    japanese_glyphs = _generated_glyph_table("JAPANESE_GLYPHS")
    glyphs = []
    width = 0
    for character in prompt:
        if ord(character) < 128:
            rows = ascii_glyphs.get(ord(character))
            glyph_width, advance = 7, 7
        else:
            rows = japanese_glyphs.get(ord(character))
            glyph_width, advance = 9, 10
        if rows is None:
            raise ValueError("fixed Home prompt contains an unavailable glyph")
        glyphs.append((rows, glyph_width, advance))
        width += advance
    if width > 296:
        raise ValueError("fixed Home prompt does not fit the visible field")

    pixels = bytearray(HOME_CANVAS * (296 * 9))
    x = 0
    for rows, glyph_width, advance in glyphs:
        for y, bits in enumerate(rows):
            for column in range(glyph_width):
                if bits & (1 << (glyph_width - 1 - column)):
                    offset = (y * 296 + x + column) * 3
                    pixels[offset:offset + 3] = HOME_TEXT
        x += advance
    return bytes(pixels)


def home_pixels(frame, *, question_required=True, expected_prompt=None):
    """Read the fixed light Home question form and its body."""
    border_color = b"\x4d\x5e\x65"
    pixel = l9_surface_pixels(frame)
    if pixel is None:
        raise ValueError("expected a centered Home screenshot")
    if (any(pixel(x, y) != border_color for x in range(8, 312) for y in (38, 56))
            or any(pixel(x, y) != border_color for x in (8, 311) for y in range(39, 56))):
        raise ValueError("question field is missing or clipped")

    def region(left, top, right, bottom):
        return b"".join(pixel(x, y) for y in range(top, bottom) for x in range(left, right))

    title = region(8, 7, 312, 16)
    prompt = region(12, 43, 308, 52)
    if expected_prompt is not None:
        if prompt != expected_prompt_pixels(expected_prompt):
            raise ValueError("fixed question differs from its complete expected rendering")
    elif question_required and not any(
        pixel(x, y) == HOME_TEXT for x in range(12, 308) for y in range(43, 52)
    ):
        raise ValueError("fixed question is not visible")
    # The footer is below this band at either supported child height.
    body = region(8, 66, 312, 152)
    if any(body[i:i + 3] not in (HOME_CANVAS, HOME_TEXT) for i in range(0, len(body), 3)):
        raise ValueError("unexpected pixels in the Home body region")
    return (title, prompt), body


def require_visible_home_change(question, pending, reply, stable_reply, *, expected_prompt=None):
    """Check the fixed light Home display; visual review still identifies the answer."""
    title_prompt, bodies = zip(*(
        home_pixels(frame, expected_prompt=expected_prompt)
        for frame in (question, pending, reply, stable_reply)
    ))
    if any(view != title_prompt[0] for view in title_prompt[1:]):
        raise ValueError("Home title or question changed between captures")
    blank_body, pending_body, reply_body, stable_body = bodies
    if blank_body != EMPTY_BODY or pending_body == EMPTY_BODY or reply_body in (EMPTY_BODY, pending_body):
        raise ValueError("reply body did not replace the pending display")
    if reply_body != stable_body:
        raise ValueError("reply body was not stable")
    return {
        "question_unchanged": True,
        "body_changed_after_pending": True,
        "body_stable": True,
        "human_visual_review_required": True,
    }


def guest_failed(serial):
    return any(marker in serial for marker in FAILURE_MARKERS) or OOM.search(serial) is not None


def require_healthy_home_guest(guest, context):
    if guest.process.poll() is not None:
        raise ValueError(f"guest exited {context}")
    lines = guest.lines()
    if guest_failed("\n".join(lines)):
        raise ValueError(f"guest failure {context}")
    if guest.process.poll() is not None:
        raise ValueError(f"guest exited {context}")
    return lines


def wait_home_capture(guest, accept, timeout=20):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        require_healthy_home_guest(guest, "during Home capture")
        frame = guest.ppm_frame()
        if accept(frame):
            require_healthy_home_guest(guest, "during Home capture")
            if time.monotonic() >= deadline:
                break
            return frame
        time.sleep(0.2)
    raise ValueError("Home capture did not reach the expected screen before the deadline")


def home_request_failure(serial, terminal):
    request = terminal.groups()[1:]
    accepted = list(HOME_ACCEPTED.finditer(serial, 0, terminal.start()))
    if len(accepted) != 1 or accepted[0].groups() != request:
        return HomeRequestFailed("unknown")
    markers = [
        marker for marker in HOME_FAILURE.finditer(serial, 0, terminal.start())
        if marker.groups()[1:3] == request
    ]
    stages = [marker.group(1) for marker in markers]
    if stages == ["worker_exited", "worker_cleanup_identity"]:
        markers = [markers[-1]]
    elif len(markers) != 1:
        return HomeRequestFailed("unknown")
    if markers[0].group(1) not in FAILURE_STAGES:
        return HomeRequestFailed("unknown")
    stage, _, _, worker_checkpoint = markers[0].groups()
    if stage not in {"worker_exited", "worker_exchange_deadline"} or worker_checkpoint not in WORKER_CHECKPOINTS:
        worker_checkpoint = None
    return HomeRequestFailed(stage, worker_checkpoint)


def observed_worker_start_matches_request(serial, terminals):
    if len(terminals) > 1:
        return False
    end = terminals[0].start() if terminals else len(serial)
    accepted = list(HOME_ACCEPTED.finditer(serial, 0, end))
    workers = list(HOME_WORKER_STARTED.finditer(serial, 0, end))
    # The worker may start before the owner logs acceptance.
    if len(accepted) != 1 or len(workers) != 1:
        return False
    request = accepted[0].groups()
    return workers[0].groups()[:2] == request and (
        not terminals or terminals[0].groups()[1:] == request
    )


def wait_home_answer(guest, timeout, *, before_submission=b"", timings=None, submitted_at=None):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if guest.process.poll() is not None:
            raise ValueError("guest exited while waiting for the Home answer")
        observed = read_bounded(guest.serial, MAX_CAPTURE_BYTES)
        if not observed.startswith(before_submission):
            raise ValueError("serial history changed after question submission")
        first_event = HOME_LIFECYCLE_LINE.search(observed)
        if first_event is not None and first_event.start() < len(before_submission):
            raise ValueError("Home request evidence preceded question submission")
        observed_at = time.monotonic() if timings is not None else None
        serial = observed.decode(errors="replace")
        if guest_failed(serial):
            raise ValueError("guest failure while waiting for the Home answer")
        # This recording submits one request, so a terminal rejection cannot
        # be followed by a successful response for a second request.
        terminals = list(HOME_TERMINAL.finditer(serial))
        outcomes = {record.group(1) for record in terminals}
        if timings is not None:
            if not observed_worker_start_matches_request(serial, terminals):
                timings["worker_started_observed_ms"] = None
            elif timings["worker_started_observed_ms"] is None:
                timings["worker_started_observed_ms"] = round((observed_at - submitted_at) * 1000)
        if "failed" in outcomes:
            if len(terminals) == 1:
                raise home_request_failure(serial, terminals[0])
            raise HomeRequestFailed("unknown")
        if "cancelled" in outcomes:
            raise ValueError("Home request cancelled")
        if "answer_written" in outcomes:
            if guest.process.poll() is not None:
                raise ValueError("guest exited while waiting for the Home answer")
            if time.monotonic() >= deadline:
                break
            if timings is not None:
                timings["answer_written_observed_ms"] = round((observed_at - submitted_at) * 1000)
            return observed
        time.sleep(0.2)
    raise ValueError("Home answer was not recorded before the deadline")


def question_form_matches(frame, compare, *, question_required=True, expected_prompt=None):
    try:
        title_prompt, body = home_pixels(
            frame, question_required=question_required, expected_prompt=expected_prompt,
        )
    except ValueError:
        return False
    return compare(title_prompt, body)


def question_controls(frame, height):
    pixel = l9_surface_pixels(frame)
    if pixel is None:
        return None
    return b"".join(pixel(x, y) for y in range(height - 17, height - 8) for x in range(8, 312))


def record_home(guest, flow, output, *, answer_timeout=180, timings=None):
    """Use the normal sign-in, Home tile and Home keys for exactly one synthetic question."""
    flow.register_and_unlock(guest)
    lines = require_healthy_home_guest(guest, "before opening Home")
    if any(line.startswith(MEDIA_UNAVAILABLE) for line in lines):
        raise ValueError("guest rejected the development model media")
    flow.opened_app(guest, "home", "home-opened", "Home opened", require_stable=True)
    _, footer_y = home_footer_point(guest.ppm_frame())
    height = footer_y + 10
    require_healthy_home_guest(guest, "before opening the Home question form")
    expected_prompt = JAPANESE_FIXED_QUESTION if flow.locale == "ja" else None
    if flow.locale == "ja":
        guest.keys("j")
    else:
        guest.keys("q")
        wait_home_capture(guest, lambda frame: question_form_matches(
            frame, lambda _, body: body == EMPTY_BODY, question_required=False,
        ))
        guest.type(SYNTHETIC_QUESTION)
    question = wait_home_capture(guest, lambda frame: question_form_matches(
        frame, lambda _, body: body == EMPTY_BODY,
        expected_prompt=expected_prompt,
    ))
    (output / "question.ppm").write_bytes(question)
    title_prompt, _ = home_pixels(question, expected_prompt=expected_prompt)
    ready_controls = question_controls(question, height)
    before_submission = read_bounded(guest.serial, MAX_CAPTURE_BYTES)
    if HOME_LIFECYCLE_LINE.search(before_submission):
        raise ValueError("Home request evidence preceded question submission")
    submitted_at = time.monotonic()
    guest.keys("ret")
    # The framebuffer and serial output are sampled independently. The owner
    # can write the answer while an already captured frame still shows pending.
    pending = wait_home_capture(guest, lambda frame: question_form_matches(
        frame, lambda identity, body: identity == title_prompt and body != EMPTY_BODY
        and question_controls(frame, height) != ready_controls,
        expected_prompt=expected_prompt,
    ))
    (output / "pending.ppm").write_bytes(pending)
    _, pending_body = home_pixels(pending, expected_prompt=expected_prompt)
    observed_serial = wait_home_answer(
        guest, answer_timeout, before_submission=before_submission,
        timings=timings, submitted_at=submitted_at,
    )

    def reply_visible(frame):
        return question_form_matches(frame, lambda identity, body: identity == title_prompt
                                     and body not in (EMPTY_BODY, pending_body)
                                     and question_controls(frame, height) == ready_controls,
                                     expected_prompt=expected_prompt)

    reply = wait_home_capture(guest, reply_visible)
    (output / "reply.ppm").write_bytes(reply)
    time.sleep(0.5)
    stable = wait_home_capture(guest, reply_visible)
    (output / "reply-stable.ppm").write_bytes(stable)
    require_visible_home_change(
        question, pending, reply, stable, expected_prompt=expected_prompt,
    )
    return observed_serial, {
        name: hashlib.sha256(frame).hexdigest()
        for name, frame in zip(HOME_FRAME_NAMES, (question, pending, reply, stable), strict=True)
    }


def inspect_recording(
    path, identity, *, question_locale=None, observed_serial=None, observed_frames=None,
):
    serial = read_bounded(path / "serial.log", MAX_CAPTURE_BYTES)
    if observed_serial is not None and not serial.startswith(observed_serial):
        raise ValueError("final serial does not preserve the observed Home answer")
    serial_text = serial.decode(errors="replace")
    if guest_failed(serial_text):
        raise ValueError("guest failure in final serial")
    frames = {name: read_bounded(path / name, MAX_CAPTURE_BYTES) for name in HOME_FRAME_NAMES}
    frame_digests = {name: hashlib.sha256(data).hexdigest() for name, data in frames.items()}
    if observed_frames is not None and frame_digests != observed_frames:
        raise ValueError("final Home frames differ from the observed capture")
    return {
        "lifecycle": require_lifecycle(serial_text, identity["generation"],
                                       identity["worker_sha256"]),
        "home": require_visible_home_change(
            *frames.values(),
            expected_prompt=JAPANESE_FIXED_QUESTION if question_locale == "ja" else None,
        ),
        "recording_sha256": {"serial.log": hashlib.sha256(serial).hexdigest(), **frame_digests},
    }


class DevelopmentGuest(Guest):
    def launch_argv(self, bundle):
        return development_argv(bundle)

    def keys(self, *names: str) -> None:
        for name in names:
            require_healthy_home_guest(self, "before E-4 keyboard input")
            super().keys(name)

    def click_pointer(self) -> None:
        require_healthy_home_guest(self, "before E-4 pointer click")
        super().click_pointer()


def require_actions_dispatch(source, environ):
    fixed = {
        "GITHUB_ACTIONS": "true",
        "RUNNER_OS": "Linux",
        "GITHUB_EVENT_NAME": "workflow_dispatch",
        "GITHUB_RUN_ATTEMPT": "1",
        "GITHUB_REF": "refs/heads/main",
        "GITHUB_SHA": source,
    }
    if any(environ.get(key) != value for key, value in fixed.items()):
        raise ValueError("the development recording requires a first-attempt Linux Actions dispatch on fixed main")


def require_original_data(inode, path):
    if not os.path.samestat(inode, path.lstat()):
        raise ValueError("the original Data copy was replaced")


def write_recording_receipt(output, result):
    with TemporaryDirectory(dir=output, prefix=".receipt-") as staging:
        receipt = Path(staging) / "result.json"
        receipt.write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
        receipt.replace(output / receipt.name)


def run_recording(bundle, output, identity, *, question_locale="en"):
    """Capture evidence from a fresh Data copy; the workflow owns launch approval."""
    require_actions_dispatch(identity["source"], os.environ)
    output.mkdir(mode=0o700)
    result = {
        **identity, "scope": "development_guest", "observations_complete": False,
        "question_locale": question_locale,
        "generated_tokens": None, "formal_e4_accepted": False,
        "guest_started": False, "accelerator": "kvm", "cpu": "host",
    }
    if not kvm_available():
        result["no_start_reason"] = "kvm_unavailable"
        write_recording_receipt(output, result)
        return result
    # Serial diagnostics expose worker start and the complete answer, not
    # elapsed model load or the first generated token. Keep those fields null.
    # The worker and answer times are host observations since question submission.
    timings = {
        "boot_media_check_ms": None, "worker_started_observed_ms": None,
        "model_load_ms": None, "first_token_ms": None, "answer_written_observed_ms": None,
    }
    result["timings_ms"] = timings
    flow = Flow(bundle, output, question_locale, pointer_launch=True, include_home=True,
                source=identity["source"])
    data = output / "data.raw"
    try:
        shutil.copyfile(bundle / "data-template.raw", data)
        with data.open("rb") as initial:
            inode = os.fstat(initial.fileno())
            if hashlib.file_digest(initial, "sha256").hexdigest() != identity["artifacts"]["data-template.raw"]:
                raise ValueError("initial Data copy differs from the verified template")
            require_original_data(inode, data)
            guest = DevelopmentGuest(bundle, output, 1)
            result["guest_started"] = True
            capture_completed = False
            try:
                media_started_at = time.monotonic()
                boot_media = require_boot_disks(query_block_devices(guest.socket), bundle, output)
                require_original_data(inode, data)
                result["boot_media"] = boot_media
                timings["boot_media_check_ms"] = round((time.monotonic() - media_started_at) * 1000)
                observed_serial, observed_frames = record_home(guest, flow, output, timings=timings)
                capture_completed = True
            finally:
                try:
                    result["qemu_clean_stop"] = guest.stop() is True
                except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as cleanup_error:
                    result["guest_cleanup_error_type"] = type(cleanup_error).__name__
                    if capture_completed:
                        raise
                finally:
                    returncode = guest.process.returncode
                    if type(returncode) is int:
                        result["qemu_returncode"] = returncode
            if result.get("qemu_returncode") != 0:
                raise ValueError("QEMU did not exit successfully after the recording")
            if not result["qemu_clean_stop"]:
                raise ValueError("QEMU exited without a witnessed QMP quit after the recording")
            require_original_data(inode, data)
        result["recording"] = inspect_recording(
            output, identity, question_locale=question_locale,
            observed_serial=observed_serial, observed_frames=observed_frames,
        )
        result["generated_tokens"] = result["recording"]["lifecycle"]["generated_tokens"]
        if result["generated_tokens"] is None:
            raise ValueError("no generated token count was observed for the reaped request")
        result["observations_complete"] = True
    except HomeRequestFailed as error:
        result["error"] = str(error)
        result["request_failure_stage"] = error.stage
        if error.worker_checkpoint is not None:
            result["last_worker_checkpoint"] = error.worker_checkpoint
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
        result["error"] = str(error)
    finally:
        data.unlink(missing_ok=True)
        if scrub_secret(output, flow.password):
            result["observations_complete"] = False
            result["generated_tokens"] = None
            result.pop("recording", None)
            result.pop("request_failure_stage", None)
            result.pop("last_worker_checkpoint", None)
            result["error"] = "the synthetic sign-in password was found in the recording"
        write_recording_receipt(output, result)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("--source", required=True)
    parser.add_argument("--media-receipt", type=Path, required=True)
    parser.add_argument("--media-receipt-sha256", required=True)
    parser.add_argument("--models-lock", type=Path, required=True)
    parser.add_argument("--question-locale", choices=("en", "ja"), default="en",
                        help="development Home locale and its fixed question")
    recording = parser.add_mutually_exclusive_group()
    recording.add_argument("--inspect-recording", type=Path,
                           help="read existing serial and four Home screenshots without starting QEMU")
    recording.add_argument("--run-recording", type=Path, metavar="NEW_OUTPUT",
                           help="record evidence in a first-attempt Linux Actions main dispatch")
    args = parser.parse_args()
    bundle = args.bundle.resolve()
    try:
        expected = pinned_preimage(bundle, args.media_receipt, args.media_receipt_sha256, args.models_lock)
        result = preflight(bundle, args.source, args.media_receipt_sha256, expected)
        development_argv(bundle)
        if args.inspect_recording is not None:
            result["recording"] = inspect_recording(
                args.inspect_recording, result, question_locale=args.question_locale,
            )
        elif args.run_recording is not None:
            result = run_recording(bundle, args.run_recording.resolve(), result,
                                   question_locale=args.question_locale)
        else:
            result["question_locale"] = args.question_locale
    except (OSError, ValueError, KeyError, TypeError) as error:
        parser.error(str(error))
    print(json.dumps(result, indent=2))
    if args.run_recording is not None and not result["observations_complete"]:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
