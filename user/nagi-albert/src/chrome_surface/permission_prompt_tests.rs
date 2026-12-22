use super::*;
use crate::permission_prompt::{PermissionPromptLabels, MAX_PROMPT_ORIGIN_BYTES};
use nagi_localization::Locale;

const LONG_ORIGIN: &str = "https://meeting-notifications.accounts.region-7.example.com:8443";

fn draw(
    width: u32,
    height: u32,
    origin: &str,
    feature: &str,
    locale: Locale,
) -> Result<Vec<u8>, ChromeRenderError> {
    let mut frame = vec![0; (width * height * 4) as usize];
    let view = PermissionPromptView {
        origin,
        feature,
        labels: PermissionPromptLabels::for_locale(locale),
        focused: PermissionPromptAction::Cancel,
    };
    render_permission_prompt(&mut frame, width, height, width as usize * 4, &view)?;
    Ok(frame)
}

/// Every place where exactly `text` is drawn on the prompt card.
fn places(frame: &[u8], width: u32, height: u32, text: &str) -> Vec<(u32, u32)> {
    let text_width = text_pixel_width(text);
    if text_width == 0 || text_width > width {
        return Vec::new();
    }
    let stride = text_width as usize * 4;
    let mut wanted =
        [PROMPT_BG[0], PROMPT_BG[1], PROMPT_BG[2], 255].repeat(text_width as usize * 7);
    draw_text(
        &mut wanted,
        text_width,
        7,
        stride,
        0,
        0,
        text,
        PROMPT_TEXT,
        text_width,
    );
    let mut found = Vec::new();
    for y in 0..=height - 7 {
        for x in 0..=width - text_width {
            if (0..7).all(|row| {
                let start = ((y + row) * width + x) as usize * 4;
                let line = row as usize * stride;
                frame[start..start + stride] == wanted[line..line + stride]
            }) {
                found.push((x, y));
            }
        }
    }
    found
}

/// The rows that show all of `text`, in order, one directly after another.
fn rows_showing(frame: &[u8], width: u32, height: u32, text: &str) -> Vec<(u32, u32)> {
    let mut rows: Vec<(u32, u32)> = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let (length, place) = (1..=rest.len())
            .rev()
            .filter(|end| rest.is_char_boundary(*end))
            .find_map(|end| {
                places(frame, width, height, &rest[..end])
                    .into_iter()
                    .find(|(x, y)| rows.last().is_none_or(|last| *x == last.0 && *y > last.1))
                    .map(|place| (end, place))
            })
            .unwrap_or_else(|| panic!("{rest:?} of {text:?} is not on the prompt"));
        rows.push(place);
        rest = rest[length..].trim_start();
    }
    rows
}

#[test]
fn a_long_site_name_is_shown_in_full_instead_of_losing_the_prompt() {
    for locale in [Locale::EnUs, Locale::JaJp] {
        let frame = draw(320, 200, LONG_ORIGIN, "Camera", locale).unwrap();
        let site = rows_showing(&frame, 320, 200, LONG_ORIGIN);
        assert_eq!(site.len(), 2);
        let feature = rows_showing(&frame, 320, 200, "Camera");
        assert!(feature[0].1 >= site[1].1 + 9, "the site covers the feature");
    }
}

#[test]
fn a_narrow_prompt_shows_the_whole_name_of_every_feature() {
    use crate::permissions::PermissionKind;
    let kinds = [
        PermissionKind::ClipboardWrite,
        PermissionKind::Push,
        PermissionKind::DeviceInfo,
        PermissionKind::PersistentStorage,
        PermissionKind::ScreenWakeLock,
        PermissionKind::Gamepad,
    ];
    for locale in [Locale::EnUs, Locale::JaJp] {
        for kind in kinds {
            let feature = PermissionPromptLabels::feature_name(locale, kind);
            let frame = draw(208, 128, "https://a.example", feature, locale).unwrap();
            let rows = rows_showing(&frame, 208, 128, feature);
            let buttons = PromptLayout::new(208, 128).unwrap().buttons_y;
            assert!(rows.iter().all(|(_, y)| y + 7 < buttons));
        }
    }
}

#[test]
fn the_prompt_refuses_a_site_name_it_cannot_show_in_full() {
    // Too long for the rows above the buttons.
    let tall = format!("https://{}.example", "a".repeat(200));
    assert_eq!(
        draw(320, 200, &tall, "Camera", Locale::EnUs),
        Err(ChromeRenderError::TextTooWide)
    );
    // Short enough on screen, but past the bound on displayed site names.
    let cut = "あ".repeat(MAX_PROMPT_ORIGIN_BYTES / 3 + 1);
    assert_eq!(
        draw(320, 200, &cut, "Camera", Locale::EnUs),
        Err(ChromeRenderError::TextTooWide)
    );
}

#[test]
fn site_names_that_fit_are_drawn_clear_of_the_buttons_and_longer_ones_refused() {
    // Rows a site name may take next to "Camera" and "Push notifications".
    for (width, height, site_rows) in [
        (208, 128, [3, 2]),
        (240, 160, [5, 5]),
        (320, 200, [5, 5]),
        (640, 480, [5, 5]),
    ] {
        let layout = PromptLayout::new(width, height).unwrap();
        let (card_x, card_y, card_width, _) = layout.card;
        let right = card_x + card_width;
        let row = ((card_width - 70) / glyph_metrics('m').2) as usize;
        for (feature, most) in ["Camera", "Push notifications"].into_iter().zip(site_rows) {
            let too_long = "m".repeat(most * row + 1);
            assert_eq!(
                draw(width, height, &too_long, feature, Locale::EnUs),
                Err(ChromeRenderError::TextTooWide)
            );
            for rows in 1..=most {
                let origin = "m".repeat(rows * row);
                let frame = draw(width, height, &origin, feature, Locale::EnUs).unwrap();
                assert_eq!(rows_showing(&frame, width, height, &origin).len(), rows);
                let ink = |x: u32, y: u32| {
                    let at = ((y * width + x) * 4) as usize;
                    frame[at..at + 3] == PROMPT_TEXT
                };
                let above_ring = layout.buttons_y - 3;
                assert!((card_x..right).all(|x| !ink(x, above_ring)));
                assert!((card_y + 1..=above_ring).all(|y| (right - 8..right).all(|x| !ink(x, y))));
            }
        }
    }
}

#[test]
fn the_focused_button_and_only_that_button_has_a_ring() {
    for (width, height) in [(208, 128), (320, 200)] {
        let layout = PromptLayout::new(width, height).unwrap();
        for focused in PROMPT_ACTIONS {
            let mut frame = vec![0; (width * height * 4) as usize];
            let view = PermissionPromptView {
                origin: "https://a.example",
                feature: "Camera",
                labels: PermissionPromptLabels::for_locale(Locale::EnUs),
                focused,
            };
            render_permission_prompt(&mut frame, width, height, width as usize * 4, &view).unwrap();
            for (slot, action) in PROMPT_ACTIONS.into_iter().enumerate() {
                let x = layout.buttons_x
                    + slot as u32 * (layout.button_width + layout.button_gap)
                    + layout.button_width / 2;
                for y in [layout.buttons_y - 2, layout.buttons_bottom + 1] {
                    let at = ((y * width + x) * 4) as usize;
                    assert_eq!(frame[at..at + 3] == PROMPT_TEXT, action == focused);
                }
                // The ring belongs to the button a click there would choose.
                assert_eq!(
                    crate::permission_prompt::action_at(width, height, x, layout.buttons_y),
                    Some(action)
                );
            }
        }
    }
}
