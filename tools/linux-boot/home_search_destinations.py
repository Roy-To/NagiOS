"""Recognize fixed resource destinations in a development PPM capture."""

from home_search_fixture import DIRECTORY, FILE_BODIES, FIRST_PAGE_FILE, NOTE_BODY, NOTE_TITLE, QUERY
from home_search_frames import PRIMARY, SECONDARY, load_glyphs, matches_text
from task24_rfb_automatic import l9_surface_pixels


FILES_LABELS = {"en": ("Preview", "Home"), "ja": ("プレビュー", "ホーム")}
NOTES_HEADINGS = {"en": "Minagi Notes", "ja": "Minagi メモ"}
PREVIEW_FILE = f"{QUERY}.txt"
PREVIEW_BODY = FILE_BODIES[PREVIEW_FILE].decode("ascii").removesuffix("\n")


def files_preview_visible(frame: bytes, locale: str) -> bool:
    """Check the title and full fixture body in the Files preview overlay."""
    pixel = l9_surface_pixels(frame)
    if pixel is None or locale not in FILES_LABELS:
        return False
    glyphs = load_glyphs()
    caption, _ = FILES_LABELS[locale]
    # The ordinary two-row pointer strip follows the preview and its two lines.
    return all(matches_text(pixel, glyphs, 6, y, text, SECONDARY, room=308)
               for y, text in ((122, caption), (134, PREVIEW_FILE), (146, PREVIEW_BODY)))


def files_first_page_visible(frame: bytes, locale: str) -> bool:
    """Check the opened folder breadcrumb and the first Files resource row."""
    pixel = l9_surface_pixels(frame)
    if pixel is None or locale not in FILES_LABELS:
        return False
    glyphs = load_glyphs()
    _, home = FILES_LABELS[locale]
    return (
        matches_text(pixel, glyphs, 5, 2, f"{home} - {DIRECTORY}", SECONDARY, room=310)
        and matches_text(pixel, glyphs, 94, 44, f"F: {FIRST_PAGE_FILE}", PRIMARY, room=118)
    )


def notes_document_visible(frame: bytes, locale: str) -> bool:
    """Check the reading screen for the fixed title and single-line body."""
    pixel = l9_surface_pixels(frame)
    if pixel is None or locale not in NOTES_HEADINGS:
        return False
    glyphs = load_glyphs()
    return (
        matches_text(pixel, glyphs, 12, 12, NOTES_HEADINGS[locale], PRIMARY, room=296)
        and matches_text(pixel, glyphs, 28, 88, NOTE_TITLE, PRIMARY, room=264)
        and matches_text(pixel, glyphs, 28, 120, NOTE_BODY, PRIMARY, room=264)
        # Additional body rows use primary ink. The read-only hints use other roles.
        and all(pixel(x, y) != PRIMARY for y in range(134, 170) for x in range(28, 292))
    )
