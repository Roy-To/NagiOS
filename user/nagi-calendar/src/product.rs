//! Calendar's normal C3 product-process entry and persistence boundary.
//!
//! C3 supplies the connected AF_UNIX stream on descriptor 3. C2 assigns the
//! surface route on that stream. Neither the route nor physical input events
//! convey C1 Session authority. A C1 provider must bind every store operation
//! to the same live Session and its owner-issued Calendar root. Until it is
//! supplied, [`UnavailableProductCalendarStore`] rejects all reads and writes.

use crate::snapshot_session::CalendarSession;
use nagi_calendar_core::time::RealtimeSource;
use nagi_calendar_core::{
    model::{CalendarId, Event, EventDraft, EventId, EventRevision},
    store::EventStore,
    Error, Result,
};

#[cfg(unix)]
use nagi_desktop_surface_contract::{
    SurfaceClient, SurfaceClientError, SurfaceFrameWriter, SurfaceInputCancel,
    SurfaceInputReceiver, SurfaceReady,
};
#[cfg(unix)]
use nagi_localization::Locale;
#[cfg(unix)]
use std::io;
#[cfg(unix)]
use std::os::unix::net::UnixStream;

const PRODUCT_CALENDAR_IDENTIFIER: &[u8] = b"org.nagi.calendar";

/// C1 rejects an operation because the exact Session-bound Calendar provider
/// is no longer live or could not be resolved.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct C1SessionUnavailable;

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
    store: Box<dyn EventStore>,
    c1_provider_connected: bool,
}

#[cfg(unix)]
impl CalendarProductRuntime {
    /// Receive C2's one-time assignment over the exclusive stream inherited
    /// from C3, then split the stream for a frame writer and input reader.
    pub fn from_inherited_stream(
        stream: UnixStream,
    ) -> core::result::Result<Self, SurfaceClientError> {
        let (client, ready) =
            SurfaceClient::from_inherited_stream(stream, PRODUCT_CALENDAR_IDENTIFIER)?;
        let (frame_writer, input_receiver, cancel) = client.into_split()?;
        Ok(Self {
            ready,
            ports: CalendarProductSurfacePorts {
                frame_writer,
                input_receiver,
                cancel,
            },
            store: Box::new(UnavailableProductCalendarStore),
            c1_provider_connected: false,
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
        let frame = crate::initial_screen::unavailable(self.ready, locale);
        self.ports
            .frame_writer
            .present_frame(frame.width, frame.height, &frame.rgba8)
            .map_err(surface_bootstrap_error)
    }

    /// Keep the initial screen alive until the focused user presses Escape or
    /// the Desktop closes the assigned surface channel.
    pub fn wait_until_closed(&mut self) -> io::Result<()> {
        loop {
            match self
                .ports
                .input_receiver
                .receive_input_event()
                .map_err(surface_bootstrap_error)?
            {
                Some(event)
                    if matches!(
                        event.kind,
                        nagi_desktop_surface_contract::SurfaceInputKind::Key {
                            code: 1,
                            pressed: true
                        }
                    ) =>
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
        self.store = Box::new(SessionBoundCalendarStore::new(provider));
        self.c1_provider_connected = true;
        Ok(())
    }

    /// Install the dedicated C3-to-PID1 Calendar owner channel. The caller
    /// must receive this stream from the same child launch that supplied fd 3;
    /// the channel itself carries no caller-selected storage identity.
    #[cfg(unix)]
    pub fn install_owner_channel<C>(
        &mut self,
        provider: crate::owner_channel::CalendarOwnerClient,
        clock: C,
    ) -> Result<()>
    where
        C: RealtimeSource + 'static,
    {
        if self.c1_provider_connected {
            return Err(Error::ProductStoreUnavailable);
        }
        let session = CalendarSession::open_with_provider(provider, clock)
            .map_err(|_| Error::ProductStoreUnavailable)?;
        self.store = Box::new(session);
        self.c1_provider_connected = true;
        Ok(())
    }

    pub fn event_store(&mut self) -> &mut dyn EventStore {
        self.store.as_mut()
    }

    pub fn into_parts(
        self,
    ) -> (
        SurfaceReady,
        CalendarProductSurfacePorts,
        Box<dyn EventStore>,
    ) {
        (self.ready, self.ports, self.store)
    }
}

/// Transfer C3's exclusive inherited descriptor 3 to the Calendar runtime.
///
/// # Safety
/// The caller must be the product process's initial entry path, must call this
/// exactly once before creating any other owner for descriptor 3, and must
/// satisfy C3's contract that descriptor 3 is the connected Desktop surface
/// stream assigned to `org.nagi.calendar`.
#[cfg(target_os = "linux")]
pub unsafe fn run_from_inherited_fd3<R>(
    start_ui: impl FnOnce(CalendarProductRuntime) -> io::Result<R>,
) -> io::Result<R> {
    // SAFETY: this function's caller must uphold the exclusive C3 fd-3
    // ownership contract documented above.
    let stream = unsafe { take_inherited_surface_fd3() }?;
    let runtime =
        CalendarProductRuntime::from_inherited_stream(stream).map_err(surface_bootstrap_error)?;
    start_ui(runtime)
}

#[cfg(target_os = "linux")]
unsafe fn take_inherited_surface_fd3() -> io::Result<UnixStream> {
    use std::{
        mem::{size_of, zeroed},
        os::fd::{AsRawFd, FromRawFd, OwnedFd},
        ptr,
    };

    const INHERITED_SURFACE_FD: libc::c_int = 3;

    // SAFETY: F_GETFD only reads descriptor metadata. Ownership itself is the
    // C3 guarantee required by the public unsafe entrypoint.
    let descriptor_flags = unsafe { libc::fcntl(INHERITED_SURFACE_FD, libc::F_GETFD) };
    if descriptor_flags < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the caller promises exclusive ownership of C3's inherited fd 3.
    let owned = unsafe { OwnedFd::from_raw_fd(INHERITED_SURFACE_FD) };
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
            "inherited fd 3 is not a stream socket",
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
            "inherited fd 3 is not an AF_UNIX socket",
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
            "inherited fd 3 is not connected to an AF_UNIX peer",
        ));
    }

    // SAFETY: fcntl uses the descriptor and integer flags, with no pointer.
    if unsafe { libc::fcntl(raw_fd, libc::F_SETFD, descriptor_flags | libc::FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(UnixStream::from(owned))
}

#[cfg(unix)]
fn surface_bootstrap_error(error: SurfaceClientError) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("Calendar surface: {error:?}"),
    )
}
