//! Why PID 1 stopped before anyone could sign in, and the screen that says so.
//!
//! This only reports a stop that already happened. Nothing here decides
//! whether to stop, retries a step, writes to Data or reads the keyboard.

use crate::ui::{Painter, Rect};
use nagi_localization::{text, Locale};
use nagi_ui::{color, ColorRole, ThemeMode};

/// ext4 never hands out its internal reserve, not even to root: one fiftieth
/// of the filesystem, at most 4096 clusters.
const EXT4_RESERVE_LIMIT: u64 = 4096;
/// `f_blocks` leaves out ext4's own metadata, so one fiftieth of it would
/// understate the reserve. The metadata stays well under a tenth.
const EXT4_RESERVE_DIVISOR: u64 = 45;
/// One start appends a few journal records and replaces small Identity files.
const START_BLOCKS: u64 = 64;

/// Free space on Data, in filesystem blocks, read after the stop.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct DataSpace {
    pub(super) blocks: u64,
    pub(super) free: u64,
}

impl DataSpace {
    fn is_full(self) -> bool {
        let reserve = (self.blocks / EXT4_RESERVE_DIVISOR).min(EXT4_RESERVE_LIMIT);
        self.free < reserve + START_BLOCKS
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum StartupStop {
    DataFull,
    PreviousStartUnconfirmed,
    Other,
}

impl StartupStop {
    /// A full Data volume also leaves the previous start unconfirmed, and
    /// space is the part a person can act on, so it is reported first.
    pub(super) fn classify(space: Option<DataSpace>, previous_start_unconfirmed: bool) -> Self {
        if space.is_some_and(DataSpace::is_full) {
            Self::DataFull
        } else if previous_start_unconfirmed {
            Self::PreviousStartUnconfirmed
        } else {
            Self::Other
        }
    }

    /// Stable value for the serial log.
    pub(super) const fn code(self) -> &'static str {
        match self {
            Self::DataFull => "data_full",
            Self::PreviousStartUnconfirmed => "previous_start_unconfirmed",
            Self::Other => "other",
        }
    }

    const fn message_keys(self) -> [&'static str; 2] {
        match self {
            Self::DataFull => ["startup.stop.data_full", "startup.stop.data_full.next"],
            Self::PreviousStartUnconfirmed => {
                ["startup.stop.previous_unconfirmed", "startup.stop.next"]
            }
            Self::Other => ["startup.stop.other", "startup.stop.next"],
        }
    }

    /// The saved language is not readable this early, so both are shown.
    pub(super) fn render(self, painter: &mut Painter<'_>) {
        let pixel = |role| color(ThemeMode::Light, role).to_pixel();
        painter.fill(Rect::new(0, 0, 320, 200), pixel(ColorRole::Canvas));
        for (panel, locale) in PANELS {
            painter.fill(panel, pixel(ColorRole::Surface));
            painter.frame(panel, pixel(ColorRole::BorderStrong));
            painter.fill(
                Rect::new(panel.x + 1, panel.y + 1, panel.width - 2, 16),
                pixel(ColorRole::Accent),
            );
            let mut line = |offset, key, role| {
                painter.text(
                    panel.x + TEXT_INSET,
                    panel.y + offset,
                    text(locale, key).as_bytes(),
                    pixel(role),
                );
            };
            let [reason, next] = self.message_keys();
            line(5, "startup.stop.title", ColorRole::TextOnAccent);
            line(28, reason, ColorRole::TextPrimary);
            line(48, next, ColorRole::TextPrimary);
        }
    }
}

const TEXT_INSET: i32 = 8;
/// Draw the first screen that replaces the stop message. The reason stays until
/// that succeeds, so a failure before it still has something to show.
pub(super) fn hand_over_display<T, E>(
    stop: &mut Option<StartupStop>,
    draw: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    let drawn = draw()?;
    *stop = None;
    Ok(drawn)
}

const PANELS: [(Rect, Locale); 2] = [
    (Rect::new(6, 22, 308, 70), Locale::EnUs),
    (Rect::new(6, 108, 308, 70), Locale::JaJp),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::font::advance_for_char;

    const ALL: [StartupStop; 3] = [
        StartupStop::DataFull,
        StartupStop::PreviousStartUnconfirmed,
        StartupStop::Other,
    ];

    fn frame(stop: StartupStop) -> Vec<u32> {
        let mut pixels = vec![0; 320 * 200];
        stop.render(&mut Painter::new(&mut pixels));
        pixels
    }

    #[test]
    fn free_space_inside_the_ext4_reserve_is_reported_as_full() {
        // The #1119 image: 32768 blocks, of which a little under 31000 are
        // left after metadata. Starts stopped at 650 free blocks or fewer.
        let image = |free| DataSpace {
            blocks: 31_000,
            free,
        };
        for free in [0, 1, 650] {
            assert_eq!(
                StartupStop::classify(Some(image(free)), true),
                StartupStop::DataFull
            );
        }
        // The reserve stops growing at 4096 blocks on a large volume.
        let large = |free| DataSpace {
            blocks: 100_000_000,
            free,
        };
        assert_eq!(
            StartupStop::classify(Some(large(4_096)), false),
            StartupStop::DataFull
        );
        assert_eq!(
            StartupStop::classify(Some(large(4_200)), false),
            StartupStop::Other
        );
    }

    #[test]
    fn a_stop_with_enough_space_names_the_previous_start_only_when_that_failed() {
        let roomy = Some(DataSpace {
            blocks: 31_000,
            free: 20_000,
        });
        for space in [roomy, None] {
            assert_eq!(
                StartupStop::classify(space, true),
                StartupStop::PreviousStartUnconfirmed
            );
            assert_eq!(StartupStop::classify(space, false), StartupStop::Other);
        }
    }

    #[test]
    fn the_reason_is_kept_until_the_next_screen_was_drawn() {
        let mut stop = Some(StartupStop::Other);
        assert_eq!(hand_over_display(&mut stop, || Err::<(), _>(5)), Err(5));
        assert_eq!(stop, Some(StartupStop::Other));
        assert_eq!(hand_over_display(&mut stop, || Ok::<_, ()>(7)), Ok(7));
        assert_eq!(stop, None);
    }

    #[test]
    fn every_message_exists_and_fits_its_panel_in_both_languages() {
        for (panel, locale) in PANELS {
            for key in ALL
                .into_iter()
                .flat_map(StartupStop::message_keys)
                .chain(["startup.stop.title"])
            {
                let value = text(locale, key);
                assert_ne!(value, text(locale, "no.such.key"), "{key}");
                let width: i32 = value.chars().map(advance_for_char).sum();
                assert!(
                    width <= panel.width - 2 * TEXT_INSET,
                    "{key} is {width} pixels wide"
                );
            }
        }
    }

    #[test]
    fn each_reason_draws_its_own_text_in_both_panels() {
        let frames = ALL.map(frame);
        for (index, stop) in ALL.into_iter().enumerate() {
            for other in index + 1..ALL.len() {
                for (panel, locale) in PANELS {
                    let rows = panel.y as usize * 320..(panel.y + panel.height) as usize * 320;
                    assert_ne!(
                        frames[index][rows.clone()],
                        frames[other][rows],
                        "{stop:?} and {:?} look the same in {locale:?}",
                        ALL[other]
                    );
                }
            }
        }
    }
}
