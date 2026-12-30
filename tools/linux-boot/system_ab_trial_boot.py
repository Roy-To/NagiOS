"""Project the verified development selection into a private boot archive."""

from dataclasses import dataclass
import hashlib
import json

from boot_acceptance import _parse_newc_records
from build_main_image import SYSTEM_DOMAIN, _entry
from main_image_evidence import DIGEST
from system_ab_bundle import SYSTEM_ENTRY, verified_payload
from system_ab_update import BootPlan

TRIAL_ENTRY = "nagi-development-ab-selection"
READBACK_PREFIX = "NAGI_DEV_AB_C3_READBACK "


@dataclass(frozen=True)
class ProjectedTrialBoot:
    archive: bytes
    expected_readback: str | None


def prepare_trial_boot(plan: BootPlan, public_key: bytes, data_uuid: str) -> ProjectedTrialBoot:
    archive, readback = _project_initramfs(plan, public_key)
    return ProjectedTrialBoot(archive, None if readback is None else f"{readback} data_uuid={data_uuid}")


def build_trial_initramfs(plan: BootPlan, public_key: bytes) -> bytes:
    archive, _ = _project_initramfs(plan, public_key)
    return archive


def _project_initramfs(plan: BootPlan, public_key: bytes) -> tuple[bytes, str | None]:
    """Read only the archive selected by a locked, verified development boot plan."""
    original = (plan.system / "initramfs.cpio").read_bytes()
    if hashlib.sha256(original).hexdigest() != plan.initramfs_sha256:
        raise ValueError("the staged initramfs differs from the selected System receipt")
    _, entries = _parse_newc_records(original, retain_payloads={SYSTEM_ENTRY})
    if any(name == TRIAL_ENTRY for name, _, _ in entries):
        raise ValueError("the staged initramfs already contains a trial descriptor")
    if plan.attempt is not None and plan.attempt != plan.journal_attempt:
        raise ValueError("the active trial attempt differs from the journal attempt")
    if plan.journal_attempt is None:
        return original, None

    signed = next((payload for name, _, payload in entries if name == SYSTEM_ENTRY), None)
    if signed is None:
        raise ValueError("the staged initramfs is missing signed System metadata")
    payload = verified_payload(signed, SYSTEM_DOMAIN, public_key)
    try:
        digest = json.loads(payload)["system"]["sha256"]
    except (KeyError, TypeError, ValueError) as error:
        raise ValueError("invalid signed System image digest") from error
    if not isinstance(digest, str) or not DIGEST.fullmatch(digest):
        raise ValueError("invalid signed System image digest")
    mode = "trial" if plan.attempt is not None else "confirmed"
    descriptor = (
        "nagi-development-ab 1\n"
        f"system-sha256={digest}\n"
        f"journal-attempt={plan.journal_attempt}\n"
        f"mode={mode}\n"
    ).encode("ascii")

    # The strict parser has already verified the original header and padding.
    trailer = 0
    for _, fields, _ in entries[:-1]:
        trailer = (trailer + 110 + fields[11] + 3) & ~3
        trailer = (trailer + fields[6] + 3) & ~3
    inodes = {fields[0] for _, fields, _ in entries}
    inode = next(number for number in range(1, len(inodes) + 2) if number not in inodes)
    projected = bytearray(original[:trailer])
    _entry(projected, TRIAL_ENTRY, inode=inode, mode=0o100400, nlink=1, payload=descriptor)
    projected.extend(original[trailer:])
    readback = (f"{READBACK_PREFIX}system_sha256={digest} "
                f"journal_attempt={plan.journal_attempt} mode={mode}")
    return bytes(projected), readback
