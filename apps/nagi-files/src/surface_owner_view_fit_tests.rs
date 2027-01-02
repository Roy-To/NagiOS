//! M07.03 / M07.05: the Files overlay and pointer strip keep their words,
//! their buttons and the search focus inside the surface at narrow and
//! standard widths, in English and Japanese.

use std::os::unix::net::UnixStream;

use nagi_desktop_surface_contract::{SurfaceInputEvent, SurfaceInputKind};
use nagi_ui::{ColorRole, TypeRole};

use super::{
    OwnerView, MAX_CAPTION_ROWS, MIN_PANE_HEIGHT_WITH_FOCUSED_ROW as MIN_PANES,
    OVERLAY_CAPTION_HEIGHT, OVERLAY_LINE_HEIGHT, POINTER_COMPACT_WIDTH,
};
use crate::localization::{self, Locale};
use crate::surface_canvas::{caption_text_width, fit_line, wrap_caption};
use crate::{EntryAvailability, EntryKind, FileEntry, FileName, FilesApp, FilesCanvas};
use crate::{FilesCanvasRect as Rect, Location, ResourceId};

const WIDTHS: [i32; 7] = [180, 260, 300, 320, 400, 480, 640];
const GLYPH_HEIGHT: i32 = 9;

/// Every height where a message row starts or stops fitting, and two roomy ones.
fn sizes() -> impl Iterator<Item = (i32, i32)> {
    WIDTHS
        .into_iter()
        .flat_map(|width| (60..=130).chain([200, 480]).map(move |h| (width, h)))
}

#[derive(Default)]
struct Recording {
    fills: Vec<(usize, Rect)>,
    focus: Vec<(usize, Rect)>,
    texts: Vec<(Rect, String)>,
}

impl FilesCanvas for Recording {
    fn fill_rect(&mut self, bounds: Rect, _: ColorRole) {
        self.fills
            .push((self.fills.len() + self.texts.len(), bounds));
    }

    fn frame_rect(&mut self, bounds: Rect, color: ColorRole) {
        if color == ColorRole::Focus {
            self.focus
                .push((self.fills.len() + self.texts.len(), bounds));
        }
    }

    fn text(&mut self, bounds: Rect, value: &str, _: TypeRole, _: ColorRole) {
        self.texts.push((bounds, value.to_owned()));
    }
}

/// Overlay states and the localized messages each one shows, caption first.
/// Active overlays stay on screen whatever room the panes have left.
const OVERLAYS: [(&str, bool, &[&str]); 8] = [
    ("shortcuts", false, &["files.owner.shortcuts"]),
    ("selection", false, &["files.owner.page_navigation"]),
    ("permission", false, &["files.error.permission"]),
    ("conflict", false, &["files.error.conflict"]),
    (
        "reconciliation",
        true,
        &[
            "files.error.partial_failure",
            "files.error.partial_close",
            "files.error.partial_check",
        ],
    ),
    ("name", true, &["files.owner.name"]),
    ("no-results", false, &["files.owner.search_no_results"]),
    ("results", false, &["files.owner.search_results"]),
];

fn file(id: u128, folder: &str, name: &str) -> FileEntry {
    FileEntry {
        id: ResourceId(id),
        name: FileName::parse(name).unwrap(),
        location: Location::parse(folder).unwrap(),
        kind: EntryKind::File,
        size_bytes: Some(1),
        created_at: None,
        modified_at: None,
        tags: Vec::new(),
        availability: EntryAvailability::Available,
    }
}

fn view_in(state: &str) -> (OwnerView, FilesApp, UnixStream) {
    let (stream, peer) = UnixStream::pair().unwrap();
    let mut view = OwnerView::new(stream);
    let mut app = FilesApp::new(Location::root());
    match state {
        // A focused item and both page directions enable every button.
        "selection" => {
            let entry = file(9, "資料", "長い名前の打ち合わせメモ.txt");
            app.state.navigate_to(Location::parse("資料").unwrap());
            app.state.entries = vec![entry.clone()];
            app.state.load_state = crate::ViewLoadState::Ready;
            app.state.select(entry.id, false).unwrap();
            (view.has_previous_page, view.has_next_page) = (true, true);
        }
        "permission" => view.rejected = true,
        "conflict" => view.copy_conflict = true,
        "reconciliation" => view.reconciliation_required = true,
        "name" => {
            let kind = SurfaceInputKind::Key {
                code: 49,
                pressed: true,
            };
            let event = SurfaceInputEvent {
                surface_id: 1,
                surface_generation: 1,
                focus_generation: 1,
                sequence: 1,
                kind,
            };
            view.on_input(&mut app, event).unwrap();
            assert!(view.keys.name_input().is_some());
        }
        "no-results" => view.search_results = Some(Vec::new()),
        "results" => {
            view.search_results = Some(vec![
                file(
                    1,
                    "Projects/Quarterly planning archive",
                    "Minagi customer interview notes for the January review.txt",
                ),
                file(
                    2,
                    "資料/会議",
                    "一月の打ち合わせで決まったことの長いまとめ.txt",
                ),
                file(3, "a", "short.txt"),
            ])
        }
        _ => {}
    }
    (view, app, peer)
}

/// Draws like the Files surface session and returns the overlay's top.
fn draw(
    view: &mut OwnerView,
    app: &FilesApp,
    size: (i32, i32),
    locale: Locale,
) -> (Recording, i32) {
    let (width, height) = size;
    let mut canvas = Recording::default();
    let strip = view.pointer_strip_height(width, height);
    let top = view.draw_overlay(&mut canvas, width, height - strip, locale);
    view.set_panes_bounds(Rect::new(0, 0, width, top));
    view.draw_pointer_controls(&mut canvas, app, width, height, locale);
    (canvas, top)
}

fn whole(value: &str, bounds: Rect) -> bool {
    fit_line(value, bounds.width) == (value, None)
}

fn inside(inner: Rect, width: i32, height: i32) -> bool {
    inner.x >= 0
        && inner.y >= 0
        && inner.x + inner.width <= width
        && inner.y + inner.height <= height
}

fn apart(first: Rect, second: Rect) -> bool {
    first.x + first.width <= second.x
        || second.x + second.width <= first.x
        || first.y + first.height <= second.y
        || second.y + second.height <= first.y
}

#[test]
fn overlay_messages_and_pointer_buttons_stay_whole_inside_the_surface() {
    let mut failures = Vec::new();
    let mut fail = |ok: bool, problem: String| {
        if !ok {
            failures.push(problem);
        }
    };
    for locale in [Locale::EnUs, Locale::JaJp] {
        for (state, active, messages) in OVERLAYS {
            for (width, height) in sizes() {
                let (mut view, app, _peer) = view_in(state);
                let (canvas, top) = draw(&mut view, &app, (width, height), locale);
                let strip = view.pointer_strip_height(width, height);
                let case = format!("{state} {locale:?} {width}x{height}");

                // The overlay: a message is left out only where not even one
                // row of it fits beside a usable list; an active overlay never
                // is. Only where all its rows do not fit may a row end in an
                // ellipsis: the last row of a hint, any row of an active overlay.
                let paths: Vec<_> = view.search_results.iter().flatten().collect();
                let paths: Vec<_> = paths
                    .iter()
                    .map(|e| e.child_location().to_string())
                    .collect();
                let rows = canvas.texts.iter().filter(|(b, _)| b.y < height - strip);
                let rows: Vec<_> = rows.collect();
                let room = height - strip - MIN_PANES;
                if top == height - strip {
                    let ok = !active && room < OVERLAY_CAPTION_HEIGHT;
                    fail(ok, format!("{case}: overlay hidden although one row fits"));
                } else {
                    let text = |key: &&str| localization::text(locale, key).unwrap();
                    let expected: String = messages.iter().map(text).collect();
                    let words = rows.iter().filter(|(_, value)| !paths.contains(value));
                    let words: Vec<_> = words.collect();
                    let drawn: String = words.iter().map(|(_, value)| value.as_str()).collect();
                    let squeeze = |text: &str| text.split_whitespace().collect::<String>();
                    fail(
                        squeeze(&drawn) == squeeze(&expected),
                        format!("{case}: {drawn:?}"),
                    );
                    // Rows the messages take when nothing has to give way.
                    let full: usize = messages
                        .iter()
                        .map(|key| wrap_caption(text(key), width - 12, MAX_CAPTION_ROWS).len())
                        .sum();
                    let others = rows.len() - words.len();
                    let needed =
                        OVERLAY_CAPTION_HEIGHT + OVERLAY_LINE_HEIGHT * (full + others - 1) as i32;
                    let tight = needed > if active { height - strip } else { room };
                    for (index, (bounds, value)) in words.iter().enumerate() {
                        let last = index + 1 == words.len();
                        let ok = whole(value, *bounds) || (tight && (active || last));
                        fail(ok, format!("{case}: {value:?} is cut"));
                    }
                    for (bounds, value) in &rows {
                        let ok = inside(*bounds, width, height - strip) && bounds.y >= top;
                        fail(
                            ok && bounds.height >= GLYPH_HEIGHT,
                            format!("{case}: {value:?} out"),
                        );
                    }
                    for pair in rows.windows(2) {
                        let ok = pair[0].0.y + GLYPH_HEIGHT <= pair[1].0.y;
                        fail(
                            ok,
                            format!("{case}: {:?} overlaps {:?}", pair[0].1, pair[1].1),
                        );
                    }
                }

                // The pointer strip: every button keeps its label and its
                // own place; too narrow a surface has no strip at all.
                let controls = &view.pointer_controls;
                if width < POINTER_COMPACT_WIDTH || strip == 0 {
                    fail(
                        controls.is_empty(),
                        format!("{case}: buttons without a strip"),
                    );
                    continue;
                }
                let labels = canvas.texts.iter().filter(|(b, _)| b.y >= height - strip);
                let labels: Vec<_> = labels.collect();
                fail(!controls.is_empty(), format!("{case}: no button"));
                fail(
                    labels.len() == controls.len(),
                    format!("{case}: label count"),
                );
                for ((_, button), (bounds, label)) in controls.iter().zip(&labels) {
                    let within = bounds.x >= button.x
                        && bounds.x + bounds.width <= button.x + button.width
                        && button.y >= height - strip
                        && inside(*button, width, height);
                    fail(within, format!("{case}: {label:?} leaves its place"));
                    fail(whole(label, *bounds), format!("{case}: {label:?} is cut"));
                }
                for (index, (_, first)) in controls.iter().enumerate() {
                    for (_, second) in &controls[index + 1..] {
                        fail(apart(*first, *second), format!("{case}: buttons overlap"));
                    }
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} problems:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn the_focused_search_result_has_a_visible_outline_at_every_width() {
    for locale in [Locale::EnUs, Locale::JaJp] {
        for (width, height) in WIDTHS.iter().flat_map(|&w| [(w, 200), (w, 480)]) {
            let (mut view, app, _peer) = view_in("results");
            draw(&mut view, &app, (width, height), locale);
            let case = format!("{locale:?} {width}x{height}");
            let Some(&(index, row)) = view.search_rows.first() else {
                // A result is offered only while its file name can be read.
                assert!(view.search_visible == 0 || width < 200, "{case}");
                continue;
            };
            view.search_focus = Some(index);
            let (canvas, top) = draw(&mut view, &app, (width, height), locale);
            let strip = view.pointer_strip_height(width, height);
            let [(order, outline)] = canvas.focus[..] else {
                panic!("{case}: expected one focus outline, got {:?}", canvas.focus);
            };
            assert_eq!(outline, row, "{case}: the outline is on the focused row");
            assert!(
                outline.y >= top && inside(outline, width, height - strip),
                "{case}"
            );
            assert!(outline.width > 2 && outline.height > 2, "{case}");
            for (_, fill) in canvas.fills.iter().filter(|(drawn, _)| *drawn >= order) {
                assert!(
                    apart(*fill, outline),
                    "{case}: a later fill covers the outline"
                );
            }
        }
    }
}

#[test]
fn wrapped_messages_break_at_spaces_and_never_start_a_row_with_a_full_stop() {
    let english = wrap_caption(
        "You do not have permission to access this location.",
        248,
        3,
    );
    assert_eq!(
        english,
        ["You do not have permission to", "access this location."]
    );
    // 19 Japanese glyphs fit 189 pixels, which would leave the full stop
    // alone; it goes down with the character before it instead.
    let japanese = wrap_caption("この場所にアクセスする権限がありません。", 189, 3);
    assert_eq!(japanese, ["この場所にアクセスする権限がありませ", "ん。"]);
    assert!(english
        .iter()
        .chain(&japanese)
        .all(|row| caption_text_width(row) <= 248));
    // Past the row limit the rest stays on the last row for the painter to
    // end with an ellipsis; nothing is dropped silently.
    assert_eq!(wrap_caption("a b c d e f", 7, 2), ["a", "b c d e f"]);
    assert_eq!(wrap_caption("", 100, 3), [""]);
}
