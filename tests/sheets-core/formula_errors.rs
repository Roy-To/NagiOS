use super::{eval, fixture, key, value};
use nagi_sheets_core::{CellError, CellInput, CellValue, Workbook, MAX_TEXT_BYTES};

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

#[test]
fn aggregates_apply_the_same_error_policy_to_expressions_and_cells() {
    let (mut book, sheet, _) = fixture();
    book.set_formula(key(sheet, "A1"), "=1/0").unwrap();
    book.set_value(key(sheet, "A2"), CellValue::Number(42.))
        .unwrap();
    for (function, expected) in [
        ("COUNT", CellValue::Number(1.)),
        ("COUNTA", CellValue::Number(2.)),
        ("SUM", CellValue::Error(CellError::DivByZero)),
        ("AVERAGE", CellValue::Error(CellError::DivByZero)),
        ("MIN", CellValue::Error(CellError::DivByZero)),
        ("MAX", CellValue::Error(CellError::DivByZero)),
    ] {
        for args in ["A1:A2", "A1,A2", "1/0,42", "A1+1,42"] {
            let formula = format!("={function}({args})");
            assert_eq!(eval(&mut book, sheet, &formula), expected, "{formula}");
        }
    }
    let args = r#"IFS(FALSE,1),"x"+1,1e308*10,42"#;
    for (function, count) in [("COUNT", 1.), ("COUNTA", 4.)] {
        let formula = format!("={function}({args})");
        assert_eq!(
            eval(&mut book, sheet, &formula),
            CellValue::Number(count),
            "{formula}"
        );
    }
}

#[test]
fn counts_do_not_hide_deleted_sheet_bindings() {
    let (mut book, sheet, source) = fixture();
    for (address, formula) in [
        ("A1", "=COUNT('日本語 集計'!A1)"),
        ("B1", "=COUNTA('日本語 集計'!A1:A2)"),
    ] {
        assert!(book
            .set_formula(key(sheet, address), formula)
            .unwrap()
            .is_successful());
    }
    let event = book.delete_sheet(source).unwrap();
    assert_eq!(
        event.recalculation.errors,
        [
            (key(sheet, "A1"), CellError::InvalidReference),
            (key(sheet, "B1"), CellError::InvalidReference),
        ]
    );
}

#[test]
fn range_errors_and_iferror_recover_after_snapshot_reload() {
    let (mut book, sheet, _) = fixture();
    book.set_value(key(sheet, "A1"), CellValue::Number(1.))
        .unwrap();
    for (address, formula) in [
        ("B1", "=6/A1"),
        ("C1", "=SUM(A1:B1)"),
        ("D1", "=COUNT(A1:B1)"),
        ("E1", "=COUNTA(A1:B1)"),
        ("F1", "=IFERROR(C1,-1)"),
        ("G1", "=99"),
    ] {
        let event = book.set_formula(key(sheet, address), formula).unwrap();
        assert!(event.is_successful(), "{formula}");
    }
    let event = book
        .set_value(key(sheet, "A1"), CellValue::Number(0.))
        .unwrap();
    let affected = ["B1", "C1", "D1", "E1", "F1"].map(|address| key(sheet, address));
    assert_eq!(event.recalculation.evaluated, affected);
    assert_eq!(
        event.recalculation.errors,
        [
            (key(sheet, "B1"), CellError::DivByZero),
            (key(sheet, "C1"), CellError::DivByZero),
        ]
    );

    let mut restored = Workbook::load(book.snapshot()).unwrap();
    for (cell, expected) in [
        ("B1", CellValue::Error(CellError::DivByZero)),
        ("C1", CellValue::Error(CellError::DivByZero)),
        ("D1", CellValue::Number(1.)),
        ("E1", CellValue::Number(2.)),
        ("F1", CellValue::Number(-1.)),
    ] {
        assert_eq!(value(&restored, sheet, cell), expected, "{cell}");
    }
    let event = restored
        .set_value(key(sheet, "A1"), CellValue::Number(2.))
        .unwrap();
    assert!(event.is_successful());
    assert_eq!(event.recalculation.evaluated, affected);
    for (key, expected) in affected.into_iter().zip([3., 5., 2., 2., 5.]) {
        assert_eq!(
            restored.get_cell(key).unwrap(),
            &CellValue::Number(expected)
        );
    }
}

#[test]
fn cycle_errors_keep_count_counta_and_iferror_aligned_with_reload() {
    for (function, healed) in [("COUNT", 2.), ("COUNTA", 2.), ("IFERROR", 5.)] {
        let (mut book, sheet, _) = fixture();
        let cycle = key(sheet, "A1");
        let dependent = key(sheet, "B1");
        let input = key(sheet, "C1");
        let formula = if function == "IFERROR" {
            "=IFERROR(A1,C1)".to_owned()
        } else {
            format!("={function}(A1+1,C1)")
        };
        book.set_values(vec![
            (cycle, CellInput::Formula("=A1".into())),
            (dependent, CellInput::Formula(formula)),
            (input, CellInput::Value(CellValue::Number(1.))),
        ])
        .unwrap();
        let circular = CellValue::Error(CellError::CircularReference);
        assert_eq!(book.get_cell(dependent).unwrap(), &circular, "{function}");

        for value in [2., 3.] {
            let event = book.set_value(input, CellValue::Number(value)).unwrap();
            assert!(!event.is_successful(), "{function}");
            assert_eq!(event.recalculation.evaluated, [dependent], "{function}");
            assert!(
                event.recalculation.circular.is_empty(),
                "{function}: cached cycle error is continuation, not a new cycle"
            );
            assert_eq!(
                event.recalculation.errors,
                [(dependent, CellError::CircularReference)],
                "{function}"
            );
            let rebuilt = Workbook::load(book.snapshot()).unwrap();
            assert_eq!(
                book.get_cell(dependent),
                rebuilt.get_cell(dependent),
                "{function}"
            );
            assert_eq!(book.get_cell(dependent).unwrap(), &circular, "{function}");
        }

        let repaired = book.set_value(cycle, CellValue::Number(5.)).unwrap();
        assert!(repaired.is_successful(), "{function}");
        assert!(repaired.recalculation.circular.is_empty(), "{function}");
        assert_eq!(
            book.get_cell(dependent).unwrap(),
            &CellValue::Number(healed),
            "{function}"
        );
        let rebuilt = Workbook::load(book.snapshot()).unwrap();
        assert_eq!(
            book.get_cell(dependent),
            rebuilt.get_cell(dependent),
            "{function}"
        );
    }

    let (mut book, sheet, _) = fixture();
    assert_eq!(
        eval(&mut book, sheet, "=COUNT(1/0,42)"),
        CellValue::Number(1.)
    );
}

#[test]
fn ten_thousand_dependents_report_only_unhandled_errors_then_recover() {
    let (mut book, sheet, _) = fixture();
    let divisor = key(sheet, "A1");
    book.set_value(divisor, CellValue::Number(1.)).unwrap();
    // This independent error must never appear in the divisor's change events.
    book.set_formula(key(sheet, "D1"), "=1/0").unwrap();
    let mut formulas = Vec::new();
    let mut affected = Vec::new();
    let mut errors = Vec::new();
    for row in 1..=5_000 {
        let raw = key(sheet, &format!("B{row}"));
        let handled = key(sheet, &format!("C{row}"));
        formulas.push((raw, CellInput::Formula(format!("={row}/$A$1"))));
        formulas.push((handled, CellInput::Formula(format!("=IFERROR(B{row},-1)"))));
        affected.extend([raw, handled]);
        errors.push((raw, CellError::DivByZero));
    }
    assert!(book.set_values(formulas).unwrap().is_successful());

    let failed = book.set_value(divisor, CellValue::Number(0.)).unwrap();
    assert_eq!(failed.recalculation.evaluated, affected);
    assert_eq!(failed.recalculation.errors, errors);
    for pair in affected.chunks_exact(2) {
        assert_eq!(
            book.get_cell(pair[0]).unwrap(),
            &CellValue::Error(CellError::DivByZero)
        );
        assert_eq!(book.get_cell(pair[1]).unwrap(), &CellValue::Number(-1.));
    }

    let repaired = book.set_value(divisor, CellValue::Number(2.)).unwrap();
    assert!(repaired.is_successful());
    assert_eq!(repaired.recalculation.evaluated, affected);
    for cell in affected {
        let expected = f64::from(cell.address.row()) / 2.;
        assert_eq!(
            book.get_cell(cell).unwrap(),
            &CellValue::Number(expected),
            "{cell:?}"
        );
    }
    assert_eq!(
        value(&book, sheet, "D1"),
        CellValue::Error(CellError::DivByZero)
    );
}
