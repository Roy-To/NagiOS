//! The channel between the Home app and its PID 1 owner.
//!
//! Home asks for the apps it may show, searches files and notes, and names the
//! app the user chose. The messages carry no user, profile, Session or path:
//! the owner binds the channel to one child and one Session and decides those
//! itself. The contract is `docs/architecture/home-owner-channel-0.2-design.md`.
//!
//! A frame is a big-endian `u32` length and one JSON object. [`HomeEnd`] and
//! [`OwnerEnd`] hold the order of the messages, not the stream: whoever owns
//! the stream closes it after any error that ends the channel. This crate
//! checks form only. Whether an app is installed, startable or permitted, and
//! what a search may find, is the owner's decision.
//!
//! Requests are answered in the order they were sent. Only a search may be
//! overtaken: Home may send its next request before the answer, and the owner
//! then stops the search and says so with [`OwnerEnd::supersede`].

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeSet, VecDeque};
use std::io::{self, ErrorKind, Read, Write};
use std::num::NonZeroU64;

/// The version of the app and search operations. There is no negotiation.
pub const VERSION: u32 = 1;
const ACTIVITY_VERSION: u32 = 2;
const RESOURCE_OPEN_VERSION: u32 = 3;
const LOCAL_AI_VERSION: u32 = 4;
/// The largest frame, including its four-byte length.
pub const MAX_FRAME_BYTES: usize = 64 * 1024;
/// The package inventory holds no more than this.
pub const MAX_APPS: usize = 8;
pub const MAX_APP_ID_BYTES: usize = 64;
pub const MAX_APP_NAME_BYTES: usize = 64;
pub const MAX_SEARCH_TEXT_BYTES: usize = 256;
pub const MAX_LOCAL_AI_PROMPT_BYTES: usize = 1024;
pub const MAX_LOCAL_AI_ANSWER_BYTES: usize = 16 * 1024;
pub const MAX_ITEMS_PER_TARGET: usize = 40;
pub const MAX_OBJECT_ID_BYTES: usize = 64;
/// The limit of a title and of a location. See [`cut_text`].
pub const MAX_FOUND_TEXT_BYTES: usize = 256;

/// What Home asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HomeOperation {
    LocalAi(LocalAiOperation),
    ListApps,
    OpenApp {
        id: String,
    },
    LatestActivity,
    OpenActivity {
        event_id: u64,
    },
    OpenSearchObject {
        target: SearchTarget,
        object_id: String,
    },
    Search {
        text: String,
        targets: Vec<SearchTarget>,
    },
}

/// The owner's answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HomeResult {
    LocalAi(LocalAiResult),
    Apps {
        apps: Vec<HomeApp>,
    },
    /// The list could not be read. This is not an empty list.
    AppsUnavailable,
    /// A visible Notes edit, with no title or resource ID on this channel.
    LatestNotesEdit {
        event_id: u64,
    },
    NoActivity,
    ActivityUnavailable,
    /// The owner will start the app once Home has exited. It ends the channel.
    OpenAccepted,
    OpenRefused,
    Found {
        /// Best first.
        items: Vec<FoundItem>,
        /// The targets that gave no candidates, for whatever reason.
        unavailable: Vec<SearchTarget>,
    },
}

/// An attempt number correlates one Home child’s request. The owner must
/// revalidate that child and its Session independently of this value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum LocalAiOperation {
    Start { prompt: String },
    Poll { attempt: NonZeroU64 },
    Cancel { attempt: NonZeroU64 },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum LocalAiResult {
    Accepted { attempt: NonZeroU64 },
    Pending { attempt: NonZeroU64 },
    Answer { attempt: NonZeroU64, text: String },
    Failed { attempt: NonZeroU64 },
    Cancelled { attempt: NonZeroU64 },
    Busy,
    Unavailable,
}

/// What a search looks through. Another target needs another version.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchTarget {
    Files,
    Notes,
}

impl SearchTarget {
    /// The application that owns the resources of this target in version 1.
    pub const fn owner_app_id(self) -> &'static str {
        match self {
            Self::Files => "org.nagi.files",
            Self::Notes => "org.nagi.notes",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FoundKind {
    File,
    Folder,
    Note,
}

impl FoundKind {
    pub fn target(self) -> SearchTarget {
        match self {
            Self::File | Self::Folder => SearchTarget::Files,
            Self::Note => SearchTarget::Notes,
        }
    }
}

/// One thing that a search found. The title and the location may hold any
/// character, control characters included.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FoundItem {
    /// Only the owner knows what this names. It has the characters of an ID.
    pub object_id: String,
    pub kind: FoundKind,
    pub title: String,
    pub title_cut: bool,
    pub location: String,
    pub location_cut: bool,
    /// `None` when it is not known. It is `null` on the wire, never left out.
    #[serde(deserialize_with = "Option::deserialize")]
    pub modified_unix_seconds: Option<u64>,
    /// Must name the application that owns this kind of resource.
    pub app_id: String,
}

/// Shorten a title or location to what an item may hold, between characters.
/// The flag says whether anything was cut.
pub fn cut_text(text: &str) -> (String, bool) {
    let mut end = text.len().min(MAX_FOUND_TEXT_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_owned(), end < text.len())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HomeApp {
    pub id: String,
    pub name: String,
}

impl HomeApp {
    /// Name an app from its manifest. Manifests may hold names that cannot be
    /// shown; those apps are listed under their ID.
    pub fn from_manifest(id: &str, name: &[u8]) -> Self {
        let name = std::str::from_utf8(name)
            .ok()
            .filter(|name| is_app_name(name))
            .unwrap_or(id);
        Self {
            id: id.to_owned(),
            name: name.to_owned(),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum WireRequest {
    LocalAi {
        version: u32,
        request_id: u64,
        action: LocalAiOperation,
    },
    ListApps {
        version: u32,
        request_id: u64,
    },
    OpenApp {
        version: u32,
        request_id: u64,
        id: String,
    },
    LatestActivity {
        version: u32,
        request_id: u64,
    },
    OpenActivity {
        version: u32,
        request_id: u64,
        event_id: u64,
    },
    OpenSearchObject {
        version: u32,
        request_id: u64,
        target: SearchTarget,
        object_id: String,
    },
    Search {
        version: u32,
        request_id: u64,
        text: String,
        targets: Vec<SearchTarget>,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case", deny_unknown_fields)]
enum WireReply {
    LocalAi {
        version: u32,
        request_id: u64,
        answer: LocalAiResult,
    },
    Apps {
        version: u32,
        request_id: u64,
        apps: Vec<HomeApp>,
    },
    AppsUnavailable {
        version: u32,
        request_id: u64,
    },
    LatestNotesEdit {
        version: u32,
        request_id: u64,
        event_id: u64,
    },
    NoActivity {
        version: u32,
        request_id: u64,
    },
    ActivityUnavailable {
        version: u32,
        request_id: u64,
    },
    OpenAccepted {
        version: u32,
        request_id: u64,
    },
    OpenRefused {
        version: u32,
        request_id: u64,
    },
    Found {
        version: u32,
        request_id: u64,
        items: Vec<FoundItem>,
        unavailable: Vec<SearchTarget>,
    },
    Superseded {
        version: u32,
        request_id: u64,
    },
}

/// Home's side.
#[derive(Debug, Default)]
pub struct HomeEnd {
    last_request_id: u64,
    /// Oldest first. All but the last are searches that were overtaken.
    unanswered: VecDeque<(u64, HomeOperation)>,
    closed: bool,
}

impl HomeEnd {
    pub fn new() -> Self {
        Self::default()
    }

    /// Send `operation` and wait for its answer.
    ///
    /// `InvalidInput` means that nothing was sent and the channel goes on. Any
    /// other error ends the channel, as does [`HomeResult::OpenAccepted`];
    /// later calls send nothing and return `NotConnected`.
    pub fn call(
        &mut self,
        stream: &mut (impl Read + Write),
        operation: &HomeOperation,
    ) -> io::Result<HomeResult> {
        self.send(stream, operation)?;
        loop {
            if let Some(result) = self.receive(stream)? {
                return Ok(result);
            }
        }
    }

    /// Send `operation` without waiting. Read its answer with
    /// [`Self::receive`]. Errors are those of [`Self::call`].
    ///
    /// Only a search may still be unanswered; this request overtakes it.
    pub fn send(&mut self, writer: &mut impl Write, operation: &HomeOperation) -> io::Result<()> {
        ensure_open(self.closed)?;
        check_operation(operation).map_err(|_| misuse())?;
        if let Some((_, last)) = self.unanswered.back() {
            may_overtake(last).map_err(|_| misuse())?;
        }
        let request_id = self.last_request_id.checked_add(1).ok_or_else(misuse)?;
        let frame = encode_frame(&match operation {
            HomeOperation::LocalAi(action) => WireRequest::LocalAi {
                version: LOCAL_AI_VERSION,
                request_id,
                action: action.clone(),
            },
            HomeOperation::ListApps => WireRequest::ListApps {
                version: VERSION,
                request_id,
            },
            HomeOperation::OpenApp { id } => WireRequest::OpenApp {
                version: VERSION,
                request_id,
                id: id.clone(),
            },
            HomeOperation::LatestActivity => WireRequest::LatestActivity {
                version: ACTIVITY_VERSION,
                request_id,
            },
            HomeOperation::OpenActivity { event_id } => WireRequest::OpenActivity {
                version: ACTIVITY_VERSION,
                request_id,
                event_id: *event_id,
            },
            HomeOperation::OpenSearchObject { target, object_id } => {
                WireRequest::OpenSearchObject {
                    version: RESOURCE_OPEN_VERSION,
                    request_id,
                    target: *target,
                    object_id: object_id.clone(),
                }
            }
            HomeOperation::Search { text, targets } => WireRequest::Search {
                version: VERSION,
                request_id,
                text: text.clone(),
                targets: targets.clone(),
            },
        })?;

        self.closed = true;
        send(writer, &frame)?;
        self.closed = false;
        self.last_request_id = request_id;
        self.unanswered.push_back((request_id, operation.clone()));
        Ok(())
    }

    /// Read one answer, waiting for it if necessary.
    ///
    /// `None` is the answer to a search that a later request has overtaken;
    /// there is nothing to show for it. `InvalidInput` means that no request is
    /// unanswered; nothing was read. Any other error ends the channel, as does
    /// [`HomeResult::OpenAccepted`].
    pub fn receive(&mut self, reader: &mut impl Read) -> io::Result<Option<HomeResult>> {
        ensure_open(self.closed)?;
        let (request_id, operation) = self.unanswered.pop_front().ok_or_else(misuse)?;
        let overtaken = !self.unanswered.is_empty();
        self.closed = true;
        let result = match read_reply(reader, request_id, request_version(&operation))? {
            Reply::Superseded => {
                check(overtaken)?;
                None
            }
            Reply::Result(result) => {
                check(answers(&operation, &result))?;
                Some(result)
            }
        };
        self.closed = result == Some(HomeResult::OpenAccepted);
        Ok(result.filter(|_| !overtaken))
    }
}

/// PID 1's side: it answers each request once, in kind and in order.
///
/// To notice a request that overtakes a running search, the owner calls
/// [`Self::receive`] whenever the stream has something to read, not only after
/// an answer. The search itself runs elsewhere.
#[derive(Debug, Default)]
pub struct OwnerEnd {
    last_request_id: u64,
    /// The newest request, until it is answered.
    unanswered: Option<HomeOperation>,
    /// The search that the newest request overtook, until it is answered.
    overtaken: Option<u64>,
    /// The resource IDs actually written in the last search reply, without display text.
    returned_resources: Vec<(SearchTarget, String)>,
    closed: bool,
}

impl OwnerEnd {
    pub fn new() -> Self {
        Self::default()
    }

    /// Read the next request.
    ///
    /// If a search is unanswered, the new request overtakes it: tell the
    /// search to stop, drop what it still returns, and call
    /// [`Self::supersede`]. Do not start the new request before the old search
    /// has stopped. A request that overtakes anything else breaks the contract.
    ///
    /// `InvalidInput` means that an overtaken search has no answer yet; nothing
    /// was read. Any other error ends the channel without an answer.
    pub fn receive(&mut self, reader: &mut impl Read) -> io::Result<HomeOperation> {
        ensure_open(self.closed)?;
        if self.overtaken.is_some() {
            return Err(misuse());
        }
        self.closed = true;
        let (request_id, operation) = read_request(reader)?;
        check(request_id > self.last_request_id)?;
        if let Some(unanswered) = &self.unanswered {
            may_overtake(unanswered)?;
            self.overtaken = Some(self.last_request_id);
        }
        self.closed = false;
        self.last_request_id = request_id;
        if matches!(operation, HomeOperation::Search { .. }) {
            self.returned_resources.clear();
        }
        self.unanswered = Some(operation.clone());
        Ok(operation)
    }

    /// The outstanding resource selection, if this channel returned it in its
    /// last search reply. The owner still checks current Session, permission
    /// and resource identity before it performs any open operation.
    pub fn returned_resource_selection(&self) -> Option<(SearchTarget, &str)> {
        if self.closed || self.overtaken.is_some() {
            return None;
        }
        let HomeOperation::OpenSearchObject { target, object_id } = self.unanswered.as_ref()?
        else {
            return None;
        };
        self.returned_resources
            .iter()
            .any(|(sent_target, sent_id)| sent_target == target && sent_id == object_id)
            .then_some((*target, object_id.as_str()))
    }

    /// Tell Home that the last request overtook the search before it.
    ///
    /// `InvalidInput` means that no overtaken search is unanswered; nothing was
    /// written. Any other error ends the channel.
    pub fn supersede(&mut self, writer: &mut impl Write) -> io::Result<()> {
        ensure_open(self.closed)?;
        let request_id = self.overtaken.ok_or_else(misuse)?;
        let frame = encode_frame(&WireReply::Superseded {
            version: VERSION,
            request_id,
        })?;
        self.closed = true;
        send(writer, &frame)?;
        self.closed = false;
        self.overtaken = None;
        Ok(())
    }

    /// Answer the request that [`Self::receive`] returned last.
    ///
    /// The last items of a search are left out if the answer would not fit in
    /// a frame.
    ///
    /// `InvalidInput` means that `result` does not fit the request, or that an
    /// overtaken search has no answer yet; nothing was written and the request
    /// still needs an answer. Any other error ends the channel, as does
    /// [`HomeResult::OpenAccepted`].
    pub fn reply(&mut self, writer: &mut impl Write, result: &HomeResult) -> io::Result<()> {
        ensure_open(self.closed)?;
        let operation = self.unanswered.as_ref().ok_or_else(misuse)?;
        if self.overtaken.is_some() || !answers(operation, result) {
            return Err(misuse());
        }
        if matches!(operation, HomeOperation::OpenSearchObject { .. })
            && matches!(result, HomeResult::OpenAccepted)
            && self.returned_resource_selection().is_none()
        {
            return Err(misuse());
        }
        check_result(result).map_err(|_| misuse())?;
        let (version, request_id) = (request_version(operation), self.last_request_id);
        let mut returned = None;
        let frame = match result {
            HomeResult::LocalAi(answer) => encode_frame(&WireReply::LocalAi {
                version,
                request_id,
                answer: answer.clone(),
            }),
            HomeResult::Apps { apps } => encode_frame(&WireReply::Apps {
                version,
                request_id,
                apps: apps.clone(),
            }),
            HomeResult::AppsUnavailable => encode_frame(&WireReply::AppsUnavailable {
                version,
                request_id,
            }),
            HomeResult::LatestNotesEdit { event_id } => encode_frame(&WireReply::LatestNotesEdit {
                version,
                request_id,
                event_id: *event_id,
            }),
            HomeResult::NoActivity => encode_frame(&WireReply::NoActivity {
                version,
                request_id,
            }),
            HomeResult::ActivityUnavailable => encode_frame(&WireReply::ActivityUnavailable {
                version,
                request_id,
            }),
            HomeResult::OpenAccepted => encode_frame(&WireReply::OpenAccepted {
                version,
                request_id,
            }),
            HomeResult::OpenRefused => encode_frame(&WireReply::OpenRefused {
                version,
                request_id,
            }),
            HomeResult::Found { items, unavailable } => {
                let (frame, count) = encode_found(request_id, items, unavailable)?;
                returned = Some(&items[..count]);
                Ok(frame)
            }
        }?;

        self.closed = true;
        self.unanswered = None;
        send(writer, &frame)?;
        if let Some(items) = returned {
            self.returned_resources = items
                .iter()
                .map(|item| (item.kind.target(), item.object_id.clone()))
                .collect();
        }
        self.closed = *result == HomeResult::OpenAccepted;
        Ok(())
    }
}

/// Whether another request may follow `unanswered` before its answer.
fn may_overtake(unanswered: &HomeOperation) -> io::Result<()> {
    check(matches!(unanswered, HomeOperation::Search { .. }))
}

fn answers(operation: &HomeOperation, result: &HomeResult) -> bool {
    match operation {
        HomeOperation::LocalAi(action) => {
            let HomeResult::LocalAi(answer) = result else {
                return false;
            };
            match (action, answer) {
                (_, LocalAiResult::Unavailable) => true,
                (
                    LocalAiOperation::Start { .. },
                    LocalAiResult::Accepted { .. } | LocalAiResult::Busy,
                ) => true,
                (
                    LocalAiOperation::Poll { attempt },
                    LocalAiResult::Pending { attempt: returned }
                    | LocalAiResult::Answer {
                        attempt: returned, ..
                    }
                    | LocalAiResult::Failed { attempt: returned },
                )
                | (
                    LocalAiOperation::Cancel { attempt },
                    LocalAiResult::Cancelled { attempt: returned },
                ) => attempt == returned,
                _ => false,
            }
        }
        HomeOperation::ListApps => {
            matches!(
                result,
                HomeResult::Apps { .. } | HomeResult::AppsUnavailable
            )
        }
        HomeOperation::LatestActivity => matches!(
            result,
            HomeResult::LatestNotesEdit { .. }
                | HomeResult::NoActivity
                | HomeResult::ActivityUnavailable
        ),
        HomeOperation::OpenApp { .. }
        | HomeOperation::OpenActivity { .. }
        | HomeOperation::OpenSearchObject { .. } => {
            matches!(result, HomeResult::OpenAccepted | HomeResult::OpenRefused)
        }
        HomeOperation::Search { targets, .. } => {
            let HomeResult::Found { items, unavailable } = result else {
                return false;
            };
            unavailable.iter().all(|target| targets.contains(target))
                && items
                    .iter()
                    .all(|item| targets.contains(&item.kind.target()))
        }
    }
}

fn read_request(reader: &mut impl Read) -> io::Result<(u64, HomeOperation)> {
    let (version, request_id, operation) = match read_message(reader)? {
        WireRequest::LocalAi {
            version,
            request_id,
            action,
        } => (version, request_id, HomeOperation::LocalAi(action)),
        WireRequest::ListApps {
            version,
            request_id,
        } => (version, request_id, HomeOperation::ListApps),
        WireRequest::OpenApp {
            version,
            request_id,
            id,
        } => (version, request_id, HomeOperation::OpenApp { id }),
        WireRequest::LatestActivity {
            version,
            request_id,
        } => (version, request_id, HomeOperation::LatestActivity),
        WireRequest::OpenActivity {
            version,
            request_id,
            event_id,
        } => (
            version,
            request_id,
            HomeOperation::OpenActivity { event_id },
        ),
        WireRequest::OpenSearchObject {
            version,
            request_id,
            target,
            object_id,
        } => (
            version,
            request_id,
            HomeOperation::OpenSearchObject { target, object_id },
        ),
        WireRequest::Search {
            version,
            request_id,
            text,
            targets,
        } => (version, request_id, HomeOperation::Search { text, targets }),
    };
    check(version == request_version(&operation))?;
    check_operation(&operation)?;
    Ok((request_id, operation))
}

enum Reply {
    Result(HomeResult),
    Superseded,
}

fn read_reply(
    reader: &mut impl Read,
    expected_request_id: u64,
    expected_version: u32,
) -> io::Result<Reply> {
    let (version, request_id, result) = match read_message(reader)? {
        WireReply::LocalAi {
            version,
            request_id,
            answer,
        } => (version, request_id, HomeResult::LocalAi(answer)),
        WireReply::Apps {
            version,
            request_id,
            apps,
        } => (version, request_id, HomeResult::Apps { apps }),
        WireReply::AppsUnavailable {
            version,
            request_id,
        } => (version, request_id, HomeResult::AppsUnavailable),
        WireReply::LatestNotesEdit {
            version,
            request_id,
            event_id,
        } => (
            version,
            request_id,
            HomeResult::LatestNotesEdit { event_id },
        ),
        WireReply::NoActivity {
            version,
            request_id,
        } => (version, request_id, HomeResult::NoActivity),
        WireReply::ActivityUnavailable {
            version,
            request_id,
        } => (version, request_id, HomeResult::ActivityUnavailable),
        WireReply::OpenAccepted {
            version,
            request_id,
        } => (version, request_id, HomeResult::OpenAccepted),
        WireReply::OpenRefused {
            version,
            request_id,
        } => (version, request_id, HomeResult::OpenRefused),
        WireReply::Found {
            version,
            request_id,
            items,
            unavailable,
        } => (
            version,
            request_id,
            HomeResult::Found { items, unavailable },
        ),
        WireReply::Superseded {
            version,
            request_id,
        } => {
            check(version == VERSION)?;
            check(request_id == expected_request_id)?;
            return Ok(Reply::Superseded);
        }
    };
    check(version == expected_version)?;
    check(request_id == expected_request_id)?;
    check_result(&result)?;
    Ok(Reply::Result(result))
}

fn request_version(operation: &HomeOperation) -> u32 {
    match operation {
        HomeOperation::LatestActivity | HomeOperation::OpenActivity { .. } => ACTIVITY_VERSION,
        HomeOperation::OpenSearchObject { .. } => RESOURCE_OPEN_VERSION,
        HomeOperation::LocalAi(_) => LOCAL_AI_VERSION,
        _ => VERSION,
    }
}

fn check_operation(operation: &HomeOperation) -> io::Result<()> {
    match operation {
        HomeOperation::LocalAi(LocalAiOperation::Start { prompt }) => {
            check(is_local_ai_text(prompt, MAX_LOCAL_AI_PROMPT_BYTES))
        }
        HomeOperation::LocalAi(_) | HomeOperation::ListApps | HomeOperation::LatestActivity => {
            Ok(())
        }
        HomeOperation::OpenApp { id } => check(is_app_id(id)),
        HomeOperation::OpenActivity { event_id } => check((1..u64::MAX).contains(event_id)),
        HomeOperation::OpenSearchObject { object_id, .. } => {
            check(is_id(object_id, MAX_OBJECT_ID_BYTES))
        }
        HomeOperation::Search { text, targets } => check(
            (1..=MAX_SEARCH_TEXT_BYTES).contains(&text.len())
                && !targets.is_empty()
                && all_different(targets),
        ),
    }
}

fn check_result(result: &HomeResult) -> io::Result<()> {
    match result {
        HomeResult::LocalAi(LocalAiResult::Answer { text, .. }) => {
            check(is_local_ai_text(text, MAX_LOCAL_AI_ANSWER_BYTES))
        }
        HomeResult::LocalAi(_) => Ok(()),
        HomeResult::Apps { apps } => {
            let mut ids = BTreeSet::new();
            check(
                apps.len() <= MAX_APPS
                    && apps.iter().all(|app| {
                        is_app_id(&app.id) && is_app_name(&app.name) && ids.insert(&app.id)
                    }),
            )
        }
        HomeResult::Found { items, unavailable } => {
            let count = |target| {
                items
                    .iter()
                    .filter(|item| item.kind.target() == target)
                    .count()
            };
            check(
                items.iter().all(is_found_item)
                    && [SearchTarget::Files, SearchTarget::Notes]
                        .into_iter()
                        .all(|target| count(target) <= MAX_ITEMS_PER_TARGET)
                    && all_different(unavailable)
                    && unavailable.iter().all(|target| count(*target) == 0),
            )
        }
        HomeResult::LatestNotesEdit { event_id } => check((1..u64::MAX).contains(event_id)),
        HomeResult::AppsUnavailable
        | HomeResult::NoActivity
        | HomeResult::ActivityUnavailable
        | HomeResult::OpenAccepted
        | HomeResult::OpenRefused => Ok(()),
    }
}

// These control characters have short JSON escapes. A valid maximum-length
// answer therefore fits the existing 64 KiB frame even when every byte escapes.
fn is_local_ai_text(text: &str, max: usize) -> bool {
    text.len() <= max
        && !text.trim().is_empty()
        && text
            .chars()
            .all(|ch| !ch.is_control() || matches!(ch, '\t' | '\n' | '\r'))
}

fn is_found_item(item: &FoundItem) -> bool {
    is_id(&item.object_id, MAX_OBJECT_ID_BYTES)
        && item.title.len() <= MAX_FOUND_TEXT_BYTES
        && item.location.len() <= MAX_FOUND_TEXT_BYTES
        && item.app_id == item.kind.target().owner_app_id()
}

fn all_different(targets: &[SearchTarget]) -> bool {
    let mut seen = BTreeSet::new();
    targets.iter().all(|target| seen.insert(target))
}

/// The length that a package manifest allows in an ID.
fn is_app_id(id: &str) -> bool {
    is_id(id, MAX_APP_ID_BYTES)
}

/// The characters that a package manifest allows in an ID.
fn is_id(id: &str, max_bytes: usize) -> bool {
    (1..=max_bytes).contains(&id.len())
        && id
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-' | b'_'))
}

fn is_app_name(name: &str) -> bool {
    name.len() <= MAX_APP_NAME_BYTES
        && !name.trim().is_empty()
        && !name.chars().any(char::is_control)
}

fn encode_frame(message: &impl Serialize) -> io::Result<Vec<u8>> {
    let body = serde_json::to_vec(message).map_err(|_| misuse())?;
    if body.len() + 4 > MAX_FRAME_BYTES {
        return Err(misuse());
    }
    let mut frame = Vec::with_capacity(body.len() + 4);
    frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
    frame.extend_from_slice(&body);
    Ok(frame)
}

/// The items that fit, from the front.
fn encode_found(
    request_id: u64,
    items: &[FoundItem],
    unavailable: &[SearchTarget],
) -> io::Result<(Vec<u8>, usize)> {
    let message = |items: &[FoundItem]| WireReply::Found {
        version: VERSION,
        request_id,
        items: items.to_vec(),
        unavailable: unavailable.to_vec(),
    };
    let mut size = encode_frame(&message(&[]))?.len();
    let mut fitting = 0;
    for item in items {
        let separator = usize::from(fitting > 0);
        size += separator + serde_json::to_vec(item).map_err(|_| misuse())?.len();
        if size > MAX_FRAME_BYTES {
            break;
        }
        fitting += 1;
    }
    Ok((encode_frame(&message(&items[..fitting]))?, fitting))
}

/// The peer answers only what has left this side, so a buffer is emptied too.
fn send(writer: &mut impl Write, frame: &[u8]) -> io::Result<()> {
    writer
        .write_all(frame)
        .and_then(|()| writer.flush())
        .map_err(stream_error)
}

fn read_message<T: DeserializeOwned>(reader: &mut impl Read) -> io::Result<T> {
    let mut header = [0; 4];
    reader.read_exact(&mut header).map_err(stream_error)?;
    let length = u32::from_be_bytes(header) as usize;
    check((1..=MAX_FRAME_BYTES - header.len()).contains(&length))?;
    let mut body = vec![0; length];
    reader.read_exact(&mut body).map_err(stream_error)?;

    // Serde also reads a struct from a JSON array and a name such as "files"
    // from an object with that key, so the shape is checked
    // first. The typed pass reads the bytes again, not this value, because a
    // `Value` silently keeps the last of two equal keys.
    let shape: Value = serde_json::from_slice(&body).map_err(|_| violation())?;
    check(shape.is_object())?;
    for name in ["action", "answer"] {
        check(shape.get(name).is_none_or(Value::is_object))?;
    }
    let each = |name: &str, valid: fn(&Value) -> bool| {
        let elements = shape.get(name).and_then(Value::as_array);
        check(elements.is_none_or(|elements| elements.iter().all(valid)))
    };
    each("apps", Value::is_object)?;
    each("items", |item| {
        item.is_object() && item.get("kind").is_some_and(Value::is_string)
    })?;
    each("targets", Value::is_string)?;
    each("unavailable", Value::is_string)?;
    serde_json::from_slice(&body).map_err(|_| violation())
}

fn check(valid: bool) -> io::Result<()> {
    valid.then_some(()).ok_or_else(violation)
}

fn ensure_open(closed: bool) -> io::Result<()> {
    if closed {
        return Err(io::Error::new(
            ErrorKind::NotConnected,
            "the Home owner channel has ended",
        ));
    }
    Ok(())
}

/// `InvalidInput` promises that the channel goes on, which no stream error does.
fn stream_error(error: io::Error) -> io::Error {
    match error.kind() {
        ErrorKind::InvalidInput => io::Error::other(error),
        _ => error,
    }
}

/// The other side broke the contract.
fn violation() -> io::Error {
    io::Error::new(ErrorKind::InvalidData, "invalid Home owner frame")
}

/// This side asked for something the contract does not allow.
fn misuse() -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, "invalid use of the Home channel")
}
