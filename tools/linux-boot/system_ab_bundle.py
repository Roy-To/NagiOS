"""Verify a pinned System bundle for the Linux development A/B runner."""

from contextlib import contextmanager
import errno
import hashlib
import json
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

from boot_acceptance import _parse_newc_records
from build_main_image import SELECTION_DOMAIN, SYSTEM_DOMAIN
from main_image_evidence import evidence
from release_signing import SPKI_PREFIX
from release_system_image import verify_image


SYSTEM_ENTRY = "nagi-system-boot-metadata.signed"
DATA_ENTRY = "nagi-data-selection.signed"
SIGNATURE_BYTES = 64


@contextmanager
def classify_media_read_errors():
    try:
        yield
    except OSError as exc:
        if exc.errno != errno.EIO:
            raise
        raise ValueError("cannot verify staged System bundle") from exc


def verified_payload(record: bytes, domain: bytes, public_key: bytes) -> bytes:
    if len(record) <= SIGNATURE_BYTES or len(public_key) != 32:
        raise ValueError("invalid signed boot input")
    payload, signature = record[:-SIGNATURE_BYTES], record[-SIGNATURE_BYTES:]
    with TemporaryDirectory(prefix="minagi-ab-verify-") as folder:
        directory = Path(folder)
        key = directory / "key.der"
        message = directory / "message"
        detached = directory / "signature"
        key.write_bytes(SPKI_PREFIX + public_key)
        message.write_bytes(domain + payload)
        detached.write_bytes(signature)
        result = subprocess.run(
            ["openssl", "pkeyutl", "-verify", "-pubin", "-keyform", "DER", "-inkey", key,
             "-rawin", "-in", message, "-sigfile", detached],
            capture_output=True, timeout=20,
        )
    if result.returncode != 0:
        raise ValueError("signature did not verify against the development trust anchor")
    return payload


def verify_bundle(
    directory: Path, identity: object, public_key: bytes, expected_data_selection: bytes
) -> str:
    """Require an independently pinned identity and return its selection digest."""
    source = identity.get("source") if isinstance(identity, dict) else None
    if not isinstance(source, str):
        raise ValueError("invalid System identity source")
    with classify_media_read_errors():
        if evidence(directory, source) != identity:
            raise ValueError("bundle differs from the fixed System identity")
        archive = (directory / "initramfs.cpio").read_bytes()
    _, records = _parse_newc_records(archive, retain_payloads={SYSTEM_ENTRY, DATA_ENTRY})
    metadata = [data for name, _, data in records if name == SYSTEM_ENTRY]
    selection = [data for name, _, data in records if name == DATA_ENTRY]
    if len(metadata) != 1 or len(selection) != 1:
        raise ValueError("expected one signed System metadata and one signed Data selection")
    system_metadata = verified_payload(metadata[0], SYSTEM_DOMAIN, public_key)
    data_selection = verified_payload(selection[0], SELECTION_DOMAIN, public_key)
    if data_selection != expected_data_selection:
        raise ValueError("bundle does not select the same Data")
    with classify_media_read_errors():
        verify_image(directory / "system.raw", system_metadata)
    return hashlib.sha256(json.dumps(identity, sort_keys=True).encode()).hexdigest()
