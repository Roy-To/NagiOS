"""Recognize fixed synthetic Home Search rows in a development PPM capture."""

from functools import cache
import hashlib
from pathlib import Path
import re
import tempfile

from home_search_fixture import (
    DIRECTORY, NOTE_TITLE, QUERY, SECOND_PROFILE_NOTE_TITLE, SECOND_PROFILE_QUERY,
)
from run_main_image_flow import FlowError, Guest
from run_main_image_scenarios import require_home_search_input_health
from task24_rfb_automatic import l9_surface_pixels


FONT_SOURCE = Path(__file__).resolve().parents[2] / "user/nagi-init/src/font_japanese_generated.rs"
CANVAS = bytes((243, 247, 247))
SURFACE = bytes((255, 255, 255))
PRIMARY = bytes((25, 37, 43))
SECONDARY = bytes((77, 94, 101))
FOCUS = bytes((0, 116, 108))
DANGER = bytes((174, 48, 58))
LABELS = {
    "en": ("Search", "No matching results.", "results", "Everything", "Files", "Notes"),
    "ja": ("検索", "一致する結果はありません。", "件", "全て", "ファイル", "メモ"),
}
ISSUE_LABELS = {
    "en": ("(incomplete)", "Could not get results."),
    "ja": ("(未完了)", "結果を読み込めませんでした。"),
}
FIXTURE_COUNTS = ((0, 0), (0, 1), (2, 0), (2, 1))

PROFILE_SEARCHES = {
    "a_own": ("a", "a"),
    "b_own": ("b", "b"),
    "a_sees_b": ("a", "b"),
    "b_sees_a": ("b", "a"),
}

SEARCH_STATES = {
    "initial": {"files": 0, "notes": 0},
    "notes_enabled": {"files": 0, "notes": 1},
    "both_enabled": {"files": 2, "notes": 1},
    "files_revoked": {"files": 0, "notes": 1},
    "notes_revoked": {"files": 2, "notes": 0},
    "after_relogin": {"files": 0, "notes": 0},
    "other_profile_initial": {"files": 0, "notes": 0},
}

@cache
def load_glyphs():
    """Read the fixed source revision's generated app bitmap tables."""
    source = FONT_SOURCE.read_text(encoding="utf-8")
    glyphs = {}
    for name, width, advance, height in (
        ("JAPANESE_GLYPHS", 9, 10, 9),
        ("ASCII_FALLBACK_GLYPHS", 6, 7, 7),
        ("APP_SMALL_ASCII_GLYPHS_7X9", 7, 7, 9),
    ):
        table = source.split(f"const {name}:", 1)[1].split("= &[", 1)[1].split("];", 1)[0]
        entries = re.findall(r"\(\s*(0x[0-9a-f]+),\s*\[([\s,0-9a-fx]+)\],?\s*\)", table)
        if not entries:
            raise ValueError(f"empty generated glyph table: {name}")
        for code, bitmap in entries:
            rows = tuple(int(value, 16) for value in bitmap.split(",") if value.strip())
            if len(rows) != height or any(row >= 1 << width for row in rows):
                raise ValueError(f"invalid generated glyph: {name} {code}")
            glyphs[chr(int(code, 16))] = (width, advance, rows)
    return glyphs


def text_pixels(glyphs, text):
    left = 0
    ink = set()
    for character in text:
        width, advance, rows = glyphs[character]
        for y, bits in enumerate(rows):
            for x in range(width):
                if bits & (1 << (width - x - 1)):
                    ink.add((left + x, y))
        left += advance
    return left, ink


def matches_text(pixel, glyphs, x, y, label, color, *, room=None, caret=False):
    width, ink = text_pixels(glyphs, label)
    if caret:
        ink.update((width, row) for row in range(9))
        width += 1
    room = width if room is None else room
    if width > room:
        return False
    return all(
        pixel(x + dx, y + dy) in ((color,) if (dx, dy) in ink else (CANVAS, SURFACE))
        for dy in range(9) for dx in range(room)
    )


def fixture_rows_visible(
    frame: bytes, locale: str, files: int, notes: int, *, unavailable: tuple[str, ...] = ()
) -> bool:
    """Check the query, unfiltered result count and all visible fixture rows."""
    return fixture_row_targets(frame, locale, files, notes, unavailable=unavailable) is not None


def fixture_row_targets(
    frame: bytes, locale: str, files: int, notes: int, *,
    unavailable: tuple[str, ...] = (), query: str = QUERY
) -> dict[str, tuple[int, int]] | None:
    """Return fixture title to surface coordinate, or None for an invalid frame.

    An empty mapping is a valid frame with zero matching rows. Use coordinates
    only for the same visible result state.

    Only the standard 320×200 field-focused layout is covered. An empty frame
    can be drawn while the resource request is still in flight. Denied and
    failed providers use the same issue labels. The caller must independently
    establish settlement and authorization before recording absent resources.
    """
    if locale not in LABELS or (files, notes) not in FIXTURE_COUNTS:
        return None
    if query not in (QUERY, SECOND_PROFILE_QUERY) or (query == SECOND_PROFILE_QUERY and files):
        return None
    sources_without_rows = {
        source for source, count in (("files", files), ("notes", notes)) if count == 0
    }
    if len(unavailable) != len(set(unavailable)) or set(unavailable) - sources_without_rows:
        return None
    pixel = l9_surface_pixels(frame)
    if pixel is None:
        return None
    glyphs = load_glyphs()
    title, empty, results, everything, file_label, note_label = LABELS[locale]
    count = files + notes
    status = f"{count} {results}" if count else empty
    incomplete, provider_failure = ISSUE_LABELS[locale]
    if unavailable:
        status += f" {incomplete}"
    if not (
        pixel(8, 20) == pixel(311, 37) == FOCUS
        and pixel(0, 199) == pixel(319, 199) == CANVAS
        and matches_text(pixel, glyphs, 8, 7, title, PRIMARY, room=304)
        and matches_text(pixel, glyphs, 13, 25, query, PRIMARY, room=294, caret=True)
        and matches_text(pixel, glyphs, 8, 42, status, SECONDARY, room=304)
    ):
        return None

    expected = {}
    if files:
        expected.update({f"{QUERY}.txt": file_label, DIRECTORY: file_label})
    if notes:
        expected[SECOND_PROFILE_NOTE_TITLE if query == SECOND_PROFILE_QUERY else NOTE_TITLE] = note_label

    top = 53
    if files and notes:
        if not matches_text(pixel, glyphs, 12, 56, f"{everything} {count}", PRIMARY):
            return None
        top += 17

    source_labels = {"files": file_label, "notes": note_label}
    issue_lines = {f"{source_labels[source]}: {provider_failure}" for source in unavailable}
    for _ in unavailable:
        line = next((line for line in issue_lines if matches_text(
            pixel, glyphs, 8, top, line, DANGER, room=304)), None)
        if line is None:
            return None
        issue_lines.remove(line)
        top += 11

    targets = {}
    for row_top in range(top, top + 26 * count, 26):
        title = next((title for title in expected if matches_text(
            pixel, glyphs, 13, row_top + 3, title, PRIMARY, room=294)), None)
        # A location subtitle may follow the exact category after two spaces.
        if title is None or not matches_text(
            pixel, glyphs, 13, row_top + 14, expected[title] + "  ", SECONDARY
        ):
            return None
        targets[title] = (160, row_top + 12)
        del expected[title]

    # In the pinned layout the footer is below this region. Reject stale rows
    # even when the status and all expected rows have been drawn.
    if any(pixel(x, y) != CANVAS
           for y in range(top + 26 * count, 169) for x in range(8, 312)):
        return None
    return targets


def isolation_search_visible(frame: bytes, locale: str, current: str, query_profile: str) -> bool:
    """Check a fixture search after both owners have answered in the current Profile."""
    fixtures = {"a": (QUERY, 2, 1), "b": (SECOND_PROFILE_QUERY, 0, 1)}
    if current not in fixtures or query_profile not in fixtures:
        return False
    query, files, notes = fixtures[query_profile]
    if current != query_profile:
        files, notes = 0, 0
    return fixture_row_targets(frame, locale, files, notes, query=query) is not None


def search_state_visible(frame: bytes, locale: str, phase: str) -> bool:
    counts = SEARCH_STATES[phase]
    unavailable = tuple(source for source, count in counts.items() if count == 0)
    return fixture_rows_visible(frame, locale, **counts, unavailable=unavailable)


def capture_search_state(guest: Guest, directory: Path, locale: str, phase: str) -> str:
    """After checking the owner reply for this search, save its stable rendered state."""
    if phase not in SEARCH_STATES:
        raise FlowError("unknown Home Search state")
    frame = guest.settle(
        directory / f"{phase}.ppm", accept_unchanged=True,
        expected_frame=lambda frame: search_state_visible(frame, locale, phase),
    )
    return hashlib.sha256(frame).hexdigest()


def capture_profile_search(guest: Guest, directory: Path, locale: str, phase: str) -> str:
    """Save a stable Profile search after the caller checks identity and owner replies."""
    if phase not in PROFILE_SEARCHES:
        raise FlowError("unknown Home Search profile search")
    current, queried = PROFILE_SEARCHES[phase]
    frame = guest.settle(
        directory / f"{phase}.ppm", accept_unchanged=True,
        expected_frame=lambda frame: isolation_search_visible(frame, locale, current, queried),
    )
    return hashlib.sha256(frame).hexdigest()


def click_fixture_row(
    guest: Guest, capture: Path, locale: str, files: int, notes: int, title: str,
    *, unavailable: tuple[str, ...] = (),
) -> str:
    """Click a validated row after the caller has confirmed the owner response."""
    def targets(frame):
        return fixture_row_targets(frame, locale, files, notes, unavailable=unavailable)

    initial = targets(guest.ppm_frame())
    if initial is None or title not in initial:
        raise FlowError("expected visible Home Search row before moving the pointer")
    require_home_search_input_health(guest, "Home search row selection")
    guest.move_pointer(*initial[title])
    # Scenario keeps the guest work area beside the uploaded evidence directory.
    with tempfile.TemporaryDirectory(dir=guest.run) as scratch:
        pending = Path(scratch) / capture.name
        settled = guest.settle(
            pending, accept_unchanged=True, expected_frame=lambda frame: targets(frame) == initial,
        )
        require_home_search_input_health(guest, "Home search row selection")
        guest.click_pointer()
        pending.replace(capture)
    return hashlib.sha256(settled).hexdigest()
