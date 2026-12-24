//! Runs Home on the NIPC v1 Desktop surface.
//!
//! The session draws Home and Search, reads keys and ends with the typed action
//! the user chose. It starts nothing and holds no authority: whoever runs it
//! gives it the app list and decides what the action may do.

use std::collections::BTreeMap;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use nagi_desktop_surface_contract::{
    SurfaceClient, SurfaceClientError, SurfaceInputEvent, SurfaceInputKind,
};
use nagi_home_owner_channel::{HomeApp as OwnerApp, HomeEnd, HomeOperation, HomeResult};
use nagi_model::AppId;

use crate::home::HomeData;
use crate::registry::{
    AppAvailability, AppDescriptor, AppSearchProvider, IconMetadata, RegistrySnapshot,
};
use crate::surface::{draw, draw_home, SearchImage};
use crate::{
    AppRegistry, CapabilityContext, CapabilityId, HomeController, HomeDataSource, HomeError,
    HomeKeyAction, HomeScreen, Locale, RegistryError, SearchContext, SearchCoordinator, SearchKey,
    SearchKeyAction, SearchScreen, TypedAction,
};

mod keys;
use keys::{Keys, Press};

pub const APP_IDENTIFIER: &[u8] = b"org.nagi.home";

const PROVIDER_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_RESULTS: usize = 40;
const MAX_QUERY_BYTES: usize = 256;
/// Inputs that wait for the loop. When it is full the stream holds back the
/// next ones, so none is dropped.
const INPUT_QUEUE_CAPACITY: usize = 32;
/// The most waiting inputs, presses and releases, taken into one frame.
const MAX_WAITING_INPUTS_PER_FRAME: usize = 64;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SessionEnd {
    /// The user closed Home.
    Closed,
    /// The Desktop closed the surface.
    SurfaceClosed,
    /// The user chose this. The caller applies its own checks before acting.
    Action(TypedAction),
    /// PID 1 accepted the selected app and will start it after Home exits.
    Opened,
}

/// The app list while nothing hands one to the Home process. Home then says
/// that the list could not be read, not that no app is installed.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoAppList;

impl AppRegistry for NoAppList {
    fn list(&self) -> Result<Vec<AppDescriptor>, RegistryError> {
        Err(RegistryError::BackendUnavailable)
    }
}

trait AppOpener: Send + Sync {
    fn open(&self, app_id: AppId) -> Result<OpenOutcome, ()>;
}

enum OpenOutcome {
    Accepted,
    Refused,
}

#[derive(Clone)]
struct RegisteredApps {
    descriptors: Vec<AppDescriptor>,
    identifiers: BTreeMap<u64, String>,
}

struct OwnerConnection {
    end: HomeEnd,
    stream: UnixStream,
    apps: Option<RegisteredApps>,
}

/// The version 1 owner channel. Reads replace the app list and an accepted
/// open ends the channel; no path, user or Session is inferred by Home.
struct OwnerChannel {
    connection: Mutex<Option<OwnerConnection>>,
}

impl OwnerChannel {
    fn new(stream: UnixStream) -> Self {
        Self {
            connection: Mutex::new(Some(OwnerConnection {
                end: HomeEnd::new(),
                stream,
                apps: None,
            })),
        }
    }

    fn list(&self) -> Result<Vec<AppDescriptor>, RegistryError> {
        let mut state = self
            .connection
            .lock()
            .map_err(|_| RegistryError::BackendUnavailable)?;
        if let Some(apps) = state
            .as_ref()
            .and_then(|connection| connection.apps.as_ref())
        {
            return Ok(apps.descriptors.clone());
        }
        let response = {
            let connection = state.as_mut().ok_or(RegistryError::BackendUnavailable)?;
            connection
                .end
                .call(&mut connection.stream, &HomeOperation::ListApps)
        };
        let apps = match response {
            Ok(HomeResult::Apps { apps }) => apps,
            Ok(HomeResult::AppsUnavailable) => return Err(RegistryError::BackendUnavailable),
            Ok(_) => {
                *state = None;
                return Err(RegistryError::InvalidDescriptor(
                    "the owner answered a list request with another result",
                ));
            }
            Err(_) => {
                *state = None;
                return Err(RegistryError::BackendUnavailable);
            }
        };
        let registered = match registered_apps(&apps) {
            Ok(registered) => registered,
            Err(error) => {
                *state = None;
                return Err(error);
            }
        };
        let descriptors = registered.descriptors.clone();
        let Some(connection) = state.as_mut() else {
            return Err(RegistryError::BackendUnavailable);
        };
        connection.apps = Some(registered);
        Ok(descriptors)
    }
}

impl AppRegistry for OwnerChannel {
    fn list(&self) -> Result<Vec<AppDescriptor>, RegistryError> {
        Self::list(self)
    }
}

impl AppOpener for OwnerChannel {
    fn open(&self, app_id: AppId) -> Result<OpenOutcome, ()> {
        let mut state = self.connection.lock().map_err(|_| ())?;
        let identifier = state
            .as_ref()
            .and_then(|connection| connection.apps.as_ref())
            .and_then(|apps| apps.identifiers.get(&app_id.0))
            .cloned()
            .ok_or(())?;
        let response = {
            let connection = state.as_mut().ok_or(())?;
            connection.end.call(
                &mut connection.stream,
                &HomeOperation::OpenApp { id: identifier },
            )
        };
        match response {
            Ok(HomeResult::OpenAccepted) => {
                *state = None;
                Ok(OpenOutcome::Accepted)
            }
            Ok(HomeResult::OpenRefused) => Ok(OpenOutcome::Refused),
            Ok(_) | Err(_) => {
                *state = None;
                Err(())
            }
        }
    }
}

fn registered_apps(apps: &[OwnerApp]) -> Result<RegisteredApps, RegistryError> {
    let descriptors = apps
        .iter()
        .enumerate()
        .map(|(order, app)| owner_descriptor(app, order))
        .collect();
    let descriptors = RegistrySnapshot::new(descriptors)?.list()?;
    let identifiers = apps
        .iter()
        .map(|app| (AppId::from_identifier(app.id.as_bytes()).0, app.id.clone()))
        .collect();
    Ok(RegisteredApps {
        descriptors,
        identifiers,
    })
}

fn owner_descriptor(app: &OwnerApp, order: usize) -> AppDescriptor {
    let app_id = AppId::from_identifier(app.id.as_bytes());
    let (name_key, description_key, fallback) = match app.id.as_str() {
        "org.nagi.files" => ("app.files", "app.files.description", None),
        "org.nagi.notes" => ("app.notes", "app.notes.description", None),
        "org.nagi.settings" => ("app.settings", "home.app_item", None),
        "org.nagi.calendar" => ("app.calendar", "home.app_item", None),
        "com.nagi.terminal" | "org.nagi.terminal" => {
            ("app.terminal", "app.terminal.description", None)
        }
        _ => ("", "home.app_item", Some(app.name.as_str())),
    };
    let hash = app_id.0;
    AppDescriptor {
        app_id,
        localization_name_key: name_key.to_owned(),
        localization_description_key: description_key.to_owned(),
        manifest_name_fallback: fallback.map(str::to_owned),
        manifest_description_fallback: None,
        icon: IconMetadata {
            asset_key: format!("owner/{}", app.id),
            fallback_glyph: app.name.chars().next().unwrap_or('?'),
            accent_rgb: [
                48 + ((hash >> 16) as u8 % 144),
                48 + ((hash >> 8) as u8 % 144),
                48 + (hash as u8 % 144),
            ],
        },
        launcher_order: u16::try_from(order).unwrap_or(u16::MAX),
        availability: AppAvailability::NagiRuntime,
        // The owner has already decided and filters the list. PID 1 enforces
        // Home's manifest grants when it supplies the channel.
        launch_capability: None,
        preview_route: None,
        launch_action: TypedAction::LaunchApp { app_id },
    }
}

/// The product has no way to read workspaces yet, and Home does not show them.
struct NoWorkspaces;

impl HomeDataSource for NoWorkspaces {
    fn snapshot(&self, _: &CapabilityContext) -> Result<HomeData, HomeError> {
        Err(HomeError::DataSourceUnavailable)
    }
}

/// Runs Home on `stream`, the Desktop surface stream, until the user closes it,
/// chooses something or the surface stops.
pub fn run_surface(
    stream: UnixStream,
    locale: Locale,
    registry: Arc<dyn AppRegistry>,
    capabilities: CapabilityContext,
) -> Result<SessionEnd, SurfaceClientError> {
    run_surface_with(stream, locale, registry, None, capabilities)
}

/// Runs Home with the inherited owner channel. The app list comes from the
/// owner, and a selected app is sent back instead of ending with an unhandled
/// typed action.
pub fn run_owner_surface(
    stream: UnixStream,
    owner_stream: UnixStream,
    locale: Locale,
    capabilities: CapabilityContext,
) -> Result<SessionEnd, SurfaceClientError> {
    let channel = Arc::new(OwnerChannel::new(owner_stream));
    let registry: Arc<dyn AppRegistry> = channel.clone();
    let opener: Arc<dyn AppOpener> = channel;
    run_surface_with(stream, locale, registry, Some(opener), capabilities)
}

fn run_surface_with(
    stream: UnixStream,
    locale: Locale,
    registry: Arc<dyn AppRegistry>,
    opener: Option<Arc<dyn AppOpener>>,
    capabilities: CapabilityContext,
) -> Result<SessionEnd, SurfaceClientError> {
    let (client, ready) = SurfaceClient::from_inherited_stream(stream, APP_IDENTIFIER)?;
    let (mut frames, mut input, cancel) = client.into_split()?;
    let (sender, received) = mpsc::sync_channel(INPUT_QUEUE_CAPACITY);
    let reader = std::thread::Builder::new()
        .name("nagi-home-input".to_owned())
        .spawn(move || loop {
            let message = input.receive_input_event();
            let last = !matches!(message, Ok(Some(_)));
            if sender.send(message).is_err() || last {
                return;
            }
        })
        .map_err(SurfaceClientError::StreamClone)?;

    let size = (ready.max_width, ready.max_height);
    let mut session = Session::new(size, locale, registry, opener, capabilities);
    let end = drive(&mut session, &received, |image| {
        frames
            .present_frame(image.width, image.height, &image.rgba8)
            .map(drop)
    });
    // The reader may wait for room in the queue or for the stream.
    drop(received);
    let _ = cancel.cancel();
    let _ = reader.join();
    end
}

type Received = Result<Option<SurfaceInputEvent>, SurfaceClientError>;

fn drive(
    session: &mut Session,
    received: &Receiver<Received>,
    mut present: impl FnMut(&SearchImage) -> Result<(), SurfaceClientError>,
) -> Result<SessionEnd, SurfaceClientError> {
    let mut held_back: Option<Received> = None;
    loop {
        if let Some(image) = session.settle() {
            present(&image)?;
        }
        let message = match held_back.take() {
            Some(message) => message,
            None => received.recv().unwrap_or(Ok(None)),
        };
        let Some(mut event) = message? else {
            return Ok(SessionEnd::SurfaceClosed);
        };
        // Typed text that already waits goes into one picture. Any other key
        // acts on what the user sees, so it gets its own.
        for taken in 1.. {
            let only_text = session.only_edits_text(&event);
            if let Some(end) = session.apply(event) {
                return Ok(end);
            }
            if !only_text || taken == MAX_WAITING_INPUTS_PER_FRAME {
                break;
            }
            match received.try_recv() {
                Ok(Ok(Some(next))) if session.only_edits_text(&next) => event = next,
                Ok(other) => {
                    held_back = Some(other);
                    break;
                }
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            }
        }
    }
}

struct Session {
    size: (u16, u16),
    locale: Locale,
    controller: HomeController,
    capabilities: CapabilityContext,
    opener: Option<Arc<dyn AppOpener>>,
    keys: Keys,
    home: HomeScreen,
    /// Search while it covers Home.
    search: Option<SearchScreen>,
    reload_due: bool,
    search_due: bool,
    draw_due: bool,
    /// The last picture had no room for the selected row.
    selection_unseen: bool,
}

impl Session {
    fn new(
        size: (u16, u16),
        locale: Locale,
        registry: Arc<dyn AppRegistry>,
        opener: Option<Arc<dyn AppOpener>>,
        capabilities: CapabilityContext,
    ) -> Self {
        let app_search = AppSearchProvider::new(Arc::clone(&registry), false);
        let controller = HomeController::new(
            registry,
            Arc::new(NoWorkspaces),
            Arc::new(SearchCoordinator::new(PROVIDER_TIMEOUT, MAX_RESULTS)),
            vec![Arc::new(app_search)],
            false,
        );
        Self {
            size,
            locale,
            controller,
            capabilities,
            opener,
            keys: Keys::default(),
            home: HomeScreen::new(locale),
            search: None,
            reload_due: true,
            search_due: false,
            draw_due: true,
            selection_unseen: false,
        }
    }

    /// Does what the last keys asked for and returns the new picture, if any.
    fn settle(&mut self) -> Option<SearchImage> {
        if std::mem::take(&mut self.reload_due) {
            let snapshot = self
                .controller
                .snapshot(self.locale, self.capabilities.clone());
            // PID 1 already enforced apps.discover when it returned this list.
            // Add the local filter that lets Home search what it was allowed
            // to show. PID 1 remains responsible for accepting an open.
            if snapshot.is_ok() && self.opener.is_some() {
                self.capabilities.grant_visible(
                    CapabilityId::new("apps.discover").expect("static capability is valid"),
                );
            }
            self.home.receive(snapshot);
        }
        if std::mem::take(&mut self.search_due) {
            self.run_search();
        }
        if !std::mem::take(&mut self.draw_due) {
            return None;
        }
        let (width, height) = self.size;
        let (image, selected) = match &self.search {
            Some(search) => {
                let frame = search.frame();
                let selected = frame.rows.iter().any(|row| row.selected);
                (draw(&frame, width, height), selected)
            }
            None => {
                let frame = self.home.frame();
                let selected = frame.rows.iter().any(|row| row.selected);
                (draw_home(&frame, width, height), selected)
            }
        };
        self.selection_unseen = selected && !image.shows_selection;
        Some(image)
    }

    fn run_search(&mut self) {
        let Some(search) = &mut self.search else {
            return;
        };
        let context = SearchContext {
            current_workspace: None,
            current_app: Some(AppId::from_identifier(APP_IDENTIFIER)),
            now_unix_seconds: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |now| now.as_secs()),
        };
        let request_id = self.controller.allocate_search_request_id();
        if let Some(query) = search.begin(request_id, context, self.capabilities.clone()) {
            // Only the app list is searched, so the answer is drawn at once
            // instead of a loading picture for every typed character.
            search.receive(request_id, self.controller.search(query));
        }
    }

    /// Whether the event only changes the text of Search, or nothing.
    fn only_edits_text(&self, event: &SurfaceInputEvent) -> bool {
        self.search.is_some()
            && match event.kind {
                SurfaceInputKind::Key { code, pressed } => !pressed || Keys::is_text(code),
                _ => true,
            }
    }

    fn apply(&mut self, event: SurfaceInputEvent) -> Option<SessionEnd> {
        let press = self.keys.press(&event)?;
        if press.is_enter() && self.selection_unseen {
            return None;
        }
        if self.search.is_some() {
            self.apply_to_search(press)
        } else {
            self.apply_to_home(press)
        }
    }

    fn apply_to_home(&mut self, press: Press) -> Option<SessionEnd> {
        let Press::Navigation(key) = press else {
            return None;
        };
        match self.home.handle_key(key) {
            HomeKeyAction::Ignored => return None,
            HomeKeyAction::Redraw => {}
            HomeKeyAction::Reload => self.reload_due = true,
            HomeKeyAction::OpenSearch(_) => {
                let mut search = SearchScreen::new(self.locale);
                search.set_surface(self.size.0, self.size.1);
                self.search = Some(search);
            }
            HomeKeyAction::Launch(action) => return self.open(action),
            HomeKeyAction::Close => return Some(SessionEnd::Closed),
        }
        self.draw_due = true;
        None
    }

    fn apply_to_search(&mut self, press: Press) -> Option<SessionEnd> {
        let search = self.search.as_mut()?;
        let key = match press {
            Press::Text(character) => {
                if search.query().len() + character.len_utf8() > MAX_QUERY_BYTES {
                    return None;
                }
                SearchKey::Text(character)
            }
            Press::Backspace => SearchKey::Backspace,
            Press::Delete => SearchKey::Delete,
            Press::Navigation(key) => SearchKey::Navigation(key),
        };
        match search.handle_key(key) {
            SearchKeyAction::Ignored => return None,
            SearchKeyAction::Redraw => {}
            SearchKeyAction::Search => self.search_due = true,
            SearchKeyAction::Open(action) => return self.open(action),
            SearchKeyAction::Close => {
                self.search = None;
                self.search_due = false;
            }
        }
        self.draw_due = true;
        None
    }

    fn open(&mut self, action: TypedAction) -> Option<SessionEnd> {
        let TypedAction::LaunchApp { app_id } = action else {
            return Some(SessionEnd::Action(action));
        };
        let Some(opener) = self.opener.as_ref() else {
            return Some(SessionEnd::Action(action));
        };
        match opener.open(app_id) {
            Ok(OpenOutcome::Accepted) => Some(SessionEnd::Opened),
            Ok(OpenOutcome::Refused) => {
                self.search = None;
                self.search_due = false;
                self.home.receive_open_refused(app_id);
                self.draw_due = true;
                None
            }
            Err(()) => {
                self.search = None;
                self.search_due = false;
                self.home
                    .receive(Err(HomeError::Registry(RegistryError::BackendUnavailable)));
                self.draw_due = true;
                None
            }
        }
    }
}
