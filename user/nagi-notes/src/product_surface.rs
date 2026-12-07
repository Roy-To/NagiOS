//! Minimal product Notes surface over the canonical NoteStore boundary.
//! Product startup may omit the provider until C3's inherited owner-channel
//! adapter is integrated; that state remains visibly unavailable and fail-closed.

use std::{io, os::unix::net::UnixStream, sync::Arc};

use nagi_abi::{INPUT_KEY_DOWN, INPUT_KEY_ENTER, INPUT_KEY_ESCAPE, INPUT_KEY_UP};
use nagi_desktop_surface_contract::{SurfaceInputEvent, SurfaceInputKind, MAX_FRAME_BYTES};
use nagi_ui::{color, ColorRole, ThemeMode, TypeRole};

use crate::{
    surface::{NotesRgbaFrame, NotesSurfaceAdapter, NotesSurfaceError},
    Locale, Localizer, NoteDocument, NoteStore, NoteSummary,
};

const DEFAULT_WIDTH: u16 = 640;
const DEFAULT_HEIGHT: u16 = 480;
const LIGHT_THEME: ThemeMode = ThemeMode::Light;

/// Runs the product-only Notes surface over the C3-inherited Desktop channel.
/// Without a canonical provider this stays visibly unavailable and never
/// falls back to either development store.
pub fn run_product_surface_session(stream: UnixStream, locale: Locale) -> io::Result<()> {
    run_product_surface_session_with_store(stream, locale, None)
}

/// Runs the product surface with a caller-owned Notes store. The product
/// entrypoint supplies C3's inherited owner-channel adapter when that API is
/// available in the integrated source; tests can inject a bounded host fixture.
pub fn run_product_surface_session_with_store(
    stream: UnixStream,
    locale: Locale,
    store: Option<Arc<dyn NoteStore>>,
) -> io::Result<()> {
    let mut adapter = NotesSurfaceAdapter::from_inherited_stream(stream).map_err(surface_error)?;
    let ready = adapter.initialize().map_err(surface_error)?;
    let mut canvas = NotesProductCanvas::for_assignment(ready.max_width, ready.max_height)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "empty Notes surface bounds"))?;
    let (mut presenter, mut input, cancel) = adapter.into_split().map_err(surface_error)?;
    let mut view = match store {
        Some(store) => NotesProductView::with_store(locale, store),
        None => NotesProductView::new(locale),
    };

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
            ProductInputOutcome::Refresh | ProductInputOutcome::SaveRejected => {
                view.render_and_present(canvas, presenter)?
            }
            ProductInputOutcome::Unchanged => {}
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ProductInputOutcome {
    Close,
    Refresh,
    SaveRejected,
    Unchanged,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ProductStorageState {
    Unavailable,
    Empty,
    Ready,
}

struct NotesProductView {
    localizer: Localizer,
    store: Option<Arc<dyn NoteStore>>,
    notes: Vec<NoteSummary>,
    selected_index: usize,
    selected_document: Option<NoteDocument>,
    storage_state: ProductStorageState,
    save_rejected: bool,
}

impl NotesProductView {
    fn new(locale: Locale) -> Self {
        Self {
            localizer: Localizer::new(locale),
            store: None,
            notes: Vec::new(),
            selected_index: 0,
            selected_document: None,
            storage_state: ProductStorageState::Unavailable,
            save_rejected: false,
        }
    }

    fn with_store(locale: Locale, store: Arc<dyn NoteStore>) -> Self {
        let mut view = Self::new(locale);
        view.store = Some(store);
        view.reload_notes();
        view
    }

    fn reload_notes(&mut self) {
        self.selected_document = None;
        self.save_rejected = false;
        let Some(store) = self.store.as_ref() else {
            self.storage_state = ProductStorageState::Unavailable;
            return;
        };
        match store.list(false) {
            Ok(notes) => {
                self.notes = notes;
                self.selected_index = 0;
                if self.notes.is_empty() {
                    self.storage_state = ProductStorageState::Empty;
                } else {
                    self.load_selected_revision();
                }
            }
            Err(_) => {
                self.notes.clear();
                self.selected_index = 0;
                self.storage_state = ProductStorageState::Unavailable;
            }
        }
    }

    fn load_selected_revision(&mut self) {
        self.selected_document = None;
        let Some(summary) = self.notes.get(self.selected_index).cloned() else {
            self.storage_state = ProductStorageState::Empty;
            return;
        };
        let Some(store) = self.store.as_ref() else {
            self.storage_state = ProductStorageState::Unavailable;
            return;
        };
        match store.load_revision(summary.id, summary.revision) {
            Ok(Some(note)) if note.id == summary.id && note.revision == summary.revision => {
                self.selected_document = Some(note);
                self.storage_state = ProductStorageState::Ready;
            }
            _ => self.storage_state = ProductStorageState::Unavailable,
        }
    }

    fn move_selection(&mut self, direction: isize) -> ProductInputOutcome {
        if self.storage_state != ProductStorageState::Ready || self.notes.len() < 2 {
            return ProductInputOutcome::Unchanged;
        }
        let count = self.notes.len();
        self.selected_index = if direction < 0 {
            (self.selected_index + count - 1) % count
        } else {
            (self.selected_index + 1) % count
        };
        self.save_rejected = false;
        self.load_selected_revision();
        ProductInputOutcome::Refresh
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
            INPUT_KEY_UP => self.move_selection(-1),
            INPUT_KEY_DOWN => self.move_selection(1),
            INPUT_KEY_ENTER => {
                // Text/IME input is not part of the current Surface contract,
                // so this read-only product view cannot produce a save candidate.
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
            let (notice, detail) = match view.storage_state {
                ProductStorageState::Unavailable => {
                    ("product.storage_notice", "product.storage_detail")
                }
                ProductStorageState::Empty => ("product.empty_notice", "product.empty_detail"),
                ProductStorageState::Ready => {
                    ("product.read_only_notice", "product.read_only_detail")
                }
            };
            self.draw_text(
                line_x,
                first_y,
                view.localizer.text(notice),
                1,
                rgba(color(LIGHT_THEME, ColorRole::Warning)),
            );
            self.draw_wrapped_text(
                line_x,
                first_y + 20,
                view.localizer.text(detail),
                (card_width - 32).max(0),
                2,
                rgba(color(LIGHT_THEME, ColorRole::TextSecondary)),
            );
            if let Some(note) = view.selected_document.as_ref() {
                self.draw_text(
                    line_x,
                    first_y + 42,
                    &note.title,
                    1,
                    rgba(color(LIGHT_THEME, ColorRole::TextPrimary)),
                );
                let position = format!(
                    "{} {}/{} r{}",
                    view.localizer.text("product.note_position"),
                    view.selected_index + 1,
                    view.notes.len(),
                    note.revision
                );
                self.draw_text(
                    line_x,
                    first_y + 62,
                    &position,
                    1,
                    rgba(color(LIGHT_THEME, ColorRole::TextSecondary)),
                );
                let body_y = first_y + 84;
                let body_max_height = (card_y + card_height - 58 - body_y).max(0);
                let body_lines = (body_max_height / 14) as usize;
                self.draw_wrapped_text(
                    line_x,
                    body_y,
                    &note.search_text(),
                    (card_width - 32).max(0),
                    body_lines,
                    rgba(color(LIGHT_THEME, ColorRole::TextPrimary)),
                );
            }
            let footer_y = (card_y + card_height - 50).max(first_y + 42);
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
                view.localizer.text("product.selection_hint"),
                1,
                rgba(color(LIGHT_THEME, ColorRole::TextDisabled)),
            );
            self.draw_text(
                line_x,
                footer_y + 16,
                view.localizer.text("product.save_hint"),
                1,
                rgba(color(LIGHT_THEME, ColorRole::TextSecondary)),
            );
            self.draw_text(
                line_x,
                footer_y + 32,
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
            self.draw_glyph(cursor, y, glyph, scale, color);
            cursor = cursor.saturating_add(i32::from(glyph.advance) * scale);
            if cursor >= i32::from(self.width) {
                break;
            }
        }
    }

    fn draw_wrapped_text(
        &mut self,
        x: i32,
        y: i32,
        text: &str,
        max_width: i32,
        max_lines: usize,
        color: [u8; 4],
    ) {
        if max_width <= 0 || max_lines == 0 {
            return;
        }
        let right = x.saturating_add(max_width);
        let mut cursor_x = x;
        let mut cursor_y = y;
        let mut line = 0;
        for character in text.chars() {
            if character == '\n' {
                line += 1;
                if line >= max_lines {
                    break;
                }
                cursor_x = x;
                cursor_y += 14;
                continue;
            }
            let current = glyph(character);
            let advance = i32::from(current.advance);
            if cursor_x > x && cursor_x.saturating_add(advance) > right {
                line += 1;
                if line >= max_lines {
                    break;
                }
                cursor_x = x;
                cursor_y += 14;
            }
            self.draw_glyph(cursor_x, cursor_y, current, 1, color);
            cursor_x = cursor_x.saturating_add(advance);
        }
    }

    fn draw_glyph(&mut self, x: i32, y: i32, glyph: Glyph, scale: i32, color: [u8; 4]) {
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
                    x + i32::from(column) * scale,
                    y + row_index as i32 * scale,
                    scale,
                    scale,
                    color,
                );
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
        if let Ok(index) = generated_font::APP_SMALL_ASCII_GLYPHS_7X9
            .binary_search_by_key(&byte, |(value, _)| *value)
        {
            return Some(Glyph {
                rows: generated_font::APP_SMALL_ASCII_GLYPHS_7X9[index].1,
                width: 7,
                height: 9,
                advance: 7,
            });
        }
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
    use super::{
        glyph, lookup_glyph, rgba, NotesProductCanvas, NotesProductView, ProductInputOutcome,
        ProductStorageState, LIGHT_THEME,
    };
    use crate::{
        surface::PRODUCT_NOTES_APP_ID, Block, BlockKind, InMemoryNoteStore, Locale, NoteDocument,
        NoteStore, ObjectId, StoreError, Timestamp,
    };
    use nagi_abi::{INPUT_KEY_DOWN, INPUT_KEY_ENTER, INPUT_KEY_ESCAPE, INPUT_KEY_UP};
    use nagi_desktop_surface_contract::{
        InputSecurityMode, SurfaceClientConfig, SurfaceInputEvent, SurfaceInputKind,
        SurfaceOwnerBinding, SurfaceReady, SurfaceServer,
    };
    use nagi_ui::{color, ColorRole};
    use std::{
        os::unix::net::UnixStream,
        sync::{
            atomic::{AtomicUsize, Ordering},
            Arc, Mutex,
        },
        thread,
    };

    struct CountingNoteStore {
        inner: InMemoryNoteStore,
        commits: AtomicUsize,
        revision_reads: Mutex<Vec<(ObjectId, u64)>>,
        fail_list: bool,
        failed_revision_reads: Mutex<Vec<ObjectId>>,
        wrong_revision_responses: Mutex<Vec<ObjectId>>,
    }

    impl NoteStore for CountingNoteStore {
        fn list(&self, include_deleted: bool) -> Result<Vec<crate::NoteSummary>, StoreError> {
            if self.fail_list {
                Err(StoreError::Io("injected list failure".to_owned()))
            } else {
                self.inner.list(include_deleted)
            }
        }

        fn load(&self, id: ObjectId) -> Result<Option<NoteDocument>, StoreError> {
            self.inner.load(id)
        }

        fn load_revision(
            &self,
            id: ObjectId,
            revision: u64,
        ) -> Result<Option<NoteDocument>, StoreError> {
            self.revision_reads.lock().unwrap().push((id, revision));
            if self.failed_revision_reads.lock().unwrap().contains(&id) {
                return Err(StoreError::Io("injected revision read failure".to_owned()));
            }
            let mut loaded = self.inner.load_revision(id, revision)?;
            if self.wrong_revision_responses.lock().unwrap().contains(&id) {
                if let Some(note) = loaded.as_mut() {
                    note.revision = note
                        .revision
                        .checked_add(1)
                        .expect("fixture revision can be incremented");
                }
            }
            Ok(loaded)
        }

        fn commit(
            &self,
            note: &NoteDocument,
            expected_revision: u64,
        ) -> Result<NoteDocument, StoreError> {
            self.commits.fetch_add(1, Ordering::SeqCst);
            self.inner.commit(note, expected_revision)
        }
    }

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
    fn product_ascii_glyphs_use_shared_app_small_font() {
        for character in "Nagi Notes".chars() {
            let byte = character as u8;
            let index = super::generated_font::APP_SMALL_ASCII_GLYPHS_7X9
                .binary_search_by_key(&byte, |(value, _)| *value)
                .expect("Notes product title glyph is in the shared app table");
            let actual = lookup_glyph(character).expect("ASCII title glyph is available");

            assert_eq!(
                actual.rows,
                super::generated_font::APP_SMALL_ASCII_GLYPHS_7X9[index].1
            );
            assert_eq!((actual.width, actual.height, actual.advance), (7, 9, 7));
        }
    }

    #[test]
    fn product_initial_empty_detail_wraps_inside_card_bounds() {
        let view = NotesProductView::with_store(Locale::EnUs, Arc::new(InMemoryNoteStore::new()));
        let mut canvas = NotesProductCanvas::for_assignment(320, 200).unwrap();
        canvas.render(&view);

        let margin =
            (i32::from(canvas.width).min(i32::from(canvas.height)) / 16).clamp(8, 24) as usize;
        let card_right = usize::from(canvas.width) - margin;
        let detail_y = margin + 36 + 20 + 20;
        let background = rgba(color(LIGHT_THEME, ColorRole::Canvas));
        for y in detail_y..detail_y + 28 {
            for x in card_right..usize::from(canvas.width) {
                let offset = (y * usize::from(canvas.width) + x) * 4;
                assert_eq!(
                    &canvas.pixels[offset..offset + 4],
                    &background,
                    "initial storage detail escaped its card at ({x}, {y})"
                );
            }
        }

        let detail_color = rgba(color(LIGHT_THEME, ColorRole::TextSecondary));
        let second_line_has_text = (detail_y + 14..detail_y + 23).any(|y| {
            (margin + 16..card_right - 16).any(|x| {
                let offset = (y * usize::from(canvas.width) + x) * 4;
                canvas.pixels[offset..offset + 4] == detail_color
            })
        });
        assert!(
            second_line_has_text,
            "long initial detail did not wrap to a second line"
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
            "保存済みノートはありません",
            "テキスト入力が利用可能になると作成できます",
            "保存済みノートの表示",
            "Surfaceではテキスト編集できません",
            "Up/Down: ノートを選択",
            "保存を拒否しました テキスト編集は利用できません",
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
    fn product_reads_selected_exact_revision_and_never_commits_without_text_input() {
        let seed = InMemoryNoteStore::new();
        let first = NoteDocument::new(ObjectId(0x10), "Older title", Timestamp(1));
        let first = seed.commit(&first, 0).unwrap();
        let mut latest = first.clone();
        latest.title = "Latest title".to_owned();
        latest.updated_at = Timestamp(3);
        latest.blocks.push(Block::new(
            ObjectId(0x110),
            BlockKind::Paragraph("latest body".to_owned()),
        ));
        let latest = seed.commit(&latest, first.revision).unwrap();
        let second = NoteDocument::new(ObjectId(0x20), "Second title", Timestamp(2));
        let second = seed.commit(&second, 0).unwrap();
        let store = Arc::new(CountingNoteStore {
            inner: seed,
            commits: AtomicUsize::new(0),
            revision_reads: Mutex::new(Vec::new()),
            fail_list: false,
            failed_revision_reads: Mutex::new(Vec::new()),
            wrong_revision_responses: Mutex::new(Vec::new()),
        });

        let store_trait: Arc<dyn NoteStore> = store.clone();
        let mut view = NotesProductView::with_store(Locale::EnUs, store_trait);
        assert_eq!(view.storage_state, ProductStorageState::Ready);
        let selected = view.selected_document.as_ref().unwrap();
        assert_eq!(selected.id, latest.id);
        assert_eq!(selected.revision, latest.revision);
        assert_eq!(selected.title, "Latest title");
        assert_eq!(selected.search_text(), "latest body");
        let mut canvas = NotesProductCanvas::for_assignment(480, 300).unwrap();
        canvas.render(&view);
        let latest_frame = canvas.pixels.clone();

        assert_eq!(
            view.apply_input(key(INPUT_KEY_DOWN, true)),
            ProductInputOutcome::Refresh
        );
        let selected = view.selected_document.as_ref().unwrap();
        assert_eq!(selected.id, second.id);
        assert_eq!(selected.revision, second.revision);
        canvas.render(&view);
        assert_ne!(canvas.pixels, latest_frame);
        assert_eq!(
            view.apply_input(key(INPUT_KEY_UP, true)),
            ProductInputOutcome::Refresh
        );
        assert_eq!(view.selected_document.as_ref().unwrap().id, latest.id);
        assert_eq!(
            *store.revision_reads.lock().unwrap(),
            vec![
                (latest.id, latest.revision),
                (second.id, second.revision),
                (latest.id, latest.revision)
            ]
        );

        assert_eq!(
            view.apply_input(key(INPUT_KEY_ENTER, true)),
            ProductInputOutcome::SaveRejected
        );
        assert_eq!(store.commits.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn product_clears_previous_document_when_selected_revision_read_fails() {
        let seed = InMemoryNoteStore::new();
        let recent = NoteDocument::new(ObjectId(0x30), "Recent title", Timestamp(3));
        seed.commit(&recent, 0).unwrap();
        let older = NoteDocument::new(ObjectId(0x40), "Older title", Timestamp(2));
        seed.commit(&older, 0).unwrap();
        let store = Arc::new(CountingNoteStore {
            inner: seed,
            commits: AtomicUsize::new(0),
            revision_reads: Mutex::new(Vec::new()),
            fail_list: false,
            failed_revision_reads: Mutex::new(Vec::new()),
            wrong_revision_responses: Mutex::new(Vec::new()),
        });

        let store_trait: Arc<dyn NoteStore> = store.clone();
        let mut view = NotesProductView::with_store(Locale::EnUs, store_trait);
        assert_eq!(view.storage_state, ProductStorageState::Ready);
        let previous = view.selected_document.as_ref().unwrap().clone();
        let failed_id = view.notes[1].id;
        let failed_revision = view.notes[1].revision;
        store.failed_revision_reads.lock().unwrap().push(failed_id);

        assert_eq!(
            view.apply_input(key(INPUT_KEY_DOWN, true)),
            ProductInputOutcome::Refresh
        );
        assert_eq!(view.storage_state, ProductStorageState::Unavailable);
        assert_eq!(view.notes[view.selected_index].id, failed_id);
        assert!(view.selected_document.is_none());
        assert_ne!(previous.id, failed_id);
        assert_eq!(
            store.revision_reads.lock().unwrap().last().copied(),
            Some((failed_id, failed_revision))
        );
        assert_eq!(store.commits.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn product_rejects_a_note_loaded_at_the_wrong_revision() {
        let seed = InMemoryNoteStore::new();
        let recent = NoteDocument::new(ObjectId(0x60), "Recent title", Timestamp(3));
        seed.commit(&recent, 0).unwrap();
        let older = NoteDocument::new(ObjectId(0x70), "Older title", Timestamp(2));
        seed.commit(&older, 0).unwrap();
        let store = Arc::new(CountingNoteStore {
            inner: seed,
            commits: AtomicUsize::new(0),
            revision_reads: Mutex::new(Vec::new()),
            fail_list: false,
            failed_revision_reads: Mutex::new(Vec::new()),
            wrong_revision_responses: Mutex::new(Vec::new()),
        });

        let store_trait: Arc<dyn NoteStore> = store.clone();
        let mut view = NotesProductView::with_store(Locale::EnUs, store_trait);
        assert_eq!(view.storage_state, ProductStorageState::Ready);
        let wrong_id = view.notes[1].id;
        let expected_revision = view.notes[1].revision;
        store
            .wrong_revision_responses
            .lock()
            .unwrap()
            .push(wrong_id);

        assert_eq!(
            view.apply_input(key(INPUT_KEY_DOWN, true)),
            ProductInputOutcome::Refresh
        );
        assert_eq!(view.storage_state, ProductStorageState::Unavailable);
        assert!(view.selected_document.is_none());
        assert_eq!(
            store.revision_reads.lock().unwrap().last().copied(),
            Some((wrong_id, expected_revision))
        );
        assert_eq!(store.commits.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn product_list_failure_renders_unavailable_without_loading_or_committing() {
        let seed = InMemoryNoteStore::new();
        let note = NoteDocument::new(ObjectId(0x50), "Hidden title", Timestamp(1));
        seed.commit(&note, 0).unwrap();
        let store = Arc::new(CountingNoteStore {
            inner: seed,
            commits: AtomicUsize::new(0),
            revision_reads: Mutex::new(Vec::new()),
            fail_list: true,
            failed_revision_reads: Mutex::new(Vec::new()),
            wrong_revision_responses: Mutex::new(Vec::new()),
        });

        let store_trait: Arc<dyn NoteStore> = store.clone();
        let view = NotesProductView::with_store(Locale::EnUs, store_trait);
        assert_eq!(view.storage_state, ProductStorageState::Unavailable);
        assert!(view.notes.is_empty());
        assert!(view.selected_document.is_none());
        assert!(store.revision_reads.lock().unwrap().is_empty());
        assert_eq!(store.commits.load(Ordering::SeqCst), 0);

        let mut error_canvas = NotesProductCanvas::for_assignment(480, 300).unwrap();
        error_canvas.render(&view);
        let mut unavailable_canvas = NotesProductCanvas::for_assignment(480, 300).unwrap();
        unavailable_canvas.render(&NotesProductView::new(Locale::EnUs));
        assert_eq!(error_canvas.pixels, unavailable_canvas.pixels);
    }

    #[test]
    fn product_empty_list_is_distinct_from_unavailable_storage() {
        let store = Arc::new(CountingNoteStore {
            inner: InMemoryNoteStore::new(),
            commits: AtomicUsize::new(0),
            revision_reads: Mutex::new(Vec::new()),
            fail_list: false,
            failed_revision_reads: Mutex::new(Vec::new()),
            wrong_revision_responses: Mutex::new(Vec::new()),
        });

        let store_trait: Arc<dyn NoteStore> = store.clone();
        let view = NotesProductView::with_store(Locale::EnUs, store_trait);
        assert_eq!(view.storage_state, ProductStorageState::Empty);
        assert!(view.notes.is_empty());
        assert!(view.selected_document.is_none());
        assert!(store.revision_reads.lock().unwrap().is_empty());
        assert_eq!(store.commits.load(Ordering::SeqCst), 0);

        let mut empty_canvas = NotesProductCanvas::for_assignment(480, 300).unwrap();
        empty_canvas.render(&view);
        let mut unavailable_view = NotesProductView::new(Locale::EnUs);
        unavailable_view.storage_state = ProductStorageState::Unavailable;
        let mut unavailable_canvas = NotesProductCanvas::for_assignment(480, 300).unwrap();
        unavailable_canvas.render(&unavailable_view);
        assert_ne!(empty_canvas.pixels, unavailable_canvas.pixels);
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
