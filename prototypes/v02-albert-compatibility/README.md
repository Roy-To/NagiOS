# Albert engine compatibility

This prototype prepares the DEC-115 comparison for M27.01. See [DEC-115](../../docs/product-decisions/DEC-115-web-compatibility-engine-drm-and-codecs.md) and the [Linux acceptance crosswalk](../../docs/Nagi_OS_0.2_Linux_Acceptance_Crosswalk.md#02-m27--albert--terminal--core-experience-platform-adoption).

| Area | Servo | WPE WebKit |
|---|---|---|
| Embedding API | Albert's reference pin is `b820a9679a784877f91b4acc90c2c6e849f18d3b`. Record the actual build pin and Nagi patches. The existing adapter boundary uses `WebView`, `WebViewDelegate`, `RenderingContext` and `EventLoopWaker`. | Use the WPEPlatform API in the 2.54 series or later for evaluation. Record the exact package/source version and C API for `WebKitWebView`. |
| Linux build | Pin the Rust toolchain, Cargo lock and resource set. Record GStreamer and selected rendering backend requirements for the pin. | Record the `wpe-webkit-2.0` and `wpe-platform-2.0` pkg-config versions and enabled CMake, graphics, media, and process features. |
| Platform | Record the actual Nagi surface adapter and Wayland input path. Servoshell can supply reference observations on a development host. | Confirm `wpe-platform-wayland-2.0` and select Wayland explicitly. Record the platform and API used. Keep Cog observations under the legacy API as a separate reference. |

Sources [Nagi Servo pin](../../docs/decisions/0017-servo-pin-and-adapter-boundary.md), [Servo embedding guide](https://book.servo.org/embedding/overview.html), [WPE build options](https://wpewebkit.org/about/get-wpe.html), [WPEPlatform API transition](https://wpewebkit.org/blog/2026-10-06-wpe-platform.html).

## Local fixture

Serve this directory from an isolated loopback HTTP endpoint, for example
`python3 -m http.server 8765 --bind 127.0.0.1` and
`http://127.0.0.1:8765/index.html`. Use a fresh test profile per engine. Open the
same fixture bytes and follow the Japanese input instructions. Save the JSON
after submitting and reload once to check that the session marker returns.
The fixture emits booleans and event counts. It records neither typed text
nor account information.

Expect visible layout and focus, `grid=true`, a positive matched pair of
composition counts, `submitted=true`, and `imeCommitMatched=true`. The
fixture compares the committed IME text and the final field value and rejects
paste and drop. Reload the same tab and check for `restoredAfterReload=true`
on the first reload. Check visually that focus reaches the submit button by Tab.
If you edit the submitted field before reloading, commit the phrase with the
IME and submit again to create a fresh marker.

Run `node --test prototypes/v02-albert-compatibility/test.mjs` from the
repository root to check the fixture's result and marker logic with simulated
events. This test requires no browser, network or dependencies.

## Representative HTTPS measurements

Use the [paired measurement record](measurement.md) to pin the fixture, both
engine builds and the common runtime conditions before recording results.

Start with the provisional DEC-115 site list. Run Servo first on the same
Linux image and hardware configuration planned for WPE. For each engine and
site, record navigation, layout, authorized test-account login when needed,
primary operation, Japanese input, and applicable media. Use pass, fail, or
skipped with a reason per operation. Record version/source and patch pins,
image digest, rendering path, viewport, memory limit, run date, cold start and
settled memory, and the log or screenshot digest. Keep credentials and the
contents of private pages out of receipts.

Check the intended page and operation. A load-finished event can accompany an
error page, and a frame-ready event can precede presentation.

The loopback fixture covers CSS layout, input and tab-session storage plumbing.
Representative HTTPS and the Albert integration checks use separate results.
Firefox and Chromium may supply evaluation references. Engine selection uses
the recorded Linux measurements and the existing decision process.
