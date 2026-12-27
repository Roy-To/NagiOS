//! Words stay whole where the body and the messages wrap, and the caret keeps
//! following the lines as they are drawn.

use super::caret_tests::{caret, draft, press_all};
use super::layout_tests::{assert_inside_card, find, note, open, press, show};
use super::{
    fit_line, shortened_line, text_advance, wrap_lines, wrap_text, ColorRole, ELLIPSIS, LINE_HEIGHT,
};
use nagi_abi::{INPUT_KEY_DOWN, INPUT_KEY_SPACE, INPUT_KEY_TAB, INPUT_KEY_UP};

const KEY_A: u16 = 30;
const KEY_S: u16 = 31;
const HOME: u16 = 102;
const RIGHT: u16 = 106;
const DELETE: u16 = 111;
const SIZE: (u16, u16) = (240, 480);
/// The width of the text at `SIZE`: 25 letters and a rest of 3 pixels.
const WIDTH: i32 = 240 - 15 * 2 - 32;
const WORDS: &str = "The quick brown fox jumps over the lazy dog, then 3.14 (or so) rests well.";

fn shown(text: &str, width: i32) -> Vec<&str> {
    wrap_lines(text, width)
        .into_iter()
        .map(|line| &text[line])
        .collect()
}

#[test]
fn words_are_whole_at_every_width_that_holds_them() {
    let longest = WORDS.split(' ').map(text_advance).max().unwrap();
    for width in longest..text_advance(WORDS) + 8 {
        let lines = shown(WORDS, width);
        assert_eq!(lines.concat(), WORDS, "nothing is left out at {width}");
        let words: Vec<_> = lines
            .iter()
            .flat_map(|line| line.split_whitespace())
            .collect();
        assert_eq!(words, WORDS.split(' ').collect::<Vec<_>>(), "{width}");
        for (index, line) in lines.iter().enumerate() {
            assert!(!line.starts_with(' '), "{line:?} at {width}");
            assert!(
                text_advance(line.trim_end()) <= width,
                "{line:?} at {width}"
            );
            // The next word would not have fitted.
            if let Some(next) = lines.get(index + 1) {
                let word = next.split(' ').next().unwrap();
                assert!(
                    text_advance(line) + text_advance(word) > width,
                    "{line:?} {width}"
                );
            }
        }
    }
}

#[test]
fn text_without_spaces_fills_its_lines() {
    // Japanese has a break between any two characters.
    assert_eq!(shown("日本語の本文", 30), ["日本語", "の本文"]);
    // A Latin word in it is kept whole, but nothing around it moves with it.
    assert_eq!(shown("日本Nagiの本文", 47), ["日本", "Nagiの", "本文"]);
    // A word wider than a line fills lines from where it starts one.
    assert_eq!(shown("ab abcdefghij", 28), ["ab ", "abcd", "efgh", "ij"]);
    assert_eq!(shown("abcd\n\nefghi", 28), ["abcd", "", "efgh", "i"]);
    // Always one line, and one character where none fits.
    assert_eq!(shown("", 28), [""]);
    assert_eq!(shown("ab", 1), ["a", "b"]);
}

#[test]
fn one_space_ends_a_full_line_and_more_go_on_below() {
    assert_eq!(shown("abcd efgh", 28), ["abcd ", "efgh"]);
    assert_eq!(shown("abcd ", 28), ["abcd "]);
    assert_eq!(shown("abcd   ef", 28), ["abcd ", "  ef"]);
    assert_eq!(shown("abcd \nef", 28), ["abcd ", "ef"]);
    // Spaces alone, as many as are typed, are never without a line.
    let spaces = " ".repeat(40);
    let lines = shown(&spaces, 28);
    assert_eq!(lines.concat(), spaces);
    assert!(lines.iter().all(|line| line.len() <= 5), "{lines:?}");
}

#[test]
fn a_shortened_line_still_uses_all_its_room() {
    let width = text_advance("Meeting notes") + text_advance(ELLIPSIS);
    assert_eq!(
        fit_line("Meeting notestaking and more", width),
        ("Meeting notes", ELLIPSIS)
    );
    assert_eq!(shortened_line("first\nsecond", 200), "first");
    assert_eq!(shortened_line("ab", 1), "a");
    assert_eq!(shortened_line("", 1), "");
}

#[test]
fn the_messages_and_the_body_are_drawn_with_whole_words() {
    for size in [(640, 480), (320, 320), SIZE] {
        let body = [WORDS; 60].join(" ");
        let mut view = open(super::Locale::EnUs, &[note(1, Some(&body))]);
        let margin = (i32::from(size.0.min(size.1)) / 16).clamp(8, 24);
        let width = i32::from(size.0) - margin * 2 - 32;
        let reading = show(&mut view, size);
        assert_inside_card(&reading, &format!("{size:?}"));
        let narrower = width - text_advance(ELLIPSIS);
        let first = wrap_text(&body, narrower).swap_remove(0);
        assert!(find(&reading, first.trim_end(), ColorRole::TextPrimary).is_some());
        // The mark follows the last word, not the space after it.
        let marked = wrap_text(&body, narrower).iter().any(|line| {
            let line = format!("{}{ELLIPSIS}", line.trim_end());
            find(&reading, &line, ColorRole::TextPrimary).is_some()
        });
        assert!(marked, "{size:?}");
        press(&mut view, INPUT_KEY_TAB);
        let editing = show(&mut view, size);
        let last = wrap_text(&body, width).pop().unwrap();
        assert!(find(&editing, &last, ColorRole::TextPrimary).is_some());
    }
    // The question before a delete takes two lines here.
    let mut view = open(super::Locale::EnUs, &[note(1, Some("body"))]);
    show(&mut view, SIZE);
    press(&mut view, DELETE);
    let asked = show(&mut view, SIZE);
    let message = view.localizer.text("product.delete_confirm");
    let lines = wrap_text(message, WIDTH);
    assert!(lines.len() > 1, "{lines:?}");
    let words = lines.iter().flat_map(|line| line.split_whitespace());
    assert!(words.eq(message.split_whitespace()), "{lines:?}");
    for line in &lines {
        let drawn = find(&asked, line.trim_end(), ColorRole::Danger);
        assert!(drawn.is_some(), "{line}");
    }
}

#[test]
fn a_word_typed_past_the_edge_takes_the_caret_to_the_next_line() {
    // 24 letters: the next word starts right at the edge.
    let body = "abcdefghijkl abcdefghijk";
    let mut view = open(super::Locale::EnUs, &[note(1, Some(body))]);
    press(&mut view, INPUT_KEY_TAB);
    let (end, top) = caret(&show(&mut view, SIZE));
    let left = end - text_advance(body);
    // The 25th letter still fits, and so does the space after it, unseen.
    press(&mut view, KEY_A);
    assert_eq!(caret(&show(&mut view, SIZE)), (end + 7, top));
    press(&mut view, INPUT_KEY_SPACE);
    assert_eq!(
        caret(&show(&mut view, SIZE)),
        (left + WIDTH, top),
        "in the field"
    );
    press(&mut view, KEY_S);
    assert_eq!(caret(&show(&mut view, SIZE)), (left + 7, top + LINE_HEIGHT));
    // A letter more in the last word of a full line moves all of the word.
    let mut view = open(
        super::Locale::EnUs,
        &[note(1, Some("abcdefghijkl abcdefghijkl"))],
    );
    press(&mut view, INPUT_KEY_TAB);
    show(&mut view, SIZE);
    press(&mut view, KEY_S);
    let canvas = show(&mut view, SIZE);
    assert_eq!(caret(&canvas), (left + 13 * 7, top + LINE_HEIGHT));
    let word = find(&canvas, "abcdefghijkls", ColorRole::TextPrimary);
    assert_eq!(word, Some((left, top + LINE_HEIGHT)));
}

#[test]
fn up_and_down_follow_the_lines_between_words() {
    let lines = shown(WORDS, WIDTH);
    assert!(lines.len() > 2, "{lines:?}");
    let mut view = open(super::Locale::EnUs, &[note(1, Some(WORDS))]);
    press_all(&mut view, &[INPUT_KEY_TAB, HOME]);
    press_all(&mut view, &[RIGHT; 3]);
    let (x, top) = caret(&show(&mut view, SIZE));
    for row in 1..lines.len() as i32 {
        press(&mut view, INPUT_KEY_DOWN);
        assert_eq!(caret(&show(&mut view, SIZE)), (x, top + row * LINE_HEIGHT));
    }
    press(&mut view, INPUT_KEY_UP);
    press(&mut view, KEY_S);
    let at = lines[..lines.len() - 2].concat().len() + 3;
    let expected = format!("{}s{}", &WORDS[..at], &WORDS[at..]);
    assert_eq!(draft(&view), expected);
}

#[test]
fn a_word_moved_down_still_fits_its_line() {
    // A moved word is not measured again, which takes this:
    let space = text_advance(" ");
    let latin = ('!'..='\u{2019}').filter(|character| super::is_latin(*character));
    assert!(latin
        .map(|character| text_advance(&character.to_string()))
        .all(|advance| advance == space));
    for before in [" ", "i ", "あ", "。", "é"] {
        for word in ["mmmmmmmmmmmmmmmm", "iiiiiiiiiiiimmmm", "aaéaaéééaaaéaaaé"] {
            let text = format!("{before}{word}");
            for width in super::MIN_TEXT_WIDTH..200 {
                for line in super::wrap_lines(&text, width) {
                    let drawn = super::text_advance(text[line.clone()].trim_end_matches(' '));
                    assert!(drawn <= width, "{:?} is {drawn} in {width}", &text[line]);
                }
            }
        }
    }
}

#[test]
fn accents_and_curly_apostrophes_do_not_divide_a_word() {
    for text in [
        "a café in Zürich",
        "we don\u{2019}t say cafe\u{301} here",
        "日本のcaféとnaïve店",
    ] {
        let words: Vec<_> = ["café", "Zürich", "don\u{2019}t", "cafe\u{301}", "naïve"]
            .into_iter()
            .filter(|word| text.contains(word))
            .collect();
        assert_eq!(words.len(), 2, "{text}");
        let longest = words.iter().map(|word| text_advance(word)).max().unwrap();
        for width in longest..text_advance(text) + 8 {
            let lines = shown(text, width);
            assert_eq!(lines.concat(), text);
            for word in &words {
                let whole = lines.iter().any(|line| line.contains(word));
                assert!(whole, "{word} at {width}: {lines:?}");
            }
        }
    }
}
