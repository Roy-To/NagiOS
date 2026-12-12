use super::{eval, fixture, key};
use nagi_sheets_core::{CellError, CellValue, MAX_TEXT_BYTES};

#[test]
fn slices_match_unicode_scalars_at_both_ends() {
    let (mut book, sheet, _) = fixture();
    for text in ["", "日", "a😀e\u{301}本", "👩\u{200d}💻!"] {
        book.set_value(key(sheet, "A1"), CellValue::Text(text.into()))
            .unwrap();
        let chars: Vec<_> = text.chars().collect();
        let len = chars.len();
        for n in 0..=len + 1 {
            let cases = [
                (format!("=LEFT(A1,{n})"), &chars[..n.min(len)]),
                (format!("=RIGHT(A1,{n})"), &chars[len.saturating_sub(n)..]),
                (
                    format!("=MID(A1,{},2)", n + 1),
                    &chars[n.min(len)..(n + 2).min(len)],
                ),
            ];
            for (formula, expected) in cases {
                assert_eq!(
                    eval(&mut book, sheet, &formula),
                    CellValue::Text(expected.iter().collect()),
                    "{formula} on {text:?}"
                );
            }
        }
    }
}

#[test]
fn slice_counts_preserve_validation_and_error_order() {
    let (mut book, sheet, _) = fixture();
    for (formula, error) in [
        ("=RIGHT(A1,-1)", CellError::ValueError),
        ("=LEFT(A1,1.5)", CellError::ValueError),
        ("=MID(A1,0,1/0)", CellError::ValueError),
        ("=MID(A1,1,1/0)", CellError::DivByZero),
        ("=MID(1/0,0,0)", CellError::DivByZero),
        ("=RIGHT(A1,65537)", CellError::LimitExceeded),
    ] {
        assert_eq!(
            eval(&mut book, sheet, formula),
            CellValue::Error(error),
            "{formula}"
        );
    }
}

#[test]
#[ignore = "release host measurement without a timing threshold"]
fn measure_short_slices_of_long_text() {
    use std::time::Instant;
    let (mut book, sheet, _) = fixture();
    for (cell, formula) in [
        ("B1", "=LEFT(A1,1)"),
        ("C1", "=MID(A1,2,1)"),
        ("D1", "=RIGHT(A1,1)"),
    ] {
        book.set_formula(key(sheet, cell), formula).unwrap();
    }
    let input = key(sheet, "A1");
    let mut samples = Vec::new();
    for round in 0..34 {
        let mut inputs = Vec::with_capacity(100);
        for i in 0..100 {
            let prefix = if i % 2 == 0 { "a" } else { "b" };
            let text = format!("{prefix}日{}😀", "x".repeat(MAX_TEXT_BYTES - 8));
            inputs.push(CellValue::Text(text));
        }
        let start = Instant::now();
        for value in inputs {
            let event = book.set_value(input, value).unwrap();
            assert!(event.is_successful());
            assert_eq!(event.recalculation.evaluated.len(), 3);
        }
        let elapsed = start.elapsed();
        for (cell, expected) in [("B1", "b"), ("C1", "日"), ("D1", "😀")] {
            assert_eq!(
                book.get_cell(key(sheet, cell)).unwrap(),
                &CellValue::Text(expected.into())
            );
        }
        if round >= 3 {
            samples.push(elapsed);
        }
    }
    samples.sort_unstable();
    println!(
        "100 updates × 3 slices, median {:?}",
        samples[samples.len() / 2]
    );
}
