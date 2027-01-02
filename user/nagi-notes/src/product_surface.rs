//! Minimal product Notes surface over the canonical NoteStore boundary.
//! Product startup may omit the provider until C3's inherited owner-channel
//! adapter is integrated; that state remains visibly unavailable and fail-closed.

use std::{
    io,
    ops::Range,
    os::unix::net::UnixStream,
    sync::{
        mpsc::{self, Receiver, RecvTimeoutError, TryRecvError},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

#[cfg(not(target_os = "linux"))]
use self::product_key_alphanumeric as key_alphanumeric;
#[cfg(target_os = "linux")]
use libnagi::{keyboard::key_alphanumeric, login::INPUT_KEY_BACKSPACE};
#[cfg(not(target_os = "linux"))]
const INPUT_KEY_BACKSPACE: u16 = 14;
use nagi_abi::{INPUT_KEY_DOWN, INPUT_KEY_ENTER, INPUT_KEY_ESCAPE, INPUT_KEY_TAB, INPUT_KEY_UP};
use nagi_desktop_surface_contract::{
    SurfaceInputContext, SurfaceInputEvent, SurfaceInputKind, VerticalWheel, MAX_FRAME_BYTES,
};
use nagi_ui::text::caret_window_by_advance;
use nagi_ui::{
    color, role_for_component, AccessibleField, AccessibleNode, AccessibleState, ColorRole,
    ComponentKind, KeyboardOperation, MessageKey, ThemeMode, TypeRole,
};

use crate::{
    owner_channel::OwnerChannelNoteStore,
    surface::{NotesRgbaFrame, NotesSurfaceAdapter, NotesSurfaceError},
    BlockKind, Clock, Locale, Localizer, NoteDocument, NoteStore, NoteSummary, ObjectId,
    SystemClock,
};

/// Linux input event codes, which the surface passes through unchanged.
const INPUT_KEY_PAGE_UP: u16 = 104;
const INPUT_KEY_PAGE_DOWN: u16 = 109;
const INPUT_KEY_SPACE: u16 = 57;
const INPUT_KEY_KEYPAD_ENTER: u16 = 96;
const INPUT_KEY_HOME: u16 = 102;
const INPUT_KEY_CARET_LEFT: u16 = 105;
const INPUT_KEY_CARET_RIGHT: u16 = 106;
const INPUT_KEY_END: u16 = 107;
const INPUT_KEY_DELETE: u16 = 111;
const INPUT_KEY_LEFT_SHIFT: u16 = 42;
const INPUT_KEY_RIGHT_SHIFT: u16 = 54;
/// The letter that starts a new note while no text is being typed.
const NEW_NOTE_KEY: u8 = b'n';
const INPUT_KEY_NEW_NOTE: u16 = 49;
/// The letter that opens the trash, and leaves it again.
const TRASH_KEY: u8 = b't';
const INPUT_KEY_TRASH: u16 = 20;
const INPUT_KEY_PREVIOUS_REVISION: u16 = 19;
// The release Desktop numbers surface buttons separately from evdev.
const SURFACE_PRIMARY_BUTTON: u16 = 1;
const POINTER_CONTROL_HEIGHT: i32 = 12;
const POINTER_CONTROL_GAP: i32 = 2;

const DEFAULT_WIDTH: u16 = 640;
const DEFAULT_HEIGHT: u16 = 480;
const MAX_TITLE_INPUT_BYTES: usize = 128;
const MAX_BODY_INPUT_BYTES: usize = 4096;
const LIGHT_THEME: ThemeMode = ThemeMode::Light;
const LINE_HEIGHT: i32 = 14;
const GLYPH_HEIGHT: i32 = 9;
const HINT_PITCH: i32 = 16;
const HINT_SEPARATOR: &str = "  ";
const CARD_PADDING: i32 = 16;
/// Room under a field's text for its focus frame.
const FOCUS_FRAME: i32 = 5;
/// The widest glyph and an ellipsis. Narrower text areas stay empty.
const MIN_TEXT_WIDTH: i32 = 20;
/// The lines of an edited body to make room for: the caret's and those around it.
const EDITED_BODY_LINES: usize = 3;
const ELLIPSIS: &str = "\u{2026}";
/// Received keys that wait for the screen. When it is full the stream itself
/// holds the next ones back, so that none is dropped here.
const INPUT_QUEUE_CAPACITY: usize = 32;
/// The most keys taken into one frame, so that text shows while typing goes on.
const MAX_KEYS_PER_FRAME: usize = 32;

struct ReceivedInput {
    event: SurfaceInputEvent,
    input_monotonic_ns: Option<u64>,
    displayed_frame_id: Option<u64>,
    displayed_monotonic_ns: Option<u64>,
}

fn received_input_without_context(event: SurfaceInputEvent) -> ReceivedInput {
    ReceivedInput {
        event,
        input_monotonic_ns: None,
        displayed_frame_id: None,
        displayed_monotonic_ns: None,
    }
}

#[cfg(test)]
fn received_input_context(
    event: SurfaceInputEvent,
    input_monotonic_ns: u64,
    displayed_frame_id: u64,
    displayed_monotonic_ns: u64,
) -> ReceivedInput {
    ReceivedInput {
        event,
        input_monotonic_ns: Some(input_monotonic_ns),
        displayed_frame_id: Some(displayed_frame_id),
        displayed_monotonic_ns: Some(displayed_monotonic_ns),
    }
}

type InputMessage = io::Result<Option<ReceivedInput>>;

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
    run_surface_session(stream, locale, store, None, None, Instant::now)
}

/// Opens the exact live note selected by the authenticated Desktop owner.
/// The launch target is a selector. The inherited store still authorizes the read.
pub fn run_product_surface_session_opening_note(
    stream: UnixStream,
    locale: Locale,
    store: Arc<dyn NoteStore>,
    target: ObjectId,
) -> io::Result<()> {
    run_surface_session(
        stream,
        locale,
        Some(store),
        Some(target),
        None,
        Instant::now,
    )
}

/// Use the inherited Notes owner for both ordinary saves and explicit restore.
pub fn run_product_surface_session_with_owner(
    stream: UnixStream,
    locale: Locale,
    owner: Arc<OwnerChannelNoteStore>,
    target: Option<ObjectId>,
) -> io::Result<()> {
    run_surface_session(
        stream,
        locale,
        Some(owner.clone()),
        target,
        Some(owner),
        Instant::now,
    )
}

fn run_surface_session(
    stream: UnixStream,
    locale: Locale,
    store: Option<Arc<dyn NoteStore>>,
    target: Option<ObjectId>,
    restore_owner: Option<Arc<OwnerChannelNoteStore>>,
    now: impl Fn() -> Instant,
) -> io::Result<()> {
    let has_store = store.is_some();
    let mut adapter = NotesSurfaceAdapter::from_inherited_stream(stream).map_err(surface_error)?;
    let ready = adapter.initialize().map_err(surface_error)?;
    if has_store {
        adapter
            .negotiate_launched_pointer_wheel()
            .map_err(surface_error)?;
    }
    let input_context_supported = adapter
        .negotiate_launched_input_context()
        .map_err(surface_error)?;
    let mut canvas = NotesProductCanvas::for_assignment(ready.max_width, ready.max_height)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "empty Notes surface bounds"))?;
    let (mut presenter, mut input, cancel) = adapter.into_split().map_err(surface_error)?;
    let mut view = match (store, target) {
        (Some(store), Some(target)) => NotesProductView::opening_note(locale, store, target)?,
        (Some(store), None) => NotesProductView::with_store(locale, store),
        (None, None) => NotesProductView::new(locale),
        (None, Some(_)) => return Err(note_target_unavailable()),
    };
    view.restore_owner = restore_owner;
    let (sender, events) = mpsc::sync_channel(INPUT_QUEUE_CAPACITY);
    let reader = thread::Builder::new()
        .name("nagi-notes-surface-input".to_owned())
        .spawn(move || loop {
            let message = if input_context_supported {
                input
                    .receive_input_context()
                    .map(|context| context.map(received_input_from_context))
                    .map_err(surface_error)
            } else {
                input
                    .receive_input_event()
                    .map(|event| event.map(received_input_without_context))
                    .map_err(surface_error)
            };
            let terminal = !matches!(message, Ok(Some(_)));
            if sender.send(message).is_err() || terminal {
                return;
            }
        })?;

    let result = drive_surface(&mut view, &events, &now, |view| {
        view.render_and_present(&mut canvas, &mut presenter)
    });
    // A normal teardown may still have a live storage owner. The store's
    // existing Session and write-outcome checks apply during the final attempt.
    view.save_pending_draft(Instant::now());
    let save_result = if view.autosave.failure().is_some() {
        Err(io::Error::other("Notes closed with an unconfirmed save"))
    } else {
        Ok(())
    };
    // Dropping the queue releases a reader that waits for room in it, and the
    // cancellation one that waits for the stream.
    drop(events);
    let cancel_result = cancel.cancel().map_err(surface_error);
    let reader_result = reader
        .join()
        .map_err(|_| io::Error::other("Notes surface input reader panicked"));
    save_result
        .and(result)
        .and(cancel_result)
        .and(reader_result)
}

fn note_target_unavailable() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Notes launch target is unavailable",
    )
}

/// Applies the keys in the order they came. Text that is already waiting is
/// drawn together. Every other key acts on what the screen shows, so it is
/// applied only after the text before it has been drawn.
fn drive_surface(
    view: &mut NotesProductView,
    events: &Receiver<InputMessage>,
    now: impl Fn() -> Instant,
    mut present: impl FnMut(&mut NotesProductView) -> io::Result<u64>,
) -> io::Result<()> {
    let mut draw = |view: &mut NotesProductView| -> io::Result<()> {
        let frame_id = present(view)?;
        if let Some(restore) = &mut view.revision_restore {
            if restore.shown {
                restore.presented_frame_id = Some(frame_id);
            } else {
                restore.presented_frame_id = None;
            }
        }
        Ok(())
    };
    draw(view)?;
    let mut undrawn_keys = 0;
    loop {
        if view
            .autosave
            .deadline()
            .is_some_and(|deadline| now() >= deadline)
        {
            view.save_pending_draft(now());
            draw(view)?;
            undrawn_keys = 0;
        }
        let message = if undrawn_keys == 0 {
            if let Some(deadline) = view.autosave.deadline() {
                match events.recv_timeout(deadline.saturating_duration_since(now())) {
                    Ok(message) => Some(message),
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => None,
                }
            } else {
                events.recv().ok()
            }
        } else {
            match events.try_recv() {
                Ok(message) => Some(message),
                Err(TryRecvError::Empty) => {
                    draw(view)?;
                    undrawn_keys = 0;
                    continue;
                }
                Err(TryRecvError::Disconnected) => None,
            }
        };
        let Some(ReceivedInput {
            event,
            input_monotonic_ns,
            displayed_frame_id,
            displayed_monotonic_ns,
        }) = message.transpose()?.flatten()
        else {
            return Ok(());
        };
        // A queued event is accepted only when its kernel-origin timestamp is
        // later than the Desktop's successful commit of the frame containing
        // this question. Socket receive/queue time cannot establish that.
        if let Some(restore) = &view.revision_restore {
            let may_confirm = match event.kind {
                SurfaceInputKind::Key {
                    code: INPUT_KEY_ENTER | INPUT_KEY_KEYPAD_ENTER,
                    pressed: true,
                } => true,
                SurfaceInputKind::PointerButton {
                    button: SURFACE_PRIMARY_BUTTON,
                    pressed: true,
                    x,
                    y,
                } => view.pointer_controls.iter().any(|control| {
                    control.code == Some(INPUT_KEY_ENTER) && control.target.contains(x, y)
                }),
                _ => false,
            };
            let follows_visible_question = restore.presented_frame_id.is_some_and(|prompt_frame| {
                displayed_frame_id.is_some_and(|visible_frame| visible_frame >= prompt_frame)
                    && input_monotonic_ns.is_some_and(|input_at| {
                        displayed_monotonic_ns.is_some_and(|shown_at| input_at > shown_at)
                    })
            });
            if may_confirm && !follows_visible_question {
                continue;
            }
        }
        let types_text = view.only_types_text(event);
        if undrawn_keys > 0 && !types_text {
            draw(view)?;
            undrawn_keys = 0;
        }
        match view.apply_input(event) {
            ProductInputOutcome::Close => return Ok(()),
            ProductInputOutcome::Refresh | ProductInputOutcome::SaveRejected => {
                undrawn_keys += 1;
                if !types_text || undrawn_keys >= MAX_KEYS_PER_FRAME {
                    draw(view)?;
                    undrawn_keys = 0;
                }
            }
            ProductInputOutcome::Unchanged => {}
        }
    }
}

fn received_input_from_context(context: SurfaceInputContext) -> ReceivedInput {
    ReceivedInput {
        event: context.event,
        input_monotonic_ns: context.input_monotonic_ns,
        displayed_frame_id: context.displayed_frame_id,
        displayed_monotonic_ns: context.displayed_monotonic_ns,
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
    NewDraft,
    Ready,
}

/// Delete moves the note being read to the trash when it is pressed twice.
/// Any other key takes the question or the message off the screen. Moving a
/// note back out of the trash is not asked about, but can be rejected as well.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum DeleteState {
    #[default]
    Idle,
    /// Asked, but not yet known to be readable on the screen.
    Asked,
    /// The question and the name of the note are on the screen.
    Shown,
    /// The storage did not confirm it.
    Rejected,
}

/// Why the text in the field being edited was not taken or saved.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Refusal {
    /// The storage did not confirm the write.
    Unconfirmed,
    TitleRequired,
    /// The field holds as much text as it takes.
    Full,
    /// The stored form cannot keep this content, so trying again cannot help.
    Unsupported,
}

impl Refusal {
    const fn message(self) -> &'static str {
        match self {
            Self::Unconfirmed => "product.save_rejected",
            Self::TitleRequired => "error.title_required",
            Self::Full => "product.input_full",
            Self::Unsupported => "product.save_unsupported",
        }
    }
}

#[derive(Default)]
struct Autosave {
    first_edit: Option<Instant>,
    deadline: Option<Instant>,
    retry_delay: Option<Duration>,
    failure: Option<Refusal>,
}

impl Autosave {
    fn edited(&mut self, now: Instant) {
        // The next edit may correct invalid input. Keep the warning and
        // schedule under the same idle and continuous input bounds.
        if self.failure.is_none()
            || matches!(
                self.failure,
                Some(Refusal::TitleRequired | Refusal::Unsupported)
            )
        {
            let first = *self.first_edit.get_or_insert(now);
            self.deadline =
                Some((now + Duration::from_secs(2)).min(first + Duration::from_secs(10)));
        }
    }

    fn failed(&mut self, now: Instant, refusal: Refusal, retryable: bool) {
        let delay = self.retry_delay.map_or(Duration::from_secs(5), |last| {
            (last * 2).min(Duration::from_secs(60))
        });
        self.first_edit = None;
        self.failure = Some(refusal);
        self.retry_delay = retryable.then_some(delay);
        self.deadline = retryable.then_some(now + delay);
    }

    fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    fn failure(&self) -> Option<Refusal> {
        self.failure
    }
}

struct RevisionRestore {
    preview: NoteDocument,
    expected_revision: u64,
    shown: bool,
    presented_frame_id: Option<u64>,
}

struct NotesProductView {
    localizer: Localizer,
    store: Option<Arc<dyn NoteStore>>,
    restore_owner: Option<Arc<OwnerChannelNoteStore>>,
    revision_restore: Option<RevisionRestore>,
    restore_notice: Option<&'static str>,
    notes: Vec<NoteSummary>,
    selected_index: usize,
    selected_document: Option<NoteDocument>,
    storage_state: ProductStorageState,
    new_note_draft: bool,
    title_draft: Option<String>,
    body_draft: Option<(ObjectId, String)>,
    /// The body draft is a new paragraph below this block. The note gets it
    /// only when it is saved with text in it.
    new_paragraph_below: Option<ObjectId>,
    /// Where keys change the draft, as a byte offset between two characters.
    caret: usize,
    /// How far from the left Up and Down keep the caret.
    caret_column: Option<i32>,
    refusal: Option<Refusal>,
    write_outcome_unknown: bool,
    retryable_write_failure: bool,
    autosave: Autosave,
    /// Escape was pressed on changed text. Pressed again at once it discards the
    /// text; any other key takes the question off the screen.
    discard_asked: bool,
    delete: DeleteState,
    /// The list holds the deleted notes, which can be read and moved back.
    trash: bool,
    /// The note to select when leaving the trash.
    return_to: Option<ObjectId>,
    /// The storage answered, but not with the selected note. Nothing of the
    /// note can be shown or edited; the other notes can still be selected.
    note_unreadable: bool,
    /// A write was refused because the storage has another version of the
    /// selected note than the one on the screen.
    outdated: bool,
    /// How many lines of the note being read are above the screen.
    body_scroll: usize,
    /// How the body was last drawn. The keys page through what is on screen.
    body_extent: BodyExtent,
    body_wheel_target: Option<WheelTarget>,
    body_scrollbar: Option<BodyScrollbar>,
    pointer_controls: Vec<PointerControl>,
    body_wheel: VerticalWheel,
    /// The selected note was last drawn with what tells it from the others.
    named_on_screen: bool,
    shift: HeldShift,
    input_focus_generation: Option<u64>,
}

/// Which Shift keys are down.
#[derive(Clone, Copy, Debug, Default)]
struct HeldShift {
    left: bool,
    right: bool,
}

impl HeldShift {
    fn follow(&mut self, code: u16, pressed: bool) {
        match code {
            INPUT_KEY_LEFT_SHIFT => self.left = pressed,
            INPUT_KEY_RIGHT_SHIFT => self.right = pressed,
            _ => {}
        }
    }

    fn is_held(self) -> bool {
        self.left || self.right
    }
}

/// How a body that is being read lies on the screen.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct BodyExtent {
    visible_lines: usize,
    /// The last useful scroll position; zero when the whole body is shown.
    max_scroll: usize,
    /// While the body is edited, its first line on screen and the room for a
    /// line. The caret moves over the lines as they are drawn.
    edit_first_line: usize,
    edit_width: i32,
}

impl NotesProductView {
    fn new(locale: Locale) -> Self {
        Self {
            localizer: Localizer::new(locale),
            store: None,
            restore_owner: None,
            revision_restore: None,
            restore_notice: None,
            notes: Vec::new(),
            selected_index: 0,
            selected_document: None,
            storage_state: ProductStorageState::Unavailable,
            new_note_draft: false,
            title_draft: None,
            body_draft: None,
            new_paragraph_below: None,
            caret: 0,
            caret_column: None,
            refusal: None,
            write_outcome_unknown: false,
            retryable_write_failure: false,
            autosave: Autosave::default(),
            discard_asked: false,
            delete: DeleteState::Idle,
            trash: false,
            return_to: None,
            note_unreadable: false,
            outdated: false,
            body_scroll: 0,
            body_extent: BodyExtent::default(),
            body_wheel_target: None,
            body_scrollbar: None,
            pointer_controls: Vec::new(),
            body_wheel: VerticalWheel::default(),
            named_on_screen: false,
            shift: HeldShift::default(),
            input_focus_generation: None,
        }
    }

    fn with_store(locale: Locale, store: Arc<dyn NoteStore>) -> Self {
        let mut view = Self::new(locale);
        view.store = Some(store);
        view.reload_notes(None);
        view
    }

    fn opening_note(
        locale: Locale,
        store: Arc<dyn NoteStore>,
        target: ObjectId,
    ) -> io::Result<Self> {
        let mut notes = store.list(false).map_err(|_| note_target_unavailable())?;
        notes.retain(|summary| !summary.deleted);
        let mut matches = notes
            .iter()
            .enumerate()
            .filter(|(_, summary)| summary.id == target);
        let (selected_index, summary) = matches.next().ok_or_else(note_target_unavailable)?;
        if matches.next().is_some() {
            return Err(note_target_unavailable());
        }

        // Resolve the current document again after listing. A retired note may
        // still have a readable historical revision.
        let note = store
            .load(target)
            .map_err(|_| note_target_unavailable())?
            .filter(|note| note.id == target && !note.deleted && note.revision == summary.revision)
            .ok_or_else(note_target_unavailable)?;
        let mut view = Self::new(locale);
        view.store = Some(store);
        view.notes = notes;
        view.selected_index = selected_index;
        view.selected_document = Some(note);
        view.storage_state = ProductStorageState::Ready;
        Ok(view)
    }

    /// Reads the list and selects the note with `wanted`. If there is none, the
    /// selection keeps its place in the list.
    fn reload_notes(&mut self, wanted: Option<ObjectId>) {
        self.selected_document = None;
        self.new_note_draft = false;
        self.title_draft = None;
        self.body_draft = None;
        self.refusal = None;
        self.note_unreadable = false;
        self.outdated = false;
        let Some(store) = self.store.as_ref() else {
            self.storage_state = ProductStorageState::Unavailable;
            return;
        };
        match store.list(self.trash) {
            Ok(mut notes) => {
                notes.retain(|summary| summary.deleted == self.trash);
                self.notes = notes;
                self.selected_index = self
                    .notes
                    .iter()
                    .position(|summary| Some(summary.id) == wanted)
                    .unwrap_or(self.selected_index.min(self.notes.len().saturating_sub(1)));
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

    /// Shows the version the storage has once no draft depends on the old one,
    /// as every later write to the old one would be refused too.
    fn reload_if_outdated(&mut self) {
        if self.outdated {
            self.reload_notes(self.selected_document.as_ref().map(|note| note.id));
        }
    }

    /// Keeps the draft on the screen and says why it was not taken or saved.
    fn refuse(&mut self, refusal: Refusal) -> ProductInputOutcome {
        self.refusal = Some(refusal);
        ProductInputOutcome::SaveRejected
    }

    /// Whether leaving the field being edited would lose something typed. Of a
    /// new title or paragraph, spaces alone are nothing to lose.
    fn has_unsaved_text(&self) -> bool {
        if let Some(title) = &self.title_draft {
            return if self.new_note_draft {
                !title.trim().is_empty()
            } else {
                self.selected_document
                    .as_ref()
                    .is_none_or(|note| note.title != *title)
            };
        }
        let Some((block_id, text)) = &self.body_draft else {
            return false;
        };
        if self.new_paragraph_below.is_some() {
            return !text.trim().is_empty();
        }
        let saved = self
            .selected_document
            .as_ref()
            .and_then(|note| note.blocks.iter().find(|block| block.id == *block_id));
        !saved.is_some_and(
            |block| matches!(&block.kind, BlockKind::Paragraph(saved) if saved == text),
        )
    }

    /// Leaves the field being edited without keeping its draft.
    fn end_edit(&mut self) -> ProductInputOutcome {
        self.title_draft = None;
        self.body_draft = None;
        self.refusal = None;
        self.autosave = Autosave::default();
        self.reload_if_outdated();
        ProductInputOutcome::Refresh
    }

    fn load_selected_revision(&mut self) {
        self.selected_document = None;
        self.new_note_draft = false;
        self.body_draft = None;
        self.note_unreadable = false;
        self.body_scroll = 0;
        self.body_extent = BodyExtent::default();
        self.body_wheel_target = None;
        self.body_scrollbar = None;
        self.body_wheel = VerticalWheel::default();
        self.named_on_screen = false;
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
            // Only this note is missing, damaged or at another revision.
            Ok(_)
            | Err(crate::StoreError::Corrupt(_) | crate::StoreError::RevisionConflict { .. }) => {
                self.storage_state = ProductStorageState::Unavailable;
                self.note_unreadable = true;
            }
            // Anything else may have ended the connection to the storage, so
            // the other notes are not offered.
            Err(_) => self.storage_state = ProductStorageState::Unavailable,
        }
    }

    fn move_selection(&mut self, direction: isize) -> ProductInputOutcome {
        if self.title_draft.is_some()
            || self.body_draft.is_some()
            || !(self.storage_state == ProductStorageState::Ready || self.note_unreadable)
            || self.notes.len() < 2
        {
            return ProductInputOutcome::Unchanged;
        }
        let count = self.notes.len();
        self.selected_index = if direction < 0 {
            (self.selected_index + count - 1) % count
        } else {
            (self.selected_index + 1) % count
        };
        self.refusal = None;
        self.load_selected_revision();
        ProductInputOutcome::Refresh
    }

    /// Pages through the body, keeping one line in view as a point of reference.
    fn scroll_body(&mut self, code: u16) -> ProductInputOutcome {
        self.body_wheel = VerticalWheel::default();
        let page = self.body_extent.visible_lines.saturating_sub(1).max(1);
        let lines = if code == INPUT_KEY_PAGE_UP {
            -(page as isize)
        } else {
            page as isize
        };
        self.scroll_body_by(lines)
    }

    fn scroll_body_by(&mut self, lines: isize) -> ProductInputOutcome {
        let max_scroll = self.body_extent.max_scroll;
        let current = self.body_scroll.min(max_scroll);
        let next = current.saturating_add_signed(lines).min(max_scroll);
        self.set_body_scroll(next)
    }

    fn set_body_scroll(&mut self, next: usize) -> ProductInputOutcome {
        if next == self.body_scroll.min(self.body_extent.max_scroll) {
            return ProductInputOutcome::Unchanged;
        }
        self.body_scroll = next;
        ProductInputOutcome::Refresh
    }

    fn can_start_note(&self) -> bool {
        !self.trash && self.lists_notes()
    }

    /// Whether the storage lists the notes, even if there are none or the
    /// selected one cannot be read.
    fn lists_notes(&self) -> bool {
        self.store.is_some()
            && (self.note_unreadable
                || matches!(
                    self.storage_state,
                    ProductStorageState::Empty | ProductStorageState::Ready
                ))
    }

    /// Whether the event at most changes the text at the caret, which does not
    /// depend on how the text before it was drawn.
    fn only_types_text(&self, event: SurfaceInputEvent) -> bool {
        let SurfaceInputKind::Key { code, pressed } = event.kind else {
            return false;
        };
        let editing = self.title_draft.is_some() || self.body_draft.is_some();
        !pressed
            || matches!(code, INPUT_KEY_LEFT_SHIFT | INPUT_KEY_RIGHT_SHIFT)
            || editing
                && (matches!(code, INPUT_KEY_BACKSPACE | INPUT_KEY_DELETE)
                    || typed_character(
                        code,
                        self.input_focus_generation == Some(event.focus_generation)
                            && self.shift.is_held(),
                    )
                    .is_some())
    }

    fn can_scroll_with_pointer(&self) -> bool {
        self.title_draft.is_none()
            && self.body_draft.is_none()
            && self.delete == DeleteState::Idle
            && !self.discard_asked
    }

    fn pointer_over_scrollable_body(&self, x: u16, y: u16) -> bool {
        self.can_scroll_with_pointer()
            && [
                self.body_wheel_target,
                self.body_scrollbar.map(|bar| bar.track),
            ]
            .into_iter()
            .flatten()
            .any(|target| target.contains(x, y))
    }

    fn apply_input(&mut self, event: SurfaceInputEvent) -> ProductInputOutcome {
        if self.input_focus_generation.replace(event.focus_generation)
            != Some(event.focus_generation)
        {
            // A release may have been delivered to a different surface.
            self.shift = HeldShift::default();
        }

        if let SurfaceInputKind::PointerMotion { x, y } = event.kind {
            if !self.pointer_over_scrollable_body(x, y) {
                self.body_wheel = VerticalWheel::default();
            }
            return ProductInputOutcome::Unchanged;
        }
        if let SurfaceInputKind::PointerWheel { x, y, vertical, .. } = event.kind {
            if !self.pointer_over_scrollable_body(x, y) {
                self.body_wheel = VerticalWheel::default();
                return ProductInputOutcome::Unchanged;
            }
            let next = self.body_wheel.scroll_position(
                event.focus_generation,
                vertical,
                self.body_scroll,
                self.body_extent.max_scroll,
            );
            return self.set_body_scroll(next);
        }

        let code = match event.kind {
            SurfaceInputKind::Key { code, pressed } => {
                self.shift.follow(code, pressed);
                if !pressed {
                    return ProductInputOutcome::Unchanged;
                }
                code
            }
            SurfaceInputKind::PointerButton {
                button: SURFACE_PRIMARY_BUTTON,
                pressed: true,
                x,
                y,
            } => {
                if let Some(bar) = self
                    .body_scrollbar
                    .filter(|bar| self.can_scroll_with_pointer() && bar.track.contains(x, y))
                {
                    let y = i32::from(y);
                    if (bar.thumb_top..bar.thumb_bottom).contains(&y) {
                        return ProductInputOutcome::Unchanged;
                    }
                    let page = if y < bar.thumb_top {
                        INPUT_KEY_PAGE_UP
                    } else {
                        INPUT_KEY_PAGE_DOWN
                    };
                    return self.scroll_body(page);
                }
                let Some(control) = self
                    .pointer_controls
                    .iter()
                    .find(|control| control.target.contains(x, y))
                else {
                    return ProductInputOutcome::Unchanged;
                };
                let Some(code) = control.code else {
                    self.discard_asked = false;
                    return ProductInputOutcome::Refresh;
                };
                code
            }
            _ => return ProductInputOutcome::Unchanged,
        };
        let code = match code {
            INPUT_KEY_KEYPAD_ENTER => INPUT_KEY_ENTER,
            code => code,
        };
        if let Some(restore) = self.revision_restore.take() {
            if code == INPUT_KEY_ENTER {
                if restore.shown {
                    return self.confirm_revision_restore(restore);
                }
                self.revision_restore = Some(restore);
                return ProductInputOutcome::Unchanged;
            }
            if matches!(code, INPUT_KEY_PAGE_UP | INPUT_KEY_PAGE_DOWN) {
                self.revision_restore = Some(restore);
                return self.scroll_body(code);
            }
            return ProductInputOutcome::Refresh;
        }
        self.restore_notice = None;
        let delete = std::mem::take(&mut self.delete);
        let discard_asked = std::mem::take(&mut self.discard_asked);
        if code == INPUT_KEY_ESCAPE && !discard_asked && self.has_unsaved_text() {
            self.discard_asked = true;
            return ProductInputOutcome::Refresh;
        }
        let editing = self.title_draft.is_some() || self.body_draft.is_some();
        if code == INPUT_KEY_DELETE && !editing {
            return self.apply_delete(delete);
        }
        let asked = matches!(delete, DeleteState::Asked | DeleteState::Shown);
        if asked && code == INPUT_KEY_ESCAPE {
            return ProductInputOutcome::Refresh;
        }
        match self.apply_key(code) {
            ProductInputOutcome::Unchanged if delete != DeleteState::Idle || discard_asked => {
                ProductInputOutcome::Refresh
            }
            outcome => outcome,
        }
    }

    fn control_labels(&self) -> Vec<(Option<u16>, &'static str)> {
        if self.revision_restore.is_some() {
            return vec![
                (Some(INPUT_KEY_ENTER), "product.pointer_restore"),
                (Some(INPUT_KEY_ESCAPE), "product.pointer_cancel"),
            ];
        }
        if self.discard_asked {
            return vec![
                (None, "product.pointer_keep"),
                (Some(INPUT_KEY_ESCAPE), "product.pointer_discard"),
            ];
        }
        if matches!(self.delete, DeleteState::Asked | DeleteState::Shown) {
            return vec![
                (Some(INPUT_KEY_DELETE), "product.pointer_confirm"),
                (Some(INPUT_KEY_ESCAPE), "product.pointer_cancel"),
            ];
        }
        if self.title_draft.is_some() || self.body_draft.is_some() {
            let mut controls = vec![
                (Some(INPUT_KEY_ENTER), "product.pointer_save"),
                (Some(INPUT_KEY_ESCAPE), "product.pointer_cancel"),
            ];
            if self.body_draft.is_some() {
                controls.push((Some(INPUT_KEY_TAB), "product.pointer_paragraph"));
            }
            return controls;
        }
        if !self.lists_notes() && !self.trash {
            return vec![(Some(INPUT_KEY_ESCAPE), "product.pointer_close")];
        }
        let mut controls = Vec::new();
        if self.notes.len() > 1 {
            controls.extend([
                (Some(INPUT_KEY_UP), "product.pointer_prev"),
                (Some(INPUT_KEY_DOWN), "product.pointer_next"),
            ]);
        }
        if self.trash {
            if self.reads_saved_note() {
                controls.push((Some(INPUT_KEY_ENTER), "product.pointer_restore"));
            }
            controls.push((Some(INPUT_KEY_ESCAPE), "product.pointer_back"));
        } else {
            if self.can_start_note() {
                controls.push((Some(INPUT_KEY_NEW_NOTE), "product.pointer_new"));
            }
            if self.reads_saved_note() {
                controls.extend([
                    (Some(INPUT_KEY_ENTER), "product.pointer_title"),
                    (Some(INPUT_KEY_TAB), "product.pointer_body"),
                    (Some(INPUT_KEY_DELETE), "product.pointer_delete"),
                ]);
            }
            if self.can_preview_revision() {
                controls.push((
                    Some(INPUT_KEY_PREVIOUS_REVISION),
                    "product.pointer_previous_revision",
                ));
            }
            if self.can_open_trash() {
                controls.push((Some(INPUT_KEY_TRASH), "product.pointer_trash"));
            }
            controls.push((Some(INPUT_KEY_ESCAPE), "product.pointer_close"));
        }
        controls
    }

    fn apply_key(&mut self, code: u16) -> ProductInputOutcome {
        if self.title_draft.is_some() {
            return self.apply_title_input(code);
        }
        if self.body_draft.is_some() {
            return self.apply_body_input(code);
        }
        let toggles_trash = key_alphanumeric(code) == Some(TRASH_KEY);
        if self.trash {
            return match code {
                INPUT_KEY_UP => self.move_selection(-1),
                INPUT_KEY_DOWN => self.move_selection(1),
                INPUT_KEY_PAGE_UP | INPUT_KEY_PAGE_DOWN => self.scroll_body(code),
                INPUT_KEY_ENTER if self.can_restore() => self.move_selected(false),
                INPUT_KEY_ESCAPE => self.close_trash(),
                _ if toggles_trash => self.close_trash(),
                _ => ProductInputOutcome::Unchanged,
            };
        }
        match code {
            INPUT_KEY_ESCAPE => ProductInputOutcome::Close,
            INPUT_KEY_UP => self.move_selection(-1),
            INPUT_KEY_DOWN => self.move_selection(1),
            INPUT_KEY_PAGE_UP | INPUT_KEY_PAGE_DOWN => self.scroll_body(code),
            INPUT_KEY_TAB => self.begin_body_edit(),
            INPUT_KEY_PREVIOUS_REVISION if self.can_preview_revision() => self.preview_revision(),
            // Nothing was typed, so there is no save to reject.
            INPUT_KEY_ENTER if self.note_unreadable => ProductInputOutcome::Unchanged,
            INPUT_KEY_ENTER => {
                if self.storage_state == ProductStorageState::Empty && self.store.is_some() {
                    return self.begin_new_note();
                }
                let note = self.selected_document.as_ref().filter(|_| {
                    self.storage_state == ProductStorageState::Ready && self.store.is_some()
                });
                if let Some(note) = note {
                    let title = note.title.clone();
                    self.place_caret(title.len());
                    self.title_draft = Some(title);
                    self.refusal = None;
                    ProductInputOutcome::Refresh
                } else {
                    self.refusal = Some(Refusal::Unconfirmed);
                    ProductInputOutcome::SaveRejected
                }
            }
            _ if key_alphanumeric(code) == Some(NEW_NOTE_KEY) => self.begin_new_note(),
            _ if toggles_trash && self.can_open_trash() => self.open_trash(),
            _ => ProductInputOutcome::Unchanged,
        }
    }

    fn can_preview_revision(&self) -> bool {
        self.restore_owner.is_some()
            && !self.trash
            && self.reads_saved_note()
            && !self.has_unsaved_text()
            && !self.write_outcome_unknown
            && self
                .selected_document
                .as_ref()
                .is_some_and(|note| note.revision > 1)
    }

    fn preview_revision(&mut self) -> ProductInputOutcome {
        let Some((store, current)) = self
            .restore_owner
            .as_ref()
            .zip(self.selected_document.as_ref())
        else {
            return ProductInputOutcome::Unchanged;
        };
        let saved_revision = current.revision - 1;
        match store.load_revision(current.id, saved_revision) {
            Ok(Some(preview))
                if preview.id == current.id
                    && preview.revision == saved_revision
                    && !preview.deleted =>
            {
                self.revision_restore = Some(RevisionRestore {
                    preview,
                    expected_revision: current.revision,
                    shown: false,
                    presented_frame_id: None,
                });
                ProductInputOutcome::Refresh
            }
            _ => {
                self.restore_notice = Some("product.revision_unavailable");
                ProductInputOutcome::Refresh
            }
        }
    }

    fn confirm_revision_restore(&mut self, restore: RevisionRestore) -> ProductInputOutcome {
        let Some(store) = self.restore_owner.as_ref() else {
            return ProductInputOutcome::Unchanged;
        };
        let id = restore.preview.id;
        match store.restore_saved_revision(id, restore.preview.revision, restore.expected_revision)
        {
            Ok((_, activity_recorded)) => {
                self.reload_notes(Some(id));
                if !activity_recorded {
                    self.restore_notice = Some("product.restore_activity_unconfirmed");
                }
                ProductInputOutcome::Refresh
            }
            Err(error) => {
                if matches!(&error, crate::StoreError::RevisionConflict { .. }) {
                    self.reload_notes(Some(id));
                }
                self.write_outcome_unknown = matches!(error, crate::StoreError::OutcomeUnknown);
                self.restore_notice = Some(if self.write_outcome_unknown {
                    "product.save_unconfirmed_reopen"
                } else {
                    "product.restore_rejected"
                });
                ProductInputOutcome::SaveRejected
            }
        }
    }

    fn can_open_trash(&self) -> bool {
        !self.trash && self.lists_notes()
    }

    fn open_trash(&mut self) -> ProductInputOutcome {
        self.return_to = self.notes.get(self.selected_index).map(|note| note.id);
        self.trash = true;
        self.selected_index = 0;
        self.reload_notes(None);
        ProductInputOutcome::Refresh
    }

    /// Returns to the note last moved back or, without one, to the note that
    /// was being read before.
    fn close_trash(&mut self) -> ProductInputOutcome {
        self.trash = false;
        self.selected_index = 0;
        let wanted = self.return_to.take();
        self.reload_notes(wanted);
        ProductInputOutcome::Refresh
    }

    /// Whether a saved note is being read, so that it can be deleted.
    fn can_delete(&self) -> bool {
        !self.trash && self.reads_saved_note()
    }

    /// Whether a deleted note is being read, so that it can be moved back. The
    /// screen has to say which one, as this is not asked about.
    fn can_restore(&self) -> bool {
        self.trash && self.reads_saved_note() && self.named_on_screen
    }

    fn reads_saved_note(&self) -> bool {
        self.store.is_some()
            && self.storage_state == ProductStorageState::Ready
            && self.selected_document.is_some()
            && self.title_draft.is_none()
            && self.body_draft.is_none()
    }

    fn apply_delete(&mut self, before: DeleteState) -> ProductInputOutcome {
        if !self.can_delete() {
            return ProductInputOutcome::Unchanged;
        }
        self.refusal = None;
        match before {
            DeleteState::Shown => self.move_selected(true),
            // Asking again changes nothing on a screen that has no room for it.
            DeleteState::Asked => {
                self.delete = before;
                ProductInputOutcome::Unchanged
            }
            DeleteState::Idle | DeleteState::Rejected => {
                self.delete = DeleteState::Asked;
                ProductInputOutcome::Refresh
            }
        }
    }

    /// Moves the selected note to the trash, or back out of it.
    fn move_selected(&mut self, deleted: bool) -> ProductInputOutcome {
        let id = self.selected_document.as_ref().map(|note| note.id);
        if self.save_selected_as(deleted).is_none() {
            self.reload_if_outdated();
            let listed = self.notes.iter().any(|summary| Some(summary.id) == id);
            if !self.lists_notes() || listed {
                self.delete = DeleteState::Rejected;
                return ProductInputOutcome::SaveRejected;
            }
            // It was moved elsewhere, which is what was asked for.
        }
        if !deleted {
            self.return_to = id;
        }
        ProductInputOutcome::Refresh
    }

    /// Saves the selected note as deleted or not, which keeps its content and
    /// earlier revisions, and selects the next one in the list it leaves.
    fn save_selected_as(&mut self, deleted: bool) -> Option<()> {
        let store = self.store.clone()?;
        let current = self.selected_document.clone()?;
        let mut candidate = current.clone();
        candidate.deleted = deleted;
        let saved = self.commit_confirmed(&store, &current, candidate).ok()?;
        self.notes.retain(|summary| summary.id != saved.id);
        self.selected_index = self.selected_index.min(self.notes.len().saturating_sub(1));
        self.load_selected_revision();
        Some(())
    }

    fn apply_title_input(&mut self, code: u16) -> ProductInputOutcome {
        match code {
            INPUT_KEY_ESCAPE => {
                if self.new_note_draft {
                    // Back to the note that was selected before, if any.
                    let scroll = self.body_scroll;
                    self.load_selected_revision();
                    self.body_scroll = scroll;
                }
                self.end_edit()
            }
            INPUT_KEY_ENTER => self.commit_title_draft(),
            _ => self.edit_draft(code, MAX_TITLE_INPUT_BYTES),
        }
    }

    /// The title or body being edited.
    fn draft_mut(&mut self) -> Option<&mut String> {
        self.title_draft
            .as_mut()
            .or(self.body_draft.as_mut().map(|(_, text)| text))
    }

    fn place_caret(&mut self, caret: usize) {
        self.caret = caret;
        self.caret_column = None;
    }

    /// Changes the draft at the caret, or moves the caret by one character or
    /// to either end of the text.
    fn edit_draft(&mut self, code: u16, limit: usize) -> ProductInputOutcome {
        let caret = self.caret;
        let shift = self.shift.is_held();
        let Some(draft) = self.draft_mut() else {
            return ProductInputOutcome::Unchanged;
        };
        let (before, after) = draft.split_at(caret);
        let previous = caret - before.chars().next_back().map_or(0, char::len_utf8);
        let next = caret + after.chars().next().map_or(0, char::len_utf8);
        let removed = match code {
            INPUT_KEY_HOME => return self.move_caret(0),
            INPUT_KEY_END => {
                let end = draft.len();
                return self.move_caret(end);
            }
            INPUT_KEY_CARET_LEFT => return self.move_caret(previous),
            INPUT_KEY_CARET_RIGHT => return self.move_caret(next),
            INPUT_KEY_BACKSPACE => previous..caret,
            INPUT_KEY_DELETE => caret..next,
            _ => {
                let Some(character) = typed_character(code, shift) else {
                    return ProductInputOutcome::Unchanged;
                };
                if draft.len() >= limit {
                    return self.refuse(Refusal::Full);
                }
                draft.insert(caret, character);
                self.place_caret(caret + character.len_utf8());
                self.autosave.edited(Instant::now());
                self.refusal = None;
                return ProductInputOutcome::Refresh;
            }
        };
        if removed.is_empty() {
            return ProductInputOutcome::Unchanged;
        }
        draft.replace_range(removed.clone(), "");
        self.place_caret(removed.start);
        self.autosave.edited(Instant::now());
        self.refusal = None;
        ProductInputOutcome::Refresh
    }

    /// The text stays as it is, and so does the reason it was refused.
    fn move_caret(&mut self, caret: usize) -> ProductInputOutcome {
        self.caret_column = None;
        if caret == self.caret {
            return ProductInputOutcome::Unchanged;
        }
        self.caret = caret;
        ProductInputOutcome::Refresh
    }

    /// Moves the caret to the line above or below as the body was last drawn.
    /// Above the first line is the start of the text, below the last its end.
    fn move_caret_line(&mut self, code: u16) -> ProductInputOutcome {
        let width = self.body_extent.edit_width;
        let Some((_, draft)) = self.body_draft.as_ref() else {
            return ProductInputOutcome::Unchanged;
        };
        if width < MIN_TEXT_WIDTH {
            // The body is not on the screen.
            return ProductInputOutcome::Unchanged;
        }
        let lines = wrap_lines(draft, width);
        let line = caret_line(&lines, self.caret);
        let column = self
            .caret_column
            .unwrap_or_else(|| text_advance(&draft[lines[line].start..self.caret]));
        let target = if code == INPUT_KEY_UP {
            line.checked_sub(1)
        } else {
            Some(line + 1).filter(|&line| line < lines.len())
        };
        let Some(target) = target else {
            let end = draft.len();
            return self.move_caret(if code == INPUT_KEY_UP { 0 } else { end });
        };
        let caret = caret_at_column(draft, &lines, target, column);
        let outcome = self.move_caret(caret);
        self.caret_column = Some(column);
        outcome
    }

    fn begin_body_edit(&mut self) -> ProductInputOutcome {
        if self.storage_state != ProductStorageState::Ready {
            return ProductInputOutcome::Unchanged;
        }
        if self.store.is_none() {
            return self.refuse(Refusal::Unconfirmed);
        }
        let Some(note) = self.selected_document.as_ref() else {
            return self.refuse(Refusal::Unconfirmed);
        };
        let Some((block_id, text)) = note.blocks.iter().find_map(|block| match &block.kind {
            BlockKind::Paragraph(text) => Some((block.id, text.clone())),
            _ => None,
        }) else {
            return ProductInputOutcome::Unchanged;
        };
        self.edit_paragraph(block_id, text, None)
    }

    fn edit_paragraph(
        &mut self,
        block_id: ObjectId,
        text: String,
        new_paragraph_below: Option<ObjectId>,
    ) -> ProductInputOutcome {
        self.place_caret(text.len());
        self.body_draft = Some((block_id, text));
        self.new_paragraph_below = new_paragraph_below;
        self.refusal = None;
        ProductInputOutcome::Refresh
    }

    /// Saves the paragraph and goes on to the next one. After the last one that
    /// is a new paragraph, unless the last one is still empty. Where the save
    /// removed the last one, the new paragraph takes its place.
    fn continue_to_next_paragraph(&mut self) -> ProductInputOutcome {
        let Some((block_id, draft)) = self.body_draft.as_ref() else {
            return ProductInputOutcome::Unchanged;
        };
        let (block_id, is_empty) = (*block_id, draft.trim().is_empty());
        if is_empty && self.new_paragraph_below.is_some() {
            return ProductInputOutcome::Unchanged;
        }
        let place = |note: &NoteDocument| note.blocks.iter().position(|block| block.id == block_id);
        let place_before = self.selected_document.as_ref().and_then(place);
        self.retryable_write_failure = false;
        if let Err(refusal) = self.save_body_draft() {
            return self.refuse_draft_save(Instant::now(), refusal);
        }
        self.autosave = Autosave::default();
        if self.outdated {
            // The paragraphs on the screen are not those the storage has.
            return self.end_edit();
        }
        let blocks = self
            .selected_document
            .as_ref()
            .map_or(&[][..], |note| &note.blocks);
        let kept = self.selected_document.as_ref().and_then(place);
        let Some(below) = kept.map(|index| index + 1).or(place_before) else {
            return self.end_edit();
        };
        let next = blocks[below..].iter().find_map(|block| match &block.kind {
            BlockKind::Paragraph(text) => Some((block.id, text.clone())),
            _ => None,
        });
        if let Some((next_id, text)) = next {
            return self.edit_paragraph(next_id, text, None);
        }
        if is_empty {
            // It is saved by now, and stays the one being edited.
            let above = below.checked_sub(1).map(|index| blocks[index].id);
            let removed_below = above.filter(|_| kept.is_none());
            return self.edit_paragraph(block_id, String::new(), removed_below);
        }
        let new_id = next_product_object_id()
            .filter(|new_id| new_id.0 != 0 && blocks.iter().all(|block| block.id != *new_id));
        match new_id {
            Some(new_id) => self.edit_paragraph(new_id, String::new(), Some(block_id)),
            // The text is saved, so there is nothing to keep on the screen.
            None => self.end_edit(),
        }
    }

    fn begin_new_note(&mut self) -> ProductInputOutcome {
        if !self.can_start_note() {
            return ProductInputOutcome::Unchanged;
        }
        let Some(note_id) = next_product_object_id() else {
            return self.refuse(Refusal::Unconfirmed);
        };
        let Some(block_id) = next_product_object_id() else {
            return self.refuse(Refusal::Unconfirmed);
        };
        if note_id.0 == 0 || block_id.0 == 0 || note_id == block_id {
            return self.refuse(Refusal::Unconfirmed);
        }

        let mut note = NoteDocument::new(note_id, "", SystemClock.now());
        note.blocks.push(crate::Block::new(
            block_id,
            BlockKind::Paragraph(String::new()),
        ));
        self.selected_document = Some(note);
        self.note_unreadable = false;
        self.storage_state = ProductStorageState::NewDraft;
        self.new_note_draft = true;
        self.place_caret(0);
        self.title_draft = Some(String::new());
        self.body_draft = None;
        self.refusal = None;
        ProductInputOutcome::Refresh
    }

    fn apply_body_input(&mut self, code: u16) -> ProductInputOutcome {
        match code {
            INPUT_KEY_ESCAPE => self.end_edit(),
            INPUT_KEY_ENTER => self.commit_body_draft(),
            INPUT_KEY_TAB => self.continue_to_next_paragraph(),
            INPUT_KEY_UP | INPUT_KEY_DOWN => self.move_caret_line(code),
            _ => self.edit_draft(code, MAX_BODY_INPUT_BYTES),
        }
    }

    fn commit_title_draft(&mut self) -> ProductInputOutcome {
        if self.title_draft.is_none() {
            return ProductInputOutcome::Unchanged;
        }
        self.retryable_write_failure = false;
        match self.save_title_draft() {
            Ok(()) => self.end_edit(),
            Err(refusal) => self.refuse_draft_save(Instant::now(), refusal),
        }
    }

    fn save_title_draft(&mut self) -> Result<(), Refusal> {
        let Some(title) = self.title_draft.clone() else {
            return Ok(());
        };
        if self.write_outcome_unknown {
            return Err(Refusal::Unconfirmed);
        }
        let current = self.selected_document.clone().ok_or(Refusal::Unconfirmed)?;
        let store = self.store.clone().ok_or(Refusal::Unconfirmed)?;
        if title.trim().is_empty() {
            return Err(Refusal::TitleRequired);
        }
        if !self.new_note_draft && title == current.title {
            return Ok(());
        }
        let mut candidate = current.clone();
        candidate.title = title;
        self.finish_revisioned_edit(&store, &current, candidate)
    }

    fn save_pending_draft(&mut self, now: Instant) {
        // The last displayed revision may be stale after an unknown write.
        if self.write_outcome_unknown {
            self.autosave.failed(now, Refusal::Unconfirmed, false);
            return;
        }
        if !self.has_unsaved_text() {
            self.autosave = Autosave::default();
            return;
        }
        self.retryable_write_failure = false;
        let result = if self.title_draft.is_some() {
            self.save_title_draft()
        } else {
            self.save_body_draft_in_place()
        };
        match result {
            Ok(()) => {
                self.autosave = Autosave::default();
                self.refusal = None;
                self.discard_asked = false;
            }
            Err(refusal) => {
                let retryable = self.retryable_write_failure && !self.outdated;
                self.autosave.failed(now, refusal, retryable);
            }
        }
    }

    fn refuse_draft_save(&mut self, now: Instant, refusal: Refusal) -> ProductInputOutcome {
        let retryable = self.retryable_write_failure && !self.outdated;
        if refusal == Refusal::Unconfirmed {
            self.autosave.failed(now, refusal, retryable);
        } else {
            self.autosave = Autosave::default();
        }
        self.refuse(refusal)
    }

    // Keep the field being edited usable even if a saved paragraph was inserted
    // or erased. A later edit to an erased paragraph inserts it at the same place.
    fn save_body_draft_in_place(&mut self) -> Result<(), Refusal> {
        let insertion_anchor = self.body_draft.as_ref().and_then(|(id, _)| {
            let blocks = &self.selected_document.as_ref()?.blocks;
            let index = blocks.iter().position(|block| block.id == *id)?;
            index.checked_sub(1).map(|previous| blocks[previous].id)
        });
        self.save_body_draft()?;
        if let Some((id, draft)) = &mut self.body_draft {
            let saved = self
                .selected_document
                .as_ref()
                .and_then(|note| note.blocks.iter().find(|block| block.id == *id));
            if let Some(crate::Block {
                kind: BlockKind::Paragraph(body),
                ..
            }) = saved
            {
                self.new_paragraph_below = None;
                if *draft != *body {
                    *draft = body.clone();
                    self.caret = draft.len();
                }
            } else {
                self.new_paragraph_below = insertion_anchor.or(self.new_paragraph_below);
                draft.clear();
                self.caret = 0;
            }
        }
        Ok(())
    }

    fn commit_body_draft(&mut self) -> ProductInputOutcome {
        self.retryable_write_failure = false;
        match self.save_body_draft() {
            Ok(()) => self.end_edit(),
            Err(refusal) => self.refuse_draft_save(Instant::now(), refusal),
        }
    }

    /// Saves the paragraph being edited if that changes the note. One that was
    /// emptied is removed, except the first. The draft stays as it is.
    fn save_body_draft(&mut self) -> Result<(), Refusal> {
        let Some((block_id, mut body)) = self.body_draft.clone() else {
            return Ok(());
        };
        if self.write_outcome_unknown {
            return Err(Refusal::Unconfirmed);
        }
        if body.trim().is_empty() {
            // The stored form keeps an empty paragraph, but not a blank one.
            body.clear();
        }
        let current = self.selected_document.clone().ok_or(Refusal::Unconfirmed)?;
        let store = self.store.clone().ok_or(Refusal::Unconfirmed)?;
        let mut candidate = current.clone();
        if let Some(above) = self.new_paragraph_below {
            if body.is_empty() {
                return Ok(());
            }
            let above = candidate
                .blocks
                .iter()
                .position(|block| block.id == above)
                .ok_or(Refusal::Unconfirmed)?;
            candidate.blocks.insert(
                above + 1,
                crate::Block::new(block_id, BlockKind::Paragraph(body)),
            );
        } else {
            let is_paragraph = |block: &crate::Block| matches!(block.kind, BlockKind::Paragraph(_));
            let index = candidate
                .blocks
                .iter()
                .position(|block| block.id == block_id && is_paragraph(block))
                .ok_or(Refusal::Unconfirmed)?;
            let kind = BlockKind::Paragraph(body);
            if candidate.blocks[index].kind == kind {
                // A new version would only move the note to the top of the list.
                return Ok(());
            }
            let is_first = !candidate.blocks[..index].iter().any(is_paragraph);
            if kind == BlockKind::Paragraph(String::new()) && !is_first {
                candidate.blocks.remove(index);
            } else {
                candidate.blocks[index].kind = kind;
            }
        }
        self.finish_revisioned_edit(&store, &current, candidate)
    }

    fn finish_revisioned_edit(
        &mut self,
        store: &Arc<dyn NoteStore>,
        current: &NoteDocument,
        candidate: NoteDocument,
    ) -> Result<(), Refusal> {
        let is_listed = self.notes.iter().any(|summary| summary.id == current.id);
        if !is_listed && !(self.new_note_draft && current.revision == 0) {
            return Err(Refusal::Unconfirmed);
        }
        let saved = self.commit_confirmed(store, current, candidate)?;
        self.autosave = Autosave::default();

        if let Some(summary) = self.notes.iter_mut().find(|summary| summary.id == saved.id) {
            summary.title = saved.title.clone();
            summary.updated_at = saved.updated_at;
            summary.revision = saved.revision;
        } else {
            if !self.new_note_draft || current.revision != 0 {
                return Err(Refusal::Unconfirmed);
            }
            self.notes.push(NoteSummary {
                id: saved.id,
                title: saved.title.clone(),
                updated_at: saved.updated_at,
                revision: saved.revision,
                workspace_id: saved.workspace_id,
                workspace_ids: saved.workspace_ids.clone(),
                tags: saved.tags.clone(),
                deleted: saved.deleted,
            });
        }
        self.notes.sort_by(|left, right| {
            right
                .updated_at
                .cmp(&left.updated_at)
                .then_with(|| left.id.0.cmp(&right.id.0))
        });
        self.selected_index = self
            .notes
            .iter()
            .position(|summary| summary.id == saved.id)
            .unwrap_or(self.selected_index);
        self.selected_document = Some(saved);
        if self.new_note_draft {
            self.body_scroll = 0;
        }
        self.new_note_draft = false;
        self.storage_state = ProductStorageState::Ready;
        Ok(())
    }

    /// Commits the next revision of `current` and returns it only when the
    /// storage confirms exactly that content.
    fn commit_confirmed(
        &mut self,
        store: &Arc<dyn NoteStore>,
        current: &NoteDocument,
        mut candidate: NoteDocument,
    ) -> Result<NoteDocument, Refusal> {
        if self.write_outcome_unknown {
            // Reopen the app to read from a new owner connection before writing again.
            return Err(Refusal::Unconfirmed);
        }
        let next_revision = current
            .revision
            .checked_add(1)
            .ok_or(Refusal::Unconfirmed)?;
        let now = SystemClock.now();
        candidate.updated_at.0 = now.0.max(candidate.updated_at.0);
        let mut expected_readback = candidate.clone();
        expected_readback.revision = next_revision;

        self.retryable_write_failure = false;
        let refusal = match store.commit(&candidate, current.revision) {
            Ok(saved) if saved == expected_readback => return Ok(saved),
            Err(crate::StoreError::OutcomeUnknown) => {
                self.write_outcome_unknown = true;
                return Err(Refusal::Unconfirmed);
            }
            Err(crate::StoreError::SnapshotNotApplied) => {
                self.retryable_write_failure = true;
                Refusal::Unconfirmed
            }
            Err(crate::StoreError::InvalidDocument(_)) => Refusal::Unsupported,
            Ok(_) | Err(_) => Refusal::Unconfirmed,
        };
        match store.load(candidate.id) {
            Ok(Some(readback)) if readback == expected_readback => Ok(readback),
            // A failed commit response may follow a durable write.
            // Read the same ObjectId once; keep the draft unless the
            // exact next revision and content are confirmed.
            Ok(stored) => {
                let revision = stored.map_or(0, |note| note.revision);
                self.outdated = revision != current.revision;
                Err(refusal)
            }
            Err(_) => Err(refusal),
        }
    }

    /// The title and body fields, in screen order. The renderer draws the focus
    /// frame and caret from this state, so it cannot disagree with the metadata.
    fn fields(&self) -> [AccessibleField; 2] {
        let note = self.selected_document.as_ref().filter(|_| {
            self.store.is_some()
                && !self.trash
                && matches!(
                    self.storage_state,
                    ProductStorageState::Ready | ProductStorageState::NewDraft
                )
        });
        let has_body = note.is_some_and(|note| {
            note.blocks
                .iter()
                .any(|block| matches!(block.kind, BlockKind::Paragraph(_)))
        });
        [
            self.field(
                "product.title_field",
                note.is_some(),
                self.title_draft.is_some(),
            ),
            self.field("product.body_field", has_body, self.body_draft.is_some()),
        ]
    }

    fn save_warning(&self) -> Option<Refusal> {
        if self.write_outcome_unknown {
            Some(Refusal::Unconfirmed)
        } else {
            self.autosave.failure().or(self.refusal)
        }
    }

    fn field(&self, name: &'static str, enabled: bool, focused: bool) -> AccessibleField {
        let refusal = self.save_warning().filter(|_| focused);
        AccessibleField {
            control: AccessibleNode {
                role: role_for_component(ComponentKind::TextField),
                name: MessageKey::new(name),
                description: None,
                state: AccessibleState {
                    disabled: !enabled,
                    focused,
                    invalid: refusal.is_some(),
                    ..AccessibleState::new()
                },
                focusable: enabled,
                keyboard: KeyboardOperation::EditText,
            },
            error_message: refusal.map(|refusal| MessageKey::new(refusal.message())),
        }
    }

    fn draw(&mut self, canvas: &mut NotesProductCanvas) {
        let mut shown = canvas.render(self);
        if self.discard_asked && !shown.discard_question {
            // Escape must not answer a question that is not on the screen, so
            // the text stays until it is saved or removed.
            self.discard_asked = false;
            shown = canvas.render(self);
        }
        self.body_extent = shown.body;
        let wheel_target = shown
            .body_wheel_target
            .filter(|_| self.can_scroll_with_pointer());
        if self.body_wheel_target != wheel_target {
            self.body_wheel = VerticalWheel::default();
        }
        self.body_wheel_target = wheel_target;
        self.body_scrollbar = shown
            .body_scrollbar
            .filter(|_| self.can_scroll_with_pointer());
        self.pointer_controls = shown.pointer_controls;
        self.named_on_screen = shown.names_note;
        if let Some(restore) = &mut self.revision_restore {
            restore.shown = shown.revision_restore_question;
        }
        if matches!(self.delete, DeleteState::Asked | DeleteState::Shown) {
            self.delete = if shown.delete_question {
                DeleteState::Shown
            } else {
                DeleteState::Asked
            };
        }
    }

    fn render_and_present(
        &mut self,
        canvas: &mut NotesProductCanvas,
        presenter: &mut crate::surface::NotesSurfaceFrameWriter,
    ) -> io::Result<u64> {
        self.draw(canvas);
        presenter
            .present_frame(NotesRgbaFrame {
                width: canvas.width,
                height: canvas.height,
                pixels: &canvas.pixels,
            })
            .map_err(surface_error)
    }
}

/// The character a key adds to the title or body: any printable ASCII one. The
/// signs lie as on the US layout, like the letters and digits of the shared map.
fn typed_character(code: u16, shift: bool) -> Option<char> {
    let (plain, shifted) = match code {
        INPUT_KEY_SPACE => (' ', ' '),
        2 => ('1', '!'),
        3 => ('2', '@'),
        4 => ('3', '#'),
        5 => ('4', '$'),
        6 => ('5', '%'),
        7 => ('6', '^'),
        8 => ('7', '&'),
        9 => ('8', '*'),
        10 => ('9', '('),
        11 => ('0', ')'),
        12 => ('-', '_'),
        13 => ('=', '+'),
        26 => ('[', '{'),
        27 => (']', '}'),
        39 => (';', ':'),
        40 => ('\'', '"'),
        41 => ('`', '~'),
        43 => ('\\', '|'),
        51 => (',', '<'),
        52 => ('.', '>'),
        53 => ('/', '?'),
        // Num Lock is not followed: the digit keys of the keypad type digits.
        71 => ('7', '7'),
        72 => ('8', '8'),
        73 => ('9', '9'),
        75 => ('4', '4'),
        76 => ('5', '5'),
        77 => ('6', '6'),
        79 => ('1', '1'),
        80 => ('2', '2'),
        81 => ('3', '3'),
        82 => ('0', '0'),
        _ => {
            let letter = char::from(key_alphanumeric(code)?);
            (letter, letter.to_ascii_uppercase())
        }
    };
    Some(if shift { shifted } else { plain })
}

#[cfg(all(not(target_os = "linux"), test))]
fn product_key_alphanumeric(code: u16) -> Option<u8> {
    // The host surface fixture uses a small physical-key sample. Linux
    // production consumes libnagi's shared Login map directly.
    match code {
        30 => Some(b'a'),
        31 => Some(b's'),
        49 => Some(b'n'),
        20 => Some(b't'),
        2 => Some(b'1'),
        _ => None,
    }
}

#[cfg(all(not(target_os = "linux"), not(test)))]
fn product_key_alphanumeric(_code: u16) -> Option<u8> {
    None
}

/// The parts of the screen that can be left out where the surface is too low.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Part {
    Heading,
    Notice,
    Detail,
    Title,
    Position,
    Body,
    Error,
    LeadHint,
    KeyHints,
    CancelHint,
}

/// What to leave out first. The field being edited is never left out.
const DROP_ORDER: [Part; 10] = [
    // The key hints for editing name Escape as well.
    Part::CancelHint,
    Part::Detail,
    Part::Position,
    Part::Heading,
    Part::Notice,
    Part::LeadHint,
    Part::Title,
    Part::Body,
    Part::KeyHints,
    Part::Error,
];

/// What makes room for the lines of a body being edited, first to last. The
/// other parts name the note and the keys, or say what went wrong. The focus
/// frame and the key hints show without the notice what is being edited.
const BODY_EDIT_DROP_ORDER: [Part; 5] = [
    Part::CancelHint,
    Part::Detail,
    Part::Position,
    Part::Heading,
    Part::Notice,
];

/// Hints beyond those for selecting, closing and editing. On a low surface
/// they give way first.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct OptionalHints {
    next_paragraph: bool,
    new_note: bool,
    scroll: bool,
    delete: bool,
    trash: bool,
}

/// The text to show for the current state, wrapped to the card.
struct ScreenContent<'a> {
    notice: &'a str,
    detail: Vec<String>,
    has_note: bool,
    /// The title as saved or typed or, for a note without one, a name for it.
    title: &'a str,
    untitled: bool,
    position: String,
    /// The drawn part of the title, or else the place in the list, tells
    /// which note this is.
    title_names_note: bool,
    position_names_note: bool,
    body: String,
    /// The caret in the body or, while the title is edited, in the title.
    caret: Option<usize>,
    error: Vec<String>,
    /// What can be typed, or how to leave and change the saved note.
    lead_hint: Vec<String>,
    key_hints: Vec<String>,
    cancel_hint: Vec<String>,
    /// The error is the question whether to delete the note.
    asking: bool,
    /// The key hints offer to move the note back out of the trash.
    offers_restore: bool,
    /// The field being edited.
    focused: Option<Part>,
}

impl<'a> ScreenContent<'a> {
    fn new(view: &'a NotesProductView, text_width: i32, optional: OptionalHints) -> Self {
        let text = |key| view.localizer.text(key);
        let [title_field, body_field] = view.fields();
        let focused = if title_field.control.state.focused {
            Some(Part::Title)
        } else if body_field.control.state.focused {
            Some(Part::Body)
        } else {
            None
        };
        let editing = focused.is_some();

        let (notice, detail) = match view.storage_state {
            _ if view.revision_restore.is_some() => ("product.previous_revision", None),
            _ if view.note_unreadable => ("product.unreadable_notice", None),
            ProductStorageState::Unavailable => {
                ("product.storage_notice", Some("product.storage_detail"))
            }
            ProductStorageState::Empty if view.trash => ("product.trash_empty_notice", None),
            ProductStorageState::Ready if view.trash => ("product.trash_notice", None),
            ProductStorageState::Empty => ("product.empty_notice", Some("product.empty_detail")),
            ProductStorageState::Ready if !editing => ("product.read_only_notice", None),
            _ if focused == Some(Part::Body) => (
                "product.editing_body_notice",
                Some("product.editing_detail"),
            ),
            _ => ("product.editing_notice", Some("product.editing_detail")),
        };

        // Offer only keys that `apply_input` acts on in this state.
        let close = text(if view.trash {
            "product.trash_back_hint"
        } else {
            "product.close_hint"
        });
        let select = (view.notes.len() > 1).then(|| text("product.selection_hint"));
        let new_note =
            (optional.new_note && view.can_start_note()).then(|| text("product.new_note_hint"));
        let scroll = optional.scroll.then(|| text("product.scroll_hint"));
        let next_paragraph = (optional.next_paragraph && focused == Some(Part::Body))
            .then(|| text("product.next_paragraph_hint"));
        let delete = (optional.delete && view.can_delete()).then(|| text("product.delete_hint"));
        let trash = (optional.trash && view.can_open_trash()).then(|| text("product.trash_hint"));
        let asking = matches!(view.delete, DeleteState::Asked | DeleteState::Shown);
        let (lead_hint, key_hints) = match view.storage_state {
            _ if view.revision_restore.is_some() => (
                Vec::new(),
                vec![text("product.restore_hint"), text("product.cancel_hint")],
            ),
            _ if asking => (
                Vec::new(),
                vec![text("product.delete_hint"), text("product.cancel_hint")],
            ),
            _ if editing => (
                vec![text("product.editing_hint")],
                [text("product.editing_save_hint")]
                    .into_iter()
                    .chain(next_paragraph)
                    .collect(),
            ),
            ProductStorageState::Ready if view.trash => {
                let lead = select.into_iter().chain([close]).chain(scroll);
                (lead.collect(), vec![text("product.restore_hint")])
            }
            ProductStorageState::Ready => {
                let edit = text("product.save_hint")
                    .split(HINT_SEPARATOR)
                    .zip([title_field, body_field])
                    .filter(|(_, field)| field.control.focusable)
                    .map(|(hint, _)| hint);
                let lead = select.into_iter().chain([close]);
                let extra = new_note
                    .into_iter()
                    .chain(scroll)
                    .chain(delete)
                    .chain(trash);
                (lead.chain(extra).collect(), edit.collect())
            }
            ProductStorageState::Empty if view.store.is_some() && !view.trash => {
                let keys = [text("product.empty_hint"), close].into_iter().chain(trash);
                (Vec::new(), keys.collect())
            }
            _ if view.note_unreadable => {
                let keys = select
                    .into_iter()
                    .chain([close])
                    .chain(new_note)
                    .chain(trash);
                (Vec::new(), keys.collect())
            }
            _ => (Vec::new(), vec![close]),
        };

        let note = view
            .revision_restore
            .as_ref()
            .map(|restore| &restore.preview)
            .or(view.selected_document.as_ref());
        // The list names the note that could not be read.
        let unreadable = view
            .notes
            .get(view.selected_index)
            .filter(|_| view.note_unreadable);
        let (body, body_caret) =
            note.map_or_else(|| (String::new(), None), |note| displayed_body(note, view));
        let caret = if focused == Some(Part::Title) {
            Some(view.caret)
        } else {
            body_caret
        };
        let mut title = view
            .title_draft
            .as_deref()
            .or(note.map(|note| note.title.as_str()))
            .or(unreadable.map(|summary| summary.title.as_str()))
            .unwrap_or_default();
        let mut untitled = false;
        if focused != Some(Part::Title) {
            title = title.trim();
            untitled = title.is_empty();
            if untitled {
                title = text("product.untitled");
            }
        }
        let position = match note {
            Some(_) if view.new_note_draft => text("product.new_note_position").to_owned(),
            Some(note) => format!(
                "{} {}/{} r{}",
                text("product.note_position"),
                view.selected_index + 1,
                view.notes.len(),
                note.revision
            ),
            None if unreadable.is_some() => format!(
                "{} {}/{}",
                text("product.note_position"),
                view.selected_index + 1,
                view.notes.len()
            ),
            None => String::new(),
        };
        Self {
            notice: text(notice),
            detail: detail.map_or_else(Vec::new, |key| wrap_text(text(key), text_width)),
            has_note: note.is_some() || unreadable.is_some(),
            title,
            untitled,
            title_names_note: !untitled && has_readable_glyph(fit_line(title, text_width).0),
            position_names_note: text_advance(&position) <= text_width,
            position,
            body,
            caret,
            error: match view.delete {
                _ if view.revision_restore.is_some() => {
                    wrap_text(text("product.restore_previous_confirm"), text_width)
                }
                _ if view.restore_notice.is_some() => view
                    .restore_notice
                    .map_or_else(Vec::new, |notice| wrap_text(text(notice), text_width)),
                _ if asking => wrap_text(text("product.delete_confirm"), text_width),
                _ if view.discard_asked => {
                    let mut warning = wrap_text(text("product.discard_confirm"), text_width);
                    if let Some(failure) = view
                        .autosave
                        .failure()
                        .or(view.write_outcome_unknown.then_some(Refusal::Unconfirmed))
                    {
                        warning.extend(wrap_text(text(failure.message()), text_width));
                    }
                    warning
                }
                DeleteState::Rejected if view.trash => {
                    wrap_text(text("product.restore_rejected"), text_width)
                }
                DeleteState::Rejected => wrap_text(text("product.delete_rejected"), text_width),
                _ if !editing && view.write_outcome_unknown => {
                    wrap_text(text("product.save_unconfirmed_reopen"), text_width)
                }
                _ => view.save_warning().map_or_else(Vec::new, |refusal| {
                    wrap_text(text(refusal.message()), text_width)
                }),
            },
            lead_hint: wrap_entries(&lead_hint, text_width),
            key_hints: wrap_entries(&key_hints, text_width),
            cancel_hint: if editing {
                wrap_entries(&[text("product.cancel_hint")], text_width)
            } else {
                Vec::new()
            },
            asking,
            offers_restore: view.trash && view.storage_state == ProductStorageState::Ready,
            focused,
        }
    }

    /// The parts this state has, from the top of the screen to the bottom.
    fn parts(&self) -> Vec<Part> {
        let candidates = [
            (Part::Heading, true),
            (Part::Notice, true),
            (Part::Detail, !self.detail.is_empty()),
            (Part::Title, self.has_note),
            (Part::Position, self.has_note),
            (
                Part::Body,
                !self.body.is_empty() || self.focused == Some(Part::Body),
            ),
            (Part::Error, !self.error.is_empty()),
            (Part::LeadHint, !self.lead_hint.is_empty()),
            (Part::KeyHints, !self.key_hints.is_empty()),
            (Part::CancelHint, !self.cancel_hint.is_empty()),
        ];
        candidates
            .into_iter()
            .filter_map(|(part, present)| present.then_some(part))
            .collect()
    }

    fn drop_next(&self, parts: &mut Vec<Part>) -> bool {
        // A question needs what names the note more than its body, and the
        // offer to move it back is of no use without.
        let names_note = |part| match part {
            Part::Title => true,
            Part::Position => !self.title_names_note,
            _ => false,
        };
        let keeps_name = self.asking && parts.contains(&Part::Body)
            || self.offers_restore && parts.contains(&Part::KeyHints);
        let next = DROP_ORDER.into_iter().find(|&part| {
            parts.contains(&part) && self.focused != Some(part) && !(keeps_name && names_note(part))
        });
        parts.retain(|part| Some(*part) != next);
        next.is_some()
    }

    /// Whether these parts tell the note from the others.
    fn names_note(&self, parts: &[Part]) -> bool {
        self.has_note
            && ((self.title_names_note && parts.contains(&Part::Title))
                || (self.position_names_note && parts.contains(&Part::Position)))
    }

    fn hint(&self, part: Part) -> &[String] {
        match part {
            Part::LeadHint => &self.lead_hint,
            Part::KeyHints => &self.key_hints,
            Part::CancelHint => &self.cancel_hint,
            _ => &[],
        }
    }
}

/// Where each shown part goes. Hints and the error are placed up from the
/// bottom of the card, everything else down from its top.
struct Layout {
    card_y: i32,
    card_bottom: i32,
    rows: Vec<(Part, i32)>,
    body_lines: usize,
    fits: bool,
}

impl Layout {
    fn new(content: &ScreenContent, parts: &[Part], margin: i32, height: i32) -> Self {
        let (card_y, top_padding) = if parts.contains(&Part::Heading) {
            (margin + 36, 20)
        } else {
            (margin, 10)
        };
        let card_bottom = height - margin;
        let mut rows = Vec::new();

        // Everything above has to end, focus frame included, before `limit`.
        let mut limit = card_bottom - 4;
        let mut hint_y = card_bottom - 18;
        for &part in parts.iter().rev() {
            let lines = content.hint(part).len() as i32;
            if lines > 0 {
                let y = hint_y - (lines - 1) * HINT_PITCH;
                rows.push((part, y));
                limit = y - 6;
                hint_y = y - HINT_PITCH;
            }
        }
        if parts.contains(&Part::Error) {
            let y = limit - GLYPH_HEIGHT - (content.error.len() as i32 - 1) * LINE_HEIGHT;
            rows.push((Part::Error, y));
            limit = y - 6;
        }

        let editing = content.focused.is_some();
        let mut y = card_y + top_padding;
        let mut end = y;
        let mut body_lines = 0;
        for &part in parts {
            // The number of lines, and the space from the last one to the next part.
            let (lines, gap) = match part {
                Part::Notice => (1, 20),
                Part::Detail => (content.detail.len(), 22),
                Part::Title => (1, if editing { 20 } else { 16 }),
                Part::Position => (1, if editing { 22 } else { 16 }),
                Part::Body => {
                    let room = limit - FOCUS_FRAME - y + (LINE_HEIGHT - GLYPH_HEIGHT);
                    body_lines = (room / LINE_HEIGHT).max(0) as usize;
                    (body_lines.max(1), 0)
                }
                _ => continue,
            };
            rows.push((part, y));
            y += (lines as i32 - 1) * LINE_HEIGHT;
            end = y + GLYPH_HEIGHT + FOCUS_FRAME;
            y += gap;
        }
        Self {
            card_y,
            card_bottom,
            rows,
            body_lines,
            fits: end <= limit,
        }
    }
}

/// The body wrapped into lines, and how many of them are on screen.
#[derive(Default)]
struct BodyLines {
    lines: Vec<Range<usize>>,
    extent: BodyExtent,
}

impl BodyLines {
    fn new(
        content: &ScreenContent,
        width: i32,
        visible_lines: usize,
        last_first_line: usize,
    ) -> Self {
        let mut lines = wrap_lines(&content.body, width);
        let mut max_scroll = 0;
        let mut edit_first_line = 0;
        let mut edit_width = 0;
        if content.focused == Some(Part::Body) {
            // An edited body follows its caret, and only as far as needed.
            let line = caret_line(&lines, content.caret.unwrap_or(content.body.len()));
            edit_first_line = last_first_line
                .min(lines.len().saturating_sub(visible_lines))
                .max((line + 1).saturating_sub(visible_lines))
                .min(line);
            edit_width = width;
        } else if lines.len() > visible_lines {
            // Narrower lines leave room for the mark that the body goes on.
            lines = wrap_lines(&content.body, width - text_advance(ELLIPSIS));
            max_scroll = lines.len() - visible_lines;
        }
        Self {
            lines,
            extent: BodyExtent {
                visible_lines,
                max_scroll,
                edit_first_line,
                edit_width,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct WheelTarget {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl WheelTarget {
    fn contains(self, x: u16, y: u16) -> bool {
        let (x, y) = (i32::from(x), i32::from(y));
        (self.x..self.x + self.width).contains(&x) && (self.y..self.y + self.height).contains(&y)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct BodyScrollbar {
    track: WheelTarget,
    thumb_top: i32,
    thumb_bottom: i32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct PointerControl {
    // The keep-editing button dismisses a question without typing a key.
    code: Option<u16>,
    target: WheelTarget,
}

/// What the next input has to know about the drawn screen.
#[derive(Debug, Default, Eq, PartialEq)]
struct Shown {
    body: BodyExtent,
    body_wheel_target: Option<WheelTarget>,
    body_scrollbar: Option<BodyScrollbar>,
    pointer_controls: Vec<PointerControl>,
    /// What names the note is on the screen.
    names_note: bool,
    /// So is the question whether to delete it.
    delete_question: bool,
    /// The question whether to discard the typed text is on the screen.
    discard_question: bool,
    revision_restore_question: bool,
}

/// What is drawn, and where.
struct Arrangement<'a> {
    content: ScreenContent<'a>,
    parts: Vec<Part>,
    layout: Layout,
    body: BodyLines,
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

    /// Chooses what fits: the hint for paging only where paging does something,
    /// and extra hints only where they do not push out the basic ones.
    fn arrange<'a>(
        view: &'a NotesProductView,
        text_width: i32,
        margin: i32,
        height: i32,
    ) -> Arrangement<'a> {
        let arrange = |optional| Self::arrange_with(view, text_width, margin, height, optional);
        let mut hints = OptionalHints::default();
        let basic = arrange(hints);
        if basic.content.focused.is_some() {
            // The lines around the caret matter more than one more hint.
            hints.next_paragraph = true;
            let with_next = arrange(hints);
            let keeps_lines = with_next.layout.body_lines >= EDITED_BODY_LINES
                || with_next.layout.body_lines == basic.layout.body_lines;
            return if with_next.parts == basic.parts && keeps_lines {
                with_next
            } else {
                basic
            };
        }
        let keeps_hints = |arrangement: &Arrangement| {
            [Part::LeadHint, Part::KeyHints]
                .iter()
                .all(|part| arrangement.parts.contains(part) || !basic.parts.contains(part))
        };
        hints.new_note = true;
        let mut chosen = arrange(hints);
        if !keeps_hints(&chosen) {
            return basic;
        }
        if chosen.body.extent.max_scroll > 0 {
            hints.scroll = true;
            let with_scroll = arrange(hints);
            hints.scroll = keeps_hints(&with_scroll) && with_scroll.body.extent.max_scroll > 0;
            if hints.scroll {
                chosen = with_scroll;
            }
        }
        // An extra line must not push anything out or start paging without its hint.
        let pages = |arrangement: &Arrangement| arrangement.body.extent.max_scroll > 0;
        for (delete, trash) in [(true, false), (false, true)] {
            let more = OptionalHints {
                delete: hints.delete || delete,
                trash: hints.trash || trash,
                ..hints
            };
            let with_more = arrange(more);
            if with_more.parts == chosen.parts && pages(&with_more) == pages(&chosen) {
                hints = more;
                chosen = with_more;
            }
        }
        chosen
    }

    /// Places the parts with exactly these extra hints, leaving out what does
    /// not fit.
    fn arrange_with<'a>(
        view: &'a NotesProductView,
        text_width: i32,
        margin: i32,
        height: i32,
        optional: OptionalHints,
    ) -> Arrangement<'a> {
        let content = ScreenContent::new(view, text_width, optional);
        let mut parts = content.parts();
        let mut layout = Layout::new(&content, &parts, margin, height);
        while !layout.fits && content.drop_next(&mut parts) {
            layout = Layout::new(&content, &parts, margin, height);
        }
        if content.focused == Some(Part::Body) {
            // The room does not depend on the text, so typing moves nothing.
            for part in BODY_EDIT_DROP_ORDER {
                if layout.body_lines >= EDITED_BODY_LINES {
                    break;
                }
                parts.retain(|shown| *shown != part);
                layout = Layout::new(&content, &parts, margin, height);
            }
        }
        if content.offers_restore && !content.names_note(&parts) {
            // `can_restore` refuses it.
            parts.retain(|part| *part != Part::KeyHints);
            layout = Layout::new(&content, &parts, margin, height);
        }
        let question_alone = view.discard_asked && !(layout.fits && parts.contains(&Part::Error));
        if question_alone {
            // The next Escape answers it, so it goes before the edited field.
            parts = vec![Part::Error];
            layout = Layout::new(&content, &parts, margin, height);
            layout.fits = layout.rows.iter().all(|&(_, y)| y >= layout.card_y + 4);
        }
        let body = if question_alone {
            // The next key moves the caret in the lines from before the question.
            BodyLines {
                extent: view.body_extent,
                ..BodyLines::default()
            }
        } else if layout.fits && text_width >= MIN_TEXT_WIDTH && parts.contains(&Part::Body) {
            let first_line = view.body_extent.edit_first_line;
            BodyLines::new(&content, text_width, layout.body_lines, first_line)
        } else {
            BodyLines::default()
        };
        Arrangement {
            content,
            parts,
            layout,
            body,
        }
    }

    /// Draws the screen and returns what the next key has to know about it.
    fn render(&mut self, view: &NotesProductView) -> Shown {
        let width = i32::from(self.width);
        let height = i32::from(self.height);
        let margin = (width.min(height) / 16).clamp(8, 24);
        let background = rgba(color(LIGHT_THEME, ColorRole::Canvas));
        self.fill_rect(0, 0, width, height, background);

        let card_width = width - margin * 2;
        let text_width = card_width - CARD_PADDING * 2;
        let mut controls: Vec<_> = view
            .control_labels()
            .into_iter()
            .map(|(code, key)| {
                let label = view.localizer.text(key);
                (code, label, (text_advance(label) + 6).max(15))
            })
            .collect();
        let mut controls_width: i32 = controls
            .iter()
            .map(|&(_, _, w)| w + POINTER_CONTROL_GAP)
            .sum();
        if controls_width > text_width {
            if view.revision_restore.is_some() {
                // The restore action is optional guidance. Keep Cancel visible
                // even when the localized confirmation label does not fit.
                controls.retain(|(code, _, _)| *code != Some(INPUT_KEY_ENTER));
            } else {
                // Adding revision preview must not hide the pre-existing
                // controls when that optional button makes the row too wide.
                controls.retain(|(code, _, _)| *code != Some(INPUT_KEY_PREVIOUS_REVISION));
            }
            controls_width = controls
                .iter()
                .map(|&(_, _, w)| w + POINTER_CONTROL_GAP)
                .sum();
        }
        let Arrangement {
            content,
            parts,
            layout,
            body,
        } = Self::arrange(view, text_width, margin, height);

        if layout.fits && parts.contains(&Part::Heading) {
            let title_tokens = nagi_ui::typography(TypeRole::Title);
            let title_scale = if title_tokens.size_px >= 20 && width >= 360 {
                2
            } else {
                1
            };
            self.draw_line(
                margin,
                margin,
                view.localizer.text("product.surface_title"),
                card_width / title_scale,
                title_scale,
                rgba(color(LIGHT_THEME, ColorRole::TextPrimary)),
            );
        }
        let card_height = layout.card_bottom - layout.card_y;
        if card_width <= 0 || card_height <= 0 {
            return Shown::default();
        }
        self.fill_rect(
            margin,
            layout.card_y,
            card_width,
            card_height,
            rgba(color(LIGHT_THEME, ColorRole::Surface)),
        );
        self.frame_rect(
            margin,
            layout.card_y,
            card_width,
            card_height,
            rgba(color(LIGHT_THEME, ColorRole::Border)),
        );
        if !layout.fits || text_width < MIN_TEXT_WIDTH {
            return Shown::default();
        }

        let line_x = margin + CARD_PADDING;
        let primary = rgba(color(LIGHT_THEME, ColorRole::TextPrimary));
        let secondary = rgba(color(LIGHT_THEME, ColorRole::TextSecondary));
        let [title_field, _] = view.fields();
        let mut body_scrollbar = None;
        for &(part, y) in &layout.rows {
            match part {
                Part::Notice => self.draw_line(
                    line_x,
                    y,
                    content.notice,
                    text_width,
                    1,
                    rgba(color(LIGHT_THEME, ColorRole::Warning)),
                ),
                Part::Detail => self.draw_lines(line_x, y, &content.detail, LINE_HEIGHT, secondary),
                Part::Title if title_field.control.state.focused => {
                    let caret = content.caret.unwrap_or(content.title.len());
                    let (caret, shown) = window_around(content.title, caret, text_width);
                    let before = text_advance(&content.title[shown.start..caret]);
                    self.draw_text(line_x, y, &content.title[shown], 1, primary);
                    self.draw_caret(line_x + before, y);
                    self.draw_focus_frame(line_x, y, text_width, GLYPH_HEIGHT);
                }
                Part::Title => {
                    let ink = if content.untitled { secondary } else { primary };
                    self.draw_line(line_x, y, content.title, text_width, 1, ink)
                }
                Part::Position => {
                    self.draw_line(line_x, y, &content.position, text_width, 1, secondary)
                }
                Part::Body => {
                    body_scrollbar =
                        self.draw_body(line_x, y, text_width, &content, &body, view.body_scroll);
                }
                Part::Error => self.draw_lines(
                    line_x,
                    y,
                    &content.error,
                    LINE_HEIGHT,
                    rgba(color(LIGHT_THEME, ColorRole::Danger)),
                ),
                Part::LeadHint => self.draw_lines(
                    line_x,
                    y,
                    &content.lead_hint,
                    HINT_PITCH,
                    rgba(color(LIGHT_THEME, ColorRole::TextDisabled)),
                ),
                Part::KeyHints | Part::CancelHint => {
                    self.draw_lines(line_x, y, content.hint(part), HINT_PITCH, secondary)
                }
                Part::Heading => {}
            }
        }
        let names_note = content.names_note(&parts);
        let body_wheel_target = layout.rows.iter().find_map(|&(part, y)| {
            (part == Part::Body && body.extent.max_scroll > 0).then_some(WheelTarget {
                x: line_x,
                y,
                width: text_width,
                height: body.extent.visible_lines as i32 * LINE_HEIGHT,
            })
        });
        let delete_question = names_note && content.asking && parts.contains(&Part::Error);
        let discard_question = view.discard_asked && parts.contains(&Part::Error);
        let revision_restore_question =
            view.revision_restore.is_some() && names_note && parts.contains(&Part::Error);
        let mut pointer_controls = Vec::new();
        let control_y = if parts.contains(&Part::Heading) {
            layout.card_y + 1
        } else {
            layout.card_y - POINTER_CONTROL_HEIGHT
        };
        if control_y >= 0 && controls_width <= text_width {
            let mut x = line_x;
            let y = control_y;
            for (code, label, width) in controls {
                if (view.trash && code == Some(INPUT_KEY_ENTER) && !names_note)
                    || (content.asking && code == Some(INPUT_KEY_DELETE) && !delete_question)
                    || (view.discard_asked && !discard_question)
                    || (view.revision_restore.is_some()
                        && code == Some(INPUT_KEY_ENTER)
                        && !revision_restore_question)
                {
                    continue;
                }
                if view.discard_asked && code == Some(INPUT_KEY_ESCAPE) {
                    // A second click at the editing Cancel button must not discard.
                    x = line_x + text_width - width;
                }
                let target = WheelTarget {
                    x,
                    y,
                    width,
                    height: POINTER_CONTROL_HEIGHT,
                };
                self.fill_rect(
                    x,
                    y,
                    width,
                    POINTER_CONTROL_HEIGHT,
                    rgba(color(LIGHT_THEME, ColorRole::Surface)),
                );
                self.frame_rect(
                    x,
                    y,
                    width,
                    POINTER_CONTROL_HEIGHT,
                    rgba(color(LIGHT_THEME, ColorRole::Border)),
                );
                // Each button reserves the full advance of its label plus padding.
                self.draw_text(x + 3, y + 1, label, 1, secondary);
                pointer_controls.push(PointerControl { code, target });
                x += width + POINTER_CONTROL_GAP;
            }
        }
        Shown {
            body: body.extent,
            body_wheel_target,
            body_scrollbar,
            names_note,
            delete_question,
            discard_question,
            revision_restore_question,
            pointer_controls,
        }
    }

    fn draw_body(
        &mut self,
        x: i32,
        y: i32,
        width: i32,
        content: &ScreenContent,
        body: &BodyLines,
        scroll: usize,
    ) -> Option<BodyScrollbar> {
        let BodyExtent {
            visible_lines,
            max_scroll,
            edit_first_line,
            ..
        } = body.extent;
        let ink = rgba(color(LIGHT_THEME, ColorRole::TextPrimary));
        let editing = content.focused == Some(Part::Body);
        let caret = content
            .caret
            .filter(|_| editing)
            .map(|caret| (caret, caret_line(&body.lines, caret)));
        let first_line = if editing {
            edit_first_line
        } else {
            scroll.min(max_scroll)
        };
        let shown = body.lines.iter().skip(first_line).take(visible_lines);
        for (row, line) in shown.enumerate() {
            let y = y + row as i32 * LINE_HEIGHT;
            let text = &content.body[line.clone()];
            self.draw_text(x, y, text, 1, ink);
            // While reading, mark a body that goes on below the last line.
            if row + 1 == visible_lines && first_line < max_scroll {
                let end = text_advance(text.trim_end_matches(' '));
                self.draw_text(x + end, y, ELLIPSIS, 1, ink);
            }
            if let Some((caret, _)) = caret.filter(|&(_, line)| line == first_line + row) {
                // After the space that ends a full line it stays in the field.
                let before = text_advance(&content.body[line.start..caret]);
                self.draw_caret(x + before.min(width), y);
            }
        }
        let height = visible_lines as i32 * LINE_HEIGHT - (LINE_HEIGHT - GLYPH_HEIGHT);
        if editing && visible_lines > 0 {
            self.draw_focus_frame(x, y, width, height);
        }
        (max_scroll > 0).then(|| self.draw_scroll_bar(x + width + 2, y, height, first_line, body))
    }

    /// Shows which part of the body is on screen, in the card's right padding.
    fn draw_scroll_bar(
        &mut self,
        x: i32,
        y: i32,
        height: i32,
        first_line: usize,
        body: &BodyLines,
    ) -> BodyScrollbar {
        let extent = body.extent;
        let share = |lines: usize, of: usize, length: i32| {
            (i64::from(length) * lines as i64 / of.max(1) as i64) as i32
        };
        let bar = share(extent.visible_lines, body.lines.len(), height).clamp(4, height.max(4));
        let travel = height - bar;
        let offset = share(first_line, extent.max_scroll, travel);
        // Keep the active track available in both directions while between
        // the endpoints, even when the thumb moves by less than a full pixel.
        let offset = if first_line > 0 && first_line < extent.max_scroll && travel > 1 {
            offset.clamp(1, travel - 1)
        } else {
            offset
        };
        let track = rgba(color(LIGHT_THEME, ColorRole::Border));
        let thumb = rgba(color(LIGHT_THEME, ColorRole::TextSecondary));
        self.fill_rect(x, y, 2, height, track);
        self.fill_rect(x, y + offset, 2, bar, thumb);
        BodyScrollbar {
            track: WheelTarget {
                x,
                y,
                width: 2,
                height,
            },
            thumb_top: y + offset,
            thumb_bottom: y + offset + bar,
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
        nagi_ui::outline::paint_rect_outline(x, y, width, height, |x, y, width, height| {
            self.fill_rect(x, y, width, height, color);
        });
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

    /// One line, shortened with an ellipsis where it does not fit.
    fn draw_line(
        &mut self,
        x: i32,
        y: i32,
        text: &str,
        max_width: i32,
        scale: i32,
        color: [u8; 4],
    ) {
        if max_width < MIN_TEXT_WIDTH {
            return;
        }
        let (shown, ellipsis) = fit_line(text, max_width);
        self.draw_text(x, y, shown, scale, color);
        self.draw_text(x + text_advance(shown) * scale, y, ellipsis, scale, color);
    }

    fn draw_lines(&mut self, x: i32, y: i32, lines: &[String], pitch: i32, color: [u8; 4]) {
        for (row, line) in lines.iter().enumerate() {
            self.draw_text(x, y + row as i32 * pitch, line, 1, color);
        }
    }

    fn draw_caret(&mut self, x: i32, y: i32) {
        let focus = rgba(color(LIGHT_THEME, ColorRole::Focus));
        self.fill_rect(x, y - 1, 1, GLYPH_HEIGHT + 2, focus);
    }

    /// Frames a field's content with the shared focus treatment.
    fn draw_focus_frame(&mut self, x: i32, y: i32, width: i32, height: i32) {
        let treatment = nagi_ui::focus_treatment();
        let focus = rgba(color(LIGHT_THEME, treatment.color));
        let offset = i32::from(treatment.offset_px);
        for inset in 0..i32::from(treatment.width_px) {
            let grow = offset + 1 + inset;
            self.frame_rect(
                x - grow,
                y - grow,
                width + grow * 2,
                height + grow * 2,
                focus,
            );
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

/// The note text to draw and, while a paragraph is edited, the byte offset in
/// it of the caret in the draft.
fn displayed_body(note: &NoteDocument, view: &NotesProductView) -> (String, Option<usize>) {
    let mut body = String::new();
    let mut caret = None;
    let mut is_first = true;
    let mut push = |text: &str, draft_caret: Option<usize>| {
        // An empty draft keeps its line so that the caret has a place.
        if text.is_empty() && draft_caret.is_none() {
            return;
        }
        if !std::mem::take(&mut is_first) {
            body.push('\n');
        }
        caret = caret.or(draft_caret.map(|draft_caret| body.len() + draft_caret));
        body.push_str(text);
    };
    let draft = view.body_draft.as_ref();
    for block in &note.blocks {
        match draft.filter(|(block_id, _)| *block_id == block.id) {
            Some((_, draft)) => push(draft, Some(view.caret)),
            None => push(&block.search_text(), None),
        }
        if view.new_paragraph_below == Some(block.id) {
            if let Some((_, draft)) = draft {
                push(draft, Some(view.caret));
            }
        }
    }
    (body, caret)
}

/// Whether a line does not end between this and another such character: Latin
/// letters with and without accents, digits and the signs used with them.
fn is_latin(character: char) -> bool {
    character.is_ascii_graphic()
        || matches!(character, '\u{c0}'..='\u{24f}' | '\u{300}'..='\u{36f}'
            | '\u{1e00}'..='\u{1eff}' | '\u{2019}')
}

/// Splits text into drawn lines at newlines and where a line is full. A Latin
/// word goes to the next line whole unless it is wider than a line. The space
/// before it stays on the full line, where it may be past `max_width`.
fn wrap_lines(text: &str, max_width: i32) -> Vec<Range<usize>> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut used = 0;
    // The last place in the line that does not divide a word.
    let mut word = 0;
    let mut previous = '\n';
    for (index, character) in text.char_indices() {
        if character == '\n' {
            lines.push(start..index);
            start = index + 1;
            used = 0;
            previous = character;
            continue;
        }
        if !(is_latin(previous) && is_latin(character)) {
            word = index;
        }
        previous = character;
        let advance = i32::from(glyph(character).advance);
        let ends_line = character == ' ' && used <= max_width;
        // No Latin character is wider than what may be before the word, so the
        // word with this one fits the next line.
        if index > start && used + advance > max_width && !ends_line {
            let end = if word > start { word } else { index };
            lines.push(start..end);
            start = end;
            used = text_advance(&text[start..index]);
        }
        used += advance;
    }
    lines.push(start..text.len());
    lines
}

fn text_advance(text: &str) -> i32 {
    text.chars()
        .map(|character| i32::from(glyph(character).advance))
        .sum()
}

fn wrap_text(text: &str, max_width: i32) -> Vec<String> {
    wrap_lines(text, max_width)
        .into_iter()
        .map(|line| text[line].to_owned())
        .collect()
}

/// Joins key hints into lines, breaking between hints where one line is full.
/// A catalog text may hold several hints with `HINT_SEPARATOR` between them.
fn wrap_entries(hints: &[&str], max_width: i32) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for hint in hints.iter().flat_map(|hint| hint.split(HINT_SEPARATOR)) {
        if let Some(line) = lines.last_mut() {
            let joined = format!("{line}{HINT_SEPARATOR}{hint}");
            if text_advance(&joined) <= max_width {
                *line = joined;
                continue;
            }
        }
        lines.push(hint.to_owned());
    }
    lines
        .iter()
        .flat_map(|line| wrap_text(line, max_width))
        .collect()
}

/// The start of a line that fits `max_width`, and the ellipsis to draw after it
/// when the line had to be shortened.
fn fit_line(text: &str, max_width: i32) -> (&str, &'static str) {
    if text_advance(text) <= max_width {
        return (text, "");
    }
    (shortened_line(text, max_width), ELLIPSIS)
}

/// The start of a line that leaves room for an ellipsis in `max_width`.
fn shortened_line(text: &str, max_width: i32) -> &str {
    let line = text.split('\n').next().unwrap_or_default();
    let first = line.chars().next().map_or(0, char::len_utf8);
    let end = fitting(line.chars(), max_width - text_advance(ELLIPSIS));
    &line[..end.max(first)]
}

/// The line the caret is drawn in. Between two lines of a wrapped text it is
/// at the start of the second, where a typed character goes.
fn caret_line(lines: &[Range<usize>], caret: usize) -> usize {
    lines
        .iter()
        .rposition(|line| line.start <= caret)
        .unwrap_or(0)
}

/// The last place in a line that is not to the right of `column`.
fn caret_at_column(text: &str, lines: &[Range<usize>], line: usize, column: i32) -> usize {
    let Range { start, end } = lines[line].clone();
    // The end of a wrapped line is drawn as the start of the next one.
    let wrapped = lines.get(line + 1).is_some_and(|next| next.start == end);
    let mut used = 0;
    let mut caret = start;
    for (index, character) in text[start..end].char_indices() {
        used += i32::from(glyph(character).advance);
        let after = start + index + character.len_utf8();
        if used > column || (wrapped && after == end) {
            break;
        }
        caret = after;
    }
    caret
}

/// The part of a one-line field to show: as much as fits, with some of the
/// text after the caret where there is any.
fn window_around(text: &str, caret: usize, max_width: i32) -> (usize, Range<usize>) {
    caret_window_by_advance(text, caret, max_width, |c| i32::from(glyph(c).advance))
}

/// The length in bytes of the first characters that fit.
fn fitting(characters: impl Iterator<Item = char>, max_width: i32) -> usize {
    let mut used = 0;
    characters
        .take_while(|&character| {
            used += i32::from(glyph(character).advance);
            used <= max_width
        })
        .map(char::len_utf8)
        .sum()
}

#[cfg(all(not(test), target_os = "linux", feature = "linux-product"))]
fn next_product_object_id() -> Option<ObjectId> {
    let mut bytes = [0_u8; 8];
    let mut filled = 0;
    while filled < bytes.len() {
        // SAFETY: the buffer is writable for `bytes.len() - filled` bytes and
        // the syscall receives that exact remaining length.
        let result = unsafe {
            libc::getrandom(bytes[filled..].as_mut_ptr().cast(), bytes.len() - filled, 0)
        };
        if result < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return None;
        }
        if result == 0 {
            return None;
        }
        filled += result as usize;
    }
    let value = u64::from_ne_bytes(bytes);
    (value != 0).then_some(ObjectId(value))
}

#[cfg(test)]
fn next_product_object_id() -> Option<ObjectId> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    Some(ObjectId(
        0x4e41_4749_0000_0000 | NEXT_ID.fetch_add(1, Ordering::Relaxed),
    ))
}

#[cfg(all(not(test), not(all(target_os = "linux", feature = "linux-product"))))]
fn next_product_object_id() -> Option<ObjectId> {
    None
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

#[cfg(test)]
mod caret_tests;
#[cfg(test)]
mod delete_tests;
#[cfg(test)]
mod discard_tests;
#[cfg(test)]
mod edit_rows_tests;
#[cfg(test)]
mod fit_sweep_tests;
#[cfg(test)]
mod layout_tests;
#[cfg(test)]
mod paragraph_tests;
#[cfg(test)]
mod queued_input_tests;
#[cfg(test)]
mod refusal_tests;
#[cfg(test)]
mod reload_tests;
#[cfg(test)]
mod trash_tests;
#[cfg(test)]
mod typing_tests;
#[cfg(test)]
mod wrap_tests;

fn glyph(character: char) -> Glyph {
    lookup_glyph(character).unwrap_or(Glyph {
        rows: [0x1f, 0x11, 0x15, 0x11, 0x15, 0x11, 0x1f, 0, 0],
        width: 5,
        height: 7,
        advance: 7,
    })
}

/// Whether any character is drawn as itself, not blank or as the box that
/// stands for a missing glyph.
fn has_readable_glyph(text: &str) -> bool {
    text.chars()
        .filter_map(lookup_glyph)
        .any(|glyph| glyph.rows.iter().any(|&row| row != 0))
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
    use super::layout_tests::discard;
    use super::{
        glyph, lookup_glyph, rgba, NotesProductCanvas, NotesProductView, ProductInputOutcome,
        ProductStorageState, INPUT_KEY_BACKSPACE, INPUT_KEY_DELETE, LIGHT_THEME,
    };
    use crate::{
        surface::PRODUCT_NOTES_APP_ID, Block, BlockKind, InMemoryNoteStore, Locale, NoteDocument,
        NoteStore, ObjectId, StoreError, Timestamp,
    };
    use nagi_abi::{
        INPUT_KEY_DOWN, INPUT_KEY_ENTER, INPUT_KEY_ESCAPE, INPUT_KEY_TAB, INPUT_KEY_UP,
    };
    use nagi_desktop_surface_contract::{
        InputSecurityMode, SurfaceClientConfig, SurfaceInputEvent, SurfaceInputKind,
        SurfaceOwnerBinding, SurfaceReady, SurfaceServer,
    };
    use nagi_ui::{color, AccessibleField, AccessibleRole, ColorRole};
    use std::{
        os::unix::net::UnixStream,
        sync::{
            atomic::{AtomicUsize, Ordering},
            Arc, Mutex,
        },
        thread,
    };

    #[test]
    fn opening_a_note_selects_only_the_current_live_target() {
        let store = Arc::new(InMemoryNoteStore::new());
        let target = NoteDocument::new(ObjectId(1), "Selected", Timestamp(1));
        let mut target = store.commit(&target, 0).unwrap();
        let other = NoteDocument::new(ObjectId(2), "Other", Timestamp(2));
        store.commit(&other, 0).unwrap();
        target.title = "Current revision".to_owned();
        let mut target = store.commit(&target, target.revision).unwrap();

        let view = NotesProductView::opening_note(Locale::EnUs, store.clone(), target.id).unwrap();
        assert_eq!(view.notes[view.selected_index].id, target.id);
        assert_eq!(view.selected_document.as_ref(), Some(&target));

        let missing = NotesProductView::opening_note(Locale::EnUs, store.clone(), ObjectId(3));
        assert_eq!(
            missing.err().unwrap().kind(),
            std::io::ErrorKind::PermissionDenied
        );

        target.deleted = true;
        store.commit(&target, target.revision).unwrap();
        let deleted = NotesProductView::opening_note(Locale::EnUs, store, target.id);
        assert_eq!(
            deleted.err().unwrap().kind(),
            std::io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn opening_a_note_does_not_use_a_revision_from_a_stale_listing() {
        struct StaleListing {
            store: InMemoryNoteStore,
            listed: Vec<crate::NoteSummary>,
        }

        impl NoteStore for StaleListing {
            fn list(&self, _: bool) -> Result<Vec<crate::NoteSummary>, StoreError> {
                Ok(self.listed.clone())
            }

            fn load(&self, id: ObjectId) -> Result<Option<NoteDocument>, StoreError> {
                self.store.load(id)
            }

            fn load_revision(
                &self,
                _: ObjectId,
                _: u64,
            ) -> Result<Option<NoteDocument>, StoreError> {
                panic!("opening a selected target must not read historical revisions")
            }

            fn commit(&self, _: &NoteDocument, _: u64) -> Result<NoteDocument, StoreError> {
                panic!("opening a selected target must not write")
            }
        }

        let store = InMemoryNoteStore::new();
        let original = NoteDocument::new(ObjectId(1), "Selected", Timestamp(1));
        let mut saved = store.commit(&original, 0).unwrap();
        let listed = store.list(false).unwrap();
        saved.deleted = true;
        store.commit(&saved, saved.revision).unwrap();

        let result = NotesProductView::opening_note(
            Locale::EnUs,
            Arc::new(StaleListing { store, listed }),
            original.id,
        );
        assert_eq!(
            result.err().unwrap().kind(),
            std::io::ErrorKind::PermissionDenied
        );
    }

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

    struct BodyReadbackUnknownStore {
        inner: InMemoryNoteStore,
        commits: AtomicUsize,
    }

    impl NoteStore for BodyReadbackUnknownStore {
        fn list(&self, include_deleted: bool) -> Result<Vec<crate::NoteSummary>, StoreError> {
            self.inner.list(include_deleted)
        }

        fn load(&self, id: ObjectId) -> Result<Option<NoteDocument>, StoreError> {
            self.inner.load(id)
        }

        fn load_revision(
            &self,
            id: ObjectId,
            revision: u64,
        ) -> Result<Option<NoteDocument>, StoreError> {
            self.inner.load_revision(id, revision)
        }

        fn commit(
            &self,
            note: &NoteDocument,
            expected_revision: u64,
        ) -> Result<NoteDocument, StoreError> {
            self.commits.fetch_add(1, Ordering::SeqCst);
            self.inner.commit(note, expected_revision)?;
            Err(StoreError::OutcomeUnknown)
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
    fn previous_revision_restore_requires_a_drawn_confirmation_and_exact_revision() {
        check_previous_revision_restore(false);
    }

    #[test]
    fn previous_revision_restore_displays_uncertainty_at_the_first_failed_reply() {
        check_previous_revision_restore(true);
    }

    #[test]
    fn queued_restore_confirmation_requires_input_received_after_presentation() {
        check_previous_revision_restore_input(false, true);
    }

    #[test]
    fn restore_confirmation_without_trusted_input_context_fails_closed() {
        use super::{received_input_without_context, RevisionRestore, INPUT_KEY_ENTER};

        let store = Arc::new(InMemoryNoteStore::new());
        let id = ObjectId(0x7a);
        let previous = store
            .commit(&NoteDocument::new(id, "Previous", Timestamp(1)), 0)
            .unwrap();
        let mut current = previous.clone();
        current.title = "Current".to_owned();
        let current = store.commit(&current, previous.revision).unwrap();
        let mut view = NotesProductView::with_store(Locale::EnUs, store.clone());
        view.revision_restore = Some(RevisionRestore {
            preview: previous,
            expected_revision: current.revision,
            shown: false,
            presented_frame_id: None,
        });

        let (sender, receiver) = std::sync::mpsc::channel();
        sender
            .send(Ok(Some(received_input_without_context(key(
                INPUT_KEY_ENTER,
                true,
            )))))
            .unwrap();
        drop(sender);
        let mut canvas = NotesProductCanvas::for_assignment(640, 480).unwrap();
        super::drive_surface(&mut view, &receiver, std::time::Instant::now, |view| {
            view.draw(&mut canvas);
            Ok(1)
        })
        .unwrap();

        assert!(view
            .revision_restore
            .as_ref()
            .is_some_and(|restore| restore.shown));
        assert_eq!(store.load(id).unwrap().unwrap().revision, current.revision);
    }

    #[test]
    fn restore_pointer_confirmation_without_trusted_input_context_fails_closed() {
        use super::{received_input_without_context, RevisionRestore, INPUT_KEY_ENTER};

        let store = Arc::new(InMemoryNoteStore::new());
        let id = ObjectId(0x7c);
        let previous = store
            .commit(&NoteDocument::new(id, "Previous", Timestamp(1)), 0)
            .unwrap();
        let mut current = previous.clone();
        current.title = "Current".to_owned();
        let current = store.commit(&current, previous.revision).unwrap();
        let mut view = NotesProductView::with_store(Locale::EnUs, store.clone());
        view.revision_restore = Some(RevisionRestore {
            preview: previous,
            expected_revision: current.revision,
            shown: false,
            presented_frame_id: None,
        });
        let mut canvas = NotesProductCanvas::for_assignment(640, 480).unwrap();
        view.draw(&mut canvas);
        let restore = view
            .pointer_controls
            .iter()
            .find(|control| control.code == Some(INPUT_KEY_ENTER))
            .expect("restore prompt has a Restore control")
            .target;
        let event = SurfaceInputEvent {
            surface_id: 1,
            surface_generation: 1,
            focus_generation: 1,
            sequence: 2,
            kind: SurfaceInputKind::PointerButton {
                button: super::SURFACE_PRIMARY_BUTTON,
                pressed: true,
                x: (restore.x + restore.width / 2) as u16,
                y: (restore.y + restore.height / 2) as u16,
            },
        };
        let (sender, receiver) = std::sync::mpsc::channel();
        sender
            .send(Ok(Some(received_input_without_context(event))))
            .unwrap();
        drop(sender);

        super::drive_surface(&mut view, &receiver, std::time::Instant::now, |view| {
            view.draw(&mut canvas);
            Ok(1)
        })
        .unwrap();

        assert!(view.revision_restore.is_some());
        assert_eq!(store.load(id).unwrap().unwrap().revision, current.revision);
    }

    #[test]
    fn restore_cancel_pointer_remains_available_without_trusted_input_context() {
        use super::{received_input_without_context, RevisionRestore, SURFACE_PRIMARY_BUTTON};

        let store = Arc::new(InMemoryNoteStore::new());
        let id = ObjectId(0x7b);
        let previous = store
            .commit(&NoteDocument::new(id, "Previous", Timestamp(1)), 0)
            .unwrap();
        let mut current = previous.clone();
        current.title = "Current".to_owned();
        let current = store.commit(&current, previous.revision).unwrap();
        let mut view = NotesProductView::with_store(Locale::EnUs, store.clone());
        view.revision_restore = Some(RevisionRestore {
            preview: previous,
            expected_revision: current.revision,
            shown: false,
            presented_frame_id: None,
        });
        let mut canvas = NotesProductCanvas::for_assignment(640, 480).unwrap();
        view.draw(&mut canvas);
        let cancel = view
            .pointer_controls
            .iter()
            .find(|control| control.code == Some(INPUT_KEY_ESCAPE))
            .expect("restore prompt has a Cancel control")
            .target;
        let event = SurfaceInputEvent {
            surface_id: 1,
            surface_generation: 1,
            focus_generation: 1,
            sequence: 2,
            kind: SurfaceInputKind::PointerButton {
                button: SURFACE_PRIMARY_BUTTON,
                pressed: true,
                x: (cancel.x + cancel.width / 2) as u16,
                y: (cancel.y + cancel.height / 2) as u16,
            },
        };
        let (sender, receiver) = std::sync::mpsc::channel();
        sender
            .send(Ok(Some(received_input_without_context(event))))
            .unwrap();
        drop(sender);

        super::drive_surface(&mut view, &receiver, std::time::Instant::now, |view| {
            view.draw(&mut canvas);
            Ok(1)
        })
        .unwrap();

        assert!(view.revision_restore.is_none());
        assert_eq!(store.load(id).unwrap().unwrap().revision, current.revision);
    }

    #[test]
    fn previous_revision_preview_keeps_paging_controls_and_question() {
        use super::{RevisionRestore, INPUT_KEY_PAGE_DOWN, INPUT_KEY_PAGE_UP};

        let store = Arc::new(InMemoryNoteStore::new());
        let id = ObjectId(0x77);
        let mut previous = NoteDocument::new(id, "Previous", Timestamp(1));
        previous.blocks.push(Block::new(
            ObjectId(0x78),
            BlockKind::Paragraph(
                (0..80)
                    .map(|line| format!("revision line {line}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
        ));
        let previous = store.commit(&previous, 0).unwrap();
        let mut current = previous.clone();
        current.title = "Current".to_owned();
        store.commit(&current, previous.revision).unwrap();

        let mut view = NotesProductView::with_store(Locale::EnUs, store);
        view.revision_restore = Some(RevisionRestore {
            preview: previous,
            expected_revision: 2,
            shown: false,
            presented_frame_id: None,
        });
        let mut canvas = NotesProductCanvas::for_assignment(640, 480).unwrap();
        view.draw(&mut canvas);
        assert!(view.body_extent.max_scroll > 0);

        assert_eq!(
            view.apply_input(key(INPUT_KEY_PAGE_DOWN, true)),
            ProductInputOutcome::Refresh
        );
        assert!(view.revision_restore.is_some());
        assert!(view.body_scroll > 0);
        assert_eq!(
            view.apply_input(key(INPUT_KEY_PAGE_UP, true)),
            ProductInputOutcome::Refresh
        );
        assert!(view.revision_restore.is_some());
        assert_eq!(view.body_scroll, 0);
    }

    #[test]
    fn revision_restore_conflict_reloads_the_same_note_before_reporting_rejection() {
        use super::INPUT_KEY_PREVIOUS_REVISION;
        use crate::owner_channel::{self as wire, OwnerChannelNoteStore, Reply, Request};

        let (app, mut owner) = UnixStream::pair().unwrap();
        let channel = Arc::new(OwnerChannelNoteStore::new(app).unwrap());
        let id = ObjectId(0x79);
        let store = Arc::new(InMemoryNoteStore::new());
        let previous = store
            .commit(&NoteDocument::new(id, "Previous", Timestamp(1)), 0)
            .unwrap();
        let mut current = previous.clone();
        current.title = "Current".to_owned();
        store.commit(&current, previous.revision).unwrap();

        let mut view = NotesProductView::with_store(Locale::EnUs, store.clone());
        view.restore_owner = Some(channel);
        let owner_store = store.clone();
        let thread = thread::spawn(move || {
            let preview_request = wire::read_request(&mut owner).unwrap();
            assert!(matches!(
                preview_request,
                Request::LoadRevision {
                    id: 0x79,
                    revision: 1
                }
            ));
            wire::write_reply(&mut owner, &wire::dispatch(&*owner_store, preview_request)).unwrap();

            let restore_request = wire::read_request(&mut owner).unwrap();
            assert!(matches!(
                restore_request,
                Request::RestoreRevision {
                    id: 0x79,
                    saved_revision: 1,
                    expected_revision: 2
                }
            ));
            let mut concurrent = owner_store.load(id).unwrap().unwrap();
            concurrent.title = "Concurrent edit".to_owned();
            let concurrent = owner_store.commit(&concurrent, 2).unwrap();
            wire::write_reply(
                &mut owner,
                &Reply::Rejected {
                    error: wire::WireStoreError::RevisionConflict {
                        expected: 2,
                        actual: concurrent.revision,
                    },
                },
            )
            .unwrap();
        });

        assert_eq!(
            view.apply_input(key(INPUT_KEY_PREVIOUS_REVISION, true)),
            ProductInputOutcome::Refresh
        );
        let mut canvas = NotesProductCanvas::for_assignment(640, 480).unwrap();
        view.draw(&mut canvas);
        assert!(view.revision_restore.as_ref().unwrap().shown);
        assert_eq!(
            view.apply_input(key(INPUT_KEY_ENTER, true)),
            ProductInputOutcome::SaveRejected
        );
        thread.join().unwrap();

        let latest = store.load(id).unwrap().unwrap();
        assert_eq!(latest.revision, 3);
        assert_eq!(latest.title, "Concurrent edit");
        assert_eq!(view.selected_document.as_ref(), Some(&latest));
        assert_eq!(view.notes[view.selected_index].id, id);
        assert_eq!(view.notes[view.selected_index].revision, 3);
        assert!(!view.write_outcome_unknown);
        assert!(view.revision_restore.is_none());
        assert_eq!(view.restore_notice, Some("product.restore_rejected"));
    }

    #[test]
    fn narrow_revision_restore_controls_keep_cancel_when_restore_label_does_not_fit() {
        use super::{RevisionRestore, CARD_PADDING, POINTER_CONTROL_GAP};

        let (mut view, _) = open_note(Locale::EnUs, "Current", "Current body");
        let current = view.selected_document.as_ref().unwrap().clone();
        let mut previous = current.clone();
        previous.revision = current.revision.saturating_sub(1).max(1);
        previous.title = "Previous".to_owned();
        view.revision_restore = Some(RevisionRestore {
            preview: previous,
            expected_revision: current.revision.saturating_add(1),
            shown: false,
            presented_frame_id: None,
        });

        let cancel_width = (super::text_advance(view.localizer.text("product.pointer_cancel")) + 6)
            .max(15)
            + POINTER_CONTROL_GAP;
        let restore_width =
            (super::text_advance(view.localizer.text("product.pointer_restore")) + 6).max(15)
                + POINTER_CONTROL_GAP;
        let width = (96..=320)
            .find(|&width| {
                let margin = (width.min(480) / 16).clamp(8, 24);
                let text_width = width - margin * 2 - CARD_PADDING * 2;
                text_width >= cancel_width && text_width < cancel_width + restore_width
            })
            .expect("fixture width lets Cancel fit but not both restore controls");
        let mut canvas = NotesProductCanvas::for_assignment(width as u16, 480).unwrap();
        view.draw(&mut canvas);

        assert!(view
            .pointer_controls
            .iter()
            .any(|control| control.code == Some(INPUT_KEY_ESCAPE)));
        assert!(!view
            .pointer_controls
            .iter()
            .any(|control| control.code == Some(INPUT_KEY_ENTER)));
        assert!(view.revision_restore.is_some());
        assert_eq!(
            view.revision_restore.as_ref().unwrap().preview.title,
            "Previous"
        );
        assert_eq!(view.selected_document.as_ref(), Some(&current));
        assert_eq!(view.restore_notice, None);
    }

    #[test]
    fn narrow_note_keeps_existing_controls_when_revision_button_does_not_fit() {
        use super::INPUT_KEY_PREVIOUS_REVISION;
        use crate::owner_channel::OwnerChannelNoteStore;

        let (child, _owner) = UnixStream::pair().unwrap();
        let restore_owner = Arc::new(OwnerChannelNoteStore::new(child).unwrap());
        let store = Arc::new(InMemoryNoteStore::new());
        let previous = store
            .commit(
                &NoteDocument::new(ObjectId(0x79), "Previous", Timestamp(1)),
                0,
            )
            .unwrap();
        let mut current = previous.clone();
        current.title = "Current".to_owned();
        store.commit(&current, previous.revision).unwrap();

        let mut view = NotesProductView::with_store(Locale::EnUs, store);
        view.restore_owner = Some(restore_owner);
        let mut canvas = NotesProductCanvas::for_assignment(320, 200).unwrap();
        view.draw(&mut canvas);

        for code in [
            INPUT_KEY_ENTER,
            INPUT_KEY_TAB,
            INPUT_KEY_DELETE,
            INPUT_KEY_ESCAPE,
        ] {
            assert!(
                view.pointer_controls
                    .iter()
                    .any(|control| control.code == Some(code)),
                "existing control {code} was hidden"
            );
        }
        assert!(!view
            .pointer_controls
            .iter()
            .any(|control| control.code == Some(INPUT_KEY_PREVIOUS_REVISION)));
    }

    fn check_previous_revision_restore(reply_unknown: bool) {
        check_previous_revision_restore_input(reply_unknown, false);
    }

    fn check_previous_revision_restore_input(reply_unknown: bool, queued: bool) {
        use super::INPUT_KEY_PREVIOUS_REVISION;
        use crate::owner_channel::{self as wire, OwnerChannelNoteStore, Reply, Request};
        let (app, mut owner) = UnixStream::pair().unwrap();
        let channel = Arc::new(OwnerChannelNoteStore::new(app).unwrap());
        let id = ObjectId(7);
        let store = Arc::new(InMemoryNoteStore::new());
        let first = store
            .commit(&NoteDocument::new(id, "Old title", Timestamp(1)), 0)
            .unwrap();
        let mut current = first.clone();
        current.title = "Current title".to_owned();
        let current = store.commit(&current, 1).unwrap();
        let mut view = NotesProductView::with_store(Locale::EnUs, store.clone());
        view.restore_owner = Some(channel);
        let owner_store = store.clone();
        let thread = std::thread::spawn(move || {
            let store = owner_store;
            let preview = wire::read_request(&mut owner).unwrap();
            assert!(matches!(
                preview,
                Request::LoadRevision { id: 7, revision: 1 }
            ));
            wire::write_reply(&mut owner, &wire::dispatch(&*store, preview)).unwrap();
            let request = wire::read_request(&mut owner).unwrap();
            assert!(matches!(
                request,
                Request::RestoreRevision {
                    id: 7,
                    saved_revision: 1,
                    expected_revision: 2
                }
            ));
            let mut restored = first;
            restored.revision = current.revision;
            let restored = store.commit(&restored, 2).unwrap();
            let reply = if reply_unknown {
                Reply::Rejected {
                    error: wire::WireStoreError::OutcomeUnknown,
                }
            } else {
                wire::restored(&restored, false)
            };
            wire::write_reply(&mut owner, &reply).unwrap();
        });
        let outcome = if queued {
            let clock = std::time::Instant::now();
            let (sender, receiver) = std::sync::mpsc::channel();
            // The second key was already in the kernel queue before the
            // confirmation frame was committed. Its socket dispatch can run
            // later, so only the evdev origin timestamp proves it is stale.
            sender
                .send(Ok(Some(super::received_input_context(
                    key(INPUT_KEY_PREVIOUS_REVISION, true),
                    120,
                    1,
                    100,
                ))))
                .unwrap();
            sender
                .send(Ok(Some(super::received_input_context(
                    key(INPUT_KEY_ENTER, true),
                    150,
                    2,
                    200,
                ))))
                .unwrap();
            drop(sender);
            let mut canvas = NotesProductCanvas::for_assignment(640, 480).unwrap();
            let mut frames = 0;
            super::drive_surface(
                &mut view,
                &receiver,
                || clock,
                |view| {
                    frames += 1;
                    view.draw(&mut canvas);
                    Ok(frames)
                },
            )
            .unwrap();
            assert_eq!(frames, 2);
            assert!(view.revision_restore.is_some());
            assert_eq!(store.load(id).unwrap().unwrap().revision, 2);

            let (sender, receiver) = std::sync::mpsc::channel();
            sender
                .send(Ok(Some(super::received_input_context(
                    key(INPUT_KEY_ENTER, true),
                    400,
                    3,
                    300,
                ))))
                .unwrap();
            drop(sender);
            super::drive_surface(
                &mut view,
                &receiver,
                || clock,
                |view| {
                    view.draw(&mut canvas);
                    Ok(3)
                },
            )
            .unwrap();
            ProductInputOutcome::Refresh
        } else {
            assert_eq!(
                view.apply_input(key(INPUT_KEY_PREVIOUS_REVISION, true)),
                ProductInputOutcome::Refresh
            );
            assert_eq!(
                view.apply_input(key(INPUT_KEY_ENTER, true)),
                ProductInputOutcome::Unchanged
            );
            let mut canvas = NotesProductCanvas::for_assignment(640, 480).unwrap();
            view.draw(&mut canvas);
            assert!(view.revision_restore.as_ref().unwrap().shown);
            view.apply_input(key(INPUT_KEY_ENTER, true))
        };
        thread.join().unwrap();
        let saved = store.load(id).unwrap().unwrap();
        assert_eq!((saved.revision, saved.title.as_str()), (3, "Old title"));
        if reply_unknown {
            assert_eq!(outcome, ProductInputOutcome::SaveRejected);
            assert!(view.write_outcome_unknown);
            assert!(!view.can_preview_revision());
            assert_eq!(view.selected_document.as_ref().unwrap().revision, 2);
            assert_eq!(view.restore_notice, Some("product.save_unconfirmed_reopen"));
        } else {
            assert_eq!(outcome, ProductInputOutcome::Refresh);
            assert_eq!(view.selected_document.as_ref(), Some(&saved));
            assert_eq!(
                view.restore_notice,
                Some("product.restore_activity_unconfirmed")
            );
        }
    }

    #[test]
    fn pointer_previous_and_next_glyphs_are_drawn_in_both_locales() {
        use super::layout_tests::{note, open};
        let ink = rgba(color(LIGHT_THEME, ColorRole::TextSecondary));
        for locale in [Locale::EnUs, Locale::JaJp] {
            let mut view = open(locale, &[note(1, Some("First")), note(2, Some("Second"))]);
            let mut canvas = NotesProductCanvas::for_assignment(320, 200).unwrap();
            view.draw(&mut canvas);

            for (code, label) in [(INPUT_KEY_UP, '<'), (INPUT_KEY_DOWN, '>')] {
                let target = view
                    .pointer_controls
                    .iter()
                    .find(|button| button.code == Some(code))
                    .unwrap()
                    .target;
                let expected = glyph(label);
                let mut lit = 0;
                for (dy, bits) in expected
                    .rows
                    .iter()
                    .enumerate()
                    .take(usize::from(expected.height))
                {
                    for dx in 0..expected.width {
                        let x = (target.x + 3 + i32::from(dx)) as usize;
                        let y = (target.y + 1) as usize + dy;
                        let offset = (y * usize::from(canvas.width) + x) * 4;
                        if bits & (1 << (expected.width - dx - 1)) != 0 {
                            assert_eq!(
                                &canvas.pixels[offset..offset + 4],
                                &ink,
                                "{locale:?} {label}"
                            );
                            lit += 1;
                        }
                    }
                }
                assert!(lit > 0);
            }
        }
    }

    #[test]
    fn pointer_notes_controls_follow_the_drawn_view_and_confirmation() {
        // The focused Desktop surface carries button 1, as sent by the release pointer reader.
        const PRIMARY: u16 = 1;

        let (mut view, _) = open_note(Locale::EnUs, "First", "Body");
        let mut canvas = NotesProductCanvas::for_assignment(320, 200).unwrap();
        let click = |view: &mut NotesProductView, canvas: &mut NotesProductCanvas, code| {
            view.draw(canvas);
            let target = view
                .pointer_controls
                .iter()
                .find(|control| control.code == code)
                .unwrap_or_else(|| panic!("missing drawn button {code:?}"))
                .target;
            view.apply_input(SurfaceInputEvent {
                kind: SurfaceInputKind::PointerButton {
                    x: target.x as u16,
                    y: target.y as u16,
                    button: PRIMARY,
                    pressed: true,
                },
                ..key(0, false)
            })
        };

        view.draw(&mut canvas);
        let target = view
            .pointer_controls
            .iter()
            .find(|control| control.code == Some(INPUT_KEY_ENTER))
            .unwrap()
            .target;
        for (button, pressed) in [(PRIMARY, false), (2, true), (0x110, true)] {
            let event = SurfaceInputEvent {
                kind: SurfaceInputKind::PointerButton {
                    x: target.x as u16,
                    y: target.y as u16,
                    button,
                    pressed,
                },
                ..key(0, false)
            };
            assert_eq!(view.apply_input(event), ProductInputOutcome::Unchanged);
        }

        assert_eq!(
            click(&mut view, &mut canvas, Some(super::INPUT_KEY_NEW_NOTE)),
            ProductInputOutcome::Refresh
        );
        assert!(view.title_draft.is_some());
        assert_eq!(
            view.apply_input(key(30, true)),
            ProductInputOutcome::Refresh
        );
        click(&mut view, &mut canvas, Some(INPUT_KEY_ENTER));
        assert_eq!(view.notes.len(), 2);

        let newest = view.selected_index;
        click(&mut view, &mut canvas, Some(INPUT_KEY_DOWN));
        assert_ne!(view.selected_index, newest);
        click(&mut view, &mut canvas, Some(INPUT_KEY_TAB));
        assert!(view.body_draft.is_some());
        press(&mut view, 30);
        click(&mut view, &mut canvas, Some(INPUT_KEY_ESCAPE));
        assert!(view.discard_asked);
        click(&mut view, &mut canvas, None);
        assert!(view.has_unsaved_text() && !view.discard_asked);
        click(&mut view, &mut canvas, Some(INPUT_KEY_ESCAPE));
        click(&mut view, &mut canvas, Some(INPUT_KEY_ESCAPE));
        assert!(view.body_draft.is_none());

        click(&mut view, &mut canvas, Some(super::INPUT_KEY_DELETE));
        assert_eq!(view.notes.len(), 2);
        click(&mut view, &mut canvas, Some(INPUT_KEY_ESCAPE));
        assert_eq!(view.notes.len(), 2);
        click(&mut view, &mut canvas, Some(super::INPUT_KEY_DELETE));
        click(&mut view, &mut canvas, Some(super::INPUT_KEY_DELETE));
        assert_eq!(view.notes.len(), 1);
        click(&mut view, &mut canvas, Some(super::INPUT_KEY_TRASH));
        assert!(view.trash);
        click(&mut view, &mut canvas, Some(INPUT_KEY_ENTER));
        assert!(view.trash);
        click(&mut view, &mut canvas, Some(INPUT_KEY_ESCAPE));
        assert!(!view.trash);
        assert_eq!(view.notes.len(), 2);
    }

    #[test]
    fn notes_with_unavailable_storage_can_be_closed_with_the_pointer() {
        for locale in [Locale::EnUs, Locale::JaJp] {
            let mut view = NotesProductView::new(locale);
            assert_eq!(view.storage_state, ProductStorageState::Unavailable);
            let mut canvas = NotesProductCanvas::for_assignment(320, 200).unwrap();
            view.draw(&mut canvas);
            assert_eq!(view.pointer_controls.len(), 1);
            let close = &view.pointer_controls[0];
            assert_eq!(close.code, Some(INPUT_KEY_ESCAPE));
            assert_eq!(
                view.apply_input(SurfaceInputEvent {
                    kind: SurfaceInputKind::PointerButton {
                        x: close.target.x as u16,
                        y: close.target.y as u16,
                        button: 1,
                        pressed: true,
                    },
                    ..key(0, false)
                }),
                ProductInputOutcome::Close
            );
        }
    }

    #[test]
    fn refocused_notes_drops_shift_from_the_previous_focus() {
        let store = Arc::new(InMemoryNoteStore::new());
        store
            .commit(&NoteDocument::new(ObjectId(7), "Title", Timestamp(1)), 0)
            .unwrap();
        let mut view = NotesProductView::with_store(Locale::EnUs, store);

        view.apply_input(key(INPUT_KEY_ENTER, true));
        view.apply_input(key(super::INPUT_KEY_LEFT_SHIFT, true));
        view.apply_input(key(30, true));
        view.apply_input(SurfaceInputEvent {
            focus_generation: 2,
            ..key(30, true)
        });
        assert_eq!(view.title_draft.as_deref(), Some("TitleAa"));

        view.apply_input(SurfaceInputEvent {
            focus_generation: 2,
            ..key(super::INPUT_KEY_RIGHT_SHIFT, true)
        });
        view.apply_input(SurfaceInputEvent {
            focus_generation: 2,
            ..key(30, true)
        });
        assert_eq!(view.title_draft.as_deref(), Some("TitleAaA"));
    }

    #[test]
    fn wheel_scrolls_visible_note_body_only_and_drops_old_focus_remainder() {
        use super::{BodyExtent, WheelTarget};

        let mut view = NotesProductView::new(Locale::EnUs);
        view.body_extent = BodyExtent {
            visible_lines: 3,
            max_scroll: 8,
            ..BodyExtent::default()
        };
        view.body_wheel_target = Some(WheelTarget {
            x: 10,
            y: 20,
            width: 100,
            height: 36,
        });
        let wheel = |x, vertical, focus_generation| SurfaceInputEvent {
            focus_generation,
            kind: SurfaceInputKind::PointerWheel {
                x,
                y: 30,
                horizontal: 0,
                vertical,
            },
            ..key(0, false)
        };
        assert_eq!(
            view.apply_input(wheel(5, -120, 1)),
            ProductInputOutcome::Unchanged
        );
        assert_eq!(
            view.apply_input(wheel(15, -60, 1)),
            ProductInputOutcome::Unchanged
        );
        assert_eq!(
            view.apply_input(wheel(15, -60, 2)),
            ProductInputOutcome::Unchanged
        );
        assert_eq!(
            view.apply_input(wheel(15, -60, 2)),
            ProductInputOutcome::Refresh
        );
        assert_eq!(view.body_scroll, 3);
        assert_eq!(
            view.apply_input(wheel(15, 120, 2)),
            ProductInputOutcome::Refresh
        );
        assert_eq!(view.body_scroll, 0);
        assert_eq!(
            view.apply_input(wheel(15, 60, 2)),
            ProductInputOutcome::Unchanged
        );
        assert_eq!(
            view.apply_input(wheel(15, -120, 2)),
            ProductInputOutcome::Refresh
        );
        assert_eq!(view.body_scroll, 3);
        assert_eq!(
            view.apply_input(wheel(15, -32768, 2)),
            ProductInputOutcome::Refresh
        );
        assert_eq!(view.body_scroll, 8);
        assert_eq!(
            view.apply_input(wheel(15, -60, 2)),
            ProductInputOutcome::Unchanged
        );
        assert_eq!(
            view.apply_input(wheel(15, 120, 2)),
            ProductInputOutcome::Refresh
        );
        assert_eq!(view.body_scroll, 5);
    }

    #[test]
    fn product_save_input_is_rejected_and_escape_closes() {
        let mut view = NotesProductView::new(Locale::JaJp);
        assert_eq!(
            view.apply_input(key(INPUT_KEY_ENTER, true)),
            ProductInputOutcome::SaveRejected
        );
        assert_eq!(view.refusal, Some(super::Refusal::Unconfirmed));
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
    fn product_key_mapping_accepts_ascii_alphanumeric_only() {
        assert_eq!(super::key_alphanumeric(30), Some(b'a'));
        assert_eq!(super::key_alphanumeric(2), Some(b'1'));
        assert_eq!(super::key_alphanumeric(12), None);
        assert_eq!(super::key_alphanumeric(42), None);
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
        view.refusal = Some(super::Refusal::Unconfirmed);
        canvas.render(&view);
        assert_ne!(canvas.pixels, before);
        assert_eq!(glyph('保').width, 9);
        for key in crate::Localizer::required_keys() {
            let text = view.localizer.text(key);
            let missing = text
                .chars()
                .filter(|character| !character.is_ascii())
                .find(|character| lookup_glyph(*character).is_none());
            assert!(
                missing.is_none(),
                "missing Japanese glyph {missing:?} in {text}"
            );
        }
        assert!(canvas
            .pixels
            .chunks_exact(4)
            .any(|pixel| pixel != [0, 0, 0, 0]));
    }

    #[test]
    fn product_reads_selected_exact_revision_and_cancels_uncommitted_title_edit() {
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
            ProductInputOutcome::Refresh
        );
        assert_eq!(view.title_draft.as_deref(), Some("Latest title"));
        assert_eq!(
            view.apply_input(key(30, true)),
            ProductInputOutcome::Refresh
        );
        assert_eq!(view.title_draft.as_deref(), Some("Latest titlea"));
        assert_eq!(discard(&mut view), ProductInputOutcome::Refresh);
        assert!(view.title_draft.is_none());
        assert_eq!(store.commits.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn product_edits_body_with_ascii_input_and_keeps_unconfirmed_draft() {
        let seed = InMemoryNoteStore::new();
        let mut initial = NoteDocument::new(ObjectId(0x25), "Saved title", Timestamp(1));
        initial.blocks.push(Block::new(
            ObjectId(0x125),
            BlockKind::Paragraph("existing body".to_owned()),
        ));
        let initial = seed.commit(&initial, 0).unwrap();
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
        assert_eq!(
            view.apply_input(key(INPUT_KEY_TAB, true)),
            ProductInputOutcome::Refresh
        );
        assert_eq!(
            view.apply_input(key(57, true)),
            ProductInputOutcome::Refresh
        );
        assert_eq!(
            view.apply_input(key(30, true)),
            ProductInputOutcome::Refresh
        );
        assert_eq!(
            view.body_draft.as_ref().map(|(_, text)| text.as_str()),
            Some("existing body a")
        );
        assert_eq!(discard(&mut view), ProductInputOutcome::Refresh);
        assert!(view.body_draft.is_none());
        assert_eq!(store.inner.load(initial.id).unwrap(), Some(initial.clone()));
        assert_eq!(store.commits.load(Ordering::SeqCst), 0);

        assert_eq!(
            view.apply_input(key(INPUT_KEY_TAB, true)),
            ProductInputOutcome::Refresh
        );
        assert_eq!(
            view.apply_input(key(30, true)),
            ProductInputOutcome::Refresh
        );
        assert_eq!(
            view.apply_input(key(31, true)),
            ProductInputOutcome::Refresh
        );
        assert_eq!(
            view.apply_input(key(INPUT_KEY_ENTER, true)),
            ProductInputOutcome::Refresh
        );
        assert!(view.body_draft.is_none());
        assert_eq!(store.commits.load(Ordering::SeqCst), 1);

        let saved = store.inner.load(initial.id).unwrap().unwrap();
        assert_eq!(saved.title, "Saved title");
        assert_eq!(saved.revision, initial.revision + 1);
        assert_eq!(saved.search_text(), "existing bodyas");
    }

    #[test]
    fn product_autosave_saves_dirty_body_without_another_input() {
        let store = Arc::new(InMemoryNoteStore::new());
        let mut original = NoteDocument::new(ObjectId(0x25), "Saved title", Timestamp(1));
        original.blocks.push(Block::new(
            ObjectId(0x125),
            BlockKind::Paragraph("before".to_owned()),
        ));
        let original = store.commit(&original, 0).unwrap();
        let mut view = NotesProductView::with_store(Locale::EnUs, store.clone());
        let (sender, receiver) = std::sync::mpsc::channel();
        sender
            .send(Ok(Some(super::received_input_without_context(key(
                INPUT_KEY_TAB,
                true,
            )))))
            .unwrap();
        sender
            .send(Ok(Some(super::received_input_without_context(key(
                30, true,
            )))))
            .unwrap();
        let mut sender = Some(sender);
        let start = std::time::Instant::now();
        super::drive_surface(&mut view, &receiver, std::time::Instant::now, |view| {
            if view
                .selected_document
                .as_ref()
                .is_some_and(|note| note.revision == 2)
            {
                assert!(view.body_draft.is_some());
                assert_eq!(view.caret, "beforea".len());
                sender.take();
            } else {
                assert!(start.elapsed() < std::time::Duration::from_secs(5));
            }
            Ok(1)
        })
        .unwrap();
        assert_eq!(
            store.load_revision(original.id, 1).unwrap(),
            Some(original.clone())
        );
        assert_eq!(
            store.load(original.id).unwrap().unwrap().search_text(),
            "beforea"
        );
    }

    #[test]
    fn product_autosave_keeps_unsaved_text_when_owner_rejects_the_timed_write() {
        use crate::owner_channel::{
            self as wire, OwnerChannelNoteStore, Reply, Request, WireStoreError,
        };

        let store = InMemoryNoteStore::new();
        let mut original = NoteDocument::new(ObjectId(0x25), "Saved title", Timestamp(1));
        original.blocks.push(Block::new(
            ObjectId(0x125),
            BlockKind::Paragraph("before".to_owned()),
        ));
        let original = store.commit(&original, 0).unwrap();
        let id = original.id;
        let (client, mut owner) = UnixStream::pair().unwrap();
        let channel = Arc::new(OwnerChannelNoteStore::new(client).unwrap());
        let owner_thread = thread::spawn(move || {
            let mut attempts = 0;
            while let Ok(request) = wire::read_request(&mut owner) {
                let reply = match request {
                    Request::Commit {
                        expected_revision, ..
                    } => {
                        assert_eq!(expected_revision, 1);
                        attempts += 1;
                        Reply::Rejected {
                            error: WireStoreError::SnapshotNotApplied,
                        }
                    }
                    read => wire::dispatch(&store, read),
                };
                wire::write_reply(&mut owner, &reply).unwrap();
            }
            (attempts, store.load(id).unwrap())
        });
        let mut view = NotesProductView::with_store(Locale::EnUs, channel.clone());
        let (sender, receiver) = std::sync::mpsc::channel();
        sender
            .send(Ok(Some(super::received_input_without_context(key(
                INPUT_KEY_TAB,
                true,
            )))))
            .unwrap();
        sender
            .send(Ok(Some(super::received_input_without_context(key(
                30, true,
            )))))
            .unwrap();
        // Close the input even when a regression leaves drive_surface waiting
        // for a key with no autosave deadline.
        let (finished, watchdog) = std::sync::mpsc::channel();
        let close_input = thread::spawn(move || {
            let _ = watchdog.recv_timeout(std::time::Duration::from_secs(5));
            drop(sender);
        });
        let autosave_at = std::cell::Cell::new(std::time::Instant::now());
        let mut write_rejected = false;
        let driven = super::drive_surface(
            &mut view,
            &receiver,
            || autosave_at.get(),
            |view| {
                if view.autosave.failure() == Some(super::Refusal::Unconfirmed) {
                    write_rejected = true;
                    let _ = finished.send(());
                } else if let Some(deadline) = view.autosave.deadline() {
                    autosave_at.set(deadline);
                }
                Ok(1)
            },
        );
        drop(finished);
        close_input.join().unwrap();
        driven.unwrap();

        assert!(
            write_rejected,
            "timed save never reached the owner rejection"
        );
        assert_eq!(view.body_draft.as_ref().unwrap().1, "beforea");
        assert_eq!(view.selected_document.as_ref(), Some(&original));
        assert_eq!(
            view.apply_input(key(INPUT_KEY_ESCAPE, true)),
            ProductInputOutcome::Refresh
        );
        assert!(view.discard_asked && view.has_unsaved_text());
        drop(view);
        drop(channel);
        assert_eq!(owner_thread.join().unwrap(), (1, Some(original)));
    }

    #[test]
    fn product_autosave_rechecks_a_corrected_title() {
        let store = Arc::new(InMemoryNoteStore::new());
        let original = store
            .commit(&NoteDocument::new(ObjectId(0x28), "a", Timestamp(1)), 0)
            .unwrap();
        let mut view = NotesProductView::with_store(Locale::EnUs, store.clone());
        view.apply_input(key(INPUT_KEY_ENTER, true));
        view.apply_input(key(super::INPUT_KEY_BACKSPACE, true));
        let now = std::time::Instant::now();
        view.save_pending_draft(now);
        assert_eq!(view.autosave.failure(), Some(super::Refusal::TitleRequired));
        assert_eq!(view.autosave.deadline(), None);
        view.apply_input(key(31, true));
        let next = view
            .autosave
            .deadline()
            .expect("corrected title is scheduled");
        view.save_pending_draft(next);
        assert_eq!(view.autosave.failure(), None);
        assert_eq!(view.title_draft.as_deref(), Some("s"));
        assert_eq!(store.load(original.id).unwrap().unwrap().title, "s");
    }

    #[test]
    fn product_autosave_bounds_continuous_edits_after_an_invalid_draft() {
        use std::time::{Duration, Instant};

        let mut autosave = super::Autosave::default();
        let start = Instant::now();
        autosave.failed(start, super::Refusal::TitleRequired, false);
        for second in 1..=10 {
            autosave.edited(start + Duration::from_secs(second));
        }

        assert_eq!(autosave.deadline(), Some(start + Duration::from_secs(11)));
        assert_eq!(autosave.failure(), Some(super::Refusal::TitleRequired));
    }

    #[test]
    fn product_autosave_keeps_the_draft_and_never_retries_an_unknown_write() {
        let seed = InMemoryNoteStore::new();
        let mut initial = NoteDocument::new(ObjectId(0x27), "Saved title", Timestamp(1));
        initial.blocks.push(Block::new(
            ObjectId(0x127),
            BlockKind::Paragraph("before".to_owned()),
        ));
        let initial = seed.commit(&initial, 0).unwrap();
        let store = Arc::new(BodyReadbackUnknownStore {
            inner: seed,
            commits: AtomicUsize::new(0),
        });
        let mut view = NotesProductView::with_store(Locale::EnUs, store.clone());
        view.apply_input(key(INPUT_KEY_TAB, true));
        view.apply_input(key(30, true));
        let now = std::time::Instant::now();
        view.save_pending_draft(now);
        assert_eq!(view.autosave.failure(), Some(super::Refusal::Unconfirmed));
        assert_eq!(view.autosave.deadline(), None);
        view.apply_input(key(31, true));
        assert_eq!(view.autosave.failure(), Some(super::Refusal::Unconfirmed));
        assert_eq!(view.body_draft.as_ref().unwrap().1, "beforeas");
        // Even the final attempt on teardown cannot resend this write.
        view.save_pending_draft(now + std::time::Duration::from_secs(60));
        assert_eq!(store.commits.load(Ordering::SeqCst), 1);
        assert_eq!(view.selected_document.as_ref(), Some(&initial));
        assert_eq!(
            store.load(initial.id).unwrap().unwrap().search_text(),
            "beforea"
        );
    }

    #[test]
    fn product_enter_keeps_unknown_save_warning_after_reverting_the_draft() {
        check_reverted_draft_after_unknown_write(false);
    }

    #[test]
    fn product_pending_save_keeps_unknown_save_warning_after_reverting_the_draft() {
        check_reverted_draft_after_unknown_write(true);
    }

    fn check_reverted_draft_after_unknown_write(pending: bool) {
        for edit_key in [INPUT_KEY_ENTER, INPUT_KEY_TAB] {
            let seed = InMemoryNoteStore::new();
            let mut initial = NoteDocument::new(ObjectId(0x27), "Saved title", Timestamp(1));
            initial.blocks.push(Block::new(
                ObjectId(0x127),
                BlockKind::Paragraph("before".to_owned()),
            ));
            let initial = seed.commit(&initial, 0).unwrap();
            let store = Arc::new(BodyReadbackUnknownStore {
                inner: seed,
                commits: AtomicUsize::new(0),
            });
            let mut view = NotesProductView::with_store(Locale::EnUs, store.clone());
            assert_eq!(
                view.apply_input(key(edit_key, true)),
                ProductInputOutcome::Refresh
            );
            assert_eq!(
                view.apply_input(key(30, true)),
                ProductInputOutcome::Refresh
            );
            let now = std::time::Instant::now();
            view.save_pending_draft(now);
            assert_eq!(view.autosave.failure(), Some(super::Refusal::Unconfirmed));

            view.apply_input(key(INPUT_KEY_BACKSPACE, true));
            assert!(
                !view.has_unsaved_text(),
                "editor now matches the stale view"
            );
            if pending {
                view.save_pending_draft(now + std::time::Duration::from_secs(60));
            } else {
                assert_eq!(
                    view.apply_input(key(INPUT_KEY_ENTER, true)),
                    ProductInputOutcome::SaveRejected
                );
            }

            assert_eq!(view.autosave.failure(), Some(super::Refusal::Unconfirmed));
            assert_eq!(view.autosave.deadline(), None);
            assert_eq!(view.selected_document.as_ref(), Some(&initial));
            let saved = store.load(initial.id).unwrap().unwrap();
            assert_eq!(saved.revision, initial.revision + 1);
            if edit_key == INPUT_KEY_ENTER {
                assert_eq!(view.title_draft.as_deref(), Some("Saved title"));
                assert_eq!(saved.title, "Saved titlea");
            } else {
                assert_eq!(view.body_draft.as_ref().unwrap().1, "before");
                assert_eq!(saved.search_text(), "beforea");
            }
            assert_eq!(store.commits.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn unconfirmed_first_save_is_found_once_when_notes_reopens() {
        let store = Arc::new(BodyReadbackUnknownStore {
            inner: InMemoryNoteStore::new(),
            commits: AtomicUsize::new(0),
        });
        let mut view = NotesProductView::with_store(Locale::EnUs, store.clone());
        assert_eq!(
            view.apply_input(key(INPUT_KEY_ENTER, true)),
            ProductInputOutcome::Refresh
        );
        assert_eq!(
            view.apply_input(key(30, true)),
            ProductInputOutcome::Refresh
        );
        let id = view.selected_document.as_ref().unwrap().id;
        let now = std::time::Instant::now();
        view.save_pending_draft(now);
        assert_eq!(view.autosave.failure(), Some(super::Refusal::Unconfirmed));
        assert_eq!(discard(&mut view), ProductInputOutcome::Refresh);
        view.save_pending_draft(now);
        assert_eq!(view.autosave.failure(), Some(super::Refusal::Unconfirmed));
        assert_eq!(store.commits.load(Ordering::SeqCst), 1);
        drop(view);

        let reopened = NotesProductView::with_store(Locale::EnUs, store.clone());
        let note = reopened.selected_document.unwrap();
        assert_eq!((note.id, note.revision, note.title.as_str()), (id, 1, "a"));
        assert_eq!(store.list(false).unwrap().len(), 1);
    }

    #[test]
    fn product_autosave_uses_idle_and_continuous_input_deadlines() {
        let start = std::time::Instant::now();
        let mut autosave = super::Autosave::default();
        autosave.edited(start);
        assert_eq!(
            autosave.deadline(),
            Some(start + std::time::Duration::from_secs(2))
        );
        for second in 1..=9 {
            autosave.edited(start + std::time::Duration::from_secs(second));
        }
        assert_eq!(
            autosave.deadline(),
            Some(start + std::time::Duration::from_secs(10))
        );
    }

    #[test]
    fn product_autosave_failure_backs_off_and_new_input_does_not_hide_it() {
        let start = std::time::Instant::now();
        let mut autosave = super::Autosave::default();
        autosave.edited(start);
        let mut attempted = start + std::time::Duration::from_secs(2);
        for delay in [5, 10, 20, 40, 60, 60] {
            autosave.failed(attempted, super::Refusal::Unconfirmed, true);
            autosave.edited(attempted + std::time::Duration::from_secs(1));
            assert_eq!(autosave.failure(), Some(super::Refusal::Unconfirmed));
            attempted += std::time::Duration::from_secs(delay);
            assert_eq!(autosave.deadline(), Some(attempted));
        }
        autosave.failed(attempted, super::Refusal::Unconfirmed, false);
        assert_eq!(autosave.deadline(), None);
        assert_eq!(autosave.failure(), Some(super::Refusal::Unconfirmed));
    }

    #[test]
    fn product_body_edit_keeps_draft_when_save_readback_is_unknown() {
        assert_unconfirmed_body_edit(|view| view.apply_input(key(INPUT_KEY_ENTER, true)));
    }

    #[test]
    fn clicking_notes_save_after_unknown_readback_keeps_the_draft_without_writing_again() {
        let mut canvas = NotesProductCanvas::for_assignment(320, 200).unwrap();
        assert_unconfirmed_body_edit(|view| {
            view.draw(&mut canvas);
            let save = view
                .pointer_controls
                .iter()
                .find(|control| control.code == Some(INPUT_KEY_ENTER))
                .expect("drawn Save control");
            view.apply_input(SurfaceInputEvent {
                kind: SurfaceInputKind::PointerButton {
                    x: save.target.x as u16,
                    y: save.target.y as u16,
                    button: 1,
                    pressed: true,
                },
                ..key(0, false)
            })
        });
    }

    fn assert_unconfirmed_body_edit(
        mut save: impl FnMut(&mut NotesProductView) -> ProductInputOutcome,
    ) {
        let seed = InMemoryNoteStore::new();
        let mut initial = NoteDocument::new(ObjectId(0x26), "Saved title", Timestamp(1));
        initial.blocks.push(Block::new(
            ObjectId(0x126),
            BlockKind::Paragraph("existing body".to_owned()),
        ));
        let initial = seed.commit(&initial, 0).unwrap();
        let store = Arc::new(BodyReadbackUnknownStore {
            inner: seed,
            commits: AtomicUsize::new(0),
        });
        let store_trait: Arc<dyn NoteStore> = store.clone();
        let mut view = NotesProductView::with_store(Locale::EnUs, store_trait);

        assert_eq!(
            view.apply_input(key(INPUT_KEY_TAB, true)),
            ProductInputOutcome::Refresh
        );
        assert_eq!(
            view.apply_input(key(30, true)),
            ProductInputOutcome::Refresh
        );
        assert_eq!(save(&mut view), ProductInputOutcome::SaveRejected);
        assert_eq!(store.commits.load(Ordering::SeqCst), 1);
        assert_eq!(
            view.body_draft.as_ref().map(|(_, text)| text.as_str()),
            Some("existing bodya")
        );
        assert_eq!(save(&mut view), ProductInputOutcome::SaveRejected);
        assert_eq!(store.commits.load(Ordering::SeqCst), 1);
        assert_eq!(view.refusal, Some(super::Refusal::Unconfirmed));
        assert_eq!(view.selected_document.as_ref(), Some(&initial));

        let persisted = store.inner.load(initial.id).unwrap().unwrap();
        assert_eq!(persisted.revision, initial.revision + 1);
        assert_eq!(persisted.search_text(), "existing bodya");

        let warning = view.localizer.text("product.save_unconfirmed_reopen");
        assert!(!warning.is_empty());
        let expected_warning = super::wrap_text(warning, 300);
        assert_eq!(discard(&mut view), ProductInputOutcome::Refresh);
        assert!(view.body_draft.is_none());
        let reading = super::ScreenContent::new(&view, 300, super::OptionalHints::default());
        assert_eq!(reading.error, expected_warning);
        assert_eq!(store.commits.load(Ordering::SeqCst), 1);

        // Starting to type again does not confirm the previous write.
        for (edit_key, focused_field) in [(INPUT_KEY_TAB, 1), (INPUT_KEY_ENTER, 0)] {
            assert_eq!(
                view.apply_input(key(edit_key, true)),
                ProductInputOutcome::Refresh
            );
            assert_eq!(
                view.apply_input(key(31, true)),
                ProductInputOutcome::Refresh
            );
            let editing = super::ScreenContent::new(&view, 300, super::OptionalHints::default());
            assert_eq!(
                editing.error,
                super::wrap_text(view.localizer.text("product.save_rejected"), 300)
            );
            assert_eq!(
                view.fields()[focused_field]
                    .error_message
                    .as_ref()
                    .map(|key| key.as_str()),
                Some("product.save_rejected")
            );

            view.save_pending_draft(std::time::Instant::now());
            assert_eq!(view.autosave.failure(), Some(super::Refusal::Unconfirmed));
            assert_eq!(store.commits.load(Ordering::SeqCst), 1);
            assert_eq!(discard(&mut view), ProductInputOutcome::Refresh);
        }

        let reopened = NotesProductView::with_store(Locale::EnUs, store);
        assert_eq!(reopened.selected_document.as_ref(), Some(&persisted));
        let reading = super::ScreenContent::new(&reopened, 300, super::OptionalHints::default());
        assert!(reading.error.is_empty());
    }

    #[test]
    fn product_creates_a_note_then_saves_alphanumeric_title_and_body() {
        let store = Arc::new(CountingNoteStore {
            inner: InMemoryNoteStore::new(),
            commits: AtomicUsize::new(0),
            revision_reads: Mutex::new(Vec::new()),
            fail_list: false,
            failed_revision_reads: Mutex::new(Vec::new()),
            wrong_revision_responses: Mutex::new(Vec::new()),
        });
        let store_trait: Arc<dyn NoteStore> = store.clone();
        let mut view = NotesProductView::with_store(Locale::EnUs, store_trait.clone());
        assert_eq!(view.storage_state, ProductStorageState::Empty);

        assert_eq!(
            view.apply_input(key(INPUT_KEY_ENTER, true)),
            ProductInputOutcome::Refresh
        );
        assert_eq!(view.storage_state, ProductStorageState::NewDraft);
        assert!(view.notes.is_empty());
        assert_eq!(view.title_draft.as_deref(), Some(""));
        assert_eq!(
            view.apply_input(key(30, true)),
            ProductInputOutcome::Refresh
        );
        assert_eq!(discard(&mut view), ProductInputOutcome::Refresh);
        assert_eq!(view.storage_state, ProductStorageState::Empty);
        assert!(view.notes.is_empty());
        assert_eq!(store.commits.load(Ordering::SeqCst), 0);

        assert_eq!(
            view.apply_input(key(INPUT_KEY_ENTER, true)),
            ProductInputOutcome::Refresh
        );
        assert_eq!(
            view.apply_input(key(30, true)),
            ProductInputOutcome::Refresh
        );
        assert_eq!(
            view.apply_input(key(INPUT_KEY_ENTER, true)),
            ProductInputOutcome::Refresh
        );
        assert_eq!(view.storage_state, ProductStorageState::Ready);
        assert_eq!(store.commits.load(Ordering::SeqCst), 1);
        assert_eq!(view.notes.len(), 1);
        let saved = view.selected_document.as_ref().unwrap();
        let saved_id = saved.id;
        assert_eq!(saved.title, "a");
        assert_eq!(saved.revision, 1);
        assert_eq!(saved.search_text(), "");

        assert_eq!(
            view.apply_input(key(INPUT_KEY_TAB, true)),
            ProductInputOutcome::Refresh
        );
        assert_eq!(
            view.apply_input(key(31, true)),
            ProductInputOutcome::Refresh
        );
        assert_eq!(
            view.apply_input(key(INPUT_KEY_ENTER, true)),
            ProductInputOutcome::Refresh
        );
        assert_eq!(store.commits.load(Ordering::SeqCst), 2);
        let saved = store.inner.load(saved_id).unwrap().unwrap();
        assert_eq!(saved.title, "a");
        assert_eq!(saved.search_text(), "s");
        assert_eq!(saved.revision, 2);

        for locale in [Locale::EnUs, Locale::JaJp] {
            let reopened = NotesProductView::with_store(locale, store_trait.clone());
            let reopened_note = reopened.selected_document.as_ref().unwrap();
            assert_eq!(reopened_note.id, saved_id);
            assert_eq!(reopened_note.revision, 2);
            assert_eq!(reopened_note.search_text(), "s");

            let mut canvas = NotesProductCanvas::for_assignment(320, 200).unwrap();
            canvas.render(&reopened);
            let margin = (200_i32 / 16).clamp(8, 24);
            let line_x = margin + 16;
            let first_y = margin + 36 + 20;
            let body_y = first_y + 52;
            let text_color = rgba(color(LIGHT_THEME, ColorRole::TextPrimary));
            let surface_color = rgba(color(LIGHT_THEME, ColorRole::Surface));
            let selection_hint_color = rgba(color(LIGHT_THEME, ColorRole::TextDisabled));
            let edit_hint_color = rgba(color(LIGHT_THEME, ColorRole::TextSecondary));
            let body_glyph = glyph('s');
            for (row_index, row) in body_glyph.rows.iter().enumerate() {
                for column in 0..body_glyph.width {
                    let mask = 1_u16 << (body_glyph.width - 1 - column);
                    let expected = if row & mask == 0 {
                        surface_color
                    } else {
                        text_color
                    };
                    let offset = ((body_y + row_index as i32) as usize * 320
                        + (line_x + i32::from(column)) as usize)
                        * 4;
                    assert_eq!(
                        &canvas.pixels[offset..offset + 4],
                        &expected,
                        "saved body glyph was not rendered at the product-sized body row"
                    );
                }
            }
            let footer_y = first_y + 90;
            let selection_hint_visible = (footer_y..footer_y + 9).any(|y| {
                (line_x..320 - margin).any(|x| {
                    let offset = (y as usize * 320 + x as usize) * 4;
                    canvas.pixels[offset..offset + 4] == selection_hint_color
                })
            });
            let edit_hint_visible = (footer_y + 16..footer_y + 25).any(|y| {
                (line_x..320 - margin).any(|x| {
                    let offset = (y as usize * 320 + x as usize) * 4;
                    canvas.pixels[offset..offset + 4] == edit_hint_color
                })
            });
            assert!(
                selection_hint_visible,
                "selection/close hint was not rendered"
            );
            assert!(edit_hint_visible, "edit hint was not rendered");
        }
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
    fn product_session_edits_and_saves_title_and_body_on_assigned_surface() {
        let seed = InMemoryNoteStore::new();
        let mut initial = NoteDocument::new(ObjectId(0x90), "Old title", Timestamp(1));
        initial.blocks.push(Block::new(
            ObjectId(0x190),
            BlockKind::Paragraph("old body".to_owned()),
        ));
        let initial = seed.commit(&initial, 0).unwrap();
        let store = Arc::new(CountingNoteStore {
            inner: seed,
            commits: AtomicUsize::new(0),
            revision_reads: Mutex::new(Vec::new()),
            fail_list: false,
            failed_revision_reads: Mutex::new(Vec::new()),
            wrong_revision_responses: Mutex::new(Vec::new()),
        });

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

        let client_store: Arc<dyn NoteStore> = store.clone();
        let client = thread::spawn(move || {
            super::run_product_surface_session_with_store(
                app_stream,
                Locale::JaJp,
                Some(client_store),
            )
        });
        let initial_frame = next_committed_frame(&mut server);

        // Enter starts a draft. Letters are not committed until Enter saves.
        assert!(server
            .dispatch_input(
                InputSecurityMode::Ordinary,
                SurfaceInputKind::Key {
                    code: INPUT_KEY_ENTER,
                    pressed: true,
                },
            )
            .unwrap());
        let editing_frame = next_committed_frame(&mut server);
        assert_ne!(editing_frame, initial_frame);
        assert_eq!(store.commits.load(Ordering::SeqCst), 0);
        for (code, pressed) in [(30, true), (31, true)] {
            assert!(server
                .dispatch_input(
                    InputSecurityMode::Ordinary,
                    SurfaceInputKind::Key { code, pressed },
                )
                .unwrap());
            let _ = next_committed_frame(&mut server);
        }
        assert!(server
            .dispatch_input(
                InputSecurityMode::Ordinary,
                SurfaceInputKind::Key {
                    code: INPUT_KEY_ENTER,
                    pressed: true,
                },
            )
            .unwrap());
        let saved_frame = next_committed_frame(&mut server);
        assert_ne!(saved_frame, editing_frame);
        assert_eq!(store.commits.load(Ordering::SeqCst), 1);
        let saved = store.inner.load(initial.id).unwrap().unwrap();
        assert_eq!(saved.title, "Old titleas");
        assert_eq!(saved.revision, initial.revision + 1);

        assert!(server
            .dispatch_input(
                InputSecurityMode::Ordinary,
                SurfaceInputKind::Key {
                    code: INPUT_KEY_TAB,
                    pressed: true,
                },
            )
            .unwrap());
        let body_editing_frame = next_committed_frame(&mut server);
        assert_ne!(body_editing_frame, saved_frame);
        assert!(server
            .dispatch_input(
                InputSecurityMode::Ordinary,
                SurfaceInputKind::Key {
                    code: 30,
                    pressed: true,
                },
            )
            .unwrap());
        let body_draft_frame = next_committed_frame(&mut server);
        assert_ne!(body_draft_frame, body_editing_frame);
        assert!(server
            .dispatch_input(
                InputSecurityMode::Ordinary,
                SurfaceInputKind::Key {
                    code: INPUT_KEY_ENTER,
                    pressed: true,
                },
            )
            .unwrap());
        let body_saved_frame = next_committed_frame(&mut server);
        assert_ne!(body_saved_frame, body_draft_frame);
        assert_eq!(store.commits.load(Ordering::SeqCst), 2);
        let saved = store.inner.load(initial.id).unwrap().unwrap();
        assert_eq!(saved.search_text(), "old bodya");
        assert_eq!(saved.revision, initial.revision + 2);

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

    /// One saved note, shown on the default product surface size.
    fn open_note(
        locale: Locale,
        title: &str,
        body: &str,
    ) -> (NotesProductView, NotesProductCanvas) {
        let store = InMemoryNoteStore::new();
        let mut note = NoteDocument::new(ObjectId(0x500), title, Timestamp(1));
        note.blocks.push(Block::new(
            ObjectId(0x501),
            BlockKind::Paragraph(body.to_owned()),
        ));
        store.commit(&note, 0).unwrap();
        (
            NotesProductView::with_store(locale, Arc::new(store)),
            NotesProductCanvas::for_assignment(640, 480).unwrap(),
        )
    }

    fn press(view: &mut NotesProductView, code: u16) {
        assert_ne!(
            view.apply_input(key(code, true)),
            ProductInputOutcome::Unchanged
        );
    }

    /// Rows that contain a pixel of `role` between the two columns.
    fn rows_with(
        canvas: &NotesProductCanvas,
        role: ColorRole,
        columns: std::ops::Range<usize>,
    ) -> Vec<usize> {
        let wanted = rgba(color(LIGHT_THEME, role));
        let width = usize::from(canvas.width);
        (0..usize::from(canvas.height))
            .filter(|y| {
                columns.clone().any(|x| {
                    let offset = (y * width + x) * 4;
                    canvas.pixels[offset..offset + 4] == wanted
                })
            })
            .collect()
    }

    #[test]
    fn product_shows_each_character_typed_at_the_end_of_a_long_body() {
        for (locale, body) in [
            (Locale::EnUs, "word ".repeat(600)),
            (Locale::JaJp, "保存した本文\n".repeat(60)),
        ] {
            let (mut view, mut canvas) = open_note(locale, "Title", &body);
            press(&mut view, INPUT_KEY_TAB);
            canvas.render(&view);
            for code in [30, 31, 14] {
                let before = canvas.pixels.clone();
                press(&mut view, code);
                canvas.render(&view);
                assert_ne!(
                    canvas.pixels, before,
                    "{locale:?}: key {code} had no effect"
                );
            }
        }
    }

    #[test]
    fn product_marks_the_field_being_edited() {
        let (mut view, mut canvas) = open_note(Locale::JaJp, "Title", "body");
        canvas.render(&view);
        assert!(rows_with(&canvas, ColorRole::Focus, 0..640).is_empty());

        press(&mut view, INPUT_KEY_ENTER);
        canvas.render(&view);
        let title = rows_with(&canvas, ColorRole::Focus, 0..640);
        press(&mut view, INPUT_KEY_ESCAPE);
        press(&mut view, INPUT_KEY_TAB);
        canvas.render(&view);
        let body = rows_with(&canvas, ColorRole::Focus, 0..640);
        assert!(!title.is_empty() && !body.is_empty());
        assert!(title.last() < body.first(), "{title:?} {body:?}");

        press(&mut view, INPUT_KEY_ESCAPE);
        canvas.render(&view);
        assert!(rows_with(&canvas, ColorRole::Focus, 0..640).is_empty());
    }

    #[test]
    fn product_keeps_a_long_title_inside_the_card() {
        let (mut view, mut canvas) = open_note(Locale::EnUs, &"m".repeat(120), "body");
        canvas.render(&view);
        // The card spans columns 24..616; its padding starts at column 600.
        assert!(rows_with(&canvas, ColorRole::TextPrimary, 600..640).is_empty());

        press(&mut view, INPUT_KEY_ENTER);
        for _ in 0..7 {
            press(&mut view, 30);
        }
        canvas.render(&view);
        assert!(rows_with(&canvas, ColorRole::TextPrimary, 600..640).is_empty());
        let before = canvas.pixels.clone();
        press(&mut view, 31);
        canvas.render(&view);
        assert_ne!(canvas.pixels, before, "typed title text must stay visible");
    }

    #[test]
    fn product_keeps_body_text_clear_of_the_save_error() {
        let (mut view, mut canvas) = open_note(Locale::EnUs, "Title", &"m".repeat(4000));
        for editing in [false, true] {
            if editing {
                press(&mut view, INPUT_KEY_TAB);
            }
            view.refusal = Some(super::Refusal::Unconfirmed);
            canvas.render(&view);
            let error = rows_with(&canvas, ColorRole::Danger, 40..600);
            assert!(!error.is_empty());
            let text = rows_with(&canvas, ColorRole::TextPrimary, 40..600);
            assert!(
                error.iter().all(|row| !text.contains(row)),
                "editing={editing}"
            );
        }
    }

    #[test]
    fn product_offers_cancel_while_either_field_is_edited() {
        let (mut view, mut canvas) = open_note(Locale::JaJp, "Title", "body");
        // The last hint line of the card.
        let hint =
            |canvas: &NotesProductCanvas| canvas.pixels[436 * 640 * 4..450 * 640 * 4].to_vec();
        press(&mut view, INPUT_KEY_ENTER);
        canvas.render(&view);
        let title_hint = hint(&canvas);
        press(&mut view, INPUT_KEY_ESCAPE);
        press(&mut view, INPUT_KEY_TAB);
        canvas.render(&view);
        assert!(
            hint(&canvas) == title_hint,
            "Escape cancels a body edit too"
        );
    }

    #[test]
    fn product_fields_expose_role_label_focus_and_error() {
        for (locale, labels) in [
            (Locale::EnUs, ["Title", "Body"]),
            (Locale::JaJp, ["タイトル", "本文"]),
        ] {
            let (mut view, _) = open_note(locale, "Title", "body");
            let state = |view: &NotesProductView| {
                view.fields().map(|field| {
                    // The shared contract rejects inconsistent metadata.
                    AccessibleField::new(field.control, field.error_message).unwrap();
                    assert_eq!(field.control.role, AccessibleRole::TextField);
                    let state = field.control.state;
                    (state.focused, state.invalid, state.disabled)
                })
            };
            for (field, label) in view.fields().iter().zip(labels) {
                assert_eq!(view.localizer.text(field.control.name.as_str()), label);
            }
            let idle = (false, false, false);
            assert_eq!(state(&view), [idle, idle]);

            press(&mut view, INPUT_KEY_ENTER);
            assert_eq!(state(&view), [(true, false, false), idle]);
            // Saving an empty title is rejected and reported on that field.
            for _ in 0.."Title".len() {
                press(&mut view, INPUT_KEY_BACKSPACE);
            }
            press(&mut view, INPUT_KEY_ENTER);
            assert_eq!(state(&view), [(true, true, false), idle]);

            discard(&mut view);
            press(&mut view, INPUT_KEY_TAB);
            assert_eq!(state(&view), [idle, (true, false, false)]);
        }

        let unavailable = NotesProductView::new(Locale::EnUs);
        assert!(unavailable
            .fields()
            .iter()
            .all(|field| field.control.state.disabled && !field.control.focusable));
    }
}
