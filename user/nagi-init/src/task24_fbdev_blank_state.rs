//! Cached fbdev blank-state transitions, kept unknown until an ioctl succeeds.

use std::io;

pub(super) const FB_BLANK_UNBLANK: i32 = 0;
pub(super) const FB_BLANK_NORMAL: i32 = 1;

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
}
