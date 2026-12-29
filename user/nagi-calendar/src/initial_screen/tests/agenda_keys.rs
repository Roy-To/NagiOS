//! The keys the agenda names, and what it is to assistive technology.

use super::*;
use crate::initial_screen::{agenda_with_selected_index, pointer_contains};
use nagi_ui::AccessibleRole;

const DAY: &str = "calendar.agenda_key.day";
const SELECT: &str = "calendar.agenda_key.select";
const OPEN: &str = "calendar.agenda_key.open";
const NEW: &str = "calendar.agenda_key.new";
const CLOSE: &str = "calendar.agenda_key.close";

fn draw(size: (u16, u16), locale: Locale, rows: &[Event]) -> AgendaView {
    agenda(
        ready(size.0, size.1),
        locale,
        Date::new(2026, 12, 8).unwrap(),
        false,
        rows,
        rows.first().map(|event| &event.id),
        &DisplayPolicy::tokyo().unwrap(),
    )
}

fn named_keys(frame: &InitialFrame, locale: Locale) -> Vec<&'static str> {
    [DAY, SELECT, OPEN, NEW, CLOSE]
        .into_iter()
        .filter(|key| find(frame, text(locale, key), ColorRole::TextSecondary).is_some())
        .collect()
}

#[test]
fn the_agenda_names_the_keys_that_work_and_no_others() {
    for locale in LOCALES {
        // Every entry fits these widths, so none is broken over two lines.
        for width in [320, 240, 160, 120] {
            for (count, expected) in [
                (0, vec![DAY, NEW, CLOSE]),
                (1, vec![DAY, OPEN, NEW, CLOSE]),
                (2, vec![DAY, SELECT, OPEN, NEW, CLOSE]),
            ] {
                let (_, events) = stored(count, "");
                let view = draw((width, 200), locale, &events);
                let named = named_keys(&view.frame, locale);
                assert_eq!(named, expected, "{locale:?} {width} {count}");
            }
        }
    }
}

#[test]
fn enter_is_not_named_where_it_cannot_open_the_event() {
    for locale in LOCALES {
        let (_, mut events) = stored(1, "");
        // Nothing of this title can be read.
        events[0].draft.title = "  ".to_owned();
        let view = draw((320, 200), locale, &events);
        assert!(!view.shows_selection);
        assert_eq!(named_keys(&view.frame, locale), [DAY, NEW, CLOSE]);
    }
}

/// The keys left out of the hint really do nothing in the product loop.
#[test]
fn product_ignores_the_keys_the_agenda_does_not_name() {
    const ESCAPE: u16 = 1;
    const ENTER: u16 = 28;
    const KEYPAD_ENTER: u16 = 96;
    const UP: u16 = 103;
    const DOWN: u16 = 108;
    for (count, unnamed) in [(0, &[UP, DOWN, ENTER, KEYPAD_ENTER][..]), (1, &[UP, DOWN])] {
        let (snapshot, _) = stored(count, "");
        let mut last = unnamed.to_vec();
        last.push(ESCAPE);
        let first_frame = |next_frame: &mut dyn FnMut(&[u16]) -> InitialFrame| {
            let frame = next_frame(&[]);
            let named = named_keys(&frame, Locale::EnUs);
            assert_eq!(named.contains(&OPEN), count > 0);
            assert!(!named.contains(&SELECT) && named.contains(&CLOSE));
        };
        // A key that did something would draw one more frame.
        let owner = run_product_until((320, 200), MemoryOwner::new(snapshot), first_frame, &last);
        assert_eq!(owner.writes, 0);
    }
}

#[test]
fn the_agenda_is_a_list_or_an_empty_state_with_the_drawn_texts() {
    for locale in LOCALES {
        for (count, role, keyboard) in [
            (0, AccessibleRole::Status, KeyboardOperation::None),
            (
                2,
                AccessibleRole::List,
                KeyboardOperation::NavigateAndActivate,
            ),
        ] {
            let (_, events) = stored(count, "");
            let view = draw((320, 200), locale, &events);
            assert_eq!((view.screen.role, view.screen.keyboard), (role, keyboard));
            assert_eq!(view.screen.focusable, count > 0);
            assert_eq!(view.screen.state.focused, count > 0);
            let name = format!("{} 2026-12-08", text(locale, view.screen.name.as_str()));
            assert!(find(&view.frame, &name, ColorRole::TextPrimary).is_some());
            assert_eq!(view.screen.description.is_some(), count == 0);
            if let Some(key) = view.screen.description {
                let message = text(locale, key.as_str());
                assert!(find(&view.frame, message, ColorRole::TextSecondary).is_some());
            }
        }
    }
}

#[test]
fn pointer_rows_match_the_visible_slice_and_exclude_the_list_border() {
    let (_, events) = stored(6, "");
    let day = Date::new(2026, 12, 8).unwrap();
    let policy = DisplayPolicy::tokyo().unwrap();
    for height in [200, 30] {
        let view = agenda_with_selected_index(
            ready(320, height),
            Locale::EnUs,
            day,
            false,
            &events,
            Some(5),
            &policy,
        );
        assert!(!view.pointer_rows.is_empty(), "height {height}");
        assert_eq!(view.pointer_rows.last().unwrap().0, 5);
        for (index, row) in &view.pointer_rows {
            assert!(pointer_contains(
                *row,
                (row.x + 1) as u16,
                (row.y + 1) as u16
            ));
            assert!(!pointer_contains(
                *row,
                (row.x - 1) as u16,
                (row.y + 1) as u16
            ));
            assert!(find(
                &view.frame,
                &events[*index].draft.title,
                ColorRole::TextPrimary
            )
            .is_some());
        }
    }
}

#[test]
fn a_pointer_cannot_open_a_row_whose_title_does_not_fit() {
    let (snapshot, events) = stored(1, "");
    for height in [100, 20] {
        let view = draw((34, height), Locale::EnUs, &events);
        assert!(!view.shows_selection);
        assert!(
            view.pointer_rows.is_empty(),
            "unnamed row is actionable at {height}px"
        );
    }
    let real_click = SurfaceInputKind::PointerButton {
        button: 1,
        pressed: true,
        x: 10,
        y: 6,
    };
    let escape = SurfaceInputKind::Key {
        code: 1,
        pressed: true,
    };
    let (owner, ended) = run_product_with_inputs(
        (34, 20),
        MemoryOwner::new(snapshot),
        |next_frame| {
            let _ = next_frame(&[]);
        },
        &[real_click, escape],
    );
    ended.unwrap();
    assert_eq!(owner.writes, 0);
}

#[test]
fn primary_click_opens_the_event_whose_title_is_drawn() {
    let (snapshot, events) = stored(3, "");
    let (owner, ended) = run_product_with_inputs(
        (320, 200),
        MemoryOwner::new(snapshot),
        |next_frame| {
            let _ = next_frame(&[]);
            let agenda = next_frame(&[SurfaceInputKind::Key {
                code: 108,
                pressed: true,
            }]);
            let title = &events[1].draft.title;
            let (x, y) = find(&agenda, title, ColorRole::TextPrimary).unwrap();
            let click = |button, pressed| SurfaceInputKind::PointerButton {
                button,
                pressed,
                x: x as u16,
                y: y as u16,
            };
            let detail = next_frame(&[click(2, true), click(1, false), click(1, true)]);
            assert!(find(&detail, title, ColorRole::TextPrimary).is_some());
            assert!(find(&detail, &events[0].draft.title, ColorRole::TextPrimary).is_none());
            let _ = next_frame(&[SurfaceInputKind::Key {
                code: 1,
                pressed: true,
            }]);
        },
        &[SurfaceInputKind::Key {
            code: 1,
            pressed: true,
        }],
    );
    ended.unwrap();
    assert_eq!(owner.writes, 0);
}

fn click(frame: &InitialFrame, key: &str) -> SurfaceInputKind {
    let label = text(Locale::EnUs, key);
    let height = super::super::POINTER_BAR_HEIGHT;
    let top = frame.height - height;
    let toolbar = InitialFrame {
        width: frame.width,
        height,
        rgba8: frame.rgba8[usize::from(top) * usize::from(frame.width) * 4..].to_vec(),
    };
    let (x, y) = find(&toolbar, label, ColorRole::TextSecondary)
        .unwrap_or_else(|| panic!("missing Calendar pointer button {label}"));
    SurfaceInputKind::PointerButton {
        button: 1,
        pressed: true,
        x: x as u16,
        y: top + y as u16,
    }
}

#[test]
fn calendar_buttons_confirm_delete_and_keep_unsaved_editor_text() {
    let (snapshot, _) = stored(1, "");
    let (owner, ended) = run_product_with_inputs(
        (320, 200),
        MemoryOwner::new(snapshot),
        |next_frame| {
            let agenda = next_frame(&[]);
            let form = next_frame(&[click(&agenda, "calendar.pointer.new")]);
            let typed = next_frame(&[SurfaceInputKind::Key {
                code: 30,
                pressed: true,
            }]);
            assert!(find(&typed, "a", ColorRole::TextPrimary).is_some());
            let question = next_frame(&[click(&typed, "calendar.pointer.cancel")]);
            let kept = next_frame(&[click(&question, "calendar.pointer.keep")]);
            assert_eq!(kept.rgba8, typed.rgba8);
            let question = next_frame(&[click(&kept, "calendar.pointer.cancel")]);
            let agenda = next_frame(&[click(&question, "calendar.pointer.discard")]);
            assert_eq!(agenda.width, form.width);

            let detail = next_frame(&[SurfaceInputKind::Key {
                code: 28,
                pressed: true,
            }]);
            let question = next_frame(&[click(&detail, "calendar.pointer.delete")]);
            let restored = next_frame(&[click(&question, "calendar.pointer.cancel")]);
            assert_eq!(restored.rgba8, detail.rgba8);
            let question = next_frame(&[click(&restored, "calendar.pointer.delete")]);
            let empty = next_frame(&[click(&question, "calendar.pointer.confirm_delete")]);
            assert!(find(
                &empty,
                text(Locale::EnUs, "calendar.empty"),
                ColorRole::TextSecondary
            )
            .is_some());
        },
        &[SurfaceInputKind::PointerButton {
            button: 1,
            pressed: true,
            x: 240,
            y: 187,
        }],
    );
    ended.unwrap();
    assert_eq!(owner.writes, 1);
}

#[test]
fn calendar_save_button_keeps_the_editor_open_until_the_title_is_valid() {
    let (snapshot, _) = stored(0, "");
    let (owner, ended) = run_product_with_inputs(
        (320, 200),
        MemoryOwner::new(snapshot),
        |next_frame| {
            let agenda = next_frame(&[]);
            let form = next_frame(&[click(&agenda, "calendar.pointer.new")]);
            let invalid = next_frame(&[click(&form, "calendar.pointer.save")]);
            let message = text(Locale::EnUs, "calendar.title_required");
            assert!(find(&invalid, message, ColorRole::TextSecondary).is_some());

            let typed = next_frame(&[SurfaceInputKind::Key {
                code: 30,
                pressed: true,
            }]);
            assert!(find(&typed, message, ColorRole::TextSecondary).is_none());
            let detail = next_frame(&[click(&typed, "calendar.pointer.save")]);
            assert!(find(&detail, "a", ColorRole::TextPrimary).is_some());
            let agenda = next_frame(&[click(&detail, "calendar.pointer.back")]);
            assert!(find(&agenda, "a", ColorRole::TextPrimary).is_some());
        },
        &[SurfaceInputKind::Key {
            code: 1,
            pressed: true,
        }],
    );
    ended.unwrap();
    assert_eq!(owner.writes, 1);
    let saved =
        nagi_calendar_core::snapshot::StoreSnapshot::from_bytes(&owner.snapshot.bytes).unwrap();
    let [event] = saved.events.as_slice() else {
        panic!("only the validated Calendar event should have been saved");
    };
    assert_eq!(event.draft.title, "a");
}

#[test]
fn calendar_pointer_can_retry_an_owner_refusal_without_creating_a_second_event() {
    let (snapshot, events) = stored(1, "unchanged description");
    let original = &events[0];
    let (owner, ended) = run_product_with_inputs(
        (320, 200),
        MemoryOwner::failing(snapshot, &[WriteFailure::NotApplied]),
        |next_frame| {
            let agenda = next_frame(&[]);
            let (x, y) = find(&agenda, &original.draft.title, ColorRole::TextPrimary).unwrap();
            let detail = next_frame(&[SurfaceInputKind::PointerButton {
                button: 1,
                pressed: true,
                x: x as u16,
                y: y as u16,
            }]);
            next_frame(&[click(&detail, "calendar.pointer.edit")]);
            let typed = next_frame(&[SurfaceInputKind::Key {
                code: 30,
                pressed: true,
            }]);
            let refused = next_frame(&[click(&typed, "calendar.pointer.save")]);
            assert!(find(&refused, "Synthetic 1a", ColorRole::TextPrimary).is_some());
            let message = text(Locale::EnUs, "calendar.save_failed");
            assert!(find(&refused, message, ColorRole::TextSecondary).is_some());

            let saved = next_frame(&[click(&refused, "calendar.pointer.save")]);
            assert!(find(&saved, "Synthetic 1a", ColorRole::TextPrimary).is_some());
            assert!(find(&saved, message, ColorRole::TextSecondary).is_none());
            next_frame(&[click(&saved, "calendar.pointer.back")]);
        },
        &[SurfaceInputKind::Key {
            code: 1,
            pressed: true,
        }],
    );
    ended.unwrap();
    assert_eq!(owner.writes, 2);
    let persisted =
        nagi_calendar_core::snapshot::StoreSnapshot::from_bytes(&owner.snapshot.bytes).unwrap();
    let [event] = persisted.events.as_slice() else {
        panic!("retrying an edit must not create another event");
    };
    assert_eq!(event.id, original.id);
    assert_eq!(event.draft.title, "Synthetic 1a");
    assert_eq!(event.draft.description, original.draft.description);
}

#[test]
fn calendar_pointer_save_does_not_retry_after_the_owner_loses_its_reply() {
    let (snapshot, events) = stored(1, "original description");
    let original = &events[0];
    let (owner, ended) = run_product_with_final_inputs(
        (320, 200),
        MemoryOwner::failing(snapshot, &[WriteFailure::Unknown]),
        |next_frame| {
            let agenda = next_frame(&[]);
            let (x, y) = find(&agenda, &original.draft.title, ColorRole::TextPrimary).unwrap();
            let detail = next_frame(&[SurfaceInputKind::PointerButton {
                button: 1,
                pressed: true,
                x: x as u16,
                y: y as u16,
            }]);
            next_frame(&[click(&detail, "calendar.pointer.edit")]);
            let form = next_frame(&[SurfaceInputKind::Key {
                code: 30,
                pressed: true,
            }]);
            assert!(find(&form, "Synthetic 1a", ColorRole::TextPrimary).is_some());
            vec![click(&form, "calendar.pointer.save")]
        },
    );
    assert!(ended.is_err());
    assert_eq!(owner.writes, 1);
    let persisted =
        nagi_calendar_core::snapshot::StoreSnapshot::from_bytes(&owner.snapshot.bytes).unwrap();
    let [event] = persisted.events.as_slice() else {
        panic!("one confirmed owner revision must be present");
    };
    assert_eq!(event.id, original.id);
    assert_eq!(event.revision, original.revision.next().unwrap());
    assert_eq!(event.draft.title, "Synthetic 1a");
    assert_eq!(event.draft.description, original.draft.description);
}

#[test]
fn calendar_pointer_delete_requires_a_new_confirmation_after_an_owner_refusal() {
    let (snapshot, events) = stored(2, "");
    let (owner, ended) = run_product_with_inputs(
        (320, 200),
        MemoryOwner::failing(snapshot, &[WriteFailure::NotApplied]),
        |next_frame| {
            let first_event = |frame: &InitialFrame| {
                let (x, y) = find(frame, &events[0].draft.title, ColorRole::TextPrimary).unwrap();
                SurfaceInputKind::PointerButton {
                    button: 1,
                    pressed: true,
                    x: x as u16,
                    y: y as u16,
                }
            };
            let agenda = next_frame(&[]);
            let detail = next_frame(&[first_event(&agenda)]);
            let question = next_frame(&[click(&detail, "calendar.pointer.delete")]);
            let confirm = click(&question, "calendar.pointer.confirm_delete");
            let failed = next_frame(&[confirm]);
            assert!(find(
                &failed,
                text(Locale::EnUs, "calendar.save_failed"),
                ColorRole::TextSecondary,
            )
            .is_some());
            let agenda = next_frame(&[confirm, click(&failed, "calendar.pointer.back")]);
            let detail = next_frame(&[first_event(&agenda)]);
            let question = next_frame(&[click(&detail, "calendar.pointer.delete")]);
            let agenda = next_frame(&[click(&question, "calendar.pointer.confirm_delete")]);
            assert!(find(&agenda, &events[0].draft.title, ColorRole::TextPrimary).is_none());
            assert!(find(&agenda, &events[1].draft.title, ColorRole::TextPrimary).is_some());
        },
        &[SurfaceInputKind::Key {
            code: 1,
            pressed: true,
        }],
    );
    ended.unwrap();
    assert_eq!(owner.writes, 2);
    let persisted =
        nagi_calendar_core::snapshot::StoreSnapshot::from_bytes(&owner.snapshot.bytes).unwrap();
    assert_eq!(persisted.events, [events[1].clone()]);
}

#[test]
fn agenda_day_buttons_round_trip_without_changing_the_owner_snapshot() {
    let (snapshot, _) = stored(2, "");
    let bytes = snapshot.bytes.clone();
    let (owner, ended) = run_product_with_inputs(
        (280, 200),
        MemoryOwner::new(snapshot),
        |next_frame| {
            let first = next_frame(&[]);
            let next_day = next_frame(&[click(&first, "calendar.pointer.next_day")]);
            assert_ne!(next_day.rgba8, first.rgba8);
            let back = next_frame(&[click(&next_day, "calendar.pointer.previous_day")]);
            assert_eq!(back.rgba8, first.rgba8);

            let previous_day = next_frame(&[click(&back, "calendar.pointer.previous_day")]);
            assert_ne!(previous_day.rgba8, next_day.rgba8);
            assert_ne!(previous_day.rgba8, first.rgba8);
            let back = next_frame(&[click(&previous_day, "calendar.pointer.next_day")]);
            assert_eq!(back.rgba8, first.rgba8);
        },
        &[SurfaceInputKind::PointerButton {
            button: 1,
            pressed: true,
            x: 230,
            y: 187,
        }],
    );
    ended.unwrap();
    assert_eq!(owner.writes, 0);
    assert!(owner.snapshot.bytes == bytes);
}

#[test]
fn wheel_moves_the_visible_agenda_and_detail_without_writing() {
    let (snapshot, events) = stored(5, &"agenda details ".repeat(50));
    let initial_title = &events[0].draft.title;
    let next_title = &events[3].draft.title;
    let wheel = |x, y, vertical| SurfaceInputKind::PointerWheel {
        x,
        y,
        horizontal: 0,
        vertical,
    };
    let escape = SurfaceInputKind::Key {
        code: 1,
        pressed: true,
    };
    let (owner, ended) = run_product_with_inputs(
        (320, 200),
        MemoryOwner::new(snapshot),
        |next_frame| {
            let start = next_frame(&[]);
            let (x, y) = find(&start, initial_title, ColorRole::TextPrimary).unwrap();
            let (x, y) = (x as u16, y as u16);
            let scrolled = next_frame(&[
                wheel(0, 0, -120),
                wheel(x, y, -60),
                SurfaceInputKind::PointerMotion { x: x + 1, y },
                wheel(x + 1, y, -60),
            ]);
            assert_selected_row_visible(&scrolled, &events[3], "one notch moves three rows");
            let (x, y) = find(&scrolled, next_title, ColorRole::TextPrimary).unwrap();
            let detail = next_frame(&[SurfaceInputKind::PointerButton {
                button: 1,
                pressed: true,
                x: x as u16,
                y: y as u16,
            }]);
            let later = next_frame(&[
                wheel(80, 90, -60),
                SurfaceInputKind::PointerMotion { x: 81, y: 90 },
                wheel(81, 90, -60),
            ]);
            assert_ne!(detail.rgba8, later.rgba8);
            assert_eq!(next_frame(&[escape]).rgba8, scrolled.rgba8);
        },
        &[escape],
    );
    ended.unwrap();
    assert_eq!(owner.writes, 0);
}

#[test]
fn calendar_pointer_wheel_does_not_carry_between_the_agenda_and_event_detail() {
    let (snapshot, events) = stored(5, &"calendar details ".repeat(50));
    let bytes = snapshot.bytes.clone();
    let escape = SurfaceInputKind::Key {
        code: 1,
        pressed: true,
    };
    let (owner, ended) = run_product_with_inputs(
        (320, 200),
        MemoryOwner::new(snapshot),
        |next_frame| {
            let agenda = next_frame(&[]);
            let (x, y) = find(&agenda, &events[0].draft.title, ColorRole::TextPrimary).unwrap();
            let partial = |x, y| SurfaceInputKind::PointerWheel {
                x,
                y,
                horizontal: 0,
                vertical: -60,
            };
            let detail = next_frame(&[
                partial(x as u16, y as u16),
                SurfaceInputKind::PointerButton {
                    button: 1,
                    pressed: true,
                    x: x as u16,
                    y: y as u16,
                },
            ]);
            let returned = next_frame(&[partial(80, 90), click(&detail, "calendar.pointer.back")]);
            assert_eq!(returned.rgba8, agenda.rgba8);
            let selected = next_frame(&[
                partial(x as u16, y as u16),
                SurfaceInputKind::Key {
                    code: 108,
                    pressed: true,
                },
            ]);
            assert_selected_row_visible(&selected, &events[1], "only the Down key moves one row");
        },
        &[escape],
    );
    ended.unwrap();
    assert_eq!(owner.writes, 0);
    assert_eq!(owner.snapshot.bytes, bytes);
}

#[test]
fn agenda_drops_a_partial_wheel_notch_when_the_pointer_leaves_its_rows() {
    let (snapshot, events) = stored(5, "");
    let escape = SurfaceInputKind::Key {
        code: 1,
        pressed: true,
    };
    let (owner, ended) = run_product_with_inputs(
        (320, 200),
        MemoryOwner::new(snapshot),
        |next_frame| {
            let first = next_frame(&[]);
            let (x, y) = find(&first, &events[0].draft.title, ColorRole::TextPrimary).unwrap();
            let (x, y) = (x as u16, y as u16);
            let partial = SurfaceInputKind::PointerWheel {
                x,
                y,
                horizontal: 0,
                vertical: -60,
            };
            let second = next_frame(&[
                partial,
                SurfaceInputKind::PointerMotion { x: 0, y },
                SurfaceInputKind::PointerMotion { x, y },
                partial,
                SurfaceInputKind::Key {
                    code: 108,
                    pressed: true,
                },
            ]);
            assert_selected_row_visible(
                &second,
                &events[1],
                "only the Down key should move selection",
            );
        },
        &[escape],
    );
    ended.unwrap();
    assert_eq!(owner.writes, 0);
}

#[test]
fn calendar_detail_drops_the_partial_wheel_notch_when_entering_the_toolbar() {
    let description = (0..50)
        .map(|index| format!("Calendar detail row {index:02}"))
        .collect::<Vec<_>>()
        .join("\n");
    let (snapshot, events) = stored(1, &description);
    let escape = SurfaceInputKind::Key {
        code: 1,
        pressed: true,
    };
    let (owner, ended) = run_product_with_inputs(
        (320, 200),
        MemoryOwner::new(snapshot),
        |next_frame| {
            let agenda = next_frame(&[]);
            let (x, y) = find(&agenda, &events[0].draft.title, ColorRole::TextPrimary).unwrap();
            let detail = next_frame(&[SurfaceInputKind::PointerButton {
                button: 1,
                pressed: true,
                x: x as u16,
                y: y as u16,
            }]);
            let wheel = |vertical| SurfaceInputKind::PointerWheel {
                x: 80,
                y: 90,
                horizontal: 0,
                vertical,
            };
            let two_notches = next_frame(&[wheel(-240)]);
            assert_ne!(two_notches.rgba8, detail.rgba8);
            assert_eq!(next_frame(&[wheel(240)]).rgba8, detail.rgba8);

            // An accidental notch would send a different detail frame before
            // the expected two-notch frame, or advance the final frame past it.
            let after_toolbar = next_frame(&[
                wheel(-60),
                SurfaceInputKind::PointerMotion { x: 80, y: 187 },
                SurfaceInputKind::PointerMotion { x: 80, y: 90 },
                wheel(-60),
                wheel(-240),
            ]);
            assert!(
                after_toolbar.rgba8 == two_notches.rgba8,
                "leaving the detail must discard the pending half notch",
            );
            let returned = next_frame(&[click(&after_toolbar, "calendar.pointer.back")]);
            assert_eq!(returned.rgba8, agenda.rgba8);
        },
        &[escape],
    );
    ended.unwrap();
    assert_eq!(owner.writes, 0);
}

#[test]
fn agenda_pointer_footer_draws_catalog_labels_in_both_languages() {
    use crate::initial_screen::pointer_bar;

    let controls = [
        (105, "calendar.pointer.previous_day"),
        (106, "calendar.pointer.next_day"),
        (49, "calendar.pointer.new"),
        (1, "calendar.pointer.close"),
    ];
    for (locale, captions) in [
        (Locale::EnUs, ["<", ">", "New", "Close"]),
        (Locale::JaJp, ["<", ">", "新規", "閉じる"]),
    ] {
        let mut frame = InitialFrame {
            width: 320,
            height: 0,
            rgba8: Vec::new(),
        };
        let targets = pointer_bar(&mut frame, locale, &controls);
        assert_eq!(targets.len(), controls.len());
        for (((code, key), expected), (target_code, target)) in
            controls.into_iter().zip(captions).zip(targets)
        {
            assert_eq!(target_code, code);
            assert_eq!(text(locale, key), expected);
            let (x, y) = find(&frame, expected, ColorRole::TextSecondary).unwrap();
            assert!(pointer_contains(target, x as u16, y as u16));
        }
    }
}

#[test]
fn narrow_calendar_keeps_a_safe_pointer_exit_in_each_view() {
    use crate::initial_screen::{pointer_bar, pointer_content};

    let ready = SurfaceReady {
        surface_id: 1,
        surface_generation: 1,
        max_width: 260,
        max_height: 200,
    };
    let content = pointer_content(ready).expect("a compact footer can fit");
    for (choices, expected) in [
        (
            [
                (105, "calendar.pointer.previous_day"),
                (106, "calendar.pointer.next_day"),
                (49, "calendar.pointer.new"),
                (1, "calendar.pointer.close"),
            ],
            1,
        ),
        (
            [
                (1, "calendar.pointer.cancel"),
                (108, "calendar.pointer.next_field"),
                (103, "calendar.pointer.previous_field"),
                (28, "calendar.pointer.save"),
            ],
            1,
        ),
        (
            [
                (0, "calendar.pointer.keep"),
                (0, ""),
                (0, ""),
                (1, "calendar.pointer.discard"),
            ],
            0,
        ),
    ] {
        for locale in [Locale::EnUs, Locale::JaJp] {
            let mut frame = InitialFrame {
                width: content.max_width,
                height: content.max_height,
                rgba8: vec![
                    0;
                    usize::from(content.max_width) * usize::from(content.max_height) * 4
                ],
            };
            let targets = pointer_bar(&mut frame, locale, &choices);
            let [(code, bounds)] = targets.as_slice() else {
                panic!("the compact footer should expose one safe control");
            };
            assert_eq!(*code, expected);
            assert_eq!(frame.height, ready.max_height);
            let label = choices
                .iter()
                .find(|&&(code, _)| code == expected)
                .unwrap()
                .1;
            let (x, y) = find(&frame, text(locale, label), ColorRole::TextSecondary).unwrap();
            assert!(pointer_contains(*bounds, x as u16, y as u16));
        }
    }
}

#[test]
fn narrow_agenda_scrolls_to_a_hidden_row_and_closes_with_the_pointer() {
    let (snapshot, events) = stored(2, "");
    let close = text(Locale::EnUs, "calendar.pointer.close");
    let (owner, ended) = run_product_with_inputs(
        (260, 200),
        MemoryOwner::new(snapshot),
        |next_frame| {
            let initial = next_frame(&[]);
            assert!(find(&initial, &events[1].draft.title, ColorRole::TextPrimary).is_none());
            let (x, y) = find(&initial, &events[0].draft.title, ColorRole::TextPrimary).unwrap();
            let scrolled = next_frame(&[SurfaceInputKind::PointerWheel {
                x: x as u16,
                y: y as u16,
                horizontal: 0,
                vertical: -120,
            }]);
            assert_selected_row_visible(&scrolled, &events[1], "compact agenda scroll");
            assert!(find(&scrolled, close, ColorRole::TextSecondary).is_some());
        },
        &[SurfaceInputKind::PointerButton {
            button: 1,
            pressed: true,
            x: 18,
            y: 190,
        }],
    );
    ended.unwrap();
    assert_eq!(owner.writes, 0);
}

#[test]
fn editor_pointer_targets_use_the_fields_drawn_at_each_surface_size() {
    use crate::initial_screen::event_editor_view;

    let editor = editor("Plan1", 3);
    for locale in LOCALES {
        for height in [200, 112, 20] {
            let view = event_editor_view(ready(320, height), locale, &editor, true, None);
            assert!(view.pointer_fields.iter().any(|&(index, _)| index == 3));
            for &(index, rect) in &view.pointer_fields {
                let label = text(locale, LABELS[index]);
                let (x, y) = find(&view.frame, label, ColorRole::TextSecondary).unwrap();
                assert!(pointer_contains(rect, x as u16, y as u16));
                assert!(!pointer_contains(rect, (rect.x - 1) as u16, y as u16));
            }
        }
        let question = event_editor_view(
            ready(320, 200),
            locale,
            &editor,
            true,
            Some(EditorError::DiscardAsked),
        );
        assert!(question.pointer_fields.is_empty());
        let tiny = event_editor_view(ready(34, 20), locale, &editor, true, None);
        assert!(tiny.pointer_fields.is_empty());
    }
}

#[test]
fn narrow_editor_does_not_draw_field_labels_outside_their_content_box() {
    use crate::initial_screen::event_editor_view;

    for locale in LOCALES {
        let editor = editor("Plan1", 3);
        let width = 34;
        let tiny = event_editor_view(ready(width, 20), locale, &editor, true, None);
        assert!(tiny.pointer_fields.is_empty());
        let label_color = rgba(ColorRole::TextSecondary);
        for y in 6..15 {
            for x in (i32::from(width) - 12)..i32::from(width) {
                assert_ne!(
                    pixel(&tiny.frame, x, y),
                    Some(label_color),
                    "{locale:?}, label at ({x}, {y})"
                );
            }
        }

        let wide = event_editor_view(ready(320, 20), locale, &editor, true, None);
        let label = text(locale, LABELS[3]);
        let (x, y) = find(&wide.frame, label, ColorRole::TextSecondary).unwrap();
        assert!(wide
            .pointer_fields
            .iter()
            .any(|&(index, rect)| { index == 3 && pointer_contains(rect, x as u16, y as u16) }));
    }
}

#[test]
fn primary_pointer_press_focuses_the_drawn_calendar_editor_field() {
    let (snapshot, _) = stored(0, "");
    let escape = SurfaceInputKind::Key {
        code: 1,
        pressed: true,
    };
    let press = |x, y, button, pressed| SurfaceInputKind::PointerButton {
        button,
        pressed,
        x: x as u16,
        y: y as u16,
    };
    let (owner, ended) = run_product_with_inputs(
        (320, 200),
        MemoryOwner::new(snapshot),
        |next_frame| {
            let agenda = next_frame(&[]);
            let new = text(Locale::EnUs, "calendar.pointer.new");
            let (x, y) = find(&agenda, new, ColorRole::TextSecondary).unwrap();
            let form = next_frame(&[press(x, y, 1, true)]);
            let label = text(Locale::EnUs, LABELS[3]);
            let (x, y) = find(&form, label, ColorRole::TextSecondary).unwrap();
            assert_ne!(pixel(&form, 8, y), Some(rgba(ColorRole::Border)));
            let focused = next_frame(&[
                press(x, y, 1, false),
                press(x, y, 2, true),
                press(x, y, 1, true),
            ]);
            let (_, y) = find(&focused, label, ColorRole::TextSecondary).unwrap();
            assert_eq!(pixel(&focused, 8, y), Some(rgba(ColorRole::Border)));
            let _ = next_frame(&[escape]);
        },
        &[escape],
    );
    ended.unwrap();
    assert_eq!(owner.writes, 0);
}
