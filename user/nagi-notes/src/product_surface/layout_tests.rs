//! Layout of the product screen on small surfaces, and the key hints per state.

use super::{
    color, glyph, rgba, text_advance, wrap_lines, ColorRole, NotesProductCanvas, NotesProductView,
    ProductInputOutcome, INPUT_KEY_BACKSPACE, INPUT_KEY_PAGE_DOWN, INPUT_KEY_PAGE_UP, LIGHT_THEME,
    MAX_TITLE_INPUT_BYTES,
};
use crate::owner_channel::{dispatch, read_request, write_reply, OwnerChannelNoteStore};
use crate::owner_channel::{Reply, Request};
use crate::{
    Block, BlockKind, InMemoryNoteStore, Locale, NoteDocument, NoteStore, NoteSummary, ObjectId,
    StoreError, Timestamp,
};
use nagi_abi::{INPUT_KEY_DOWN, INPUT_KEY_ENTER, INPUT_KEY_ESCAPE, INPUT_KEY_TAB, INPUT_KEY_UP};
use nagi_desktop_surface_contract::{SurfaceInputEvent, SurfaceInputKind};
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::thread;

#[allow(dead_code)]
mod focus_outline {
    include!("../../../../tests/fixtures/focus_outline.rs");
}

pub(super) const LOCALES: [Locale; 2] = [Locale::EnUs, Locale::JaJp];
const KEY_A: u16 = 30;
const KEY_S: u16 = 31;
const KEY_N: u16 = 49;
const KEY_T: u16 = 20;

pub(super) fn press(view: &mut NotesProductView, code: u16) -> ProductInputOutcome {
    view.apply_input(SurfaceInputEvent {
        surface_id: 1,
        surface_generation: 1,
        focus_generation: 1,
        sequence: 1,
        kind: SurfaceInputKind::Key {
            code,
            pressed: true,
        },
    })
}

fn click(view: &mut NotesProductView, x: i32, y: i32) -> ProductInputOutcome {
    view.apply_input(SurfaceInputEvent {
        surface_id: 1,
        surface_generation: 1,
        focus_generation: 1,
        sequence: 1,
        kind: SurfaceInputKind::PointerButton {
            x: x as u16,
            y: y as u16,
            button: 1,
            pressed: true,
        },
    })
}

/// Leaves a field whose text was changed: Escape asks first, then discards.
pub(super) fn discard(view: &mut NotesProductView) -> ProductInputOutcome {
    assert_eq!(press(view, INPUT_KEY_ESCAPE), ProductInputOutcome::Refresh);
    assert!(view.discard_asked, "Escape did not ask");
    assert!(view.title_draft.is_some() || view.body_draft.is_some());
    press(view, INPUT_KEY_ESCAPE)
}

pub(super) fn note(id: u64, body: Option<&str>) -> NoteDocument {
    let mut note = NoteDocument::new(ObjectId(id), "Title", Timestamp(id));
    note.blocks.extend(
        body.map(|text| Block::new(ObjectId(id + 0x1000), BlockKind::Paragraph(text.to_owned()))),
    );
    note
}

pub(super) fn open(locale: Locale, notes: &[NoteDocument]) -> NotesProductView {
    let store = InMemoryNoteStore::new();
    for note in notes {
        store.commit(note, 0).unwrap();
    }
    NotesProductView::with_store(locale, Arc::new(store))
}

fn open_trash(locale: Locale, notes: &[NoteDocument]) -> NotesProductView {
    let trashed: Vec<_> = notes
        .iter()
        .cloned()
        .map(|note| NoteDocument {
            deleted: true,
            ..note
        })
        .collect();
    let mut view = open(locale, &trashed);
    press(&mut view, KEY_T);
    assert_eq!(view.notes.len(), notes.len());
    view
}

type Failure = fn() -> Result<Option<NoteDocument>, StoreError>;

/// Lists every note, but reads the one with `id` as `failure`.
struct PartlyReadableStore {
    inner: InMemoryNoteStore,
    id: ObjectId,
    failure: Failure,
}

impl NoteStore for PartlyReadableStore {
    fn list(&self, include_deleted: bool) -> Result<Vec<NoteSummary>, StoreError> {
        self.inner.list(include_deleted)
    }

    fn load(&self, _: ObjectId) -> Result<Option<NoteDocument>, StoreError> {
        panic!("reading must name a revision")
    }

    fn load_revision(
        &self,
        id: ObjectId,
        revision: u64,
    ) -> Result<Option<NoteDocument>, StoreError> {
        if id == self.id {
            return (self.failure)();
        }
        self.inner.load_revision(id, revision)
    }

    fn commit(&self, _: &NoteDocument, _: u64) -> Result<NoteDocument, StoreError> {
        panic!("an unreadable note must not be written")
    }
}

/// Opens on the newest note, which reads as `failure`.
fn open_unreadable(locale: Locale, older_notes: u64, failure: Failure) -> NotesProductView {
    let inner = InMemoryNoteStore::new();
    let id = older_notes + 1;
    for older in 1..id {
        let mut note = note(older, Some("body"));
        note.title = format!("Older {older}");
        inner.commit(&note, 0).unwrap();
    }
    inner.commit(&note(id, Some("hidden")), 0).unwrap();
    let store = PartlyReadableStore {
        inner,
        id: ObjectId(id),
        failure,
    };
    NotesProductView::with_store(locale, Arc::new(store))
}

fn corrupt() -> Result<Option<NoteDocument>, StoreError> {
    Err(StoreError::Corrupt("synthetic".to_owned()))
}

pub(super) fn draw(view: &NotesProductView, width: u16, height: u16) -> NotesProductCanvas {
    let mut canvas = NotesProductCanvas::for_assignment(width, height).unwrap();
    canvas.render(view);
    canvas
}

/// Draws as the product loop does, so that the next key sees what is on screen.
pub(super) fn show(view: &mut NotesProductView, (width, height): (u16, u16)) -> NotesProductCanvas {
    let mut canvas = NotesProductCanvas::for_assignment(width, height).unwrap();
    view.draw(&mut canvas);
    canvas
}

fn pixel(canvas: &NotesProductCanvas, x: i32, y: i32) -> Option<[u8; 4]> {
    if x < 0 || y < 0 || x >= i32::from(canvas.width) || y >= i32::from(canvas.height) {
        return None;
    }
    let offset = (y as usize * usize::from(canvas.width) + x as usize) * 4;
    canvas.pixels[offset..offset + 4].try_into().ok()
}

fn role(role: ColorRole) -> [u8; 4] {
    rgba(color(LIGHT_THEME, role))
}

/// Whether all of `text` can be read at this position: its glyphs are complete
/// and nothing else is drawn between them.
fn readable_at(canvas: &NotesProductCanvas, text: &str, ink: [u8; 4], x: i32, y: i32) -> bool {
    let mut left = x;
    for character in text.chars() {
        let glyph = glyph(character);
        for row in 0..9 {
            for column in 0..i32::from(glyph.advance) {
                let set = row < i32::from(glyph.height)
                    && column < i32::from(glyph.width)
                    && glyph.rows[row as usize] & (1 << (i32::from(glyph.width) - 1 - column)) != 0;
                let expected = if set { ink } else { role(ColorRole::Surface) };
                if pixel(canvas, left + column, y + row) != Some(expected) {
                    return false;
                }
            }
        }
        left += i32::from(glyph.advance);
    }
    true
}

pub(super) fn find(canvas: &NotesProductCanvas, text: &str, ink: ColorRole) -> Option<(i32, i32)> {
    let ink = role(ink);
    let first = glyph(text.chars().next()?);
    let row = first.rows.iter().position(|&bits| bits != 0)?;
    let column = i32::from(first.width) - 1 - first.rows[row].ilog2() as i32;
    let width = usize::from(canvas.width);
    canvas
        .pixels
        .chunks_exact(4)
        .enumerate()
        .filter(|(_, actual)| *actual == ink)
        .map(|(index, _)| {
            (
                (index % width) as i32 - column,
                (index / width) as i32 - row as i32,
            )
        })
        .find(|&(x, y)| readable_at(canvas, text, ink, x, y))
}

pub(super) fn has_hint(canvas: &NotesProductCanvas, text: &str) -> bool {
    [ColorRole::TextSecondary, ColorRole::TextDisabled]
        .into_iter()
        .any(|ink| find(canvas, text, ink).is_some())
}

fn margin(width: u16, height: u16) -> i32 {
    (i32::from(width.min(height)) / 16).clamp(8, 24)
}

/// Text stays inside the card's padding and nothing is drawn beside the card.
pub(super) fn assert_inside_card(canvas: &NotesProductCanvas, context: &str) {
    let margin = margin(canvas.width, canvas.height);
    let (width, height) = (i32::from(canvas.width), i32::from(canvas.height));
    let background = Some(role(ColorRole::Canvas));
    let right = width - margin;
    // The screen heading above the card may use the card's full width.
    let card_top = (0..height)
        .find(|&y| pixel(canvas, margin, y) == Some(role(ColorRole::Border)))
        .unwrap_or(height);
    for y in 0..height {
        for x in (0..margin.min(width)).chain(right.max(0)..width) {
            assert_eq!(pixel(canvas, x, y), background, "({x}, {y}) {context}");
        }
        if y < card_top {
            continue;
        }
        // Focus frames may use some of the padding, but text may not.
        for x in (right - 11).max(0)..right - 1 {
            let actual = pixel(canvas, x, y);
            assert!(
                actual == background
                    || actual == Some(role(ColorRole::Surface))
                    || actual == Some(role(ColorRole::Border)),
                "({x}, {y}) {context}"
            );
        }
    }
    for y in (height - margin).max(0)..height {
        for x in 0..width {
            assert_eq!(pixel(canvas, x, y), background, "({x}, {y}) {context}");
        }
    }
}

/// The focused field shows `text` with the caret right after it, in its frame.
fn assert_field_visible(canvas: &NotesProductCanvas, text: &str, context: &str) {
    let (x, y) = find(canvas, text, ColorRole::TextPrimary)
        .unwrap_or_else(|| panic!("typed text is not readable: {context}"));
    let focus = Some(role(ColorRole::Focus));
    let caret = x + text
        .chars()
        .map(|character| i32::from(glyph(character).advance))
        .sum::<i32>();
    for row in y - 1..y + 10 {
        assert_eq!(pixel(canvas, caret, row), focus, "caret: {context}");
    }
    let framed = |row| (x..x + 40).all(|x| pixel(canvas, x, row) == focus);
    assert!(framed(y - 4), "top of the focus frame: {context}");
    // The body frame may enclose more lines than the one being typed.
    assert!(
        (y + 12..i32::from(canvas.height)).any(framed),
        "bottom of the focus frame: {context}"
    );
}

#[test]
fn typed_text_caret_and_focus_stay_visible_on_a_low_surface() {
    for locale in LOCALES {
        for (width, height) in [(320, 200), (320, 164), (240, 200), (320, 60), (240, 44)] {
            for field in [INPUT_KEY_TAB, INPUT_KEY_ENTER] {
                for rejected in [false, true] {
                    let context = format!("{locale:?} {width}x{height} {field} {rejected}");
                    let mut view = open(locale, &[note(1, Some(""))]);
                    press(&mut view, field);
                    press(&mut view, KEY_A);
                    let before = draw(&view, width, height);
                    assert_field_visible(&before, "a", &context);
                    press(&mut view, KEY_S);
                    view.refusal = rejected.then_some(super::Refusal::Unconfirmed);
                    let after = draw(&view, width, height);
                    assert_field_visible(&after, "as", &context);
                    assert_inside_card(&after, &context);

                    let error = view.localizer.text("product.save_rejected");
                    let text_width = i32::from(width) - margin(width, height) * 2 - 32;
                    let readable = wrap_lines(error, text_width)
                        .into_iter()
                        .all(|line| find(&after, &error[line], ColorRole::Danger).is_some());
                    if rejected && height >= 164 {
                        assert!(readable, "save error: {context}");
                    }
                    assert!(rejected || !readable, "no save error: {context}");

                    discard(&mut view);
                    assert!(view.title_draft.is_none() && view.body_draft.is_none());
                    let closed = draw(&view, width, height);
                    let focus = role(ColorRole::Focus);
                    assert!(closed.pixels.chunks_exact(4).all(|pixel| pixel != focus));
                }
            }
        }
    }
}

#[test]
fn a_single_line_editor_draws_only_its_shared_focus_outline_and_caret() {
    let size = (240, 44);
    let (width, height) = (i32::from(size.0), i32::from(size.1));
    let field_x = margin(size.0, size.1) + super::CARD_PADDING;
    let field_width = width - 2 * field_x;
    let line_height = super::GLYPH_HEIGHT;
    let treatment = nagi_ui::focus_treatment();
    for locale in LOCALES {
        for edit in [INPUT_KEY_TAB, INPUT_KEY_ENTER] {
            let mut view = open(locale, &[note(1, Some(""))]);
            press(&mut view, edit);
            press(&mut view, KEY_A);
            press(&mut view, KEY_S);
            // Give the compact render room for just one line of the field.
            let canvas = show(&mut view, size);
            let (text_x, y) = find(&canvas, "as", ColorRole::TextPrimary)
                .expect("the edited field must be readable");
            let mut expected: Vec<_> = focus_outline::mask(
                width,
                height,
                (text_x + text_advance("as"), y - 1, 1, line_height + 2),
            )
            .collect();
            for inset in 0..i32::from(treatment.width_px) {
                let grow = i32::from(treatment.offset_px) + 1 + inset;
                let outline = focus_outline::mask(
                    width,
                    height,
                    (
                        field_x - grow,
                        y - grow,
                        field_width + 2 * grow,
                        line_height + 2 * grow,
                    ),
                );
                for (expected, outline) in expected.iter_mut().zip(outline) {
                    *expected |= outline;
                }
            }
            let focus = role(treatment.color);
            let actual = canvas.pixels.chunks_exact(4).map(|pixel| pixel == focus);
            if let Some(index) = actual
                .zip(expected)
                .position(|(actual, expected)| actual != expected)
            {
                let column = index % width as usize;
                let row = index / width as usize;
                panic!("{locale:?}, edit key {edit}, unexpected pixel at ({column}, {row}), field ({field_x}, {y})");
            }
            discard(&mut view);
            let closed = show(&mut view, size);
            assert!(closed.pixels.chunks_exact(4).all(|pixel| pixel != focus));
        }
    }
}

#[test]
fn every_assigned_size_draws_inside_the_card() {
    for locale in LOCALES {
        let mut title = open(locale, &[note(1, Some("body"))]);
        press(&mut title, INPUT_KEY_ENTER);
        let mut body = open(locale, &[note(1, Some("body"))]);
        press(&mut body, INPUT_KEY_TAB);
        body.refusal = Some(super::Refusal::Unconfirmed);
        let views = [
            NotesProductView::new(locale),
            open(locale, &[]),
            open(locale, &[note(1, Some("body")), note(2, Some("body"))]),
            open(locale, &[note(1, Some(&"abcdefghij".repeat(200)))]),
            title,
            body,
            open_unreadable(locale, 1, corrupt),
            open_trash(locale, &[]),
            open_trash(locale, &[note(1, Some("body")), note(2, Some("body"))]),
        ];
        for (index, view) in views.iter().enumerate() {
            for (width, height) in (1..=240)
                .step_by(13)
                .map(|height| (320, height))
                .chain((1..=240).step_by(13).map(|width| (width, 200)))
                .chain([(1, 1), (240, 44), (240, 43), (640, 480)])
            {
                let context = format!("{locale:?} view {index} {width}x{height}");
                assert_inside_card(&draw(view, width, height), &context);
            }
        }
    }
}

#[test]
fn key_hints_are_readable_on_a_narrow_surface() {
    for locale in LOCALES {
        for height in [200, 320] {
            for field in [INPUT_KEY_TAB, INPUT_KEY_ENTER] {
                let context = format!("{locale:?} {height} {field}");
                let mut view = open(locale, &[note(1, Some("body"))]);
                press(&mut view, field);
                let canvas = draw(&view, 240, height);
                let hint = view.localizer.text("product.editing_save_hint");
                assert_eq!(hint.split("  ").count(), 3, "{context}");
                for entry in hint.split("  ") {
                    assert!(has_hint(&canvas, entry), "{entry:?}: {context}");
                }
                assert_inside_card(&canvas, &context);

                // Enter saves and Escape cancels, as the hint says.
                press(&mut view, KEY_A);
                assert_eq!(
                    press(&mut view, INPUT_KEY_ENTER),
                    ProductInputOutcome::Refresh
                );
                assert_eq!(view.selected_document.as_ref().unwrap().revision, 2);
                press(&mut view, field);
                assert_eq!(
                    press(&mut view, INPUT_KEY_ESCAPE),
                    ProductInputOutcome::Refresh
                );
                assert!(view.title_draft.is_none() && view.body_draft.is_none());
            }
        }
    }
}

type OpenState = Box<dyn Fn() -> NotesProductView>;

#[test]
fn each_state_offers_exactly_the_keys_that_work() {
    // Key, and the catalog entry that offers it outside of editing.
    let keys = |view: &NotesProductView| {
        let edit: Vec<_> = view
            .localizer
            .text("product.save_hint")
            .split("  ")
            .map(str::to_owned)
            .collect();
        let text = |key| view.localizer.text(key).to_owned();
        [
            ("new", INPUT_KEY_ENTER, text("product.empty_hint")),
            ("title", INPUT_KEY_ENTER, edit[0].clone()),
            ("body", INPUT_KEY_TAB, edit[1].clone()),
            ("another", KEY_N, text("product.new_note_hint")),
            ("select", INPUT_KEY_DOWN, text("product.selection_hint")),
            ("close", INPUT_KEY_ESCAPE, text("product.close_hint")),
        ]
    };
    for locale in LOCALES {
        let states: [(&str, OpenState, &[&str]); 7] = [
            (
                "unavailable",
                Box::new(move || NotesProductView::new(locale)),
                &["close"],
            ),
            (
                "empty",
                Box::new(move || open(locale, &[])),
                &["new", "another", "close"],
            ),
            (
                "one note",
                Box::new(move || open(locale, &[note(1, Some("body"))])),
                &["title", "body", "another", "close"],
            ),
            (
                "two notes",
                Box::new(move || open(locale, &[note(1, Some("body")), note(2, Some("body"))])),
                &["title", "body", "another", "select", "close"],
            ),
            (
                "note without a paragraph",
                Box::new(move || open(locale, &[note(1, None)])),
                &["title", "another", "close"],
            ),
            (
                "only note unreadable",
                Box::new(move || open_unreadable(locale, 0, corrupt)),
                &["another", "close"],
            ),
            (
                "one of two notes unreadable",
                Box::new(move || open_unreadable(locale, 1, corrupt)),
                &["another", "select", "close"],
            ),
        ];
        for (state, open_state, offered) in states {
            for (width, height) in [(640, 480), (320, 200), (240, 200)] {
                let view = open_state();
                let canvas = draw(&view, width, height);
                for (action, code, hint) in keys(&view) {
                    let context = format!("{locale:?} {state} {width}x{height} {action}");
                    let expected = offered.contains(&action);
                    assert_eq!(has_hint(&canvas, &hint), expected, "{context}");

                    let mut view = open_state();
                    let selected = view.selected_index;
                    let outcome = press(&mut view, code);
                    let works = match action {
                        "new" | "another" => view.new_note_draft,
                        "title" => view.title_draft.is_some() && !view.new_note_draft,
                        "body" => view.body_draft.is_some(),
                        "select" => view.selected_index != selected,
                        _ => outcome == ProductInputOutcome::Close,
                    };
                    assert_eq!(works, expected, "handler: {context}");
                }
            }
        }
    }
}

#[test]
fn an_unreadable_note_is_named_and_the_others_stay_reachable() {
    let failures: [Failure; 4] = [
        corrupt,
        || {
            Err(StoreError::RevisionConflict {
                expected: 1,
                actual: 2,
            })
        },
        || Ok(None),
        // Another note than the one asked for.
        || Ok(Some(note(9, Some("hidden")))),
    ];
    for locale in LOCALES {
        for failure in failures {
            let mut view = open_unreadable(locale, 2, failure);
            let notice = view.localizer.text("product.unreadable_notice").to_owned();
            let position = view.localizer.text("product.note_position").to_owned();
            let unreadable = draw(&view, 320, 200);
            assert!(find(&unreadable, &notice, ColorRole::Warning).is_some());
            assert!(find(&unreadable, "Title", ColorRole::TextPrimary).is_some());
            let first = format!("{position} 1/3");
            assert!(find(&unreadable, &first, ColorRole::TextSecondary).is_some());
            assert!(find(&unreadable, "hidden", ColorRole::TextPrimary).is_none());

            // Nothing can be edited, and no key claims that a save failed.
            for code in [INPUT_KEY_ENTER, INPUT_KEY_TAB, KEY_A] {
                assert_eq!(press(&mut view, code), ProductInputOutcome::Unchanged);
            }
            assert!(view.refusal.is_none() && view.selected_document.is_none());
            assert!(view
                .fields()
                .iter()
                .all(|field| field.control.state.disabled));

            for (code, title) in [
                (INPUT_KEY_DOWN, "Older 2"),
                (INPUT_KEY_DOWN, "Older 1"),
                (INPUT_KEY_DOWN, "Title"),
                (INPUT_KEY_UP, "Older 1"),
            ] {
                assert_eq!(press(&mut view, code), ProductInputOutcome::Refresh);
                let canvas = draw(&view, 320, 200);
                assert!(find(&canvas, title, ColorRole::TextPrimary).is_some());
                let shown = find(&canvas, &notice, ColorRole::Warning).is_some();
                assert_eq!(shown, title == "Title", "{title}");
                let body = find(&canvas, "body", ColorRole::TextPrimary).is_some();
                assert_eq!(body, title != "Title", "{title}");
            }
        }
    }
}

#[test]
fn lost_storage_or_session_still_closes_the_whole_list() {
    let failures: [Failure; 5] = [
        || Err(StoreError::Unavailable),
        || Err(StoreError::Io("synthetic".to_owned())),
        || Err(StoreError::OutcomeUnknown),
        || Err(StoreError::SandboxViolation("synthetic".to_owned())),
        || Err(StoreError::SessionGateRejected),
    ];
    for locale in LOCALES {
        for failure in failures {
            let mut view = open_unreadable(locale, 1, failure);
            let disconnected = draw(&NotesProductView::new(locale), 320, 200);
            assert!(draw(&view, 320, 200).pixels == disconnected.pixels);
            for code in [INPUT_KEY_DOWN, INPUT_KEY_UP] {
                assert_eq!(press(&mut view, code), ProductInputOutcome::Unchanged);
            }
        }
    }
}

/// Opens three notes through an owner that answers the first read of a note,
/// the newest one, with `answer`.
fn open_through_owner(
    locale: Locale,
    answer: fn(&mut UnixStream),
) -> (NotesProductView, thread::JoinHandle<()>) {
    let (client, mut peer) = UnixStream::pair().unwrap();
    let owner = thread::spawn(move || {
        let store = InMemoryNoteStore::new();
        for id in 1..=3 {
            store.commit(&note(id, Some("body")), 0).unwrap();
        }
        let mut answer = Some(answer);
        while let Ok(request) = read_request(&mut peer) {
            let is_read = matches!(request, Request::LoadRevision { .. });
            match answer.take_if(|_| is_read) {
                Some(answer) => answer(&mut peer),
                None => write_reply(&mut peer, &dispatch(&store, request)).unwrap(),
            }
        }
    });
    let store = Arc::new(OwnerChannelNoteStore::new(client).unwrap());
    (NotesProductView::with_store(locale, store), owner)
}

#[test]
fn a_broken_owner_connection_does_not_offer_the_other_notes() {
    let answers: [fn(&mut UnixStream); 2] = [
        // Not a message.
        |peer| peer.write_all(&[0, 0, 0, 2, b'{', b'{']).unwrap(),
        // A valid message that does not answer the request.
        |peer| write_reply(peer, &Reply::Listed { notes: Vec::new() }).unwrap(),
    ];
    for locale in LOCALES {
        for answer in answers {
            let (mut view, owner) = open_through_owner(locale, answer);
            // The client has closed the connection.
            owner.join().unwrap();
            assert!(!view.note_unreadable);
            let disconnected = draw(&NotesProductView::new(locale), 320, 200);
            assert!(draw(&view, 320, 200).pixels == disconnected.pixels);
            for code in [INPUT_KEY_DOWN, INPUT_KEY_UP] {
                assert_eq!(press(&mut view, code), ProductInputOutcome::Unchanged);
            }
        }
    }
}

#[test]
fn a_damaged_note_from_the_owner_leaves_the_others_reachable() {
    for locale in LOCALES {
        let (mut view, owner) = open_through_owner(locale, |peer| {
            let document = Some("damaged".to_owned());
            write_reply(peer, &Reply::Loaded { document }).unwrap();
        });
        assert!(view.note_unreadable && view.selected_document.is_none());
        assert_eq!(
            press(&mut view, INPUT_KEY_DOWN),
            ProductInputOutcome::Refresh
        );
        let selected = view.selected_document.as_ref().map(|note| note.id);
        assert_eq!(selected, Some(ObjectId(2)));
        assert!(find(&draw(&view, 320, 200), "body", ColorRole::TextPrimary).is_some());
        drop(view);
        owner.join().unwrap();
    }
}

#[test]
fn a_body_that_goes_on_below_the_screen_is_marked() {
    let lines: Vec<_> = (10..60).map(|line| format!("line{line}")).collect();
    let long_line = "abcdefghij".repeat(200);
    for locale in LOCALES {
        for (width, height) in [(320, 200), (320, 240), (640, 480)] {
            let context = format!("{locale:?} {width}x{height}");
            for body in [&lines.join("\n"), &long_line] {
                let mut view = open(locale, &[note(1, Some(body))]);
                let canvas = draw(&view, width, height);
                assert!(find(&canvas, "\u{2026}", ColorRole::TextPrimary).is_some());
                assert_inside_card(&canvas, &context);
                // The mark takes no line away and is gone while editing.
                let first = &body[..6];
                assert!(find(&canvas, first, ColorRole::TextPrimary).is_some());
                press(&mut view, INPUT_KEY_TAB);
                let editing = draw(&view, width, height);
                assert!(find(&editing, "\u{2026}", ColorRole::TextPrimary).is_none());
            }
            let marked = draw(
                &open(locale, &[note(1, Some(&lines.join("\n")))]),
                width,
                height,
            );
            let last = lines
                .iter()
                .rfind(|line| find(&marked, line, ColorRole::TextPrimary).is_some())
                .unwrap();
            let with_mark = format!("{last}\u{2026}");
            assert!(find(&marked, &with_mark, ColorRole::TextPrimary).is_some());

            // A body that ends on the last line that fits is complete.
            let shown = lines.iter().position(|line| line == last).unwrap() + 1;
            let fitting = lines[..shown].join("\n");
            let whole = draw(&open(locale, &[note(1, Some(&fitting))]), width, height);
            assert!(find(&whole, last, ColorRole::TextPrimary).is_some());
            assert!(find(&whole, "\u{2026}", ColorRole::TextPrimary).is_none());
        }
    }
}

const SIZES: [(u16, u16); 4] = [(640, 480), (320, 200), (240, 200), (320, 164)];

fn numbered_lines() -> String {
    (10..60)
        .map(|line| format!("line{line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn paging_reaches_every_line_of_a_long_body_and_comes_back() {
    let unbroken: String = (100..1000).map(|part| part.to_string()).collect();
    for locale in LOCALES {
        for size in SIZES {
            for body in [&numbered_lines(), &unbroken] {
                let context = format!("{locale:?} {size:?}");
                let mut view = open(locale, &[note(1, Some(body)), note(2, Some("other"))]);
                press(&mut view, INPUT_KEY_DOWN);
                let first = show(&mut view, size);
                let hint = view.localizer.text("product.scroll_hint").to_owned();
                if size.1 >= 200 {
                    assert!(has_hint(&first, &hint), "{context}");
                }
                assert_eq!(
                    press(&mut view, INPUT_KEY_PAGE_UP),
                    ProductInputOutcome::Unchanged
                );

                let text_width = i32::from(size.0) - margin(size.0, size.1) * 2 - 32;
                let mut unread: Vec<_> = wrap_lines(body, text_width - text_advance("\u{2026}"))
                    .into_iter()
                    .map(|line| &body[line])
                    .rev()
                    .collect();
                let mut pages = 0;
                let mut canvas = show(&mut view, size);
                loop {
                    assert_inside_card(&canvas, &context);
                    // Pages follow each other without leaving out a line.
                    while unread
                        .pop_if(|line| find(&canvas, line, ColorRole::TextPrimary).is_some())
                        .is_some()
                    {}
                    let more = find(&canvas, "\u{2026}", ColorRole::TextPrimary).is_some();
                    let outcome = press(&mut view, INPUT_KEY_PAGE_DOWN);
                    assert_eq!(outcome == ProductInputOutcome::Refresh, more, "{context}");
                    if !more {
                        break;
                    }
                    pages += 1;
                    canvas = show(&mut view, size);
                }
                assert!(unread.is_empty(), "never shown: {unread:?} {context}");

                for _ in 0..pages {
                    assert_eq!(
                        press(&mut view, INPUT_KEY_PAGE_UP),
                        ProductInputOutcome::Refresh
                    );
                    canvas = show(&mut view, size);
                }
                assert!(canvas.pixels == first.pixels, "back at the top: {context}");
            }
        }
    }
}

#[test]
fn paging_is_offered_only_where_it_moves_the_body() {
    for locale in LOCALES {
        for (width, height) in (44..=480)
            .step_by(4)
            .map(|height| (320, height))
            .chain((60..=640).step_by(20).map(|width| (width, 200)))
        {
            for body in ["", "body", &numbered_lines()] {
                let context = format!("{locale:?} {width}x{height} {}", body.len());
                let mut view = open(locale, &[note(1, Some(body))]);
                let canvas = show(&mut view, (width, height));
                let hint = view.localizer.text("product.scroll_hint").to_owned();
                let offered = has_hint(&canvas, &hint);
                let moved = press(&mut view, INPUT_KEY_PAGE_DOWN) == ProductInputOutcome::Refresh;
                assert!(moved || !offered, "{context}");
                if moved {
                    assert!(show(&mut view, (width, height)).pixels != canvas.pixels);
                }
                assert!(!moved || body.len() > 4, "{context}");
            }
        }
    }
}

#[test]
fn the_scroll_position_belongs_to_the_note_being_read() {
    let body = numbered_lines();
    let size = (320, 200);
    for locale in LOCALES {
        let mut view = open(locale, &[note(1, Some(&body)), note(2, Some(&body))]);
        let top = show(&mut view, size);
        press(&mut view, INPUT_KEY_PAGE_DOWN);
        let scrolled = show(&mut view, size);
        assert!(scrolled.pixels != top.pixels);

        // Looking at the title or body editor, or at a new note, loses nothing.
        for code in [INPUT_KEY_ENTER, INPUT_KEY_TAB, KEY_N] {
            press(&mut view, code);
            let editing = show(&mut view, size);
            for page in [INPUT_KEY_PAGE_DOWN, INPUT_KEY_PAGE_UP] {
                assert_eq!(press(&mut view, page), ProductInputOutcome::Unchanged);
            }
            assert!(show(&mut view, size).pixels == editing.pixels);
            press(&mut view, INPUT_KEY_ESCAPE);
            assert!(show(&mut view, size).pixels == scrolled.pixels, "{code}");
        }

        // Another note starts at its first line, and so does coming back.
        press(&mut view, INPUT_KEY_DOWN);
        let other = show(&mut view, size);
        assert!(find(&other, "line10", ColorRole::TextPrimary).is_some());
        press(&mut view, INPUT_KEY_UP);
        assert!(show(&mut view, size).pixels == top.pixels);
    }
}

#[test]
fn n_starts_another_note_and_cancelling_returns_to_the_one_before() {
    for locale in LOCALES {
        let store = Arc::new(InMemoryNoteStore::new());
        for id in [1, 2] {
            store.commit(&note(id, Some("body")), 0).unwrap();
        }
        let mut view = NotesProductView::with_store(locale, store.clone());
        press(&mut view, INPUT_KEY_DOWN);
        let before = show(&mut view, (320, 200));

        assert_eq!(press(&mut view, KEY_N), ProductInputOutcome::Refresh);
        press(&mut view, KEY_A);
        let draft = show(&mut view, (320, 200));
        assert_field_visible(&draft, "a", "new title");
        assert!(find(&draft, "body", ColorRole::TextPrimary).is_none());
        discard(&mut view);
        assert!(show(&mut view, (320, 200)).pixels == before.pixels);
        assert_eq!(store.list(true).unwrap().len(), 2);

        // While a title or body is typed, `n` is a letter.
        press(&mut view, KEY_N);
        press(&mut view, KEY_N);
        assert_eq!(view.title_draft.as_deref(), Some("n"));
        assert_eq!(
            press(&mut view, INPUT_KEY_ENTER),
            ProductInputOutcome::Refresh
        );
        press(&mut view, INPUT_KEY_TAB);
        press(&mut view, KEY_N);
        press(&mut view, INPUT_KEY_ENTER);

        // The new note is saved next to the others and stays selected.
        let saved = view.selected_document.clone().unwrap();
        assert_eq!((saved.title.as_str(), saved.revision), ("n", 2));
        assert_eq!(saved.search_text(), "n");
        assert_eq!(view.notes[view.selected_index].id, saved.id);
        assert_eq!(view.notes.len(), 3);
        assert_eq!(store.list(false).unwrap().len(), 3);
        for id in [1, 2] {
            let kept = store.load(ObjectId(id)).unwrap().unwrap();
            assert_eq!((kept.revision, kept.search_text().as_str()), (1, "body"));
        }
    }
}

#[test]
fn n_works_from_an_unreadable_note_but_not_without_storage() {
    for locale in LOCALES {
        let mut view = open_unreadable(locale, 1, corrupt);
        let before = show(&mut view, (320, 200));
        assert_eq!(press(&mut view, KEY_N), ProductInputOutcome::Refresh);
        let notice = view.localizer.text("product.unreadable_notice").to_owned();
        let draft = show(&mut view, (320, 200));
        assert!(find(&draft, &notice, ColorRole::Warning).is_none());
        press(&mut view, INPUT_KEY_ESCAPE);
        assert!(show(&mut view, (320, 200)).pixels == before.pixels);

        let mut disconnected = NotesProductView::new(locale);
        assert_eq!(
            press(&mut disconnected, KEY_N),
            ProductInputOutcome::Unchanged
        );
        assert!(disconnected.refusal.is_none());
    }
}

const KEY_SPACE: u16 = 57;
const KEYPAD_ENTER: u16 = 96;

#[test]
fn spaces_are_typed_into_the_title_and_the_body() {
    for locale in LOCALES {
        let store = Arc::new(InMemoryNoteStore::new());
        store.commit(&note(1, Some("body")), 0).unwrap();
        let mut view = NotesProductView::with_store(locale, store.clone());
        // Outside a field, a space does nothing.
        assert_eq!(press(&mut view, KEY_SPACE), ProductInputOutcome::Unchanged);
        for (field, start) in [(INPUT_KEY_ENTER, "Title"), (INPUT_KEY_TAB, "body")] {
            press(&mut view, field);
            assert_field_visible(&show(&mut view, (320, 200)), start, "existing text");
            for code in [KEY_SPACE, KEY_A, KEY_SPACE, KEY_SPACE, KEY_S] {
                assert_eq!(press(&mut view, code), ProductInputOutcome::Refresh);
            }
            let typed = format!("{start} a  s");
            assert_field_visible(&show(&mut view, (320, 200)), &typed, "typed text");
            // The caret follows a space at the end.
            press(&mut view, KEY_SPACE);
            assert_field_visible(&show(&mut view, (320, 200)), &format!("{typed} "), "space");
            press(&mut view, INPUT_KEY_BACKSPACE);
            press(&mut view, INPUT_KEY_ENTER);
        }
        let saved = store.load(ObjectId(1)).unwrap().unwrap();
        assert_eq!(saved.title, "Title a  s");
        assert_eq!(saved.search_text(), "body a  s");
        assert_eq!(saved.revision, 3);
    }
}

#[test]
fn the_keypad_enter_key_works_like_enter() {
    let store = Arc::new(InMemoryNoteStore::new());
    let mut view = NotesProductView::with_store(Locale::EnUs, store.clone());
    // It starts the first note, saves its title and body, and edits the title.
    for code in [KEYPAD_ENTER, KEY_A, KEYPAD_ENTER, INPUT_KEY_TAB, KEY_S] {
        assert_eq!(press(&mut view, code), ProductInputOutcome::Refresh);
    }
    press(&mut view, KEYPAD_ENTER);
    assert!(view.title_draft.is_none() && view.body_draft.is_none());
    press(&mut view, KEYPAD_ENTER);
    assert_eq!(view.title_draft.as_deref(), Some("a"));
    let saved = store.list(false).unwrap().remove(0);
    assert_eq!((saved.title.as_str(), saved.revision), ("a", 2));
    assert_eq!(
        press(&mut open_unreadable(Locale::EnUs, 0, corrupt), KEYPAD_ENTER),
        ProductInputOutcome::Unchanged
    );
}

#[test]
fn a_title_is_edited_from_its_current_text() {
    for locale in LOCALES {
        let store = Arc::new(InMemoryNoteStore::new());
        let mut long = note(1, Some("body"));
        long.title = "日".repeat(MAX_TITLE_INPUT_BYTES);
        store.commit(&long, 0).unwrap();
        let mut view = NotesProductView::with_store(locale, store.clone());
        let before = show(&mut view, (320, 200));

        // Leaving the title as it was saves nothing.
        for end in [INPUT_KEY_ESCAPE, INPUT_KEY_ENTER] {
            press(&mut view, INPUT_KEY_ENTER);
            assert_eq!(view.title_draft.as_deref(), Some(long.title.as_str()));
            assert_eq!(press(&mut view, end), ProductInputOutcome::Refresh);
            assert!(view.title_draft.is_none());
            assert!(show(&mut view, (320, 200)).pixels == before.pixels);
        }
        assert_eq!(store.load(long.id).unwrap().unwrap().revision, 1);

        // A title over the typing limit can be shortened, not extended.
        press(&mut view, INPUT_KEY_ENTER);
        assert_eq!(press(&mut view, KEY_A), ProductInputOutcome::SaveRejected);
        press(&mut view, INPUT_KEY_BACKSPACE);
        press(&mut view, INPUT_KEY_ENTER);
        let saved = store.load(long.id).unwrap().unwrap();
        assert_eq!(saved.title, "日".repeat(MAX_TITLE_INPUT_BYTES - 1));
    }
}

#[test]
fn a_title_of_spaces_only_is_not_saved() {
    let store = Arc::new(InMemoryNoteStore::new());
    let mut view = NotesProductView::with_store(Locale::EnUs, store.clone());
    for code in [KEY_N, KEY_SPACE, KEY_SPACE] {
        press(&mut view, code);
    }
    assert_eq!(
        press(&mut view, INPUT_KEY_ENTER),
        ProductInputOutcome::SaveRejected
    );
    assert_eq!(view.title_draft.as_deref(), Some("  "));
    assert!(store.list(true).unwrap().is_empty());
}

#[test]
fn clicking_the_old_cancel_position_never_discards_an_edited_note() {
    for locale in LOCALES {
        let store = Arc::new(InMemoryNoteStore::new());
        let original = store.commit(&note(1, Some("body")), 0).unwrap();
        let mut view = NotesProductView::with_store(locale, store.clone());
        press(&mut view, INPUT_KEY_ENTER);
        press(&mut view, KEY_A);
        show(&mut view, (320, 200));
        let former_cancel = view
            .pointer_controls
            .iter()
            .find(|control| control.code == Some(INPUT_KEY_ESCAPE))
            .unwrap()
            .target;
        assert_eq!(
            click(&mut view, former_cancel.x, former_cancel.y),
            ProductInputOutcome::Refresh
        );
        assert!(view.discard_asked);
        show(&mut view, (320, 200));
        let discard = view
            .pointer_controls
            .iter()
            .find(|control| control.code == Some(INPUT_KEY_ESCAPE))
            .unwrap()
            .target;
        assert!(!discard.contains(former_cancel.x as u16, former_cancel.y as u16));
        click(&mut view, former_cancel.x, former_cancel.y);
        assert_eq!(view.title_draft.as_deref(), Some("Titlea"));
        assert_eq!(store.load(original.id).unwrap().unwrap(), original);

        if view.discard_asked {
            let keep = view
                .pointer_controls
                .iter()
                .find(|control| control.code.is_none())
                .unwrap()
                .target;
            assert_eq!(
                click(&mut view, keep.x, keep.y),
                ProductInputOutcome::Refresh
            );
        }
        show(&mut view, (320, 200));
        let save = view
            .pointer_controls
            .iter()
            .find(|control| control.code == Some(INPUT_KEY_ENTER))
            .unwrap()
            .target;
        assert_eq!(
            click(&mut view, save.x, save.y),
            ProductInputOutcome::Refresh
        );
        let updated = store.load(original.id).unwrap().unwrap();
        assert_eq!(updated.title, "Titlea");
        assert_eq!(updated.blocks, original.blocks);
        assert_eq!(updated.revision, original.revision + 1);
    }
}

#[test]
fn notes_discards_wheel_remainder_when_leaving_and_returning_to_read_mode() {
    let mut view = open(Locale::EnUs, &[note(1, Some(&numbered_lines()))]);
    let size = (320, 200);
    show(&mut view, size);
    assert!(view.body_extent.max_scroll >= 3);
    assert_eq!(
        wheel_over_notes_body(&mut view, -60),
        ProductInputOutcome::Unchanged
    );
    press(&mut view, INPUT_KEY_TAB);
    show(&mut view, size);
    assert!(view.body_draft.is_some());
    press(&mut view, INPUT_KEY_ESCAPE);
    show(&mut view, size);
    assert!(view.body_draft.is_none());

    assert_eq!(
        wheel_over_notes_body(&mut view, -60),
        ProductInputOutcome::Unchanged
    );
    assert_eq!(view.body_scroll, 0);
    assert_eq!(
        wheel_over_notes_body(&mut view, -60),
        ProductInputOutcome::Refresh
    );
    assert_eq!(view.body_scroll, 3);
}

fn wheel_over_notes_body(view: &mut NotesProductView, vertical: i16) -> ProductInputOutcome {
    let target = view.body_wheel_target.expect("scrollable body");
    wheel_notes_at(view, target.x, target.y, vertical)
}

fn wheel_notes_at(
    view: &mut NotesProductView,
    x: i32,
    y: i32,
    vertical: i16,
) -> ProductInputOutcome {
    view.apply_input(SurfaceInputEvent {
        surface_id: 1,
        surface_generation: 1,
        focus_generation: 1,
        sequence: 1,
        kind: SurfaceInputKind::PointerWheel {
            x: x as u16,
            y: y as u16,
            horizontal: 0,
            vertical,
        },
    })
}

#[test]
fn notes_wheel_reaches_the_visible_scroll_track_but_not_its_outside_edge() {
    let mut view = open(Locale::JaJp, &[note(1, Some(&numbered_lines()))]);
    let canvas = show(&mut view, (320, 200));
    let body = view.body_wheel_target.unwrap();
    let track_x = body.x + body.width + 2;
    let y = body.y + 1;
    assert_eq!(
        pixel(&canvas, track_x, y),
        Some(role(ColorRole::TextSecondary))
    );
    assert_eq!(
        wheel_notes_at(&mut view, track_x + 2, y, -120),
        ProductInputOutcome::Unchanged
    );
    assert_eq!(view.body_scroll, 0);
    assert_eq!(
        wheel_notes_at(&mut view, track_x, y, -120),
        ProductInputOutcome::Refresh
    );
    assert_eq!(view.body_scroll, 3);
}

#[test]
fn leaving_the_notes_body_with_the_pointer_drops_the_partial_wheel_notch() {
    let mut view = open(Locale::JaJp, &[note(1, Some(&numbered_lines()))]);
    show(&mut view, (320, 200));
    let track = view.body_scrollbar.unwrap().track;
    let motion = |x| SurfaceInputEvent {
        surface_id: 1,
        surface_generation: 1,
        focus_generation: 1,
        sequence: 1,
        kind: SurfaceInputKind::PointerMotion {
            x,
            y: track.y as u16,
        },
    };
    assert_eq!(
        wheel_over_notes_body(&mut view, -60),
        ProductInputOutcome::Unchanged
    );
    for x in [(track.x + track.width) as u16, track.x as u16] {
        assert_eq!(view.apply_input(motion(x)), ProductInputOutcome::Unchanged);
    }
    assert_eq!(
        wheel_over_notes_body(&mut view, -60),
        ProductInputOutcome::Unchanged
    );
    assert_eq!(view.body_scroll, 0);
    assert_eq!(
        wheel_over_notes_body(&mut view, -60),
        ProductInputOutcome::Refresh
    );
    assert_eq!(view.body_scroll, 3);
}

#[test]
fn paging_with_the_keyboard_does_not_carry_a_partial_wheel_notch() {
    let mut view = open(Locale::EnUs, &[note(1, Some(&numbered_lines()))]);
    let size = (320, 200);
    show(&mut view, size);
    assert_eq!(
        wheel_over_notes_body(&mut view, -60),
        ProductInputOutcome::Unchanged
    );
    assert_eq!(
        press(&mut view, INPUT_KEY_PAGE_DOWN),
        ProductInputOutcome::Refresh
    );
    show(&mut view, size);
    let page = view.body_scroll;
    assert!(page + 3 < view.body_extent.max_scroll);
    assert_eq!(
        wheel_over_notes_body(&mut view, -60),
        ProductInputOutcome::Unchanged
    );
    assert_eq!(view.body_scroll, page);
    assert_eq!(
        wheel_over_notes_body(&mut view, -60),
        ProductInputOutcome::Refresh
    );
    assert_eq!(view.body_scroll, page + 3);
}

#[test]
fn clicking_the_notes_scroll_track_starts_a_fresh_wheel_gesture() {
    let mut view = open(Locale::JaJp, &[note(1, Some(&numbered_lines()))]);
    let size = (320, 200);
    show(&mut view, size);
    let track = view.body_scrollbar.unwrap().track;
    assert_eq!(
        wheel_over_notes_body(&mut view, -60),
        ProductInputOutcome::Unchanged
    );
    assert_eq!(
        click(&mut view, track.x, track.y + track.height - 1),
        ProductInputOutcome::Refresh
    );
    let page = view.body_extent.visible_lines.saturating_sub(1).max(1);
    assert_eq!(view.body_scroll, page);
    show(&mut view, size);

    assert_eq!(
        wheel_over_notes_body(&mut view, -60),
        ProductInputOutcome::Unchanged
    );
    assert_eq!(view.body_scroll, page);
    assert_eq!(
        wheel_over_notes_body(&mut view, -60),
        ProductInputOutcome::Refresh
    );
    assert_eq!(view.body_scroll, page + 3);
    assert!(!view.has_unsaved_text());
}

#[test]
fn primary_click_pages_notes_above_or_below_the_drawn_scroll_thumb() {
    let mut view = open(Locale::EnUs, &[note(1, Some(&numbered_lines()))]);
    let size = (320, 200);
    show(&mut view, size);
    let track = view.body_scrollbar.unwrap().track;
    let page = view.body_extent.visible_lines.saturating_sub(1).max(1);
    let click = |view: &mut NotesProductView, y, button, pressed| {
        view.apply_input(SurfaceInputEvent {
            surface_id: 1,
            surface_generation: 1,
            focus_generation: 1,
            sequence: 1,
            kind: SurfaceInputKind::PointerButton {
                x: track.x as u16,
                y: y as u16,
                button,
                pressed,
            },
        })
    };

    let bottom = track.y + track.height - 1;
    for (y, button, pressed) in [(bottom, 2, true), (bottom, 1, false), (track.y, 1, true)] {
        assert_eq!(
            click(&mut view, y, button, pressed),
            ProductInputOutcome::Unchanged
        );
    }
    assert_eq!(view.body_scroll, 0);
    assert_eq!(
        click(&mut view, bottom, 1, true),
        ProductInputOutcome::Refresh
    );
    assert_eq!(view.body_scroll, page);
    let scrolled = show(&mut view, size);
    assert_eq!(
        pixel(&scrolled, track.x, track.y),
        Some(role(ColorRole::Border))
    );
    assert_eq!(
        click(&mut view, track.y, 1, true),
        ProductInputOutcome::Refresh
    );
    assert_eq!(view.body_scroll, 0);
    assert!(!view.has_unsaved_text());
}
