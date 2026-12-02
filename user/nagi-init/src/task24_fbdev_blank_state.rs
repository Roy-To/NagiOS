//! Cached fbdev blank-state transitions, kept unknown until an ioctl succeeds.

use std::io;

pub(super) const FB_BLANK_UNBLANK: i32 = 0;
pub(super) const FB_BLANK_NORMAL: i32 = 1;

/// After a frame write, request unblank. Some fbdev drivers have no blank
/// callback and report `EINVAL` for `FBIOBLANK`; others report `Unsupported`.
/// With unknown state, those errors show blank control is unavailable, not
/// that this owner has learned the hardware state, so keep `None`. Once this
/// owner has confirmed a blank transition, any failed unblank remains an error
/// so callers cannot unlock into a known-blank display.
pub(super) fn unblank_after_frame(
    display_blanked: &mut Option<bool>,
    set_blank_level: impl FnOnce(i32) -> io::Result<()>,
) -> io::Result<()> {
    let state_was_unknown = display_blanked.is_none();
    match transition_display_blank_state(display_blanked, false, set_blank_level) {
        Err(error)
            if state_was_unknown
                && matches!(
                    error.kind(),
                    io::ErrorKind::InvalidInput | io::ErrorKind::Unsupported
                ) =>
        {
            Ok(())
        }
        result => result,
    }
}

pub(super) fn transition_display_blank_state(
    display_blanked: &mut Option<bool>,
    blanked: bool,
    set_blank_level: impl FnOnce(i32) -> io::Result<()>,
) -> io::Result<()> {
    if *display_blanked == Some(blanked) {
        return Ok(());
    }
    let level = if blanked {
        FB_BLANK_NORMAL
    } else {
        FB_BLANK_UNBLANK
    };
    set_blank_level(level)?;
    *display_blanked = Some(blanked);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_unknown_state_forces_unblank_and_failed_ioctl_is_retried() {
        let mut state = None;
        let mut levels = Vec::new();
        transition_display_blank_state(&mut state, false, |level| {
            levels.push(level);
            Ok(())
        })
        .unwrap();
        assert_eq!(levels, [FB_BLANK_UNBLANK]);
        assert_eq!(state, Some(false));

        transition_display_blank_state(&mut state, false, |level| {
            levels.push(level);
            Ok(())
        })
        .unwrap();
        assert_eq!(levels, [FB_BLANK_UNBLANK]);

        let mut unknown = None;
        let mut attempts = 0;
        let failed = transition_display_blank_state(&mut unknown, true, |_| {
            attempts += 1;
            Err(io::Error::from(io::ErrorKind::Unsupported))
        });
        assert_eq!(failed.unwrap_err().kind(), io::ErrorKind::Unsupported);
        assert_eq!(unknown, None);

        transition_display_blank_state(&mut unknown, true, |_| {
            attempts += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(attempts, 2);
        assert_eq!(unknown, Some(true));
    }

    #[test]
    fn unsupported_initial_unblank_is_nonfatal_without_claiming_hardware_state() {
        for error in [
            io::Error::from(io::ErrorKind::Unsupported),
            io::Error::from(io::ErrorKind::InvalidInput),
        ] {
            let mut state = None;
            let mut levels = Vec::new();
            unblank_after_frame(&mut state, |level| {
                levels.push(level);
                Err(io::Error::new(error.kind(), "blank control unavailable"))
            })
            .unwrap();
            assert_eq!(levels, [FB_BLANK_UNBLANK]);
            assert_eq!(state, None);
        }
    }

    #[test]
    fn unsupported_unblank_after_confirmed_blank_remains_fail_closed() {
        for kind in [io::ErrorKind::Unsupported, io::ErrorKind::InvalidInput] {
            let mut state = Some(true);
            let mut called = false;
            let result = unblank_after_frame(&mut state, |_| {
                called = true;
                Err(io::Error::from(kind))
            });
            assert!(called);
            assert_eq!(result.unwrap_err().kind(), kind);
            assert_eq!(state, Some(true));
        }
    }

    #[test]
    fn initial_unblank_device_failure_remains_an_error() {
        let mut state = None;
        let result = unblank_after_frame(&mut state, |_| {
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(state, None);
    }
}
