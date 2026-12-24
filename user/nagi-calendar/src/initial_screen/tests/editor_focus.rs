//! Tab and Shift+Tab in the editor, driven through the product's own loop.

use super::*;

const SIZE: (u16, u16) = (320, 200);
const ESCAPE: u16 = 1;
const TAB: u16 = 15;
const LEFT_SHIFT: u16 = 42;
const N: u16 = 49;
const RIGHT_SHIFT: u16 = 54;

#[test]
fn shift_tab_goes_back_through_the_fields_and_wraps() {
    let owner = run_product(SIZE, MemoryOwner::new(stored(1, "").0), |next_frame| {
        next_frame(&[]);
        let mut fields = vec![next_frame(&[N])];
        for _ in 1..5 {
            fields.push(next_frame(&[TAB]));
        }
        // Tab goes down the form. The focused field is the framed one.
        for (index, frame) in fields.iter().enumerate() {
            for (row, label) in LABELS.iter().enumerate() {
                let label = text(Locale::EnUs, label);
                let (_, y) = find(frame, label, ColorRole::TextSecondary).unwrap();
                let framed = pixel(frame, 8, y) == Some(rgba(ColorRole::Border));
                assert_eq!(framed, row == index, "{label} after {index} Tab keys");
            }
        }
        let mut expect = |keys: &[u16], field: usize| {
            assert!(
                next_frame(keys).rgba8 == fields[field].rgba8,
                "{keys:?} did not lead to field {field}"
            );
        };
        expect(&[LEFT_SHIFT, TAB], 3);
        expect(&[TAB], 2);
        // Either Shift key counts, for as long as one of them is held.
        expect(&[RIGHT_SHIFT, LEFT_SHIFT | RELEASED, TAB], 1);
        expect(&[TAB], 0);
        expect(&[TAB], 4);
        expect(&[RIGHT_SHIFT | RELEASED, TAB], 0);
        expect(&[TAB], 1);
        next_frame(&[ESCAPE]);
    });
    assert_eq!(owner.writes, 0);
}

#[test]
fn a_shift_key_held_since_before_the_editor_opened_counts() {
    run_product(SIZE, MemoryOwner::new(stored(1, "").0), |next_frame| {
        next_frame(&[]);
        let title = next_frame(&[LEFT_SHIFT, N]);
        let last = next_frame(&[TAB]);
        assert!(next_frame(&[LEFT_SHIFT | RELEASED, TAB]).rgba8 == title.rgba8);
        assert!(next_frame(&[TAB]).rgba8 != last.rgba8);
        next_frame(&[ESCAPE]);
    });
}
