//! Signs in the title, on a screen that asks for them.

use nagi_calendar_core::model::CalendarId;
use nagi_calendar_core::time::Date;
use nagi_calendar_input_adapter::CalendarEditor;
use nagi_calendar_input_adapter::CalendarKey::{Backspace, Navigation, Text};
use nagi_ui::interaction::KeyCode;

fn plain() -> CalendarEditor {
    let calendar = CalendarId::new("cal_signs".to_owned()).unwrap();
    CalendarEditor::new(calendar, Date::new(2026, 12, 8).unwrap()).unwrap()
}

fn type_signs(editor: &mut CalendarEditor) -> String {
    let signs = ('!'..='~').filter(|character| !character.is_ascii_alphanumeric());
    for character in signs.clone().chain(['\u{7f}', '\n', '日']) {
        editor.handle(Text(character));
    }
    signs.collect()
}

#[test]
fn the_title_takes_signs_only_where_they_are_asked_for() {
    let mut editor = plain().with_signs_in_title();
    let signs = type_signs(&mut editor);
    assert_eq!(editor.fields()[0], signs);
    assert_eq!(editor.draft().unwrap().title, signs);

    let mut editor = plain();
    type_signs(&mut editor);
    assert_eq!(editor.fields()[0], "");
}

#[test]
fn signs_count_towards_the_length_and_stay_out_of_dates_and_times() {
    let mut editor = plain().with_signs_in_title();
    for _ in 0..70 {
        editor.handle(Text('-'));
    }
    assert_eq!(editor.fields()[0], "-".repeat(64));
    let times = editor.fields()[1..].to_vec();
    for _ in 1..5 {
        editor.handle(Navigation(KeyCode::Tab));
        editor.handle(Navigation(KeyCode::End));
        // Room for one more, so that only the kind of character counts.
        let field = editor.focused();
        editor.handle(Backspace);
        let shorter = editor.fields()[field].clone();
        type_signs(&mut editor);
        assert_eq!(editor.fields()[field], shorter);
        editor.handle(Text(times[field - 1].chars().next_back().unwrap()));
    }
    assert_eq!(editor.fields()[1..], times);
}
