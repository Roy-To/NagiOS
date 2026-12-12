use crate::{CellError, CellValue};

pub(crate) fn evaluate(value: CellValue) -> Result<CellValue, CellError> {
    const MILLIS_PER_DAY: i64 = 86_400_000;
    let unix_days = match value {
        CellValue::Date(days) => i64::from(days),
        CellValue::DateTime(millis) => millis.div_euclid(MILLIS_PER_DAY),
        _ => return Err(CellError::ValueError),
    };

    // Count from January 1 of year 1. The final day of an era belongs
    // to its last year, not the next century or four-year block.
    const DAYS_TO_UNIX_EPOCH: i64 = 719_162;
    const DAYS_PER_ERA: i64 = 146_097;
    const DAYS_PER_CENTURY: i64 = 36_524;
    const DAYS_PER_FOUR_YEARS: i64 = 1_461;
    let days = unix_days + DAYS_TO_UNIX_EPOCH;
    let eras = days.div_euclid(DAYS_PER_ERA);
    let era_days = days.rem_euclid(DAYS_PER_ERA);
    let centuries = (era_days / DAYS_PER_CENTURY).min(3);
    let century_days = era_days - centuries * DAYS_PER_CENTURY;
    let four_year_blocks = century_days / DAYS_PER_FOUR_YEARS;
    let block_days = century_days % DAYS_PER_FOUR_YEARS;
    let years = (block_days / 365).min(3);
    let year = eras * 400 + centuries * 100 + four_year_blocks * 4 + years + 1;
    Ok(CellValue::Number(year as f64))
}
