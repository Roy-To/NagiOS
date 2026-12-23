//! Browser permission prompts. Requests begin pending and are never auto-granted.

use url::Url;

use crate::tabs::TabId;

pub const MAX_PERMISSION_REQUESTS: usize = 256;
/// From this many denials on, a tab may not ask for anything new. Forgetting
/// one instead would ask the user again.
const MAX_REMEMBERED_DENIALS: usize = 256;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct PermissionRequestId(pub u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PermissionKind {
    ClipboardRead,
    ClipboardWrite,
    FileUpload,
    Download,
    Microphone,
    Camera,
    Location,
    Notifications,
    Push,
    Midi,
    Speaker,
    DeviceInfo,
    BackgroundSync,
    Bluetooth,
    PersistentStorage,
    ScreenWakeLock,
    Gamepad,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PermissionStatus {
    Requested,
    Allowed,
    Denied,
    Dismissed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UserDecision {
    Allow,
    Deny,
    Dismiss,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PermissionRequest {
    pub id: PermissionRequestId,
    pub tab_id: TabId,
    pub origin: String,
    pub kind: PermissionKind,
    pub status: PermissionStatus,
    pub requested_at: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PermissionError {
    InvalidOrigin,
    /// Every request the broker can hold still waits for an answer.
    CapacityReached,
    /// The user denied this kind to this site in this tab before.
    DeniedEarlier,
    /// The user denied so much in this tab that it may not ask for more.
    TooManyDenials,
    IdsExhausted,
    RequestNotFound,
    AlreadyResolved,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PermissionBrokerState {
    requests: Vec<PermissionRequest>,
    next_id: u64,
    /// What the user denied, until the tab is closed. Kept apart from the
    /// requests, as those make room for newer ones, and never stored.
    denials: Vec<Subject>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Subject {
    tab_id: TabId,
    /// All opaque origins are "null", as the prompt names them too.
    origin: String,
    kind: PermissionKind,
}

impl PermissionBrokerState {
    pub fn new() -> Self {
        Self {
            requests: Vec::new(),
            next_id: 1,
            denials: Vec::new(),
        }
    }

    pub fn requests(&self) -> &[PermissionRequest] {
        &self.requests
    }

    /// Adds a request that waits for the user. What the user denied before is
    /// refused without asking again; what was allowed before is asked again.
    pub fn request(
        &mut self,
        tab_id: TabId,
        page_url: &str,
        kind: PermissionKind,
        requested_at: u64,
    ) -> Result<PermissionRequestId, PermissionError> {
        let origin = parse_request_origin(page_url)?;
        let subject = Subject {
            tab_id,
            origin,
            kind,
        };
        if self.denials.contains(&subject) {
            return Err(PermissionError::DeniedEarlier);
        }
        let denials = self.denials.iter().filter(|denial| denial.tab_id == tab_id);
        if denials.count() >= MAX_REMEMBERED_DENIALS {
            return Err(PermissionError::TooManyDenials);
        }
        self.add(subject, requested_at)
    }

    fn add(
        &mut self,
        subject: Subject,
        requested_at: u64,
    ) -> Result<PermissionRequestId, PermissionError> {
        let answered = self
            .requests
            .iter()
            .position(|request| request.status != PermissionStatus::Requested);
        let full = self.requests.len() >= MAX_PERMISSION_REQUESTS;
        if full && answered.is_none() {
            return Err(PermissionError::CapacityReached);
        }
        let id = PermissionRequestId(self.next_id);
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or(PermissionError::IdsExhausted)?;
        if let (true, Some(oldest)) = (full, answered) {
            self.requests.remove(oldest);
        }
        self.requests.push(PermissionRequest {
            id,
            tab_id: subject.tab_id,
            origin: subject.origin,
            kind: subject.kind,
            status: PermissionStatus::Requested,
            requested_at,
        });
        Ok(id)
    }

    /// Records the user's own answer. A denial is remembered until the tab is
    /// closed; use [`Self::deny_unanswered`] where the user gave none.
    pub fn respond(
        &mut self,
        id: PermissionRequestId,
        decision: UserDecision,
    ) -> Result<&PermissionRequest, PermissionError> {
        let request = Self::resolve(&mut self.requests, id, decision)?;
        if decision == UserDecision::Deny {
            let subject = Subject {
                tab_id: request.tab_id,
                origin: request.origin.clone(),
                kind: request.kind,
            };
            // Requests that were open already may exceed the limit, by no more
            // than the number of requests the broker holds.
            if !self.denials.contains(&subject) {
                self.denials.push(subject);
            }
        }
        Ok(request)
    }

    /// Denies a request the user did not answer, for example because the
    /// prompt could not be shown. The site may ask again.
    pub fn deny_unanswered(
        &mut self,
        id: PermissionRequestId,
    ) -> Result<&PermissionRequest, PermissionError> {
        Self::resolve(&mut self.requests, id, UserDecision::Deny)
    }

    /// Forgets the requests and the denials of a closed tab.
    pub fn close_tab(&mut self, tab_id: TabId) {
        self.requests.retain(|request| request.tab_id != tab_id);
        self.denials.retain(|denial| denial.tab_id != tab_id);
    }

    fn resolve(
        requests: &mut [PermissionRequest],
        id: PermissionRequestId,
        decision: UserDecision,
    ) -> Result<&PermissionRequest, PermissionError> {
        let request = requests
            .iter_mut()
            .find(|request| request.id == id)
            .ok_or(PermissionError::RequestNotFound)?;
        if request.status != PermissionStatus::Requested {
            return Err(PermissionError::AlreadyResolved);
        }
        request.status = match decision {
            UserDecision::Allow => PermissionStatus::Allowed,
            UserDecision::Deny => PermissionStatus::Denied,
            UserDecision::Dismiss => PermissionStatus::Dismissed,
        };
        Ok(request)
    }

    /// Record and deny a site request when no trusted prompt service is
    /// connected. This fallback never grants page authority.
    pub fn deny_without_prompt(
        &mut self,
        tab_id: TabId,
        page_url: &str,
        kind: PermissionKind,
        requested_at: u64,
    ) -> Result<PermissionRequestId, PermissionError> {
        let origin = parse_request_origin(page_url)?;
        let subject = Subject {
            tab_id,
            origin,
            kind,
        };
        let id = self.add(subject, requested_at)?;
        self.deny_unanswered(id)?;
        Ok(id)
    }

    pub fn pending(&self) -> impl Iterator<Item = &PermissionRequest> {
        self.requests
            .iter()
            .filter(|request| request.status == PermissionStatus::Requested)
    }
}

impl Default for PermissionBrokerState {
    fn default() -> Self {
        Self::new()
    }
}

pub fn parse_origin(page_url: &str) -> Result<String, PermissionError> {
    let url = Url::parse(page_url).map_err(|_| PermissionError::InvalidOrigin)?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(PermissionError::InvalidOrigin);
    }
    Ok(url.origin().ascii_serialization())
}

fn parse_request_origin(value: &str) -> Result<String, PermissionError> {
    if value == "null" {
        return Ok(value.to_owned());
    }
    parse_origin(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_requests_start_pending_and_only_explicit_decision_resolves_them() {
        let mut broker = PermissionBrokerState::new();
        let request = broker
            .request(
                TabId(4),
                "https://news.example/article",
                PermissionKind::Microphone,
                12,
            )
            .unwrap();
        assert_eq!(broker.pending().count(), 1);
        assert_eq!(broker.requests()[0].origin, "https://news.example");
        assert_eq!(broker.requests()[0].status, PermissionStatus::Requested);
        assert_eq!(
            broker
                .respond(request, UserDecision::Dismiss)
                .unwrap()
                .status,
            PermissionStatus::Dismissed
        );
        assert_eq!(broker.pending().count(), 0);
    }

    #[test]
    fn non_web_and_opaque_origins_cannot_request_site_permissions() {
        let mut broker = PermissionBrokerState::new();
        assert_eq!(
            broker.request(TabId(1), "about:blank", PermissionKind::ClipboardRead, 0),
            Err(PermissionError::InvalidOrigin)
        );
        assert_eq!(
            broker.request(TabId(1), "javascript:alert(1)", PermissionKind::Location, 0),
            Err(PermissionError::InvalidOrigin)
        );
    }

    #[test]
    fn missing_prompt_service_records_a_denial_without_granting_access() {
        let mut broker = PermissionBrokerState::new();
        let id = broker
            .deny_without_prompt(
                TabId(7),
                "https://example.test/camera",
                PermissionKind::Camera,
                42,
            )
            .unwrap();

        assert_eq!(broker.requests().len(), 1);
        assert_eq!(broker.requests()[0].id, id);
        assert_eq!(broker.requests()[0].tab_id, TabId(7));
        assert_eq!(broker.requests()[0].origin, "https://example.test");
        assert_eq!(broker.requests()[0].kind, PermissionKind::Camera);
        assert_eq!(broker.requests()[0].status, PermissionStatus::Denied);
        assert_eq!(broker.pending().count(), 0);
    }

    const SITE: &str = "https://news.example/a";
    const CAMERA: PermissionKind = PermissionKind::Camera;

    fn answer(broker: &mut PermissionBrokerState, url: &str, decision: UserDecision) {
        let id = broker.request(TabId(1), url, CAMERA, 0).unwrap();
        broker.respond(id, decision).unwrap();
    }

    #[test]
    fn answered_requests_make_room_and_the_oldest_goes_first() {
        let mut broker = PermissionBrokerState::new();
        for _ in 0..MAX_PERMISSION_REQUESTS * 2 {
            answer(&mut broker, SITE, UserDecision::Dismiss);
        }
        assert_eq!(broker.requests().len(), MAX_PERMISSION_REQUESTS);
        let ids: Vec<_> = broker
            .requests()
            .iter()
            .map(|request| request.id.0)
            .collect();
        let first = MAX_PERMISSION_REQUESTS as u64 + 1;
        assert!(ids
            .into_iter()
            .eq(first..first + MAX_PERMISSION_REQUESTS as u64));
        // Nothing was granted on the way.
        assert!(broker
            .requests()
            .iter()
            .all(|request| request.status == PermissionStatus::Dismissed));
    }

    #[test]
    fn an_open_request_is_never_replaced() {
        let mut broker = PermissionBrokerState::new();
        let open = broker.request(TabId(1), SITE, CAMERA, 0).unwrap();
        for _ in 0..MAX_PERMISSION_REQUESTS * 2 {
            answer(&mut broker, SITE, UserDecision::Allow);
        }
        assert_eq!(broker.pending().next().unwrap().id, open);
        broker.respond(open, UserDecision::Dismiss).unwrap();

        let mut full = PermissionBrokerState::new();
        for _ in 0..MAX_PERMISSION_REQUESTS {
            full.request(TabId(1), SITE, CAMERA, 0).unwrap();
        }
        let before = full.clone();
        assert_eq!(
            full.request(TabId(1), SITE, CAMERA, 0),
            Err(PermissionError::CapacityReached)
        );
        assert_eq!(full, before);
    }

    #[test]
    fn a_denial_by_the_user_holds_for_that_tab_site_and_kind_only() {
        let mut broker = PermissionBrokerState::new();
        answer(&mut broker, SITE, UserDecision::Deny);
        let before = broker.clone();
        for url in [
            SITE,
            "https://news.example/other?q=1",
            "https://news.example:443/",
        ] {
            assert_eq!(
                broker.request(TabId(1), url, CAMERA, 1),
                Err(PermissionError::DeniedEarlier)
            );
        }
        assert_eq!(broker, before);
        for (tab, url, kind) in [
            (TabId(2), SITE, CAMERA),
            (TabId(1), "https://other.example/", CAMERA),
            (TabId(1), "http://news.example/", CAMERA),
            (TabId(1), "https://news.example:8443/", CAMERA),
            (TabId(1), "null", CAMERA),
            (TabId(1), SITE, PermissionKind::Microphone),
        ] {
            assert!(broker.request(tab, url, kind, 1).is_ok(), "{tab:?} {url}");
        }
    }

    #[test]
    fn a_denial_outlives_its_record() {
        let mut broker = PermissionBrokerState::new();
        answer(&mut broker, SITE, UserDecision::Deny);
        for _ in 0..MAX_PERMISSION_REQUESTS {
            answer(&mut broker, "https://other.example/", UserDecision::Allow);
        }
        assert!(broker
            .requests()
            .iter()
            .all(|request| request.status == PermissionStatus::Allowed));
        assert_eq!(
            broker.request(TabId(1), SITE, CAMERA, 1),
            Err(PermissionError::DeniedEarlier)
        );
    }

    #[test]
    fn only_a_denial_by_the_user_is_remembered() {
        let mut broker = PermissionBrokerState::new();
        answer(&mut broker, SITE, UserDecision::Allow);
        answer(&mut broker, SITE, UserDecision::Dismiss);
        broker
            .deny_without_prompt(TabId(1), SITE, CAMERA, 0)
            .unwrap();
        let id = broker.request(TabId(1), SITE, CAMERA, 0).unwrap();
        assert_eq!(
            broker.deny_unanswered(id).unwrap().status,
            PermissionStatus::Denied
        );
        assert_eq!(
            broker.deny_unanswered(id),
            Err(PermissionError::AlreadyResolved)
        );
        // An earlier grant does not answer the next request either.
        let id = broker.request(TabId(1), SITE, CAMERA, 0).unwrap();
        assert_eq!(broker.pending().next().unwrap().id, id);
    }

    #[test]
    fn closing_a_tab_forgets_its_requests_and_denials_only() {
        let mut broker = PermissionBrokerState::new();
        answer(&mut broker, SITE, UserDecision::Deny);
        let open = broker.request(TabId(1), "null", CAMERA, 0).unwrap();
        let other = broker.request(TabId(2), SITE, CAMERA, 0).unwrap();
        broker.respond(other, UserDecision::Deny).unwrap();

        broker.close_tab(TabId(1));
        assert_eq!(broker.requests().len(), 1);
        assert_eq!(
            broker.respond(open, UserDecision::Allow),
            Err(PermissionError::RequestNotFound)
        );
        assert!(broker.request(TabId(1), SITE, CAMERA, 0).is_ok());
        assert_eq!(
            broker.request(TabId(2), SITE, CAMERA, 0),
            Err(PermissionError::DeniedEarlier)
        );
    }

    fn site(index: usize) -> String {
        format!("https://s{index}.example/")
    }

    #[test]
    fn a_tab_full_of_denials_keeps_them_all_and_asks_nothing_new() {
        let mut broker = PermissionBrokerState::new();
        for index in 0..MAX_REMEMBERED_DENIALS {
            answer(&mut broker, &site(index), UserDecision::Deny);
        }
        let before = broker.clone();
        for index in 0..MAX_REMEMBERED_DENIALS {
            assert_eq!(
                broker.request(TabId(1), &site(index), CAMERA, 0),
                Err(PermissionError::DeniedEarlier),
                "{index}"
            );
        }
        for url in [SITE, "null"] {
            assert_eq!(
                broker.request(TabId(1), url, CAMERA, 0),
                Err(PermissionError::TooManyDenials)
            );
        }
        assert_eq!(broker, before);

        // Another tab still asks, and closing the full one starts it afresh.
        assert!(broker.request(TabId(2), &site(0), CAMERA, 0).is_ok());
        broker.close_tab(TabId(1));
        for url in [SITE, &site(0)] {
            assert!(broker.request(TabId(1), url, CAMERA, 0).is_ok(), "{url}");
        }
    }

    #[test]
    fn a_tab_asks_until_its_denials_are_full() {
        let mut broker = PermissionBrokerState::new();
        for index in 1..MAX_REMEMBERED_DENIALS {
            answer(&mut broker, &site(index), UserDecision::Deny);
        }
        // Neither these answers nor another tab's denial use up the last place.
        answer(&mut broker, SITE, UserDecision::Allow);
        answer(&mut broker, SITE, UserDecision::Dismiss);
        let other = broker.request(TabId(2), SITE, CAMERA, 0).unwrap();
        broker.respond(other, UserDecision::Deny).unwrap();
        assert!(broker.request(TabId(1), SITE, CAMERA, 0).is_ok());
    }

    #[test]
    fn prompts_open_before_the_denials_were_full_can_still_be_answered() {
        let mut broker = PermissionBrokerState::new();
        let [denied, allowed] = ["https://x.example/", "https://y.example/"]
            .map(|url| broker.request(TabId(1), url, CAMERA, 0).unwrap());
        for index in 0..MAX_REMEMBERED_DENIALS {
            answer(&mut broker, &site(index), UserDecision::Deny);
        }
        assert_eq!(broker.pending().count(), 2);
        broker.respond(denied, UserDecision::Deny).unwrap();
        let request = broker.respond(allowed, UserDecision::Allow).unwrap();
        assert_eq!(request.status, PermissionStatus::Allowed);
        for url in ["https://x.example/", &site(0)] {
            assert_eq!(
                broker.request(TabId(1), url, CAMERA, 0),
                Err(PermissionError::DeniedEarlier),
                "{url}"
            );
        }
    }

    #[test]
    fn opaque_origin_is_recorded_as_opaque_instead_of_using_top_level_site() {
        let mut broker = PermissionBrokerState::new();
        let id = broker
            .deny_without_prompt(TabId(9), "null", PermissionKind::Camera, 43)
            .unwrap();

        let request = broker
            .requests()
            .iter()
            .find(|request| request.id == id)
            .expect("opaque-origin request is retained");
        assert_eq!(request.origin, "null");
        assert_eq!(request.status, PermissionStatus::Denied);
    }
}
