use super::{fixture, key};
use nagi_sheets_core::{CellError, CellValue, MAX_TEXT_BYTES};

#[test]
fn formula_tokens_preserve_diagnostic_identifiers() {
    use CellError::*;
    for (error, code, token) in [
        (DivByZero, "DIV_BY_ZERO", Some("#DIV/0!")),
        (InvalidReference, "INVALID_REFERENCE", Some("#REF!")),
        (ValueError, "VALUE_ERROR", Some("#VALUE!")),
        (NameError, "NAME_ERROR", Some("#NAME?")),
        (NotAvailable, "NOT_AVAILABLE", Some("#N/A")),
        (CircularReference, "CIRCULAR_REFERENCE", Some("#CIRC!")),
        (InvalidSyntax, "INVALID_SYNTAX", Some("#ERROR!")),
        (LimitExceeded, "LIMIT_EXCEEDED", Some("#LIMIT!")),
        (NumericError, "NUMERIC_ERROR", Some("#NUM!")),
        (DuplicateIdentity, "DUPLICATE_IDENTITY", None),
        (DuplicateName, "DUPLICATE_NAME", None),
        (UnsupportedVersion, "UNSUPPORTED_VERSION", None),
    ] {
        assert_eq!(error.formula_token(), token, "{error:?}");
        assert_eq!(error.code(), code);
        assert_eq!(error.to_string(), code);
    }
}

#[test]
fn calculated_errors_match_the_cell_and_change_event() {
    let (mut book, sheet, _) = fixture();
    let cell = key(sheet, "A1");
    let too_long = format!("=LEFT(\"x\",{})", MAX_TEXT_BYTES + 1);
    for (formula, expected) in [
        ("=1/0", "#DIV/0!"),
        ("=\"文字\"+1", "#VALUE!"),
        ("=IFS(FALSE,1)", "#N/A"),
        ("=1e308*10", "#NUM!"),
        (too_long.as_str(), "#LIMIT!"),
        ("=A1", "#CIRC!"),
    ] {
        let event = book.set_formula(cell, formula).unwrap();
        assert!(!event.is_successful(), "{formula}");
        let CellValue::Error(error) = *book.get_cell(cell).unwrap() else {
            panic!("expected an error for {formula}");
        };
        assert_eq!(error.formula_token(), Some(expected), "{formula}");
        assert_eq!(event.recalculation.errors, [(cell, error)], "{formula}");
    }
}

#[test]
fn deleted_sheet_yields_a_stored_reference_error() {
    let (mut book, sheet, source) = fixture();
    let cell = key(sheet, "B1");
    let initial = book.set_formula(cell, "='日本語 集計'!A1").unwrap();
    assert!(initial.is_successful());
    let event = book.delete_sheet(source).unwrap();
    assert_eq!(
        event.recalculation.errors,
        [(cell, CellError::InvalidReference)]
    );
    let CellValue::Error(error) = book.get_cell(cell).unwrap() else {
        panic!("expected a reference error");
    };
    assert_eq!(error.formula_token(), Some("#REF!"));
}

#[test]
fn rejected_formulas_report_tokens_without_replacing_the_cell() {
    let (mut book, sheet, _) = fixture();
    let cell = key(sheet, "B1");
    book.set_formula(cell, "=A1+1").unwrap();
    for (formula, expected) in [
        ("=UNKNOWN(1)", "#NAME?"),
        ("=SUM(", "#ERROR!"),
        ("=A0", "#REF!"),
        ("=1e999", "#NUM!"),
        ("=SUM(A1:A100001)", "#LIMIT!"),
    ] {
        let error = book.set_formula(cell, formula).unwrap_err();
        assert_eq!(error.formula_token(), Some(expected), "{formula}");
        assert_eq!(book.get_cell(cell).unwrap(), &CellValue::Number(1.));
    }
    book.set_value(key(sheet, "A1"), CellValue::Number(2.))
        .unwrap();
    assert_eq!(book.get_cell(cell).unwrap(), &CellValue::Number(3.));
}
