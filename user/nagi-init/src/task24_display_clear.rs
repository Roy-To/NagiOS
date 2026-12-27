//! Bounded neutral-frame clearing helpers shared by PID 1 display cleanup.

use std::io;

pub(super) const CLEAR_FRAME_RETRIES: usize = 3;

pub(super) trait ClearFrameOutput {
    fn blank_display(&mut self) -> io::Result<()>;
    fn write_neutral_frame(&mut self, pixels: &[u32], next_row: &mut usize) -> io::Result<()>;
    fn unblank_display(&mut self) -> io::Result<()>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ClearFrameOutcome {
    NeutralFrameWritten,
    DisplayBlanked,
}

pub(super) fn clear_frame_with_fallback(
    output: &mut impl ClearFrameOutput,
    pixels: &[u32],
    next_row: &mut usize,
) -> io::Result<ClearFrameOutcome> {
    let mut display_blanked = output.blank_display().is_ok();
    let mut last_error = None;
    for _ in 0..CLEAR_FRAME_RETRIES {
        match output.write_neutral_frame(pixels, next_row) {
            Ok(()) => {
                // If unblanking fails, the written neutral frame is already
                // in the framebuffer and the device remains blanked.
                if display_blanked {
                    let _ = output.unblank_display();
                }
                *next_row = 0;
                return Ok(ClearFrameOutcome::NeutralFrameWritten);
            }
            Err(error) => {
                last_error = Some(error);
                if !display_blanked && output.blank_display().is_ok() {
                    display_blanked = true;
                }
            }
        }
    }
    if display_blanked {
        // A confirmed hardware blank is sufficient to hide every old pixel.
        // Any later visible frame starts from row zero and resets this cursor.
        *next_row = 0;
        Ok(ClearFrameOutcome::DisplayBlanked)
    } else {
        Err(last_error.unwrap_or_else(|| io::Error::other("neutral frame was not written")))
    }
}

/// Write rows from the first row not confirmed complete. The failed row is
/// returned unchanged so a caller can retry it from its beginning.
pub(super) fn write_rows_from(
    device_height: usize,
    start_row: usize,
    mut write_row: impl FnMut(usize) -> io::Result<()>,
) -> Result<usize, (usize, io::Error)> {
    if start_row > device_height {
        return Err((
            start_row,
            io::Error::new(io::ErrorKind::InvalidInput, "framebuffer row out of range"),
        ));
    }
    for row in start_row..device_height {
        if let Err(error) = write_row(row) {
            return Err((row, error));
        }
    }
    Ok(device_height)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct SlowUnblankedOutput {
        rows: usize,
        rows_per_slice: usize,
        starts: Vec<usize>,
        completed_rows: Vec<usize>,
        old_pixels_remain: Vec<bool>,
    }

    impl ClearFrameOutput for SlowUnblankedOutput {
        fn blank_display(&mut self) -> io::Result<()> {
            Err(io::Error::from(io::ErrorKind::Unsupported))
        }

        fn write_neutral_frame(&mut self, _pixels: &[u32], next_row: &mut usize) -> io::Result<()> {
            self.starts.push(*next_row);
            let end = (*next_row + self.rows_per_slice).min(self.rows);
            for row in *next_row..end {
                self.completed_rows.push(row);
                self.old_pixels_remain[row] = false;
            }
            *next_row = end;
            if end == self.rows {
                Ok(())
            } else {
                Err(io::Error::from(io::ErrorKind::TimedOut))
            }
        }

        fn unblank_display(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn slow_unblanked_clear_resumes_at_the_first_unwritten_row() {
        let mut output = SlowUnblankedOutput {
            rows: 8,
            rows_per_slice: 2,
            starts: Vec::new(),
            completed_rows: Vec::new(),
            old_pixels_remain: vec![true; 8],
        };
        let mut next_row = 0;

        let first = clear_frame_with_fallback(&mut output, &[0; 1], &mut next_row);
        assert_eq!(first.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert_eq!(next_row, 6);
        assert_eq!(output.starts, [0, 2, 4]);
        assert_eq!(output.completed_rows, [0, 1, 2, 3, 4, 5]);
        assert_eq!(
            output.old_pixels_remain,
            [false, false, false, false, false, false, true, true]
        );

        let second = clear_frame_with_fallback(&mut output, &[0; 1], &mut next_row).unwrap();
        assert_eq!(second, ClearFrameOutcome::NeutralFrameWritten);
        assert_eq!(output.starts, [0, 2, 4, 6]);
        assert_eq!(output.completed_rows, (0..8).collect::<Vec<_>>());
        assert!(output.old_pixels_remain.iter().all(|remain| !remain));
        assert_eq!(next_row, 0);
    }

    #[test]
    fn row_writer_resumes_at_the_incomplete_row() {
        let stride = 4_104;
        let mut offsets = Vec::new();
        let (row, error) = write_rows_from(5, 0, |row| {
            offsets.push(row * stride);
            if row == 2 {
                Err(io::Error::from(io::ErrorKind::TimedOut))
            } else {
                Ok(())
            }
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert_eq!(row, 2);

        let completed = write_rows_from(5, row, |row| {
            offsets.push(row * stride);
            Ok(())
        })
        .unwrap();
        assert_eq!(completed, 5);
        assert_eq!(
            offsets,
            [0, stride, stride * 2, stride * 2, stride * 3, stride * 4]
        );
    }
}
