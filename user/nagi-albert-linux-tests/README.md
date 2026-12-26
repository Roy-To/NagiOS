# Albert Linux Host preview

The Host entry uses Albert's existing browser state, evdev key mapping, pointer hit testing, and chrome renderer. A fixed in-memory engine returns synthetic pages and never opens a network connection.

On Linux, run the existing suite and write a preview image with:

```sh
cargo test --locked -p nagi-albert-linux-tests
printf 'address https://example.test/en\nclick 20 78\nwheel -120\n' |
  cargo run --locked -p nagi-albert-linux-tests --bin albert-linux-preview > albert.ppm
```

The entry accepts `address URL`, `click X Y`, `wheel DELTA` (120 units per notch), `key EVDEV_CODE`, `key shift EVDEV_CODE`, `key ctrl EVDEV_CODE`, and `key ctrl shift EVDEV_CODE`. It writes the final 320×200 frame as PPM after EOF. The fixtures cover clicking a page link and chrome controls, scrolling below the chrome, history traversal, tab creation and switching, and English/Japanese fixture text. The fake pages do not measure Servo, system input, OS localization, or product acceptance.

Click the History, Bookmarks or Tabs button in the preview footer to open the corresponding list. The keyboard shortcuts are Ctrl+H, Ctrl+B and Ctrl+Shift+Tab. In a list, use the arrow keys and Enter, or click a row; Escape closes the list. The `bookmark` command adds the current fixture page.

Use `language ja-JP` or `language en-US` to switch the preview footer and list labels. Use `request URL` to display loading, then `finish ok` or `finish failed` to complete the active tab’s fixture request. The previous page stays in the view while loading and after a failure.
