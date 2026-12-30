"""Exact Home and Profile Settings witnesses for the development focus cycle."""

from task24_rfb_automatic import l9_surface_pixels

HOME_CANVAS = bytes((243, 247, 247))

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
FOCUS_LABEL = {
    ("en", False): (105, (  # Focus mode: Off
        0x3060e00000100000000000001f, 0x811100107101c6c01e2238701, 0x8111001089622540012244881,
        0x3c7910000f99225400e220488f, 0x8111001009122540102204881, 0x8111001089122540103244881,
        0x810e000071e1c4400f2c38701, 0x0, 0x0,
    )),
    ("en", True): (98, (  # Focus mode: On
        0xe00000100000000000001f, 0x69100107101c6c01e2238701, 0x991001089622540012244881,
        0x8910000f99225400e220488f, 0x891001009122540102204881, 0x891001089122540103244881,
        0x88e000071e1c4400f2c38701, 0x0, 0x0,
    )),
    ("ja", False): (94, (  # 通知しない: いいえ
        0x0, 0x10000000000800, 0x380000000100002004388f2,
        0x10842000042178042b870, 0x7c308c20010c221004294e8, 0x3020882001082090042fcff,
        0x182088200008209804290fc, 0x3c258960000961e8842b0ac, 0xe60300c00000c2a06c3c88e,
    )),
    ("ja", True): (84, (  # 通知しない: はい
        0x0, 0x10000000000800, 0x4200100002004388f2,
        0x108c2000042178042b870, 0x308720010c221004294e8, 0x20842001082090042fcff,
        0x2084200008209804290fc, 0x258de0000961e8842b0ac, 0x307a00000c2a06c3c88e,
    )),
}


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
    expected = FOCUS_LABEL[locale, enabled]
    # Include the entire longer label; "On" cannot match a truncated "Off".
    room = max(FOCUS_LABEL[locale, state][0] for state in (True, False))
    return pixel is not None and pixel(315, 4) == bytes((11, 17, 26)) and matches_bitmap(
        pixel, 14, 68, expected, bytes((237, 243, 246)), bytes((28, 39, 52)), room=room,
    )
