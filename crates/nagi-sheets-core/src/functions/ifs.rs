use crate::{CellError, CellValue};

/// Evaluate IFS as a sequence of condition/value decisions. The callback keeps
/// unevaluated AST branches out of the runtime path while preserving AST-based
/// dependency collection in the workbook layer.
pub(crate) fn evaluate<F>(arguments: &[usize], mut scalar: F) -> Result<CellValue, CellError>
where
    F: FnMut(usize) -> Result<CellValue, CellError>,
{
    let pairs = arguments.chunks_exact(2);
    if arguments.len() < 2 || !pairs.remainder().is_empty() {
        return Err(CellError::ValueError);
    }

    for pair in pairs {
        if super::boolean(scalar(pair[0])?)? {
            return scalar(pair[1]);
        }
    }

    Err(CellError::NotAvailable)
}
