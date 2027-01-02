"""Exercise the standalone browser font configuration with synthetic BDFs."""

import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from xml.etree import ElementTree


CONFIG = Path(__file__).resolve().with_name("fonts.conf")
SANS = ":family=sans-serif"


def write_font(path, family, codepoints):
    """Give each code point a placeholder box. Only coverage matters here."""
    glyphs = "".join(
        f"""STARTCHAR uni{cp:04X}
ENCODING {cp}
SWIDTH 1000 0
DWIDTH 8 0
BBX 8 8 0 0
BITMAP
FF
81
81
81
81
81
81
FF
ENDCHAR
"""
        for cp in codepoints
    )
    path.write_text(
        f"""STARTFONT 2.1
FONT -fixture-{family}-medium-r-normal--8-80-72-72-c-80-iso10646-1
SIZE 8 72 72
FONTBOUNDINGBOX 8 8 0 0
STARTPROPERTIES 5
FONT_ASCENT 8
FONT_DESCENT 0
FAMILY_NAME "{family}"
CHARSET_REGISTRY "ISO10646"
CHARSET_ENCODING "1"
ENDPROPERTIES
CHARS {len(codepoints)}
{glyphs}ENDFONT
""",
        encoding="ascii",
    )


class FontconfigTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        # Check the search and cache roots before calling any host tool.
        config = ElementTree.parse(CONFIG).getroot()
        if (
            config.tag != "fontconfig"
            or [child.tag for child in config] != ["dir", "cachedir", "alias"]
            or config[0].attrib != {"prefix": "xdg"}
            or config[0].text != "fonts"
            or config[1].attrib != {"prefix": "xdg"}
            or config[1].text != "fontconfig"
        ):
            raise ValueError("Expected only the private XDG font and cache roots and one alias")

    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="browser-fontconfig-")
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name).resolve()
        self.fonts = root / "data" / "fonts"
        self.fonts.mkdir(parents=True)
        self.cache = root / "cache" / "fontconfig"
        (root / "shared").mkdir()
        self.env = {
            "PATH": os.environ["PATH"],
            "LC_ALL": "C",
            "HOME": str(root),
            "XDG_DATA_HOME": str(root / "data"),
            # Fontconfig 2.15 also reads "fonts" under each XDG_DATA_DIRS
            # entry for <dir prefix="xdg">, and falls back to
            # /usr/local/share:/usr/share when the variable is unset.
            "XDG_DATA_DIRS": str(root / "shared"),
            "XDG_CACHE_HOME": str(root / "cache"),
            "XDG_CONFIG_HOME": str(root / "config"),
            "FONTCONFIG_FILE": str(CONFIG),
            "FONTCONFIG_PATH": str(CONFIG.parent),
        }
        outside = root / ".fonts"
        outside.mkdir()
        write_font(outside / "ambient.bdf", "Ambient", [0x41, 0x65E5])

    def fc(self, *args):
        result = subprocess.run(
            args, env=self.env, capture_output=True, text=True, timeout=15
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stderr, "")
        return result.stdout.splitlines()

    def test_empty_bundle_does_not_discover_ambient_fonts(self):
        self.assertEqual(self.fc("fc-list", "-f", "%{file}\\n"), [])

    def install_pair(self, coverage):
        latin = self.fonts / "latin.bdf"
        japanese = self.fonts / "japanese.bdf"
        write_font(latin, "Fixture Latin", [0x41])
        write_font(japanese, "Fixture Japanese", coverage)
        return [str(latin), str(japanese)]

    def test_cached_family_order_and_character_fallback(self):
        files = self.install_pair([0x41, 0x65E5])
        self.fc("fc-cache", "-f")
        self.assertTrue(any(p.stat().st_size for p in self.cache.glob("*.cache-*")))
        self.assertCountEqual(self.fc("fc-list", "-f", "%{file}\\n"), files)
        # Verify substitution independently of the file enumeration order.
        self.assertEqual(
            self.fc("fc-pattern", "-c", "-f", "%{family}", SANS),
            ["Fixture Latin,Fixture Japanese,sans-serif"],
        )
        self.assertEqual(self.fc("fc-match", "-f", "%{file}\\n", SANS), files[:1])
        self.assertEqual(self.fc("fc-match", "-s", "-f", "%{file}\\n", SANS), files)

    def test_redundant_coverage_does_not_extend_the_fallback_list(self):
        files = self.install_pair([0x41])
        self.assertCountEqual(self.fc("fc-list", "-f", "%{file}\\n"), files)
        self.assertEqual(self.fc("fc-match", "-s", "-f", "%{file}\\n", SANS), files[:1])


if __name__ == "__main__":
    unittest.main()
