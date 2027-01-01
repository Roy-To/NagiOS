"""Validate the trusted HTTPS fixture frame and its optional Albert preview."""

import argparse
from pathlib import Path

WIDTH = 64
HEIGHT = 32
DEPTH = 4
HEADER = (
    f"P7\nWIDTH {WIDTH}\nHEIGHT {HEIGHT}\nDEPTH {DEPTH}\n"
    "MAXVAL 255\nTUPLTYPE RGB_ALPHA\nENDHDR\n"
).encode("ascii")


PREVIEW_WIDTH = 320
PREVIEW_HEIGHT = 200
PREVIEW_PAGE_TOP = 62
PREVIEW_HEADER = f"P6\n{PREVIEW_WIDTH} {PREVIEW_HEIGHT}\n255\n".encode("ascii")


def validate_frame(path: Path) -> bytes:
    size = WIDTH * HEIGHT * DEPTH
    with path.open("rb") as source:
        if source.read(len(HEADER)) != HEADER:
            raise ValueError("expected a 64x32 RGBA PAM header")
        pixels = source.read(size + 1)
    if len(pixels) != size:
        raise ValueError(f"expected exactly {size} frame bytes")

    for x, expected in ((16, bytes((255, 0, 0, 255))), (48, bytes((0, 128, 0, 255)))):
        offset = (16 * WIDTH + x) * DEPTH
        if pixels[offset : offset + DEPTH] != expected:
            raise ValueError(f"fixture pixel at ({x}, 16) has the wrong RGBA value")
    return pixels


def validate_preview(path: Path, pixels: bytes) -> None:
    stride = PREVIEW_WIDTH * 3
    size = stride * PREVIEW_HEIGHT
    with path.open("rb") as source:
        if source.read(len(PREVIEW_HEADER)) != PREVIEW_HEADER:
            raise ValueError("expected a 320x200 RGB PPM header")
        preview = source.read(size + 1)
    if len(preview) != size:
        raise ValueError(f"expected exactly {size} preview bytes")

    rgb = bytes(component for index, component in enumerate(pixels) if index % DEPTH != 3)
    row_bytes = WIDTH * 3
    for row in range(HEIGHT):
        source_offset = row * row_bytes
        preview_offset = (PREVIEW_PAGE_TOP + row) * stride
        source_row = rgb[source_offset : source_offset + row_bytes]
        preview_row = preview[preview_offset : preview_offset + row_bytes]
        if source_row != preview_row:
            raise ValueError(f"Albert preview differs from the Servo frame in row {row}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("frame", type=Path)
    parser.add_argument("--albert-preview", type=Path)
    args = parser.parse_args()
    try:
        pixels = validate_frame(args.frame)
        if args.albert_preview:
            validate_preview(args.albert_preview, pixels)
    except (OSError, ValueError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
