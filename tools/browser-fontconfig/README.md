# Browser font discovery on the host

This standalone prototype tests one generic family before a browser or
display server is involved. It has no product build or installation step.

Run from the repository root with Python 3 and Fontconfig's `fc-cache`,
`fc-list`, `fc-pattern` and `fc-match` on PATH. FreeType must support BDF.

```sh
python3 -B tools/browser-fontconfig/test_fontconfig.py -v
```

The harness creates a temporary home and supplies absolute `FONTCONFIG_FILE`
and `FONTCONFIG_PATH` values to the child processes. The configuration reads
only `$XDG_DATA_HOME/fonts` and places the cache in
`$XDG_CACHE_HOME/fontconfig`. It omits system and user configuration includes.
The test plants a separate font in the temporary home's `.fonts` directory
to detect accidental discovery. These settings control discovery. A
production launcher would still need to enforce filesystem access and give
the process a trusted font bundle and a separate writable cache.

The two synthetic families both advertise U+0041. The alias prefers
`Fixture Latin` and then `Fixture Japanese` for `sans-serif`. The test checks
the expanded pattern, the first match and the coverage-pruned fallback list.
Adding U+65E5 to the second face keeps it in that list. With only U+0041
it drops out even though both files remain discoverable.

The BDF glyphs are placeholder boxes. The test establishes discovery,
cache creation and candidate selection only. Choosing licensed fonts,
validating real Japanese text and emoji, shaping, rendering and browser
integration remain separate work.
