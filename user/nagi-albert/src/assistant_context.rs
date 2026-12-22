//! Albert's side of the public Browser Context API (M23).
//!
//! Only the OS assistant (Nagi Bar) may ask for the current page, and only
//! after the user enabled page sharing for it. Page data leaves Albert as an
//! untrusted snapshot; `nagi-ai` wraps it as untrusted context.

use nagi_ai::{
    BrowserContextApiError, BrowserContextRequest, BrowserPageSnapshot, CallerIdentity,
    MAX_BROWSER_URL_BYTES,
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

/// What Albert can read about its active page from the engine.
pub trait PageSource {
    fn tab_id(&self) -> u64;
    /// Address of the loaded page, or `None` when there is no page.
    fn url(&mut self) -> Option<String>;
    fn title(&mut self) -> Option<String>;
    /// `None` when the engine did not answer.
    fn selected_text(&mut self) -> Option<String>;
    /// `None` when the engine did not answer.
    fn visible_text(&mut self) -> Option<String>;
}

/// Answer a public Browser Context request from the active page.
///
/// Nothing is read from the page before `policy` allows the caller. Reading
/// text lets the engine run, so the page can be replaced meanwhile; the
/// request is then `Unavailable` rather than one page's text under another
/// page's address.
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
    let selected = include_selected.then(|| page.selected_text()).flatten();
    let visible = include_visible.then(|| page.visible_text()).flatten();
    if include_visible && visible.is_none() {
        return Err(BrowserContextApiError::Unavailable);
    }
    let title = page.title();
    if !page.url().is_some_and(|now| is_same_page(&url, &now)) {
        return Err(BrowserContextApiError::Unavailable);
    }
    Ok(Some(page_snapshot(
        page.tab_id(),
        Some(url),
        title,
        selected,
        visible,
        include_selected,
        include_visible,
    )))
}

/// Whether two addresses differ at most in the position within the page.
fn is_same_page(before: &str, after: &str) -> bool {
    let page = |address: &str| address.split('#').next().map(str::to_owned);
    page(before) == page(after)
}

/// The address the assistant may see, or `None` when there is none to give.
///
/// Only web pages and the blank page have one: `data:` carries content and
/// `file:` a private path. User name and password are removed. An address
/// over the public limit would be cut there and name a different page.
fn shareable_address(address: &str) -> Option<String> {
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
    let keep = |text: Option<String>, include: bool| {
        text.filter(|_| include)
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    };
    BrowserPageSnapshot::new(
        tab_id,
        url.as_deref().and_then(shareable_address),
        keep(title, true),
        keep(selected_text, include_selected),
        keep(visible_text, include_visible),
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

    struct FakePage {
        urls: Vec<Option<&'static str>>,
        title: Option<String>,
        selected: Option<String>,
        visible: Option<String>,
        reads: usize,
    }

    impl FakePage {
        fn new(url: &'static str, visible: &str) -> Self {
            Self {
                urls: vec![Some(url)],
                title: Some("Example Domain".to_owned()),
                selected: Some("   ".to_owned()),
                visible: Some(visible.to_owned()),
                reads: 0,
            }
        }

        fn example() -> Self {
            Self::new("https://example.net/", "Example Domain body")
        }
    }

    impl PageSource for FakePage {
        fn tab_id(&self) -> u64 {
            7
        }

        /// Each read moves on to the next address and stays on the last one.
        fn url(&mut self) -> Option<String> {
            self.reads += 1;
            let url = self.urls[0];
            if self.urls.len() > 1 {
                self.urls.remove(0);
            }
            url.map(str::to_owned)
        }

        fn title(&mut self) -> Option<String> {
            self.reads += 1;
            self.title.clone()
        }

        fn selected_text(&mut self) -> Option<String> {
            self.reads += 1;
            self.selected.clone()
        }

        fn visible_text(&mut self) -> Option<String> {
            self.reads += 1;
            self.visible.clone()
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
        assert_eq!(page.reads, 0);
    }

    #[test]
    fn sign_in_details_in_the_address_are_not_shared() {
        assert_eq!(
            shared_url("https://user:pass@example.net/a?b=c#d").as_deref(),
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
    fn a_page_that_changes_while_it_is_read_is_not_shared() {
        for next in [Some("https://other.example/"), None] {
            let mut page = FakePage::example();
            page.urls.push(next);
            assert_eq!(
                shared(&mut page).err(),
                Some(BrowserContextError::ApiUnavailable),
                "{next:?}"
            );
            // The next request describes the page that is there now.
            let retried = shared(&mut page);
            match next {
                Some(url) => assert_eq!(retried.expect("new page").url(), Some(url)),
                None => assert_eq!(retried.err(), Some(BrowserContextError::NoActivePage)),
            }
        }
    }

    #[test]
    fn moving_within_the_page_does_not_refuse_the_request() {
        let mut page = FakePage::example();
        page.urls.push(Some("https://example.net/#section-2"));
        assert_eq!(
            shared(&mut page).expect("same page").url(),
            Some("https://example.net/")
        );
    }

    #[test]
    fn leading_blank_space_does_not_push_the_text_past_the_limit() {
        let blank = "\n ".repeat(nagi_ai::MAX_BROWSER_VISIBLE_TEXT_BYTES);
        let mut page = FakePage::new("https://example.net/", &format!("{blank}本文\n"));
        page.selected = Some(format!("{blank}選択"));
        page.title = Some(" \n".to_owned());
        let context = shared(&mut page).expect("page with text");
        assert_eq!(context.visible_text(), Some("本文"));
        assert_eq!(context.selected_text(), Some("選択"));
        assert_eq!(context.title(), None, "a blank title is omitted");
    }

    #[test]
    fn unreadable_page_text_is_unavailable_but_a_missing_selection_is_not() {
        let mut page = FakePage::example();
        page.selected = None;
        assert_eq!(shared(&mut page).expect("page").selected_text(), None);
        page.visible = None;
        assert_eq!(
            shared(&mut page).err(),
            Some(BrowserContextError::ApiUnavailable)
        );
    }
}
