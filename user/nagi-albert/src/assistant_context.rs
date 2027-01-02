//! Albert's side of the public Browser Context API (M23).
//!
//! Only the OS assistant (Nagi Bar) may ask for the current page, and only
//! after the user enabled page sharing for it. Page data leaves Albert as an
//! untrusted snapshot; `nagi-ai` wraps it as untrusted context.

use nagi_ai::{
    BrowserContextApiError, BrowserContextRequest, BrowserPageSnapshot, CallerIdentity,
    MAX_BROWSER_SELECTED_TEXT_BYTES, MAX_BROWSER_TITLE_BYTES, MAX_BROWSER_URL_BYTES,
    MAX_BROWSER_VISIBLE_TEXT_BYTES,
};
use nagi_model::AppId;
use url::Url;

use crate::navigation::NEW_TAB_URL;

/// Logical identity of the Nagi Bar assistant.
pub const NAGI_BAR_APP_ID: AppId = AppId::from_identifier(b"org.nagi.bar");

/// User-controlled permission for the assistant to read the current page.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ContextSharingPolicy {
    enabled: bool,
}

impl ContextSharingPolicy {
    /// Sharing starts disabled.
    pub const fn disabled() -> Self {
        Self { enabled: false }
    }

    /// Called only from Albert's trusted settings or chrome UI.
    pub fn enable_by_user(&mut self) {
        self.enabled = true;
    }

    pub fn disable_by_user(&mut self) {
        self.enabled = false;
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Whether `caller` may receive the current page.
    pub fn check(&self, caller: CallerIdentity) -> Result<(), BrowserContextApiError> {
        if self.enabled && caller.app_id == NAGI_BAR_APP_ID {
            Ok(())
        } else {
            Err(BrowserContextApiError::Denied)
        }
    }
}

/// One reading of one document. Its fields must never come from different
/// documents, even when both have the same address.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PageReading {
    /// Address the document itself reports.
    pub url: Option<String>,
    pub title: Option<String>,
    pub selected_text: Option<String>,
    pub visible_text: Option<String>,
}

impl PageReading {
    /// The script that reads a document in a single evaluation. A document
    /// cannot be replaced while its script runs, so the fields belong
    /// together. Text that was not asked for is not read.
    pub fn script(include_selected: bool, include_visible: bool) -> String {
        let selected = if include_selected {
            "String(window.getSelection ? window.getSelection() : '')"
        } else {
            "null"
        };
        let visible = if include_visible {
            "document.body ? document.body.innerText : ''"
        } else {
            "null"
        };
        format!("[location.href, document.title, {selected}, {visible}]")
    }

    /// The result of [`Self::script`], with `None` for every non-string.
    pub fn from_script_result(
        [url, title, selected_text, visible_text]: [Option<String>; 4],
    ) -> Self {
        Self {
            url,
            title,
            selected_text,
            visible_text,
        }
    }
}

/// What Albert can read about its active page from the engine.
pub trait PageSource {
    fn tab_id(&self) -> u64;
    /// Address the engine gives for the page, or `None` without a page.
    fn url(&mut self) -> Option<String>;
    /// Read one document. `None` when the engine did not answer.
    fn read(&mut self, include_selected: bool, include_visible: bool) -> Option<PageReading>;
}

/// Answer a public Browser Context request from the active page.
///
/// Nothing is read from the page before `policy` allows the caller. Reading
/// lets the engine run, so the page can be replaced meanwhile. The request is
/// `Unavailable` unless the document that was read has the address the engine
/// gave before and after, so no text appears under another page's address.
pub fn read_current_page(
    policy: &ContextSharingPolicy,
    request: BrowserContextRequest,
    page: &mut impl PageSource,
) -> Result<Option<BrowserPageSnapshot>, BrowserContextApiError> {
    policy.check(request.caller())?;
    let Some(url) = page.url() else {
        return Ok(None);
    };
    let include_selected = request.includes_selected_text();
    let include_visible = request.includes_visible_text();
    let reading = page
        .read(include_selected, include_visible)
        .ok_or(BrowserContextApiError::Unavailable)?;
    if include_visible && reading.visible_text.is_none() {
        return Err(BrowserContextApiError::Unavailable);
    }
    let same_page = |other: Option<String>| other.is_some_and(|other| is_same_page(&url, &other));
    if !same_page(reading.url) || !same_page(page.url()) {
        return Err(BrowserContextApiError::Unavailable);
    }
    Ok(Some(page_snapshot(
        page.tab_id(),
        Some(url),
        reading.title,
        reading.selected_text,
        reading.visible_text,
        include_selected,
        include_visible,
    )))
}

/// Whether two addresses differ at most in the position within the page.
fn is_same_page(before: &str, after: &str) -> bool {
    before.split('#').next() == after.split('#').next()
}

/// The address the assistant may see, or `None` when there is none to give.
///
/// Only web pages and the blank page have one: `data:` carries content and
/// `file:` a private path. Addresses over the public byte limit are rejected
/// before parsing; user name and password are removed from accepted web URLs.
fn shareable_address(address: &str) -> Option<String> {
    if address.len() > MAX_BROWSER_URL_BYTES {
        return None;
    }
    let mut url = Url::parse(address).ok()?;
    match url.scheme() {
        "http" | "https" => {
            url.set_username("").ok()?;
            url.set_password(None).ok()?;
        }
        _ if url.as_str() == NEW_TAB_URL => {}
        _ => return None,
    }
    Some(String::from(url)).filter(|url| url.len() <= MAX_BROWSER_URL_BYTES)
}

/// Assemble the snapshot handed to the public API, omitting fields the
/// request did not ask for, blank text and addresses that must not leave
/// Albert. Surrounding blank space is removed so that the public size limit
/// is spent on text.
pub fn page_snapshot(
    tab_id: u64,
    url: Option<String>,
    title: Option<String>,
    selected_text: Option<String>,
    visible_text: Option<String>,
    include_selected: bool,
    include_visible: bool,
) -> BrowserPageSnapshot {
    let keep = |text: Option<String>, include: bool, max_bytes: usize| {
        let text = text.as_deref().filter(|_| include)?.trim();
        let mut end = text.len().min(max_bytes);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        (end > 0).then(|| text[..end].to_owned())
    };
    BrowserPageSnapshot::new(
        tab_id,
        url.as_deref().and_then(shareable_address),
        keep(title, true, MAX_BROWSER_TITLE_BYTES),
        keep(
            selected_text,
            include_selected,
            MAX_BROWSER_SELECTED_TEXT_BYTES,
        ),
        keep(
            visible_text,
            include_visible,
            MAX_BROWSER_VISIBLE_TEXT_BYTES,
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use nagi_ai::{BrowserContextApiError, ContextAuthority, ContextRequest, ContextResolver};
    use nagi_ai::{BrowserContextError, PublicBrowserContextApi};
    use nagi_model::{AppSessionId, NodeId, ObjectId};

    fn caller(app_id: AppId) -> CallerIdentity {
        CallerIdentity {
            app_id,
            app_session_id: AppSessionId(1),
            node_id: NodeId(1),
            workspace_id: None,
        }
    }

    struct NoObjects;

    impl ContextAuthority for NoObjects {
        fn can_read_object(&self, _caller: CallerIdentity, _object_id: ObjectId) -> bool {
            false
        }
    }

    /// Every access to the engine may find the next document in its place.
    struct FakePage {
        /// Address the engine gives, and the document that answers a reading.
        steps: Vec<(Option<&'static str>, Option<PageReading>)>,
        accesses: usize,
    }

    fn document(url: &str, title: &str, selected: &str, visible: &str) -> PageReading {
        PageReading::from_script_result([url, title, selected, visible].map(|v| Some(v.to_owned())))
    }

    impl FakePage {
        fn new(url: &'static str, visible: &str) -> Self {
            Self::of(document(url, "Example Domain", "   ", visible), url)
        }

        fn of(document: PageReading, url: &'static str) -> Self {
            Self {
                steps: vec![(Some(url), Some(document))],
                accesses: 0,
            }
        }

        fn example() -> Self {
            Self::new("https://example.net/", "Example Domain body")
        }

        fn document(&mut self) -> &mut PageReading {
            self.steps[0].1.as_mut().expect("document")
        }

        /// Each access moves on to the next step and stays on the last one.
        fn step(&mut self) -> (Option<&'static str>, Option<PageReading>) {
            self.accesses += 1;
            if self.steps.len() > 1 {
                self.steps.remove(0)
            } else {
                self.steps[0].clone()
            }
        }
    }

    impl PageSource for FakePage {
        fn tab_id(&self) -> u64 {
            7
        }

        fn url(&mut self) -> Option<String> {
            self.step().0.map(str::to_owned)
        }

        fn read(&mut self, include_selected: bool, include_visible: bool) -> Option<PageReading> {
            let mut reading = self.step().1?;
            reading.selected_text = reading.selected_text.filter(|_| include_selected);
            reading.visible_text = reading.visible_text.filter(|_| include_visible);
            Some(reading)
        }
    }

    struct FakeAlbert<'a> {
        policy: ContextSharingPolicy,
        page: &'a mut FakePage,
    }

    impl PublicBrowserContextApi for FakeAlbert<'_> {
        fn current_page_context(
            &mut self,
            request: nagi_ai::BrowserContextRequest,
        ) -> Result<Option<BrowserPageSnapshot>, BrowserContextApiError> {
            read_current_page(&self.policy, request, self.page)
        }
    }

    fn resolve(
        app_id: AppId,
        policy: ContextSharingPolicy,
    ) -> Result<nagi_ai::ResolvedContext, BrowserContextError> {
        resolve_page(app_id, policy, &mut FakePage::example())
    }

    fn resolve_page(
        app_id: AppId,
        policy: ContextSharingPolicy,
        page: &mut FakePage,
    ) -> Result<nagi_ai::ResolvedContext, BrowserContextError> {
        ContextResolver.resolve_with_browser_api(
            ContextRequest {
                caller: caller(app_id),
                selected_object: None,
                candidate_objects: Vec::new(),
            },
            &NoObjects,
            &mut FakeAlbert { policy, page },
        )
    }

    #[test]
    fn sharing_is_denied_until_the_user_enables_it() {
        assert_eq!(
            resolve(NAGI_BAR_APP_ID, ContextSharingPolicy::disabled()).err(),
            Some(BrowserContextError::ApiDenied)
        );
    }

    #[test]
    fn only_the_assistant_receives_the_page_as_untrusted_context() {
        let mut policy = ContextSharingPolicy::disabled();
        policy.enable_by_user();
        let resolved = resolve(NAGI_BAR_APP_ID, policy).expect("assistant context");
        let page = resolved.browser_page().expect("page");
        assert!(page.is_untrusted());
        assert_eq!(page.title(), Some("Example Domain"));
        assert_eq!(page.visible_text(), Some("Example Domain body"));
        assert_eq!(page.selected_text(), None, "blank selection is omitted");

        let other_app = AppId::from_identifier(b"org.example.notes");
        assert_eq!(
            resolve(other_app, policy).err(),
            Some(BrowserContextError::ApiDenied)
        );
    }

    #[test]
    fn disabling_sharing_revokes_access() {
        let mut policy = ContextSharingPolicy::disabled();
        policy.enable_by_user();
        policy.disable_by_user();
        assert!(!policy.is_enabled());
        assert_eq!(
            policy.check(caller(NAGI_BAR_APP_ID)),
            Err(BrowserContextApiError::Denied)
        );
    }

    /// The page as the assistant receives it once the user shares it.
    fn shared(
        page: &mut FakePage,
    ) -> Result<nagi_ai::UntrustedBrowserContext, BrowserContextError> {
        let mut policy = ContextSharingPolicy::disabled();
        policy.enable_by_user();
        resolve_page(NAGI_BAR_APP_ID, policy, page)
            .map(|resolved| resolved.browser_page().expect("page").clone())
    }

    fn shared_url(url: &'static str) -> Option<String> {
        let context = shared(&mut FakePage::new(url, "body")).expect("shared page");
        assert_eq!(context.visible_text(), Some("body"), "{url}");
        context.url().map(str::to_owned)
    }

    #[test]
    fn a_refused_request_reads_nothing_from_the_page() {
        let mut page = FakePage::example();
        assert!(
            resolve_page(NAGI_BAR_APP_ID, ContextSharingPolicy::disabled(), &mut page).is_err()
        );
        let mut enabled = ContextSharingPolicy::disabled();
        enabled.enable_by_user();
        let other_app = AppId::from_identifier(b"org.example.notes");
        assert!(resolve_page(other_app, enabled, &mut page).is_err());
        assert_eq!(page.accesses, 0);
    }

    #[test]
    fn sign_in_details_in_the_address_are_not_shared() {
        assert_eq!(
            shared_url(concat!("https://", "user:pass", "@example.net/a?b=c#d")).as_deref(),
            Some("https://example.net/a?b=c#d")
        );
        assert_eq!(
            shared_url("http://user@example.net:8080/").as_deref(),
            Some("http://example.net:8080/")
        );
    }

    #[test]
    fn only_web_addresses_are_shared() {
        for url in [
            "data:text/html,<p>body</p>",
            "file:///private/notes.html",
            "blob:https://example.net/0d5f",
            "not an address",
        ] {
            assert_eq!(shared_url(url), None, "{url}");
        }
        assert_eq!(shared_url("about:blank").as_deref(), Some("about:blank"));
    }

    #[test]
    fn an_address_over_the_limit_is_left_out_instead_of_cut() {
        let prefix = "https://example.net/";
        let fits = format!(
            "{prefix}{}",
            "a".repeat(MAX_BROWSER_URL_BYTES - prefix.len())
        );
        assert_eq!(shareable_address(&fits), Some(fits.clone()));
        assert_eq!(shareable_address(&format!("{fits}a")), None);
    }

    #[test]
    fn oversized_raw_address_is_rejected_before_credentials_are_removed() {
        let credentials = "u".repeat(MAX_BROWSER_URL_BYTES + 1);
        let address = format!("https://{credentials}@example.net/");
        assert!(address.len() > MAX_BROWSER_URL_BYTES);
        assert_eq!(shareable_address(&address), None);
    }

    #[test]
    fn a_page_that_changes_while_it_is_read_is_not_shared() {
        const FIRST: &str = "https://example.net/";
        const OTHER: &str = "https://other.example/";
        let first = || (Some(FIRST), Some(document(FIRST, "First", "", "first")));
        let other = || (Some(OTHER), Some(document(OTHER, "Other", "", "other")));
        for steps in [
            // Replaced before the reading, after it, and only during it.
            vec![first(), other()],
            vec![first(), first(), other()],
            vec![first(), other(), first()],
            // The engine already gives the next address, but the document
            // that answers is still the previous one.
            vec![(Some(OTHER), first().1)],
            // The page is gone.
            vec![first(), first(), (None, None)],
        ] {
            let mut page = FakePage { steps, accesses: 0 };
            assert_eq!(
                shared(&mut page).err(),
                Some(BrowserContextError::ApiUnavailable),
                "{:?}",
                page.steps
            );
        }
    }

    #[test]
    fn a_request_after_the_page_changed_describes_the_new_page() {
        let mut page = FakePage::new("https://other.example/", "other");
        assert_eq!(
            shared(&mut page).expect("new page").url(),
            Some("https://other.example/")
        );
        page.steps = vec![(None, None)];
        assert_eq!(
            shared(&mut page).err(),
            Some(BrowserContextError::NoActivePage)
        );
    }

    #[test]
    fn documents_with_the_same_address_are_never_mixed() {
        const URL: &str = "https://example.net/";
        let generation = |name: &str| {
            let text = |part: &str| format!("{name} {part}");
            let reading = document(URL, &text("title"), &text("selection"), &text("body"));
            (Some(URL), Some(reading))
        };
        // The document is reloaded at each possible moment of the request.
        for steps in [
            vec![generation("old"), generation("new")],
            vec![generation("old"), generation("old"), generation("new")],
            vec![generation("a"), generation("b"), generation("c")],
        ] {
            let mut page = FakePage { steps, accesses: 0 };
            let context = shared(&mut page).expect("one document");
            let name = context.title().unwrap().strip_suffix(" title").unwrap();
            assert_eq!(context.selected_text(), Some(&*format!("{name} selection")));
            assert_eq!(context.visible_text(), Some(&*format!("{name} body")));
            assert_eq!(page.accesses, 3, "address, one reading, address");
        }
    }

    #[test]
    fn the_script_reads_only_what_was_asked_for() {
        for (selected, visible) in [(false, false), (true, false), (false, true), (true, true)] {
            let script = PageReading::script(selected, visible);
            assert!(script.starts_with("[location.href, document.title, "));
            assert_eq!(script.contains("getSelection"), selected);
            assert_eq!(script.contains("innerText"), visible);
        }
    }

    #[test]
    fn moving_within_the_page_does_not_refuse_the_request() {
        let mut page = FakePage::example();
        page.steps.push((
            Some("https://example.net/#section-2"),
            Some(document("https://example.net/#section-2", "", "", "body")),
        ));
        assert_eq!(
            shared(&mut page).expect("same page").url(),
            Some("https://example.net/")
        );
    }

    #[test]
    fn leading_blank_space_does_not_push_the_text_past_the_limit() {
        let blank = "\n ".repeat(nagi_ai::MAX_BROWSER_VISIBLE_TEXT_BYTES);
        let mut page = FakePage::new("https://example.net/", &format!("{blank}本文\n"));
        page.document().selected_text = Some(format!("{blank}選択"));
        page.document().title = Some(" \n".to_owned());
        let context = shared(&mut page).expect("page with text");
        assert_eq!(context.visible_text(), Some("本文"));
        assert_eq!(context.selected_text(), Some("選択"));
        assert_eq!(context.title(), None, "a blank title is omitted");
    }

    #[test]
    fn snapshot_keeps_complete_characters_within_each_public_limit() {
        let sample = |limit| format!("  {}日  ", "a".repeat(limit - 1));
        let snapshot = page_snapshot(
            1,
            None,
            Some(sample(MAX_BROWSER_TITLE_BYTES)),
            Some(sample(MAX_BROWSER_SELECTED_TEXT_BYTES)),
            Some(sample(MAX_BROWSER_VISIBLE_TEXT_BYTES)),
            true,
            true,
        );
        let expected = BrowserPageSnapshot::new(
            1,
            None,
            Some("a".repeat(MAX_BROWSER_TITLE_BYTES - 1)),
            Some("a".repeat(MAX_BROWSER_SELECTED_TEXT_BYTES - 1)),
            Some("a".repeat(MAX_BROWSER_VISIBLE_TEXT_BYTES - 1)),
        );
        assert_eq!(snapshot, expected);
    }

    #[test]
    fn unreadable_page_text_is_unavailable_but_a_missing_selection_is_not() {
        let mut page = FakePage::example();
        page.document().selected_text = None;
        assert_eq!(shared(&mut page).expect("page").selected_text(), None);
        page.document().visible_text = None;
        assert_eq!(
            shared(&mut page).err(),
            Some(BrowserContextError::ApiUnavailable)
        );
        page.steps[0].1 = None;
        assert_eq!(
            shared(&mut page).err(),
            Some(BrowserContextError::ApiUnavailable),
            "the engine did not answer"
        );
    }
}
