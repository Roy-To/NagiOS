use std::io::{Read, Write};
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const WIDTH: usize = 320;
const HEIGHT: usize = 200;
const RGB_STRIDE: usize = WIDTH * 3;

fn run_preview(commands: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_albert-linux-preview"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("launch Albert's Host preview");
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    thread::scope(|scope| {
        // PPM frames exceed the pipe capacity, so drain output while polling.
        let input = scope.spawn(move || stdin.write_all(commands.as_bytes()));
        let output = scope.spawn(move || {
            let mut bytes = Vec::new();
            stdout.read_to_end(&mut bytes).unwrap();
            bytes
        });
        let diagnostic = scope.spawn(move || {
            let mut bytes = Vec::new();
            stderr.read_to_end(&mut bytes).unwrap();
            bytes
        });
        let deadline = Instant::now() + Duration::from_secs(30);
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
                result => {
                    let _ = child.kill();
                    child.wait().expect("reap the Albert preview child");
                    match result {
                        Err(error) => panic!("poll the Albert preview child: {error}"),
                        _ => panic!("the Albert preview child exceeded its 30-second deadline"),
                    }
                }
            }
        };
        input.join().unwrap().expect("send the fixture commands");
        Output {
            status,
            stdout: output.join().unwrap(),
            stderr: diagnostic.join().unwrap(),
        }
    })
}

fn render_preview(commands: &str) -> Vec<u8> {
    let output = run_preview(commands);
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

#[test]
fn finishing_a_request_in_another_tab_reports_an_error_and_emits_no_frame() {
    let output = run_preview(
        "address https://example.test/ja\nrequest https://example.test/en\nkey ctrl 20\nfinish ok\n",
    );
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("no pending fixture request"));
}

#[test]
fn switching_tabs_keeps_each_pending_navigation_with_its_own_tab() {
    let render = |end: &str| {
        render_preview(&format!(
            "address https://example.test/en\nrequest https://example.test/ja\nkey ctrl 20\naddress https://example.test/ja\nrequest https://example.test/en\nfinish ok\n{end}"
        ))
    };
    let second_tab = render("");
    let first_pending = render("key ctrl 15\n");
    let first_done = render("key ctrl 15\nfinish ok\n");

    let page = 100 * RGB_STRIDE..160 * RGB_STRIDE;
    let status = 187 * RGB_STRIDE..196 * RGB_STRIDE;
    assert_eq!(&first_pending[page.clone()], &second_tab[page.clone()]);
    assert_ne!(&first_done[page.clone()], &first_pending[page]);
    assert_ne!(&first_pending[status.clone()], &second_tab[status.clone()]);
    assert_eq!(&first_done[status.clone()], &second_tab[status]);
}

#[test]
fn the_localized_bookmark_list_opens_the_japanese_page_from_a_drawn_row() {
    let render = |locale: &str, end: &str| {
        render_preview(&format!(
            "language {locale}\naddress https://example.test/ja\nbookmark\naddress https://example.test/en\nclick 108 177\n{end}"
        ))
    };
    let japanese_list = render("ja-JP", "");
    let english_list = render("en-US", "");
    let reopened = render("ja-JP", "click 42 93\n");
    let direct = render_preview("language ja-JP\naddress https://example.test/ja\n");

    let heading = 69 * RGB_STRIDE..78 * RGB_STRIDE;
    assert_ne!(&japanese_list[heading.clone()], &english_list[heading]);
    let page = 100 * RGB_STRIDE..160 * RGB_STRIDE;
    assert_ne!(&japanese_list[page.clone()], &reopened[page.clone()]);
    assert_eq!(&reopened[page.clone()], &direct[page]);
}

#[test]
fn clicking_the_drawn_tab_rows_restores_each_pages_scroll_pixels() {
    let render = |commands: &str| {
        render_preview(&format!(
            "language ja-JP\naddress https://example.test/en\nwheel -360\nkey ctrl 20\naddress https://example.test/ja\nwheel -240\n{commands}"
        ))
    };
    let second = render("");
    let list = render("click 180 177\n");
    let first = render("click 180 177\nclick 42 93\n");
    let second_again = render("click 180 177\nclick 42 93\nclick 180 177\nclick 42 109\n");

    let page = 110 * RGB_STRIDE..160 * RGB_STRIDE;
    let expected_first = render_preview("address https://example.test/en\nwheel -360\n");
    let unscrolled = render_preview("address https://example.test/en\n");
    assert_ne!(&list[page.clone()], &second[page.clone()]);
    assert_ne!(&first[page.clone()], &unscrolled[page.clone()]);
    assert_eq!(&first[page.clone()], &expected_first[page.clone()]);
    assert_eq!(second_again, second);
}

#[test]
fn clicking_a_scrolled_history_row_in_the_cli_uses_the_visible_offset() {
    let visits = "\
address https://example.test/1\n\
address https://example.test/2\n\
address https://example.test/3\n\
address https://example.test/4\n\
address https://example.test/ja\n\
address https://example.test/6\n\
address https://example.test/7\n\
address https://example.test/en\n\
click 24 177\n";
    let unscrolled = render_preview(&format!("{visits}click 42 93\n"));
    let scrolled = render_preview(&format!("{visits}wheel -840\n"));
    let opened = render_preview(&format!("{visits}wheel -840\nclick 42 93\n"));
    let japanese_page = render_preview("address https://example.test/ja\n");
    let english_page = render_preview("address https://example.test/en\n");

    let selected = 150 * RGB_STRIDE + 295 * 3;
    assert_eq!(&scrolled[selected..selected + 3], &[192, 223, 220]);
    let page = 100 * RGB_STRIDE..160 * RGB_STRIDE;
    assert_ne!(&opened[page.clone()], &unscrolled[page.clone()]);
    assert_eq!(&unscrolled[page.clone()], &english_page[page.clone()]);
    assert_eq!(&opened[page.clone()], &japanese_page[page]);
}

#[test]
fn pointer_back_retires_the_pending_request_without_blocking_the_next_page() {
    let visits = "\
address https://example.test/en\n\
address https://example.test/ja\n\
request https://example.test/will-be-abandoned\n";
    let loading = render_preview(visits);
    let after_back = format!("{visits}click 12 30\n");
    let back = render_preview(&after_back);
    let english = render_preview("address https://example.test/en\n");
    let japanese = render_preview("address https://example.test/ja\n");
    let page = 100 * RGB_STRIDE..160 * RGB_STRIDE;
    let status = 187 * RGB_STRIDE..196 * RGB_STRIDE;
    assert_eq!(&loading[page.clone()], &japanese[page.clone()]);
    assert_eq!(&back[page.clone()], &english[page.clone()]);
    assert_eq!(&back[status.clone()], &english[status]);

    let discarded = run_preview(&format!("{after_back}finish ok\n"));
    assert!(!discarded.status.success());
    assert!(discarded.stdout.is_empty());
    assert!(String::from_utf8_lossy(&discarded.stderr).contains("no pending fixture request"));

    let next = render_preview(&format!(
        "{after_back}request https://example.test/ja\nfinish ok\n"
    ));
    assert_eq!(&next[page.clone()], &japanese[page]);
}

#[test]
fn keyboard_and_pointer_reach_the_same_page_after_link_back_and_tab_switch() {
    let start = "language ja-JP\naddress https://example.test/en\n";
    let link_y = nagi_albert::chrome_surface::PAGE_TOP + 10;
    let keyboard_link = format!("{start}key 28\n");
    let pointer_link = format!("{start}click 20 {link_y}\n");
    let english = render_preview(start);
    let japanese = render_preview("language ja-JP\naddress https://example.test/ja\n");
    let page = 100 * RGB_STRIDE..160 * RGB_STRIDE;
    assert!(
        english[page.clone()] != japanese[page.clone()],
        "the English and Japanese page controls must differ"
    );

    let linked = render_preview(&keyboard_link);
    assert!(
        linked[page.clone()] == japanese[page.clone()],
        "the link must open the Japanese page"
    );
    assert!(
        linked == render_preview(&pointer_link),
        "link activation rendered different frames"
    );

    let keyboard_back = format!("{keyboard_link}key ctrl 105\n");
    let pointer_back = format!("{pointer_link}click 12 30\n");
    let returned = render_preview(&keyboard_back);
    assert!(
        returned[page.clone()] == english[page.clone()],
        "Back must restore the English page"
    );
    assert!(
        returned == render_preview(&pointer_back),
        "Back rendered different frames"
    );

    let keyboard_other_tab = format!("{keyboard_back}key ctrl 20\n");
    let pointer_other_tab = format!("{pointer_back}click {} 10\n", WIDTH - 2);
    let other_tab = render_preview(&keyboard_other_tab);
    assert!(
        other_tab[page.clone()] != english[page.clone()],
        "a new tab must show different content"
    );
    assert!(
        other_tab == render_preview(&pointer_other_tab),
        "opening a tab rendered different frames"
    );

    let selected = render_preview(&format!("{keyboard_other_tab}key ctrl 15\n"));
    assert!(
        selected[page.clone()] == english[page],
        "switching tabs must restore the English page"
    );
    assert!(
        selected == render_preview(&format!("{pointer_other_tab}click 8 10\n")),
        "switching tabs rendered different frames"
    );
}

#[test]
fn pointer_forward_restores_the_next_page_and_retires_a_pending_request() {
    let before = "\
address https://example.test/en\n\
address https://example.test/ja\n\
click 12 30\n\
request https://example.test/pending\n";
    let loading = render_preview(before);
    let forwarded_commands = format!("{before}click 37 30\n");
    let forwarded = render_preview(&forwarded_commands);
    let japanese = render_preview("address https://example.test/ja\n");
    let page = 100 * RGB_STRIDE..160 * RGB_STRIDE;
    assert_ne!(&loading[page.clone()], &forwarded[page.clone()]);
    assert_eq!(&forwarded[page.clone()], &japanese[page]);

    let stale = run_preview(&format!("{forwarded_commands}finish ok\n"));
    assert!(!stale.status.success());
    assert!(stale.stdout.is_empty());
    assert!(String::from_utf8_lossy(&stale.stderr).contains("no pending fixture request"));
}

#[test]
fn pointer_reload_retries_the_failed_displayed_address() {
    let before = "\
language ja-JP\n\
address https://example.test/en\n\
wheel -360\n\
request https://example.test/ja\n\
finish failed\n";
    let failed = render_preview(before);
    let reloaded = render_preview(&format!("{before}click 64 30\n"));
    let english = render_preview("language ja-JP\naddress https://example.test/en\nwheel -360\n");
    let japanese = render_preview("language ja-JP\naddress https://example.test/ja\n");

    let page = 100 * RGB_STRIDE..160 * RGB_STRIDE;
    assert!(
        failed[page.clone()] == english[page.clone()],
        "failed load changed the current page"
    );
    assert!(
        reloaded[page.clone()] == japanese[page],
        "Reload did not reach the requested Japanese page"
    );
    let status = 187 * RGB_STRIDE..196 * RGB_STRIDE;
    assert_ne!(&failed[status.clone()], &reloaded[status.clone()]);
    assert!(
        reloaded[status.clone()] == japanese[status],
        "Reload did not display the completed status"
    );
}

#[test]
fn closing_the_drawn_active_tab_keeps_the_other_pending_request() {
    let first = "address https://example.test/en\nrequest https://example.test/ja\n";
    let tabs = format!(
        "{first}key ctrl 20\naddress https://example.test/ja\nrequest https://example.test/en\n"
    );
    let first_loading = render_preview(first);
    let second_loading = render_preview(&tabs);
    let after_close = format!("{tabs}click 170 10\n");
    let first_after_close = render_preview(&after_close);
    assert!(
        second_loading != first_after_close,
        "click did not close the second tab"
    );
    assert!(
        first_after_close == first_loading,
        "the first loading frame changed"
    );

    let completed = render_preview(&format!("{after_close}finish ok\n"));
    let japanese = render_preview("address https://example.test/ja\n");
    let page = 100 * RGB_STRIDE..160 * RGB_STRIDE;
    assert_eq!(&completed[page.clone()], &japanese[page]);
}

#[test]
fn an_empty_bookmark_list_ignores_row_activation_and_restores_the_page_on_dismissal() {
    let initial = "language ja-JP\naddress https://example.test/ja\nwheel -240\n";
    let panel = format!("{initial}click 108 177\n");
    let page = render_preview(initial);
    let empty = render_preview(&panel);
    assert!(empty != page, "the list did not draw its empty state");

    let attempted = format!("{panel}click 42 93\nkey 28\nwheel -600\n");
    assert!(
        render_preview(&attempted) == empty,
        "an empty list accepted input for a missing row"
    );
    assert!(
        render_preview(&format!("{attempted}click 108 177\n")) == page,
        "dismissing the list did not restore the previous scroll position"
    );
}

#[test]
fn selecting_a_visible_tab_row_after_scrolling_uses_the_list_offset() {
    let tabs = "\
address https://example.test/en\n\
key ctrl 20\naddress https://example.test/en\n\
key ctrl 20\naddress https://example.test/ja\n\
key ctrl 20\naddress https://example.test/en\n\
key ctrl 20\naddress https://example.test/en\n\
key ctrl 20\naddress https://example.test/en\n\
key ctrl 20\naddress https://example.test/en\n\
click 180 177\n";
    let first_row = render_preview(&format!("{tabs}click 42 93\n"));
    let scrolled_first_row = render_preview(&format!("{tabs}wheel -720\nclick 42 93\n"));
    let english = render_preview("address https://example.test/en\n");
    let japanese = render_preview("address https://example.test/ja\n");

    let page = 100 * RGB_STRIDE..160 * RGB_STRIDE;
    assert!(
        first_row[page.clone()] == english[page.clone()],
        "the first unscrolled row did not select the English page"
    );
    assert!(
        scrolled_first_row[page.clone()] == japanese[page],
        "scrolling did not move the Japanese tab into the first visible row"
    );
}

#[test]
fn pointer_ignores_the_tab_strip_gap_and_selects_an_inactive_tab_at_its_trailing_edge() {
    let tabs = "address https://example.test/en\nkey ctrl 20\naddress https://example.test/ja\n";
    let second = render_preview(tabs);
    let gap_click = render_preview(&format!("{tabs}click 90 10\n"));
    assert!(gap_click == second, "the gap changed the selected tab");

    let click_first = format!("{tabs}click 82 10\n");
    let first = render_preview(&click_first);
    let english = render_preview("address https://example.test/en\n");
    let page = 100 * RGB_STRIDE..160 * RGB_STRIDE;
    assert!(
        first[page.clone()] == english[page],
        "the trailing edge of an inactive tab did not select it"
    );
    let second_again = render_preview(&format!("{click_first}key ctrl 15\n"));
    assert!(
        second_again == second,
        "selecting the inactive tab changed the two-tab strip"
    );
}

#[test]
fn pointer_page_link_does_not_replace_an_address_request_in_progress() {
    let link_y = nagi_albert::chrome_surface::PAGE_TOP + 16;
    let loading = "address https://example.test/en\nrequest https://example.test/pending\n";
    let clicked = format!("{loading}click 20 {link_y}\n");
    let pending = render_preview(loading);
    assert!(
        render_preview(&clicked) == pending,
        "the content link changed the page while the address request owned navigation"
    );

    let completed = format!("{clicked}finish ok\n");
    let expected = render_preview("address https://example.test/pending\n");
    let page = 100 * RGB_STRIDE..160 * RGB_STRIDE;
    let status = 187 * RGB_STRIDE..196 * RGB_STRIDE;
    let loaded = render_preview(&completed);
    assert!(loaded[page.clone()] == expected[page.clone()]);
    assert!(loaded[status.clone()] == expected[status]);

    let next = render_preview(&format!("{completed}click 20 {link_y}\n"));
    let english = render_preview("address https://example.test/en\n");
    assert!(next[page.clone()] == english[page]);
}

#[test]
fn bookmark_after_a_failed_address_load_reopens_the_committed_page() {
    let visits = "\
language ja-JP\n\
address https://example.test/ja\n\
request https://example.test/en\nfinish failed\n\
bookmark\n\
key ctrl 20\naddress https://example.test/en\n";
    let opened = render_preview(&format!("{visits}click 108 177\nclick 42 93\n"));
    let japanese = render_preview("language ja-JP\naddress https://example.test/ja\n");
    let english = render_preview("language ja-JP\naddress https://example.test/en\n");

    let page = 100 * RGB_STRIDE..160 * RGB_STRIDE;
    assert!(render_preview(visits)[page.clone()] == english[page.clone()]);
    assert!(opened[page.clone()] == japanese[page]);
    let status = 187 * RGB_STRIDE..196 * RGB_STRIDE;
    assert!(opened[status.clone()] == japanese[status]);
}

#[test]
fn a_history_panel_click_does_not_reach_the_link_under_its_heading() {
    let link_y = nagi_albert::chrome_surface::PAGE_TOP + 10;
    let visits = "language ja-JP\naddress https://example.test/en\nwheel -240\n";
    let page = render_preview(visits);
    let panel = render_preview(&format!("{visits}click 24 177\n"));
    let overlay_clicked = format!("{visits}click 24 177\nclick 20 {link_y}\n");
    assert!(panel != page, "the History panel did not open");
    assert!(
        render_preview(&overlay_clicked) == panel,
        "clicking over the hidden link changed the list"
    );
    let dismissed = format!("{overlay_clicked}click 24 177\n");
    assert!(
        render_preview(&dismissed) == page,
        "closing History did not restore the original page and scroll"
    );

    let japanese = render_preview("address https://example.test/ja\n");
    let clicked = render_preview(&format!("{dismissed}click 20 {link_y}\n"));
    let body = 100 * RGB_STRIDE..160 * RGB_STRIDE;
    assert!(clicked[body.clone()] == japanese[body]);
}
