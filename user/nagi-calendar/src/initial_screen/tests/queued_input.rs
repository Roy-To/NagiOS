//! Keys that arrive faster than the screen is drawn. Reading the calendar and
//! drawing once for every character holds up the keys behind it until the
//! system drops them.

use super::*;

const SIZE: (u16, u16) = (640, 480);
const ESCAPE: u16 = 1;
const BACKSPACE: u16 = 14;
const TAB: u16 = 15;
const E: u16 = 18;
const ENTER: u16 = 28;
const A: u16 = 30;
const LEFT_SHIFT: u16 = 42;
const N: u16 = 49;
const SPACE: u16 = 57;
const DELETE: u16 = 111;
const HOME: u16 = 102;

/// Presses and lets go of each key.
fn strokes(codes: &[u16]) -> Vec<u16> {
    codes
        .iter()
        .flat_map(|&code| [code, code | RELEASED])
        .collect()
}

/// Sends the keys all at once and reads frames until the screen is `expected`,
/// which fails by running into the read timeout. `expected` must not come up
/// on the way there. Returns how many it took. A
/// frame does not fit the stream, so while the product waits for its first one
/// to be read, the keys behind it are waiting already.
fn burst(
    next_frame: &mut dyn FnMut(&[u16]) -> InitialFrame,
    keys: &[u16],
    expected: &InitialFrame,
) -> usize {
    let mut frame = next_frame(keys);
    let mut frames = 1;
    while frame.rgba8 != expected.rgba8 {
        frame = next_frame(&[]);
        frames += 1;
    }
    frames
}

/// Opens the editor of a new event, gives it the keys and returns the owner.
fn typed(drive: impl FnOnce(&mut dyn FnMut(&[u16]) -> InitialFrame)) -> MemoryOwner {
    run_product(SIZE, MemoryOwner::new(stored(1, "").0), |next_frame| {
        next_frame(&[]);
        next_frame(&[N]);
        drive(next_frame);
    })
}

#[test]
fn a_burst_of_typing_takes_a_few_frames_and_reads() {
    const TYPED: usize = 40;
    // Letters that alternate change a field that is full on the screen, and the
    // last one is seen only at the end.
    let mut keys: Vec<u16> = [A, E].into_iter().cycle().take(TYPED).collect();
    keys[TYPED - 1] = N;
    let mut expected = None;
    typed(|next_frame| {
        for &key in &keys {
            expected = Some(next_frame(&[key]));
        }
        discard(next_frame);
    });
    let expected = expected.unwrap();

    let mut frames = 0;
    let owner = typed(|next_frame| {
        frames = burst(next_frame, &strokes(&keys), &expected);
        discard(next_frame);
    });
    assert!(frames <= TYPED / 2, "{frames} frames for {TYPED} keys");
    // One read for each press and each release would be 80. Those without a key
    // come every 100 ms.
    assert!(owner.reads <= TYPED, "{} reads", owner.reads);
}

/// Enter saves, Escape answers a question only once it was shown, and Tab goes
/// to another field: waiting must not change what they do.
#[test]
fn waiting_keys_do_what_they_do_one_at_a_time() {
    let text = [A, SPACE, A, E, A, BACKSPACE, N, HOME, DELETE, E, E];
    let ends: [&[u16]; 6] = [
        // Another field, which takes only digits.
        &[TAB, BACKSPACE, BACKSPACE, 2, 11, A],
        &[ESCAPE],
        &[ESCAPE, A],
        // Discards, and the next key opens another new event.
        &[ESCAPE, ESCAPE, N, E],
        // Saves, and edits what was saved.
        &[ENTER, E, A, A],
        &[ENTER, E, A, ENTER],
    ];
    for end in ends {
        let keys = [&text, end].concat();
        let saves = end.iter().filter(|&&key| key == ENTER).count();
        let leave = |next_frame: &mut dyn FnMut(&[u16]) -> InitialFrame| match end {
            [ESCAPE] => {
                next_frame(&[ESCAPE]);
            }
            [.., ENTER] => {
                next_frame(&[ESCAPE]);
            }
            [ENTER, ..] => {
                discard(next_frame);
                next_frame(&[ESCAPE]);
            }
            _ => {
                discard(next_frame);
            }
        };
        let mut expected = None;
        let single = typed(|next_frame| {
            let mut before = None;
            for &key in &keys {
                // A key that changes nothing gets no frame.
                let nothing = key == A && end[0] == TAB && before == Some(11);
                if !nothing {
                    expected = Some(next_frame(&[key, key | RELEASED]));
                }
                before = Some(key);
            }
            leave(next_frame);
        });
        let waiting = typed(|next_frame| {
            burst(next_frame, &strokes(&keys), expected.as_ref().unwrap());
            leave(next_frame);
        });
        assert_eq!((single.writes, waiting.writes), (saves, saves), "{end:?}");
    }
}

/// Shift counts for the letters it was held for, also within one frame.
#[test]
fn shift_applies_to_the_waiting_keys_it_was_held_for() {
    let mut keys = strokes(&[A, A]);
    keys.push(LEFT_SHIFT);
    keys.extend(strokes(&[E, E]));
    keys.push(LEFT_SHIFT | RELEASED);
    keys.extend(strokes(&[A, A]));
    let owner = typed(|next_frame| {
        let mut frame = next_frame(&keys);
        while find(&frame, "aaEEaa", ColorRole::TextPrimary).is_none() {
            frame = next_frame(&[]);
        }
        next_frame(&[ENTER]);
        next_frame(&[ESCAPE]);
    });
    assert_eq!(owner.writes, 1);
}

/// Typing touches no stored event, but it is still not taken from a Session
/// that is over.
#[test]
fn typing_after_the_session_is_over_ends_the_product_without_a_frame() {
    let owner = MemoryOwner::new(stored(1, "").0);
    let session_over = owner.session_over.clone();
    let (owner, ended) = run_product_to_its_end(
        SIZE,
        owner,
        |next_frame| {
            next_frame(&[]);
            next_frame(&[N]);
            next_frame(&[A]);
            session_over.store(true, Ordering::SeqCst);
        },
        &[A],
    );
    assert_eq!(
        ended.unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    assert_eq!(owner.writes, 0);
}
