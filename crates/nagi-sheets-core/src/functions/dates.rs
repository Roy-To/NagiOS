use crate::{CellError, CellValue};

const MILLIS_PER_DAY: i64 = 86_400_000;
const DAYS_TO_UNIX_EPOCH: i64 = 719_162;

pub(crate) fn utc_day(millis: i64) -> i64 {
    millis.div_euclid(MILLIS_PER_DAY)
}

fn month_lengths(year: i64) -> [i64; 12] {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    [
        31,
        28 + i64::from(leap),
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ]
}

fn component(value: CellValue, max: i64) -> Result<i64, CellError> {
    let CellValue::Number(n) = value else {
        return Err(CellError::ValueError);
    };
    if n.fract() != 0.0 || !(1.0..=max as f64).contains(&n) {
        return Err(CellError::NumericError);
    }
    Ok(n as i64)
}

pub(crate) fn date(
    year: CellValue,
    month: CellValue,
    day: CellValue,
) -> Result<CellValue, CellError> {
    let year = component(year, 9999)?;
    let month_index = (component(month, 12)? - 1) as usize;
    let lengths = month_lengths(year);
    let day = component(day, lengths[month_index])?;
    let y = year - 1;
    let prior_days =
        y * 365 + y / 4 - y / 100 + y / 400 + lengths[..month_index].iter().sum::<i64>();
    Ok(CellValue::Date(
        (prior_days + day - 1 - DAYS_TO_UNIX_EPOCH) as i32,
    ))
}

pub(crate) fn parts(value: CellValue) -> Result<(i64, i64, i64), CellError> {
    let unix_days = match value {
        CellValue::Date(days) => i64::from(days),
        CellValue::DateTime(millis) => utc_day(millis),
        _ => return Err(CellError::ValueError),
    };

    // Count from January 1 of year 1. The final day of an era belongs
    // to its last year, not the next century or four-year block.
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
    let mut remaining = block_days - years * 365;
    for (index, length) in month_lengths(year).into_iter().enumerate() {
        if remaining < length {
            return Ok((year, index as i64 + 1, remaining + 1));
        }
        remaining -= length;
    }
    Err(CellError::NumericError)
}
