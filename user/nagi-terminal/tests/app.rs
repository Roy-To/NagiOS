use nagi_localization::Locale;
use nagi_terminal::app::{run, InputEvent, RunEnd};
use nagi_terminal::screen::Screen;
use nagi_terminal::Terminal;

const ENTER: u16 = 28;

fn keys(codes: &[u16]) -> Vec<InputEvent> {
    codes
        .iter()
        .flat_map(|&code| {
            [
                InputEvent::Key {
                    code,
                    pressed: true,
                },
                InputEvent::Key {
                    code,
                    pressed: false,
                },
            ]
        })
        .collect()
}

/// e, x, i, t
const EXIT: [u16; 4] = [18, 45, 23, 20];

#[test]
fn typed_exit_ends_the_loop_with_code_zero_after_drawing_each_change() {
    let mut terminal = Terminal::new(Locale::EnUs);
    let mut screen = Screen::new(320, 120);
    let mut events = keys(&EXIT);
    events.insert(0, InputEvent::Pointer);
    events.extend(keys(&[ENTER]));
    let mut events = events.into_iter();
    let mut frames = Vec::new();
    let end = run(
        &mut terminal,
        &mut screen,
        |w, h, pixels: &[u8]| {
            assert_eq!(pixels.len(), usize::from(w) * usize::from(h) * 4);
            frames.push(pixels.to_vec());
            Ok::<(), ()>(())
        },
        || Ok::<_, ()>(events.next()),
    );
    assert_eq!(end, RunEnd::Exited { code: 0 });
    // The first frame, then one per typed key; pointer events and releases
    // draw nothing, and nothing is drawn after exit.
    assert_eq!(frames.len(), 1 + EXIT.len());
    assert_ne!(frames[0], frames[1]);
}

#[test]
fn closed_input_and_failures_end_the_loop_without_success() {
    let mut screen = Screen::new(320, 120);
    let mut terminal = Terminal::new(Locale::EnUs);
    let end = run(
        &mut terminal,
        &mut screen,
        |_, _, _: &[u8]| Ok::<(), ()>(()),
        || Ok::<_, ()>(None),
    );
    assert_eq!(end, RunEnd::InputClosed);
    let end = run(
        &mut terminal,
        &mut screen,
        |_, _, _: &[u8]| Err(()),
        || Ok::<_, ()>(None),
    );
    assert_eq!(end, RunEnd::FrameFailed);
    let mut sent = false;
    let end = run(
        &mut terminal,
        &mut screen,
        |_, _, _: &[u8]| Ok::<(), ()>(()),
        || {
            if sent {
                Err(())
            } else {
                sent = true;
                Ok(Some(InputEvent::Key {
                    code: 30,
                    pressed: true,
                }))
            }
        },
    );
    assert_eq!(end, RunEnd::InputFailed);
    assert_eq!(terminal.input().text(), "a");
}

const LEFT_SHIFT: u16 = 42;

#[test]
fn resize_redraws_at_the_new_size_and_returned_focus_releases_modifiers() {
    let mut terminal = Terminal::new(Locale::EnUs);
    let mut screen = Screen::new(320, 120);
    let mut events = vec![
        InputEvent::Resized {
            width: 400,
            height: 200,
        },
        InputEvent::Key {
            code: LEFT_SHIFT,
            pressed: true,
        },
        // The Shift release is lost while the screen is locked.
        InputEvent::FocusReturned,
    ];
    events.extend(keys(&[30]));
    let mut events = events.into_iter();
    let mut sizes = Vec::new();
    let end = run(
        &mut terminal,
        &mut screen,
        |w, h, pixels: &[u8]| {
            assert_eq!(pixels.len(), usize::from(w) * usize::from(h) * 4);
            sizes.push((w, h));
            Ok::<(), ()>(())
        },
        || Ok::<_, ()>(events.next()),
    );
    assert_eq!(end, RunEnd::InputClosed);
    assert_eq!(sizes, [(320, 120), (400, 200), (400, 200)]);
    assert_eq!((screen.width(), screen.height()), (400, 200));
    assert_eq!(terminal.input().text(), "a", "Shift is no longer held");
}
