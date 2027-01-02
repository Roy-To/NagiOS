use super::{
    agenda, editor_form, event_detail, event_editor, glyph, pointer_content, rgba, unavailable,
    wrap_hint, wrap_text, AgendaView, DetailMode, EditorError, InitialFrame,
};
use crate::owner_channel::{dispatch_request, read_request, write_reply, CalendarOwnerClient};
use crate::product::CalendarProductRuntime;
use crate::snapshot_session::{CalendarSnapshotProvider, SnapshotProviderError};
use nagi_calendar_core::day_view::{list_day, DisplayPolicy};
use nagi_calendar_core::model::{CalendarId, Event, EventDraft, Schedule};
use nagi_calendar_core::store::{EventStore, InMemoryStore, SequentialIds};
use nagi_calendar_core::time::{Date, FixedClock};
use nagi_calendar_core::AppId;
use nagi_calendar_input_adapter::{CalendarEditor, CalendarKey};
use nagi_desktop_surface_contract::{
    InputSecurityMode, SurfaceClientConfig, SurfaceInputKind, SurfaceOwnerBinding, SurfaceReady,
    SurfaceServer, SurfaceServerError,
};
use nagi_localization::{text, Locale};
use nagi_persistence_contract::{ConditionalWriteOutcome, Revision, Snapshot};
use nagi_ui::interaction::KeyCode;
use nagi_ui::{AccessibleField, AccessibleRole, ColorRole, KeyboardOperation};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::time::Duration;

mod agenda_keys;
mod agenda_layout;
mod dates;
mod delete_time;
mod detail;
mod discard;
mod editor_caret;
mod editor_focus;
mod field_errors;
mod fit_sweep;
mod queued_input;
mod save_failure;
mod stale_key;
mod typing;

const LOCALES: [Locale; 2] = [Locale::EnUs, Locale::JaJp];
const LABELS: [&str; 5] = [
    "calendar.field.title",
    "calendar.field.start_date",
    "calendar.field.start_time",
    "calendar.field.end_date",
    "calendar.field.end_time",
];

thread_local! {
    /// Glyph pixels of text that fell outside the canvas since the last
    /// `take_text_off_canvas`: a line cut at an edge.
    static TEXT_OFF_CANVAS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn note_text_off_canvas() {
    TEXT_OFF_CANVAS.with(|count| count.set(count.get() + 1));
}

/// How much text was cut at an edge of the canvas since the last call.
fn take_text_off_canvas() -> usize {
    TEXT_OFF_CANVAS.with(|count| count.replace(0))
}

fn ready(max_width: u16, max_height: u16) -> SurfaceReady {
    SurfaceReady {
        surface_id: 19,
        surface_generation: 7,
        max_width,
        max_height,
    }
}

fn pixel(frame: &InitialFrame, x: i32, y: i32) -> Option<[u8; 4]> {
    if x < 0 || y < 0 || x >= i32::from(frame.width) || y >= i32::from(frame.height) {
        return None;
    }
    let offset = (y as usize * usize::from(frame.width) + x as usize) * 4;
    frame.rgba8[offset..offset + 4].try_into().ok()
}

/// Whether `value` is completely readable at this position: every glyph pixel
/// has the text color and everything between the glyphs is one background.
/// Overlapping text, a covering box and clipping at the edge all fail this.
fn readable_at(frame: &InitialFrame, value: &str, color: [u8; 4], x: i32, y: i32) -> bool {
    let mut background = None;
    let mut left = x;
    for character in value.chars() {
        let glyph = glyph(character);
        for row in 0..9 {
            for column in 0..i32::from(glyph.advance) {
                let set = row < i32::from(glyph.height)
                    && column < i32::from(glyph.width)
                    && glyph.rows[row as usize] & (1 << (i32::from(glyph.width) - 1 - column)) != 0;
                let Some(actual) = pixel(frame, left + column, y + row) else {
                    return false;
                };
                if set {
                    if actual != color {
                        return false;
                    }
                } else if actual == color || *background.get_or_insert(actual) != actual {
                    return false;
                }
            }
        }
        left += i32::from(glyph.advance);
    }
    true
}

fn find(frame: &InitialFrame, value: &str, role: ColorRole) -> Option<(i32, i32)> {
    let color = rgba(role);
    // Only try positions where the first pixel of the first glyph is drawn.
    let first = glyph(value.chars().next()?);
    let row = first.rows.iter().position(|&bits| bits != 0)?;
    let column = i32::from(first.width) - 1 - first.rows[row].ilog2() as i32;
    frame
        .rgba8
        .chunks_exact(4)
        .enumerate()
        .filter(|(_, actual)| *actual == color)
        .map(|(index, _)| {
            let width = usize::from(frame.width);
            (
                (index % width) as i32 - column,
                (index / width) as i32 - row as i32,
            )
        })
        .find(|&(x, y)| readable_at(frame, value, color, x, y))
}

fn assert_hint_readable(frame: &InitialFrame, locale: Locale, key: &str, context: &str) {
    for part in text(locale, key).split("  ") {
        assert!(
            find(frame, part, ColorRole::TextSecondary).is_some(),
            "hint {part:?} is not readable: {context}"
        );
    }
}

fn editor(title: &str, focused: usize) -> CalendarEditor {
    let mut editor = CalendarEditor::new(
        CalendarId::new("cal_1").unwrap(),
        Date::new(2026, 12, 8).unwrap(),
    )
    .unwrap();
    for character in title.chars() {
        editor.handle(CalendarKey::Text(character));
    }
    for _ in 0..focused {
        editor.handle(CalendarKey::Navigation(KeyCode::Tab));
    }
    assert_eq!(editor.focused(), focused);
    editor
}

#[test]
fn unavailable_frame_uses_the_selected_system_locale() {
    let english = unavailable(ready(800, 600), Locale::EnUs);
    let japanese = unavailable(ready(800, 600), Locale::JaJp);

    assert_eq!((english.width, english.height), (320, 200));
    assert_ne!(english.rgba8, japanese.rgba8);
}

#[test]
fn unavailable_frame_draws_the_title_in_the_selected_locale() {
    let english = unavailable(ready(800, 600), Locale::EnUs);
    let japanese = unavailable(ready(800, 600), Locale::JaJp);

    assert!(find(&english, "Calendar", ColorRole::TextPrimary).is_some());
    assert!(find(
        &japanese,
        text(Locale::JaJp, "calendar.title"),
        ColorRole::TextPrimary
    )
    .is_some());
    assert!(find(&japanese, "Calendar", ColorRole::TextPrimary).is_none());
}

#[test]
fn compact_unavailable_calendar_keeps_the_whole_message_inside_its_card() {
    for locale in LOCALES {
        let width = 152;
        let height = 76;
        let frame = unavailable(ready(width, height), locale);
        let lines = super::wrap_text(text(locale, "calendar.load_failed"), i32::from(width) - 36);
        assert!(lines.len() > 1);
        let card_y = 8;
        for line in lines {
            let (x, y) = find(&frame, &line, ColorRole::TextPrimary)
                .unwrap_or_else(|| panic!("{locale:?}: missing {line:?}"));
            assert_eq!(x, 18);
            assert!(y >= card_y && y + super::GLYPH_HEIGHT < i32::from(height) - card_y);
        }
        assert!(find(
            &frame,
            text(locale, "calendar.title"),
            ColorRole::TextPrimary
        )
        .is_some());
    }
}

#[test]
fn editor_fields_error_and_hint_never_cover_each_other() {
    for locale in LOCALES {
        for height in [200, 164] {
            for invalid in [false, true] {
                for focused in 0..5 {
                    let context = format!("{locale:?} {height} invalid={invalid} focus={focused}");
                    let editor = editor("Plan1", focused);
                    let frame = event_editor(
                        ready(320, height),
                        locale,
                        &editor,
                        true,
                        invalid.then_some(EditorError::InvalidInput),
                    );

                    assert!(
                        find(
                            &frame,
                            text(locale, "calendar.create_title"),
                            ColorRole::TextPrimary
                        )
                        .is_some(),
                        "{context}"
                    );
                    for (index, key) in LABELS.into_iter().enumerate() {
                        let (_, y) = find(&frame, text(locale, key), ColorRole::TextSecondary)
                            .unwrap_or_else(|| panic!("label {index} unreadable: {context}"));
                        let value = &editor.fields()[index];
                        assert!(
                            (0..320).any(|x| readable_at(
                                &frame,
                                value,
                                rgba(ColorRole::TextPrimary),
                                x,
                                y
                            )),
                            "value {index} unreadable: {context}"
                        );
                        // Only the focused field has the frame around it.
                        assert_eq!(
                            pixel(&frame, 8, y) == Some(rgba(ColorRole::Border)),
                            index == focused,
                            "focus frame {index}: {context}"
                        );
                    }
                    assert_eq!(
                        find(
                            &frame,
                            text(locale, "calendar.invalid_edit"),
                            ColorRole::TextSecondary
                        )
                        .is_some(),
                        invalid,
                        "error: {context}"
                    );
                    assert_hint_readable(&frame, locale, "calendar.edit_text_hint", &context);
                }
            }
        }
    }
}

#[test]
fn focused_editor_field_stays_visible_when_not_all_fields_fit() {
    for locale in LOCALES {
        for (focused, label) in LABELS.into_iter().enumerate() {
            let context = format!("{locale:?} focus={focused}");
            let editor = editor("Plan1", focused);
            let frame = event_editor(
                ready(320, 112),
                locale,
                &editor,
                true,
                Some(EditorError::InvalidInput),
            );
            let (_, y) = find(&frame, text(locale, label), ColorRole::TextSecondary)
                .unwrap_or_else(|| panic!("focused label unreadable: {context}"));
            assert_eq!(
                pixel(&frame, 8, y),
                Some(rgba(ColorRole::Border)),
                "{context}"
            );
            assert!(
                find(
                    &frame,
                    text(locale, "calendar.invalid_edit"),
                    ColorRole::TextSecondary
                )
                .is_some(),
                "{context}"
            );
            assert_hint_readable(&frame, locale, "calendar.edit_text_hint", &context);
        }
    }
}

#[test]
fn a_very_low_editor_drops_whole_lines_instead_of_overlapping_them() {
    // The Desktop contract only rejects a zero size, so every height is valid.
    // One field needs 18 rows and the error 16 more.
    for locale in LOCALES {
        for height in 18..=112 {
            for invalid in [false, true] {
                for focused in [0, 4] {
                    let context = format!("{locale:?} {height} invalid={invalid} focus={focused}");
                    let editor = editor("Plan1", focused);
                    let frame = event_editor(
                        ready(320, height),
                        locale,
                        &editor,
                        true,
                        invalid.then_some(EditorError::InvalidInput),
                    );

                    let label = text(locale, LABELS[focused]);
                    let (_, y) = find(&frame, label, ColorRole::TextSecondary)
                        .unwrap_or_else(|| panic!("focused label unreadable: {context}"));
                    let value = &editor.fields()[focused];
                    let color = rgba(ColorRole::TextPrimary);
                    assert!(
                        (0..320).any(|x| readable_at(&frame, value, color, x, y)),
                        "focused value unreadable: {context}"
                    );
                    // Nothing may be drawn over the frame around the field.
                    let border = Some(rgba(ColorRole::Border));
                    assert!(
                        (8..312).all(|x| pixel(&frame, x, y - 6) == border
                            && pixel(&frame, x, y + 11) == border),
                        "focus frame is covered: {context}"
                    );

                    let error = text(locale, "calendar.invalid_edit");
                    assert_eq!(
                        find(&frame, error, ColorRole::TextSecondary).is_some(),
                        invalid && height >= 34,
                        "error: {context}"
                    );
                    let hint = text(locale, "calendar.edit_text_hint");
                    let parts = hint.split("  ").count();
                    let readable = hint
                        .split("  ")
                        .filter(|part| find(&frame, part, ColorRole::TextSecondary).is_some())
                        .count();
                    assert!(
                        readable == parts || (readable == 0 && height < 78),
                        "{readable} of {parts} hint entries: {context}"
                    );
                }
            }
        }
    }
}

#[test]
fn an_editor_too_small_for_one_field_still_draws_a_frame() {
    for locale in LOCALES {
        for (width, height) in [(1, 1), (128, 1), (320, 17), (1, 200), (128, 90)] {
            for invalid in [false, true] {
                let editor = editor("Plan1", 4);
                let frame = event_editor(
                    ready(width, height),
                    locale,
                    &editor,
                    true,
                    invalid.then_some(EditorError::InvalidInput),
                );
                assert_eq!((frame.width, frame.height), (width, height));
            }
        }
    }
}

#[test]
fn a_long_title_shows_its_end_while_typing_and_its_start_otherwise() {
    let title = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ12";
    assert_eq!(title.len(), 64);
    for locale in LOCALES {
        let typing = event_editor(ready(320, 164), locale, &editor(title, 0), true, None);
        assert!(find(&typing, &title[48..], ColorRole::TextPrimary).is_some());
        let elsewhere = event_editor(ready(320, 164), locale, &editor(title, 1), true, None);
        assert!(find(&elsewhere, &title[..16], ColorRole::TextPrimary).is_some());
    }
}

#[test]
fn editor_metadata_matches_the_drawn_labels_focus_and_form_error() {
    for locale in LOCALES {
        for invalid in [false, true] {
            // The fifth Tab press covers the wrap back to the first field.
            for tabs in 0..=5 {
                let mut editor = editor("Plan1", 0);
                for _ in 0..tabs {
                    editor.handle(CalendarKey::Navigation(KeyCode::Tab));
                }
                let form = editor_form(&editor, invalid.then_some(EditorError::InvalidInput));
                let frame = event_editor(
                    ready(320, 164),
                    locale,
                    &editor,
                    true,
                    invalid.then_some(EditorError::InvalidInput),
                );
                assert_eq!(form.fields.len(), 5);
                for (index, field) in form.fields.iter().enumerate() {
                    AccessibleField::new(field.control, field.error_message).unwrap();
                    assert_eq!(field.control.role, AccessibleRole::TextField);
                    assert_eq!(field.control.keyboard, KeyboardOperation::EditText);
                    assert!(field.control.focusable);
                    assert_eq!(field.control.state.focused, index == tabs % 5);
                    // The form error does not say which field is wrong.
                    assert!(!field.control.state.invalid);

                    let label = text(locale, field.control.name.as_str());
                    assert_eq!(label, text(locale, LABELS[index]));
                    let (_, y) = find(&frame, label, ColorRole::TextSecondary).unwrap();
                    assert_eq!(
                        pixel(&frame, 8, y) == Some(rgba(ColorRole::Border)),
                        field.control.state.focused
                    );
                }
                assert_eq!(form.error.is_some(), invalid);
                if let Some(error) = form.error {
                    assert_eq!(error.role, AccessibleRole::Alert);
                    let message = text(locale, error.name.as_str());
                    assert_eq!(message, text(locale, "calendar.invalid_edit"));
                    assert!(find(&frame, message, ColorRole::TextSecondary).is_some());
                }
            }
        }
    }
}

#[test]
fn narrow_editor_keeps_whole_title_and_error_glyphs_inside_margins() {
    let editor = editor("Plan1", 0);
    let width = 42;
    let height = 64;
    for locale in LOCALES {
        for (creating, title_key) in [
            (true, "calendar.create_title"),
            (false, "calendar.edit_title"),
        ] {
            let frame = event_editor(
                ready(width, height),
                locale,
                &editor,
                creating,
                Some(EditorError::InvalidInput),
            );
            for (key, color, margin, y) in [
                (title_key, ColorRole::TextPrimary, 8, 8),
                (
                    "calendar.invalid_edit",
                    ColorRole::TextSecondary,
                    12,
                    i32::from(height) - 14,
                ),
            ] {
                let value = text(locale, key);
                let right = i32::from(width) - margin;
                let shown = super::fitting_start(value, right - margin);
                assert!(!shown.is_empty() && shown.len() < value.len());
                assert!(
                    readable_at(&frame, shown, rgba(color), margin, y),
                    "{locale:?} {key}: visible glyphs"
                );
                let text_end = margin + super::text_width(shown);
                for x in text_end..i32::from(width) {
                    for row in y..y + super::GLYPH_HEIGHT {
                        assert_eq!(
                            pixel(&frame, x, row),
                            Some(rgba(ColorRole::Canvas)),
                            "{locale:?} {key}: blank after last whole glyph at ({x}, {row})"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn narrow_editor_only_draws_complete_keyboard_shortcuts() {
    let editor = editor("Plan1", 0);
    let height = 164;
    let hint_color = ColorRole::TextSecondary;
    for locale in LOCALES {
        let hints = text(locale, "calendar.edit_text_hint");
        let shortest = hints
            .split("  ")
            .min_by_key(|part| super::text_width(part))
            .unwrap();
        let width = (16 + super::text_width(shortest)) as u16;
        let frame = event_editor(ready(width, height), locale, &editor, true, None);
        assert!(find(&frame, shortest, hint_color).is_some(), "{locale:?}");
        let hint_rows = wrap_hint(hints, i32::from(width) - 16).len() as i32;
        let start = i32::from(height) - 14 - (hint_rows - 1) * (super::GLYPH_HEIGHT + 2);
        for y in start..i32::from(height) {
            for x in i32::from(width) - 8..i32::from(width) {
                assert_eq!(
                    pixel(&frame, x, y),
                    Some(rgba(ColorRole::Canvas)),
                    "{locale:?}: shortcut spills into the right margin at ({x}, {y})"
                );
            }
        }
        let tiny = event_editor(ready(16, height), locale, &editor, true, None);
        for y in start..i32::from(height) {
            for x in 0..16 {
                assert_eq!(
                    pixel(&tiny, x, y),
                    Some(rgba(ColorRole::Canvas)),
                    "{locale:?}: partial shortcut at ({x}, {y})"
                );
            }
        }
    }
}

#[test]
fn title_only_editor_exposes_and_draws_one_field() {
    let (_, events) = stored_events();
    let editor = CalendarEditor::edit(events[0].draft.clone());
    let form = editor_form(&editor, None);
    assert_eq!(form.fields.len(), 1);
    assert!(form.fields[0].control.state.focused);
    for locale in LOCALES {
        let frame = event_editor(
            ready(320, 164),
            locale,
            &editor,
            false,
            Some(EditorError::InvalidInput),
        );
        assert!(find(&frame, "Synthetic 1", ColorRole::TextPrimary).is_some());
        assert!(find(&frame, text(locale, LABELS[1]), ColorRole::TextSecondary).is_none());
    }
}

/// Holds one snapshot and counts the writes the product asked for.
struct MemoryOwner {
    snapshot: Snapshot,
    writes: usize,
    reads: usize,
    /// Set by a test to refuse every read from then on.
    session_over: Arc<AtomicBool>,
    /// How the next writes go wrong. Later ones are applied.
    failures: std::collections::VecDeque<WriteFailure>,
    elsewhere: Arc<Elsewhere>,
}

/// Lets a test replace the snapshot as another writer would.
struct Elsewhere {
    next: Mutex<Option<Snapshot>>,
    reading: Barrier,
}

#[derive(Clone, Copy, Debug)]
enum WriteFailure {
    NotApplied,
    Conflict,
    /// The write is applied, but its caller is not told.
    Unknown,
}

impl MemoryOwner {
    fn new(snapshot: Snapshot) -> Self {
        Self {
            snapshot,
            writes: 0,
            reads: 0,
            session_over: Default::default(),
            failures: Default::default(),
            elsewhere: Arc::new(Elsewhere {
                next: Mutex::new(None),
                reading: Barrier::new(2),
            }),
        }
    }

    fn failing(snapshot: Snapshot, failures: &[WriteFailure]) -> Self {
        Self {
            failures: failures.iter().copied().collect(),
            ..Self::new(snapshot)
        }
    }
}

impl CalendarSnapshotProvider for MemoryOwner {
    fn read_snapshot(&mut self) -> Result<Option<Snapshot>, SnapshotProviderError> {
        self.reads += 1;
        if self.session_over.load(Ordering::SeqCst) {
            return Err(SnapshotProviderError::Unavailable);
        }
        let next = self.elsewhere.next.lock().unwrap().take();
        if let Some(next) = next {
            // This read still answers with the old snapshot, once the test has
            // sent its key. The product reads the new one with that key.
            self.elsewhere.reading.wait();
            self.elsewhere.reading.wait();
            return Ok(Some(std::mem::replace(&mut self.snapshot, next)));
        }
        Ok(Some(self.snapshot.clone()))
    }

    fn create_initial(&mut self, _: &[u8]) -> ConditionalWriteOutcome<SnapshotProviderError> {
        panic!("navigation must not create a snapshot")
    }

    fn replace(
        &mut self,
        expected: Revision,
        bytes: &[u8],
    ) -> ConditionalWriteOutcome<SnapshotProviderError> {
        assert_eq!(expected, self.snapshot.revision);
        self.writes += 1;
        let error = SnapshotProviderError::Unavailable;
        let failure = self.failures.pop_front();
        match failure {
            Some(WriteFailure::NotApplied) => return ConditionalWriteOutcome::NotApplied { error },
            Some(WriteFailure::Conflict) => {
                return ConditionalWriteOutcome::Conflict {
                    current_revision: Some(expected),
                }
            }
            Some(WriteFailure::Unknown) | None => {}
        }
        let revision = Revision::new(expected.get() + 1).unwrap();
        self.snapshot = Snapshot::new(revision, bytes.to_vec());
        if failure.is_some() {
            return ConditionalWriteOutcome::OutcomeUnknown { error };
        }
        ConditionalWriteOutcome::Applied { revision }
    }
}

/// Five all-day events that are on today's agenda whatever the host clock says.
fn stored_events() -> (Snapshot, Vec<Event>) {
    stored_events_with("")
}

fn stored_events_with(description: &str) -> (Snapshot, Vec<Event>) {
    stored(5, description)
}

fn stored(count: usize, description: &str) -> (Snapshot, Vec<Event>) {
    let mut store = InMemoryStore::new(FixedClock(1_000_000), SequentialIds::new(), 16).unwrap();
    let calendar = store.create_calendar("Synthetic", None).unwrap();
    for index in 1..=count {
        let mut draft = EventDraft::new(
            calendar.id.clone(),
            format!("Synthetic {index}"),
            Schedule::AllDay {
                start: Date::new(2000, 1, 1).unwrap(),
                end_exclusive: Date::new(2100, 1, 1).unwrap(),
            },
        );
        draft.description = description.to_owned();
        store.create(draft).unwrap();
    }
    let events = store.list(&calendar.id, 16).unwrap();
    let snapshot = Snapshot::new(
        Revision::new(1).unwrap(),
        store.snapshot().to_bytes().unwrap(),
    );
    (snapshot, events)
}

fn assert_selected_row_visible(frame: &InitialFrame, event: &Event, context: &str) {
    let (x, y) = find(frame, &event.draft.title, ColorRole::TextPrimary)
        .unwrap_or_else(|| panic!("{} is off screen: {context}", event.draft.title));
    let focus = Some(rgba(ColorRole::Focus));
    // The whole row is framed: walk down the left border to the closed corner.
    let left = x - 8;
    let bottom = (y..i32::from(frame.height))
        .take_while(|&row| pixel(frame, left, row) == focus)
        .last()
        .unwrap_or_else(|| panic!("{} has no focus frame: {context}", event.draft.title));
    assert_eq!(pixel(frame, left + 100, bottom), focus, "{context}");
}

#[test]
fn agenda_draws_the_selected_row_wherever_it_is_in_the_list() {
    let (_, events) = stored_events();
    let policy = DisplayPolicy::tokyo().unwrap();
    let day = Date::new(2026, 12, 8).unwrap();
    let rows = list_day(&events, day, &policy, 16).unwrap();
    assert_eq!(rows.len(), 5);
    for locale in LOCALES {
        for height in [200, 164] {
            for event in &rows {
                let context = format!("{locale:?} {height}");
                let frame = agenda(
                    ready(320, height),
                    locale,
                    day,
                    false,
                    &rows,
                    Some(&event.id),
                    &policy,
                )
                .frame;
                assert_selected_row_visible(&frame, event, &context);
                for key in ["day", "select", "open", "new", "close"] {
                    let key = format!("calendar.agenda_key.{key}");
                    assert_hint_readable(&frame, locale, &key, &context);
                }
            }
        }
    }
}

/// Marks a key code given to `next_frame` as let go instead of pressed.
const RELEASED: u16 = 0x8000;

/// Drives the real product loop over its Desktop and owner streams. `drive`
/// presses keys and gets the next presented frame. It ends on the agenda,
/// where Escape closes the product. Returns the owner with what it stores.
fn run_product(
    size: (u16, u16),
    owner: MemoryOwner,
    drive: impl FnOnce(&mut dyn FnMut(&[u16]) -> InitialFrame),
) -> MemoryOwner {
    const ESCAPE: u16 = 1;
    run_product_until(size, owner, drive, &[ESCAPE])
}

/// Leaves an editor whose input was changed: Escape asks first, then discards.
/// Returns the screen after that.
fn discard(next_frame: &mut dyn FnMut(&[u16]) -> InitialFrame) -> InitialFrame {
    const ESCAPE: u16 = 1;
    let question = text(Locale::EnUs, "calendar.discard_confirm");
    let asked = next_frame(&[ESCAPE]);
    assert!(find(&asked, question, ColorRole::TextSecondary).is_some());
    let left = next_frame(&[ESCAPE]);
    assert!(find(&left, question, ColorRole::TextSecondary).is_none());
    left
}

/// The `last` keys must close the product without another frame.
fn run_product_until(
    size: (u16, u16),
    owner: MemoryOwner,
    drive: impl FnOnce(&mut dyn FnMut(&[u16]) -> InitialFrame),
    last: &[u16],
) -> MemoryOwner {
    let (owner, ended) = run_product_to_its_end(size, owner, drive, last);
    ended.unwrap();
    owner
}

/// Also returns how the product ended.
fn run_product_to_its_end(
    size: (u16, u16),
    owner: MemoryOwner,
    drive: impl FnOnce(&mut dyn FnMut(&[u16]) -> InitialFrame),
    last: &[u16],
) -> (MemoryOwner, std::io::Result<()>) {
    let key = |code: u16| SurfaceInputKind::Key {
        code: code & !RELEASED,
        pressed: code & RELEASED == 0,
    };
    let last: Vec<_> = last.iter().copied().map(key).collect();
    run_product_with_inputs(
        size,
        owner,
        |next_frame| {
            drive(&mut |codes| next_frame(&codes.iter().copied().map(key).collect::<Vec<_>>()))
        },
        &last,
    )
}

fn run_product_with_inputs(
    size: (u16, u16),
    owner: MemoryOwner,
    drive: impl FnOnce(&mut dyn FnMut(&[SurfaceInputKind]) -> InitialFrame),
    last: &[SurfaceInputKind],
) -> (MemoryOwner, std::io::Result<()>) {
    run_product_with_final_inputs(size, owner, |next_frame| {
        drive(next_frame);
        last.to_vec()
    })
}

fn run_product_with_final_inputs(
    size: (u16, u16),
    owner: MemoryOwner,
    drive: impl FnOnce(&mut dyn FnMut(&[SurfaceInputKind]) -> InitialFrame) -> Vec<SurfaceInputKind>,
) -> (MemoryOwner, std::io::Result<()>) {
    let (owner_client, mut owner_stream) = UnixStream::pair().unwrap();
    let owner_thread = std::thread::spawn(move || {
        let mut provider = owner;
        while let Ok(request) = read_request(&mut owner_stream) {
            let reply = dispatch_request(&mut provider, request);
            write_reply(&mut owner_stream, &reply).unwrap();
        }
        provider
    });

    let (surface, desktop) = UnixStream::pair().unwrap();
    desktop
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let ready = ready(size.0, size.1);
    let binding = SurfaceOwnerBinding::new("calendar-session", 44, 5, 19, 7).unwrap();
    let config = SurfaceClientConfig {
        app_id: AppId::from_identifier(b"org.nagi.calendar"),
        desktop_id: AppId::from_identifier(b"org.nagi.desktop"),
        correlation_id: ready.correlation_id(),
    };
    let mut server = SurfaceServer::with_input_support(
        desktop,
        binding,
        config,
        ready,
        nagi_desktop_surface_contract::SurfaceInputSupport::PointerWheel,
    )
    .unwrap();
    server.initialize().unwrap();
    server.focus(1).unwrap();
    let app = std::thread::spawn(move || {
        let mut runtime = CalendarProductRuntime::from_inherited_stream(surface).unwrap();
        runtime
            .install_owner_channel(CalendarOwnerClient::new(owner_client))
            .unwrap();
        runtime.run_agenda(Locale::EnUs)
    });

    let mut next_frame = |inputs: &[SurfaceInputKind]| {
        for &kind in inputs {
            assert!(server
                .dispatch_input(InputSecurityMode::Ordinary, kind)
                .unwrap());
        }
        while server.receive_frame().unwrap() != Some(true) {}
        let frame = server.presented_frame().unwrap();
        InitialFrame {
            width: frame.width,
            height: frame.height,
            rgba8: frame.pixels.clone(),
        }
    };
    let last = drive(&mut next_frame);

    for &kind in &last {
        server
            .dispatch_input(InputSecurityMode::Ordinary, kind)
            .unwrap();
    }
    loop {
        match server.receive_frame() {
            Ok(None) | Err(SurfaceServerError::PeerClosed) => break,
            Ok(Some(committed)) => assert!(!committed, "{last:?} changed the screen"),
            Err(error) => panic!("{last:?} did not close the product: {error:?}"),
        }
    }
    let ended = app.join().unwrap();
    (owner_thread.join().unwrap(), ended)
}

/// Product frames may include a pointer toolbar below the renderer's content.
fn product_content_matches(frame: &InitialFrame, rendered: &InitialFrame) -> bool {
    frame.width == rendered.width
        && frame.height >= rendered.height
        && frame.rgba8.starts_with(&rendered.rgba8)
}

#[test]
fn product_agenda_keeps_the_selection_visible_and_opens_that_event() {
    const UP: u16 = 103;
    const DOWN: u16 = 108;
    const ENTER: u16 = 28;
    const ESCAPE: u16 = 1;

    for height in [200, 164] {
        let (snapshot, events) = stored_events();
        let policy = DisplayPolicy::tokyo().unwrap();
        let day = Date::new(2026, 12, 8).unwrap();
        let rows = list_day(&events, day, &policy, 16).unwrap();

        let ready = ready(320, height);
        let owner = run_product((320, height), MemoryOwner::new(snapshot), |next_frame| {
            assert_selected_row_visible(&next_frame(&[]), &rows[0], "first frame");
            for event in &rows[1..4] {
                assert_selected_row_visible(&next_frame(&[DOWN]), event, "down");
            }
            let detail = next_frame(&[ENTER]);
            let content = pointer_content(ready).unwrap_or(ready);
            let expected = event_detail(
                content,
                Locale::EnUs,
                &rows[3],
                &policy,
                DetailMode::Read,
                0,
            );
            assert!(
                product_content_matches(&detail, &expected.frame),
                "Enter opened another event"
            );
            assert_selected_row_visible(&next_frame(&[ESCAPE]), &rows[3], "back from detail");
            for event in rows[..3].iter().rev() {
                assert_selected_row_visible(&next_frame(&[UP]), event, "up");
            }
        });
        assert_eq!(owner.writes, 0, "navigation must not write a snapshot");
    }
}

#[test]
fn short_unavailable_calendar_preserves_the_first_readable_line_and_card_border() {
    let (width, height) = (152, 54);
    for locale in LOCALES {
        let frame = unavailable(ready(width, height), locale);
        let lines = super::wrap_text(text(locale, "calendar.load_failed"), i32::from(width) - 36);
        assert!(lines.len() > 1, "the fixture must need multiple lines");
        assert!(
            readable_at(&frame, &lines[0], rgba(ColorRole::TextPrimary), 18, 26),
            "{locale:?}: the first line of the error is missing"
        );
        let ink = rgba(ColorRole::TextPrimary);
        for (index, pixel) in frame.rgba8.chunks_exact(4).enumerate() {
            if pixel == ink {
                let (x, y) = (index % usize::from(width), index / usize::from(width));
                assert!((18..usize::from(width) - 18).contains(&x));
                assert!((9..usize::from(height) - 9).contains(&y));
            }
        }
    }
}
