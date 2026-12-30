#!/usr/bin/env python3
"""Inspect the fixed inputs for one E-4 development guest before starting QEMU."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import tomllib

from boot_acceptance import _parse_newc_records
from development_local_ai_bundle import CPIO_DESCRIPTOR, CPIO_MOUNT, GENERATION, IMAGE_NAME
from main_image_evidence import evidence
from prepare_development_model_media import (
    DOMAIN, MAX_METADATA, MAX_RECEIPT, is_digest, make_preimage, read_bounded,
)
from run_main_image_flow import qemu_argv
from task24_rfb_automatic import l9_surface_pixels

MAX_CPIO_BYTES = 128 * 1024 * 1024
MAX_CAPTURE_BYTES = 8 * 1024 * 1024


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
    return [
        *qemu_argv(bundle),
        "-drive", f"if=none,file={bundle / IMAGE_NAME},format=raw,readonly=on,id=modeldisk",
        "-device", "virtio-blk-pci,drive=modeldisk",
    ]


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


def require_lifecycle(serial, media_generation):
    """Require one admitted request, one reaped worker, and one delivered answer."""
    number = r"([1-9][0-9]{0,19})"
    request = rf" home_launch={number} attempt={number}"
    worker = request + rf" worker_pid={number}"
    records = {
        "owner=accepted": request,
        "worker=started": worker + rf" media_generation={number}",
        "worker=reaped": worker,
        "owner=answer_written": request,
    }
    observed = {}
    prefix = "NAGI_DEV_LOCAL_AI "
    for line in serial.splitlines(keepends=True):
        if line.startswith("NAGI_DEV_LOCAL_AI_MEDIA_UNAVAILABLE"):
            raise ValueError("guest rejected the development model media")
        if not line.startswith(prefix):
            continue
        event = line[len(prefix):].split(" ", 1)[0]
        if event not in records or event in observed:
            raise ValueError("unexpected or duplicate development AI lifecycle event")
        match = re.fullmatch(prefix + event + records[event] + r"\r?\n", line)
        if not match:
            raise ValueError("malformed development AI lifecycle event")
        observed[event] = (len(observed), tuple(map(int, match.groups())))
    if observed.keys() != records.keys():
        raise ValueError("missing development AI lifecycle event")
    admitted_at, admitted = observed["owner=accepted"]
    started_at, (launch, attempt, pid, generation) = observed["worker=started"]
    reaped_at, reaped = observed["worker=reaped"]
    answered_at, answered = observed["owner=answer_written"]
    if (not (started_at < reaped_at < answered_at and admitted_at < answered_at)
            or admitted != (launch, attempt) or answered != admitted
            or reaped != (launch, attempt, pid) or generation != media_generation):
        raise ValueError("development AI lifecycle identity or sequence differs")
    return {"home_launch": launch, "attempt": attempt, "worker_pid": pid,
            "media_generation": generation}


def require_visible_home_change(question, pending, reply, stable_reply):
    """Check the fixed light Home display; visual review still identifies the answer."""
    title_prompt, bodies = [], []
    border_color = b"\x4d\x5e\x65"
    text_color = b"\x19\x25\x2b"
    canvas_color = b"\xf3\xf7\xf7"

    def region(pixel, left, top, right, bottom):
        return b"".join(pixel(x, y) for y in range(top, bottom) for x in range(left, right))

    for frame in (question, pending, reply, stable_reply):
        pixel = l9_surface_pixels(frame)
        if pixel is None:
            raise ValueError("expected a centered Home screenshot")
        if (any(pixel(x, y) != border_color for x in range(8, 312) for y in (38, 56))
                or any(pixel(x, y) != border_color for x in (8, 311) for y in range(39, 56))):
            raise ValueError("question field is missing or clipped")
        title = region(pixel, 8, 7, 312, 16)
        prompt = region(pixel, 12, 43, 308, 52)
        if not any(pixel(x, y) == text_color for x in range(12, 308) for y in range(43, 52)):
            raise ValueError("fixed question is not visible")
        title_prompt.append((title, prompt))
        # 176 is the smaller supported child height. Its footer starts below
        # this band, so a notification or footer change cannot count as a reply.
        body = region(pixel, 8, 66, 312, 152)
        if any(body[i:i + 3] not in (canvas_color, text_color) for i in range(0, len(body), 3)):
            raise ValueError("unexpected pixels in the Home body region")
        bodies.append(body)
    if any(view != title_prompt[0] for view in title_prompt[1:]):
        raise ValueError("Home title or question changed between captures")
    blank_body, pending_body, reply_body, stable_body = bodies
    canvas = canvas_color * (304 * 86)
    if blank_body != canvas or pending_body == canvas or reply_body in (canvas, pending_body):
        raise ValueError("reply body did not replace the pending display")
    if reply_body != stable_body:
        raise ValueError("reply body was not stable")
    return {
        "question_unchanged": True,
        "body_changed_after_pending": True,
        "body_stable": True,
        "human_visual_review_required": True,
    }


def inspect_recording(path, generation):
    serial = read_bounded(path / "serial.log", MAX_CAPTURE_BYTES)
    names = ("question.ppm", "pending.ppm", "reply.ppm", "reply-stable.ppm")
    frames = {name: read_bounded(path / name, MAX_CAPTURE_BYTES) for name in names}
    return {
        "lifecycle": require_lifecycle(serial.decode(errors="replace"), generation),
        "home": require_visible_home_change(*frames.values()),
        "recording_sha256": {name: hashlib.sha256(data).hexdigest()
                             for name, data in {"serial.log": serial, **frames}.items()},
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("--source", required=True)
    parser.add_argument("--media-receipt", type=Path, required=True)
    parser.add_argument("--media-receipt-sha256", required=True)
    parser.add_argument("--models-lock", type=Path, required=True)
    parser.add_argument("--inspect-recording", type=Path,
                        help="read existing serial and four Home screenshots without starting QEMU")
    args = parser.parse_args()
    bundle = args.bundle.resolve()
    try:
        expected = pinned_preimage(bundle, args.media_receipt, args.media_receipt_sha256, args.models_lock)
        result = preflight(bundle, args.source, args.media_receipt_sha256, expected)
        development_argv(bundle)
        if args.inspect_recording is not None:
            result["recording"] = inspect_recording(args.inspect_recording, result["generation"])
    except (OSError, ValueError, KeyError, TypeError) as error:
        parser.error(str(error))
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
