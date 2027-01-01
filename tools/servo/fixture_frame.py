"""Validate the fixed pre-click RGBA frame from the trusted HTTPS fixture."""

import argparse
from pathlib import Path

WIDTH = 64
HEIGHT = 32
DEPTH = 4
HEADER = (
    f"P7\nWIDTH {WIDTH}\nHEIGHT {HEIGHT}\nDEPTH {DEPTH}\n"
    "MAXVAL 255\nTUPLTYPE RGB_ALPHA\nENDHDR\n"
).encode("ascii")


def validate_frame(path: Path) -> None:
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


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("frame", type=Path)
    args = parser.parse_args()
    try:
        validate_frame(args.frame)
    except (OSError, ValueError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
