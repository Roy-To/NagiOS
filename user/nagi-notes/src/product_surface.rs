//! Minimal product Notes surface while its canonical storage provider is not
//! connected. This path never opens HostPreviewStore or InMemoryNoteStore.

use std::{io, os::unix::net::UnixStream};

use nagi_abi::{INPUT_KEY_ENTER, INPUT_KEY_ESCAPE};
use nagi_desktop_surface_contract::{SurfaceInputEvent, SurfaceInputKind, MAX_FRAME_BYTES};
use nagi_ui::{color, ColorRole, ThemeMode, TypeRole};

use crate::{
    surface::{NotesRgbaFrame, NotesSurfaceAdapter, NotesSurfaceError},
    Locale, Localizer,
};

const DEFAULT_WIDTH: u16 = 640;
const DEFAULT_HEIGHT: u16 = 480;
const LIGHT_THEME: ThemeMode = ThemeMode::Light;

/// Runs the product-only, read-only Notes surface over the C3-inherited
/// Desktop channel. Until the canonical Notes provider is connected, Enter
/// reports a rejected save and never invokes a store.
pub fn run_product_surface_session(stream: UnixStream, locale: Locale) -> io::Result<()> {
    let mut adapter = NotesSurfaceAdapter::from_inherited_stream(stream).map_err(surface_error)?;
    let ready = adapter.initialize().map_err(surface_error)?;
    let mut canvas = NotesProductCanvas::for_assignment(ready.max_width, ready.max_height)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "empty Notes surface bounds"))?;
    let (mut presenter, mut input, cancel) = adapter.into_split().map_err(surface_error)?;
    let mut view = NotesProductView::new(locale);

    let result = drive_surface(&mut view, &mut canvas, &mut presenter, &mut input);
    let cancel_result = cancel.cancel().map_err(surface_error);
    result.and(cancel_result)
}

fn drive_surface(
    view: &mut NotesProductView,
    canvas: &mut NotesProductCanvas,
    presenter: &mut crate::surface::NotesSurfaceFrameWriter,
    input: &mut crate::surface::NotesSurfaceInputReceiver,
) -> io::Result<()> {
    view.render_and_present(canvas, presenter)?;
    loop {
        let Some(event) = input.receive_input_event().map_err(surface_error)? else {
            return Ok(());
        };
        match view.apply_input(event) {
            ProductInputOutcome::Close => return Ok(()),
            ProductInputOutcome::SaveRejected => view.render_and_present(canvas, presenter)?,
            ProductInputOutcome::Unchanged => {}
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ProductInputOutcome {
    Close,
    SaveRejected,
    Unchanged,
}

struct NotesProductView {
    localizer: Localizer,
    save_rejected: bool,
}

impl NotesProductView {
    fn new(locale: Locale) -> Self {
        Self {
            localizer: Localizer::new(locale),
            save_rejected: false,
        }
    }

    fn apply_input(&mut self, event: SurfaceInputEvent) -> ProductInputOutcome {
        let SurfaceInputKind::Key {
            code,
            pressed: true,
        } = event.kind
        else {
            return ProductInputOutcome::Unchanged;
        };
        match code {
            INPUT_KEY_ESCAPE => ProductInputOutcome::Close,
            INPUT_KEY_ENTER => {
                // The product storage provider is deliberately absent here.
                // A rejected action cannot reach either preview or memory stores.
                self.save_rejected = true;
                ProductInputOutcome::SaveRejected
            }
            _ => ProductInputOutcome::Unchanged,
        }
    }

    fn render_and_present(
        &self,
        canvas: &mut NotesProductCanvas,
        presenter: &mut crate::surface::NotesSurfaceFrameWriter,
    ) -> io::Result<()> {
        canvas.render(self);
        presenter
            .present_frame(NotesRgbaFrame {
                width: canvas.width,
                height: canvas.height,
                pixels: &canvas.pixels,
            })
            .map(|_| ())
            .map_err(surface_error)
    }
}

struct NotesProductCanvas {
    width: u16,
    height: u16,
    pixels: Vec<u8>,
}

impl NotesProductCanvas {
    fn for_assignment(max_width: u16, max_height: u16) -> Option<Self> {
        let width = max_width.min(DEFAULT_WIDTH);
        let height = max_height.min(DEFAULT_HEIGHT);
        let byte_len = usize::from(width)
            .checked_mul(usize::from(height))?
            .checked_mul(4)?;
        if width == 0 || height == 0 || byte_len > MAX_FRAME_BYTES {
            return None;
        }
        Some(Self {
            width,
            height,
            pixels: vec![0; byte_len],
        })
    }

    fn render(&mut self, view: &NotesProductView) {
        let width = i32::from(self.width);
        let height = i32::from(self.height);
        let margin = (width.min(height) / 16).clamp(8, 24);
        let background = rgba(color(LIGHT_THEME, ColorRole::Canvas));
        self.fill_rect(0, 0, width, height, background);

        let title_tokens = nagi_ui::typography(TypeRole::Title);
        let title_scale = if title_tokens.size_px >= 20 && width >= 360 {
            2
        } else {
            1
        };
        self.draw_text(
            margin,
            margin,
            view.localizer.text("product.surface_title"),
            title_scale,
            rgba(color(LIGHT_THEME, ColorRole::TextPrimary)),
        );

        let card_y = margin + 36;
        let card_width = (width - margin * 2).max(0);
        let card_height = (height - card_y - margin).max(0);
        if card_width > 0 && card_height > 0 {
            self.fill_rect(
                margin,
                card_y,
                card_width,
                card_height,
                rgba(color(LIGHT_THEME, ColorRole::Surface)),
            );
            self.frame_rect(
                margin,
                card_y,
                card_width,
                card_height,
                rgba(color(LIGHT_THEME, ColorRole::Border)),
            );

            let line_x = margin + 16;
            let first_y = card_y + 20;
            self.draw_text(
                line_x,
                first_y,
                view.localizer.text("product.storage_notice"),
                1,
                rgba(color(LIGHT_THEME, ColorRole::Warning)),
            );
            self.draw_text(
                line_x,
                first_y + 20,
                view.localizer.text("product.storage_detail"),
                1,
                rgba(color(LIGHT_THEME, ColorRole::TextSecondary)),
            );
            let footer_y = (card_y + card_height - 34).max(first_y + 42);
            if view.save_rejected {
                self.draw_text(
                    line_x,
                    footer_y - 20,
                    view.localizer.text("product.save_rejected"),
                    1,
                    rgba(color(LIGHT_THEME, ColorRole::Danger)),
                );
            }
            self.draw_text(
                line_x,
                footer_y,
                view.localizer.text("product.save_hint"),
                1,
                rgba(color(LIGHT_THEME, ColorRole::TextDisabled)),
            );
            self.draw_text(
                line_x,
                footer_y + 16,
                view.localizer.text("product.close_hint"),
                1,
                rgba(color(LIGHT_THEME, ColorRole::TextSecondary)),
            );
        }
    }

    fn fill_rect(&mut self, x: i32, y: i32, width: i32, height: i32, color: [u8; 4]) {
        let left = x.max(0).min(i32::from(self.width));
        let top = y.max(0).min(i32::from(self.height));
        let right = x.saturating_add(width).max(0).min(i32::from(self.width));
        let bottom = y.saturating_add(height).max(0).min(i32::from(self.height));
        for pixel_y in top..bottom {
            for pixel_x in left..right {
                self.paint_pixel(pixel_x, pixel_y, color);
            }
        }
    }

    fn frame_rect(&mut self, x: i32, y: i32, width: i32, height: i32, color: [u8; 4]) {
        if width <= 0 || height <= 0 {
            return;
        }
        self.fill_rect(x, y, width, 1, color);
        self.fill_rect(x, y + height - 1, width, 1, color);
        self.fill_rect(x, y, 1, height, color);
        self.fill_rect(x + width - 1, y, 1, height, color);
    }

    fn draw_text(&mut self, x: i32, y: i32, text: &str, scale: i32, color: [u8; 4]) {
        if scale <= 0 {
            return;
        }
        let mut cursor = x;
        for character in text.chars() {
            let glyph = glyph(character);
            for (row_index, row) in glyph
                .rows
                .iter()
                .enumerate()
                .take(usize::from(glyph.height))
            {
                for column in 0..glyph.width {
                    let mask = 1_u16 << (glyph.width - 1 - column);
                    if row & mask == 0 {
                        continue;
                    }
                    self.fill_rect(
                        cursor + i32::from(column) * scale,
                        y + row_index as i32 * scale,
                        scale,
                        scale,
                        color,
                    );
                }
            }
            cursor = cursor.saturating_add(i32::from(glyph.advance) * scale);
            if cursor >= i32::from(self.width) {
                break;
            }
        }
    }

    fn paint_pixel(&mut self, x: i32, y: i32, color: [u8; 4]) {
        if x < 0 || y < 0 || x >= i32::from(self.width) || y >= i32::from(self.height) {
            return;
        }
        let offset = (y as usize * usize::from(self.width) + x as usize) * 4;
        self.pixels[offset..offset + 4].copy_from_slice(&color);
    }
}

#[derive(Clone, Copy)]
struct Glyph {
    rows: [u16; 9],
    width: u16,
    height: u16,
    advance: u16,
}

#[path = "../../nagi-init/src/font_japanese_generated.rs"]
mod generated_font;

fn glyph(character: char) -> Glyph {
    lookup_glyph(character).unwrap_or(Glyph {
        rows: [0x1f, 0x11, 0x15, 0x11, 0x15, 0x11, 0x1f, 0, 0],
        width: 5,
        height: 7,
        advance: 7,
    })
}

fn lookup_glyph(character: char) -> Option<Glyph> {
    if character.is_ascii() {
        let byte = character as u8;
        if let Ok(index) =
            generated_font::ASCII_FALLBACK_GLYPHS.binary_search_by_key(&byte, |(value, _)| *value)
        {
            let bitmap = generated_font::ASCII_FALLBACK_GLYPHS[index].1;
            return Some(Glyph {
                rows: std::array::from_fn(|row| bitmap.get(row).copied().unwrap_or(0).into()),
                width: 6,
                height: 7,
                advance: 7,
            });
        }
    } else if let Ok(index) = generated_font::JAPANESE_GLYPHS
        .binary_search_by_key(&(character as u32), |(value, _)| *value)
    {
        return Some(Glyph {
            rows: generated_font::JAPANESE_GLYPHS[index].1,
            width: 9,
            height: 9,
            advance: 10,
        });
    }
    None
}

fn rgba(color: nagi_ui::Color) -> [u8; 4] {
    [color.red, color.green, color.blue, color.alpha]
}

fn surface_error(error: NotesSurfaceError) -> io::Error {
    io::Error::other(format!("Notes product surface failed: {error:?}"))
}

#[cfg(test)]
mod tests {
    use super::{glyph, lookup_glyph, NotesProductCanvas, NotesProductView, ProductInputOutcome};
    use crate::{surface::PRODUCT_NOTES_APP_ID, Locale};
    use nagi_abi::{INPUT_KEY_ENTER, INPUT_KEY_ESCAPE};
    use nagi_desktop_surface_contract::{
        InputSecurityMode, SurfaceClientConfig, SurfaceInputEvent, SurfaceInputKind,
        SurfaceOwnerBinding, SurfaceReady, SurfaceServer,
    };
    use std::{os::unix::net::UnixStream, thread};

    fn key(code: u16, pressed: bool) -> SurfaceInputEvent {
        SurfaceInputEvent {
            surface_id: 1,
            surface_generation: 1,
            focus_generation: 1,
            sequence: 1,
            kind: SurfaceInputKind::Key { code, pressed },
        }
    }

    fn next_committed_frame(server: &mut SurfaceServer) -> Vec<u8> {
        loop {
            match server.receive_frame().unwrap() {
                Some(true) => return server.presented_frame().unwrap().pixels.to_vec(),
                Some(false) => {}
                None => panic!("product Notes closed before committing its frame"),
            }
        }
    }

    #[test]
    fn product_save_input_is_rejected_and_escape_closes() {
        let mut view = NotesProductView::new(Locale::JaJp);
        assert_eq!(
            view.apply_input(key(INPUT_KEY_ENTER, true)),
            ProductInputOutcome::SaveRejected
        );
        assert!(view.save_rejected);
        assert_eq!(
            view.apply_input(key(INPUT_KEY_ESCAPE, false)),
            ProductInputOutcome::Unchanged
        );
        assert_eq!(
            view.apply_input(key(INPUT_KEY_ESCAPE, true)),
            ProductInputOutcome::Close
        );
    }

    #[test]
    fn localized_product_screen_renders_japanese_storage_state() {
        let mut view = NotesProductView::new(Locale::JaJp);
        let mut canvas = NotesProductCanvas::for_assignment(480, 300).unwrap();
        canvas.render(&view);
        let before = canvas.pixels.clone();
        view.save_rejected = true;
        canvas.render(&view);
        assert_ne!(canvas.pixels, before);
        assert_eq!(glyph('保').width, 9);
        for text in [
            "ノート",
            "保存先は未接続です",
            "ノートは保存できません",
            "保存を拒否しました 保存先を利用できません",
            "Esc: 閉じる",
        ] {
            assert!(
                text.chars()
                    .filter(|character| !character.is_ascii())
                    .all(|character| lookup_glyph(character).is_some()),
                "missing Japanese glyph in {text}"
            );
        }
        assert!(canvas
            .pixels
            .chunks_exact(4)
            .any(|pixel| pixel != [0, 0, 0, 0]));
    }

    #[test]
    fn product_manifest_uses_surface_identity_without_storage_grants() {
        let manifest = nagi_package::PackageManifest::parse(include_bytes!(
            "../../nagi-init/manifests/org.nagi.notes.manifest"
        ))
        .unwrap();
        assert_eq!(manifest.id(), b"org.nagi.notes");
        assert_eq!(manifest.name(), b"Nagi Notes");
        assert_eq!(manifest.entry(), b"notes.elf");
        assert_eq!(manifest.app_id(), PRODUCT_NOTES_APP_ID);
        assert_eq!(manifest.supports_surfaces(), 0b101);
        assert_eq!(manifest.grants().next(), None);
    }

    #[test]
    fn product_session_presents_on_assigned_surface_rejects_save_and_closes() {
        let (app_stream, desktop_stream) = UnixStream::pair().unwrap();
        let assignment = SurfaceReady {
            surface_id: 3,
            surface_generation: 7,
            max_width: 480,
            max_height: 300,
        };
        let owner = SurfaceOwnerBinding::new(
            "notes-product-host-fixture",
            42,
            9,
            assignment.surface_id,
            assignment.surface_generation,
        )
        .unwrap();
        let config = SurfaceClientConfig {
            app_id: PRODUCT_NOTES_APP_ID,
            desktop_id: nagi_model::AppId::from_identifier(b"org.nagi.desktop"),
            correlation_id: assignment.correlation_id(),
        };
        let mut server = SurfaceServer::new(desktop_stream, owner, config, assignment).unwrap();
        server.initialize().unwrap();
        server.focus(1).unwrap();

        let client =
            thread::spawn(move || super::run_product_surface_session(app_stream, Locale::JaJp));
        let initial_frame = next_committed_frame(&mut server);
        assert!(server
            .dispatch_input(
                InputSecurityMode::Ordinary,
                SurfaceInputKind::Key {
                    code: INPUT_KEY_ENTER,
                    pressed: true,
                },
            )
            .unwrap());
        let rejected_save_frame = next_committed_frame(&mut server);
        assert_ne!(rejected_save_frame, initial_frame);
        assert!(server
            .dispatch_input(
                InputSecurityMode::Ordinary,
                SurfaceInputKind::Key {
                    code: INPUT_KEY_ESCAPE,
                    pressed: true,
                },
            )
            .unwrap());
        assert!(client.join().unwrap().is_ok());
    }
}
