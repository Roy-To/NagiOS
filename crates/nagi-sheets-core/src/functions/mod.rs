pub(crate) mod dates;
pub(crate) mod ifs;
pub(crate) mod rounding;

use crate::{CellError, CellValue};

/// Convert an evaluated condition for IF, IFS, AND, OR and NOT.
pub(super) fn boolean(value: CellValue) -> Result<bool, CellError> {
    match value {
        CellValue::Empty => Ok(false),
        CellValue::Boolean(value) => Ok(value),
        CellValue::Number(value) => Ok(value != 0.0),
        CellValue::Error(error) => Err(error),
        CellValue::Text(_)
        | CellValue::Date(_)
        | CellValue::DateTime(_)
        | CellValue::Duration(_) => Err(CellError::ValueError),
    }
}
