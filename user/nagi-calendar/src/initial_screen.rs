//! Product-side fallback frame for the normal Calendar surface.
//!
//! Until C1 supplies the Session-bound Calendar snapshot provider, showing an
//! empty agenda would imply that no saved events exist. Reuse Calendar's
//! existing localized load-failure copy instead. The selected locale
//! arrives through the existing trusted Desktop launch arguments; it is not
//! part of the SurfaceReady wire contract.

use nagi_calendar_canvas_adapter::{AgendaCanvas, AgendaCanvasRect};
use nagi_calendar_core::day_view::DisplayPolicy;
#[cfg(test)]
use nagi_calendar_core::model::EventId;
use nagi_calendar_core::model::{Event, Schedule};
use nagi_calendar_core::time::{Date, LocalDateTime, DAY, SECOND};
use nagi_calendar_input_adapter::{CalendarEditor, EditorProblem};
use nagi_desktop_surface_contract::SurfaceReady;
use nagi_localization::{text, Locale};
use nagi_ui::interaction::ComponentKind;
use nagi_ui::text::{fit_prefix_by_advance, fit_suffix_by_advance, MessageKey};
use nagi_ui::{
    color, role_for_component, spacing, typography, AccessibleField, AccessibleNode,
    AccessibleState, Color, ColorRole, KeyboardOperation, SpacingRole, ThemeMode, TypeRole,
};

#[path = "../../nagi-init/src/font_japanese_generated.rs"]
mod generated_font;

const DEFAULT_WIDTH: u16 = 320;
const DEFAULT_HEIGHT: u16 = 200;

const GLYPH_HEIGHT: i32 = 9;
const EDITOR_LABELS: [&str; 5] = [
    "calendar.field.title",
    "calendar.field.start_date",
    "calendar.field.start_time",
    "calendar.field.end_date",
    "calendar.field.end_time",
];
/// How many characters after the caret of a long value stay in view.
const CARET_LOOKAHEAD: usize = 3;
const EDITOR_VALUE_X: i32 = 142;
const EDITOR_BOX_HEIGHT: i32 = 18;
const EDITOR_ROW_PITCH: i32 = 23;
/// An agenda row with the title only, for a surface too low for a whole row.
const COMPACT_ROW_HEIGHT: i32 = GLYPH_HEIGHT + 8;
/// Between the frame of an agenda row and its text, as in `render_agenda`.
const ROW_PADDING: i32 = 8;
const DETAIL_LINE_PITCH: i32 = GLYPH_HEIGHT + 2;
const DETAIL_TIGHT_GAP: i32 = 4;

const POINTER_BAR_HEIGHT: u16 = 20;
const POINTER_FULL_WIDTH: u16 = 280;
const POINTER_MIN_WIDTH: u16 = 128;

pub(super) fn pointer_content(ready: SurfaceReady) -> Option<SurfaceReady> {
    (ready.max_width >= POINTER_MIN_WIDTH && ready.max_height >= 150).then(|| SurfaceReady {
        max_height: ready.max_height.min(DEFAULT_HEIGHT) - POINTER_BAR_HEIGHT,
        ..ready
    })
}

pub(super) fn pointer_contains(rect: AgendaCanvasRect, x: u16, y: u16) -> bool {
    (rect.x..rect.x + rect.width).contains(&i32::from(x))
        && (rect.y..rect.y + rect.height).contains(&i32::from(y))
}

/// Extends the content frame with a row of controls and returns its hit targets.
pub(super) fn pointer_bar(
    frame: &mut InitialFrame,
    locale: Locale,
    labels: &[(u16, &str); 4],
) -> Vec<(u16, AgendaCanvasRect)> {
    let mut bar = Canvas::new(frame.width, POINTER_BAR_HEIGHT);
    bar.fill(
        0,
        0,
        i32::from(frame.width),
        i32::from(POINTER_BAR_HEIGHT),
        rgba(ColorRole::Canvas),
    );
    let mut targets = Vec::new();
    // Narrow screens still let the user leave the current view. In the discard
    // prompt, retain Keep instead of putting Discard in the sole control.
    let compact;
    let labels = if frame.width < POINTER_FULL_WIDTH {
        compact = labels
            .iter()
            .copied()
            .find(|&(code, key)| code == 1 || key == "calendar.pointer.keep");
        compact.as_slice()
    } else {
        labels.as_slice()
    };
    let slot_width = (i32::from(frame.width) - 16) / labels.len().max(1) as i32;
    for (index, &(code, key)) in labels.iter().enumerate() {
        if key.is_empty() {
            continue;
        }
        let label = text(locale, key);
        let width = slot_width - 4;
        if label.is_empty() || width < text_width(label) + 8 {
            continue;
        }
        let x = 8 + index as i32 * slot_width;
        bar.fill(x, 2, width, 16, rgba(ColorRole::Surface));
        bar.frame(x, 2, width, 16, rgba(ColorRole::Border));
        bar.text(x + 4, 5, label, rgba(ColorRole::TextSecondary));
        targets.push((
            code,
            AgendaCanvasRect::new(x, i32::from(frame.height) + 2, width, 16),
        ));
    }
    frame.height += POINTER_BAR_HEIGHT;
    frame.rgba8.extend(bar.rgba8);
    targets
}

pub(super) struct InitialFrame {
    pub width: u16,
    pub height: u16,
    pub rgba8: Vec<u8>,
}

pub(super) fn unavailable(ready: SurfaceReady, locale: Locale) -> InitialFrame {
    let width = ready.max_width.min(DEFAULT_WIDTH);
    let height = ready.max_height.min(DEFAULT_HEIGHT);
    let mut canvas = Canvas::new(width, height);
    canvas.fill(
        0,
        0,
        i32::from(width),
        i32::from(height),
        rgba(ColorRole::Canvas),
    );

    let card_x = 8;
    let card_width = i32::from(width).saturating_sub(16).max(0);
    let card_height = 104.min(i32::from(height).saturating_sub(16).max(0));
    let card_y = (i32::from(height) - card_height) / 2;
    canvas.fill(
        card_x,
        card_y,
        card_width,
        card_height,
        rgba(ColorRole::Surface),
    );
    canvas.frame(
        card_x,
        card_y,
        card_width,
        card_height,
        rgba(ColorRole::Border),
    );

    let text_x = card_x + 10;
    let text_width = card_width - 20;
    let (title_top, message_top) = if card_height >= 80 { (17, 48) } else { (4, 18) };
    let card_text_bottom = card_height - 2;
    let primary = rgba(ColorRole::TextPrimary);
    if title_top + GLYPH_HEIGHT <= card_text_bottom {
        canvas.text(
            text_x,
            card_y + title_top,
            fitting_start(text(locale, "calendar.title"), text_width),
            primary,
        );
    }
    for (row, line) in wrap_text(text(locale, "calendar.load_failed"), text_width)
        .iter()
        .enumerate()
    {
        let top = message_top + row as i32 * DETAIL_LINE_PITCH;
        if top + GLYPH_HEIGHT > card_text_bottom {
            break;
        }
        canvas.text(
            text_x,
            card_y + top,
            fitting_start(line, text_width),
            primary,
        );
    }

    InitialFrame {
        width,
        height,
        rgba8: canvas.rgba8,
    }
}

pub(super) struct AgendaView {
    pub frame: InitialFrame,
    pub pointer_rows: Vec<(usize, AgendaCanvasRect)>,
    #[cfg_attr(not(test), allow(dead_code))]
    pub screen: AccessibleNode,
    /// Whether the selected event and at least the start of its title are on
    /// the frame. Enter may only open an event the user can see is selected.
    pub shows_selection: bool,
}

/// What the agenda is. Its heading and the message of an empty day are drawn
/// from this.
fn agenda_screen(empty: bool) -> AccessibleNode {
    AccessibleNode {
        role: role_for_component(if empty {
            ComponentKind::EmptyState
        } else {
            ComponentKind::List
        }),
        name: MessageKey::new("calendar.title"),
        description: empty.then_some(MessageKey::new("calendar.empty")),
        state: AccessibleState {
            focused: !empty,
            ..AccessibleState::new()
        },
        focusable: !empty,
        keyboard: if empty {
            KeyboardOperation::None
        } else {
            KeyboardOperation::NavigateAndActivate
        },
    }
}

/// The keys that do something on the agenda. `opens` tells whether Enter may
/// open the selected event.
fn agenda_hint(locale: Locale, events: usize, opens: bool) -> String {
    [
        ("calendar.agenda_key.day", true),
        ("calendar.agenda_key.select", events > 1),
        ("calendar.agenda_key.open", opens),
        ("calendar.agenda_key.new", true),
        ("calendar.agenda_key.close", true),
    ]
    .into_iter()
    .filter(|&(_, works)| works)
    .map(|(key, _)| text(locale, key))
    .collect::<Vec<_>>()
    .join("  ")
}

/// The lines around the agenda list, from the most to the fewest.
#[derive(Clone, Copy, Eq, PartialEq)]
enum AgendaLines {
    All,
    /// Without the note about the clock.
    HeadingAndHint,
    Hint,
    None,
}

#[cfg(test)]
pub(super) fn agenda(
    ready: SurfaceReady,
    locale: Locale,
    day: Date,
    clock_missing: bool,
    rows: &[Event],
    selected_event: Option<&EventId>,
    policy: &DisplayPolicy,
) -> AgendaView {
    let selected_index =
        selected_event.and_then(|event_id| rows.iter().position(|event| &event.id == event_id));
    agenda_with_selected_index(
        ready,
        locale,
        day,
        clock_missing,
        rows,
        selected_index,
        policy,
    )
}

pub(super) fn agenda_with_selected_index(
    ready: SurfaceReady,
    locale: Locale,
    day: Date,
    clock_missing: bool,
    rows: &[Event],
    selected_index: Option<usize>,
    policy: &DisplayPolicy,
) -> AgendaView {
    let width = ready.max_width.min(DEFAULT_WIDTH);
    let height = ready.max_height.min(DEFAULT_HEIGHT);
    let screen = agenda_screen(rows.is_empty());
    let heading = format!("{} {}", text(locale, screen.name.as_str()), full_date(day));
    let selected_index = selected_index.filter(|&index| index < rows.len());
    let title_room = i32::from(width) - 2 * (8 + ROW_PADDING);
    let names_row = |index: usize| {
        !shown_start(&rows[index].draft.title, title_room)
            .trim()
            .is_empty()
    };
    let names_selection = selected_index.is_some_and(names_row);
    let hint_width = i32::from(width) - 16;
    // The hint is only drawn along with the selected row, never alone.
    let mut hint: Vec<String> = wrap_hint(
        &agenda_hint(locale, rows.len(), names_selection),
        hint_width,
    )
    .iter()
    .flat_map(|line| wrap_text(line, hint_width))
    .collect();
    // A key name cut at the edge would name another key: all of it or none.
    let hint_top = i32::from(height) - 14 - (hint.len() as i32 - 1) * (GLYPH_HEIGHT + 2);
    if hint_top < 0 || hint.iter().any(|line| text_width(line) > hint_width) {
        hint.clear();
    }
    // The heading names the day. Where it is too long, the date alone does.
    let heading = whole_or_shortened(&heading, hint_width)
        .filter(|shown| shown == &heading)
        .or_else(|| whole_or_shortened(&full_date(day), hint_width));
    let clock_note = whole_or_shortened(text(locale, "calendar.clock_unavailable"), hint_width);

    let draw = |(lines, compact): (AgendaLines, bool)| {
        let mut canvas = Canvas::new(width, height);
        canvas.fill(
            0,
            0,
            i32::from(width),
            i32::from(height),
            rgba(ColorRole::Canvas),
        );
        let top = match lines {
            AgendaLines::All => 32,
            AgendaLines::HeadingAndHint => 20,
            AgendaLines::Hint | AgendaLines::None => 0,
        };
        if let Some(heading) = heading.as_deref().filter(|_| top > 0) {
            canvas.text(8, 8, heading, rgba(ColorRole::TextPrimary));
        }
        if let Some(note) = clock_note
            .as_deref()
            .filter(|_| clock_missing && lines == AgendaLines::All)
        {
            canvas.text(8, 21, note, rgba(ColorRole::TextSecondary));
        }
        let mut bottom = i32::from(height);
        if lines != AgendaLines::None {
            let hint_y = bottom - 14 - (hint.len() as i32 - 1) * (GLYPH_HEIGHT + 2);
            for (row, line) in hint.iter().enumerate() {
                canvas.text(
                    8,
                    hint_y + row as i32 * (GLYPH_HEIGHT + 2),
                    line,
                    rgba(ColorRole::TextSecondary),
                );
            }
            bottom = hint_y - if lines == AgendaLines::All { 10 } else { 3 };
        }

        let mut pointer_rows = Vec::new();
        // The number of rows or, for an empty day, of messages that fit.
        let shown = if let Some(message) = screen.description {
            let y = (top + 16).min(bottom - GLYPH_HEIGHT);
            // Too narrow for even its start, the message leaves its line empty.
            let shown = whole_or_shortened(text(locale, message.as_str()), i32::from(width) - 20);
            if let Some(shown) = shown.filter(|_| y >= top) {
                canvas.text(12, y, &shown, rgba(ColorRole::TextSecondary));
            }
            usize::from(y >= top)
        } else if compact {
            let visible = ((bottom - top) / COMPACT_ROW_HEIGHT).max(0) as usize;
            let first = selected_index.map_or(0, |index| (index + 1).saturating_sub(visible));
            let mut row = AgendaCanvasRect::new(8, top, i32::from(width) - 16, COMPACT_ROW_HEIGHT);
            for (index, event) in rows.iter().enumerate().skip(first).take(visible) {
                let (surface, border) = if selected_index == Some(index) {
                    (ColorRole::Selection, ColorRole::Focus)
                } else {
                    (ColorRole::Surface, ColorRole::Border)
                };
                canvas.fill(row.x, row.y, row.width, row.height, rgba(surface));
                canvas.frame(row.x, row.y, row.width, row.height, rgba(border));
                AgendaCanvas::text(
                    &mut canvas,
                    AgendaCanvasRect::new(
                        row.x + ROW_PADDING,
                        row.y + 4,
                        row.width - 2 * ROW_PADDING,
                        GLYPH_HEIGHT,
                    ),
                    &event.draft.title,
                    color(ThemeMode::Light, ColorRole::TextPrimary),
                    TypeRole::Body,
                );
                pointer_rows.push((index, row));
                row.y += COMPACT_ROW_HEIGHT;
            }
            pointer_rows.len()
        } else {
            let bounds = AgendaCanvasRect::new(8, top, i32::from(width) - 16, bottom - top);
            canvas.fill_rect(bounds, color(ThemeMode::Light, ColorRole::Canvas));
            canvas.frame_rect(bounds, color(ThemeMode::Light, ColorRole::Border));
            let row_height = agenda_row_height();
            let visible = if row_height > 0 {
                (bounds.height / row_height).max(0) as usize
            } else {
                0
            };
            let first = selected_index.map_or(0, |index| (index + 1).saturating_sub(visible));
            let count = rows.len().saturating_sub(first).min(visible);
            for (offset, event) in rows[first..].iter().take(count).enumerate() {
                let index = first + offset;
                let row_bounds = AgendaCanvasRect::new(
                    bounds.x,
                    bounds
                        .y
                        .saturating_add((offset as i32).saturating_mul(row_height)),
                    bounds.width,
                    row_height,
                );
                pointer_rows.push((index, row_bounds));
                render_agenda_row(
                    &mut canvas,
                    row_bounds,
                    event,
                    selected_index == Some(index),
                    day,
                    policy,
                    locale,
                );
            }
            count
        };
        (canvas, shown, pointer_rows)
    };
    // Give up lines around the list until something of it fits, then the time
    // in each row. The key hint goes last: the detail also shows the time, but
    // nothing else names the keys.
    let (canvas, shown, mut pointer_rows) = [
        (AgendaLines::All, false),
        (AgendaLines::HeadingAndHint, false),
        (AgendaLines::Hint, false),
        (AgendaLines::HeadingAndHint, true),
        (AgendaLines::Hint, true),
    ]
    .into_iter()
    .map(draw)
    .find(|(_, shown, _)| *shown > 0)
    .unwrap_or_else(|| draw((AgendaLines::None, true)));
    pointer_rows.retain(|&(index, _)| names_row(index));

    AgendaView {
        frame: InitialFrame {
            width,
            height,
            rgba8: canvas.rgba8,
        },
        screen,
        shows_selection: shown > 0 && names_selection,
        pointer_rows,
    }
}

fn agenda_row_height() -> i32 {
    let horizontal_padding = i32::from(spacing(SpacingRole::Small));
    let line_gap = i32::from(spacing(SpacingRole::XSmall));
    let title_line_height = i32::from(typography(TypeRole::BodyStrong).line_height_px);
    let schedule_line_height = i32::from(typography(TypeRole::SecondaryBody).line_height_px);
    horizontal_padding * 2 + title_line_height + line_gap + schedule_line_height
}

fn render_agenda_row(
    canvas: &mut Canvas,
    bounds: AgendaCanvasRect,
    event: &Event,
    selected: bool,
    day: Date,
    policy: &DisplayPolicy,
    locale: Locale,
) {
    let horizontal_padding = i32::from(spacing(SpacingRole::Small));
    let vertical_padding = horizontal_padding;
    let line_gap = i32::from(spacing(SpacingRole::XSmall));
    let title_line_height = i32::from(typography(TypeRole::BodyStrong).line_height_px);
    let schedule_line_height = i32::from(typography(TypeRole::SecondaryBody).line_height_px);
    let text_width = bounds.width.saturating_sub(horizontal_padding * 2).max(0);
    let (surface, border, title_role) = if selected {
        (ColorRole::Selection, ColorRole::Focus, TypeRole::BodyStrong)
    } else {
        (ColorRole::Surface, ColorRole::Border, TypeRole::Body)
    };
    canvas.fill_rect(bounds, color(ThemeMode::Light, surface));
    canvas.frame_rect(bounds, color(ThemeMode::Light, border));
    AgendaCanvas::text(
        canvas,
        AgendaCanvasRect::new(
            bounds.x.saturating_add(horizontal_padding),
            bounds.y.saturating_add(vertical_padding),
            text_width,
            title_line_height,
        ),
        &event.draft.title,
        color(ThemeMode::Light, ColorRole::TextPrimary),
        title_role,
    );
    AgendaCanvas::text(
        canvas,
        AgendaCanvasRect::new(
            bounds.x.saturating_add(horizontal_padding),
            bounds
                .y
                .saturating_add(vertical_padding + title_line_height + line_gap),
            text_width,
            schedule_line_height,
        ),
        &schedule_label(&event.draft.schedule, day, policy, locale),
        color(ThemeMode::Light, ColorRole::TextSecondary),
        TypeRole::SecondaryBody,
    );
}

/// Why the editor cannot save the event.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum EditorError {
    /// The focused field needs a title.
    TitleRequired,
    /// The focused field is not a date or a time.
    InvalidDateTime,
    /// The focused field puts the end at or before the start.
    EndNotAfterStart,
    /// The event is not valid for a reason no one field explains.
    InvalidInput,
    /// The input is fine, but the store refused the event.
    NotSaved,
    /// Another writer changed the event since the editor opened, so saving
    /// would undo that change.
    EventChanged,
    /// Another writer deleted the event since the editor opened.
    EventDeleted,
    /// Escape would discard changed input. Pressed again it does.
    DiscardAsked,
}

impl From<EditorProblem> for EditorError {
    fn from(problem: EditorProblem) -> Self {
        match problem {
            EditorProblem::TitleRequired => Self::TitleRequired,
            EditorProblem::InvalidDateTime => Self::InvalidDateTime,
            EditorProblem::EndNotAfterStart => Self::EndNotAfterStart,
            EditorProblem::Other => Self::InvalidInput,
        }
    }
}

impl EditorError {
    const fn message(self) -> MessageKey {
        MessageKey::new(match self {
            Self::TitleRequired => "calendar.title_required",
            Self::InvalidDateTime => "calendar.invalid_date_time",
            Self::EndNotAfterStart => "calendar.end_not_after_start",
            Self::InvalidInput => "calendar.invalid_edit",
            Self::NotSaved => "calendar.save_failed",
            Self::EventChanged => "calendar.event_changed",
            Self::EventDeleted => "calendar.event_deleted",
            Self::DiscardAsked => "calendar.discard_confirm",
        })
    }

    /// Whether the focused field is what has to be corrected.
    const fn is_about_the_focused_field(self) -> bool {
        matches!(
            self,
            Self::TitleRequired | Self::InvalidDateTime | Self::EndNotAfterStart
        )
    }
}

/// The fields and form error of the editor. The renderer draws labels, the
/// focus frame and the error from this, so what is on screen matches the
/// metadata. A surface too low for every line shows only part of it.
struct EditorForm {
    fields: Vec<AccessibleField>,
    /// Drawn once for the form. A field is marked invalid too when the error is
    /// about that field.
    error: Option<AccessibleNode>,
}

fn editor_form(editor: &CalendarEditor, error: Option<EditorError>) -> EditorForm {
    let field_error = error
        .filter(|error| error.is_about_the_focused_field())
        .map(EditorError::message);
    let fields = EDITOR_LABELS
        .iter()
        .take(editor.field_count())
        .enumerate()
        .map(|(index, label)| {
            let focused = editor.focused() == index;
            let error_message = field_error.filter(|_| focused);
            AccessibleField {
                control: AccessibleNode {
                    role: role_for_component(ComponentKind::TextField),
                    name: MessageKey::new(label),
                    description: None,
                    state: AccessibleState {
                        focused,
                        invalid: error_message.is_some(),
                        ..AccessibleState::new()
                    },
                    focusable: true,
                    keyboard: KeyboardOperation::EditText,
                },
                error_message,
            }
        })
        .collect();
    let error = error.map(|error| AccessibleNode {
        role: role_for_component(ComponentKind::ErrorState),
        name: error.message(),
        description: None,
        state: AccessibleState::new(),
        focusable: false,
        keyboard: KeyboardOperation::None,
    });
    EditorForm { fields, error }
}

/// The question whether to discard the input, wrapped for a screen of its own.
/// `None` where the surface is too small to show all of it.
fn discard_question(ready: SurfaceReady, locale: Locale) -> Option<Vec<String>> {
    let width = i32::from(ready.max_width.min(DEFAULT_WIDTH)) - 16;
    let height = i32::from(ready.max_height.min(DEFAULT_HEIGHT));
    let question = text(locale, EditorError::DiscardAsked.message().as_str());
    let lines = wrap_text(question, width);
    let fits = lines.len() as i32 * (GLYPH_HEIGHT + 2) - 2 <= height
        && lines.iter().all(|line| text_width(line) <= width);
    fits.then_some(lines)
}

/// Whether the editor can ask before it discards the input. Where it cannot,
/// Escape must not discard it.
pub(super) fn can_ask_to_discard(ready: SurfaceReady, locale: Locale) -> bool {
    discard_question(ready, locale).is_some()
}

#[cfg(test)]
pub(super) fn event_editor(
    ready: SurfaceReady,
    locale: Locale,
    editor: &CalendarEditor,
    creating: bool,
    error: Option<EditorError>,
) -> InitialFrame {
    event_editor_view(ready, locale, editor, creating, error).frame
}

pub(super) struct EditorView {
    pub(super) frame: InitialFrame,
    pub(super) pointer_fields: Vec<(usize, AgendaCanvasRect)>,
}

pub(super) fn event_editor_view(
    ready: SurfaceReady,
    locale: Locale,
    editor: &CalendarEditor,
    creating: bool,
    error: Option<EditorError>,
) -> EditorView {
    let width = ready.max_width.min(DEFAULT_WIDTH);
    let height = ready.max_height.min(DEFAULT_HEIGHT);
    let mut canvas = Canvas::new(width, height);
    canvas.fill(
        0,
        0,
        i32::from(width),
        i32::from(height),
        rgba(ColorRole::Canvas),
    );
    let title = if creating {
        "calendar.create_title"
    } else {
        "calendar.edit_title"
    };

    // Lay out from the bottom: hint, then a line kept free for the error, then
    // the fields in what remains, so none of them can cover another.
    let hint_width = i32::from(width) - 16;
    let mut hint_lines = wrap_hint(text(locale, "calendar.edit_text_hint"), hint_width);
    // An individual shortcut can still be wider than the available line.
    hint_lines.retain(|line| text_width(line) <= hint_width);
    let line_pitch = GLYPH_HEIGHT + 2;
    let bottom = i32::from(height);
    let hint_y = bottom - 14 - hint_lines.len().saturating_sub(1) as i32 * line_pitch;
    let error_above_hint = hint_y - GLYPH_HEIGHT - 4;
    let error_at_bottom = bottom - 14;
    let bottom_without_hint = if error.is_some() {
        error_at_bottom - 2
    } else {
        bottom
    };
    // The Desktop may assign any nonzero size. Where one field does not fit,
    // leave out the hint, then the title, then the error.
    let field_fits = |top: i32, limit: i32| top + EDITOR_BOX_HEIGHT <= limit;
    let (show_title, show_hint, error_y, fields_bottom) =
        if !hint_lines.is_empty() && field_fits(20, error_above_hint - 2) {
            (true, true, Some(error_above_hint), error_above_hint - 2)
        } else if field_fits(20, bottom_without_hint) {
            (true, false, Some(error_at_bottom), bottom_without_hint)
        } else if field_fits(0, bottom_without_hint) {
            (false, false, Some(error_at_bottom), bottom_without_hint)
        } else {
            (false, false, None, bottom)
        };
    if error == Some(EditorError::DiscardAsked) {
        let question = text(locale, EditorError::DiscardAsked.message().as_str());
        // Beside the field it keeps the right margin that other errors keep.
        let beside_field = error_y.is_some() && 12 + text_width(question) <= i32::from(width) - 12;
        if let Some(lines) = discard_question(ready, locale).filter(|_| !beside_field) {
            // The next Escape answers it, so it goes before the edited field.
            let line_pitch = GLYPH_HEIGHT + 2;
            let used = lines.len() as i32 * line_pitch - 2;
            let top = ((bottom - used) / 2).min(8);
            for (row, line) in lines.iter().enumerate() {
                let y = top + row as i32 * line_pitch;
                canvas.text(8, y, line, rgba(ColorRole::TextSecondary));
            }
            return EditorView {
                frame: InitialFrame {
                    width,
                    height,
                    rgba8: canvas.rgba8,
                },
                pointer_fields: Vec::new(),
            };
        }
    }
    if show_title {
        let title = fitting_start(text(locale, title), i32::from(width) - 16);
        canvas.text(8, 8, title, rgba(ColorRole::TextPrimary));
    }

    let form = editor_form(editor, error);
    let gaps = form.fields.len() as i32 - 1;
    let fits = |top: i32, pitch: i32| top + gaps * pitch + EDITOR_BOX_HEIGHT <= fields_bottom;
    let (top, pitch) = if show_title && fits(32, EDITOR_ROW_PITCH) {
        (32, EDITOR_ROW_PITCH)
    } else {
        let top = if show_title { 20 } else { 0 };
        let room = fields_bottom - top - EDITOR_BOX_HEIGHT;
        let pitch = (room / gaps.max(1)).clamp(EDITOR_BOX_HEIGHT, EDITOR_ROW_PITCH);
        (top, pitch)
    };
    // On a surface too low for every field, scroll to the focused one.
    let visible = ((fields_bottom - top - EDITOR_BOX_HEIGHT) / pitch + 1).max(1) as usize;
    let first = (editor.focused() + 1).saturating_sub(visible);

    let box_width = i32::from(width).saturating_sub(16);
    let field_right = 8 + box_width - 4;
    let label_width = field_right.min(EDITOR_VALUE_X) - 12;
    let value_width = field_right - EDITOR_VALUE_X;
    let mut pointer_fields = Vec::new();
    for (row, (field, value)) in form
        .fields
        .iter()
        .zip(editor.fields())
        .skip(first)
        .take(visible)
        .enumerate()
    {
        let box_y = top + row as i32 * pitch;
        let focused = field.control.state.focused;
        if focused {
            canvas.fill(
                8,
                box_y,
                box_width,
                EDITOR_BOX_HEIGHT,
                rgba(ColorRole::Surface),
            );
            canvas.frame(
                8,
                box_y,
                box_width,
                EDITOR_BOX_HEIGHT,
                rgba(ColorRole::Border),
            );
        }
        let label = text(locale, field.control.name.as_str());
        let shown_label = fitting_start(label, label_width);
        if error != Some(EditorError::DiscardAsked)
            && box_y + EDITOR_BOX_HEIGHT <= fields_bottom
            && shown_label == label
        {
            pointer_fields.push((
                first + row,
                AgendaCanvasRect::new(8, box_y, box_width, EDITOR_BOX_HEIGHT),
            ));
        }
        canvas.text(12, box_y + 6, shown_label, rgba(ColorRole::TextSecondary));
        // Keep the place where typing goes in view while focused, with some of
        // the text after it.
        let shown = if focused {
            let caret = editor.caret().unwrap_or(value.len());
            let (before, after) = value.split_at(caret);
            let next = after.char_indices().nth(CARET_LOOKAHEAD);
            let next = &after[..next.map_or(after.len(), |(index, _)| index)];
            // Reserve room only for whole following glyphs that can be drawn.
            let next = fitting_start(next, value_width);
            let before = fitting_end(before, value_width - text_width(next));
            if editor.caret().is_some() && value_width > 0 {
                // Between two characters only the last column of the first is free.
                let inside = i32::from(!next.is_empty());
                canvas.fill(
                    EDITOR_VALUE_X + text_width(before) - inside,
                    box_y + 5,
                    1,
                    GLYPH_HEIGHT + 2,
                    rgba(ColorRole::Focus),
                );
            }
            fitting_start(&value[caret - before.len()..], value_width)
        } else {
            fitting_start(value, value_width)
        };
        canvas.text(
            EDITOR_VALUE_X,
            box_y + 6,
            shown,
            rgba(ColorRole::TextPrimary),
        );
    }
    if let (Some(alert), Some(error_y)) = (&form.error, error_y) {
        let message = text(locale, alert.name.as_str());
        let shown = fitting_start(message, i32::from(width) - 24);
        // Half of the discard question would not say what the next Escape
        // does, so it is drawn whole or not at all.
        if error != Some(EditorError::DiscardAsked) || shown == message {
            canvas.text(12, error_y, shown, rgba(ColorRole::TextSecondary));
        }
    }
    for (line, hint) in hint_lines.iter().enumerate().filter(|_| show_hint) {
        canvas.text(
            8,
            hint_y + line as i32 * line_pitch,
            hint,
            rgba(ColorRole::TextSecondary),
        );
    }
    EditorView {
        frame: InitialFrame {
            width,
            height,
            rgba8: canvas.rgba8,
        },
        pointer_fields,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum DetailMode {
    Read,
    ConfirmDelete,
    /// The store refused the confirmed delete. The next key goes back to
    /// reading.
    DeleteFailed,
}

/// What the detail screen is, drawn as its heading and its key hint. While a
/// delete waits for confirmation it is a dialog that asks the question. After
/// a refused delete, the message takes the place of the question, so it is
/// readable wherever the question was.
/// `scrolls` is set when the text runs past the screen.
fn detail_screen(mode: DetailMode, scrolls: bool) -> AccessibleNode {
    detail_screen_for_event(mode, scrolls, false)
}

fn detail_screen_for_event(mode: DetailMode, scrolls: bool, repeated: bool) -> AccessibleNode {
    let (component, hint) = match (mode, scrolls) {
        (DetailMode::ConfirmDelete, _) if repeated => {
            (ComponentKind::Dialog, "calendar.repeat_delete_hint")
        }
        (DetailMode::ConfirmDelete, _) => (ComponentKind::Dialog, "calendar.delete_hint"),
        (DetailMode::DeleteFailed, _) => (ComponentKind::ErrorState, "calendar.save_failed"),
        (DetailMode::Read, false) => (ComponentKind::Panel, "calendar.detail_hint"),
        (DetailMode::Read, true) => (
            ComponentKind::ScrollContainer,
            "calendar.detail_scroll_hint",
        ),
    };
    AccessibleNode {
        role: role_for_component(component),
        name: MessageKey::new("calendar.title"),
        description: Some(MessageKey::new(hint)),
        state: AccessibleState::new(),
        focusable: false,
        // Enter confirms the delete, so this is not a default-cancel dialog.
        keyboard: KeyboardOperation::None,
    }
}

fn detail_hint_lines(screen: &AccessibleNode, locale: Locale, width: i32) -> Vec<String> {
    let hint = screen
        .description
        .map_or("", |key| text(locale, key.as_str()));
    wrap_hint(hint, width)
        .iter()
        .flat_map(|line| wrap_text(line, width))
        .collect()
}

pub(super) struct DetailView {
    pub frame: InitialFrame,
    /// Whether the frame shows both the event's title and the whole delete
    /// question. A delete may only be confirmed on such a frame.
    pub names_event: bool,
    /// The last useful `scroll`; zero when there is nothing to scroll.
    pub max_scroll: usize,
}

/// `scroll` counts the lines of the event's text above the screen. A pending
/// or failed delete always shows the start.
pub(super) fn event_detail(
    ready: SurfaceReady,
    locale: Locale,
    event: &Event,
    policy: &DisplayPolicy,
    mode: DetailMode,
    scroll: usize,
) -> DetailView {
    let width = ready.max_width.min(DEFAULT_WIDTH);
    let height = ready.max_height.min(DEFAULT_HEIGHT);
    let mut canvas = Canvas::new(width, height);
    canvas.fill(
        0,
        0,
        i32::from(width),
        i32::from(height),
        rgba(ColorRole::Canvas),
    );

    let screen = detail_screen_for_event(mode, false, event.draft.recurrence.is_some());
    let about_delete = mode != DetailMode::Read;
    let hint_width = i32::from(width) - 16;
    let hint_lines = detail_hint_lines(&screen, locale, hint_width);
    let line_pitch = DETAIL_LINE_PITCH;
    let mut hint_y = (i32::from(height) - 18 - (hint_lines.len() as i32 - 1) * line_pitch).max(0);

    let body_width = i32::from(width) - 24;
    let schedule = dated_schedule_label(&event.draft.schedule, policy, locale);
    let mut blocks = vec![
        wrap_text(&event.draft.title, body_width),
        wrap_text(&schedule, body_width),
    ];
    let mut fields = vec![
        ("calendar.field.location", &event.draft.location),
        ("calendar.field.description", &event.draft.description),
    ];
    fields.retain(|(_, value)| !value.trim().is_empty());
    for (label, value) in &fields {
        let labeled = format!("{}: {value}", text(locale, label));
        blocks.push(wrap_text(&labeled, body_width));
    }

    // The event's text ends above the hint. Tighten the spacing where it does
    // not fit, then leave out the heading, then blocks from the last one up.
    let mut bottom = hint_y - 3;
    // A pending or failed delete names its event: where no line is left above the
    // question or message, give up the margins around it.
    if about_delete && bottom + 2 < line_pitch {
        let low = i32::from(height) - hint_lines.len() as i32 * line_pitch + 2;
        if low >= line_pitch {
            hint_y = low;
            bottom = low - 2;
        }
    }
    let line_room = |top: i32, gap: i32, count: i32| {
        (bottom - top + 2 - gap * (count - 1)).div_euclid(line_pitch)
    };
    // A delete should show when the event is. Where the time is not whole below
    // one line of the title, the description goes first, then the place.
    while about_delete && blocks.len() > 2 {
        let count = blocks.len() as i32;
        if line_room(8, DETAIL_TIGHT_GAP, count) >= count - 1 + blocks[1].len() as i32 {
            break;
        }
        blocks.pop();
    }
    let count = blocks.len() as i32;
    let line_count = |blocks: &[Vec<String>]| blocks.iter().map(Vec::len).sum::<usize>() as i32;
    // Neither scrolls. Where it cannot show everything, a
    // field name that takes a line of its own gives way to the field's text.
    if about_delete && line_room(22, DETAIL_TIGHT_GAP, count) < line_count(&blocks) {
        for (block, (label, value)) in blocks[2..].iter_mut().zip(&fields) {
            let first = fitting_start(&block[0], body_width - text_width("..."));
            let label_length = text(locale, label).chars().count() + 1;
            if block.len() > 1 && first.trim_end().chars().count() <= label_length {
                *block = wrap_text(value.trim_start(), body_width);
            }
        }
    }
    let wanted = line_count(&blocks);
    // The heading also gives way where the event's title and time are whole
    // only without it: a delete should not hide when the event ends.
    // Where the title is too long for that, one line of it is enough.
    let named = line_count(&blocks[..2]) + count - 2;
    let time_named = count - 1 + blocks[1].len() as i32;
    let only_without_heading = |lines: i32| {
        line_room(22, DETAIL_TIGHT_GAP, count) < lines
            && line_room(8, DETAIL_TIGHT_GAP, count) >= lines
    };
    let heading_cuts_time =
        about_delete && (only_without_heading(named) || only_without_heading(time_named));
    let (show_name, top, gap) = if line_room(34, 13, count) >= wanted {
        (true, 34, 13)
    } else if !heading_cuts_time && line_room(22, DETAIL_TIGHT_GAP, count) >= count {
        (true, 22, DETAIL_TIGHT_GAP)
    } else if line_room(8, DETAIL_TIGHT_GAP, 1) >= 1 {
        (false, 8, DETAIL_TIGHT_GAP)
    } else {
        (false, 0, DETAIL_TIGHT_GAP)
    };
    let shown = (1..=count)
        .rev()
        .find(|&count| line_room(top, gap, count) >= count)
        .unwrap_or(0);
    let complete = shown == count && line_room(top, gap, count) >= wanted;
    if !about_delete && !complete {
        let max_scroll = scrolled_detail(&mut canvas, locale, &blocks, scroll);
        return DetailView {
            frame: InitialFrame {
                width,
                height,
                rgba8: canvas.rgba8,
            },
            names_event: false,
            max_scroll,
        };
    }
    // With room for one line only, that is the question or the message.
    let show_hint = shown > 0 || about_delete;
    let shown = if show_hint { shown } else { 1 };

    if show_name {
        canvas.text(
            8,
            8,
            fitting_start(text(locale, screen.name.as_str()), hint_width),
            rgba(ColorRole::TextPrimary),
        );
    }
    // Every shown block has one line. The time gets the rest first, then the
    // others from the first one down.
    let mut spare = (line_room(top, gap, shown) - shown).max(0) as usize;
    let mut extras = vec![0; shown as usize];
    for index in [1, 0].into_iter().chain(2..extras.len()) {
        if let Some(extra) = extras.get_mut(index) {
            *extra = (blocks[index].len() - 1).min(spare);
            spare -= *extra;
        }
    }
    let mut y = top;
    let mut names_event = false;
    for (index, (lines, extra)) in blocks.iter().zip(extras).enumerate() {
        let role = if index == 0 {
            ColorRole::TextPrimary
        } else {
            ColorRole::TextSecondary
        };
        for (row, line) in lines.iter().take(1 + extra).enumerate() {
            let readable = if row == extra && lines.len() > 1 + extra {
                let start = fitting_start(line, body_width - text_width("..."));
                let abbreviated = format!("{start}...");
                canvas.text(12, y, fitting_start(&abbreviated, body_width), rgba(role));
                start
            } else {
                let readable = fitting_start(line, body_width);
                canvas.text(12, y, readable, rgba(role));
                readable
            };
            names_event |= index == 0 && !readable.trim().is_empty();
            y += line_pitch;
        }
        y += gap;
    }
    if show_hint {
        for (row, line) in hint_lines.iter().enumerate() {
            canvas.text(
                8,
                hint_y + row as i32 * line_pitch,
                fitting_start(line, hint_width),
                rgba(ColorRole::TextSecondary),
            );
        }
    }
    let hint_fits = hint_lines.iter().all(|line| text_width(line) <= hint_width);
    let frame = InitialFrame {
        width,
        height,
        rgba8: canvas.rgba8,
    };
    DetailView {
        frame,
        names_event: names_event && show_hint && hint_fits,
        max_scroll: 0,
    }
}

/// Where the key hint and the scrolled text go.
struct ScrolledLayout {
    screen: AccessibleNode,
    hint: Vec<String>,
    hint_y: i32,
    show_name: bool,
    top: i32,
    bottom: i32,
    max_scroll: usize,
}

/// Draw the event's text as one column from line `scroll` on, for a surface
/// too small to show all of it. Returns the last useful `scroll`.
fn scrolled_detail(
    canvas: &mut Canvas,
    locale: Locale,
    blocks: &[Vec<String>],
    scroll: usize,
) -> usize {
    let (width, height) = (i32::from(canvas.width), i32::from(canvas.height));
    let hint_width = width - 16;
    let body_width = width - 24;
    // Each line with its color and the space above it.
    let rows: Vec<(&str, ColorRole, i32)> = blocks
        .iter()
        .enumerate()
        .flat_map(|(block, lines)| {
            let role = if block == 0 {
                ColorRole::TextPrimary
            } else {
                ColorRole::TextSecondary
            };
            lines.iter().enumerate().map(move |(line, value)| {
                let gap = if line == 0 { DETAIL_TIGHT_GAP } else { 0 };
                (value.as_str(), role, gap)
            })
        })
        .collect();
    // The rows from `first` that fit, at least one, with their positions.
    let placed = |first: usize, top: i32, bottom: i32| {
        let mut y = top;
        rows[first..]
            .iter()
            .enumerate()
            .map(move |(index, &(value, role, gap))| {
                if index > 0 {
                    y += DETAIL_LINE_PITCH + gap;
                }
                (y, value, role)
            })
            .take_while(move |&(y, _, _)| y == top || y + GLYPH_HEIGHT <= bottom)
    };
    let layout = |screen: AccessibleNode, hint: Vec<String>, hint_y: i32, bottom: i32| {
        let show_name = bottom - 22 >= 3 * DETAIL_LINE_PITCH;
        let top = match show_name {
            true => 22,
            false if 8 + GLYPH_HEIGHT <= bottom => 8,
            false => 0,
        };
        let mut max_scroll = rows.len() - 1;
        while max_scroll > 0
            && max_scroll - 1 + placed(max_scroll - 1, top, bottom).count() == rows.len()
        {
            max_scroll -= 1;
        }
        ScrolledLayout {
            screen,
            hint,
            hint_y,
            show_name,
            top,
            bottom,
            max_scroll,
        }
    };
    // Place the hint below at least one line, without its margins if needed.
    let with_hint = |scrolls: bool| {
        let screen = detail_screen(DetailMode::Read, scrolls);
        let hint = detail_hint_lines(&screen, locale, hint_width);
        let hint_height = hint.len() as i32 * DETAIL_LINE_PITCH;
        let (hint_y, bottom) = [
            (height - hint_height - 7, height - hint_height - 10),
            (height - hint_height + 2, height - hint_height),
        ]
        .into_iter()
        .find(|&(_, bottom)| bottom >= GLYPH_HEIGHT)?;
        Some(layout(screen, hint, hint_y, bottom))
    };
    // Offer the arrows only where they do something. Where even the plain keys
    // leave no line for the text, give it the whole surface.
    let layout = match with_hint(false) {
        Some(plain) if plain.max_scroll == 0 => plain,
        plain => with_hint(true).or(plain).unwrap_or_else(|| {
            layout(
                detail_screen(DetailMode::Read, true),
                Vec::new(),
                height,
                height,
            )
        }),
    };

    if layout.show_name {
        let name = fitting_start(text(locale, layout.screen.name.as_str()), hint_width);
        canvas.text(8, 8, name, rgba(ColorRole::TextPrimary));
    }
    let first = scroll.min(layout.max_scroll);
    for (y, value, role) in placed(first, layout.top, layout.bottom) {
        canvas.text(12, y, fitting_start(value, body_width), rgba(role));
    }
    for (row, line) in layout.hint.iter().enumerate() {
        canvas.text(
            8,
            layout.hint_y + row as i32 * DETAIL_LINE_PITCH,
            fitting_start(line, hint_width),
            rgba(ColorRole::TextSecondary),
        );
    }
    if layout.max_scroll > 0 {
        // Mark the position beside the text. Its length must not depend on how
        // many lines happen to fit at one position.
        let track = i64::from(layout.bottom - layout.top);
        let total = rows.len() as i64;
        let length =
            (track * (total - layout.max_scroll as i64) / total).clamp(4.min(track), track);
        let offset = (track - length) * first as i64 / layout.max_scroll as i64;
        let x = width - 7;
        canvas.fill(x, layout.top, 3, track as i32, rgba(ColorRole::Border));
        canvas.fill(
            x,
            layout.top + offset as i32,
            3,
            length as i32,
            rgba(ColorRole::TextSecondary),
        );
    }
    layout.max_scroll
}

/// Break text at its line breaks and wherever a line would run past `width`.
/// A Latin word moves to the next line whole unless it is wider than a line.
/// Always returns at least one line.
fn wrap_text(value: &str, width: i32) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in value.trim_end().lines() {
        let mut rest = paragraph;
        loop {
            let mut end = fitting_start(rest, width).len();
            if end == rest.len() {
                lines.push(rest.to_owned());
                break;
            }
            // Take one character even where none fits, so this always ends.
            end = end.max(rest.chars().next().map_or(0, char::len_utf8));
            if rest[end..].starts_with(|next: char| next.is_ascii_graphic()) {
                let word = rest[..end]
                    .trim_end_matches(|previous: char| previous.is_ascii_graphic())
                    .len();
                if word > 0 {
                    end = word;
                }
            }
            lines.push(rest[..end].trim_end().to_owned());
            rest = rest[end..].trim_start();
            if rest.is_empty() {
                break;
            }
        }
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

fn text_width(value: &str) -> i32 {
    value
        .chars()
        .map(|character| i32::from(glyph(character).advance))
        .sum()
}

/// The part of `value` a row shows: all of it, or the start before "...".
fn shown_start(value: &str, width: i32) -> &str {
    if text_width(value) <= width {
        return value;
    }
    fitting_start(value, width - text_width("..."))
}

/// All of `value`, or its start and "...", where that fits in `width`.
/// Nothing where not even the first character and "..." fit.
fn whole_or_shortened(value: &str, width: i32) -> Option<String> {
    let start = shown_start(value, width);
    if start.len() == value.len() {
        Some(value.to_owned())
    } else if start.trim().is_empty() {
        None
    } else {
        Some(format!("{start}..."))
    }
}

/// The longest start of `value` that fits in `width`.
fn fitting_start(value: &str, width: i32) -> &str {
    fit_prefix_by_advance(value, width, |character| {
        i32::from(glyph(character).advance)
    })
}

/// The longest end of `value` that fits in `width`.
fn fitting_end(value: &str, width: i32) -> &str {
    fit_suffix_by_advance(value, width, |character| {
        i32::from(glyph(character).advance)
    })
}

/// Break a key hint between its double-space separated entries where one line
/// would run past `width`.
fn wrap_hint(hint: &str, width: i32) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for entry in hint.split("  ") {
        if let Some(line) = lines.last_mut() {
            if text_width(line) + text_width("  ") + text_width(entry) <= width {
                line.push_str("  ");
                line.push_str(entry);
                continue;
            }
        }
        lines.push(entry.to_owned());
    }
    lines
}

/// The time of an event in a row of the agenda, whose heading names the day.
fn schedule_label(
    schedule: &Schedule,
    selected_day: Date,
    policy: &DisplayPolicy,
    locale: Locale,
) -> String {
    if matches!(schedule, Schedule::AllDay { .. }) {
        return text(locale, "calendar.all_day").to_owned();
    }
    let Some((start, end)) = local_times(schedule, policy) else {
        return "-".to_owned();
    };
    format!(
        "{}-{}",
        local_time_label(start, selected_day),
        local_time_label(end, selected_day)
    )
}

/// The dates and times of an event on their own, with the full first date.
fn dated_schedule_label(schedule: &Schedule, policy: &DisplayPolicy, locale: Locale) -> String {
    if let Schedule::AllDay {
        start,
        end_exclusive,
    } = schedule
    {
        let all_day = text(locale, "calendar.all_day");
        let first = full_date(*start);
        return match end_exclusive.add_days(-1) {
            Ok(last) if last > *start => {
                format!("{all_day} {first} - {}", date_label(last, *start))
            }
            _ => format!("{all_day} {first}"),
        };
    }
    let Some((start, end)) = local_times(schedule, policy) else {
        return "-".to_owned();
    };
    let first = start.date();
    format!(
        "{} {}-{}",
        full_date(first),
        local_time_label(start, first),
        local_time_label(end, first)
    )
}

fn local_times(
    schedule: &Schedule,
    policy: &DisplayPolicy,
) -> Option<(LocalDateTime, LocalDateTime)> {
    let interval = policy.display_interval(schedule).ok()?;
    Some((
        policy.local_time(interval.start()).ok()?,
        policy.local_time(interval.end()).ok()?,
    ))
}

/// A time beside `known_day`: its date is left out when it is that day.
fn local_time_label(value: LocalDateTime, known_day: Date) -> String {
    let minute_of_day = value.naive_micros().rem_euclid(DAY) / (60 * SECOND);
    let clock = format!("{:02}:{:02}", minute_of_day / 60, minute_of_day % 60);
    if value.date() == known_day {
        clock
    } else {
        format!("{} {clock}", date_label(value.date(), known_day))
    }
}

/// A date beside `known_day`: its year is left out when it is the same.
fn date_label(date: Date, known_day: Date) -> String {
    if date.year() == known_day.year() {
        format!("{:02}-{:02}", date.month(), date.day())
    } else {
        full_date(date)
    }
}

fn full_date(date: Date) -> String {
    format!("{:04}-{:02}-{:02}", date.year(), date.month(), date.day())
}

struct Canvas {
    width: u16,
    height: u16,
    rgba8: Vec<u8>,
}

impl Canvas {
    fn new(width: u16, height: u16) -> Self {
        Self {
            width,
            height,
            rgba8: vec![0; usize::from(width) * usize::from(height) * 4],
        }
    }

    fn pixel(&mut self, x: i32, y: i32, rgba: [u8; 4]) {
        if x < 0 || y < 0 || x >= i32::from(self.width) || y >= i32::from(self.height) {
            return;
        }
        let offset = (y as usize * usize::from(self.width) + x as usize) * 4;
        self.rgba8[offset..offset + 4].copy_from_slice(&rgba);
    }

    fn fill(&mut self, x: i32, y: i32, width: i32, height: i32, rgba: [u8; 4]) {
        for row in y.max(0)..y.saturating_add(height).min(i32::from(self.height)) {
            for column in x.max(0)..x.saturating_add(width).min(i32::from(self.width)) {
                self.pixel(column, row, rgba);
            }
        }
    }

    fn frame(&mut self, x: i32, y: i32, width: i32, height: i32, rgba: [u8; 4]) {
        nagi_ui::outline::paint_rect_outline(x, y, width, height, |x, y, width, height| {
            self.fill(x, y, width, height, rgba);
        });
    }

    /// Draws one line of text. A line with no room for its whole height is
    /// left out, so no line shows only its top or bottom.
    fn text(&mut self, mut x: i32, y: i32, value: &str, color: [u8; 4]) {
        if y < 0 || y + GLYPH_HEIGHT > i32::from(self.height) {
            return;
        }
        for character in value.chars() {
            if x >= i32::from(self.width) {
                #[cfg(test)]
                tests::note_text_off_canvas();
                break;
            }
            let glyph = glyph(character);
            for (row, bits) in glyph
                .rows
                .iter()
                .enumerate()
                .take(usize::from(glyph.height))
            {
                for column in 0..glyph.width {
                    if bits & (1_u16 << (glyph.width - 1 - column)) != 0 {
                        let (x, y) = (x + i32::from(column), y + row as i32);
                        #[cfg(test)]
                        if x < 0
                            || y < 0
                            || x >= i32::from(self.width)
                            || y >= i32::from(self.height)
                        {
                            tests::note_text_off_canvas();
                        }
                        self.pixel(x, y, color);
                    }
                }
            }
            x += i32::from(glyph.advance);
        }
    }
}

impl AgendaCanvas for Canvas {
    fn fill_rect(&mut self, rect: AgendaCanvasRect, color: Color) {
        self.fill(rect.x, rect.y, rect.width, rect.height, rgba_color(color));
    }

    fn frame_rect(&mut self, rect: AgendaCanvasRect, color: Color) {
        self.frame(rect.x, rect.y, rect.width, rect.height, rgba_color(color));
    }

    fn text(&mut self, rect: AgendaCanvasRect, value: &str, color: Color, _role: TypeRole) {
        if rect.width <= 0 || rect.height <= 0 {
            return;
        }
        let mut x = rect.x;
        let start = shown_start(value, rect.width);
        let mark = if start.len() < value.len() { "..." } else { "" };
        for part in [start, fitting_start(mark, rect.width)] {
            Canvas::text(self, x, rect.y, part, rgba_color(color));
            x += text_width(part);
        }
    }
}

#[derive(Clone, Copy)]
struct Glyph {
    rows: [u16; 9],
    width: u16,
    height: u16,
    advance: u16,
}

fn glyph(character: char) -> Glyph {
    if character.is_ascii() {
        let byte = character as u8;
        // Use the shared app-size Latin glyphs before the smaller generic fallback.
        if let Ok(index) = generated_font::APP_SMALL_ASCII_GLYPHS_7X9
            .binary_search_by_key(&byte, |(value, _)| *value)
        {
            return Glyph {
                rows: generated_font::APP_SMALL_ASCII_GLYPHS_7X9[index].1,
                width: 7,
                height: 9,
                advance: 7,
            };
        }
        if let Ok(index) =
            generated_font::ASCII_FALLBACK_GLYPHS.binary_search_by_key(&byte, |(value, _)| *value)
        {
            let bitmap = generated_font::ASCII_FALLBACK_GLYPHS[index].1;
            return Glyph {
                rows: std::array::from_fn(|row| bitmap.get(row).copied().unwrap_or(0).into()),
                width: 6,
                height: 7,
                advance: 7,
            };
        }
    } else if let Ok(index) = generated_font::JAPANESE_GLYPHS
        .binary_search_by_key(&(character as u32), |(value, _)| *value)
    {
        return Glyph {
            rows: generated_font::JAPANESE_GLYPHS[index].1,
            width: 9,
            height: 9,
            advance: 10,
        };
    }

    Glyph {
        rows: [0x1f, 0x11, 0x15, 0x11, 0x15, 0x11, 0x1f, 0, 0],
        width: 5,
        height: 7,
        advance: 7,
    }
}

fn rgba(role: ColorRole) -> [u8; 4] {
    let color = color(ThemeMode::Light, role);
    rgba_color(color)
}

fn rgba_color(color: Color) -> [u8; 4] {
    [color.red, color.green, color.blue, color.alpha]
}

#[cfg(test)]
mod tests;
