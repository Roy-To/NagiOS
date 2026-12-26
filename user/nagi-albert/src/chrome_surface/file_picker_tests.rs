//! Host acceptance for the file picker: the user must be able to see which
//! file a key or a press hands to the page.

use super::*;
use crate::file_picker::{
    FilePickerState, PickerEntry, PickerKey, PickerLayout, PickerOutcome, MAX_PICKER_ENTRIES,
};

/// From the lowest surface that has a picker to the usual one.
const HEIGHTS: core::ops::RangeInclusive<u32> = 84..=200;

fn picker(names: &[String]) -> FilePickerState {
    let entries = names
        .iter()
        .map(|name| PickerEntry {
            name: name.clone(),
            size: 12,
        })
        .collect();
    FilePickerState::new(entries, &[])
}

fn full_picker() -> FilePickerState {
    let names: Vec<_> = (0..MAX_PICKER_ENTRIES)
        .map(|index| format!("file{index:02}.txt"))
        .collect();
    picker(&names)
}

fn render(picker: &FilePickerState, width: u32, height: u32) -> Vec<u8> {
    let mut frame = vec![0; (width * height * 4) as usize];
    let view = FilePickerView {
        title: "Choose a file",
        entries: picker.entries(),
        selected: picker.selected(),
    };
    render_file_picker(&mut frame, width, height, width as usize * 4, &view).unwrap();
    frame
}

/// The entry a press at this point chooses.
fn pressed(picker: &FilePickerState, width: u32, height: u32, x: u32, y: u32) -> Option<usize> {
    let layout = PickerLayout::new(width, height)?;
    picker.entry_at(&layout, x, y)
}

fn pixel(frame: &[u8], width: u32, x: u32, y: u32) -> Option<[u8; 3]> {
    let offset = ((y * width + x) * 4) as usize;
    (x < width).then_some(())?;
    frame.get(offset..offset + 3)?.try_into().ok()
}

/// Top left of `text` where every one of its pixels is drawn as it should be.
fn find(frame: &[u8], width: u32, text: &str, selected: bool) -> Option<(u32, u32)> {
    find_in(frame, width, 0..width, text, selected)
}

/// Row of `text` where the picker starts its title and file names.
fn row_of(frame: &[u8], width: u32, text: &str, selected: bool) -> Option<u32> {
    let left = PickerLayout::new(width, 200)?.card_x + 8;
    find_in(frame, width, left..left + 1, text, selected).map(|(_, y)| y)
}

fn find_in(
    frame: &[u8],
    width: u32,
    columns: core::ops::Range<u32>,
    text: &str,
    selected: bool,
) -> Option<(u32, u32)> {
    let (color, background) = if selected {
        (ADDRESS_BG, ACCENT)
    } else {
        (PROMPT_TEXT, PROMPT_BG)
    };
    let mut wanted = Vec::new();
    let mut left = 0;
    for character in text.chars() {
        let (bitmap, glyph_width, cell_width) = glyph_metrics(character);
        for (row, bits) in bitmap.iter().enumerate() {
            for column in 0..glyph_width {
                let set = bits & (1 << (glyph_width - 1 - column)) != 0;
                let expected = if set { color } else { background };
                wanted.push((left + column, row as u32, expected));
            }
        }
        left += cell_width;
    }
    let height = frame.len() as u32 / 4 / width;
    (0..height)
        .flat_map(|y| columns.clone().map(move |x| (x, y)))
        .find(|(x, y)| {
            wanted
                .iter()
                .all(|(dx, dy, expected)| pixel(frame, width, x + dx, y + dy) == Some(*expected))
        })
}

#[test]
fn long_names_keep_their_start_ending_and_size() {
    let names: Vec<_> = (1..=2)
        .map(|index| format!("quarterly-report-draft-for-review-2026-0{index}.pdf"))
        .collect();
    let picker = picker(&names);
    let frame = render(&picker, 320, 200);
    for (index, ending) in ["-01.pdf  12 B", "-02.pdf  12 B"].into_iter().enumerate() {
        let selected = index == 0;
        let (_, y) = find(&frame, 320, ending, selected)
            .unwrap_or_else(|| panic!("{ending} is not readable"));
        assert_eq!(pressed(&picker, 320, 200, 160, y), Some(index));
    }
    assert!(find(&frame, 320, "quarterly-report", true).is_some());
    assert!(find(&frame, 320, "quarterly-report", false).is_some());
    // The narrowest picker still tells what kind of file it is.
    let frame = render(&picker, 152, 200);
    for selected in [true, false] {
        assert!(find(&frame, 152, "...", selected).is_some());
        assert!(find(&frame, 152, ".pdf  12 B", selected).is_some());
    }
}

#[test]
fn names_that_fit_are_not_shortened() {
    let names = ["a.txt".to_owned(), "ファイル.txt".to_owned()];
    for width in [152, 320] {
        let frame = render(&picker(&names), width, 200);
        assert!(find(&frame, width, "a.txt  12 B", true).is_some());
        assert!(find(&frame, width, "ファイル.txt", false).is_some());
    }
}

#[test]
fn the_file_enter_would_choose_is_always_on_screen() {
    for height in HEIGHTS {
        let mut picker = full_picker();
        let down = [PickerKey::Down; MAX_PICKER_ENTRIES];
        let up = [PickerKey::Up; MAX_PICKER_ENTRIES];
        for key in down.into_iter().chain(up) {
            let name = picker.entries()[picker.selected().unwrap()].name.clone();
            let frame = render(&picker, 320, height);
            assert!(
                row_of(&frame, 320, &format!("{name}  12 B"), true).is_some(),
                "{name} is off screen at height {height}"
            );
            assert_eq!(
                picker.clone().handle_key(PickerKey::Enter),
                PickerOutcome::Chosen(format!("/Documents/{name}"))
            );
            assert_eq!(picker.handle_key(key), PickerOutcome::Pending);
        }
        assert_eq!(picker.selected(), Some(0));
    }
}

#[test]
fn a_press_chooses_exactly_the_file_drawn_there() {
    for height in HEIGHTS {
        for selected in [0, 5, MAX_PICKER_ENTRIES - 1] {
            let mut picker = full_picker();
            for _ in 0..selected {
                picker.handle_key(PickerKey::Down);
            }
            let frame = render(&picker, 320, height);
            let mut drawn = vec![None; height as usize];
            for (index, entry) in picker.entries().iter().enumerate() {
                if let Some(y) = row_of(&frame, 320, &entry.name, index == selected) {
                    // A row starts one pixel above its bitmaps.
                    drawn[y as usize - 1..y as usize + 10].fill(Some(index));
                }
            }
            for (y, expected) in drawn.into_iter().enumerate() {
                assert_eq!(
                    pressed(&picker, 320, height, 160, y as u32),
                    expected,
                    "row {y} at height {height}, selected {selected}"
                );
            }
        }
    }
}

#[test]
fn the_title_row_tells_when_there_are_more_files() {
    for height in HEIGHTS {
        let mut picker = full_picker();
        for index in 1..=MAX_PICKER_ENTRIES {
            let frame = render(&picker, 320, height);
            let all_drawn =
                picker.entries().iter().enumerate().all(|(row, entry)| {
                    row_of(&frame, 320, &entry.name, row + 1 == index).is_some()
                });
            let count = format!("{index}/{MAX_PICKER_ENTRIES}");
            // It ends where the file rows end, 8 pixels inside the card.
            let left = 292 - text_pixel_width(&count);
            let count = find_in(&frame, 320, left..left + 1, &count, false);
            assert_eq!(count.is_none(), all_drawn, "{index} at height {height}");
            assert!(row_of(&frame, 320, "Choose a file", false).is_some());
            picker.handle_key(PickerKey::Down);
        }
        // Without room for both, the title stays whole.
        let frame = render(&picker, 152, height);
        assert!(row_of(&frame, 152, "Choose a file", false).is_some());
    }
}

#[test]
fn the_picker_never_draws_outside_its_card() {
    let mut names = vec!["開".repeat(16), "W".repeat(48)];
    names.extend((0..10).map(|index| format!("file{index:02}.txt")));
    let mut picker = picker(&names);
    for _ in 0..MAX_PICKER_ENTRIES {
        for (width, height) in [(152, 84), (152, 200), (200, 90), (320, 200), (640, 480)] {
            let frame = render(&picker, width, height);
            let card = PickerLayout::new(width, height).unwrap();
            for y in 0..height {
                for x in 0..width {
                    let inside = (card.card_x..card.card_x + card.card_width).contains(&x)
                        && (card.card_y..card.card_y + card.card_height).contains(&y);
                    let scrim = pixel(&frame, width, x, y) == Some(PROMPT_SCRIM);
                    assert_ne!(inside, scrim, "{x},{y} on {width}x{height}");
                }
            }
        }
        picker.handle_key(PickerKey::Down);
    }
}
