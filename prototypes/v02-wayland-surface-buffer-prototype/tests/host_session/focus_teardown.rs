use super::*;
use smithay::{backend::input::ButtonState, input::pointer::ButtonEvent};

fn left_button(session: &mut Session, serial: u32, state: ButtonState) {
    session.pointer.button(
        &mut session.host,
        &ButtonEvent {
            serial: serial.into(),
            time: serial,
            button: 0x110,
            state,
        },
    );
    session.pointer.frame(&mut session.host);
    session.exchange();
}

#[test]
fn destroying_a_focused_window_preserves_the_other_input_target() {
    for destroy_keyboard_target in [true, false] {
        let mut session = connect();
        let left = session.open();
        let a = session.map(&left);
        let right = session.open();
        let b = session.map(&right);
        session.focus(Some(&left), 1);
        session
            .keyboard
            .set_focus(&mut session.host, Some(right.target.clone()), 3.into());
        session.exchange();
        assert_eq!(session.app.keyboard_focus.as_ref(), Some(&right.surface));
        assert_eq!(session.app.pointer_focus.as_ref(), Some(&left.surface));

        // Only destruction of the pointer target should end the implicit grab.
        left_button(&mut session, 4, ButtonState::Pressed);
        assert!(session.pointer.is_grabbed());
        let (survivor, buffer) = if destroy_keyboard_target {
            session.destroy(right, b);
            assert!(session.keyboard.current_focus().is_none());
            assert!(session.app.keyboard_focus.is_none());
            assert_eq!(session.pointer.current_focus().as_ref(), Some(&left.target));
            assert_eq!(session.app.pointer_focus.as_ref(), Some(&left.surface));
            (left, a)
        } else {
            session.destroy(left, a);
            assert!(session.pointer.current_focus().is_none());
            assert!(session.app.pointer_focus.is_none());
            assert_eq!(
                session.keyboard.current_focus().as_ref(),
                Some(&right.target)
            );
            assert_eq!(session.app.keyboard_focus.as_ref(), Some(&right.surface));
            (right, b)
        };

        assert_eq!(session.pointer.is_grabbed(), destroy_keyboard_target);
        left_button(&mut session, 5, ButtonState::Released);
        assert!(!session.pointer.is_grabbed());

        session.focus(Some(&survivor), 6);
        session.destroy(survivor, buffer);
        session.assert_focus(None);
        assert!(session.keyboard.current_focus().is_none());
        assert!(session.pointer.current_focus().is_none());
    }
}
