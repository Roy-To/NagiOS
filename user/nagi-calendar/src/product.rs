//! Calendar's normal C3 product-process entry and persistence boundary.
//!
//! C3 supplies the connected Desktop AF_UNIX stream on descriptor 3 and the
//! Calendar owner stream on descriptor 4. C2 assigns the surface route on fd
//! 3; the owner channel on fd 4 carries the existing Calendar snapshot calls.
//! Neither surface routing nor physical input conveys C1 Session authority.
//! The PID 1 peer binds every owner-channel request to the same live Session
//! and its owner-issued Calendar root. The UI periodically rereads the
//! snapshot to expire its in-memory view when that Session is no longer live.
//! Until the owner channel is installed, [`UnavailableProductCalendarStore`]
//! rejects all reads and writes.

use crate::snapshot_session::CalendarSession;
use nagi_calendar_core::time::RealtimeSource;
use nagi_calendar_core::{
    day_view::{self, DisplayPolicy},
    model::{CalendarId, Event, EventDraft, EventId, EventRevision},
    store::EventStore,
    Error, Result,
};

#[cfg(unix)]
use nagi_calendar_canvas_adapter::AgendaCanvasRect;

#[cfg(unix)]
use crate::initial_screen::{
    pointer_bar, pointer_contains, pointer_content, DetailMode, EditorError,
};
#[cfg(unix)]
use nagi_calendar_core::model::{OccurrenceKey, Schedule, ZoneContext};
#[cfg(unix)]
use nagi_calendar_core::recurrence::{self, ExpansionLimits};
#[cfg(unix)]
use nagi_calendar_core::time::{
    Date, FixedOffsetResolver, ResolveChoice, TimeZoneResolver, ZoneId,
};
#[cfg(unix)]
use nagi_calendar_input_adapter::{CalendarEditor, CalendarKey, EditorAction};
#[cfg(unix)]
use nagi_desktop_surface_contract::{
    SurfaceClient, SurfaceClientError, SurfaceFrameWriter, SurfaceInputCancel, SurfaceInputEvent,
    SurfaceInputKind, SurfaceInputReceiver, SurfaceReady, VerticalWheel,
};
#[cfg(unix)]
use nagi_localization::Locale;
#[cfg(unix)]
use nagi_ui::interaction::KeyCode;
#[cfg(unix)]
use std::io;
#[cfg(unix)]
use std::os::unix::net::UnixStream;
#[cfg(unix)]
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const PRODUCT_CALENDAR_IDENTIFIER: &[u8] = b"org.nagi.calendar";

#[cfg(unix)]
const AGENDA_LIMIT: usize = 1_000;
#[cfg(unix)]
const RECURRENCE_SCAN_LIMIT: usize = 65_536;
/// Received inputs that wait for the loop. When it is full the stream itself
/// holds the next ones back, so that none is dropped here.
#[cfg(unix)]
const INPUT_QUEUE_CAPACITY: usize = 32;
/// The most waiting inputs, presses and releases, taken into one frame, so that
/// text shows and the Session is checked while typing goes on.
#[cfg(unix)]
const MAX_WAITING_INPUTS_PER_FRAME: usize = 64;

#[cfg(unix)]
#[derive(Clone, Debug, Eq, PartialEq)]
struct AgendaSelection {
    event_id: EventId,
    occurrence: OccurrenceKey,
}

#[cfg(unix)]
struct AgendaProjection {
    day: Option<Date>,
    wheel_generation: u64,
    source: Vec<Event>,
    events: Vec<Event>,
    occurrences: Vec<OccurrenceKey>,
}

#[cfg(unix)]
impl AgendaProjection {
    fn new() -> Self {
        Self {
            day: None,
            wheel_generation: 0,
            source: Vec::new(),
            events: Vec::new(),
            occurrences: Vec::new(),
        }
    }

    fn refresh(
        &mut self,
        source: &[Event],
        day: Date,
        policy: &DisplayPolicy,
        resolver: &dyn TimeZoneResolver,
    ) -> Result<()> {
        if self.day == Some(day) && self.source == source {
            return Ok(());
        }
        let (events, occurrences) = project_agenda_rows(source, day, policy, resolver)?;
        // Keep fractional wheel input only while it refers to the same agenda.
        if self.day != Some(day) || self.events != events || self.occurrences != occurrences {
            self.wheel_generation = self.wheel_generation.wrapping_add(1);
        }
        self.day = Some(day);
        self.source = source.to_vec();
        self.events = events;
        self.occurrences = occurrences;
        Ok(())
    }

    fn wheel_target(&self) -> WheelTarget {
        WheelTarget::Agenda(self.wheel_generation)
    }

    fn reconcile(&self, selected: &mut Option<AgendaSelection>) -> Option<usize> {
        if let Some(index) = selected
            .as_ref()
            .and_then(|selection| selection_index(&self.events, &self.occurrences, selection))
        {
            return Some(index);
        }
        *selected =
            (!self.events.is_empty()).then(|| selection_at(&self.events, &self.occurrences, 0));
        selected.as_ref().map(|_| 0)
    }
}

#[cfg(unix)]
fn selection_at(events: &[Event], occurrences: &[OccurrenceKey], index: usize) -> AgendaSelection {
    AgendaSelection {
        event_id: events[index].id.clone(),
        occurrence: occurrences[index],
    }
}

#[cfg(unix)]
fn selection_index(
    events: &[Event],
    occurrences: &[OccurrenceKey],
    selection: &AgendaSelection,
) -> Option<usize> {
    events
        .iter()
        .zip(occurrences)
        .position(|(event, occurrence)| {
            event.id == selection.event_id && *occurrence == selection.occurrence
        })
}

#[cfg(unix)]
fn move_agenda_selection(
    events: &[Event],
    occurrences: &[OccurrenceKey],
    selected: &mut Option<AgendaSelection>,
    forward: bool,
) -> Option<EventId> {
    let row_count = events.len().min(occurrences.len());
    if row_count == 0 {
        *selected = None;
        return None;
    }
    let current = selected
        .as_ref()
        .and_then(|selection| selection_index(events, occurrences, selection))
        .unwrap_or(0);
    let next = if forward {
        (current + 1) % row_count
    } else if current == 0 {
        row_count - 1
    } else {
        current - 1
    };
    *selected = Some(selection_at(events, occurrences, next));
    Some(events[next].id.clone())
}

/// C1 rejects an operation because the exact Session-bound Calendar provider
/// is no longer live or could not be resolved.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct C1SessionUnavailable;

#[cfg(unix)]
struct ProductRealtimeClock;

#[cfg(unix)]
impl RealtimeSource for ProductRealtimeClock {
    fn realtime_ns(&self) -> Result<u64> {
        let elapsed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Error::ClockUnavailable)?;
        product_clock_ns(elapsed)
    }
}

#[cfg(unix)]
fn product_clock_ns(elapsed: Duration) -> Result<u64> {
    // Sample the product clock at the store's whole-microsecond resolution.
    // Keep the RealtimeSource unit in nanoseconds and reject out-of-range clocks.
    let ns = u64::try_from(elapsed.as_nanos()).map_err(|_| Error::Overflow)?;
    Ok(ns - ns % 1_000)
}

/// Integration contract for a provider built from C1's attached Session and
/// its dedicated Calendar root. The callback must run inside the live-session
/// effect guard, and the same selected root/provider must back the whole store
/// for this Session.
///
/// The C1 owner reserves the Data ObjectId. Calendar `EventId`s remain in the
/// serialized Calendar snapshot body; they must never be converted into Data
/// ObjectIds. Missing, expired, or mismatched C1 state must return
/// [`C1SessionUnavailable`].
pub trait C1SessionBoundCalendarProvider {
    type Store: EventStore;

    fn with_live_session_effect<R>(
        &mut self,
        effect: impl FnOnce(&mut Self::Store) -> R,
    ) -> core::result::Result<R, C1SessionUnavailable>;
}

/// Applies the C1 Session effect guard around every Calendar store method.
/// Production construction belongs to the C1 owner; this wrapper does not
/// create a root, allocate an ObjectId, or establish authorization itself.
pub struct SessionBoundCalendarStore<P> {
    provider: std::cell::RefCell<P>,
}

impl<P> SessionBoundCalendarStore<P> {
    pub fn new(provider: P) -> Self {
        Self {
            provider: std::cell::RefCell::new(provider),
        }
    }

    fn with_live_store<R>(&self, effect: impl FnOnce(&mut P::Store) -> Result<R>) -> Result<R>
    where
        P: C1SessionBoundCalendarProvider,
    {
        self.provider
            .borrow_mut()
            .with_live_session_effect(effect)
            .map_err(|_| Error::ProductStoreUnavailable)?
    }
}

impl<P: C1SessionBoundCalendarProvider> EventStore for SessionBoundCalendarStore<P> {
    fn create(&mut self, draft: EventDraft) -> Result<Event> {
        self.with_live_store(|store| store.create(draft))
    }

    fn get(&self, id: &EventId) -> Result<Event> {
        self.with_live_store(|store| store.get(id))
    }

    fn list(&self, calendar: &CalendarId, limit: usize) -> Result<Vec<Event>> {
        self.with_live_store(|store| store.list(calendar, limit))
    }

    fn search(&self, calendar: &CalendarId, text: &str, limit: usize) -> Result<Vec<Event>> {
        self.with_live_store(|store| store.search(calendar, text, limit))
    }

    fn update(
        &mut self,
        id: &EventId,
        expected: EventRevision,
        draft: EventDraft,
    ) -> Result<Event> {
        self.with_live_store(|store| store.update(id, expected, draft))
    }

    fn delete(&mut self, id: &EventId, expected: EventRevision) -> Result<Event> {
        self.with_live_store(|store| store.delete(id, expected))
    }
}

#[cfg(unix)]
trait SessionBoundEventStore: EventStore {
    fn revalidate_session(&mut self) -> Result<()>;
}

#[cfg(unix)]
impl<P: C1SessionBoundCalendarProvider> SessionBoundEventStore for SessionBoundCalendarStore<P> {
    fn revalidate_session(&mut self) -> Result<()> {
        self.with_live_store(|_| Ok(()))
    }
}

/// Product-safe default when the C1 Calendar root/provider has not been
/// supplied. It never falls back to an in-memory or host-filesystem store.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct UnavailableProductCalendarStore;

impl EventStore for UnavailableProductCalendarStore {
    fn create(&mut self, _draft: EventDraft) -> Result<Event> {
        Err(Error::ProductStoreUnavailable)
    }

    fn get(&self, _id: &EventId) -> Result<Event> {
        Err(Error::ProductStoreUnavailable)
    }

    fn list(&self, _calendar: &CalendarId, _limit: usize) -> Result<Vec<Event>> {
        Err(Error::ProductStoreUnavailable)
    }

    fn search(&self, _calendar: &CalendarId, _text: &str, _limit: usize) -> Result<Vec<Event>> {
        Err(Error::ProductStoreUnavailable)
    }

    fn update(
        &mut self,
        _id: &EventId,
        _expected: EventRevision,
        _draft: EventDraft,
    ) -> Result<Event> {
        Err(Error::ProductStoreUnavailable)
    }

    fn delete(&mut self, _id: &EventId, _expected: EventRevision) -> Result<Event> {
        Err(Error::ProductStoreUnavailable)
    }
}

#[cfg(unix)]
enum ProductCalendarStore {
    Unavailable,
    SessionBound(Box<dyn SessionBoundEventStore>),
    Owner(CalendarSession<crate::owner_channel::CalendarOwnerClient, ProductRealtimeClock>),
}

#[cfg(unix)]
impl ProductCalendarStore {
    fn revalidate_session(&mut self) -> Result<()> {
        match self {
            Self::Unavailable => Err(Error::ProductStoreUnavailable),
            Self::SessionBound(store) => store.revalidate_session(),
            Self::Owner(session) => session.reload().map_err(|_| Error::ProductStoreUnavailable),
        }
    }

    /// Whether the change that just failed with `error` is known not to be
    /// stored, so the user may try it again. A lost Session or a write that
    /// may have been applied is not: trying again could store an event twice.
    fn refused_change(&self, error: &Error) -> bool {
        match (error, self) {
            (Error::ProductStoreUnavailable, Self::Owner(session)) => !session.needs_reload(),
            (Error::ProductStoreUnavailable, _) => false,
            _ => true,
        }
    }
}

#[cfg(unix)]
impl EventStore for ProductCalendarStore {
    fn create(&mut self, draft: EventDraft) -> Result<Event> {
        match self {
            Self::Unavailable => UnavailableProductCalendarStore.create(draft),
            Self::SessionBound(store) => store.create(draft),
            Self::Owner(session) => session.create(draft),
        }
    }

    fn get(&self, id: &EventId) -> Result<Event> {
        match self {
            Self::Unavailable => UnavailableProductCalendarStore.get(id),
            Self::SessionBound(store) => store.get(id),
            Self::Owner(session) => session.get(id),
        }
    }

    fn list(&self, calendar: &CalendarId, limit: usize) -> Result<Vec<Event>> {
        match self {
            Self::Unavailable => UnavailableProductCalendarStore.list(calendar, limit),
            Self::SessionBound(store) => store.list(calendar, limit),
            Self::Owner(session) => session.list(calendar, limit),
        }
    }

    fn search(&self, calendar: &CalendarId, text: &str, limit: usize) -> Result<Vec<Event>> {
        match self {
            Self::Unavailable => UnavailableProductCalendarStore.search(calendar, text, limit),
            Self::SessionBound(store) => store.search(calendar, text, limit),
            Self::Owner(session) => session.search(calendar, text, limit),
        }
    }

    fn update(
        &mut self,
        id: &EventId,
        expected: EventRevision,
        draft: EventDraft,
    ) -> Result<Event> {
        match self {
            Self::Unavailable => UnavailableProductCalendarStore.update(id, expected, draft),
            Self::SessionBound(store) => store.update(id, expected, draft),
            Self::Owner(session) => session.update(id, expected, draft),
        }
    }

    fn delete(&mut self, id: &EventId, expected: EventRevision) -> Result<Event> {
        match self {
            Self::Unavailable => UnavailableProductCalendarStore.delete(id, expected),
            Self::SessionBound(store) => store.delete(id, expected),
            Self::Owner(session) => session.delete(id, expected),
        }
    }
}

#[cfg(unix)]
pub struct CalendarProductSurfacePorts {
    pub frame_writer: SurfaceFrameWriter,
    pub input_receiver: SurfaceInputReceiver,
    pub cancel: SurfaceInputCancel,
}

/// Bootstrapped product process state. SurfaceReady is server-assigned route
/// metadata and does not carry Session, focus, or C3 process authority.
#[cfg(unix)]
pub struct CalendarProductRuntime {
    ready: SurfaceReady,
    ports: CalendarProductSurfacePorts,
    store: ProductCalendarStore,
    c1_provider_connected: bool,
    calendar_id: Option<CalendarId>,
    unavailable_close: Option<AgendaCanvasRect>,
}

#[cfg(unix)]
impl CalendarProductRuntime {
    /// Receive C2's one-time assignment over the exclusive stream inherited
    /// from C3, then split the stream for a frame writer and input reader.
    pub fn from_inherited_stream(
        stream: UnixStream,
    ) -> core::result::Result<Self, SurfaceClientError> {
        let (mut client, ready) =
            SurfaceClient::from_inherited_stream(stream, PRODUCT_CALENDAR_IDENTIFIER)?;
        client.negotiate_launched_pointer_wheel()?;
        let (frame_writer, input_receiver, cancel) = client.into_split()?;
        Ok(Self {
            ready,
            ports: CalendarProductSurfacePorts {
                frame_writer,
                input_receiver,
                cancel,
            },
            store: ProductCalendarStore::Unavailable,
            c1_provider_connected: false,
            calendar_id: None,
            unavailable_close: None,
        })
    }

    pub const fn surface_ready(&self) -> SurfaceReady {
        self.ready
    }

    pub const fn has_c1_provider(&self) -> bool {
        self.c1_provider_connected
    }

    /// Draw the established localized load-failure screen while C1 has not
    /// supplied the Session-bound Calendar snapshot provider. This is a
    /// display-only path and never queries the unavailable store.
    pub fn present_unavailable_screen(&mut self, locale: Locale) -> io::Result<u64> {
        if self.c1_provider_connected {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Calendar agenda renderer requires the C1 snapshot provider",
            ));
        }
        self.unavailable_close = None;
        let content = pointer_content(self.ready);
        let mut frame = crate::initial_screen::unavailable(content.unwrap_or(self.ready), locale);
        let close = content.and_then(|_| {
            pointer_bar(
                &mut frame,
                locale,
                &[(0, ""), (0, ""), (0, ""), (1, "calendar.pointer.close")],
            )
            .into_iter()
            .next()
            .map(|(_, bounds)| bounds)
        });
        let sequence = self
            .ports
            .frame_writer
            .present_frame(frame.width, frame.height, &frame.rgba8)
            .map_err(surface_bootstrap_error)?;
        self.unavailable_close = close;
        Ok(sequence)
    }

    /// Keep the initial screen alive until the focused user presses Escape,
    /// clicks Close or the Desktop closes the assigned surface channel.
    pub fn wait_until_closed(&mut self) -> io::Result<()> {
        loop {
            match self
                .ports
                .input_receiver
                .receive_input_event()
                .map_err(surface_bootstrap_error)?
            {
                Some(event)
                    if match event.kind {
                        SurfaceInputKind::Key {
                            code: 1,
                            pressed: true,
                        } => true,
                        SurfaceInputKind::PointerButton {
                            button: 1,
                            pressed: true,
                            x,
                            y,
                        } => self
                            .unavailable_close
                            .is_some_and(|bounds| pointer_contains(bounds, x, y)),
                        _ => false,
                    } =>
                {
                    self.ports.cancel.cancel()?;
                    return Ok(());
                }
                Some(_) => {}
                None => return Ok(()),
            }
        }
    }

    /// Install the owner-composed C1 provider before passing the store to the
    /// Calendar UI. Every provider operation is invoked inside its live C1
    /// Session effect guard.
    pub fn install_c1_provider<P>(&mut self, provider: P) -> Result<()>
    where
        P: C1SessionBoundCalendarProvider + 'static,
        P::Store: 'static,
    {
        if self.c1_provider_connected {
            return Err(Error::ProductStoreUnavailable);
        }
        self.store =
            ProductCalendarStore::SessionBound(Box::new(SessionBoundCalendarStore::new(provider)));
        self.c1_provider_connected = true;
        Ok(())
    }

    /// Install the dedicated C3-to-PID1 Calendar owner channel. The caller
    /// must receive this stream from the same child launch that supplied fd 3;
    /// the channel itself carries no caller-selected storage identity.
    #[cfg(unix)]
    pub fn install_owner_channel(
        &mut self,
        provider: crate::owner_channel::CalendarOwnerClient,
    ) -> Result<()> {
        if self.c1_provider_connected {
            return Err(Error::ProductStoreUnavailable);
        }
        let session = CalendarSession::open_with_provider(provider, ProductRealtimeClock)
            .map_err(|_| Error::ProductStoreUnavailable)?;
        self.calendar_id = Some(session.calendar_id().clone());
        self.store = ProductCalendarStore::Owner(session);
        self.c1_provider_connected = true;
        Ok(())
    }

    /// Reread through the same owner endpoint; failure closes the product UI.
    pub(crate) fn refresh_session(&mut self) -> Result<()> {
        self.store.revalidate_session()
    }

    /// Render the normal read-only Agenda from the owner-loaded Calendar
    /// session. Dates and cross-midnight membership use the approved fixed
    /// +09:00 Calendar projection; event selection remains keyed by EventId.
    /// The blocking Desktop input reader runs separately while this loop
    /// revalidates the same owner Session and snapshot every 100 ms.
    pub fn run_agenda(&mut self, locale: Locale) -> io::Result<()> {
        let Some(calendar_id) = self.calendar_id.clone() else {
            self.present_unavailable_screen(locale)?;
            return self.wait_until_closed();
        };
        let policy = DisplayPolicy::tokyo().map_err(calendar_ui_error)?;
        let recurrence_resolver = FixedOffsetResolver::new(
            ZoneId::new("Asia/Tokyo").map_err(calendar_ui_error)?,
            9 * 3_600,
        )
        .map_err(calendar_ui_error)?;
        self.refresh_session()
            .map_err(|_| unavailable_store_error())?;
        let events = self
            .store
            .list(&calendar_id, 1_000)
            .map_err(|_| unavailable_store_error())?;
        let (mut day, clock_missing) = policy
            .initial_date(&ProductRealtimeClock, None, &events)
            .map_err(calendar_ui_error)?;
        let mut selected: Option<AgendaSelection> = None;
        let mut projection = AgendaProjection::new();
        let mut detail_event_id: Option<EventId> = None;
        let mut detail: Option<Event> = None;
        let mut editor: Option<ProductEditor> = None;
        let mut editor_error: Option<EditorError> = None;
        let mut detail_mode = DetailMode::Read;
        let mut detail_scroll = 0;
        let mut shift = HeldShift::default();
        let mut wheel = VerticalWheel::default();
        let mut wheel_target = None;
        let (frame_writer, input_receiver, cancel) = (
            &mut self.ports.frame_writer,
            &mut self.ports.input_receiver,
            &self.ports.cancel,
        );
        let store = &mut self.store;
        let ready = self.ready;
        let pointer_ready = pointer_content(ready);
        let content_ready = pointer_ready.unwrap_or(ready);
        let (input_sender, input_events) = std::sync::mpsc::sync_channel(INPUT_QUEUE_CAPACITY);

        std::thread::scope(|scope| {
            scope.spawn(move || loop {
                let result = input_receiver.receive_input_event();
                let terminal = !matches!(result, Ok(Some(_)));
                if input_sender.send(result).is_err() || terminal {
                    break;
                }
            });

            let result = (|| {
                let mut events = events;
                let mut last_frame: Option<crate::initial_screen::InitialFrame> = None;
                // Received while typing was taken together, but not a part of it.
                let mut held_back = None;
                loop {
                    if detail_event_id.is_none() {
                        detail_mode = DetailMode::Read;
                    }
                    let mut names_event = false;
                    let mut shows_selection = false;
                    let mut pointer_rows = Vec::new();
                    let mut pointer_fields = Vec::new();
                    let mut detail_wheel = None;
                    let (mut frame, controls) = if let Some(current_editor) = editor.as_ref() {
                        let view = crate::initial_screen::event_editor_view(
                            content_ready,
                            locale,
                            current_editor.editor(),
                            current_editor.is_create(),
                            // The question comes first, as the next key answers it.
                            editor_error
                                .filter(|error| *error == EditorError::DiscardAsked)
                                .or(current_editor.outdated(detail.as_ref()))
                                .or(editor_error),
                        );
                        let choices = if editor_error == Some(EditorError::DiscardAsked) {
                            [
                                (0, "calendar.pointer.keep"),
                                (0, ""),
                                (0, ""),
                                (1, "calendar.pointer.discard"),
                            ]
                        } else {
                            [
                                (1, "calendar.pointer.cancel"),
                                (108, "calendar.pointer.next_field"),
                                (103, "calendar.pointer.previous_field"),
                                (28, "calendar.pointer.save"),
                            ]
                        };
                        pointer_fields = view.pointer_fields;
                        (view.frame, choices)
                    } else if let Some(event) = detail.as_ref() {
                        let view = crate::initial_screen::event_detail(
                            content_ready,
                            locale,
                            event,
                            &policy,
                            detail_mode,
                            detail_scroll,
                        );
                        names_event = view.names_event;
                        if detail_mode == DetailMode::Read {
                            // The text may have become shorter since.
                            detail_scroll = detail_scroll.min(view.max_scroll);
                            if view.max_scroll > 0 {
                                detail_wheel =
                                    Some((view.frame.width, view.frame.height, view.max_scroll));
                            }
                        }
                        let choices = match detail_mode {
                            DetailMode::Read => [
                                (1, "calendar.pointer.back"),
                                (18, "calendar.pointer.edit"),
                                (32, "calendar.pointer.delete"),
                                (0, ""),
                            ],
                            DetailMode::ConfirmDelete => [
                                (1, "calendar.pointer.cancel"),
                                (0, ""),
                                (0, ""),
                                if names_event {
                                    (28, "calendar.pointer.confirm_delete")
                                } else {
                                    (0, "")
                                },
                            ],
                            DetailMode::DeleteFailed => {
                                [(1, "calendar.pointer.back"), (0, ""), (0, ""), (0, "")]
                            }
                        };
                        (view.frame, choices)
                    } else {
                        projection
                            .refresh(&events, day, &policy, &recurrence_resolver)
                            .map_err(calendar_ui_error)?;
                        let selected_index = projection.reconcile(&mut selected);
                        let view = crate::initial_screen::agenda_with_selected_index(
                            content_ready,
                            locale,
                            day,
                            clock_missing,
                            &projection.events,
                            selected_index,
                            &policy,
                        );
                        shows_selection = view.shows_selection;
                        pointer_rows = view.pointer_rows;
                        (
                            view.frame,
                            [
                                (105, "calendar.pointer.previous_day"),
                                (106, "calendar.pointer.next_day"),
                                (49, "calendar.pointer.new"),
                                (1, "calendar.pointer.close"),
                            ],
                        )
                    };
                    let rendered_wheel_target = if detail_wheel.is_some() {
                        detail
                            .as_ref()
                            .map(|event| WheelTarget::Detail(event.id.clone(), event.revision))
                    } else if !pointer_rows.is_empty() {
                        Some(projection.wheel_target())
                    } else {
                        None
                    };
                    set_wheel_target(&mut wheel, &mut wheel_target, rendered_wheel_target);

                    let pointer_controls = pointer_ready
                        .map(|_| pointer_bar(&mut frame, locale, &controls))
                        .unwrap_or_default();
                    let frame_changed = last_frame.as_ref().is_none_or(|previous| {
                        previous.width != frame.width
                            || previous.height != frame.height
                            || previous.rgba8 != frame.rgba8
                    });
                    if frame_changed {
                        frame_writer
                            .present_frame(frame.width, frame.height, &frame.rgba8)
                            .map_err(surface_bootstrap_error)?;
                        last_frame = Some(frame);
                    }

                    let received = match held_back.take() {
                        Some(message) => Ok(message),
                        None => input_events.recv_timeout(Duration::from_millis(100)),
                    };
                    let input = match received {
                        Ok(Ok(Some(input))) => input,
                        Ok(Ok(None)) => return Ok(()),
                        Ok(Err(error)) => return Err(surface_bootstrap_error(error)),
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                            store
                                .revalidate_session()
                                .map_err(|_| unavailable_store_error())?;
                            events = store
                                .list(&calendar_id, 1_000)
                                .map_err(|_| unavailable_store_error())?;
                            let shown = detail.clone();
                            refresh_detail(store, &mut detail_event_id, &mut detail)?;
                            if detail_mode == DetailMode::ConfirmDelete && detail != shown {
                                detail_mode = DetailMode::Read;
                            }
                            continue;
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                            return Err(io::Error::new(
                                io::ErrorKind::BrokenPipe,
                                "Calendar input reader stopped",
                            ));
                        }
                    };

                    shift.follow(&input);

                    // The last periodic check can be almost 100 ms old when
                    // input arrives. Revalidate immediately before acting on
                    // the event so a closed Session cannot authorize a stale
                    // EventId lookup from cached state.
                    store
                        .revalidate_session()
                        .map_err(|_| unavailable_store_error())?;
                    events = store
                        .list(&calendar_id, 1_000)
                        .map_err(|_| unavailable_store_error())?;
                    let shown = detail.clone();
                    refresh_detail(store, &mut detail_event_id, &mut detail)?;
                    // A key that was meant for an event as it was on the screen
                    // must not act on its newer content, nor on the agenda once
                    // the event is gone. The next frame shows what there is now.
                    // An editor stays open with its input and says why it cannot
                    // save, so its keys keep their meaning.
                    let mut screen_changed =
                        shown.is_some() && detail.is_none() && editor.is_none();
                    if detail_mode == DetailMode::ConfirmDelete && detail != shown {
                        detail_mode = DetailMode::Read;
                        screen_changed = true;
                    }
                    if screen_changed
                        || (editor.is_none()
                            && shown != detail
                            && matches!(
                                input.kind,
                                SurfaceInputKind::PointerButton { .. }
                                    | SurfaceInputKind::PointerWheel { .. }
                            ))
                    {
                        wheel = VerticalWheel::default();
                        continue;
                    }

                    // Typing changes nothing but the open editor. What is waiting
                    // already is therefore taken with the check above and drawn
                    // once. Another focus or nontext input waits for that
                    // frame and its own check.
                    if let Some(current_editor) = editor
                        .as_mut()
                        .filter(|_| only_types_text(input.kind, &shift))
                    {
                        let mut typed = current_editor.type_text(input.kind, &shift);
                        for _ in 0..MAX_WAITING_INPUTS_PER_FRAME {
                            match input_events.try_recv() {
                                Ok(Ok(Some(next))) if shift.can_batch_text(&next) => {
                                    shift.follow(&next);
                                    typed |= current_editor.type_text(next.kind, &shift);
                                }
                                Ok(other) => {
                                    held_back = Some(other);
                                    break;
                                }
                                // The next frame's wait tells apart why.
                                Err(_) => break,
                            }
                        }
                        if typed {
                            editor_error = None;
                        }
                        continue;
                    }

                    let detail_scroll_at = |x, y| {
                        detail_wheel
                            .filter(|&(width, height, _)| x < width && y < height)
                            .map(|(_, _, max_scroll)| max_scroll)
                    };
                    let agenda_scroll_at = |x, y| {
                        pointer_rows
                            .iter()
                            .any(|&(_, rect)| pointer_contains(rect, x, y))
                    };
                    if let SurfaceInputKind::PointerMotion { x, y } = input.kind {
                        if detail_scroll_at(x, y).is_none() && !agenda_scroll_at(x, y) {
                            wheel = VerticalWheel::default();
                        }
                        continue;
                    }
                    if let SurfaceInputKind::PointerWheel { x, y, vertical, .. } = input.kind {
                        if let Some(max_scroll) = detail_scroll_at(x, y) {
                            detail_scroll = wheel.scroll_position(
                                input.focus_generation,
                                vertical,
                                detail_scroll,
                                max_scroll,
                            );
                        } else if agenda_scroll_at(x, y) && projection.source == events {
                            if let Some(current) = projection.reconcile(&mut selected) {
                                let next = wheel.scroll_position(
                                    input.focus_generation,
                                    vertical,
                                    current,
                                    projection.events.len() - 1,
                                );
                                selected = Some(selection_at(
                                    &projection.events,
                                    &projection.occurrences,
                                    next,
                                ));
                            }
                        } else {
                            wheel = VerticalWheel::default();
                        }
                        continue;
                    }

                    let code = match input.kind {
                        SurfaceInputKind::Key {
                            code,
                            pressed: true,
                        } => code,
                        SurfaceInputKind::PointerButton {
                            button: 1,
                            pressed: true,
                            x,
                            y,
                        } => {
                            let editor_field = pointer_fields.iter().find_map(|&(index, rect)| {
                                pointer_contains(rect, x, y).then_some(index)
                            });
                            if let Some((current_editor, index)) = editor.as_mut().zip(editor_field)
                            {
                                let editor = current_editor.editor_mut();
                                let focused = editor.focused();
                                if focused != index {
                                    let direction = if index > focused {
                                        KeyCode::ArrowDown
                                    } else {
                                        KeyCode::ArrowUp
                                    };
                                    for _ in 0..focused.abs_diff(index) {
                                        editor.handle(CalendarKey::Navigation(direction));
                                    }
                                    editor_error = None;
                                }
                                continue;
                            }
                            if let Some(&(index, _)) = pointer_rows
                                .iter()
                                .find(|&&(_, rect)| pointer_contains(rect, x, y))
                            {
                                // The row indices refer to the drawn projection. A changed
                                // snapshot must be drawn before a click can use its rows.
                                if projection.source != events {
                                    continue;
                                }
                                selected = Some(selection_at(
                                    &projection.events,
                                    &projection.occurrences,
                                    index,
                                ));
                                shows_selection = true;
                                28
                            } else if let Some(&(code, _)) = pointer_controls
                                .iter()
                                .find(|&&(_, rect)| pointer_contains(rect, x, y))
                            {
                                if code == 0 {
                                    editor_error = None;
                                    continue;
                                }
                                code
                            } else {
                                continue;
                            }
                        }
                        _ => continue,
                    };
                    wheel = VerticalWheel::default();

                    if let Some(mut current_editor) = editor.take() {
                        let Some(key) = editor_key(code, shift.is_held()) else {
                            editor = Some(current_editor);
                            continue;
                        };
                        match current_editor.editor_mut().handle(key) {
                            EditorAction::Continue => {
                                editor = Some(current_editor);
                                editor_error = None;
                            }
                            EditorAction::Cancel
                                if current_editor.has_unsaved_input()
                                    && editor_error != Some(EditorError::DiscardAsked) =>
                            {
                                editor = Some(current_editor);
                                // Escape must not answer a question that is not
                                // on the screen, so without room for it the
                                // input stays until it is saved or removed.
                                if crate::initial_screen::can_ask_to_discard(content_ready, locale)
                                {
                                    editor_error = Some(EditorError::DiscardAsked);
                                }
                            }
                            EditorAction::Cancel => editor_error = None,
                            EditorAction::Submit => match current_editor.editor_mut().submit() {
                                Err(problem) => {
                                    editor = Some(current_editor);
                                    editor_error = Some(problem.into());
                                }
                                Ok(draft) => match current_editor.save(store, draft) {
                                    Ok(saved) => {
                                        day = agenda_day(&saved, day, &policy);
                                        selected = Some(AgendaSelection {
                                            event_id: saved.id.clone(),
                                            occurrence: saved.draft.schedule.key(),
                                        });
                                        detail_event_id = Some(saved.id.clone());
                                        detail = Some(saved);
                                        detail_scroll = 0;
                                        detail_mode = DetailMode::Read;
                                        editor_error = None;
                                        events = store
                                            .list(&calendar_id, 1_000)
                                            .map_err(|_| unavailable_store_error())?;
                                    }
                                    Err(error) if store.refused_change(&error) => {
                                        editor = Some(current_editor);
                                        editor_error = Some(EditorError::NotSaved);
                                    }
                                    Err(_) => return Err(unavailable_store_error()),
                                },
                            },
                        }
                        continue;
                    }

                    if detail_event_id.is_some() {
                        if detail_mode == DetailMode::DeleteFailed {
                            detail_mode = DetailMode::Read;
                            // A repeated press of a confirming key must not
                            // leave the event before the message is read.
                            if matches!(code, 21 | 28 | 96) {
                                continue;
                            }
                        }
                        let confirm_delete = detail_mode == DetailMode::ConfirmDelete;
                        if !confirm_delete && calendar_key(code) == Some(CalendarKey::Text('e')) {
                            let event = detail.as_ref().ok_or_else(unavailable_store_error)?;
                            editor = Some(ProductEditor::new(
                                CalendarEditor::edit(event.draft.clone()),
                                Some(event.clone()),
                            ));
                            editor_error = None;
                            continue;
                        }
                        match detail_key_action(code, confirm_delete, names_event) {
                            DetailKeyAction::CancelDelete => detail_mode = DetailMode::Read,
                            DetailKeyAction::PromptDelete => {
                                detail_mode = DetailMode::ConfirmDelete
                            }
                            DetailKeyAction::ConfirmDelete => {
                                let event = detail.as_ref().ok_or_else(unavailable_store_error)?;
                                match store.delete(&event.id, event.revision) {
                                    Ok(_) => {
                                        detail_event_id = None;
                                        detail = None;
                                        detail_mode = DetailMode::Read;
                                        selected = None;
                                        events = store
                                            .list(&calendar_id, 1_000)
                                            .map_err(|_| unavailable_store_error())?;
                                    }
                                    Err(error) if store.refused_change(&error) => {
                                        detail_mode = DetailMode::DeleteFailed;
                                    }
                                    Err(_) => return Err(unavailable_store_error()),
                                }
                            }
                            DetailKeyAction::Back => {
                                detail_event_id = None;
                                detail = None;
                            }
                            // Drawing the next frame limits this to the text.
                            DetailKeyAction::ScrollDown => detail_scroll += 1,
                            DetailKeyAction::ScrollUp => {
                                detail_scroll = detail_scroll.saturating_sub(1);
                            }
                            DetailKeyAction::Ignore => {}
                        }
                        continue;
                    }
                    if code == 1 {
                        return Ok(());
                    }
                    if calendar_key(code) == Some(CalendarKey::Text('n')) {
                        let new_event = CalendarEditor::new(calendar_id.clone(), day)
                            .map_err(calendar_ui_error)?;
                        editor = Some(ProductEditor::new(new_event, None));
                        editor_error = None;
                        continue;
                    }
                    match code {
                        28 | 96 if !shows_selection => {}
                        105 => day = day.add_days(-1).map_err(calendar_ui_error)?,
                        106 => day = day.add_days(1).map_err(calendar_ui_error)?,
                        103 | 108 => {
                            projection
                                .refresh(&events, day, &policy, &recurrence_resolver)
                                .map_err(calendar_ui_error)?;
                            move_agenda_selection(
                                &projection.events,
                                &projection.occurrences,
                                &mut selected,
                                code == 108,
                            );
                        }
                        28 | 96 => {
                            projection
                                .refresh(&events, day, &policy, &recurrence_resolver)
                                .map_err(calendar_ui_error)?;
                            let Some(index) = projection.reconcile(&mut selected) else {
                                continue;
                            };
                            let event_id = projection.events[index].id.clone();
                            detail = Some(
                                store
                                    .get(&event_id)
                                    .map_err(|_| unavailable_store_error())?,
                            );
                            detail_event_id = Some(event_id);
                            detail_scroll = 0;
                        }
                        _ => {}
                    }
                }
            })();
            // A full queue can block the input thread in send even after
            // its surface socket is shut down.
            drop(input_events);
            let _ = cancel.cancel();
            result
        })
    }

    #[cfg(test)]
    pub(crate) fn event_store(&mut self) -> &mut dyn EventStore {
        &mut self.store
    }
}

/// Project the original stored events onto one display day without changing
/// the stored drafts. Recurrence expansion supplies each occurrence's shifted
/// schedule; the row keeps the series EventId so opening it still resolves the
/// canonical event through the owner store.
#[cfg(unix)]
fn project_agenda_rows(
    events: &[Event],
    day: Date,
    policy: &DisplayPolicy,
    resolver: &dyn TimeZoneResolver,
) -> nagi_calendar_core::Result<(Vec<Event>, Vec<OccurrenceKey>)> {
    if events.len() > AGENDA_LIMIT {
        return Err(Error::OutputLimitExceeded);
    }
    let window = policy.day_bounds(day)?;
    let context = ZoneContext {
        zone: ZoneId::new("Asia/Tokyo")?,
        choice: ResolveChoice::Reject,
    };
    let mut rows = Vec::new();
    for (index, event) in events.iter().enumerate() {
        let remaining_rows = AGENDA_LIMIT - rows.len();
        let future_events = events.len() - index - 1;
        let event_limit = remaining_rows.saturating_sub(future_events);
        let occurrences = match recurrence::expand(
            &event.draft,
            window,
            resolver,
            Some(&context),
            ExpansionLimits {
                max_scan: RECURRENCE_SCAN_LIMIT,
                max_output: event_limit,
            },
        ) {
            Ok(occurrences) if occurrences.len() <= event_limit => occurrences,
            Ok(_) | Err(Error::ScanLimitExceeded | Error::OutputLimitExceeded) => {
                if day_view::occurs_on(event, day, policy)? {
                    let interval = policy.display_interval(&event.draft.schedule)?;
                    let all_day = matches!(&event.draft.schedule, Schedule::AllDay { .. });
                    rows.push((all_day, interval, event.clone(), event.draft.schedule.key()));
                }
                continue;
            }
            Err(error) => return Err(error),
        };
        for occurrence in occurrences {
            let mut row = event.clone();
            row.draft.schedule = occurrence.schedule;
            let all_day = matches!(&row.draft.schedule, Schedule::AllDay { .. });
            rows.push((all_day, occurrence.interval, row, occurrence.original_key));
        }
    }
    rows.sort_unstable_by(|left, right| {
        (!left.0, left.1.start(), left.1.end(), &left.2.id).cmp(&(
            !right.0,
            right.1.start(),
            right.1.end(),
            &right.2.id,
        ))
    });
    Ok(rows
        .into_iter()
        .map(|(_, _, event, occurrence)| (event, occurrence))
        .unzip())
}

#[cfg(all(test, unix))]
fn agenda_rows(
    events: &[Event],
    day: Date,
    policy: &DisplayPolicy,
    resolver: &dyn TimeZoneResolver,
) -> nagi_calendar_core::Result<Vec<Event>> {
    project_agenda_rows(events, day, policy, resolver).map(|(events, _)| events)
}

#[cfg(all(test, unix))]
#[test]
fn pointer_wheel_restarts_when_periodic_refresh_replaces_its_target() {
    let id = EventId::new("event_wheel").unwrap();
    let first = EventRevision::new(7).unwrap();
    let next = EventRevision::new(8).unwrap();
    for (before, after) in [
        (
            WheelTarget::Detail(id.clone(), first),
            WheelTarget::Agenda(1),
        ),
        (
            WheelTarget::Detail(id.clone(), first),
            WheelTarget::Detail(id, next),
        ),
    ] {
        let mut wheel = VerticalWheel::default();
        let mut target = None;
        set_wheel_target(&mut wheel, &mut target, Some(before));
        assert_eq!(wheel.scroll_position(1, -60, 0, 10), 0);
        set_wheel_target(&mut wheel, &mut target, Some(after.clone()));
        assert_eq!(wheel.scroll_position(1, -60, 0, 10), 0);
        set_wheel_target(&mut wheel, &mut target, Some(after));
        assert_eq!(wheel.scroll_position(1, -60, 0, 10), 3);
    }
}

#[cfg(unix)]
#[derive(Clone, PartialEq, Eq)]
enum WheelTarget {
    Agenda(u64),
    Detail(EventId, EventRevision),
}

#[cfg(unix)]
fn set_wheel_target(
    wheel: &mut VerticalWheel,
    active: &mut Option<WheelTarget>,
    rendered: Option<WheelTarget>,
) {
    if *active != rendered {
        *wheel = VerticalWheel::default();
        *active = rendered;
    }
}

#[cfg(unix)]
struct ProductEditor {
    editor: CalendarEditor,
    /// The event being edited, or `None` for a new one.
    original: Option<Event>,
    /// The fields before the user changed any.
    opened_with: [String; 5],
}

#[cfg(unix)]
impl ProductEditor {
    fn new(editor: CalendarEditor, original: Option<Event>) -> Self {
        Self {
            opened_with: editor.fields().clone(),
            editor: editor
                .with_end_following_start()
                .with_moving_caret()
                .with_signs_in_title(),
            original,
        }
    }

    fn editor(&self) -> &CalendarEditor {
        &self.editor
    }

    fn editor_mut(&mut self) -> &mut CalendarEditor {
        &mut self.editor
    }

    /// Applies an input that [`only_types_text`]. Returns whether it was a key
    /// of the editor, and not Shift or a key let go.
    fn type_text(&mut self, input: SurfaceInputKind, shift: &HeldShift) -> bool {
        let SurfaceInputKind::Key {
            code,
            pressed: true,
        } = input
        else {
            return false;
        };
        let Some(key) = editor_key(code, shift.is_held()) else {
            return false;
        };
        let action = self.editor.handle(key);
        debug_assert_eq!(action, EditorAction::Continue);
        true
    }

    fn is_create(&self) -> bool {
        self.original.is_none()
    }

    /// Whether leaving the editor would lose something typed.
    fn has_unsaved_input(&self) -> bool {
        *self.editor.fields() != self.opened_with
    }

    /// Why an edit can no longer be saved, given the event as `stored` now.
    fn outdated(&self, stored: Option<&Event>) -> Option<EditorError> {
        let original = self.original.as_ref()?;
        match stored {
            None => Some(EditorError::EventDeleted),
            Some(stored) => {
                (stored.revision != original.revision).then_some(EditorError::EventChanged)
            }
        }
    }

    fn save(&self, store: &mut dyn EventStore, draft: EventDraft) -> Result<Event> {
        match &self.original {
            None => store.create(draft),
            Some(original) => store.update(&original.id, original.revision, draft),
        }
    }
}

/// The day on which the agenda lists `event`: the shown one if the event
/// touches it, otherwise the day the event starts.
#[cfg(unix)]
fn agenda_day(event: &Event, shown: Date, policy: &DisplayPolicy) -> Date {
    if day_view::occurs_on(event, shown, policy).unwrap_or(true) {
        return shown;
    }
    policy
        .display_interval(&event.draft.schedule)
        .and_then(|interval| policy.date_of(interval.start()))
        .unwrap_or(shown)
}

/// Which Shift keys are down. With one of them, keys type their other character
/// and Tab goes back a field, which the editor knows as the Up key.
#[cfg(unix)]
#[derive(Default)]
struct HeldShift {
    left: bool,
    right: bool,
    focus_generation: Option<u64>,
}

#[cfg(unix)]
impl HeldShift {
    fn can_batch_text(&self, input: &SurfaceInputEvent) -> bool {
        self.focus_generation == Some(input.focus_generation) && only_types_text(input.kind, self)
    }

    fn follow(&mut self, input: &SurfaceInputEvent) {
        let previous = self.focus_generation.replace(input.focus_generation);
        if previous != Some(input.focus_generation) {
            // A release may have happened while Calendar did not have focus.
            (self.left, self.right) = (false, false);
        }
        match input.kind {
            SurfaceInputKind::Key { code: 42, pressed } => self.left = pressed,
            SurfaceInputKind::Key { code: 54, pressed } => self.right = pressed,
            _ => {}
        }
    }

    fn is_held(&self) -> bool {
        self.left || self.right
    }
}

/// What a key means in the editor. The signs lie as on the US layout, like the
/// letters and digits of the shared map.
#[cfg(unix)]
fn editor_key(code: u16, shift: bool) -> Option<CalendarKey> {
    let (plain, shifted) = match code {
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
        _ => match calendar_key(code)? {
            CalendarKey::Text(letter) => (letter, letter.to_ascii_uppercase()),
            CalendarKey::Navigation(KeyCode::Tab) if shift => {
                return Some(CalendarKey::Navigation(KeyCode::ArrowUp));
            }
            key => return Some(key),
        },
    };
    Some(CalendarKey::Text(if shift { shifted } else { plain }))
}

/// Whether the input at most changes the text at the caret of an open editor.
#[cfg(unix)]
fn only_types_text(input: SurfaceInputKind, shift: &HeldShift) -> bool {
    let SurfaceInputKind::Key { code, pressed } = input else {
        return false;
    };
    !pressed
        || matches!(code, 42 | 54)
        || matches!(
            editor_key(code, shift.is_held()),
            Some(
                CalendarKey::Text(_)
                    | CalendarKey::Space
                    | CalendarKey::Backspace
                    | CalendarKey::Delete
            )
        )
}

#[cfg(unix)]
fn calendar_key(code: u16) -> Option<CalendarKey> {
    use CalendarKey::Navigation;
    Some(match code {
        1 => Navigation(KeyCode::Escape),
        14 => CalendarKey::Backspace,
        15 => Navigation(KeyCode::Tab),
        28 | 96 => Navigation(KeyCode::Enter),
        57 => CalendarKey::Space,
        102 => Navigation(KeyCode::Home),
        103 => Navigation(KeyCode::ArrowUp),
        105 => Navigation(KeyCode::ArrowLeft),
        106 => Navigation(KeyCode::ArrowRight),
        107 => Navigation(KeyCode::End),
        108 => Navigation(KeyCode::ArrowDown),
        111 => CalendarKey::Delete,
        _ => return calendar_login_character(code),
    })
}

#[cfg(target_os = "linux")]
fn calendar_login_character(code: u16) -> Option<CalendarKey> {
    calendar_alphanumeric_character_from_byte(libnagi::keyboard::key_alphanumeric(code))
}

#[cfg(not(any(target_os = "linux", test)))]
fn calendar_login_character(_code: u16) -> Option<CalendarKey> {
    None
}

/// The shared key map is only built for Linux. These are the few of its keys
/// that let the product's own loop be tested on another host.
#[cfg(all(test, not(target_os = "linux")))]
fn calendar_login_character(code: u16) -> Option<CalendarKey> {
    calendar_alphanumeric_character_from_byte(match code {
        2..=10 => Some(b'1' + (code - 2) as u8),
        11 => Some(b'0'),
        18 => Some(b'e'),
        30 => Some(b'a'),
        49 => Some(b'n'),
        _ => None,
    })
}

#[cfg(any(target_os = "linux", all(test, unix)))]
fn calendar_alphanumeric_character_from_byte(byte: Option<u8>) -> Option<CalendarKey> {
    let byte = byte?;
    (byte.is_ascii_lowercase() || byte.is_ascii_digit())
        .then(|| CalendarKey::Text(char::from(byte)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DetailKeyAction {
    Ignore,
    Back,
    ScrollUp,
    ScrollDown,
    PromptDelete,
    CancelDelete,
    ConfirmDelete,
}

/// `names_event` tells whether the frame on screen shows which event a pending
/// delete is about. Without that the delete can only be cancelled.
fn detail_key_action(code: u16, confirming_delete: bool, names_event: bool) -> DetailKeyAction {
    if code == 1 {
        return if confirming_delete {
            DetailKeyAction::CancelDelete
        } else {
            DetailKeyAction::Back
        };
    }
    if confirming_delete {
        return if names_event && matches!(code, 21 | 28 | 96) {
            DetailKeyAction::ConfirmDelete
        } else {
            DetailKeyAction::Ignore
        };
    }
    match code {
        32 => DetailKeyAction::PromptDelete,
        28 | 96 => DetailKeyAction::Back,
        103 => DetailKeyAction::ScrollUp,
        108 => DetailKeyAction::ScrollDown,
        _ => DetailKeyAction::Ignore,
    }
}

#[cfg(test)]
mod detail_key_tests {
    use super::{detail_key_action, DetailKeyAction};

    #[test]
    fn deleting_from_detail_requires_a_separate_confirmation() {
        assert_eq!(
            detail_key_action(32, false, true),
            DetailKeyAction::PromptDelete
        );
        assert_eq!(detail_key_action(21, false, true), DetailKeyAction::Ignore);
        assert_eq!(
            detail_key_action(1, true, true),
            DetailKeyAction::CancelDelete
        );
        assert_eq!(
            detail_key_action(21, true, true),
            DetailKeyAction::ConfirmDelete
        );
        assert_eq!(
            detail_key_action(28, true, true),
            DetailKeyAction::ConfirmDelete
        );
        assert_eq!(detail_key_action(28, false, true), DetailKeyAction::Back);
    }

    #[test]
    fn arrows_scroll_the_detail_but_not_a_pending_delete() {
        for (code, action) in [
            (103, DetailKeyAction::ScrollUp),
            (108, DetailKeyAction::ScrollDown),
        ] {
            assert_eq!(detail_key_action(code, false, false), action);
            for names_event in [false, true] {
                assert_eq!(
                    detail_key_action(code, true, names_event),
                    DetailKeyAction::Ignore
                );
            }
        }
    }

    #[test]
    fn a_delete_whose_event_is_not_shown_can_only_be_cancelled() {
        for code in [21, 28, 96] {
            assert_eq!(
                detail_key_action(code, true, false),
                DetailKeyAction::Ignore
            );
        }
        assert_eq!(
            detail_key_action(1, true, false),
            DetailKeyAction::CancelDelete
        );
    }
}

#[cfg(all(test, unix))]
mod shared_alphanumeric_key_tests {
    use super::{calendar_alphanumeric_character_from_byte, CalendarKey};

    #[test]
    fn shared_alphanumeric_map_results_are_filtered_to_lowercase_ascii() {
        assert_eq!(
            calendar_alphanumeric_character_from_byte(Some(b'a')),
            Some(CalendarKey::Text('a'))
        );
        assert_eq!(
            calendar_alphanumeric_character_from_byte(Some(b'7')),
            Some(CalendarKey::Text('7'))
        );
        for byte in [None, Some(b'A'), Some(b'-'), Some(b' '), Some(0xE3)] {
            assert_eq!(calendar_alphanumeric_character_from_byte(byte), None);
        }
    }
}

#[cfg(all(test, unix))]
mod editor_flow_tests {
    use super::{calendar_key, ProductEditor};
    use nagi_calendar_core::model::{EventDraft, Interval, Schedule};
    use nagi_calendar_core::store::{EventStore, InMemoryStore, SequentialIds};
    use nagi_calendar_core::time::{Date, FixedClock, Instant};
    use nagi_calendar_input_adapter::{CalendarEditor, CalendarKey};

    fn store() -> InMemoryStore<FixedClock, SequentialIds> {
        InMemoryStore::new(FixedClock(1_000_000), SequentialIds::new(), 8).unwrap()
    }

    #[test]
    fn product_editor_restarts_shift_on_new_surface_focus() {
        use super::{HeldShift, SurfaceInputEvent, SurfaceInputKind};

        let mut store = store();
        let calendar = store.create_calendar("Calendar editor test", None).unwrap();
        let mut editor = ProductEditor::new(
            CalendarEditor::new(calendar.id, Date::new(2026, 12, 8).unwrap()).unwrap(),
            None,
        );
        let mut shift = HeldShift::default();
        for (sequence, (focus_generation, code)) in
            (1..).zip([(1, 42), (1, 30), (2, 18), (2, 54), (2, 49)])
        {
            let event = SurfaceInputEvent {
                surface_id: 1,
                surface_generation: 1,
                focus_generation,
                sequence,
                kind: SurfaceInputKind::Key {
                    code,
                    pressed: true,
                },
            };
            // The first key of a new focus must get its own Session check.
            assert_eq!(shift.can_batch_text(&event), !matches!(sequence, 1 | 3));
            shift.follow(&event);
            editor.type_text(event.kind, &shift);
        }
        let draft = editor.editor().draft().unwrap();
        assert_eq!(draft.title, "AeN");
    }

    #[test]
    fn product_editor_create_then_edit_keeps_event_id_and_advances_revision() {
        let ns = super::product_clock_ns(std::time::Duration::from_nanos(1_000_789)).unwrap();
        let mut store = InMemoryStore::new(FixedClock(ns), SequentialIds::new(), 8).unwrap();
        let calendar = store.create_calendar("Calendar editor test", None).unwrap();
        let mut create = ProductEditor::new(
            CalendarEditor::new(calendar.id.clone(), Date::new(2026, 12, 8).unwrap()).unwrap(),
            None,
        );
        create.editor_mut().handle(CalendarKey::Text('A'));
        assert_eq!(calendar_key(57), Some(CalendarKey::Space));
        create.editor_mut().handle(calendar_key(57).unwrap());
        create.editor_mut().handle(CalendarKey::Text('1'));
        let create_draft = create.editor().draft().unwrap();
        let created = create.save(&mut store, create_draft).unwrap();
        assert_eq!(created.created_at, Instant(1_000));
        assert_eq!(created.draft.title, "A 1");
        assert_eq!(created.revision.get(), 1);

        let mut edit = ProductEditor::new(
            CalendarEditor::edit(created.draft.clone()),
            Some(created.clone()),
        );
        edit.editor_mut().handle(CalendarKey::Text('B'));
        let edit_draft = edit.editor().draft().unwrap();
        let updated = edit.save(&mut store, edit_draft).unwrap();
        assert_eq!(updated.id, created.id);
        assert_eq!(updated.revision.get(), created.revision.get() + 1);
        assert_eq!(updated.draft.title, "A 1B");
    }

    #[test]
    fn product_editor_update_uses_the_revision_captured_when_detail_opened() {
        let mut store = store();
        let calendar = store.create_calendar("Calendar editor test", None).unwrap();
        let schedule = Schedule::Instant(Interval::new(Instant(10), Instant(20)).unwrap());
        let original = store
            .create(EventDraft::new(calendar.id, "Before", schedule))
            .unwrap();
        let mut stale_edit = ProductEditor::new(
            CalendarEditor::edit(original.draft.clone()),
            Some(original.clone()),
        );
        stale_edit.editor_mut().handle(CalendarKey::Text('S'));

        let mut concurrent_draft = original.draft.clone();
        concurrent_draft.title = "Concurrent".to_owned();
        store
            .update(&original.id, original.revision, concurrent_draft)
            .unwrap();

        let stale_draft = stale_edit.editor().draft().unwrap();
        assert!(matches!(
            stale_edit.save(&mut store, stale_draft),
            Err(nagi_calendar_core::Error::RevisionConflict)
        ));
        let current = store.get(&original.id).unwrap();
        assert_eq!(current.draft.title, "Concurrent");
        assert_eq!(current.revision.get(), original.revision.get() + 1);
    }
}

/// Transfer C3's exclusive inherited Desktop stream and Calendar owner stream
/// to the product runtime.
///
/// # Safety
/// The caller must be the product process's initial entry path, must call this
/// exactly once before creating any other owner for descriptors 3 and 4, and
/// must satisfy C3's contract that descriptor 3 is this app's connected
/// Desktop stream and descriptor 4 is its exclusive Calendar owner stream.
#[cfg(target_os = "linux")]
pub unsafe fn run_from_inherited_fds<R>(
    start_ui: impl FnOnce(
        CalendarProductRuntime,
        crate::owner_channel::CalendarOwnerClient,
    ) -> io::Result<R>,
) -> io::Result<R> {
    // Take the owner endpoint first so a missing FD 4 fails before C2 surface
    // initialization begins. Both descriptors are issued for this exact C3
    // child; the owner server independently revalidates its child/session.
    let owner_stream = unsafe { take_inherited_owner_fd4() }?;
    let surface_stream = unsafe { take_inherited_surface_fd3() }?;
    let runtime = CalendarProductRuntime::from_inherited_stream(surface_stream)
        .map_err(surface_bootstrap_error)?;
    start_ui(
        runtime,
        crate::owner_channel::CalendarOwnerClient::new(owner_stream),
    )
}

#[cfg(target_os = "linux")]
unsafe fn take_inherited_surface_fd3() -> io::Result<UnixStream> {
    // SAFETY: the caller is the exclusive initial C3 product entry.
    unsafe { take_inherited_unix_stream(3, "fd 3") }
}

#[cfg(target_os = "linux")]
unsafe fn take_inherited_owner_fd4() -> io::Result<UnixStream> {
    // SAFETY: the caller is the exclusive initial C3 product entry.
    unsafe { take_inherited_unix_stream(4, "fd 4") }
}

#[cfg(target_os = "linux")]
unsafe fn take_inherited_unix_stream(
    inherited_fd: libc::c_int,
    descriptor_name: &str,
) -> io::Result<UnixStream> {
    use std::{
        mem::{size_of, zeroed},
        os::fd::{AsRawFd, FromRawFd, OwnedFd},
        ptr,
    };

    // SAFETY: F_GETFD only reads descriptor metadata. Ownership itself is the
    // C3 guarantee required by the public unsafe entrypoint.
    let descriptor_flags = unsafe { libc::fcntl(inherited_fd, libc::F_GETFD) };
    if descriptor_flags < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the caller promises exclusive ownership of this C3-inherited fd.
    let owned = unsafe { OwnedFd::from_raw_fd(inherited_fd) };
    let raw_fd = owned.as_raw_fd();

    let mut socket_type: libc::c_int = 0;
    let mut socket_type_length = size_of::<libc::c_int>() as libc::socklen_t;
    // SAFETY: the pointers reference writable values of the sizes supplied.
    let socket_type_result = unsafe {
        libc::getsockopt(
            raw_fd,
            libc::SOL_SOCKET,
            libc::SO_TYPE,
            ptr::addr_of_mut!(socket_type).cast(),
            &mut socket_type_length,
        )
    };
    if socket_type_result != 0 {
        return Err(io::Error::last_os_error());
    }
    if socket_type != libc::SOCK_STREAM {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("inherited {descriptor_name} is not a stream socket"),
        ));
    }

    // SAFETY: `address` is zero-initialized and `address_length` is its size.
    let mut address: libc::sockaddr_storage = unsafe { zeroed() };
    let mut address_length = size_of::<libc::sockaddr_storage>() as libc::socklen_t;
    // SAFETY: the pointers reference writable values of the sizes supplied.
    let address_result = unsafe {
        libc::getsockname(
            raw_fd,
            (&mut address as *mut libc::sockaddr_storage).cast(),
            &mut address_length,
        )
    };
    if address_result != 0 {
        return Err(io::Error::last_os_error());
    }
    if libc::c_int::from(address.ss_family) != libc::AF_UNIX {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("inherited {descriptor_name} is not an AF_UNIX socket"),
        ));
    }

    // SAFETY: `peer_address` is zero-initialized and its length is supplied.
    let mut peer_address: libc::sockaddr_storage = unsafe { zeroed() };
    let mut peer_address_length = size_of::<libc::sockaddr_storage>() as libc::socklen_t;
    // SAFETY: the pointers reference writable values of the sizes supplied.
    let peer_result = unsafe {
        libc::getpeername(
            raw_fd,
            (&mut peer_address as *mut libc::sockaddr_storage).cast(),
            &mut peer_address_length,
        )
    };
    if peer_result != 0 {
        return Err(io::Error::last_os_error());
    }
    if libc::c_int::from(peer_address.ss_family) != libc::AF_UNIX {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("inherited {descriptor_name} is not connected to an AF_UNIX peer"),
        ));
    }

    // SAFETY: fcntl uses the descriptor and integer flags, with no pointer.
    if unsafe { libc::fcntl(raw_fd, libc::F_SETFD, descriptor_flags | libc::FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(UnixStream::from(owned))
}

#[cfg(unix)]
fn calendar_ui_error(error: nagi_calendar_core::Error) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("Calendar UI model: {error:?}"),
    )
}

#[cfg(unix)]
fn unavailable_store_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Calendar owner store is unavailable",
    )
}

#[cfg(unix)]
fn refresh_detail(
    store: &ProductCalendarStore,
    detail_event_id: &mut Option<EventId>,
    detail: &mut Option<Event>,
) -> io::Result<()> {
    let Some(event_id) = detail_event_id.as_ref() else {
        *detail = None;
        return Ok(());
    };
    match store.get(event_id) {
        Ok(event) => *detail = Some(event),
        Err(Error::NotFound) => {
            *detail_event_id = None;
            *detail = None;
        }
        Err(_) => return Err(unavailable_store_error()),
    }
    Ok(())
}

#[cfg(unix)]
fn surface_bootstrap_error(error: SurfaceClientError) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("Calendar surface: {error:?}"),
    )
}

#[cfg(all(test, unix))]
mod recurrence_display_tests {
    use super::{agenda_rows, move_agenda_selection, project_agenda_rows, selection_at};
    use nagi_calendar_core::day_view::DisplayPolicy;
    use nagi_calendar_core::model::{
        CalendarId, Event, EventDraft, EventId, EventRevision, Interval, OccurrenceKey, Schedule,
    };
    use nagi_calendar_core::recurrence::{Frequency, Recurrence, RecurrenceBound};
    use nagi_calendar_core::time::{
        Date, FixedOffsetResolver, Instant, LocalDateTime, ZoneId, DAY, SECOND,
    };
    use std::collections::BTreeSet;

    fn date(day: u8) -> Date {
        Date::new(2026, 12, day).unwrap()
    }

    fn local(day: Date, hour: u8) -> LocalDateTime {
        LocalDateTime::new(day, hour, 0, 0, 0).unwrap()
    }

    fn projection() -> (DisplayPolicy, FixedOffsetResolver) {
        let policy = DisplayPolicy::tokyo().unwrap();
        let resolver =
            FixedOffsetResolver::new(ZoneId::new("Asia/Tokyo").unwrap(), 9 * 3600).unwrap();
        (policy, resolver)
    }

    fn event(day: Date, recurrence: Recurrence) -> Event {
        let mut draft = EventDraft::new(
            CalendarId::new("cal_1").unwrap(),
            "Repeated plan",
            Schedule::Floating {
                start: local(day, 9),
                end: local(day, 10),
            },
        );
        draft.recurrence = Some(recurrence);
        Event {
            id: EventId::new("event_repeated").unwrap(),
            revision: EventRevision::new(7).unwrap(),
            created_at: Instant(1),
            modified_at: Instant(2),
            draft,
        }
    }

    fn local_hour(row: &Event, policy: &DisplayPolicy) -> u8 {
        let start = policy
            .display_interval(&row.draft.schedule)
            .unwrap()
            .start();
        let local = policy.local_time(start).unwrap();
        u8::try_from((local.naive_micros() - local.date().epoch_days() * DAY) / (3_600 * SECOND))
            .unwrap()
    }

    #[test]
    fn same_day_agenda_refresh_drops_the_previous_rows_wheel_remainder() {
        use super::{set_wheel_target, AgendaProjection, VerticalWheel};

        let (policy, resolver) = projection();
        let day = date(21);
        let mut source = [event(
            day,
            Recurrence {
                frequency: Frequency::Daily,
                interval: 1,
                bound: RecurrenceBound::Count(3),
            },
        )];
        let mut agenda = AgendaProjection::new();
        let mut wheel = VerticalWheel::default();
        let mut target = None;

        agenda.refresh(&source, day, &policy, &resolver).unwrap();
        set_wheel_target(&mut wheel, &mut target, Some(agenda.wheel_target()));
        assert_eq!(wheel.scroll_position(1, -60, 0, 10), 0);

        source[0].revision = EventRevision::new(8).unwrap();
        agenda.refresh(&source, day, &policy, &resolver).unwrap();
        set_wheel_target(&mut wheel, &mut target, Some(agenda.wheel_target()));
        assert_eq!(wheel.scroll_position(1, -60, 0, 10), 0);

        agenda.refresh(&source, day, &policy, &resolver).unwrap();
        set_wheel_target(&mut wheel, &mut target, Some(agenda.wheel_target()));
        assert_eq!(wheel.scroll_position(1, -60, 0, 10), 3);
    }

    #[test]
    fn a_daily_series_is_projected_onto_each_day_until_its_count() {
        let (policy, resolver) = projection();
        let first = date(21);
        let event = event(
            first,
            Recurrence {
                frequency: Frequency::Daily,
                interval: 1,
                bound: RecurrenceBound::Count(3),
            },
        );

        for day in [date(21), date(22), date(23)] {
            let rows = agenda_rows(std::slice::from_ref(&event), day, &policy, &resolver).unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].id, event.id);
            assert_eq!(rows[0].revision, event.revision);
            assert_eq!(local_hour(&rows[0], &policy), 9);
            assert_eq!(
                policy
                    .display_interval(&rows[0].draft.schedule)
                    .unwrap()
                    .start()
                    .0,
                policy.day_bounds(day).unwrap().start().0 + 9 * 3600 * SECOND
            );
        }
        assert!(
            agenda_rows(std::slice::from_ref(&event), date(24), &policy, &resolver)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_weekly_series_uses_the_declared_weekdays() {
        let (policy, resolver) = projection();
        let event = event(
            date(21),
            Recurrence {
                frequency: Frequency::Weekly {
                    weekdays: BTreeSet::from([0, 2]),
                },
                interval: 1,
                bound: RecurrenceBound::Count(3),
            },
        );

        assert_eq!(
            agenda_rows(std::slice::from_ref(&event), date(21), &policy, &resolver)
                .unwrap()
                .len(),
            1
        );
        assert!(
            agenda_rows(std::slice::from_ref(&event), date(22), &policy, &resolver)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            agenda_rows(std::slice::from_ref(&event), date(23), &policy, &resolver)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            agenda_rows(std::slice::from_ref(&event), date(28), &policy, &resolver)
                .unwrap()
                .len(),
            1
        );
        assert!(agenda_rows(&[event], date(30), &policy, &resolver)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn an_exdate_hides_only_that_occurrence_from_the_agenda() {
        let (policy, resolver) = projection();
        let first = date(21);
        let mut event = event(
            first,
            Recurrence {
                frequency: Frequency::Daily,
                interval: 1,
                bound: RecurrenceBound::Count(3),
            },
        );
        event
            .draft
            .exdates
            .insert(OccurrenceKey::Local(local(date(22), 9)));

        assert_eq!(
            agenda_rows(std::slice::from_ref(&event), date(21), &policy, &resolver)
                .unwrap()
                .len(),
            1
        );
        assert!(
            agenda_rows(std::slice::from_ref(&event), date(22), &policy, &resolver)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            agenda_rows(&[event], date(23), &policy, &resolver)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn an_override_replaces_only_the_selected_occurrence_schedule() {
        let (policy, resolver) = projection();
        let first = date(21);
        let mut event = event(
            first,
            Recurrence {
                frequency: Frequency::Daily,
                interval: 1,
                bound: RecurrenceBound::Count(3),
            },
        );
        event.draft.overrides.insert(
            OccurrenceKey::Local(local(date(22), 9)),
            Schedule::Floating {
                start: local(date(22), 14),
                end: local(date(22), 15),
            },
        );

        let rows = agenda_rows(std::slice::from_ref(&event), date(22), &policy, &resolver).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(local_hour(&rows[0], &policy), 14);
        let before =
            agenda_rows(std::slice::from_ref(&event), date(21), &policy, &resolver).unwrap();
        assert_eq!(local_hour(&before[0], &policy), 9);
        let after = agenda_rows(&[event], date(23), &policy, &resolver).unwrap();
        assert_eq!(local_hour(&after[0], &policy), 9);
    }

    #[test]
    fn an_inclusive_until_keeps_its_matching_occurrence_and_stops_after_it() {
        let (policy, resolver) = projection();
        let event = event(
            date(21),
            Recurrence {
                frequency: Frequency::Daily,
                interval: 1,
                bound: RecurrenceBound::Until(OccurrenceKey::Local(local(date(23), 9))),
            },
        );

        assert_eq!(
            agenda_rows(std::slice::from_ref(&event), date(23), &policy, &resolver)
                .unwrap()
                .len(),
            1
        );
        assert!(agenda_rows(&[event], date(24), &policy, &resolver)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn an_over_limit_rule_falls_back_to_its_original_day_row() {
        let (policy, resolver) = projection();
        let day = date(21);
        let start = policy.day_bounds(day).unwrap().start();
        let mut event = event(
            day,
            Recurrence {
                frequency: Frequency::InstantEvery { micros: SECOND },
                interval: 1,
                bound: RecurrenceBound::Count(1_001),
            },
        );
        event.draft.schedule =
            Schedule::Instant(Interval::new(start, start.checked_add(SECOND).unwrap()).unwrap());

        let rows = agenda_rows(std::slice::from_ref(&event), day, &policy, &resolver).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, event.id);
        assert_eq!(rows[0].draft.schedule, event.draft.schedule);
    }

    #[test]
    fn combined_row_cap_falls_back_for_a_later_event() {
        let (policy, resolver) = projection();
        let day = date(21);
        let start = policy.day_bounds(day).unwrap().start();
        let make_event = |id: &str| {
            let mut event = event(
                day,
                Recurrence {
                    frequency: Frequency::InstantEvery {
                        micros: 2 * 60 * SECOND,
                    },
                    interval: 1,
                    bound: RecurrenceBound::Count(20_000),
                },
            );
            event.id = EventId::new(id).unwrap();
            event.draft.schedule = Schedule::Instant(
                Interval::new(start, start.checked_add(SECOND).unwrap()).unwrap(),
            );
            event
        };

        let rows = agenda_rows(
            &[make_event("event_first"), make_event("event_second")],
            day,
            &policy,
            &resolver,
        )
        .unwrap();

        assert!(rows.len() <= super::AGENDA_LIMIT);
        assert!(rows.iter().any(|row| row.id.as_str() == "event_first"));
        assert!(rows.iter().any(|row| row.id.as_str() == "event_second"));
    }

    #[test]
    fn full_row_cap_leaves_space_for_a_later_event() {
        let (policy, resolver) = projection();
        let day = date(21);
        let start = policy.day_bounds(day).unwrap().start();
        let mut repeated = event(
            day,
            Recurrence {
                frequency: Frequency::InstantEvery { micros: SECOND },
                interval: 1,
                bound: RecurrenceBound::Count(1_000),
            },
        );
        repeated.id = EventId::new("event_repeated").unwrap();
        repeated.draft.schedule =
            Schedule::Instant(Interval::new(start, start.checked_add(SECOND).unwrap()).unwrap());
        let mut ordinary = event(
            day,
            Recurrence {
                frequency: Frequency::Daily,
                interval: 1,
                bound: RecurrenceBound::Count(1),
            },
        );
        ordinary.id = EventId::new("event_ordinary").unwrap();
        ordinary.draft.recurrence = None;

        let rows = agenda_rows(&[repeated, ordinary], day, &policy, &resolver).unwrap();

        assert_eq!(rows.len(), 2);
        assert_eq!(
            rows.iter()
                .filter(|row| row.id.as_str() == "event_ordinary")
                .count(),
            1
        );
        assert_eq!(
            rows.iter()
                .filter(|row| row.id.as_str() == "event_repeated")
                .count(),
            1
        );
    }

    #[test]
    fn an_unexpandable_rule_does_not_hide_the_other_events_on_the_day() {
        let (policy, resolver) = projection();
        let first = date(1);
        let day = first.add_days(70_000).unwrap();
        let unexpandable = event(
            first,
            Recurrence {
                frequency: Frequency::Weekly {
                    weekdays: BTreeSet::from([0]),
                },
                interval: 1,
                bound: RecurrenceBound::Count(10_000),
            },
        );
        let mut ordinary = event(
            day,
            Recurrence {
                frequency: Frequency::Daily,
                interval: 1,
                bound: RecurrenceBound::Count(1),
            },
        );
        ordinary.draft.recurrence = None;
        ordinary.id = EventId::new("event_ordinary").unwrap();

        let rows = agenda_rows(&[unexpandable, ordinary.clone()], day, &policy, &resolver).unwrap();

        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, ordinary.id);
    }

    #[test]
    fn repeated_occurrences_on_one_day_have_distinct_selection_rows() {
        let (policy, resolver) = projection();
        let day = date(21);
        let start = policy.day_bounds(day).unwrap().start();
        let mut event = event(
            day,
            Recurrence {
                frequency: Frequency::InstantEvery { micros: SECOND },
                interval: 1,
                bound: RecurrenceBound::Count(3),
            },
        );
        event.draft.schedule =
            Schedule::Instant(Interval::new(start, start.checked_add(SECOND).unwrap()).unwrap());

        let (rows, occurrences) =
            project_agenda_rows(std::slice::from_ref(&event), day, &policy, &resolver).unwrap();
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().all(|row| row.id == event.id));
        assert_ne!(occurrences[0], occurrences[1]);
        assert_ne!(occurrences[1], occurrences[2]);

        let mut selected = Some(selection_at(&rows, &occurrences, 0));
        assert_eq!(
            move_agenda_selection(&rows, &occurrences, &mut selected, true),
            Some(event.id.clone())
        );
        assert_eq!(selected, Some(selection_at(&rows, &occurrences, 1)));
        assert_eq!(
            move_agenda_selection(&rows, &occurrences, &mut selected, true),
            Some(event.id.clone())
        );
        assert_eq!(selected, Some(selection_at(&rows, &occurrences, 2)));
    }

    #[test]
    fn a_long_count_rule_is_projected_without_walking_every_prior_occurrence() {
        let (policy, resolver) = projection();
        let first = date(1);
        let day = first.add_days(65_535).unwrap();
        let events = (0..100)
            .map(|index| {
                let mut event = event(
                    first,
                    Recurrence {
                        frequency: Frequency::Daily,
                        interval: 1,
                        bound: RecurrenceBound::Count(65_536),
                    },
                );
                event.id = EventId::new(format!("event_repeated_{index}")).unwrap();
                event
            })
            .collect::<Vec<_>>();

        let started = std::time::Instant::now();
        let rows = agenda_rows(&events, day, &policy, &resolver).unwrap();
        let elapsed = started.elapsed();

        assert_eq!(rows.len(), 100);
        assert!(
            elapsed.as_secs_f64() < 2.0,
            "agenda projection took {elapsed:?}"
        );
    }

    #[test]
    fn a_long_weekly_count_rule_is_projected_without_walking_every_prior_week_day() {
        let (policy, resolver) = projection();
        let first = date(1);
        let day = first.add_days(65_535).unwrap();
        let events = (0..100)
            .map(|index| {
                let mut event = event(
                    first,
                    Recurrence {
                        frequency: Frequency::Weekly {
                            weekdays: BTreeSet::from([0, 1, 2, 3, 4, 5, 6]),
                        },
                        interval: 1,
                        bound: RecurrenceBound::Count(65_536),
                    },
                );
                event.id = EventId::new(format!("event_weekly_{index}")).unwrap();
                event
            })
            .collect::<Vec<_>>();

        let started = std::time::Instant::now();
        let rows = agenda_rows(&events, day, &policy, &resolver).unwrap();
        let elapsed = started.elapsed();

        assert_eq!(rows.len(), 100);
        assert!(
            elapsed.as_secs_f64() < 2.0,
            "weekly agenda projection took {elapsed:?}"
        );
    }

    #[test]
    fn a_long_monthly_count_rule_is_projected_without_walking_every_prior_month() {
        let (policy, resolver) = projection();
        let first = Date::new(2026, 1, 31).unwrap();
        let day = Date::new(7484, 1, 31).unwrap();
        let events = (0..100)
            .map(|index| {
                let mut event = event(
                    first,
                    Recurrence {
                        frequency: Frequency::Monthly,
                        interval: 1,
                        bound: RecurrenceBound::Count(65_536),
                    },
                );
                event.id = EventId::new(format!("event_monthly_{index}")).unwrap();
                event
            })
            .collect::<Vec<_>>();

        let started = std::time::Instant::now();
        let rows = agenda_rows(&events, day, &policy, &resolver).unwrap();
        let elapsed = started.elapsed();

        assert_eq!(rows.len(), 100);
        assert!(
            elapsed.as_secs_f64() < 0.5,
            "monthly agenda projection took {elapsed:?}"
        );
    }
}
