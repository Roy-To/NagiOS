use nagi_sheets_core::*;
#[path = "candidate_function_edges.rs"]
mod candidate_function_edges;
mod dates;
#[path = "formula_errors.rs"]
mod formula_errors;
#[path = "ifs_round.rs"]
mod ifs_round;
#[path = "text_slices.rs"]
mod text_slices;
fn fixture() -> (Workbook, SheetId, SheetId) {
    let mut w = Workbook::new(ObjectId(100));
    let a = w.create_sheet(ObjectId(101), "Sheet1").unwrap();
    let b = w.create_sheet(ObjectId(102), "日本語 集計").unwrap();
    (w, a, b)
}
fn key(s: SheetId, a: &str) -> CellKey {
    CellKey::new(s, CellAddress::from_a1(a).unwrap())
}
fn value(w: &Workbook, s: SheetId, a: &str) -> CellValue {
    w.get_cell(key(s, a)).unwrap().clone()
}
fn eval(w: &mut Workbook, s: SheetId, formula: &str) -> CellValue {
    w.set_formula(key(s, "Z100"), formula).unwrap();
    value(w, s, "Z100")
}
#[test]
fn escaped_quotes_keep_reference_like_text_out_of_the_dependency_graph() {
    let (mut w, sheet, _) = fixture();
    let input = key(sheet, "C1");
    let output = key(sheet, "B1");
    // Both the quoted cell and the range would introduce a cycle if bound.
    let formula = r#"=CONCAT("表 ""B1"",A1:B2=",C1)"#;
    w.set_value(input, CellValue::Number(7.)).unwrap();
    w.set_formula(output, formula).unwrap();
    assert_eq!(
        value(&w, sheet, "B1"),
        CellValue::Text("表 \"B1\",A1:B2=7".into())
    );

    let mut loaded = Workbook::load(w.snapshot()).unwrap();
    // A doubled quote at the end of the text cannot close the string.
    assert_eq!(
        loaded.set_formula(output, r#"=CONCAT("A1"",B1)"#),
        Err(CellError::InvalidSyntax)
    );
    assert_eq!(
        loaded.cell(output).unwrap().input(),
        &CellInput::Formula(formula.into())
    );
    assert!(loaded.dependencies(output).eq([input]));
    let unrelated = loaded
        .set_value(key(sheet, "A1"), CellValue::Number(9.))
        .unwrap();
    assert!(unrelated.recalculation.evaluated.is_empty());
    let changed = loaded.set_value(input, CellValue::Number(8.)).unwrap();
    assert_eq!(changed.recalculation.evaluated, vec![output]);
    assert_eq!(
        value(&loaded, sheet, "B1"),
        CellValue::Text("表 \"B1\",A1:B2=8".into())
    );
}
#[test]
fn sheets_h01_identity_and_rename() {
    let (mut w, a, b) = fixture();
    w.set_value(key(a, "A1"), CellValue::Number(1.)).unwrap();
    w.set_value(key(b, "A1"), CellValue::Number(2.)).unwrap();
    w.set_formula(key(a, "B1"), "='日本語 集計'!A1+1").unwrap();
    w.rename_sheet(b, "新しい名前").unwrap();
    assert_eq!(b.object_id(), ObjectId(102));
    assert_eq!(w.sheet_by_name("新しい名前"), Some(b));
    assert_eq!(w.sheet_by_name("日本語 集計"), None);
    w.set_value(key(b, "A1"), CellValue::Number(3.)).unwrap();
    assert_eq!(value(&w, a, "B1"), CellValue::Number(4.));
    assert_eq!(value(&w, a, "A1"), CellValue::Number(1.));
    assert_eq!(
        w.create_sheet(ObjectId(101), "x"),
        Err(CellError::DuplicateIdentity)
    );
    assert_eq!(w.rename_sheet(b, "Sheet1"), Err(CellError::DuplicateName));
}
#[test]
fn comparisons_follow_operand_types_and_recover_after_invalid_pairs() {
    use CellValue::{Boolean, Date, Duration, Empty, Error, Number, Text};

    let (mut w, sheet, _) = fixture();
    let outputs = ["C1", "D1", "E1", "F1", "G1", "H1"].map(|a| key(sheet, a));
    let operators = ["=", "<>", "<", "<=", ">", ">="];
    for (cell, op) in outputs.into_iter().zip(operators) {
        w.set_formula(cell, &format!("=A1{op}B1")).unwrap();
    }
    // Columns follow the operator order above. Reuse the same formulas as
    // A1 and B1 switch between text ordering and arithmetic conversion.
    let less = Ok([false, true, true, true, false, false]);
    let equal = Ok([true, false, false, true, false, true]);
    let greater = Ok([false, true, false, false, true, true]);
    let invalid = Err(CellError::ValueError);
    for (left, right, expected) in [
        (Number(10.), Number(2.), greater),
        (Text("10".into()), Text("2".into()), less),
        (Text("が".into()), Text("か\u{3099}".into()), greater),
        (Text("10".into()), Number(10.), invalid),
        (Number(0.), Date(0), invalid),
        (Duration(1), Number(1.), invalid),
        (Boolean(true), Number(1.), equal),
        (Empty, Boolean(false), equal),
        (
            Number(1.),
            Error(CellError::NotAvailable),
            Err(CellError::NotAvailable),
        ),
        (Number(-1.), Empty, less),
    ] {
        let event = w
            .set_values(vec![
                (key(sheet, "A1"), CellInput::Value(left.clone())),
                (key(sheet, "B1"), CellInput::Value(right.clone())),
            ])
            .unwrap();
        assert_eq!(event.recalculation.evaluated, outputs);
        let values = outputs.map(|cell| w.get_cell(cell).unwrap().clone());
        match expected {
            Ok(bits) => {
                assert!(event.is_successful());
                assert_eq!(values, bits.map(Boolean), "{left:?} vs {right:?}");
            }
            Err(error) => {
                assert_eq!(
                    event.recalculation.errors,
                    outputs.map(|cell| (cell, error))
                );
                assert_eq!(
                    values,
                    outputs.map(|_| Error(error)),
                    "{left:?} vs {right:?}"
                );
            }
        }
    }
}

#[test]
fn sheets_h02_typed_sparse_values() {
    let (mut w, a, _) = fixture();
    let values = [
        CellValue::Empty,
        CellValue::Number(0.),
        CellValue::Boolean(false),
        CellValue::Text("".into()),
        CellValue::Text("こんにちは".into()),
        CellValue::Date(0),
        CellValue::DateTime(-1),
        CellValue::Duration(3),
        CellValue::Error(CellError::NotAvailable),
    ];
    for (i, v) in values.iter().enumerate() {
        let k = CellKey::new(a, CellAddress::new(i as u32 + 1, 1).unwrap());
        w.set_value(k, v.clone()).unwrap();
        assert_eq!(w.get_cell(k).unwrap(), v);
    }
    assert_eq!(w.populated_cell_count(), 8);
    assert_eq!(value(&w, a, "XFD1048576"), CellValue::Empty);
    assert_eq!(
        w.set_value(key(a, "A1"), CellValue::Number(f64::NAN)),
        Err(CellError::NumericError)
    );
}
#[test]
fn year_extracts_the_utc_year_from_typed_dates() {
    let (mut w, a, b) = fixture();
    w.set_formula(key(a, "B1"), "=yEaR('日本語 集計'!A1)")
        .unwrap();

    for (source, expected) in [
        (CellValue::Date(-573_066), CellValue::Number(400.)),
        (CellValue::Date(-573_065), CellValue::Number(401.)),
        (CellValue::Date(-25_203), CellValue::Number(1900.)),
        (CellValue::Date(-25_202), CellValue::Number(1901.)),
        (CellValue::Date(-365), CellValue::Number(1969.)),
        (CellValue::Date(0), CellValue::Number(1970.)),
        (CellValue::Date(10_956), CellValue::Number(1999.)),
        (CellValue::Date(10_957), CellValue::Number(2000.)),
        (CellValue::DateTime(-1), CellValue::Number(1969.)),
        (
            CellValue::DateTime(946_684_799_999),
            CellValue::Number(1999.),
        ),
        (
            CellValue::DateTime(946_684_800_000),
            CellValue::Number(2000.),
        ),
        (
            CellValue::Number(10_957.),
            CellValue::Error(CellError::ValueError),
        ),
        (
            CellValue::Error(CellError::NotAvailable),
            CellValue::Error(CellError::NotAvailable),
        ),
    ] {
        w.set_value(key(b, "A1"), source.clone()).unwrap();
        assert_eq!(value(&w, a, "B1"), expected, "{source:?}");
    }

    for invalid in ["=YEAR()", "=YEAR(A1:B2)", "=YEAR(A1,A2)"] {
        assert_eq!(
            eval(&mut w, a, invalid),
            CellValue::Error(CellError::ValueError)
        );
    }
}

#[test]
fn sheets_h03_parser_and_arithmetic() {
    let (mut w, a, _) = fixture();
    w.set_value(key(a, "A1"), CellValue::Number(7.)).unwrap();
    for (f, n) in [
        ("=1+2*3", 7.),
        ("=(1+2)*3", 9.),
        ("=10-3-2", 5.),
        ("=-A1 + +$A$1/2", -3.5),
        ("=1e2/4", 25.),
    ] {
        assert_eq!(eval(&mut w, a, f), CellValue::Number(n));
    }
    let parsed = parse_formula("=$A1+A$2+$B$3").unwrap();
    let refs: Vec<_> = parsed
        .nodes()
        .iter()
        .filter_map(|n| match n {
            Expr::Reference(r) => Some((r.absolute_column, r.absolute_row)),
            _ => None,
        })
        .collect();
    assert_eq!(refs, vec![(true, false), (false, true), (true, true)]);
    assert_eq!(eval(&mut w, a, "=A1>=7"), CellValue::Boolean(true));
    assert_eq!(eval(&mut w, a, "=A1<>7"), CellValue::Boolean(false));
    assert_eq!(eval(&mut w, a, "=\"a\"<\"b\""), CellValue::Boolean(true));
}
#[test]
fn a1_ranges_bind_numeric_neighbors_across_column_rollovers() {
    let (mut w, sheet, _) = fixture();
    let total = key(sheet, "A1");
    for (row, column, range) in [
        (2, 26, "$z2:Aa$2"),
        (3, 52, "AZ3:BA3"),
        (4, 702, "zz4:$AAA$4"),
        (MAX_ROWS, MAX_COLUMNS - 1, "XFC1048576:xFd1048576"),
    ] {
        // Build the expected keys without parsing the same A1 spelling as the formula.
        let [left, right] = [column, column + 1]
            .map(|col| CellKey::new(sheet, CellAddress::new(row, col).unwrap()));
        w.set_value(left, CellValue::Number(3.)).unwrap();
        w.set_formula(total, &format!("=SUM({range})")).unwrap();
        assert!(w.dependencies(total).eq([left, right]), "{range}");
        assert_eq!(w.get_cell(total), Ok(&CellValue::Number(3.)), "{range}");
        let edit = w.set_value(right, CellValue::Number(4.)).unwrap();
        assert_eq!(edit.recalculation.evaluated, [total], "{range}");
        assert_eq!(w.get_cell(total), Ok(&CellValue::Number(7.)), "{range}");
    }

    for invalid in ["XFE1", "XFD1048577", "ZZZZZZZZ1", "A4294967296"] {
        assert_eq!(
            CellAddress::from_a1(invalid),
            Err(CellError::InvalidReference),
            "{invalid}"
        );
        assert_eq!(
            w.set_formula(total, &format!("={invalid}")),
            Err(CellError::InvalidReference),
            "{invalid}"
        );
    }
    let last = CellKey::new(sheet, CellAddress::new(MAX_ROWS, MAX_COLUMNS).unwrap());
    let edit = w.set_value(last, CellValue::Number(5.)).unwrap();
    assert_eq!(edit.recalculation.evaluated, [total]);
    assert_eq!(w.get_cell(total), Ok(&CellValue::Number(8.)));
}

#[test]
fn sheets_h04_functions_ranges_and_lazy_branches() {
    let (mut w, a, _) = fixture();
    for (i, v) in [
        CellValue::Number(2.),
        CellValue::Number(4.),
        CellValue::Boolean(false),
        CellValue::Text("".into()),
    ]
    .into_iter()
    .enumerate()
    {
        w.set_value(
            CellKey::new(a, CellAddress::new(i as u32 + 1, 1).unwrap()),
            v,
        )
        .unwrap();
    }
    for (f, v) in [
        ("=SUM(A1:A5)", CellValue::Number(6.)),
        ("=AVERAGE(A1:A5)", CellValue::Number(3.)),
        ("=MIN(A1:A5)", CellValue::Number(2.)),
        ("=MAX(A1:A5)", CellValue::Number(4.)),
        ("=COUNT(A1:A5)", CellValue::Number(2.)),
        ("=COUNTA(A1:A5)", CellValue::Number(4.)),
        ("=IF(FALSE,1/0,42)", CellValue::Number(42.)),
        ("=IF(TRUE,42,1/0)", CellValue::Number(42.)),
        ("=AND(FALSE,1/0)", CellValue::Boolean(false)),
        ("=OR(TRUE,1/0)", CellValue::Boolean(true)),
        ("=NOT(0)", CellValue::Boolean(true)),
        ("=ROUND(-1.25,1)", CellValue::Number(-1.3)),
        ("=ROUND(125,-1)", CellValue::Number(130.)),
        ("=IFERROR(1/0,8)", CellValue::Number(8.)),
        ("=SUM(A5:A6)", CellValue::Number(0.)),
        ("=AVERAGE(A5:A6)", CellValue::Error(CellError::DivByZero)),
    ] {
        assert_eq!(eval(&mut w, a, f), v, "{f}");
    }
}
#[test]
fn range_reads_preserve_sparse_row_order_and_errors() {
    use CellValue::*;
    let (mut book, source, summary) = fixture();
    let start = CellAddress::from_a1("B2").unwrap();
    let end = CellAddress::from_a1("D3").unwrap();
    for (address, input) in [
        ("B2", Text("先".into())),
        ("C2", Number(2.)),
        ("D2", Boolean(false)),
        ("B3", Text(String::new())),
        ("D3", Text("終".into())),
    ] {
        book.set_value(key(source, address), input).unwrap();
    }
    let values = book.get_range(source, start, end).unwrap();
    assert_eq!(
        values,
        [
            Text("先".into()),
            Number(2.),
            Boolean(false),
            Text(String::new()),
            Empty,
            Text("終".into())
        ]
    );
    assert_eq!(book.populated_cell_count(), 5);
    let joined = key(summary, "A1");
    let counted = key(summary, "A2");
    book.set_formula(joined, "=CONCAT(Sheet1!B2:D3)").unwrap();
    book.set_formula(counted, "=COUNTA(Sheet1!B2:D3)").unwrap();
    assert_eq!(book.get_cell(joined).unwrap(), &Text("先2FALSE終".into()));
    assert_eq!(book.get_cell(counted).unwrap(), &Number(5.));

    let error = CellError::NotAvailable;
    let event = book.set_value(key(source, "C3"), Error(error)).unwrap();
    assert_eq!(event.recalculation.errors, [(joined, error)]);
    assert_eq!(book.get_range(source, start, end).unwrap()[4], Error(error));
    assert_eq!(book.get_cell(counted).unwrap(), &Number(6.));
    assert_eq!(values[4], Empty);
    book.delete_sheet(source).unwrap();
    assert_eq!(
        book.get_range(source, start, end),
        Err(CellError::InvalidReference)
    );
    assert_eq!(
        book.get_cell(joined).unwrap(),
        &Error(CellError::InvalidReference)
    );
}

#[test]
fn range_reads_keep_single_cell_ranges_distinct_from_scalars() {
    let (mut book, sheet, _) = fixture();
    let last = key(sheet, "XFD1048576");
    book.set_value(last, CellValue::Number(7.)).unwrap();
    assert_eq!(
        book.get_range(sheet, last.address, last.address).unwrap(),
        [CellValue::Number(7.)]
    );
    assert_eq!(eval(&mut book, sheet, "=XFD1048576"), CellValue::Number(7.));
    assert_eq!(
        eval(&mut book, sheet, "=XFD1048576:XFD1048576"),
        CellValue::Error(CellError::ValueError)
    );
    assert_eq!(
        eval(&mut book, sheet, "=SUM(XFD1048576:XFD1048576)"),
        CellValue::Number(7.)
    );
}

#[test]
fn sheets_h05_transitive_dependents_only() {
    let (mut w, a, b) = fixture();
    w.set_formula(key(a, "B1"), "=A1+1").unwrap();
    w.set_formula(key(a, "C1"), "=B1*2").unwrap();
    w.set_formula(key(b, "A1"), "=Sheet1!C1+3").unwrap();
    w.set_formula(key(a, "D1"), "=99").unwrap();
    let e = w.set_value(key(a, "A1"), CellValue::Number(4.)).unwrap();
    assert_eq!(
        e.recalculation.evaluated,
        vec![key(a, "B1"), key(a, "C1"), key(b, "A1")]
    );
    assert_eq!(value(&w, b, "A1"), CellValue::Number(13.));
    assert_eq!(
        w.set_value(key(a, "Z1"), CellValue::Number(8.))
            .unwrap()
            .recalculation
            .evaluated
            .len(),
        0
    );
}
#[test]
fn overlapping_arguments_count_each_occurrence_but_recalculate_each_formula_once() {
    let (mut w, sheet, _) = fixture();
    let inputs = ["A1", "A2", "A3"].map(|s| key(sheet, s));
    let [sum, count, mean] = ["B1", "C1", "D1"].map(|s| key(sheet, s));
    for (cell, n) in inputs.into_iter().zip([1., 2., 3.]) {
        w.set_value(cell, CellValue::Number(n)).unwrap();
    }
    // A2 contributes through both ranges and an absolute reference.
    w.set_formula(sum, "=SUM(A1:A2,A2:A3,$A$2)").unwrap();
    w.set_formula(count, "=COUNT(A1:A2,A2:A3,$A$2)").unwrap();
    w.set_formula(mean, "=B1/C1").unwrap();

    let check = |w: &Workbook, total, n| {
        assert!(w.dependencies(sum).eq(inputs));
        assert!(w.dependencies(count).eq(inputs));
        assert!(w.dependencies(mean).eq([sum, count]));
        assert_eq!(w.dependency_edge_count(), 8);
        assert_eq!(w.get_cell(sum), Ok(&CellValue::Number(total)));
        assert_eq!(w.get_cell(count), Ok(&CellValue::Number(n)));
        assert_eq!(w.get_cell(mean), Ok(&CellValue::Number(total / n)));
    };
    check(&w, 10., 5.);
    let edit = w.set_value(inputs[1], CellValue::Number(5.)).unwrap();
    assert_eq!(edit.recalculation.evaluated, [sum, count, mean]);
    check(&w, 19., 5.);

    let mut loaded = Workbook::load(w.snapshot()).unwrap();
    check(&loaded, 19., 5.);
    // The empty cell still contributes one dependency to each aggregate.
    let clear = loaded.set_value(inputs[1], CellValue::Empty).unwrap();
    assert_eq!(clear.recalculation.evaluated, [sum, count, mean]);
    check(&loaded, 4., 2.);
    let refill = loaded.set_value(inputs[1], CellValue::Number(2.)).unwrap();
    assert_eq!(refill.recalculation.evaluated, [sum, count, mean]);
    check(&loaded, 10., 5.);
}

#[test]
fn sheets_h06_cycles_and_recovery() {
    let (mut w, a, b) = fixture();
    let e = w.set_formula(key(a, "A1"), "=A1").unwrap();
    assert_eq!(e.recalculation.circular, vec![key(a, "A1")]);
    w.set_formula(key(a, "B1"), "=A1+1").unwrap();
    w.set_formula(key(a, "A1"), "=B1").unwrap();
    assert_eq!(
        value(&w, a, "B1"),
        CellValue::Error(CellError::CircularReference)
    );
    w.set_value(key(a, "A1"), CellValue::Number(5.)).unwrap();
    assert_eq!(value(&w, a, "B1"), CellValue::Number(6.));
    w.set_formula(key(a, "A1"), "='日本語 集計'!A1").unwrap();
    let e = w.set_formula(key(b, "A1"), "=Sheet1!A1").unwrap();
    assert_eq!(e.recalculation.circular.len(), 3);
    assert_eq!(
        value(&w, b, "A1"),
        CellValue::Error(CellError::CircularReference)
    );
}
#[test]
fn deleting_a_cyclic_sheet_does_not_rebind_to_its_same_named_replacement() {
    let (mut w, a, b) = fixture();
    let cycle = key(a, "A1");
    let deleted = key(b, "A1");
    let downstream = key(a, "B1");
    let independent = key(a, "C1");

    let event = w
        .set_values(vec![
            (cycle, CellInput::Formula("='日本語 集計'!A1".into())),
            (deleted, CellInput::Formula("=Sheet1!A1".into())),
            (downstream, CellInput::Formula("=A1+1".into())),
            (independent, CellInput::Formula("=40+2".into())),
        ])
        .unwrap();
    assert_eq!(
        event.recalculation.circular,
        vec![cycle, downstream, deleted]
    );

    let invalid_reference = CellValue::Error(CellError::InvalidReference);
    let event = w.delete_sheet(b).unwrap();
    assert!(event.recalculation.circular.is_empty());
    assert_eq!(event.recalculation.evaluated, vec![cycle, downstream]);
    assert_eq!(w.get_cell(cycle).unwrap(), &invalid_reference);
    assert_eq!(w.get_cell(downstream).unwrap(), &invalid_reference);

    let replacement = w.create_sheet(ObjectId(103), "日本語 集計").unwrap();
    assert_ne!(replacement, b);
    let replacement_key = key(replacement, "A1");
    let event = w.set_value(replacement_key, CellValue::Number(9.)).unwrap();
    assert!(event.recalculation.evaluated.is_empty());

    let loaded = Workbook::load(w.snapshot()).unwrap();
    for book in [&w, &loaded] {
        assert_eq!(book.sheet_by_name("日本語 集計"), Some(replacement));
        assert_eq!(book.get_cell(deleted), Err(CellError::InvalidReference));
        assert_eq!(book.dependencies(cycle).collect::<Vec<_>>(), vec![deleted]);
        assert_eq!(book.get_cell(cycle).unwrap(), &invalid_reference);
        assert_eq!(book.get_cell(downstream).unwrap(), &invalid_reference);
        assert_eq!(book.get_cell(independent).unwrap(), &CellValue::Number(42.));
        assert_eq!(
            book.get_cell(replacement_key).unwrap(),
            &CellValue::Number(9.)
        );
    }
}
#[test]
fn deleting_a_sheet_leaves_downstream_cells_blocked_by_a_surviving_cycle() {
    let (mut w, a, b) = fixture();
    let broken_cycle = key(a, "A1");
    let removed = key(b, "A1");
    let surviving_cycle = key(a, "B1");
    let downstream = key(a, "C1");

    w.set_values(vec![
        (broken_cycle, CellInput::Formula("='日本語 集計'!A1".into())),
        (removed, CellInput::Formula("=Sheet1!A1".into())),
        (surviving_cycle, CellInput::Formula("=B1".into())),
        (downstream, CellInput::Formula("=IF(TRUE,A1,B1)".into())),
    ])
    .unwrap();

    let event = w.delete_sheet(b).unwrap();
    assert_eq!(
        event.recalculation.evaluated,
        vec![broken_cycle, downstream]
    );
    assert!(event.recalculation.circular.is_empty());
    assert_eq!(
        event.recalculation.errors,
        vec![
            (broken_cycle, CellError::InvalidReference),
            (downstream, CellError::CircularReference),
        ]
    );
    let circular = CellValue::Error(CellError::CircularReference);
    assert_eq!(w.get_cell(surviving_cycle).unwrap(), &circular);
    assert_eq!(w.get_cell(downstream).unwrap(), &circular);

    let invalid_reference = CellValue::Error(CellError::InvalidReference);
    assert_eq!(w.get_cell(broken_cycle).unwrap(), &invalid_reference);
    let event = w.set_value(surviving_cycle, CellValue::Number(2.)).unwrap();
    assert_eq!(event.recalculation.evaluated, vec![downstream]);
    assert!(event.recalculation.circular.is_empty());
    assert_eq!(w.get_cell(downstream).unwrap(), &invalid_reference);
}
#[test]
fn sheets_h06_partial_recalc_keeps_unrelated_cycles_until_each_is_broken() {
    let (mut w, a, _) = fixture();
    let left = key(a, "A1");
    let right = key(a, "B1");
    let downstream = key(a, "C1");
    let self_ref = key(a, "D1");
    let initial = w
        .set_values(vec![
            (left, CellInput::Formula("=B1+1".into())),
            (right, CellInput::Formula("=A1".into())),
            (downstream, CellInput::Formula("=A1+B1".into())),
            (self_ref, CellInput::Formula("=D1".into())),
            (key(a, "F1"), CellInput::Formula("=E1*2".into())),
        ])
        .unwrap();
    let blocked = [left, right, downstream, self_ref];
    assert_eq!(initial.recalculation.circular, blocked);
    let error = CellValue::Error(CellError::CircularReference);

    // Success describes this edit, not the health of the entire workbook.
    let unrelated = w.set_value(key(a, "E1"), CellValue::Number(7.)).unwrap();
    assert!(unrelated.is_successful());
    assert_eq!(unrelated.recalculation.evaluated, [key(a, "F1")]);
    assert!(unrelated.recalculation.circular.is_empty());
    assert_eq!(value(&w, a, "F1"), CellValue::Number(14.));
    for cell in blocked {
        assert_eq!(w.get_cell(cell).unwrap(), &error, "{cell:?}");
    }

    let repaired = w.set_value(right, CellValue::Number(4.)).unwrap();
    assert!(repaired.is_successful());
    assert_eq!(repaired.recalculation.evaluated, [left, downstream]);
    assert!(repaired.recalculation.circular.is_empty());
    assert_eq!(value(&w, a, "A1"), CellValue::Number(5.));
    assert_eq!(value(&w, a, "C1"), CellValue::Number(9.));
    assert_eq!(w.get_cell(self_ref).unwrap(), &error);
    let repaired = w.set_formula(self_ref, "=C1+1").unwrap();
    assert!(repaired.is_successful());
    assert_eq!(repaired.recalculation.evaluated, [self_ref]);
    assert_eq!(value(&w, a, "D1"), CellValue::Number(10.));
}

#[test]
fn sheets_h06_partial_recalc_propagates_cached_cross_sheet_cycle_errors() {
    let (mut w, a, b) = fixture();
    let left = key(a, "A1");
    let right = key(b, "A1");
    let downstream = key(a, "C1");
    let blocked = [left, downstream, right];
    let initial = w
        .set_values(vec![
            (left, CellInput::Formula("='日本語 集計'!A1+B1".into())),
            (right, CellInput::Formula("=Sheet1!A1".into())),
            (downstream, CellInput::Formula("=A1+D1".into())),
        ])
        .unwrap();
    assert_eq!(initial.recalculation.circular, blocked);
    let error = CellError::CircularReference;

    // Only the dependent is visited. Its input still holds a circular error
    // even though this pass does not traverse either member of the cycle.
    let tail = w.set_value(key(a, "D1"), CellValue::Number(2.)).unwrap();
    assert!(!tail.is_successful());
    assert_eq!(tail.recalculation.evaluated, [downstream]);
    assert!(tail.recalculation.circular.is_empty());
    assert_eq!(tail.recalculation.errors, [(downstream, error)]);
    let rebuilt = Workbook::load(w.snapshot()).unwrap();
    for cell in blocked {
        assert_eq!(
            w.get_cell(cell).unwrap(),
            &CellValue::Error(error),
            "{cell:?}"
        );
        assert_eq!(w.get_cell(cell), rebuilt.get_cell(cell), "{cell:?}");
    }

    // Changing a direct input to the cycle revisits the whole blocked chain.
    let input = w.set_value(key(a, "B1"), CellValue::Number(3.)).unwrap();
    assert!(!input.is_successful());
    assert_eq!(input.recalculation.evaluated, blocked);
    assert_eq!(input.recalculation.circular, blocked);
    assert_eq!(
        input.recalculation.errors,
        blocked.map(|cell| (cell, error))
    );
    for cell in blocked {
        assert_eq!(
            w.get_cell(cell).unwrap(),
            &CellValue::Error(error),
            "{cell:?}"
        );
    }
    let repaired = w.set_value(right, CellValue::Number(10.)).unwrap();
    assert!(repaired.is_successful());
    assert_eq!(repaired.recalculation.evaluated, [left, downstream]);
    assert!(repaired.recalculation.circular.is_empty());
    assert_eq!(value(&w, a, "A1"), CellValue::Number(13.));
    assert_eq!(value(&w, a, "C1"), CellValue::Number(15.));
}

#[test]
fn sheets_h06_partial_recalc_preserves_a_cycle_inside_iferror() {
    let (mut w, a, _) = fixture();
    let member = key(a, "A1");
    let fallback = key(a, "B1");
    let other = key(a, "C1");
    w.set_formula(other, "=10").unwrap();
    let initial = w.set_formula(member, "=IFERROR(A1,B1)").unwrap();
    assert_eq!(initial.recalculation.circular, [member]);

    // The fallback is a syntactic dependency. Editing it never breaks the
    // self-reference, so IFERROR itself stays blocked before evaluation.
    for input in [CellValue::Number(42.), CellValue::Empty] {
        let event = w.set_value(fallback, input).unwrap();
        assert!(!event.is_successful());
        assert_eq!(event.recalculation.evaluated, [member]);
        assert_eq!(event.recalculation.circular, [member]);
        assert_eq!(
            event.recalculation.errors,
            [(member, CellError::CircularReference)]
        );
        assert_eq!(
            value(&w, a, "A1"),
            CellValue::Error(CellError::CircularReference)
        );
        assert_eq!(value(&w, a, "C1"), CellValue::Number(10.));
    }
}

#[test]
fn sheets_h07_errors_and_atomicity() {
    let (mut w, a, b) = fixture();
    assert_eq!(
        eval(&mut w, a, "=1/0"),
        CellValue::Error(CellError::DivByZero)
    );
    assert_eq!(
        eval(&mut w, a, "=1e308*10"),
        CellValue::Error(CellError::NumericError)
    );
    assert_eq!(
        eval(&mut w, a, "=\"日本語\"+1"),
        CellValue::Error(CellError::ValueError)
    );
    for (f, e) in [
        ("=SUM(", CellError::InvalidSyntax),
        ("=UNKNOWN(1)", CellError::NameError),
        ("=A0", CellError::InvalidReference),
        ("=Missing!A1", CellError::InvalidReference),
    ] {
        assert_eq!(w.set_formula(key(a, "A1"), f), Err(e));
        assert!(w.cell(key(a, "A1")).is_none());
    }
    let e = w.set_values(vec![
        (key(a, "A1"), CellInput::Value(CellValue::Number(3.))),
        (key(a, "B1"), CellInput::Formula("=A0".into())),
    ]);
    assert_eq!(e, Err(CellError::InvalidReference));
    assert_eq!(value(&w, a, "A1"), CellValue::Empty);
    w.set_formula(key(a, "A1"), "='日本語 集計'!A1").unwrap();
    let e = w.delete_sheet(b).unwrap();
    assert_eq!(e.recalculation.evaluated, vec![key(a, "A1")]);
    assert_eq!(
        value(&w, a, "A1"),
        CellValue::Error(CellError::InvalidReference)
    );
    assert_eq!(CellError::DivByZero.code(), "DIV_BY_ZERO");
}

#[test]
fn concat_byte_limit_distinguishes_rejected_input_from_recalculation_errors() {
    let (mut w, sheet, _) = fixture();
    let [a, b, result] = ["A1", "B1", "C1"].map(|addr| key(sheet, addr));
    let full = "😀".repeat(MAX_TEXT_BYTES / '😀'.len_utf8());
    assert_eq!(full.len(), MAX_TEXT_BYTES);
    let original = CellValue::Text(full.clone());
    w.set_value(a, original.clone()).unwrap();
    w.set_formula(result, "=CONCAT(A1:B1)").unwrap();
    assert_eq!(w.get_cell(result), Ok(&original));

    // An oversized literal must not replace the source or disturb its dependents.
    assert_eq!(
        w.set_value(a, CellValue::Text(format!("{full}x"))),
        Err(CellError::LimitExceeded)
    );
    assert_eq!(w.get_cell(a), Ok(&original));
    assert_eq!(w.get_cell(result), Ok(&original));
    assert!(w.dependencies(result).eq([a, b]));

    // Both inputs are legal separately. Their combined byte count is one over.
    let suffix = CellValue::Text("x".into());
    let overflow = w.set_value(b, suffix.clone()).unwrap();
    assert_eq!(w.get_cell(b), Ok(&suffix));
    assert_eq!(overflow.recalculation.evaluated, [result]);
    assert_eq!(
        overflow.recalculation.errors,
        [(result, CellError::LimitExceeded)]
    );
    assert_eq!(
        w.get_cell(result),
        Ok(&CellValue::Error(CellError::LimitExceeded))
    );

    // Return to exactly the limit with two nonempty range members.
    let mut prefix = full;
    prefix.pop();
    prefix.push_str("abc");
    let recovered = w.set_value(a, CellValue::Text(prefix.clone())).unwrap();
    assert_eq!(recovered.recalculation.evaluated, [result]);
    assert!(recovered.recalculation.errors.is_empty());
    prefix.push('x');
    assert_eq!(prefix.len(), MAX_TEXT_BYTES);
    assert_eq!(w.get_cell(result), Ok(&CellValue::Text(prefix)));
}

#[test]
fn sheets_h08_replacement_removes_edges() {
    let (mut w, a, _) = fixture();
    w.set_formula(key(a, "B1"), "=A1+1").unwrap();
    w.set_formula(key(a, "B1"), "=C1+2").unwrap();
    assert_eq!(
        w.dependencies(key(a, "B1")).collect::<Vec<_>>(),
        vec![key(a, "C1")]
    );
    assert_eq!(
        w.set_value(key(a, "A1"), CellValue::Number(5.))
            .unwrap()
            .recalculation
            .evaluated
            .len(),
        0
    );
    assert_eq!(
        w.set_value(key(a, "C1"), CellValue::Number(8.))
            .unwrap()
            .recalculation
            .evaluated
            .len(),
        1
    );
    w.set_value(key(a, "B1"), CellValue::Empty).unwrap();
    assert_eq!(w.dependency_edge_count(), 0);
    assert_eq!(
        w.set_value(key(a, "C1"), CellValue::Empty)
            .unwrap()
            .recalculation
            .evaluated
            .len(),
        0
    );
}
#[test]
fn batch_retargets_cross_sheet_range_before_recalculating_dependents() {
    let (mut w, calculation, source) = fixture();
    let total = key(calculation, "A1");
    let downstream = key(calculation, "B1");
    let retired_input = key(source, "A1");
    let active_input = key(source, "C2");

    w.set_value(retired_input, CellValue::Number(2.)).unwrap();
    w.set_formula(total, "=SUM('日本語 集計'!A1:A2)").unwrap();
    w.set_formula(downstream, "=A1*2").unwrap();
    assert_eq!(w.get_cell(downstream), Ok(&CellValue::Number(4.)));

    let edit = w
        .set_values(vec![
            (
                total,
                CellInput::Formula("=SUM('日本語 集計'!C1:C2)".into()),
            ),
            (active_input, CellInput::Value(CellValue::Number(5.))),
        ])
        .unwrap();
    assert_eq!(edit.recalculation.evaluated, vec![total, downstream]);
    assert_eq!(w.get_cell(downstream), Ok(&CellValue::Number(10.)));

    let retired_edit = w.set_value(retired_input, CellValue::Number(9.)).unwrap();
    assert!(retired_edit.recalculation.evaluated.is_empty());
    assert_eq!(w.get_cell(downstream), Ok(&CellValue::Number(10.)));

    let active_edit = w.set_value(active_input, CellValue::Empty).unwrap();
    assert_eq!(active_edit.recalculation.evaluated, vec![total, downstream]);
    assert_eq!(w.get_cell(downstream), Ok(&CellValue::Number(0.)));
}

#[test]
fn sheets_h09_unicode_and_canonical_names() {
    let (mut w, a, b) = fixture();
    w.set_value(key(b, "A1"), CellValue::Text("日本語😀".into()))
        .unwrap();
    assert_eq!(
        eval(&mut w, a, "=LEFT('日本語 集計'!A1,3)"),
        CellValue::Text("日本語".into())
    );
    for (f, v) in [
        ("=LEN(\"日本語😀\")", CellValue::Number(4.)),
        ("=RIGHT(\"日本語😀\",2)", CellValue::Text("語😀".into())),
        ("=MID(\"日本語😀\",2,2)", CellValue::Text("本語".into())),
        (
            "=TRIM(\"  日本語   abc  \")",
            CellValue::Text("日本語 abc".into()),
        ),
        (
            "=CONCAT(\"日\",\"本\",1,TRUE)",
            CellValue::Text("日本1TRUE".into()),
        ),
    ] {
        assert_eq!(eval(&mut w, a, f), v);
    }
    // IFS, ROUNDUP and ROUNDDOWN have their own name checks in ifs_round.
    for (call, expected) in [
        ("sum(1,2)", FunctionId::Sum),
        ("average(1,2)", FunctionId::Average),
        ("min(1,2)", FunctionId::Min),
        ("max(1,2)", FunctionId::Max),
        ("count(A1:A2)", FunctionId::Count),
        ("countA(A1:A2)", FunctionId::CountA),
        ("if(TRUE,1,2)", FunctionId::If),
        ("and(TRUE,FALSE)", FunctionId::And),
        ("or(TRUE,FALSE)", FunctionId::Or),
        ("not(FALSE)", FunctionId::Not),
        ("round(1.5,0)", FunctionId::Round),
        ("ifError(1/0,2)", FunctionId::IfError),
        ("left(A1,2)", FunctionId::Left),
        ("right(A1,2)", FunctionId::Right),
        ("mid(A1,2,1)", FunctionId::Mid),
        ("len(A1)", FunctionId::Len),
        ("trim(A1)", FunctionId::Trim),
        ("concat(A1,A2)", FunctionId::Concat),
    ] {
        let name = call.split_once('(').unwrap().0;
        assert_eq!(expected.canonical_name(), name.to_ascii_uppercase());
        assert_eq!(FunctionId::resolve(expected.canonical_name()), Ok(expected));
        let parsed = parse_formula(&format!("={call}")).unwrap();
        assert!(
            matches!(
                parsed.nodes().last(),
                Some(Expr::Call(id, _)) if *id == expected
            ),
            "{call}"
        );
        assert_eq!(parsed.root(), parsed.nodes().len() - 1, "{call}");
    }
    assert_eq!(parse_formula("=合計(1,2)"), Err(CellError::NameError));
}
#[test]
fn quoted_names_require_a_sheet_reference_and_rejection_is_atomic() {
    let (mut book, sheet, _) = fixture();
    let output = key(sheet, "B1");
    book.set_formula(output, "=C1+1").unwrap();
    for formula in [
        "='A1'",
        "='A1':B2",
        "='TRUE'",
        "='SUM'(1,2)",
        "=IF(TRUE,1,'A1')",
    ] {
        assert_eq!(
            book.set_formula(output, formula),
            Err(CellError::InvalidSyntax),
            "{formula}"
        );
        assert_eq!(book.get_cell(output).unwrap(), &CellValue::Number(1.));
    }
    let changed = book
        .set_value(key(sheet, "C1"), CellValue::Number(7.))
        .unwrap();
    assert_eq!(changed.recalculation.evaluated, [output]);
    assert_eq!(book.get_cell(output).unwrap(), &CellValue::Number(8.));
    assert_eq!(
        eval(&mut book, sheet, r#"="A1""#),
        CellValue::Text("A1".into())
    );
}

#[test]
fn snapshot_restores_legacy_quoted_names_without_accepting_new_ones() {
    let (mut book, sheet, _) = fixture();
    book.set_value(key(sheet, "A1"), CellValue::Number(7.))
        .unwrap();
    book.set_formula(key(sheet, "B1"), "=A1").unwrap();
    book.set_formula(key(sheet, "C1"), "=SUM(1,2)").unwrap();

    let mut snapshot = book.snapshot();
    for (address, input) in &mut snapshot.sheets[0].cells {
        if let SnapshotInput::Formula(formula) = input {
            formula.source = if *address == key(sheet, "B1").address {
                "='A1'".into()
            } else {
                "='SUM'(1,2)".into()
            };
        }
    }
    let mut restored = Workbook::load(snapshot).unwrap();
    for (address, formula, expected) in [("B1", "='A1'", 7.), ("C1", "='SUM'(1,2)", 3.)] {
        assert_eq!(
            value(&restored, sheet, address),
            CellValue::Number(expected)
        );
        assert_eq!(
            restored.set_formula(key(sheet, address), formula),
            Err(CellError::InvalidSyntax)
        );
        assert_eq!(
            value(&restored, sheet, address),
            CellValue::Number(expected)
        );
    }
    let mut restored = Workbook::load(restored.snapshot()).unwrap();
    restored
        .set_value(key(sheet, "A1"), CellValue::Number(9.))
        .unwrap();
    assert_eq!(value(&restored, sheet, "B1"), CellValue::Number(9.));
}

#[test]
fn quoted_sheet_range_preserves_escapes_and_absolute_markers() {
    let (mut book, sheet, source) = fixture();
    let name = "O'Brien 集計";
    book.rename_sheet(source, name).unwrap();
    let formula = "=SUM('O''Brien 集計'!$A1:B$2)";
    let parsed = parse_formula(formula).unwrap();
    let Expr::Range(first, last) = &parsed.nodes()[0] else {
        panic!("expected a range");
    };
    assert_eq!(first.sheet.as_deref(), Some(name));
    assert_eq!(last.sheet, first.sheet);
    assert!(first.absolute_column && !first.absolute_row);
    assert!(!last.absolute_column && last.absolute_row);

    let total = key(sheet, "A1");
    book.set_formula(total, formula).unwrap();
    let cells = ["A1", "B1", "A2", "B2"].map(|address| key(source, address));
    assert_eq!(book.dependencies(total).collect::<Vec<_>>(), cells);
    book.rename_sheet(source, "TRUE").unwrap();
    let mut restored = Workbook::load(book.snapshot()).unwrap();
    let event = restored.set_value(cells[3], CellValue::Number(9.)).unwrap();
    assert_eq!(event.recalculation.evaluated, [total]);
    assert_eq!(restored.get_cell(total).unwrap(), &CellValue::Number(9.));
    assert_eq!(
        eval(&mut restored, sheet, "='TRUE'!B2"),
        CellValue::Number(9.)
    );
}

#[test]
fn sheets_h10_sparse_100k_and_long_chain() {
    let (mut w, a, _) = fixture();
    let input = (1..=100_000)
        .map(|r| {
            (
                CellKey::new(a, CellAddress::new(r, 1).unwrap()),
                CellInput::Value(CellValue::Number(r as f64)),
            )
        })
        .collect();
    w.set_values(input).unwrap();
    assert_eq!(w.populated_cell_count(), 100_000);
    assert_eq!(value(&w, a, "XFD1048576"), CellValue::Empty);
    assert_eq!(
        w.set_value(key(a, "B1"), CellValue::Number(1.)),
        Err(CellError::LimitExceeded)
    );
    let (mut w, a, _) = fixture();
    let n = 10_000;
    let input = (2..=n)
        .map(|r| {
            (
                CellKey::new(a, CellAddress::new(r, 1).unwrap()),
                CellInput::Formula(format!("=A{}+1", r - 1)),
            )
        })
        .collect();
    let e = w.set_values(input).unwrap();
    assert_eq!(e.recalculation.evaluated.len(), n as usize - 1);
    let e = w.set_value(key(a, "A1"), CellValue::Number(1.)).unwrap();
    assert_eq!(e.recalculation.evaluated.len(), n as usize - 1);
    assert_eq!(value(&w, a, "A10000"), CellValue::Number(10_000.));
    let e = w.set_formula(key(a, "A1"), "=A10000").unwrap();
    assert_eq!(e.recalculation.circular.len(), n as usize);
    w.set_value(key(a, "A1"), CellValue::Number(1.)).unwrap();
    assert_eq!(value(&w, a, "A10000"), CellValue::Number(10_000.));
}

#[test]
fn a_large_workbook_recalculates_only_the_changed_rows_and_shared_total() {
    let (mut w, inputs, summary) = fixture();
    let rows = 4_096;
    let mut cells = Vec::new();
    for row in 1..=rows {
        let column_a = CellAddress::new(row, 1).unwrap();
        let column_b = CellAddress::new(row, 2).unwrap();
        cells.extend([
            (
                CellKey::new(inputs, column_a),
                CellInput::Value(CellValue::Number(f64::from(row))),
            ),
            (
                CellKey::new(summary, column_a),
                CellInput::Formula(format!("=Sheet1!A{row}*2")),
            ),
            (
                CellKey::new(summary, column_b),
                CellInput::Formula(format!("=A{row}+1")),
            ),
        ]);
    }
    let total = key(summary, "C1");
    cells.push((total, CellInput::Formula(format!("=SUM(B1:B{rows})"))));
    w.set_values(cells).unwrap();
    assert_eq!(w.populated_cell_count(), 12_289);
    let CellValue::Number(before) = value(&w, summary, "C1") else {
        panic!("expected a numerical total");
    };

    let event = w
        .set_values(vec![
            (key(inputs, "A2"), CellInput::Value(CellValue::Number(12.))),
            (
                key(inputs, "A4096"),
                CellInput::Value(CellValue::Number(4_093.)),
            ),
        ])
        .unwrap();
    let mut evaluated = event.recalculation.evaluated;
    evaluated.sort_unstable();
    let mut expected = [
        key(summary, "A2"),
        key(summary, "B2"),
        key(summary, "A4096"),
        key(summary, "B4096"),
        total,
    ];
    expected.sort_unstable();
    assert_eq!(evaluated, expected);
    assert_eq!(value(&w, summary, "B2"), CellValue::Number(25.));
    assert_eq!(value(&w, summary, "B4096"), CellValue::Number(8_187.));
    assert_eq!(value(&w, summary, "B3"), CellValue::Number(7.));
    assert_eq!(value(&w, summary, "C1"), CellValue::Number(before + 14.));
}

#[test]
fn untrusted_formula_and_range_bounds() {
    for f in [
        format!("={}1{}", "(".repeat(500), ")".repeat(500)),
        format!("={}1", "-".repeat(500)),
        format!("=1{}", "+1".repeat(500)),
        format!("={}1", " ".repeat(MAX_FORMULA_BYTES)),
    ] {
        assert_eq!(parse_formula(&f), Err(CellError::LimitExceeded));
    }
    assert_eq!(
        parse_formula("=SUM(A1:XFD1048576)"),
        Err(CellError::LimitExceeded)
    );
    let (mut w, a, _) = fixture();
    // Go one visit over the limit with overlapping ranges. Put the large
    // range last so rejection needs only one distinct dependency up front.
    for formula in [
        format!("=SUM(B1:B1,B1:B{MAX_RANGE_CELLS})"),
        format!("=SUM(B1:B1,B1:B1,B1:B{})", MAX_RANGE_CELLS - 1),
    ] {
        assert!(parse_formula(&formula).is_ok(), "{formula}");
        assert_eq!(
            w.set_formula(key(a, "A1"), &formula),
            Err(CellError::LimitExceeded),
            "{formula}"
        );
        assert!(w.cell(key(a, "A1")).is_none());
        assert_eq!(w.dependency_edge_count(), 0);
    }
    assert_eq!(
        w.get_range(
            a,
            CellAddress::from_a1("B2").unwrap(),
            CellAddress::from_a1("A1").unwrap()
        ),
        Err(CellError::InvalidReference)
    );
}
#[test]
fn formula_limits_accept_exact_boundaries_and_preserve_the_previous_formula_on_overflow() {
    // A multibyte string isolates the source byte limit from syntax tree size.
    let budget = MAX_FORMULA_BYTES - "=LEN(\"\")+A1".len();
    let text = "あ".repeat(budget / 3) + &"x".repeat(budget % 3);
    let bytes = format!("=LEN(\"{text}\")+A1");
    assert_eq!(bytes.len(), MAX_FORMULA_BYTES);

    // A wide call adds one node for SUM. Left-associative addition grows depth
    // without nesting parentheses or approaching the node limit.
    let wide = |args| format!("=SUM(A1{})", ",1".repeat(args - 1));
    let deep = |terms| format!("=A1{}", "+1".repeat(terms - 1));
    let nodes = wide(MAX_AST_NODES - 1);
    assert_eq!(parse_formula(&nodes).unwrap().nodes().len(), MAX_AST_NODES);

    for (limit, exact, over, expected) in [
        (
            "bytes",
            bytes.clone(),
            format!("{bytes} "),
            text.chars().count() + 1,
        ),
        ("nodes", nodes, wide(MAX_AST_NODES), MAX_AST_NODES - 1),
        (
            "depth",
            deep(MAX_AST_DEPTH),
            deep(MAX_AST_DEPTH + 1),
            MAX_AST_DEPTH,
        ),
    ] {
        let (mut w, sheet, _) = fixture();
        let source = key(sheet, "A1");
        let target = key(sheet, "B1");
        w.set_value(source, CellValue::Number(1.)).unwrap();
        w.set_formula(target, &exact).unwrap();
        assert_eq!(
            w.get_cell(target),
            Ok(&CellValue::Number(expected as f64)),
            "{limit}"
        );
        assert_eq!(
            w.set_formula(target, &over),
            Err(CellError::LimitExceeded),
            "{limit}"
        );
        assert_eq!(
            w.cell(target).unwrap().input(),
            &CellInput::Formula(exact),
            "{limit}"
        );
        assert!(w.dependencies(target).eq([source]), "{limit}");
        let event = w.set_value(source, CellValue::Number(2.)).unwrap();
        assert_eq!(event.recalculation.evaluated, [target], "{limit}");
        assert_eq!(
            w.get_cell(target),
            Ok(&CellValue::Number((expected + 1) as f64)),
            "{limit}"
        );
    }
}

#[test]
fn snapshot_roundtrip_rename_cycles_and_validation() {
    let (mut w, a, b) = fixture();
    w.set_value(key(b, "A1"), CellValue::Number(9.)).unwrap();
    w.set_formula(key(a, "A1"), "='日本語 集計'!A1+1").unwrap();
    w.rename_sheet(b, "改名").unwrap();
    let mut loaded = Workbook::load(w.snapshot()).unwrap();
    assert_eq!(value(&loaded, a, "A1"), CellValue::Number(10.));
    loaded
        .set_value(key(b, "A1"), CellValue::Number(11.))
        .unwrap();
    assert_eq!(value(&loaded, a, "A1"), CellValue::Number(12.));
    let mut snap = w.snapshot();
    snap.version += 1;
    assert_eq!(
        Workbook::load(snap).unwrap_err(),
        CellError::UnsupportedVersion
    );
    let mut snap = w.snapshot();
    let duplicate = snap.sheets[0].cells[0].clone();
    snap.sheets[0].cells.push(duplicate);
    assert_eq!(
        Workbook::load(snap).unwrap_err(),
        CellError::DuplicateIdentity
    );
    loaded.delete_sheet(b).unwrap();
    let loaded = Workbook::load(loaded.snapshot()).unwrap();
    assert_eq!(
        value(&loaded, a, "A1"),
        CellValue::Error(CellError::InvalidReference)
    );
}
#[test]
fn snapshot_keeps_range_bindings_distinct_after_sheet_name_reuse() {
    let (mut book, calculation, original) = fixture();
    let original_total = key(calculation, "A1");
    let replacement_total = key(calculation, "B1");
    let formula = "=SUM('日本語 集計'!A1:A2)";

    book.set_value(key(original, "A1"), CellValue::Number(2.))
        .unwrap();
    book.set_formula(original_total, formula).unwrap();
    book.rename_sheet(original, "改名").unwrap();

    let replacement = book.create_sheet(ObjectId(103), "日本語 集計").unwrap();
    book.set_value(key(replacement, "A1"), CellValue::Number(7.))
        .unwrap();
    book.set_formula(replacement_total, formula).unwrap();

    let mut loaded = Workbook::load(book.snapshot()).unwrap();
    assert_eq!(loaded.get_cell(original_total), Ok(&CellValue::Number(2.)));
    assert_eq!(
        loaded.get_cell(replacement_total),
        Ok(&CellValue::Number(7.))
    );

    let original_edit = loaded
        .set_value(key(original, "A2"), CellValue::Number(3.))
        .unwrap();
    assert_eq!(original_edit.recalculation.evaluated, vec![original_total]);
    assert_eq!(loaded.get_cell(original_total), Ok(&CellValue::Number(5.)));
    assert_eq!(
        loaded.get_cell(replacement_total),
        Ok(&CellValue::Number(7.))
    );

    let replacement_edit = loaded
        .set_value(key(replacement, "A2"), CellValue::Number(11.))
        .unwrap();
    assert_eq!(
        replacement_edit.recalculation.evaluated,
        vec![replacement_total]
    );
    assert_eq!(loaded.get_cell(original_total), Ok(&CellValue::Number(5.)));
    assert_eq!(
        loaded.get_cell(replacement_total),
        Ok(&CellValue::Number(18.))
    );
}

#[test]
fn batch_topology_diamond_and_error_recovery() {
    let (mut w, a, _) = fixture();
    let e = w
        .set_values(vec![
            (key(a, "D1"), CellInput::Formula("=B1+C1".into())),
            (key(a, "C1"), CellInput::Formula("=A1+2".into())),
            (key(a, "B1"), CellInput::Formula("=A1+1".into())),
            (key(a, "A1"), CellInput::Value(CellValue::Number(3.))),
        ])
        .unwrap();
    assert_eq!(e.recalculation.evaluated.len(), 3);
    assert_eq!(value(&w, a, "D1"), CellValue::Number(9.));
    w.set_formula(key(a, "A1"), "=1/0").unwrap();
    assert_eq!(value(&w, a, "D1"), CellValue::Error(CellError::DivByZero));
    w.set_value(key(a, "A1"), CellValue::Number(3.)).unwrap();
    assert_eq!(value(&w, a, "D1"), CellValue::Number(9.));
}

#[test]
fn shifting_a_cross_sheet_range_detaches_only_the_obsolete_dependents() {
    let (mut w, summary, data) = fixture();
    let [sum, peer, tail] = ["A1", "B1", "C1"].map(|s| key(summary, s));
    let [removed, shared, blank, added] = ["A1", "A2", "A3", "A4"].map(|s| key(data, s));
    w.set_value(removed, CellValue::Number(1.)).unwrap();
    w.set_value(shared, CellValue::Number(2.)).unwrap();
    w.set_formula(sum, "=SUM('日本語 集計'!A1:A3)").unwrap();
    w.set_formula(peer, "='日本語 集計'!A1+10").unwrap();
    w.set_formula(tail, "=A1*2").unwrap();
    assert_eq!(w.get_cell(tail), Ok(&CellValue::Number(6.)));

    w.set_formula(sum, "=SUM('日本語 集計'!A2:A4)").unwrap();
    assert!(w.dependencies(sum).eq([shared, blank, added]));
    assert_eq!(w.dependency_edge_count(), 5);
    assert_eq!(w.get_cell(tail), Ok(&CellValue::Number(4.)));

    // A stale reverse edge would silently recalculate the same sum and tail.
    // Removing every reverse edge would lose the peer that still reads A1.
    let event = w.set_value(removed, CellValue::Number(9.)).unwrap();
    assert_eq!(event.recalculation.evaluated, [peer]);
    assert_eq!(w.get_cell(peer), Ok(&CellValue::Number(19.)));
    assert_eq!(w.get_cell(tail), Ok(&CellValue::Number(4.)));

    for (source, input, expected) in [(shared, 5., 5.), (added, 3., 8.), (blank, 4., 12.)] {
        let event = w.set_value(source, CellValue::Number(input)).unwrap();
        assert_eq!(event.recalculation.evaluated, [sum, tail]);
        assert_eq!(w.get_cell(sum), Ok(&CellValue::Number(expected)));
        assert_eq!(w.get_cell(tail), Ok(&CellValue::Number(2. * expected)));
    }
}

#[test]
fn sheet_identity_cannot_be_recycled_even_after_snapshot() {
    let (mut w, a, b) = fixture();
    w.delete_sheet(b).unwrap();
    assert_eq!(
        w.create_sheet(b.object_id(), "reused"),
        Err(CellError::DuplicateIdentity)
    );
    assert_eq!(
        w.set_value(key(b, "A1"), CellValue::Number(1.)),
        Err(CellError::InvalidReference)
    );
    let mut loaded = Workbook::load(w.snapshot()).unwrap();
    assert_eq!(
        loaded.create_sheet(b.object_id(), "reused"),
        Err(CellError::DuplicateIdentity)
    );
    assert_eq!(value(&loaded, a, "A1"), CellValue::Empty);
}

#[test]
fn sheet_identity_limit_includes_retired_ids_across_reload() {
    let mut book = Workbook::new(ObjectId(u64::MAX));
    for id in 1..MAX_SHEETS as u64 {
        let sheet = book.create_sheet(ObjectId(id), "一時").unwrap();
        book.delete_sheet(sheet).unwrap();
    }
    let mut book = Workbook::load(book.snapshot()).unwrap();
    let last = book
        .create_sheet(ObjectId(MAX_SHEETS as u64), "一時")
        .unwrap();
    let extra = ObjectId(MAX_SHEETS as u64 + 1);
    let mut snapshot = book.snapshot();
    assert_eq!(snapshot.sheets.len(), 1);
    assert_eq!(snapshot.retired_sheet_ids.len(), MAX_SHEETS - 1);
    let mut full = Workbook::load(snapshot.clone()).unwrap();
    assert_eq!(
        full.create_sheet(extra, "追加"),
        Err(CellError::LimitExceeded)
    );
    assert_eq!(full.sheet_by_name("一時"), Some(last));
    assert_eq!(full.sheet_by_name("追加"), None);
    full.delete_sheet(last).unwrap();
    assert_eq!(
        full.create_sheet(extra, "一時"),
        Err(CellError::LimitExceeded)
    );

    snapshot.retired_sheet_ids.push(extra);
    assert_eq!(
        Workbook::load(snapshot).unwrap_err(),
        CellError::LimitExceeded
    );
}

#[test]
fn sheet_identity_rejects_retired_id_collisions_on_load() {
    let (mut book, active, retired) = fixture();
    book.delete_sheet(retired).unwrap();
    for duplicate in [book.id(), active.object_id(), retired.object_id()] {
        let mut snapshot = book.snapshot();
        snapshot.retired_sheet_ids.push(duplicate);
        assert_eq!(
            Workbook::load(snapshot).unwrap_err(),
            CellError::DuplicateIdentity
        );
    }
}

#[test]
fn sheet_identity_invalid_names_preserve_ids_and_name_index() {
    let (mut book, sheet, _) = fixture();
    let id = ObjectId(103);
    let max_name = "表".repeat(85); // 255 UTF-8 bytes
    let too_long = format!("{max_name}x");
    for name in ["", "　 ", &too_long] {
        assert_eq!(book.create_sheet(id, name), Err(CellError::ValueError));
        assert_eq!(book.rename_sheet(sheet, name), Err(CellError::ValueError));
        assert_eq!(book.sheet_by_name(name), None);
        assert_eq!(book.sheet_by_name("Sheet1"), Some(sheet));
    }
    assert_eq!(
        book.create_sheet(id, "Sheet1"),
        Err(CellError::DuplicateName)
    );
    let added = book.create_sheet(id, &max_name).unwrap();
    let loaded = Workbook::load(book.snapshot()).unwrap();
    assert_eq!(loaded.sheet_by_name(&max_name), Some(added));
    assert_eq!(loaded.sheet(sheet).unwrap().name(), "Sheet1");
}

#[test]
fn reusing_a_sheet_name_keeps_old_and_new_formula_bindings_distinct() {
    let (mut w, summary, original) = fixture();
    let old = key(summary, "A1");
    let new = key(summary, "B1");
    let formula = "=SUM('日本語 集計'!A1:A2)";
    w.set_value(key(original, "A1"), CellValue::Number(5.))
        .unwrap();
    w.set_formula(old, formula).unwrap();
    assert_eq!(w.get_cell(old), Ok(&CellValue::Number(5.)));
    let deletion = w.delete_sheet(original).unwrap();
    assert_eq!(
        deletion.recalculation.errors,
        [(old, CellError::InvalidReference)]
    );

    // Identical source text now resolves to a different sheet identity.
    let replacement = w.create_sheet(ObjectId(103), "日本語 集計").unwrap();
    w.set_formula(new, formula).unwrap();
    for amount in [7., 11.] {
        let update = w
            .set_value(key(replacement, "A2"), CellValue::Number(amount))
            .unwrap();
        assert_eq!(update.recalculation.evaluated, [new]);
        assert!(update.is_successful());
        for (cell, source) in [(old, original), (new, replacement)] {
            assert_eq!(
                w.dependencies(cell).collect::<Vec<_>>(),
                [key(source, "A1"), key(source, "A2")]
            );
        }
        assert_eq!(
            w.get_cell(old),
            Ok(&CellValue::Error(CellError::InvalidReference))
        );
        assert_eq!(w.get_cell(new), Ok(&CellValue::Number(amount)));
        w = Workbook::load(w.snapshot()).unwrap();
        assert_eq!(
            w.get_cell(old),
            Ok(&CellValue::Error(CellError::InvalidReference))
        );
        assert_eq!(w.get_cell(new), Ok(&CellValue::Number(amount)));
    }

    // Explicitly re-entering the old formula is what changes its binding.
    w.set_formula(old, formula).unwrap();
    let update = w
        .set_value(key(replacement, "A1"), CellValue::Number(3.))
        .unwrap();
    assert_eq!(update.recalculation.evaluated, [old, new]);
    for cell in [old, new] {
        assert_eq!(w.get_cell(cell), Ok(&CellValue::Number(14.)));
    }
}

#[test]
fn formula_errors_are_reported_as_unsuccessful_events() {
    let (mut w, a, _) = fixture();
    let event = w.set_formula(key(a, "A1"), "=1/0").unwrap();
    assert!(!event.is_successful());
    assert_eq!(
        event.recalculation.errors,
        vec![(key(a, "A1"), CellError::DivByZero)]
    );
    let event = w.set_formula(key(a, "A1"), "=A1").unwrap();
    assert!(!event.is_successful());
    let event = w.set_formula(key(a, "A1"), "=2").unwrap();
    assert!(event.is_successful());
}
#[test]
fn mixed_arithmetic_and_comparison_precedence_survives_recalculation() {
    let (mut w, sheet, _) = fixture();
    let left = key(sheet, "A1");
    let right = key(sheet, "B1");
    let result = key(sheet, "C1");
    w.set_value(left, CellValue::Number(1.)).unwrap();
    w.set_value(right, CellValue::Number(11.)).unwrap();
    w.set_formula(result, "=IF(A1+2*3>=B1-4,24/3/2,24/(3/2))")
        .unwrap();

    // Start exactly at 7 >= 7. Division groups to the left unless overridden.
    assert_eq!(w.get_cell(result), Ok(&CellValue::Number(4.)));
    let error = CellValue::Error(CellError::NotAvailable);
    for (input, value, expected) in [
        (right, CellValue::Number(12.), CellValue::Number(16.)),
        (left, CellValue::Number(3.), CellValue::Number(4.)),
        (right, error.clone(), error),
        (right, CellValue::Number(14.), CellValue::Number(16.)),
    ] {
        let event = w.set_value(input, value).unwrap();
        assert_eq!(event.recalculation.evaluated, vec![result]);
        assert_eq!(w.get_cell(result), Ok(&expected));
    }
}
#[test]
fn graph_limits_are_atomic_and_ranges_include_empty_cells() {
    let (mut w, a, _) = fixture();
    w.set_formula(key(a, "B1"), "=SUM(A1:A100000)").unwrap();
    let event = w
        .set_value(key(a, "A99999"), CellValue::Number(4.))
        .unwrap();
    assert_eq!(event.recalculation.evaluated, vec![key(a, "B1")]);
    assert_eq!(value(&w, a, "B1"), CellValue::Number(4.));
    let inputs = (1..=10)
        .map(|r| {
            (
                CellKey::new(a, CellAddress::new(r, 3).unwrap()),
                CellInput::Formula("=SUM(A1:A100000)".into()),
            )
        })
        .collect();
    assert_eq!(w.set_values(inputs), Err(CellError::LimitExceeded));
    assert_eq!(w.dependency_edge_count(), 100_000);
    assert_eq!(value(&w, a, "C1"), CellValue::Empty);
    w.set_formula(key(a, "B1"), "=SUM(A1:A2)").unwrap();
    assert_eq!(w.dependency_edge_count(), 2);
}
#[test]
fn snapshot_load_distinguishes_unknown_and_retired_cross_sheet_bindings() {
    let (mut book, summary, data) = fixture();
    let total = key(summary, "A1");
    book.set_formula(total, "=SUM('日本語 集計'!A1:A2)")
        .unwrap();

    // A matching sheet name cannot legitimize a binding to an unknown ID.
    let mut forged = book.snapshot();
    let SnapshotInput::Formula(formula) = &mut forged.sheets[0].cells[0].1 else {
        panic!("expected the summary formula");
    };
    let [(_, id)] = formula.bindings.as_mut_slice() else {
        panic!("expected one range binding");
    };
    assert_eq!(*id, data.object_id());
    *id = ObjectId(103);
    assert_eq!(
        Workbook::load(forged).unwrap_err(),
        CellError::InvalidReference
    );

    // A deleted sheet remains a known identity. Only its dependent cell is invalid.
    book.delete_sheet(data).unwrap();
    let mut snapshot = book.snapshot();
    let loaded = Workbook::load(snapshot.clone()).unwrap();
    assert_eq!(
        loaded.get_cell(total),
        Ok(&CellValue::Error(CellError::InvalidReference))
    );
    assert!(loaded
        .dependencies(total)
        .eq([key(data, "A1"), key(data, "A2")]));
    snapshot.retired_sheet_ids.clear();
    assert_eq!(
        Workbook::load(snapshot).unwrap_err(),
        CellError::InvalidReference
    );
}
#[test]
fn invalid_snapshots_reject_missing_extra_and_duplicate_bindings() {
    let (mut w, a, b) = fixture();
    w.set_formula(key(a, "A1"), "=B1").unwrap();
    let valid = w.snapshot();
    let SnapshotInput::Formula(source) = &valid.sheets[0].cells[0].1 else {
        panic!("expected formula");
    };
    let binding = source.bindings[0];
    for (case, bindings, expected) in [
        ("missing", vec![], CellError::InvalidReference),
        (
            "redirected local reference",
            vec![(binding.0, b.object_id())],
            CellError::InvalidReference,
        ),
        (
            "unknown node",
            vec![(999, binding.1)],
            CellError::InvalidReference,
        ),
        (
            "duplicate node",
            vec![binding; 2],
            CellError::DuplicateIdentity,
        ),
        (
            "oversized",
            vec![binding; MAX_AST_NODES + 1],
            CellError::LimitExceeded,
        ),
    ] {
        let mut snapshot = valid.clone();
        snapshot.sheets[0].cells[0].1 = SnapshotInput::Formula(FormulaSnapshot {
            bindings,
            ..source.clone()
        });
        assert_eq!(Workbook::load(snapshot).unwrap_err(), expected, "{case}");
    }
    let mut snapshot = valid;
    snapshot.sheets[0].cells = vec![
        (
            CellAddress::from_a1("A1").unwrap(),
            SnapshotInput::Value(CellValue::Empty)
        );
        2
    ];
    assert_eq!(
        Workbook::load(snapshot).unwrap_err(),
        CellError::DuplicateIdentity
    );
}
#[test]
fn snapshot_load_counts_overlapping_range_visits_before_deduplicating_edges() {
    let (mut w, sheet, _) = fixture();
    // Revisit 1,000 cells 100 times without building a 100,000-edge graph.
    let source = format!("=SUM({})", ["A1:A1000"; 100].join(","));
    w.set_formula(key(sheet, "B1"), &source).unwrap();
    let mut snapshot = w.snapshot();
    let mut loaded = Workbook::load(snapshot.clone()).unwrap();
    assert_eq!(loaded.dependency_edge_count(), 1_000);
    loaded
        .set_value(key(sheet, "A1000"), CellValue::Number(2.))
        .unwrap();
    assert_eq!(value(&loaded, sheet, "B1"), CellValue::Number(200.));

    // Extend just one range by one visit. Every binding still points to a valid node.
    let SnapshotInput::Formula(formula) = &mut snapshot.sheets[0].cells[0].1 else {
        panic!("expected B1 formula");
    };
    formula.source = source.replacen("A1000", "A1001", 1);
    assert_eq!(
        Workbook::load(snapshot).unwrap_err(),
        CellError::LimitExceeded
    );
}
#[test]
fn incremental_matches_rebuilt_graph_for_many_edits() {
    let (mut w, a, _) = fixture();
    for formula in [
        ("B1", "=A1+1"),
        ("C1", "=B1*2"),
        ("D1", "=IF(A1>0,C1,0)"),
        ("E1", "=SUM(B1:D1)"),
    ] {
        w.set_formula(key(a, formula.0), formula.1).unwrap();
    }
    for i in -20..20 {
        w.set_value(key(a, "A1"), CellValue::Number(i as f64))
            .unwrap();
        let rebuilt = Workbook::load(w.snapshot()).unwrap();
        for cell in ["A1", "B1", "C1", "D1", "E1"] {
            assert_eq!(value(&w, a, cell), value(&rebuilt, a, cell));
        }
    }
}
#[test]
fn cross_sheet_batch_transitions_match_reload_and_future_edits_in_both_orders() {
    use CellInput::{Formula, Value};
    use CellValue::{Empty, Error, Number};

    let (mut base, a, b) = fixture();
    let left = key(a, "A1");
    let right = key(b, "A1");
    let total = key(a, "B1");
    base.set_formula(total, "=SUM(A1,'日本語 集計'!A1)")
        .unwrap();
    let from_left = Formula("=Sheet1!A1+1".into());
    let from_right = Formula("='日本語 集計'!A1*2".into());
    let states = [
        (Value(Number(3.)), from_left.clone(), Number(7.)),
        (from_right.clone(), Value(Number(4.)), Number(12.)),
        (Value(Empty), from_left.clone(), Number(1.)),
        (
            from_right.clone(),
            Value(Error(CellError::DivByZero)),
            Error(CellError::DivByZero),
        ),
        (Value(Empty), Value(Empty), Number(0.)),
        (from_right, from_left, Error(CellError::CircularReference)),
    ];
    let batch =
        |(l, r, _): &(CellInput, CellInput, CellValue)| vec![(left, l.clone()), (right, r.clone())];

    for start in &states {
        let mut before = base.clone();
        before.set_values(batch(start)).unwrap();
        for end @ (_, _, expected_total) in &states {
            let mut forward = before.clone();
            let mut reverse = before.clone();
            let mut edits = batch(end);
            let event = forward.set_values(edits.clone()).unwrap();
            edits.reverse();
            assert_eq!(
                reverse.set_values(edits).unwrap(),
                event,
                "{start:?} -> {end:?}"
            );
            assert_eq!(event.changed, [left, right]);
            assert_eq!(
                forward.get_cell(total),
                Ok(expected_total),
                "{start:?} -> {end:?}"
            );

            let rebuilt = Workbook::load(forward.snapshot()).unwrap();
            for book in [&forward, &reverse] {
                assert_eq!(
                    book.dependency_edge_count(),
                    rebuilt.dependency_edge_count()
                );
                assert_eq!(book.populated_cell_count(), rebuilt.populated_cell_count());
                for cell in [left, right, total] {
                    assert_eq!(book.get_cell(cell), rebuilt.get_cell(cell));
                    assert!(book.dependencies(cell).eq(rebuilt.dependencies(cell)));
                }
                // Changing each endpoint separately also checks the reverse edges.
                for cell in [left, right] {
                    let mut edited = book.clone();
                    let mut reference = rebuilt.clone();
                    assert_eq!(
                        edited.set_value(cell, Number(7.)).unwrap(),
                        reference.set_value(cell, Number(7.)).unwrap(),
                        "{start:?} -> {end:?}, edit {cell:?}"
                    );
                    for target in [left, right, total] {
                        assert_eq!(edited.get_cell(target), reference.get_cell(target));
                    }
                }
            }
        }
    }
}

#[test]
fn parser_malformed_corpus_on_small_stack() {
    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            use CellError::{InvalidReference, InvalidSyntax, NameError, NumericError};

            let (mut w, sheet, _) = fixture();
            let [input, formula] = ["A1", "B1"].map(|a| key(sheet, a));
            w.set_value(input, CellValue::Number(2.)).unwrap();
            w.set_formula(formula, "=A1+1").unwrap();
            let original = w.cell(formula).unwrap().input().clone();
            for (f, error) in [
                ("", InvalidSyntax),
                ("=", InvalidSyntax),
                ("=1+", InvalidSyntax),
                ("=SUM(,)", InvalidSyntax),
                ("=A1:", InvalidReference),
                ("='broken!A1", InvalidSyntax),
                ("=\"unclosed", InvalidSyntax),
                ("=1..2", InvalidSyntax),
                ("=XFE1", InvalidReference),
                ("=A1048577", InvalidReference),
                ("=A1:B0", InvalidReference),
                ("=SUM(A2:A1)", InvalidReference),
                ("=IF(TRUE,1,2))", InvalidSyntax),
                ("=1e309", NumericError),
                ("=UNKNOWN(A1)", NameError),
            ] {
                assert_eq!(parse_formula(f).unwrap_err(), error, "{f:?}");
                assert_eq!(w.set_formula(formula, f), Err(error), "{f:?}");
                assert_eq!(w.cell(formula).unwrap().input(), &original, "{f:?}");
                assert_eq!(w.get_cell(formula), Ok(&CellValue::Number(3.)), "{f:?}");
                assert!(w.dependencies(formula).eq([input]), "{f:?}");
            }
            let edit = w.set_value(input, CellValue::Number(4.)).unwrap();
            assert_eq!(edit.recalculation.evaluated, [formula]);
            assert_eq!(w.get_cell(formula), Ok(&CellValue::Number(5.)));

            let alphabet = [
                '=', '(', ')', ',', '日', '"', '\'', '$', 'A', '0', '+', ':', '!', '\0',
            ];
            let mut seed = 7u32;
            for _ in 0..2000 {
                let mut f = String::from("=");
                for _ in 0..60 {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    f.push(alphabet[(seed as usize) % alphabet.len()]);
                }
                let _ = parse_formula(&f);
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn snapshot_literals_are_validated_before_recalculation_and_empty_cells_stay_sparse() {
    let (mut w, sheet, _) = fixture();
    let input = key(sheet, "A1");
    let dependent = key(sheet, "B1");
    w.set_formula(dependent, "=A1+1").unwrap();
    // Supply the literal after its dependent, bypassing set_value's validation.
    let load = |literal| {
        let mut snapshot = w.snapshot();
        snapshot.sheets[0]
            .cells
            .push((input.address, SnapshotInput::Value(literal)));
        Workbook::load(snapshot)
    };

    for n in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(
            load(CellValue::Number(n)).unwrap_err(),
            CellError::NumericError
        );
    }
    assert_eq!(
        load(CellValue::Text("é".repeat(MAX_TEXT_BYTES / 2) + "x")).unwrap_err(),
        CellError::LimitExceeded
    );
    let text = CellValue::Text("é".repeat(MAX_TEXT_BYTES / 2));
    assert_eq!(load(text.clone()).unwrap().get_cell(input).unwrap(), &text);

    let mut loaded = load(CellValue::Empty).unwrap();
    assert!(loaded.cell(input).is_none());
    assert_eq!(loaded.populated_cell_count(), 1);
    assert!(loaded.dependencies(dependent).eq([input]));
    assert_eq!(value(&loaded, sheet, "B1"), CellValue::Number(1.));
    let change = loaded.set_value(input, CellValue::Number(6.)).unwrap();
    assert_eq!(change.recalculation.evaluated, [dependent]);
    assert_eq!(value(&loaded, sheet, "B1"), CellValue::Number(7.));
}
