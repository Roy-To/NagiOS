#!/usr/bin/env python3
"""Extract only the reviewed E-4 media files from a fixed Actions artifact."""

import argparse
import hashlib
import shutil
import stat
import zipfile
from pathlib import Path

from prepare_development_model_media import MAX_METADATA, MAX_RECEIPT, is_digest
from fresh_output_directory import format_output_error, fresh_output_directory

MAX_MODEL_DISK = 3 * 1024**3
EXPECTED = {
    "readback.json": MAX_RECEIPT,
    "geometry/system-boot-metadata.unsigned.json": MAX_METADATA,
    "geometry/system.raw": MAX_MODEL_DISK,
}


def extract(archive, destination, archive_sha, receipt_sha):
    if not is_digest(archive_sha) or not is_digest(receipt_sha):
        raise ValueError("expected fixed artifact and receipt SHA-256 digests")
    with archive.open("rb") as source:
        if hashlib.file_digest(source, "sha256").hexdigest() != archive_sha:
            raise ValueError("artifact differs from the reviewed archive")
        with zipfile.ZipFile(source) as package:
            entries = package.infolist()
            files = {entry.filename: entry for entry in entries}
            if files.keys() != EXPECTED.keys() or len(entries) != len(EXPECTED):
                raise ValueError("expected only the three fixed media artifact files")
            for name, entry in files.items():
                mode = stat.S_IFMT(entry.external_attr >> 16)
                if mode not in (0, stat.S_IFREG) or not 0 < entry.file_size <= EXPECTED[name]:
                    raise ValueError("invalid media artifact file type or length")
            receipt = package.read(files["readback.json"])
            if hashlib.sha256(receipt).hexdigest() != receipt_sha:
                raise ValueError("receipt differs from the reviewed media input")
            with fresh_output_directory(destination) as destination:
                (destination / "geometry").mkdir()
                for name, entry in files.items():
                    with package.open(entry) as payload, (destination / name).open("xb") as output:
                        shutil.copyfileobj(payload, output, length=1024 * 1024)
                        if output.tell() != entry.file_size:
                            raise ValueError("incomplete media artifact")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("destination", type=Path)
    parser.add_argument("--archive-sha256", required=True)
    parser.add_argument("--receipt-sha256", required=True)
    args = parser.parse_args()
    try:
        extract(args.archive, args.destination, args.archive_sha256, args.receipt_sha256)
    except (OSError, ValueError, zipfile.BadZipFile) as error:
        parser.error(format_output_error(error))


if __name__ == "__main__":
    main()
