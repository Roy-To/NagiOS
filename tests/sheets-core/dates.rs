use super::*;

#[test]
fn clock_formulas_use_one_injected_utc_sample_and_recalculate_only_dependents() {
    let (mut w, a, b) = fixture();
    let today = key(a, "A1");
    let now = key(a, "B1");
    let day = key(b, "A1");
    w.set_formula(today, "=today()").unwrap();
    w.set_formula(now, "=NoW()").unwrap();
    w.set_formula(day, "=DAY(Sheet1!A1)").unwrap();
    w.set_formula(key(b, "B1"), "=1+1").unwrap();
    assert_eq!(
        value(&w, a, "A1"),
        CellValue::Error(CellError::NotAvailable)
    );
    assert_eq!(
        value(&w, a, "B1"),
        CellValue::Error(CellError::NotAvailable)
    );
    assert_eq!(w.refresh_clock(|| Some(-1)).evaluated, [today, now, day]);
    assert_eq!(value(&w, a, "A1"), CellValue::Date(-1));
    assert_eq!(value(&w, a, "B1"), CellValue::DateTime(-1));
    assert_eq!(value(&w, b, "A1"), CellValue::Number(31.));
    assert!(w.refresh_clock(|| Some(-1)).evaluated.is_empty());
    assert_eq!(w.refresh_clock(|| Some(0)).evaluated, [today, now, day]);
    assert_eq!(value(&w, b, "A1"), CellValue::Number(1.));
    assert_eq!(w.refresh_clock(|| Some(1)).evaluated, [now]);
    assert_eq!(value(&w, a, "B1"), CellValue::DateTime(1));

    let mut restored = Workbook::load(w.snapshot()).unwrap();
    assert_eq!(
        value(&restored, a, "B1"),
        CellValue::Error(CellError::NotAvailable)
    );
    assert_eq!(
        restored.refresh_clock(|| Some(0)).evaluated,
        [today, now, day]
    );
    restored.set_value(now, CellValue::Number(3.)).unwrap();
    assert_eq!(restored.refresh_clock(|| None).evaluated, [today, day]);
    assert_eq!(
        value(&restored, b, "A1"),
        CellValue::Error(CellError::NotAvailable)
    );
    restored.delete_sheet(a).unwrap();
    assert!(restored.refresh_clock(|| Some(0)).evaluated.is_empty());
}

#[test]
fn clock_formulas_validate_arity_and_keep_nested_calls_lazy() {
    let (mut w, a, _) = fixture();
    for formula in ["=TODAY(1)", "=NOW(1)"] {
        assert_eq!(
            eval(&mut w, a, formula),
            CellValue::Error(CellError::ValueError)
        );
    }
    assert_eq!(eval(&mut w, a, "=IF(FALSE,NOW(),1)"), CellValue::Number(1.));
    w.refresh_clock(|| Some(i64::MAX));
    assert_eq!(
        eval(&mut w, a, "=TODAY()"),
        CellValue::Error(CellError::NumericError)
    );
    assert_eq!(eval(&mut w, a, "=NOW()"), CellValue::DateTime(i64::MAX));
    w.refresh_clock(|| Some(0));
    assert_eq!(
        eval(&mut w, a, "=DAY(TODAY())+DAY(NOW())"),
        CellValue::Number(2.)
    );
    assert_eq!(w.refresh_clock(|| Some(-1)).evaluated, [key(a, "Z100")]);
    assert_eq!(value(&w, a, "Z100"), CellValue::Number(62.));
}

#[test]
fn dates_round_trip_calendar_fields_and_use_utc_day_boundaries() {
    let (mut w, a, b) = fixture();
    for (addr, func) in [("A1", "YEAR"), ("B1", "month"), ("C1", "DaY")] {
        w.set_formula(key(a, addr), &format!("={func}('日本語 集計'!A1)"))
            .unwrap();
    }
    for (year, month, day, days) in [
        (1, 1, 1, -719_162),
        (400, 12, 31, -573_066),
        (1900, 3, 1, -25_508),
        (1970, 1, 1, 0),
        (2000, 2, 29, 11_016),
        (2000, 3, 1, 11_017),
        (9999, 12, 31, 2_932_896),
    ] {
        w.set_formula(key(b, "A1"), &format!("=date({year},{month},{day})"))
            .unwrap();
        assert_eq!(value(&w, b, "A1"), CellValue::Date(days));
        for (addr, part) in [("A1", year), ("B1", month), ("C1", day)] {
            assert_eq!(value(&w, a, addr), CellValue::Number(part as f64));
        }
    }
    w.set_value(key(b, "A1"), CellValue::DateTime(-1)).unwrap();
    assert_eq!(value(&w, a, "B1"), CellValue::Number(12.));
    assert_eq!(value(&w, a, "C1"), CellValue::Number(31.));
    let restored = Workbook::load(w.snapshot()).unwrap();
    assert_eq!(value(&restored, a, "C1"), CellValue::Number(31.));
}

#[test]
fn dates_reject_invalid_components_and_propagate_errors() {
    let (mut w, a, _) = fixture();
    for formula in [
        "=DATE(1900,2,29)",
        "=DATE(2024,4,31)",
        "=DATE(2024,0,1)",
        "=DATE(2024,13,1)",
        "=DATE(2024,1,0)",
        "=DATE(0,1,1)",
        "=DATE(10000,1,1)",
        "=DATE(1e99,1,1)",
        "=DATE(2024,2,1.5)",
    ] {
        assert_eq!(
            eval(&mut w, a, formula),
            CellValue::Error(CellError::NumericError),
            "{formula}"
        );
    }
    for formula in [
        "=MONTH(1)",
        "=DAY(A1:A2)",
        "=DAY()",
        "=MONTH(1,1)",
        "=DATE(2000,1)",
        "=DATE(TRUE,1,1)",
        "=DATE(2000,\"1\",1)",
    ] {
        assert_eq!(
            eval(&mut w, a, formula),
            CellValue::Error(CellError::ValueError),
            "{formula}"
        );
    }
    assert_eq!(
        eval(&mut w, a, "=MONTH(DATE(2000,1,1/0))"),
        CellValue::Error(CellError::DivByZero)
    );
}
