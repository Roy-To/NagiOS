//! Runs Home on the NIPC v1 Desktop surface.
//!
//! The session draws Home and Search, reads keys and ends with the typed action
//! the user chose. It starts nothing and holds no authority: whoever runs it
//! gives it the app list and decides what the action may do.

use std::collections::{BTreeMap, VecDeque};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use nagi_desktop_surface_contract::{
    SurfaceClient, SurfaceClientError, SurfaceInputEvent, SurfaceInputKind, VerticalWheel,
};
use nagi_history::activity::EventId;
use nagi_home_owner_channel::{
    FoundItem, HomeApp as OwnerApp, LocalAiOperation, LocalAiResult, SearchTarget,
};
use nagi_model::{AppId, ObjectId};
use nagi_ui::interaction::KeyCode;

use crate::home::HomeData;
use crate::registry::{
    AppAvailability, AppDescriptor, AppSearchProvider, IconMetadata, RegistrySnapshot,
};
use crate::search::{
    normalize_search_text, MatchReason, ProviderDescriptor, ProviderError, ProviderId,
    ProviderIssue, ProviderIssueKind, SearchAction, SearchCandidate, SearchCategory,
    SearchIdentity, SearchProvider, SearchQuery, SearchRequestId, SearchResult, SearchText,
};
use crate::surface::{
    draw_home_with_targets, draw_with_targets, CategoryTarget, FooterTarget, RowTarget,
    SearchFieldTarget, SearchImage,
};
use crate::{
    ActionAvailability, AppRegistry, CapabilityContext, CapabilityId, HomeController,
    HomeDataSource, HomeError, HomeKeyAction, HomeScreen, Locale, LocalizationCatalog,
    RegistryError, SearchContext, SearchCoordinator, SearchKey, SearchKeyAction, SearchPhase,
    SearchScreen, TypedAction,
};

mod keys;
mod local_ai;
mod owner;
use keys::{Keys, Press};
use owner::{Answer, OwnerLink, Waiting};

pub const APP_IDENTIFIER: &[u8] = b"org.nagi.home";

const PROVIDER_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_RESULTS: usize = 40;
const MAX_QUERY_BYTES: usize = 256;
/// Inputs that wait for the loop. When it is full the stream holds back the
/// next ones, so none is dropped.
const INPUT_QUEUE_CAPACITY: usize = 32;
/// The most waiting inputs, presses and releases, retained before or taken into one frame.
const MAX_TEXT_INPUTS_PER_FRAME: usize = 64;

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
    /// Home ended without reading the answer to an open. PID 1 may have
    /// accepted it, so the process must not exit with code 0: the user closed
    /// Home and does not expect an app to start.
    OpenUnanswered,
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

#[derive(Clone)]
struct RegisteredApps {
    descriptors: Vec<AppDescriptor>,
    identifiers: BTreeMap<u64, String>,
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
    let queue = mpsc::sync_channel(INPUT_QUEUE_CAPACITY);
    run_surface_with(stream, locale, registry, None, capabilities, queue, false)
}

/// Runs Home with the inherited owner channel. The app list comes from the
/// owner, and a selected app is sent back instead of ending with an unhandled
/// typed action.
///
/// `started` is when the process started. Home gives up on the first list a
/// fixed time after it, however long the surface took to connect.
pub fn run_owner_surface(
    started: Instant,
    stream: UnixStream,
    owner_stream: UnixStream,
    locale: Locale,
    capabilities: CapabilityContext,
) -> Result<SessionEnd, SurfaceClientError> {
    run_owned(started, stream, owner_stream, locale, capabilities, false)
}

/// Runs the opt-in development question screen on the inherited Home owner channel.
pub fn run_development_ai_surface(
    started: Instant,
    stream: UnixStream,
    owner_stream: UnixStream,
    locale: Locale,
    capabilities: CapabilityContext,
) -> Result<SessionEnd, SurfaceClientError> {
    run_owned(started, stream, owner_stream, locale, capabilities, true)
}

fn run_owned(
    started: Instant,
    stream: UnixStream,
    owner_stream: UnixStream,
    locale: Locale,
    capabilities: CapabilityContext,
    development_ai: bool,
) -> Result<SessionEnd, SurfaceClientError> {
    let (sender, received) = mpsc::sync_channel(INPUT_QUEUE_CAPACITY);
    let owner = OwnerLink::start(owner_stream, started, sender.clone())
        .map_err(SurfaceClientError::StreamClone)?;
    let registry = owner.registry();
    run_surface_with(
        stream,
        locale,
        registry,
        Some(owner),
        capabilities,
        (sender, received),
        development_ai,
    )
}

fn run_surface_with(
    stream: UnixStream,
    locale: Locale,
    registry: Arc<dyn AppRegistry>,
    owner: Option<OwnerLink>,
    capabilities: CapabilityContext,
    (sender, received): (mpsc::SyncSender<Incoming>, Receiver<Incoming>),
    development_ai: bool,
) -> Result<SessionEnd, SurfaceClientError> {
    let (mut client, ready) = SurfaceClient::from_inherited_stream(stream, APP_IDENTIFIER)?;
    client.negotiate_launched_pointer_wheel()?;
    let (mut frames, mut input, cancel) = client.into_split()?;
    // Desktop filters input until it displays the first frame. Home also
    // discards non-close input while it is still preparing that frame.
    let first_frame_started = Arc::new(AtomicBool::new(false));
    let reader_first_frame_started = Arc::clone(&first_frame_started);
    let reader = std::thread::Builder::new()
        .name("nagi-home-input".to_owned())
        .spawn(move || loop {
            let message = input.receive_input_event();
            let last = !matches!(message, Ok(Some(_)));
            let before_first_frame = !reader_first_frame_started.load(Ordering::Acquire);
            if let Some(incoming) = Incoming::from_surface(message, before_first_frame) {
                if sender.send(incoming).is_err() || last {
                    return;
                }
            }
        })
        .map_err(SurfaceClientError::StreamClone)?;

    let size = (ready.max_width, ready.max_height);
    let mut session = Session::new(size, locale, registry, owner, capabilities);
    session.development_ai = development_ai;
    let mut inbox = Inbox {
        received,
        held: VecDeque::new(),
    };
    let end = drive(&mut session, &mut inbox, |image| {
        // Desktop may display the frame and send a key before the write
        // returns here. Open the reader before making the frame visible.
        first_frame_started.store(true, Ordering::Release);
        frames.present_frame(image.width, image.height, &image.rgba8)?;
        Ok(())
    });
    // Both threads may wait for room in the queue or for their stream.
    drop(inbox);
    let _ = cancel.cancel();
    let _ = reader.join();
    let open_unanswered = session.owner.is_some_and(OwnerLink::finish);
    match end {
        Ok(SessionEnd::Closed | SessionEnd::SurfaceClosed) if open_unanswered => {
            Ok(SessionEnd::OpenUnanswered)
        }
        end => end,
    }
}

type Received = Result<Option<SurfaceInputEvent>, SurfaceClientError>;

/// What the loop waits for.
enum Incoming {
    Input(Received),
    Owner(Waiting, Answer),
    ResourceSearchExpired(SearchRequestId, Vec<SearchTarget>),
}

impl Incoming {
    fn from_surface(received: Received, before_first_frame: bool) -> Option<Self> {
        match received {
            Ok(Some(event)) if before_first_frame && !Keys::closes(&event) => None,
            other => Some(Self::Input(other)),
        }
    }
}

/// Everything that arrived, in order.
struct Inbox {
    received: Receiver<Incoming>,
    /// Taken from the queue already, but to be handled later.
    held: VecDeque<Incoming>,
}

impl Inbox {
    fn next(&mut self) -> Incoming {
        self.held.pop_front().unwrap_or_else(|| self.wait())
    }

    fn next_until(&mut self, deadline: Instant) -> Option<Incoming> {
        use mpsc::RecvTimeoutError;
        if let Some(incoming) = self.held.pop_front() {
            return Some(incoming);
        }
        match self
            .received
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            Ok(incoming) => Some(incoming),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => Some(Incoming::Input(Ok(None))),
        }
    }

    fn try_next(&mut self) -> Option<Incoming> {
        self.held
            .pop_front()
            .or_else(|| self.received.try_recv().ok())
    }

    fn wait(&self) -> Incoming {
        self.received.recv().unwrap_or(Incoming::Input(Ok(None)))
    }
}

fn drive(
    session: &mut Session,
    inbox: &mut Inbox,
    mut present: impl FnMut(&SearchImage) -> Result<(), SurfaceClientError>,
) -> Result<SessionEnd, SurfaceClientError> {
    loop {
        if let Some(image) = session.settle() {
            present(&image)?;
        }
        let incoming = match session.next_local_ai_poll() {
            Some(deadline) => {
                let Some(incoming) = inbox.next_until(deadline) else {
                    continue;
                };
                incoming
            }
            None => inbox.next(),
        };
        let mut event = match incoming {
            Incoming::Owner(waiting, answer) => match session.receive_answer(waiting, answer) {
                Some(end) => return Ok(end),
                None => continue,
            },
            Incoming::ResourceSearchExpired(request, targets) => {
                session.receive_resources(request, Vec::new(), targets);
                continue;
            }
            Incoming::Input(event) => match event? {
                Some(event) => event,
                None => return Ok(SessionEnd::SurfaceClosed),
            },
        };
        // Before the first picture, only an explicit close can take effect.
        if !session.drawn {
            if Keys::closes(&event) {
                return Ok(SessionEnd::Closed);
            }
            continue;
        }
        // Typed text that already waits goes into one picture. Any other key
        // acts on what the user sees, so it gets its own.
        for taken in 1.. {
            let only_text = session.only_edits_text(&event);
            if let Some(end) = session.apply(event) {
                return Ok(end);
            }
            if !only_text || taken == MAX_TEXT_INPUTS_PER_FRAME {
                break;
            }
            match inbox.try_next() {
                Some(Incoming::Input(Ok(Some(next)))) if session.only_edits_text(&next) => {
                    event = next;
                }
                Some(other) => {
                    inbox.held.push_front(other);
                    break;
                }
                None => break,
            }
        }
    }
}

fn is_activity_query(query: &str, locale: Locale) -> bool {
    let query = normalize_search_text(query);
    query == "activity"
        || query
            == normalize_search_text(
                &LocalizationCatalog.resolve("search.category.activity", locale),
            )
}

struct LatestActivity {
    locale: Locale,
    event: Mutex<Option<EventId>>,
}

impl SearchProvider for LatestActivity {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            id: ProviderId::new("home.activity").expect("static provider ID"),
            priority: 0,
            required_capability: None,
        }
    }

    fn search(&self, query: &SearchQuery) -> Result<Vec<SearchCandidate>, ProviderError> {
        if !is_activity_query(&query.raw_query, self.locale) {
            return Ok(Vec::new());
        }
        let event = *self.event.lock().map_err(|_| ProviderError::Unavailable)?;
        Ok(event
            .into_iter()
            .map(|event_id| SearchCandidate {
                identity: SearchIdentity::Activity(event_id),
                category: SearchCategory::Activity,
                text: SearchText {
                    title: LocalizationCatalog.resolve("app.notes", self.locale),
                    subtitle: Some(
                        LocalizationCatalog.resolve("search.category.activity", self.locale),
                    ),
                    content: None,
                    tags: vec!["Activity".to_owned()],
                },
                modified_at_unix_seconds: None,
                workspace_ids: Vec::new(),
                visibility_capability: None,
                action: Some(SearchAction {
                    action: TypedAction::OpenActivityEvent { event_id },
                    required_capability: None,
                    availability: ActionAvailability::Ready,
                }),
                preview: None,
                is_fixture: false,
            })
            .collect())
    }
}

struct Session {
    size: (u16, u16),
    locale: Locale,
    controller: HomeController,
    capabilities: CapabilityContext,
    activity: Arc<LatestActivity>,
    activity_due: bool,
    activity_answer_pending: bool,
    owner: Option<OwnerLink>,
    keys: Keys,
    home: HomeScreen,
    home_targets: Vec<RowTarget<AppId>>,
    footer_target: Option<FooterTarget>,
    wheel: VerticalWheel,
    /// Search while it covers Home.
    search: Option<SearchScreen>,
    question: Option<local_ai::Question>,
    development_ai: bool,
    resource_request: Option<SearchRequestId>,
    resource_query: Option<String>,
    resource_items: Vec<FoundItem>,
    search_targets: Vec<RowTarget<u64>>,
    category_targets: Vec<CategoryTarget>,
    search_field_target: Option<SearchFieldTarget>,
    reload_due: bool,
    search_due: bool,
    draw_due: bool,
    /// The first picture was drawn.
    drawn: bool,
    /// The last picture had no room for the selected row.
    selection_unseen: bool,
}

impl Session {
    fn new(
        size: (u16, u16),
        locale: Locale,
        registry: Arc<dyn AppRegistry>,
        owner: Option<OwnerLink>,
        capabilities: CapabilityContext,
    ) -> Self {
        let app_search = AppSearchProvider::new(Arc::clone(&registry), false);
        let activity = Arc::new(LatestActivity {
            locale,
            event: Mutex::new(None),
        });
        let controller = HomeController::new(
            registry,
            Arc::new(NoWorkspaces),
            Arc::new(SearchCoordinator::new(PROVIDER_TIMEOUT, MAX_RESULTS)),
            vec![Arc::new(app_search), activity.clone()],
            false,
        );
        Self {
            size,
            locale,
            controller,
            capabilities,
            activity,
            activity_due: false,
            activity_answer_pending: false,
            owner,
            keys: Keys::default(),
            home: HomeScreen::new(locale),
            home_targets: Vec::new(),
            footer_target: None,
            wheel: VerticalWheel::default(),
            search: None,
            question: None,
            development_ai: false,
            resource_request: None,
            resource_query: None,
            resource_items: Vec::new(),
            search_targets: Vec::new(),
            category_targets: Vec::new(),
            search_field_target: None,
            reload_due: true,
            search_due: false,
            draw_due: true,
            drawn: false,
            selection_unseen: false,
        }
    }

    /// Does what the last keys asked for and returns the new picture, if any.
    fn settle(&mut self) -> Option<SearchImage> {
        // The owner channel handles one request at a time. Keep a retry
        // queued while an earlier operation still has an answer outstanding.
        if !self.owner.as_ref().is_some_and(OwnerLink::is_waiting)
            && std::mem::take(&mut self.reload_due)
            && !self.owner.as_mut().is_some_and(OwnerLink::ask_for_apps)
        {
            self.read_apps();
        }
        // The first picture shows the list, or that it could not be read.
        if !self.drawn && self.owner.as_ref().is_some_and(OwnerLink::is_waiting) {
            return None;
        }
        // Ask only when the user searches for Activity. Ordinary app searches
        // never wait for or disclose a request for Activity in the background.
        if self.activity_due && self.is_searching_activity() {
            if let Some(owner) = self.owner.as_mut().filter(|owner| !owner.is_waiting()) {
                self.activity_due = false;
                self.activity_answer_pending = owner.ask_for_activity();
            }
        }
        if std::mem::take(&mut self.search_due) {
            self.run_search();
        }
        if self.owner.as_ref().is_some_and(|owner| !owner.is_waiting()) {
            if let Some(operation) = self
                .question
                .as_ref()
                .and_then(local_ai::Question::follow_up)
            {
                self.send_local_ai(operation);
            }
        }
        if let Some(owner) = self.owner.as_mut().filter(|owner| !owner.is_waiting()) {
            if let (Some(request), Some(text)) = (self.resource_request, self.resource_query.take())
            {
                if !owner.ask_for_resources(request, text) {
                    let unavailable = owner.resource_targets();
                    self.receive_resources(request, Vec::new(), unavailable);
                }
            }
        }
        if !std::mem::take(&mut self.draw_due) {
            return None;
        }
        if let Some(question) = self.question.as_mut() {
            self.drawn = true;
            self.selection_unseen = false;
            return Some(question.draw(self.size, self.locale));
        }
        let (width, height) = self.size;
        let (image, selected) = match &self.search {
            Some(search) => {
                let mut frame = search.frame();
                if self.resource_request.is_some() && frame.status_key == "search.no_results" {
                    frame.phase = SearchPhase::Loading;
                    frame.status_key = "search.loading";
                    frame.status = LocalizationCatalog.resolve(frame.status_key, self.locale);
                }
                let selected = frame.rows.iter().any(|row| row.selected);
                self.home_targets.clear();
                let close_label = LocalizationCatalog.resolve("search.key_close", self.locale);
                let (image, targets) = draw_with_targets(&frame, width, height, Some(&close_label));
                self.search_targets = targets.rows;
                self.category_targets = targets.categories;
                self.search_field_target = targets.field;
                self.footer_target = targets.footer;
                (image, selected)
            }
            None => {
                let mut frame = self.home.frame();
                if self.development_ai {
                    frame
                        .keys
                        .push(LocalizationCatalog.resolve("ask.key_open", self.locale));
                }
                let selected = frame.rows.iter().any(|row| row.selected);
                let (image, targets, footer) = draw_home_with_targets(&frame, width, height);
                self.search_targets.clear();
                self.category_targets.clear();
                self.search_field_target = None;
                self.home_targets = targets;
                self.footer_target = footer;
                (image, selected)
            }
        };
        self.selection_unseen = selected && !image.shows_selection;
        self.drawn = true;
        Some(image)
    }

    fn next_local_ai_poll(&self) -> Option<Instant> {
        if self.owner.as_ref()?.is_waiting() {
            return None;
        }
        self.question.as_ref()?.next_poll()
    }

    fn local_ai_result(&mut self, result: LocalAiResult) {
        if let Some(question) = self.question.as_mut() {
            question.receive(result);
            self.draw_due = true;
        }
    }

    fn send_local_ai(&mut self, operation: LocalAiOperation) {
        let Some(owner) = self.owner.as_mut() else {
            self.local_ai_result(LocalAiResult::Unavailable);
            return;
        };
        if owner.is_waiting() {
            self.local_ai_result(LocalAiResult::Busy);
        } else if !owner.local_ai(operation) {
            self.local_ai_result(LocalAiResult::Unavailable);
        }
    }

    fn is_searching_activity(&self) -> bool {
        self.search
            .as_ref()
            .is_some_and(|search| is_activity_query(search.query(), self.locale))
    }

    fn reset_activity_search(&mut self) {
        self.activity_due = self.owner.is_some();
        self.activity_answer_pending = false;
        if let Ok(mut event) = self.activity.event.lock() {
            *event = None;
        }
    }

    fn read_apps(&mut self) {
        let snapshot = self
            .controller
            .snapshot(self.locale, self.capabilities.clone());
        // PID 1 already enforced apps.discover when it returned this list.
        // Add the local filter that lets Home search what it was allowed
        // to show. PID 1 remains responsible for accepting an open.
        if snapshot.is_ok() && self.owner.is_some() {
            self.capabilities.grant_visible(
                CapabilityId::new("apps.discover").expect("static capability is valid"),
            );
        }
        self.home.receive(snapshot);
        self.wheel = VerticalWheel::default();
        self.draw_due = true;
    }

    /// Takes what the owner answered, or that it did not in time.
    fn receive_answer(&mut self, waiting: Waiting, answer: Answer) -> Option<SessionEnd> {
        match self.owner.as_mut()?.receive(waiting, answer)? {
            owner::Event::AppsSettled => {
                self.read_apps();
                // Search may have been opened during the wait, without apps.
                self.search_due = self.search.is_some();
            }
            owner::Event::ActivitySettled(event) => {
                if !std::mem::take(&mut self.activity_answer_pending)
                    || !self.is_searching_activity()
                {
                    return None;
                }
                if let Ok(mut current) = self.activity.event.lock() {
                    *current = event.and_then(|event| EventId::new(event).ok());
                }
                self.search_due = self.search.is_some();
                self.draw_due = true;
            }
            owner::Event::LocalAi(result) => self.local_ai_result(result),
            owner::Event::SearchSettled {
                request,
                items,
                unavailable,
            } => {
                self.receive_resources(request, items, unavailable);
            }
            owner::Event::Opened => return Some(SessionEnd::Opened),
            owner::Event::NotOpened(app_id) => self.show_not_opened(app_id),
        }
        None
    }

    fn receive_resources(
        &mut self,
        request: SearchRequestId,
        items: Vec<FoundItem>,
        unavailable: Vec<SearchTarget>,
    ) {
        if self.resource_request != Some(request) {
            return;
        }
        self.resource_request = None;
        if let Some(search) = &mut self.search {
            if items.is_empty() && unavailable.is_empty() && !search.shows_no_results() {
                return;
            }
            search.append_owner_results(
                items.iter().enumerate().map(resource_row),
                unavailable.into_iter().map(|target| ProviderIssue {
                    provider_id: resource_provider(target).1,
                    kind: ProviderIssueKind::Failed(ProviderError::Unavailable),
                }),
            );
            self.resource_items = items;
            self.draw_due = true;
        }
    }

    fn show_not_opened(&mut self, app_id: AppId) {
        self.search = None;
        self.search_due = false;
        self.clear_resource_search();
        self.home.receive_open_refused(app_id);
        self.wheel = VerticalWheel::default();
        self.draw_due = true;
    }

    fn clear_resource_search(&mut self) {
        self.resource_request = None;
        self.resource_query = None;
        self.resource_items.clear();
    }

    fn run_search(&mut self) {
        let may_search_resources = self.owner.is_some() && !self.is_searching_activity();
        self.clear_resource_search();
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
            // Draw the local results while the owner looks up resources.
            if may_search_resources {
                self.resource_request = Some(request_id);
                self.resource_query = Some(search.query().to_owned());
            }
            search.receive(request_id, self.controller.search(query));
            self.wheel = VerticalWheel::default();
        }
    }

    /// Whether the event only changes the text of Search, or nothing.
    fn only_edits_text(&self, event: &SurfaceInputEvent) -> bool {
        (self.search.is_some() || self.question.is_some())
            && match event.kind {
                SurfaceInputKind::Key { code, pressed } => !pressed || Keys::is_text(code),
                SurfaceInputKind::PointerButton {
                    button: 1,
                    pressed: true,
                    ..
                }
                | SurfaceInputKind::PointerWheel { .. } => false,
                _ => true,
            }
    }

    fn pointer_over_rows(&self, x: u16, y: u16) -> bool {
        if self.search.is_some() {
            self.search_targets.iter().any(|row| row.contains(x, y))
        } else {
            self.home_targets.iter().any(|row| row.contains(x, y))
        }
    }

    fn apply(&mut self, event: SurfaceInputEvent) -> Option<SessionEnd> {
        if let Some(question) = self.question.as_mut() {
            match question.edit(self.keys.press(&event)?) {
                local_ai::Edit::Keep => {}
                local_ai::Edit::Close => self.question = None,
                local_ai::Edit::Send(operation) => self.send_local_ai(operation),
            }
            self.draw_due = true;
            return None;
        }
        if let SurfaceInputKind::PointerMotion { x, y } = event.kind {
            if !self.pointer_over_rows(x, y) {
                self.wheel = VerticalWheel::default();
            }
            return None;
        }
        if let SurfaceInputKind::PointerWheel { x, y, vertical, .. } = event.kind {
            if self.pointer_over_rows(x, y) {
                self.draw_due |= match self.search.as_mut() {
                    Some(search) => {
                        search.scroll_wheel(&mut self.wheel, event.focus_generation, vertical)
                    }
                    None => {
                        self.home
                            .scroll_wheel(&mut self.wheel, event.focus_generation, vertical)
                    }
                };
            } else {
                self.wheel = VerticalWheel::default();
            }
            return None;
        }
        if let SurfaceInputKind::PointerButton {
            button: 1,
            pressed: true,
            x,
            y,
        } = event.kind
        {
            self.wheel = VerticalWheel::default();
            if self
                .footer_target
                .is_some_and(|footer| footer.contains(x, y))
            {
                return if self.search.is_some() {
                    self.apply_to_search(Press::Navigation(KeyCode::Escape))
                } else {
                    self.apply_to_home(Press::Navigation(KeyCode::Tab))
                };
            }
            if let Some(search) = self.search.as_mut() {
                if let Some(caret) = self
                    .search_field_target
                    .as_ref()
                    .and_then(|field| field.caret_at(search.query(), x, y))
                {
                    self.draw_due |= search.focus_search_field(caret);
                    return None;
                }
                if let Some(tab) = self.category_targets.iter().find(|tab| tab.contains(x, y)) {
                    search.select_drawn_category(tab.category);
                    self.draw_due = true;
                    return None;
                }
            }
            return self.open_clicked_row(x, y);
        }
        let press = self.keys.press(&event)?;
        self.wheel = VerticalWheel::default();
        if press.is_enter() && self.selection_unseen {
            return None;
        }
        if self.search.is_some() {
            self.apply_to_search(press)
        } else {
            self.apply_to_home(press)
        }
    }

    fn open_clicked_row(&mut self, x: u16, y: u16) -> Option<SessionEnd> {
        let open = Press::Navigation(KeyCode::Enter);
        if let Some(search) = self.search.as_mut() {
            let target = self
                .search_targets
                .iter()
                .find(|target| target.contains(x, y))?;
            if search.select_visible_result(target.id) {
                self.draw_due = true;
                return self.apply_to_search(open);
            }
        } else {
            let target = self
                .home_targets
                .iter()
                .find(|target| target.contains(x, y))?;
            if self.home.select_app(target.id) {
                self.draw_due = true;
                return self.apply_to_home(open);
            }
        }
        None
    }

    fn apply_to_home(&mut self, press: Press) -> Option<SessionEnd> {
        if self.development_ai {
            let question = match press {
                Press::Text('q' | 'Q') => Some(local_ai::Question::default()),
                Press::Text('j' | 'J') if self.locale == Locale::JaJp => {
                    Some(local_ai::Question::japanese_example())
                }
                _ => None,
            };
            if let Some(question) = question {
                self.question = Some(question);
                self.draw_due = true;
                return None;
            }
        }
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
                self.reset_activity_search();
            }
            HomeKeyAction::Launch(action) => return self.open(action),
            HomeKeyAction::Close => return Some(SessionEnd::Closed),
        }
        self.draw_due = true;
        None
    }

    fn apply_to_search(&mut self, press: Press) -> Option<SessionEnd> {
        let was_activity = self.is_searching_activity();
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
            SearchKeyAction::Search => {
                self.clear_resource_search();
                self.search_due = true;
                if was_activity != self.is_searching_activity() {
                    self.reset_activity_search();
                }
            }
            SearchKeyAction::Open(action) => return self.open(action),
            SearchKeyAction::Close => {
                self.search = None;
                self.search_due = false;
                self.clear_resource_search();
                self.reset_activity_search();
            }
        }
        self.draw_due = true;
        None
    }

    fn open(&mut self, action: TypedAction) -> Option<SessionEnd> {
        if matches!(action, TypedAction::OpenActivityEvent { .. }) && !self.is_searching_activity()
        {
            return None;
        }
        let Some(owner) = self.owner.as_mut() else {
            return Some(SessionEnd::Action(action));
        };
        if !owner.can_open() {
            return None;
        }
        self.resource_query = None;
        match action {
            TypedAction::LaunchApp { app_id } => {
                if !owner.ask_to_open(app_id) {
                    self.show_not_opened(app_id);
                }
            }
            TypedAction::OpenActivityEvent { event_id } => {
                if let Ok(mut event) = self.activity.event.lock() {
                    if *event != Some(event_id) {
                        return None;
                    }
                    *event = None;
                } else {
                    return None;
                }
                if !owner.ask_to_open_activity(event_id.get()) {
                    self.show_not_opened(AppId::from_identifier(b"org.nagi.notes"));
                }
            }
            TypedAction::OpenObject { object_id, app_id } => {
                let item = usize::try_from(object_id.0)
                    .ok()
                    .and_then(|index| self.resource_items.get(index))
                    .filter(|item| {
                        AppId::from_identifier(item.kind.target().owner_app_id().as_bytes())
                            == app_id
                    })?;
                if !owner.ask_to_open_resource(item) {
                    self.show_not_opened(app_id);
                }
            }
            _ => return Some(SessionEnd::Action(action)),
        }
        None
    }
}

// The row's numeric key is local to one reply. Only the owner-provided token
// is sent back over the channel, unchanged.
fn resource_row((index, item): (usize, &FoundItem)) -> SearchResult {
    let object_id = ObjectId(index as u64);
    let identity = SearchIdentity::Object(object_id);
    let (category, provider_id) = resource_provider(item.kind.target());
    SearchResult {
        result_id: identity.stable_id(),
        provider_id,
        identity,
        category,
        title: item.title.clone(),
        subtitle: (!item.location.is_empty()).then(|| item.location.clone()),
        score: 0,
        match_reason: MatchReason::MetadataMatch,
        action: Some(TypedAction::OpenObject {
            object_id,
            app_id: AppId::from_identifier(item.kind.target().owner_app_id().as_bytes()),
        }),
        action_availability: Some(ActionAvailability::Ready),
        preview: None,
        is_fixture: false,
    }
}

fn resource_provider(target: SearchTarget) -> (SearchCategory, ProviderId) {
    let (category, name) = match target {
        SearchTarget::Files => (SearchCategory::Files, "files"),
        SearchTarget::Notes => (SearchCategory::Notes, "notes"),
    };
    (category, ProviderId::new(name).expect("static provider ID"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn japanese_development_home_opens_the_fixed_question_without_submitting() {
        let mut session = Session::new(
            (320, 200),
            Locale::JaJp,
            Arc::new(RegistrySnapshot::new(Vec::new()).unwrap()),
            None,
            CapabilityContext::default(),
        );
        assert_eq!(session.apply_to_home(Press::Text('j')), None);
        assert!(session.question.is_none());

        session.development_ai = true;
        session.locale = Locale::EnUs;
        assert_eq!(session.apply_to_home(Press::Text('j')), None);
        assert!(session.question.is_none());

        session.locale = Locale::JaJp;
        assert_eq!(session.apply_to_home(Press::Text('q')), None);
        let enter = Press::Navigation(KeyCode::Enter);
        assert!(matches!(
            session.question.as_mut().unwrap().edit(enter),
            local_ai::Edit::Keep
        ));
        session.question = None;

        assert_eq!(session.apply_to_home(Press::Text('j')), None);
        let question = session.question.as_mut().unwrap();
        assert!(question.follow_up().is_none());
        assert!(matches!(
            question.edit(enter),
            local_ai::Edit::Send(LocalAiOperation::Start { prompt })
                if prompt == "2たす3はいくつですか？"
        ));
    }

    #[test]
    fn development_home_sends_a_typed_question_and_draws_the_owner_answer() {
        use nagi_home_owner_channel::{HomeApp, HomeOperation, HomeResult, OwnerEnd};
        use std::num::NonZeroU64;

        let (home, mut pid_one) = UnixStream::pair().unwrap();
        pid_one
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let (sender, received) = mpsc::sync_channel(4);
        let owner = OwnerLink::start(home, Instant::now(), sender).unwrap();
        let mut session = Session::new(
            (320, 200),
            Locale::EnUs,
            owner.registry(),
            Some(owner),
            CapabilityContext::default(),
        );
        let mut owner = OwnerEnd::new();
        let receive_answer = |session: &mut Session| {
            let Incoming::Owner(waiting, answer) =
                received.recv_timeout(Duration::from_secs(2)).unwrap()
            else {
                panic!("expected an owner answer");
            };
            session.receive_answer(waiting, answer)
        };
        assert!(session.settle().is_none());
        assert_eq!(
            owner.receive(&mut pid_one).unwrap(),
            HomeOperation::ListApps
        );
        let files_id = "org.nagi.files";
        owner
            .reply(
                &mut pid_one,
                &HomeResult::Apps {
                    apps: vec![HomeApp::from_manifest(files_id, b"Files")],
                },
            )
            .unwrap();
        assert_eq!(receive_answer(&mut session), None);

        let key = |sequence, code| SurfaceInputEvent {
            surface_id: 1,
            surface_generation: 1,
            focus_generation: 1,
            sequence,
            kind: SurfaceInputKind::Key {
                code,
                pressed: true,
            },
        };
        let usual = session.settle().unwrap();
        assert_eq!(session.apply(key(1, 16)), None); // Q in ordinary Home.
        assert!(session.settle().is_none());

        session.development_ai = true;
        assert_eq!(session.apply(key(2, 16)), None); // Q in development Home.
        let question = session.settle().unwrap();
        assert_ne!(usual.rgba8, question.rgba8);
        assert_eq!(session.apply(key(3, 30)), None); // a
        assert_eq!(session.apply(key(4, 28)), None); // Enter
        assert_eq!(
            owner.receive(&mut pid_one).unwrap(),
            HomeOperation::LocalAi(LocalAiOperation::Start { prompt: "a".into() }),
        );
        owner
            .reply(
                &mut pid_one,
                &HomeResult::LocalAi(LocalAiResult::Unavailable),
            )
            .unwrap();
        assert_eq!(receive_answer(&mut session), None);
        let unavailable = session.settle().unwrap();
        let mut first_line = 0;
        let expected_unavailable = crate::surface::draw_local_ai(
            (320, 200),
            &LocalizationCatalog.resolve("ask.title", Locale::EnUs),
            &LocalizationCatalog.resolve("ask.question", Locale::EnUs),
            "a",
            &LocalizationCatalog.resolve("ask.unavailable", Locale::EnUs),
            &LocalizationCatalog.resolve("ask.key_edit", Locale::EnUs),
            &mut first_line,
        );
        assert_eq!(unavailable.rgba8, expected_unavailable.rgba8);
        assert!(session.next_local_ai_poll().is_none());
        assert_eq!(session.apply(key(5, 28)), None); // Retry the same question.
        assert_eq!(
            owner.receive(&mut pid_one).unwrap(),
            HomeOperation::LocalAi(LocalAiOperation::Start { prompt: "a".into() }),
        );

        let attempt = NonZeroU64::MIN;
        owner
            .reply(
                &mut pid_one,
                &HomeResult::LocalAi(LocalAiResult::Accepted { attempt }),
            )
            .unwrap();
        assert_eq!(receive_answer(&mut session), None);
        let pending = session.settle().unwrap();

        let wait_for_poll = |session: &mut Session| {
            let poll_at = session.next_local_ai_poll().unwrap();
            std::thread::sleep(poll_at.saturating_duration_since(Instant::now()));
            let _ = session.settle();
        };
        wait_for_poll(&mut session);
        assert_eq!(
            owner.receive(&mut pid_one).unwrap(),
            HomeOperation::LocalAi(LocalAiOperation::Poll { attempt }),
        );
        let answer_text = r#"{"action":"OpenApp","id":"org.nagi.files"}"#;
        owner
            .reply(
                &mut pid_one,
                &HomeResult::LocalAi(LocalAiResult::Answer {
                    attempt,
                    text: answer_text.into(),
                }),
            )
            .unwrap();
        assert_eq!(receive_answer(&mut session), None);
        let observed = session.settle().unwrap();
        let mut first_line = 0;
        let expected = crate::surface::draw_local_ai(
            (320, 200),
            &LocalizationCatalog.resolve("ask.title", Locale::EnUs),
            &LocalizationCatalog.resolve("ask.question", Locale::EnUs),
            "a",
            answer_text,
            &LocalizationCatalog.resolve("ask.key_edit", Locale::EnUs),
            &mut first_line,
        );
        assert_ne!(observed.rgba8, pending.rgba8);
        assert_eq!(observed.rgba8, expected.rgba8);
        assert!(!session.owner.as_ref().unwrap().is_waiting());
        assert!(session.next_local_ai_poll().is_none());
        assert_eq!(session.apply(key(6, 28)), None); // Submit again after an answer.
        assert_eq!(
            owner.receive(&mut pid_one).unwrap(),
            HomeOperation::LocalAi(LocalAiOperation::Start { prompt: "a".into() }),
        );
        let next_attempt = NonZeroU64::new(2).unwrap();
        owner
            .reply(
                &mut pid_one,
                &HomeResult::LocalAi(LocalAiResult::Accepted {
                    attempt: next_attempt,
                }),
            )
            .unwrap();
        assert_eq!(receive_answer(&mut session), None);
        assert_eq!(session.settle().unwrap().rgba8, pending.rgba8);
        wait_for_poll(&mut session);
        assert_eq!(
            owner.receive(&mut pid_one).unwrap(),
            HomeOperation::LocalAi(LocalAiOperation::Poll {
                attempt: next_attempt,
            }),
        );
        owner
            .reply(
                &mut pid_one,
                &HomeResult::LocalAi(LocalAiResult::Failed {
                    attempt: next_attempt,
                }),
            )
            .unwrap();
        assert_eq!(receive_answer(&mut session), None);
        let mut first_line = 0;
        let expected_failure = crate::surface::draw_local_ai(
            (320, 200),
            &LocalizationCatalog.resolve("ask.title", Locale::EnUs),
            &LocalizationCatalog.resolve("ask.question", Locale::EnUs),
            "a",
            &LocalizationCatalog.resolve("ask.failed", Locale::EnUs),
            &LocalizationCatalog.resolve("ask.key_edit", Locale::EnUs),
            &mut first_line,
        );
        assert_eq!(session.settle().unwrap().rgba8, expected_failure.rgba8);
        assert!(session.next_local_ai_poll().is_none());
        assert_eq!(session.apply(key(7, 28)), None); // Retry after a worker failure.
        assert_eq!(
            owner.receive(&mut pid_one).unwrap(),
            HomeOperation::LocalAi(LocalAiOperation::Start { prompt: "a".into() }),
        );
        assert_eq!(session.apply(key(8, 1)), None); // Cancel before admission.
        assert!(session.settle().is_some()); // The owner still owes the start reply.
        let cancelled_attempt = NonZeroU64::new(3).unwrap();
        owner
            .reply(
                &mut pid_one,
                &HomeResult::LocalAi(LocalAiResult::Accepted {
                    attempt: cancelled_attempt,
                }),
            )
            .unwrap();
        assert_eq!(receive_answer(&mut session), None);
        assert!(session.settle().is_some());
        assert_eq!(
            owner.receive(&mut pid_one).unwrap(),
            HomeOperation::LocalAi(LocalAiOperation::Cancel {
                attempt: cancelled_attempt,
            }),
        );
        owner
            .reply(
                &mut pid_one,
                &HomeResult::LocalAi(LocalAiResult::Cancelled {
                    attempt: cancelled_attempt,
                }),
            )
            .unwrap();
        assert_eq!(receive_answer(&mut session), None);
        let expected_stopped = crate::surface::draw_local_ai(
            (320, 200),
            &LocalizationCatalog.resolve("ask.title", Locale::EnUs),
            &LocalizationCatalog.resolve("ask.question", Locale::EnUs),
            "a",
            &LocalizationCatalog.resolve("ask.stopped", Locale::EnUs),
            &LocalizationCatalog.resolve("ask.key_edit", Locale::EnUs),
            &mut first_line,
        );
        assert_eq!(session.settle().unwrap().rgba8, expected_stopped.rgba8);
        assert!(session.next_local_ai_poll().is_none());
        assert_eq!(session.apply(key(9, 1)), None); // Escape returns to Home.
        assert!(session.question.is_none());
        assert!(session.settle().is_some());
        assert_eq!(session.apply(key(10, 108)), None); // Down selects Files.
        assert!(session.settle().unwrap().shows_selection);
        assert_eq!(session.apply(key(11, 28)), None); // Enter opens the selected app.
        assert_eq!(
            owner.receive(&mut pid_one).unwrap(),
            HomeOperation::OpenApp {
                id: files_id.to_owned(),
            },
        );
        owner
            .reply(&mut pid_one, &HomeResult::OpenAccepted)
            .unwrap();
        assert_eq!(receive_answer(&mut session), Some(SessionEnd::Opened));
        drop(pid_one);
        assert!(!session.owner.take().unwrap().finish());
    }

    #[test]
    fn home_and_search_list_and_open_only_apps_returned_by_the_owner() {
        use nagi_home_owner_channel::{HomeApp, HomeOperation, HomeResult, OwnerEnd};

        let (home, mut pid_one) = UnixStream::pair().unwrap();
        pid_one
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let (sender, answers) = mpsc::sync_channel(4);
        let owner = OwnerLink::start(home, Instant::now(), sender).unwrap();
        let mut session = Session::new(
            (640, 480),
            Locale::EnUs,
            owner.registry(),
            Some(owner),
            CapabilityContext::default(),
        );
        let mut end = OwnerEnd::new();
        let receive = |session: &mut Session| {
            let Incoming::Owner(waiting, answer) =
                answers.recv_timeout(Duration::from_secs(2)).unwrap()
            else {
                panic!("expected an owner answer");
            };
            session.receive_answer(waiting, answer)
        };

        assert!(session.settle().is_none());
        assert_eq!(end.receive(&mut pid_one).unwrap(), HomeOperation::ListApps);
        assert!(session.settle().is_none());
        assert!(session.home.frame().rows.is_empty());

        let other_id = "org.nagi.registry-first-fixture";
        let other_name = "Registry Archive";
        let app_id = "org.nagi.registry-fixture";
        let app_name = "Registry Example";
        end.reply(
            &mut pid_one,
            &HomeResult::Apps {
                apps: vec![
                    HomeApp::from_manifest(other_id, other_name.as_bytes()),
                    HomeApp::from_manifest(app_id, app_name.as_bytes()),
                ],
            },
        )
        .unwrap();
        assert_eq!(receive(&mut session), None);
        assert!(session.settle().is_some());

        let home = session.home.frame();
        let registered: Vec<_> = home
            .rows
            .iter()
            .map(|row| (row.app_id, row.name.as_str()))
            .collect();
        assert_eq!(
            registered,
            [
                (AppId::from_identifier(other_id.as_bytes()), other_name),
                (AppId::from_identifier(app_id.as_bytes()), app_name),
            ]
        );

        assert_eq!(session.apply_to_home(Press::Navigation(KeyCode::Tab)), None);
        for letter in "registry".chars() {
            assert_eq!(session.apply_to_search(Press::Text(letter)), None);
        }
        assert!(session.settle().is_some());
        let search = session.search.as_ref().unwrap().frame();
        assert_eq!(search.rows.len(), 2);
        assert!(search.rows.iter().any(|row| row.title == other_name));
        assert!(search.rows.iter().any(|row| row.title == app_name));
        assert!(search.rows.iter().all(|row| row.can_open));

        // Narrow the same query to the second registered app. Opening this
        // row must use its owner-issued ID, not the first matching app's ID.
        for letter in " example".chars() {
            assert_eq!(session.apply_to_search(Press::Text(letter)), None);
        }
        assert!(session.settle().is_some());
        let filtered = session.search.as_ref().unwrap().frame();
        assert_eq!(filtered.rows.len(), 1);
        assert_eq!(filtered.rows[0].title, app_name);

        assert_eq!(
            session.apply_to_search(Press::Navigation(KeyCode::ArrowDown)),
            None
        );
        assert!(session.settle().is_some());
        assert_eq!(
            session.apply_to_search(Press::Navigation(KeyCode::Enter)),
            None
        );
        assert_eq!(
            end.receive(&mut pid_one).unwrap(),
            HomeOperation::OpenApp {
                id: app_id.to_owned()
            }
        );
        end.reply(&mut pid_one, &HomeResult::OpenRefused).unwrap();
        assert_eq!(receive(&mut session), None);
        assert!(session.settle().is_some());
        assert!(session.search.is_none());
        let home = session.home.frame();
        assert!(!home.rows[0].selected);
        assert!(home.rows[1].selected);
        assert_eq!(
            home.status,
            LocalizationCatalog.resolve("home.open_refused", Locale::EnUs)
        );
        assert!(
            !session.owner.as_ref().unwrap().is_waiting(),
            "a refusal must not automatically queue another launch"
        );

        assert_eq!(
            session.apply_to_home(Press::Navigation(KeyCode::Enter)),
            None
        );
        assert!(
            session.owner.as_ref().unwrap().is_waiting(),
            "Enter must queue a fresh launch"
        );
        assert_eq!(
            end.receive(&mut pid_one).unwrap(),
            HomeOperation::OpenApp {
                id: app_id.to_owned()
            }
        );
        end.reply(&mut pid_one, &HomeResult::OpenAccepted).unwrap();
        assert_eq!(receive(&mut session), Some(SessionEnd::Opened));
        assert!(!session.owner.take().unwrap().finish());
    }

    #[test]
    fn current_owner_resource_is_displayed_and_opened_with_its_original_token() {
        use nagi_home_owner_channel::{FoundKind, HomeOperation, HomeResult, OwnerEnd};

        let (home, mut pid_one) = UnixStream::pair().unwrap();
        pid_one
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let (sender, answers) = mpsc::sync_channel(4);
        let owner = OwnerLink::start(home, Instant::now(), sender).unwrap();
        let mut session = Session::new(
            (640, 480),
            Locale::EnUs,
            owner.registry(),
            Some(owner),
            CapabilityContext::default(),
        );
        let mut end = OwnerEnd::new();
        let receive = |session: &mut Session| {
            let Incoming::Owner(waiting, answer) =
                answers.recv_timeout(Duration::from_secs(2)).unwrap()
            else {
                panic!("expected an owner answer");
            };
            session.receive_answer(waiting, answer)
        };
        session.settle();
        assert_eq!(end.receive(&mut pid_one).unwrap(), HomeOperation::ListApps);
        end.reply(
            &mut pid_one,
            &HomeResult::Apps {
                apps: vec![
                    OwnerApp::from_manifest("org.nagi.files", b"Files"),
                    OwnerApp::from_manifest("org.nagi.notes", b"Notes"),
                ],
            },
        )
        .unwrap();
        assert_eq!(receive(&mut session), None);
        session.settle();
        session.apply_to_home(Press::Navigation(KeyCode::Tab));

        let item = |title: &str, object_id: &str| FoundItem {
            kind: FoundKind::File,
            object_id: object_id.into(),
            title: title.into(),
            title_cut: false,
            location: String::new(),
            location_cut: false,
            modified_unix_seconds: None,
            app_id: "org.nagi.files".into(),
        };
        let old = item("Earlier file", "old-file");
        let current = item("Current file", "opaque-current-file");
        for text in ["Earlier", "Current"] {
            session.search.as_mut().unwrap().set_query(text);
            session.search_due = true;
            session.settle();
            if text == "Earlier" {
                assert_eq!(
                    end.receive(&mut pid_one).unwrap(),
                    HomeOperation::Search {
                        text: text.into(),
                        targets: vec![SearchTarget::Files, SearchTarget::Notes],
                    },
                );
            }
        }
        end.reply(
            &mut pid_one,
            &HomeResult::Found {
                items: vec![old],
                unavailable: Vec::new(),
            },
        )
        .unwrap();
        assert_eq!(receive(&mut session), None);
        assert!(session.search.as_ref().unwrap().frame().rows.is_empty());
        session.settle();
        assert_eq!(
            end.receive(&mut pid_one).unwrap(),
            HomeOperation::Search {
                text: "Current".into(),
                targets: vec![SearchTarget::Files, SearchTarget::Notes],
            },
        );
        end.reply(
            &mut pid_one,
            &HomeResult::Found {
                items: vec![current],
                unavailable: vec![SearchTarget::Notes],
            },
        )
        .unwrap();
        assert_eq!(receive(&mut session), None);
        let rendered = session.search.as_ref().unwrap().frame();
        assert_eq!(rendered.rows.len(), 1);
        assert_eq!(rendered.rows[0].title, "Current file");
        assert_eq!(rendered.issues.len(), 1);

        session.apply_to_search(Press::Navigation(KeyCode::ArrowDown));
        session.apply_to_search(Press::Navigation(KeyCode::Enter));
        assert_eq!(
            end.receive(&mut pid_one).unwrap(),
            HomeOperation::OpenSearchObject {
                target: SearchTarget::Files,
                object_id: "opaque-current-file".into(),
            },
        );
        end.reply(&mut pid_one, &HomeResult::OpenAccepted).unwrap();
        assert_eq!(receive(&mut session), Some(SessionEnd::Opened));
        assert!(!session.owner.take().unwrap().finish());
    }

    #[test]
    fn retrying_the_app_list_waits_for_an_outstanding_activity_reply() {
        use nagi_home_owner_channel::{HomeApp, HomeOperation, HomeResult, OwnerEnd};

        let (home, mut pid_one) = UnixStream::pair().unwrap();
        pid_one
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let (sender, answers) = mpsc::sync_channel(4);
        let owner = OwnerLink::start(home, Instant::now(), sender).unwrap();
        let mut session = Session::new(
            (640, 480),
            Locale::EnUs,
            owner.registry(),
            Some(owner),
            CapabilityContext::default(),
        );
        let mut end = OwnerEnd::new();
        let receive = |session: &mut Session| {
            let Incoming::Owner(waiting, answer) =
                answers.recv_timeout(Duration::from_secs(2)).unwrap()
            else {
                panic!("expected an owner answer");
            };
            assert_eq!(session.receive_answer(waiting, answer), None);
        };

        assert!(session.settle().is_none());
        assert_eq!(end.receive(&mut pid_one).unwrap(), HomeOperation::ListApps);
        end.reply(&mut pid_one, &HomeResult::AppsUnavailable)
            .unwrap();
        receive(&mut session);
        assert!(session.settle().is_some());

        assert_eq!(session.apply_to_home(Press::Navigation(KeyCode::Tab)), None);
        for letter in "activity".chars() {
            assert_eq!(session.apply_to_search(Press::Text(letter)), None);
        }
        assert!(session.settle().is_some());
        assert_eq!(
            end.receive(&mut pid_one).unwrap(),
            HomeOperation::LatestActivity
        );

        assert_eq!(
            session.apply_to_search(Press::Navigation(KeyCode::Escape)),
            None
        );
        assert_eq!(
            session.apply_to_home(Press::Navigation(KeyCode::Enter)),
            None
        );
        assert!(session.settle().is_some());
        assert_eq!(
            session.home.frame().phase,
            crate::home_screen::HomePhase::Loading
        );
        end.reply(&mut pid_one, &HomeResult::NoActivity).unwrap();
        receive(&mut session);

        assert!(session.settle().is_none());
        assert_eq!(end.receive(&mut pid_one).unwrap(), HomeOperation::ListApps);
        end.reply(
            &mut pid_one,
            &HomeResult::Apps {
                apps: vec![HomeApp::from_manifest(
                    "org.nagi.registry-fixture",
                    b"Recovered",
                )],
            },
        )
        .unwrap();
        receive(&mut session);
        assert!(session.settle().is_some());
        assert_eq!(session.home.frame().rows[0].name, "Recovered");
    }

    #[test]
    fn search_opens_only_the_activity_event_projected_by_the_owner() {
        use nagi_home_owner_channel::{HomeOperation, HomeResult, OwnerEnd};

        let (home, mut pid_one) = UnixStream::pair().unwrap();
        pid_one
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let (sender, answers) = mpsc::sync_channel(4);
        let owner = OwnerLink::start(home, Instant::now(), sender).unwrap();
        let mut session = Session::new(
            (640, 480),
            Locale::JaJp,
            owner.registry(),
            Some(owner),
            CapabilityContext::default(),
        );
        let mut end = OwnerEnd::new();
        let receive = |session: &mut Session| {
            let Incoming::Owner(waiting, answer) =
                answers.recv_timeout(Duration::from_secs(2)).unwrap()
            else {
                panic!("expected an owner answer");
            };
            session.receive_answer(waiting, answer)
        };

        assert!(session.settle().is_none());
        assert_eq!(end.receive(&mut pid_one).unwrap(), HomeOperation::ListApps);
        end.reply(&mut pid_one, &HomeResult::Apps { apps: Vec::new() })
            .unwrap();
        assert_eq!(receive(&mut session), None);
        assert!(session.settle().is_some());

        assert_eq!(session.apply_to_home(Press::Navigation(KeyCode::Tab)), None);
        session
            .search
            .as_mut()
            .unwrap()
            .set_query("Ａｃｔｉｖｉｔｙ");
        session.search_due = true;
        assert!(session.settle().is_some());
        assert_eq!(
            end.receive(&mut pid_one).unwrap(),
            HomeOperation::LatestActivity
        );
        // Leave and re-enter the same query before the first answer arrives.
        assert_eq!(session.apply_to_search(Press::Backspace), None);
        assert!(!session.is_searching_activity());
        assert_eq!(session.apply_to_search(Press::Text('ｙ')), None);
        assert!(session.is_searching_activity());
        assert!(session.settle().is_some());
        end.reply(&mut pid_one, &HomeResult::LatestNotesEdit { event_id: 41 })
            .unwrap();
        assert_eq!(receive(&mut session), None);
        assert!(session.activity.event.lock().unwrap().is_none());
        assert_eq!(
            session.open(TypedAction::OpenActivityEvent {
                event_id: EventId::new(41).unwrap()
            }),
            None
        );
        assert!(session.search.as_ref().unwrap().frame().rows.is_empty());

        // The old answer did not fill the row. Settling requests a fresh one.
        assert!(session.settle().is_none());
        assert_eq!(
            end.receive(&mut pid_one).unwrap(),
            HomeOperation::LatestActivity
        );
        end.reply(&mut pid_one, &HomeResult::LatestNotesEdit { event_id: 42 })
            .unwrap();
        assert_eq!(receive(&mut session), None);
        assert!(session.settle().is_some());
        assert_eq!(session.search.as_ref().unwrap().frame().rows.len(), 1);
        assert_eq!(
            session.open(TypedAction::OpenActivityEvent {
                event_id: EventId::new(99).unwrap()
            }),
            None
        );
        assert_eq!(
            session.apply_to_search(Press::Navigation(KeyCode::ArrowDown)),
            None
        );
        assert!(session.settle().is_some());
        assert_eq!(
            session.apply_to_search(Press::Navigation(KeyCode::Enter)),
            None
        );
        assert_eq!(
            end.receive(&mut pid_one).unwrap(),
            HomeOperation::OpenActivity { event_id: 42 }
        );
        end.reply(&mut pid_one, &HomeResult::OpenAccepted).unwrap();
        assert_eq!(receive(&mut session), Some(SessionEnd::Opened));
        assert!(!session.owner.take().unwrap().finish());
    }

    #[test]
    fn a_projected_activity_event_is_not_a_normal_notes_search_result() {
        let provider = LatestActivity {
            locale: Locale::EnUs,
            event: Mutex::new(Some(EventId::new(42).unwrap())),
        };
        let query = |text| {
            SearchQuery::new(
                text,
                crate::search::SearchRequestId(1),
                SearchContext::default(),
                CapabilityContext::default(),
                Locale::EnUs,
            )
        };
        for explicit in ["activity", " Ａｃｔｉｖｉｔｙ　"] {
            assert_eq!(provider.search(&query(explicit)).unwrap().len(), 1);
        }
        for ordinary in ["notes", "activity notes", "Ａｃｔｉｖｉｔｙ　ノート"] {
            assert!(provider.search(&query(ordinary)).unwrap().is_empty());
        }
    }

    #[test]
    fn home_wheel_reveals_an_app_beyond_the_drawn_rows_without_opening_it() {
        let apps = (0..8)
            .map(|index| OwnerApp {
                id: format!("org.nagi.fixture{index}"),
                name: format!("Fixture {index}"),
            })
            .collect::<Vec<_>>();
        let listing = registered_apps(&apps).unwrap();
        let mut session = Session::new(
            (320, 120),
            Locale::EnUs,
            Arc::new(RegistrySnapshot::new(listing.descriptors).unwrap()),
            None,
            CapabilityContext::default(),
        );
        assert!(session.settle().is_some());
        let before = session.home_targets.len();
        assert!(before > 0 && before < apps.len());
        let offscreen = AppId::from_identifier(apps[7].id.as_bytes());
        assert!(!session.home_targets.iter().any(|row| row.id == offscreen));
        let x = 12;
        let y = (0..120)
            .find(|&y| session.home_targets[0].contains(x, y))
            .expect("drawn Home row");
        let input = |x, focus_generation, sequence, vertical| SurfaceInputEvent {
            surface_id: 1,
            surface_generation: 1,
            focus_generation,
            sequence,
            kind: SurfaceInputKind::PointerWheel {
                x,
                y,
                horizontal: 0,
                vertical,
            },
        };

        assert_eq!(session.apply(input(0, 1, 1, -360)), None);
        assert!(session.settle().is_none());
        assert_eq!(session.apply(input(x, 1, 2, -60)), None);
        assert!(session.settle().is_none());

        // Moving out of the list and back must leave no fractional scroll.
        for (sequence, x) in [(3, 0), (4, x)] {
            assert_eq!(
                session.apply(SurfaceInputEvent {
                    kind: SurfaceInputKind::PointerMotion { x, y },
                    ..input(x, 1, sequence, 0)
                }),
                None
            );
        }
        assert_eq!(session.apply(input(x, 1, 5, -60)), None);
        assert!(session.settle().is_none());
        // A half notch from the previous focus must not move the new selection.
        assert_eq!(session.apply(input(x, 2, 6, -60)), None);
        assert!(session.settle().is_none());
        assert_eq!(session.apply(input(x, 2, 7, -360)), None);
        assert!(session.settle().is_some());
        let row = session
            .home_targets
            .iter()
            .find(|row| row.id == offscreen)
            .unwrap();
        let y = (0..120).find(|&y| row.contains(x, y)).unwrap();
        assert_eq!(
            session.open_clicked_row(x, y),
            Some(SessionEnd::Action(TypedAction::LaunchApp {
                app_id: offscreen
            }))
        );
    }

    #[test]
    fn owner_refusal_discards_fractional_wheel_input_from_the_previous_selection() {
        let apps = (0..8)
            .map(|index| OwnerApp {
                id: format!("org.nagi.fixture{index}"),
                name: format!("Fixture {index}"),
            })
            .collect::<Vec<_>>();
        let listing = registered_apps(&apps).unwrap();
        let mut session = Session::new(
            (320, 160),
            Locale::EnUs,
            Arc::new(RegistrySnapshot::new(listing.descriptors).unwrap()),
            None,
            CapabilityContext::default(),
        );
        assert!(session.settle().is_some());
        let wheel = |session: &Session, sequence| {
            let x = 12;
            let y = (0..160)
                .find(|&y| session.home_targets[0].contains(x, y))
                .unwrap();
            SurfaceInputEvent {
                surface_id: 1,
                surface_generation: 1,
                focus_generation: 1,
                sequence,
                kind: SurfaceInputKind::PointerWheel {
                    x,
                    y,
                    horizontal: 0,
                    vertical: -60,
                },
            }
        };
        assert_eq!(session.apply(wheel(&session, 1)), None);
        assert!(session.settle().is_none());

        let refused = AppId::from_identifier(apps[4].id.as_bytes());
        session.show_not_opened(refused);
        assert!(session.settle().is_some());
        assert_eq!(session.apply(wheel(&session, 2)), None);
        assert!(session.settle().is_none());
        assert!(session
            .home
            .frame()
            .rows
            .iter()
            .any(|row| row.selected && row.app_id == refused));
    }

    #[test]
    fn clicking_a_drawn_category_filters_results_without_opening_a_row() {
        use crate::search::{MatchReason, SearchRequestId, SearchResponse, SearchResult};
        use nagi_model::ObjectId;

        for locale in [Locale::EnUs, Locale::JaJp] {
            let mut session = Session::new(
                (320, 200),
                locale,
                Arc::new(NoAppList),
                None,
                CapabilityContext::default(),
            );
            assert!(session.settle().is_some());
            assert_eq!(session.apply_to_home(Press::Navigation(KeyCode::Tab)), None);
            let search = session.search.as_mut().unwrap();
            let request_id = SearchRequestId(1);
            search.set_query("Plan");
            search
                .begin(
                    request_id,
                    SearchContext::default(),
                    CapabilityContext::default(),
                )
                .unwrap();
            let result = |id, category| SearchResult {
                result_id: id,
                provider_id: ProviderId::new("example").unwrap(),
                identity: SearchIdentity::Object(ObjectId(id)),
                category,
                title: format!("Plan {id}"),
                subtitle: None,
                score: 1,
                match_reason: MatchReason::TitlePrefix,
                action: Some(TypedAction::OpenObject {
                    object_id: ObjectId(id),
                    app_id: AppId(7),
                }),
                action_availability: Some(ActionAvailability::Ready),
                preview: None,
                is_fixture: false,
            };
            search.receive(
                request_id,
                Ok(SearchResponse {
                    request_id,
                    results: vec![
                        result(1, SearchCategory::Files),
                        result(2, SearchCategory::Notes),
                    ],
                    provider_issues: Vec::new(),
                }),
            );
            assert!(session.settle().is_some());
            assert_eq!(session.search.as_ref().unwrap().frame().rows.len(), 2);
            let tab = session
                .category_targets
                .iter()
                .find(|tab| tab.category == Some(SearchCategory::Files))
                .unwrap();
            let (x, y) = (0..200)
                .flat_map(|y| (0..320).map(move |x| (x, y)))
                .find(|&(x, y)| tab.contains(x, y))
                .expect("drawn Files tab");

            assert_eq!(
                session.apply(SurfaceInputEvent {
                    surface_id: 1,
                    surface_generation: 1,
                    focus_generation: 1,
                    sequence: 1,
                    kind: SurfaceInputKind::PointerButton {
                        button: 1,
                        pressed: true,
                        x,
                        y,
                    },
                }),
                None
            );
            assert!(session.settle().is_some());
            let filtered = session.search.as_ref().unwrap().frame();
            assert!(filtered.categories_focused);
            assert_eq!(filtered.rows.len(), 1);
            assert_eq!(filtered.rows[0].category, SearchCategory::Files);
            assert!(!filtered.rows[0].selected);
            assert_eq!(filtered.query, "Plan");

            // A pointer selection joins the existing keyboard category navigation.
            assert_eq!(
                session.apply_to_search(Press::Navigation(KeyCode::ArrowRight)),
                None
            );
            let filtered = session.search.as_ref().unwrap().frame();
            assert_eq!(filtered.rows.len(), 1);
            assert_eq!(filtered.rows[0].category, SearchCategory::Notes);
            assert!(session.settle().is_some());

            assert_eq!(
                session.apply(SurfaceInputEvent {
                    surface_id: 1,
                    surface_generation: 1,
                    focus_generation: 1,
                    sequence: 2,
                    kind: SurfaceInputKind::PointerButton {
                        button: 1,
                        pressed: true,
                        x: 22,
                        y: 28,
                    },
                }),
                None
            );
            assert!(session.settle().is_some());
            let focused = session.search.as_ref().unwrap().frame();
            assert!(!focused.categories_focused);
            assert_eq!(focused.rows[0].category, SearchCategory::Notes);
            let last_caret = focused.caret;
            assert!((1..focused.query.len()).contains(&last_caret));
            assert_eq!(
                session.apply_to_search(Press::Navigation(KeyCode::ArrowLeft)),
                None
            );
            let after_left = session.search.as_ref().unwrap().frame();
            assert_eq!(after_left.caret, last_caret - 1);
            assert_eq!(after_left.rows[0].category, SearchCategory::Notes);
        }
    }

    #[test]
    fn search_wheel_reveals_matching_rows_beyond_the_viewport() {
        let apps = (0..8)
            .map(|index| OwnerApp {
                id: format!("org.nagi.fixture{index}"),
                name: format!("Fixture {index}"),
            })
            .collect::<Vec<_>>();
        let listing = registered_apps(&apps).unwrap();
        let registry = Arc::new(RegistrySnapshot::new(listing.descriptors).unwrap());
        let capabilities =
            CapabilityContext::from_visible_grants([CapabilityId::new("apps.discover").unwrap()]);
        let mut session = Session::new((320, 160), Locale::EnUs, registry, None, capabilities);
        session.settle();
        assert_eq!(session.apply_to_home(Press::Navigation(KeyCode::Tab)), None);
        session.search.as_mut().unwrap().set_query("Fixture");
        session.search_due = true;
        assert!(session.settle().is_some());
        let frame = session.search.as_ref().unwrap().frame();
        assert_eq!(frame.rows.len(), 8);
        let last_id = frame.rows.last().unwrap().result_id;
        assert!(session.search_targets.iter().all(|row| row.id != last_id));
        let x = 12;
        let y = (0..160)
            .find(|&y| session.search_targets[0].contains(x, y))
            .expect("drawn search result");
        let input = |x, sequence| SurfaceInputEvent {
            surface_id: 1,
            surface_generation: 1,
            focus_generation: 1,
            sequence,
            kind: SurfaceInputKind::PointerWheel {
                x,
                y,
                horizontal: 0,
                vertical: -360,
            },
        };

        assert_eq!(session.apply(input(0, 1)), None);
        assert!(session.settle().is_none());
        assert_eq!(session.apply(input(x, 2)), None);
        assert!(session.settle().is_some());
        assert!(session.search_targets.iter().any(|row| row.id == last_id));
        assert_eq!(
            session.search.unwrap().selected_result().unwrap().result_id,
            last_id
        );
    }

    #[test]
    fn keys_waiting_for_the_first_picture_are_discarded_except_escape() {
        let (home, pid_one) = UnixStream::pair().unwrap();
        let last_held_sequence = MAX_TEXT_INPUTS_PER_FRAME as u64 + 3;
        let (sender, received) = mpsc::sync_channel(MAX_TEXT_INPUTS_PER_FRAME + 5);
        let owner = OwnerLink::start(home, Instant::now(), sender.clone()).unwrap();
        let mut session = Session::new(
            (640, 480),
            Locale::EnUs,
            owner.registry(),
            Some(owner),
            CapabilityContext::default(),
        );
        let mut inbox = Inbox {
            received,
            held: VecDeque::new(),
        };
        let send_key = |sequence, code, pressed| {
            sender
                .send(Incoming::Input(Ok(Some(SurfaceInputEvent {
                    surface_id: 1,
                    surface_generation: 1,
                    focus_generation: 1,
                    sequence,
                    kind: SurfaceInputKind::Key { code, pressed },
                }))))
                .unwrap()
        };
        for sequence in 1..=last_held_sequence {
            match sequence {
                1 => send_key(sequence, 42, true),
                5 => send_key(sequence, 42, false),
                _ => send_key(sequence, 30, true),
            }
        }
        send_key(last_held_sequence + 1, 1, true);
        assert_eq!(
            drive(&mut session, &mut inbox, |_| panic!("no first frame")).unwrap(),
            SessionEnd::Closed
        );

        drop(pid_one);
        assert!(!session.owner.take().unwrap().finish());
        assert!(inbox.held.is_empty());
        let event = SurfaceInputEvent {
            surface_id: 1,
            surface_generation: 1,
            focus_generation: 1,
            sequence: last_held_sequence + 2,
            kind: SurfaceInputKind::Key {
                code: 30,
                pressed: true,
            },
        };
        assert_eq!(session.keys.press(&event), Some(Press::Text('a')));
    }

    #[test]
    fn keys_received_before_the_first_picture_cannot_select_or_open_an_app() {
        use nagi_home_owner_channel::HomeResult;

        for fresh_enter in [false, true] {
            let (home, pid_one) = UnixStream::pair().unwrap();
            let (sender, received) = mpsc::sync_channel(MAX_TEXT_INPUTS_PER_FRAME + 5);
            let owner = OwnerLink::start(home, Instant::now(), sender.clone()).unwrap();
            let mut session = Session::new(
                (640, 480),
                Locale::EnUs,
                owner.registry(),
                Some(owner),
                CapabilityContext::default(),
            );
            let mut inbox = Inbox {
                received,
                held: VecDeque::new(),
            };
            let send_key = |sequence, code, pressed, before_first_frame| {
                let event = SurfaceInputEvent {
                    surface_id: 1,
                    surface_generation: 1,
                    focus_generation: 1,
                    sequence,
                    kind: SurfaceInputKind::Key { code, pressed },
                };
                if let Some(incoming) = Incoming::from_surface(Ok(Some(event)), before_first_frame)
                {
                    sender.send(incoming).unwrap();
                }
            };
            send_key(1, 107, true, true); // End would select the last app.
            send_key(2, 28, true, true);
            sender
                .send(Incoming::Owner(
                    Waiting::Apps,
                    Ok(HomeResult::Apps {
                        apps: vec![
                            OwnerApp {
                                id: "org.nagi.files".to_owned(),
                                name: "Files".to_owned(),
                            },
                            OwnerApp {
                                id: "org.nagi.notes".to_owned(),
                                name: "Notes".to_owned(),
                            },
                        ],
                    }),
                ))
                .unwrap();

            send_key(3, 96, true, true); // Received after the list but before presentation.
            let mut first_picture = true;
            let end = drive(&mut session, &mut inbox, |_| {
                if first_picture {
                    first_picture = false;
                    if fresh_enter {
                        send_key(4, 108, true, false);
                        send_key(5, 96, true, false);
                    }
                    send_key(6, 1, true, false);
                }
                Ok(())
            })
            .unwrap();
            assert_eq!(end, SessionEnd::Closed);
            assert_eq!(session.home.frame().rows.len(), 2);

            drop(inbox);
            drop(pid_one);
            assert_eq!(
                session.owner.take().unwrap().finish(),
                fresh_enter,
                "only a fresh Enter after the first frame may request a launch"
            );
        }
    }

    #[test]
    fn clicks_before_the_first_picture_do_not_open_its_app() {
        use nagi_home_owner_channel::HomeResult;

        let files = OwnerApp {
            id: "org.nagi.files".to_owned(),
            name: "Files".to_owned(),
        };
        let listing = registered_apps(std::slice::from_ref(&files)).unwrap();
        let mut control = Session::new(
            (640, 480),
            Locale::EnUs,
            Arc::new(RegistrySnapshot::new(listing.descriptors).unwrap()),
            None,
            CapabilityContext::default(),
        );
        assert!(control.settle().is_some());
        let x = 12;
        let y = (0..480)
            .find(|&y| control.home_targets[0].contains(x, y))
            .expect("drawn Files row");
        let (home, _pid_one) = UnixStream::pair().unwrap();
        let (sender, received) = mpsc::sync_channel(INPUT_QUEUE_CAPACITY);
        let owner = OwnerLink::start(home, Instant::now(), sender.clone()).unwrap();
        let mut session = Session::new(
            (640, 480),
            Locale::EnUs,
            owner.registry(),
            Some(owner),
            CapabilityContext::default(),
        );
        let mut inbox = Inbox {
            received,
            held: VecDeque::new(),
        };
        let send_input = |sequence, kind| {
            sender
                .send(Incoming::Input(Ok(Some(SurfaceInputEvent {
                    surface_id: 1,
                    surface_generation: 1,
                    focus_generation: 1,
                    sequence,
                    kind,
                }))))
                .unwrap()
        };
        send_input(
            1,
            SurfaceInputKind::PointerButton {
                button: 1,
                pressed: true,
                x,
                y,
            },
        );
        sender
            .send(Incoming::Owner(
                Waiting::Apps,
                Ok(HomeResult::Apps { apps: vec![files] }),
            ))
            .unwrap();
        send_input(
            2,
            SurfaceInputKind::Key {
                code: 1,
                pressed: true,
            },
        );
        let mut pictures = 0;
        let end = drive(&mut session, &mut inbox, |_| {
            pictures += 1;
            Ok(())
        })
        .unwrap();
        drop(inbox);
        assert_eq!(end, SessionEnd::Closed);
        assert!(pictures > 0);
        assert!(
            !session.owner.take().unwrap().finish(),
            "undrawn click requested a launch"
        );
    }
}
