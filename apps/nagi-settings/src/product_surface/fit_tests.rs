//! M07.03 / M07.05: every Settings page, including the notifications and
//! model page, keeps its labels whole, its status complete and one visible
//! focus outline inside the 320x200 surface in English and Japanese.

use nagi_localization::{text, Locale};
use nagi_settings_watch_contract::ModelPreference;
use nagi_ui::{ColorRole, ThemeMode, TypeRole};

use super::*;
use crate::settings_store::panel::ProfileChoices;

type Rect = ProductCanvasRect;

#[derive(Default)]
struct Recording {
    fills: Vec<(usize, Rect)>,
    focus: Vec<(usize, Rect)>,
    texts: Vec<(Rect, String)>,
}

impl ProductSettingsCanvas for Recording {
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

/// Rows of the shared bitmap font: Latin glyphs are 7 high, Japanese 9.
fn glyph_height(value: &str) -> i32 {
    if value.is_ascii() {
        7
    } else {
        9
    }
}

fn key(code: u16) -> InputEvent {
    InputEvent {
        event_type: INPUT_EVENT_KEY,
        code,
        value: 1,
    }
}

fn row(index: usize) -> Rect {
    Rect::new(
        ROW_LEFT,
        ROWS_TOP + index as i32 * ROW_STEP,
        ROW_WIDTH,
        ROW_HEIGHT,
    )
}

fn overlaps(first: Rect, second: Rect) -> bool {
    first.x < second.x + second.width
        && second.x < first.x + first.width
        && first.y < second.y + second.height
        && second.y < first.y + first.height
}

/// The main page without and with the profile row, and the notifications
/// and model page in each of its twelve choices.
fn panels(preferences: Preferences) -> Vec<SettingsPanel> {
    let main = SettingsPanel::new(preferences);
    let mut with_profile = main;
    with_profile.show_profile_choices(Some(ProfileChoices {
        notifications: true,
        model: ModelPreference::Automatic,
        notification_focus: false,
    }));
    let mut panels = vec![main, with_profile];
    for notifications in [false, true] {
        for notification_focus in [false, true] {
            for model in [
                ModelPreference::Automatic,
                ModelPreference::Standard,
                ModelPreference::Lite,
            ] {
                let mut panel = main;
                let choices = ProfileChoices {
                    notifications,
                    model,
                    notification_focus,
                };
                panel.show_profile_choices(Some(choices));
                while panel.focus() != panel.visible_rows().len() - 1 {
                    panel.on_key(key(INPUT_KEY_TAB));
                }
                panel.on_key(key(INPUT_KEY_ENTER));
                assert!(panel
                    .visible_rows()
                    .any(|(label, _)| label == "settings.profile.back"));
                panels.push(panel);
            }
        }
    }
    panels
}

#[test]
fn every_page_keeps_labels_status_and_focus_whole_inside_the_surface() {
    let mut failures = Vec::new();
    let mut fail = |ok: bool, problem: String| {
        if !ok {
            failures.push(problem);
        }
    };
    let statuses = [
        SettingsStatus::Idle,
        SettingsStatus::SaveFailed,
        SettingsStatus::ReloadRequired,
        SettingsStatus::LocaleSyncFailed,
    ];
    let notices = [None, Some(ProductSettingsNotice::PasswordChangeUnavailable)];
    for locale in [Locale::EnUs, Locale::JaJp] {
        let preferences = Preferences {
            locale,
            theme: ThemeMode::Dark,
        };
        let selected_mark = text(locale, "desktop.settings.option.selected");
        for (page, start) in panels(preferences).into_iter().enumerate() {
            for (status, notice) in statuses.iter().flat_map(|s| notices.map(|n| (*s, n))) {
                let mut panel = start;
                let rows: Vec<_> = panel.visible_rows().collect();
                for focus in 0..rows.len() {
                    let case =
                        format!("{locale:?} page {page} {status:?} {notice:?} focus {focus}");
                    let mut canvas = Recording::default();
                    let shown = ProductSettingsPresentation {
                        preferences,
                        status,
                        notice,
                        panel,
                    };
                    draw_product_settings(&mut canvas, shown);
                    panel.on_key(key(INPUT_KEY_TAB));

                    for (bounds, value) in &canvas.texts {
                        let right = bounds.x + display_width(value);
                        let ok = bounds.x >= 0 && bounds.y >= 0 && right <= PRODUCT_SETTINGS_WIDTH;
                        let low = bounds.y + glyph_height(value) <= PRODUCT_SETTINGS_HEIGHT;
                        fail(ok && low, format!("{case}: {value:?} leaves the surface"));
                    }

                    // Each row shows its whole label, clear of its mark.
                    for (index, (label_key, selected)) in rows.iter().enumerate() {
                        let label = text(locale, label_key);
                        let in_row: Vec<_> = canvas
                            .texts
                            .iter()
                            .filter(|(b, _)| overlaps(*b, row(index)))
                            .collect();
                        let Some((bounds, _)) = in_row.iter().find(|(_, value)| value == label)
                        else {
                            fail(false, format!("{case}: row {label:?} is not drawn whole"));
                            continue;
                        };
                        let end = bounds.x + display_width(label);
                        let fits = end <= row(index).x + row(index).width
                            && bounds.y + glyph_height(label) <= row(index).y + ROW_HEIGHT;
                        fail(fits, format!("{case}: {label:?} leaves its row"));
                        let mark = in_row.iter().find(|(_, value)| value == selected_mark);
                        let clear = mark.is_some_and(|(mark, _)| mark.x >= end + 4);
                        fail(
                            !selected || clear,
                            format!("{case}: {label:?} and its mark"),
                        );
                    }

                    // One outline, on the focused row, drawn over nothing later.
                    match canvas.focus[..] {
                        [(order, outline)] if outline == row(focus) => {
                            let later = canvas.fills.iter().filter(|(drawn, _)| *drawn >= order);
                            let covered =
                                later.into_iter().any(|(_, fill)| overlaps(*fill, outline));
                            fail(!covered, format!("{case}: a later fill covers the outline"));
                        }
                        _ => fail(
                            false,
                            format!("{case}: no single outline on the focused row"),
                        ),
                    }

                    // The status is drawn complete, line under line.
                    let Some(key) = notice.map(|n| n.label_key()).or_else(|| status_key(status))
                    else {
                        continue;
                    };
                    let last_row = row(rows.len() - 1);
                    let lines = canvas
                        .texts
                        .iter()
                        .filter(|(b, _)| b.y >= last_row.y + ROW_HEIGHT);
                    let lines: Vec<_> = lines.collect();
                    let drawn: String = lines.iter().map(|(_, value)| value.as_str()).collect();
                    let squeeze = |value: &str| value.split_whitespace().collect::<String>();
                    let complete = squeeze(&drawn) == squeeze(text(locale, key));
                    fail(complete, format!("{case}: status drawn as {drawn:?}"));
                    for pair in lines.windows(2) {
                        let clear = pair[0].0.y + glyph_height(&pair[0].1) <= pair[1].0.y;
                        fail(
                            clear,
                            format!("{case}: {:?} overlaps the next line", pair[0].1),
                        );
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
