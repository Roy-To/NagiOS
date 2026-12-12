use super::*;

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
