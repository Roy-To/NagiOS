use std::io::Write;
use std::process::{Command, Stdio};

const WIDTH: usize = 320;
const HEIGHT: usize = 200;
const RGB_STRIDE: usize = WIDTH * 3;

fn render_preview(commands: &str) -> Vec<u8> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_albert-linux-preview"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("launch Albert's Host preview");
    child
        .stdin
        .take()
        .expect("open preview stdin")
        .write_all(commands.as_bytes())
        .expect("send the fixture commands");
    let output = child.wait_with_output().expect("read the rendered frame");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let pixels = output
        .stdout
        .strip_prefix(b"P6\n320 200\n255\n")
        .expect("PPM header and dimensions");
    assert_eq!(pixels.len(), HEIGHT * RGB_STRIDE);
    pixels.to_vec()
}

#[test]
fn failed_navigation_preserves_the_rendered_page_in_the_cli() {
    let loading = render_preview(
        "language ja-JP\naddress https://example.test/ja\nrequest https://example.test/en\n",
    );
    let failed = render_preview(
        "language ja-JP\naddress https://example.test/ja\nrequest https://example.test/en\nfinish failed\n",
    );
    let completed = render_preview(
        "language ja-JP\naddress https://example.test/ja\nrequest https://example.test/en\nfinish ok\n",
    );

    let page = 100 * RGB_STRIDE..160 * RGB_STRIDE;
    assert_eq!(&loading[page.clone()], &failed[page.clone()]);
    assert_ne!(&failed[page.clone()], &completed[page]);

    let status = 187 * RGB_STRIDE..196 * RGB_STRIDE;
    assert_ne!(&loading[status.clone()], &failed[status.clone()]);
    assert_ne!(&failed[status.clone()], &completed[status]);
}
