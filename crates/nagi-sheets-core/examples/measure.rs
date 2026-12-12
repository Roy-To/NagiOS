//! Host observations without timing thresholds.
use nagi_sheets_core::*;
use std::time::Instant;

const FORMULAS: u32 = 10_000;
const WARMUPS: usize = 3;
const SAMPLES: usize = 31;

fn main() -> Result<(), CellError> {
    if !std::env::args().any(|arg| arg == "--recalc-only") {
        measure_sparse()?;
    }
    measure_recalculation("chain", |row| row - 1, FORMULAS)?;
    measure_recalculation("fanout", |_| 1, 1)
}

fn measure_sparse() -> Result<(), CellError> {
    let mut book = Workbook::new(ObjectId(1));
    let sheet = book.create_sheet(ObjectId(2), "Sparse")?;
    let start = Instant::now();
    let values = (1..=100_000)
        .map(|row| {
            Ok((
                CellKey::new(sheet, CellAddress::new(row, 1)?),
                CellInput::Value(CellValue::Number(row as f64)),
            ))
        })
        .collect::<Result<Vec<_>, CellError>>()?;
    book.set_values(values)?;
    println!(
        "sparse_populated={} sparse_insert_ms={:.3}",
        book.populated_cell_count(),
        start.elapsed().as_secs_f64() * 1000.
    );
    Ok(())
}

fn measure_recalculation(
    name: &str,
    precedent: impl Fn(u32) -> u32,
    last_increment: u32,
) -> Result<(), CellError> {
    let mut book = Workbook::new(ObjectId(3));
    let sheet = book.create_sheet(ObjectId(4), name)?;
    let input = CellKey::new(sheet, CellAddress::new(1, 1)?);
    let last = CellKey::new(sheet, CellAddress::new(FORMULAS + 1, 1)?);
    book.set_value(input, CellValue::Number(0.))?;

    let start = Instant::now();
    let values = (2..=FORMULAS + 1)
        .map(|row| {
            Ok((
                CellKey::new(sheet, CellAddress::new(row, 1)?),
                CellInput::Formula(format!("=A{}+1", precedent(row))),
            ))
        })
        .collect::<Result<Vec<_>, CellError>>()?;
    // Both graphs evaluate A2:A10001 in ascending order (CellKey breaks ties).
    let expected: Vec<_> = values.iter().map(|(key, _)| *key).collect();
    let build = book.set_values(values)?;
    let build_ms = start.elapsed().as_secs_f64() * 1000.;
    assert!(build.is_successful());
    assert_eq!(build.recalculation.evaluated, expected);
    assert_eq!(expected.len(), FORMULAS as usize);

    let mut samples = Vec::with_capacity(SAMPLES);
    for i in 1..=WARMUPS + SAMPLES {
        let value = i as f64;
        let start = Instant::now();
        let event = book.set_value(input, CellValue::Number(value))?;
        let elapsed = start.elapsed();
        assert!(event.is_successful());
        assert_eq!(event.recalculation.evaluated, expected);
        assert_eq!(
            book.get_cell(last)?,
            &CellValue::Number(value + f64::from(last_increment))
        );
        if i > WARMUPS {
            samples.push(elapsed.as_secs_f64() * 1000.);
        }
    }
    samples.sort_by(f64::total_cmp);
    println!(
        "{name}_build_ms={build_ms:.3} {name}_recalculated={} samples={SAMPLES} \
         {name}_recalc_median_ms={:.3} {name}_recalc_p95_ms={:.3}",
        expected.len(),
        samples[SAMPLES / 2],
        samples[(95 * SAMPLES).div_ceil(100) - 1]
    );
    let event = book.set_value(
        CellKey::new(sheet, CellAddress::new(1, 2)?),
        CellValue::Number(1.),
    )?;
    assert!(event.is_successful());
    assert!(event.recalculation.evaluated.is_empty());
    println!(
        "{name}_unrelated_recalculated={}",
        event.recalculation.evaluated.len()
    );
    Ok(())
}
