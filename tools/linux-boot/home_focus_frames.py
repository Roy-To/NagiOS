"""Exact Home and Profile Settings witnesses for the development focus cycle."""

from functools import cache
from pathlib import Path
import re

from task24_rfb_automatic import l9_surface_pixels

HOME_CANVAS = bytes((243, 247, 247))
REPOSITORY_ROOT = Path(__file__).resolve().parents[2]
SYSTEM_FONT_SOURCE = REPOSITORY_ROOT / "user/nagi-init/src/font.rs"

# Bit 0 is the leftmost pixel, matching the coordinates at each draw call.
# Home uses the app-small font. Settings uses the PID 1 Painter font.
HOME_TITLE = {
    "en": (28, (  # Home
        0x0, 0x12, 0x13,
        0xcfc313, 0x16ac59f, 0x1eac493,
        0x6ac593, 0x1cac713, 0x0,
    )),
    "ja": (30, (  # ホーム
        0x0, 0x0, 0x1000010,
        0x8000fe, 0x800010, 0x483f854,
        0x4c00096, 0xe400092, 0xbe00018,
    )),
}
@cache
def focus_label_text(locale: str, enabled: bool) -> str:
    """Read the exact localized label that the Settings app paints."""
    if locale not in ("en", "ja"):
        raise ValueError(f"unsupported focus label locale: {locale}")
    catalog = "en-US" if locale == "en" else "ja-JP"
    key = "settings.profile.notification-focus-on" if enabled else "settings.profile.notification-focus-off"
    path = REPOSITORY_ROOT / f"user/nagi-localization/locales/{catalog}.lang"
    for line in path.read_text(encoding="utf-8").splitlines():
        if line.startswith(f"{key}="):
            return line[len(key) + 1:]
    raise ValueError(f"missing localized focus label: {catalog} {key}")


@cache
def _focus_glyphs():
    """Use generated glyphs plus the exact legacy ASCII cells drawn by PID 1."""
    # Import lazily: home_search_frames imports run_main_image_flow, which imports
    # this module. Runtime calls happen after both modules finish loading.
    from home_search_frames import load_glyphs

    glyphs = dict(load_glyphs())
    source = SYSTEM_FONT_SOURCE.read_text(encoding="utf-8")
    table_start = source.index("static NAGI_FONT_GLYPHS:")
    table_end = source.index("];", table_start)
    table = source[table_start:table_end]
    for match in re.finditer(r"\[b'(.)',\s*((?:0x[0-9a-f]+,?\s*){7})\]", table):
        character = match.group(1)
        rows = tuple(int(value, 16) for value in re.findall(r"0x[0-9a-f]+", match.group(2)))
        if len(rows) != 7 or any(row >= 1 << 6 for row in rows):
            raise ValueError(f"invalid PID 1 ASCII glyph: {character!r}")
        glyphs[character] = (6, 7, rows + (0, 0))
    return glyphs


@cache
def focus_label_bitmap(locale: str, enabled: bool) -> tuple[int, tuple[int, ...]]:
    """Rasterize the localized Settings label with PID 1's checked glyph data."""
    from home_search_frames import text_pixels

    width, ink = text_pixels(_focus_glyphs(), focus_label_text(locale, enabled))
    rows = tuple(
        sum(1 << x for x in range(width) if (x, y) in ink)
        for y in range(9)
    )
    return width, rows


def matches_bitmap(pixel, left, top, bitmap, ink, background, *, room=None):
    width, rows = bitmap
    return all(
        pixel(left + x, top + y) == (ink if row & (1 << x) else background)
        for y, row in enumerate(rows) for x in range(width if room is None else room)
    )


def has_home_title(frame: bytes, locale: str) -> bool:
    pixel = l9_surface_pixels(frame)
    return pixel is not None and matches_bitmap(
        pixel, 8, 7, HOME_TITLE[locale], bytes((25, 37, 43)), HOME_CANVAS, room=56,
    )


def has_focus_setting(frame: bytes, locale: str, enabled: bool) -> bool:
    pixel = l9_surface_pixels(frame)
    expected = focus_label_bitmap(locale, enabled)
    # Include the entire longer label; "On" cannot match a truncated "Off".
    room = max(focus_label_bitmap(locale, state)[0] for state in (True, False))
    return pixel is not None and pixel(315, 4) == bytes((11, 17, 26)) and matches_bitmap(
        pixel, 14, 68, expected, bytes((237, 243, 246)), bytes((28, 39, 52)), room=room,
    )
