//! Product-side fallback frame for the normal Calendar surface.
//!
//! Until C1 supplies the Session-bound Calendar snapshot provider, showing an
//! empty agenda would imply that no saved events exist. Reuse Calendar's
//! existing localized load-failure copy instead. The selected locale
//! arrives through the existing trusted Desktop launch arguments; it is not
//! part of the SurfaceReady wire contract.

use nagi_calendar_canvas_adapter::{render_agenda, AgendaCanvas, AgendaCanvasRect};
use nagi_calendar_core::agenda::AgendaViewModel;
use nagi_calendar_core::day_view::DisplayPolicy;
use nagi_calendar_core::model::{Event, EventId, Schedule};
use nagi_calendar_core::time::{Date, DAY, SECOND};
use nagi_calendar_input_adapter::CalendarEditor;
use nagi_desktop_surface_contract::SurfaceReady;
use nagi_localization::{text, Locale};
use nagi_ui::{color, Color, ColorRole, ThemeMode, TypeRole};

#[path = "../../nagi-init/src/font_japanese_generated.rs"]
mod generated_font;

const DEFAULT_WIDTH: u16 = 320;
const DEFAULT_HEIGHT: u16 = 200;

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
    canvas.text(
        text_x,
        card_y + 17,
        "Calendar",
        rgba(ColorRole::TextPrimary),
    );
    canvas.text(
        text_x,
        card_y + 48,
        text(locale, "calendar.load_failed"),
        rgba(ColorRole::TextPrimary),
    );

    InitialFrame {
        width,
        height,
        rgba8: canvas.rgba8,
    }
}

pub(super) fn agenda(
    ready: SurfaceReady,
    locale: Locale,
    day: Date,
    clock_missing: bool,
    rows: &[Event],
    selected_event: Option<&EventId>,
    policy: &DisplayPolicy,
) -> InitialFrame {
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
    canvas.text(
        8,
        8,
        &format!(
            "{} {:04}-{:02}-{:02}",
            text(locale, "calendar.title"),
            day.year(),
            day.month(),
            day.day()
        ),
        rgba(ColorRole::TextPrimary),
    );
    if clock_missing {
        canvas.text(
            8,
            21,
            text(locale, "calendar.clock_unavailable"),
            rgba(ColorRole::TextSecondary),
        );
    }

    if rows.is_empty() {
        canvas.text(
            12,
            48,
            text(locale, "calendar.empty"),
            rgba(ColorRole::TextSecondary),
        );
    } else {
        let mut agenda = AgendaViewModel::new(rows);
        if let Some(event_id) = selected_event {
            agenda.select_event(event_id);
        }
        let bounds = AgendaCanvasRect::new(
            8,
            32,
            i32::from(width).saturating_sub(16),
            i32::from(height).saturating_sub(56),
        );
        render_agenda(&mut canvas, bounds, &agenda, ThemeMode::Light, |schedule| {
            schedule_label(schedule, day, policy, locale)
        });
    }
    canvas.text(
        8,
        i32::from(height.saturating_sub(14)),
        text(locale, "calendar.agenda_hint"),
        rgba(ColorRole::TextSecondary),
    );

    InitialFrame {
        width,
        height,
        rgba8: canvas.rgba8,
    }
}

pub(super) fn event_editor(
    ready: SurfaceReady,
    locale: Locale,
    editor: &CalendarEditor,
    creating: bool,
    invalid: bool,
) -> InitialFrame {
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
    canvas.text(8, 8, text(locale, title), rgba(ColorRole::TextPrimary));

    let labels = [
        "calendar.field.title",
        "calendar.field.start_date",
        "calendar.field.start_time",
        "calendar.field.end_date",
        "calendar.field.end_time",
    ];
    for index in 0..editor.field_count() {
        let y = 38 + index as i32 * 23;
        if editor.focused() == index {
            canvas.fill(
                8,
                y - 6,
                i32::from(width).saturating_sub(16),
                18,
                rgba(ColorRole::Surface),
            );
            canvas.frame(
                8,
                y - 6,
                i32::from(width).saturating_sub(16),
                18,
                rgba(ColorRole::Border),
            );
        }
        canvas.text(
            12,
            y,
            text(locale, labels[index]),
            rgba(ColorRole::TextSecondary),
        );
        canvas.text(
            142,
            y,
            &editor.fields()[index],
            rgba(ColorRole::TextPrimary),
        );
    }
    if invalid {
        canvas.text(
            12,
            i32::from(height.saturating_sub(34)),
            text(locale, "calendar.invalid_edit"),
            rgba(ColorRole::TextSecondary),
        );
    }
    canvas.text(
        8,
        i32::from(height.saturating_sub(14)),
        text(locale, "calendar.edit_hint"),
        rgba(ColorRole::TextSecondary),
    );
    InitialFrame {
        width,
        height,
        rgba8: canvas.rgba8,
    }
}

pub(super) fn event_detail(
    ready: SurfaceReady,
    locale: Locale,
    event: &Event,
    day: Date,
    policy: &DisplayPolicy,
    confirm_delete: bool,
) -> InitialFrame {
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
    canvas.text(
        8,
        8,
        text(locale, "calendar.title"),
        rgba(ColorRole::TextPrimary),
    );
    canvas.text(12, 34, &event.draft.title, rgba(ColorRole::TextPrimary));
    canvas.text(
        12,
        58,
        &schedule_label(&event.draft.schedule, day, policy, locale),
        rgba(ColorRole::TextSecondary),
    );
    if !event.draft.location.is_empty() {
        canvas.text(
            12,
            82,
            &event.draft.location,
            rgba(ColorRole::TextSecondary),
        );
    }
    if !event.draft.description.is_empty() {
        canvas.text(
            12,
            106,
            &event.draft.description,
            rgba(ColorRole::TextSecondary),
        );
    }
    let hint = if confirm_delete {
        "calendar.delete_hint"
    } else {
        "calendar.detail_hint"
    };
    canvas.text(
        8,
        i32::from(height.saturating_sub(18)),
        text(locale, hint),
        rgba(ColorRole::TextSecondary),
    );
    InitialFrame {
        width,
        height,
        rgba8: canvas.rgba8,
    }
}

fn schedule_label(
    schedule: &Schedule,
    selected_day: Date,
    policy: &DisplayPolicy,
    locale: Locale,
) -> String {
    if matches!(schedule, Schedule::AllDay { .. }) {
        return text(locale, "calendar.all_day").to_owned();
    }
    let Ok(interval) = policy.display_interval(schedule) else {
        return "—".to_owned();
    };
    let (Ok(start), Ok(end)) = (
        policy.local_time(interval.start()),
        policy.local_time(interval.end()),
    ) else {
        return "—".to_owned();
    };
    format!(
        "{}–{}",
        local_time_label(start, selected_day),
        local_time_label(end, selected_day)
    )
}

fn local_time_label(value: nagi_calendar_core::time::LocalDateTime, selected_day: Date) -> String {
    let minute_of_day = value.naive_micros().rem_euclid(DAY) / (60 * SECOND);
    let clock = format!("{:02}:{:02}", minute_of_day / 60, minute_of_day % 60);
    if value.date() == selected_day {
        clock
    } else {
        format!(
            "{:02}-{:02} {clock}",
            value.date().month(),
            value.date().day()
        )
    }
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
        if width <= 0 || height <= 0 {
            return;
        }
        self.fill(x, y, width, 1, rgba);
        self.fill(x, y + height - 1, width, 1, rgba);
        self.fill(x, y, 1, height, rgba);
        self.fill(x + width - 1, y, 1, height, rgba);
    }

    fn text(&mut self, mut x: i32, y: i32, value: &str, color: [u8; 4]) {
        for character in value.chars() {
            if x >= i32::from(self.width) {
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
                        self.pixel(x + i32::from(column), y + row as i32, color);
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
        let mut clipped = String::new();
        let mut used_width = 0i32;
        for character in value.chars() {
            let advance = i32::from(glyph(character).advance);
            if used_width.saturating_add(advance) > rect.width {
                break;
            }
            clipped.push(character);
            used_width += advance;
        }
        Canvas::text(self, rect.x, rect.y, &clipped, rgba_color(color));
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
mod tests {
    use super::unavailable;
    use nagi_desktop_surface_contract::SurfaceReady;
    use nagi_localization::Locale;

    #[test]
    fn unavailable_frame_uses_the_selected_system_locale() {
        let ready = SurfaceReady {
            surface_id: 19,
            surface_generation: 7,
            max_width: 800,
            max_height: 600,
        };
        let english = unavailable(ready, Locale::EnUs);
        let japanese = unavailable(ready, Locale::JaJp);

        assert_eq!((english.width, english.height), (320, 200));
        assert_ne!(english.rgba8, japanese.rgba8);
    }
}
