//! App search acceptance: the real Package Service, the shared coordinator, the
//! Search screen and the Home controller over one registry.

use std::sync::{Arc, RwLock};
use std::time::Duration;

use nagi_model::AppId;
use nagi_package::{build_xapp, InstallPolicy, PackageService, PackageView, MAX_PACKAGE_BYTES};
use nagi_ui::interaction::KeyCode;

use super::*;
use crate::fixtures::{demo_app_registry, demo_capabilities, FixtureHomeSource};
use crate::home::HomeData;
use crate::registry::{CompositeAppRegistry, SharedPackageRegistry};
use crate::search::{ProviderIssue, ProviderIssueKind};
use crate::{
    ActionAvailability, CapabilityContext, HomeController, SearchContext, SearchCoordinator,
    SearchKey, SearchKeyAction, SearchResponse, SearchScreen, TypedAction,
};

struct Host {
    packages: Arc<RwLock<PackageService>>,
    home: HomeController,
}

impl Host {
    /// First-party apps and installed packages behind one live registry.
    fn new() -> Self {
        let packages = Arc::new(RwLock::new(PackageService::new()));
        let registry: Arc<dyn AppRegistry> = Arc::new(CompositeAppRegistry::shared(vec![
            Arc::new(demo_app_registry()),
            Arc::new(SharedPackageRegistry::new(Arc::clone(&packages))),
        ]));
        let home = HomeController::new(
            Arc::clone(&registry),
            Arc::new(FixtureHomeSource::new(HomeData::default())),
            Arc::new(SearchCoordinator::new(Duration::from_secs(10), 40)),
            vec![Arc::new(AppSearchProvider::new(registry, false))],
            false,
        );
        Self { packages, home }
    }

    fn install(&self, id: &str, name: &str) {
        self.install_raw(id, name.as_bytes(), b"1.0");
    }

    fn install_raw(&self, id: &str, name: &[u8], version: &[u8]) {
        let manifest = [
            b"id=".as_slice(),
            id.as_bytes(),
            b"\nname=",
            name,
            b"\nversion=",
            version,
            b"\nentry=main\nsurfaces=compact\n",
        ]
        .concat();
        let mut bytes = vec![0; MAX_PACKAGE_BYTES];
        let length = build_xapp(&manifest, b"payload", &[], &[], &[], &[], &mut bytes).unwrap();
        let policy = InstallPolicy {
            developer_mode: true,
            require_signature: false,
        };
        let package = PackageView::parse(&bytes[..length]).unwrap();
        let mut packages = self.packages.write().unwrap();
        packages.install(&package, policy).unwrap();
    }

    fn query(&self, text: &str, locale: Locale, capabilities: CapabilityContext) -> SearchQuery {
        let id = self.home.allocate_search_request_id();
        SearchQuery::new(text, id, SearchContext::default(), capabilities, locale)
    }

    fn search(&self, text: &str, locale: Locale) -> SearchResponse {
        let query = self.query(text, locale, demo_capabilities());
        self.home.search(query).unwrap()
    }

    fn titles(&self, text: &str, locale: Locale) -> Vec<String> {
        let response = self.search(text, locale);
        assert!(response.provider_issues.is_empty());
        let titles = response.results.into_iter().map(|result| result.title);
        titles.collect()
    }

    fn home_has(&self, id: &str) -> bool {
        let snapshot = self.home.snapshot(Locale::EnUs, demo_capabilities());
        let id = AppId::from_identifier(id.as_bytes());
        let apps = snapshot.unwrap().apps;
        apps.iter().any(|app| app.descriptor.app_id == id)
    }
}

#[test]
fn an_app_is_found_and_listed_from_its_installation_until_its_removal() {
    let host = Host::new();
    let id = "com.example.paint";
    for locale in [Locale::EnUs, Locale::JaJp] {
        assert!(host.titles("paint", locale).is_empty());
        assert!(!host.home_has(id));

        host.install(id, "Paint Box");
        assert_eq!(host.titles("paint", locale), ["Paint Box"]);
        assert!(host.home_has(id));

        let app_id = AppId::from_identifier(id.as_bytes());
        host.packages.write().unwrap().remove(app_id).unwrap();
        assert!(host.titles("paint", locale).is_empty());
        assert!(!host.home_has(id));
    }
}

#[test]
fn an_installed_package_is_shown_but_never_opened() {
    let host = Host::new();
    host.install("com.example.paint", "Paint Box");
    for locale in [Locale::EnUs, Locale::JaJp] {
        let result = host.search("paint", locale).results.remove(0);
        let app_id = AppId::from_identifier(b"com.example.paint");
        assert_eq!(result.identity, SearchIdentity::App(app_id));
        assert_eq!(result.action, Some(TypedAction::LaunchApp { app_id }));
        assert!(!result.is_fixture);

        let mut screen = SearchScreen::new(locale);
        screen.set_query("paint");
        let id = host.home.allocate_search_request_id();
        let query = screen.begin(id, SearchContext::default(), demo_capabilities());
        assert!(screen.receive(id, host.home.search(query.unwrap())));
        assert!(!screen.frame().rows[0].can_open);
        let key = |code| SearchKey::Navigation(code);
        screen.handle_key(key(KeyCode::ArrowDown));
        let enter = screen.handle_key(key(KeyCode::Enter));
        assert_eq!(enter, SearchKeyAction::Redraw);
        let reason = LocalizationCatalog.resolve("availability.unlaunchable", locale);
        assert_eq!(screen.frame().status, reason);
    }
}

#[test]
fn a_first_party_app_is_found_by_its_name_in_either_language() {
    let host = Host::new();
    let desktop_name = include_str!("../../../../nagi-localization/locales/ja-JP.lang")
        .lines()
        .find_map(|line| line.strip_prefix("desktop.notes.title="))
        .expect("the Desktop defines the Japanese Notes name");
    for (locale, query, title) in [
        (Locale::JaJp, "notes", desktop_name),
        (Locale::JaJp, desktop_name, desktop_name),
        (Locale::JaJp, "ノート", desktop_name),
        (Locale::EnUs, desktop_name, "Notes"),
        (Locale::EnUs, "ノート", "Notes"),
        (Locale::EnUs, "notes", "Notes"),
    ] {
        assert_eq!(host.titles(query, locale), [title], "{locale:?} {query}");
    }
}

#[test]
fn terminal_keeps_its_japanese_search_alias_with_the_shared_display_name() {
    let host = Host::new();
    let terminal = SearchIdentity::App(AppId::from_identifier(b"com.nagi.terminal"));
    for locale in [Locale::EnUs, Locale::JaJp] {
        for name in ["Terminal", "ターミナル"] {
            let response = host.search(name, locale);
            assert!(response.provider_issues.is_empty());
            let result = response
                .results
                .iter()
                .find(|result| result.identity == terminal)
                .unwrap_or_else(|| panic!("{locale:?} search for {name:?} did not find Terminal"));
            assert_eq!(result.title, "Terminal");
        }
    }
}

#[test]
fn text_about_every_package_does_not_find_a_package() {
    let host = Host::new();
    host.install("com.example.paint", "Paint Box");
    host.install("com.example.clock", "Clock");
    for locale in [Locale::EnUs, Locale::JaJp] {
        let shared = LocalizationCatalog.resolve("app.package.description", locale);
        assert!(host.titles(&shared, locale).is_empty(), "{shared}");
        assert_eq!(host.titles("clock", locale), ["Clock"]);
    }
    // The description of one app still finds it.
    assert_eq!(host.titles("organize", Locale::EnUs), ["Files"]);
}

#[test]
fn apps_need_the_right_to_see_them_and_the_right_to_start_them() {
    let host = Host::new();
    let nothing = CapabilityContext::default();
    let response = host.home.search(host.query("home", Locale::EnUs, nothing));
    let response = response.unwrap();
    assert!(response.results.is_empty());
    let [ProviderIssue { kind, .. }] = &response.provider_issues[..] else {
        panic!("{:?}", response.provider_issues);
    };
    assert_eq!(*kind, ProviderIssueKind::PermissionDenied);

    let see = CapabilityId::new("apps.discover").unwrap();
    let only_see = CapabilityContext::from_visible_grants([see]);
    for (capabilities, expected) in [
        (
            only_see,
            ActionAvailability::PermissionRequired {
                capability: CapabilityId::new("apps.launch").unwrap(),
            },
        ),
        (demo_capabilities(), ActionAvailability::HostPreviewOnly),
    ] {
        let response = host
            .home
            .search(host.query("home", Locale::EnUs, capabilities));
        let result = response.unwrap().results.remove(0);
        assert_eq!(result.title, "Home");
        assert_eq!(result.action_availability, Some(expected));
    }
}

#[test]
fn a_package_that_takes_the_identity_of_another_app_is_reported_not_guessed() {
    let host = Host::new();
    host.install("org.nagi.notes", "Not Notes");
    let response = host.search("notes", Locale::EnUs);
    assert!(response.results.is_empty());
    assert_eq!(response.provider_issues.len(), 1);
    assert_eq!(
        response.provider_issues[0].kind,
        ProviderIssueKind::Failed(ProviderError::InvalidData)
    );
}

#[test]
fn a_package_service_that_broke_while_it_changed_is_not_read() {
    let host = Host::new();
    host.install("com.example.paint", "Paint Box");
    let packages = Arc::clone(&host.packages);
    let writer = std::thread::spawn(move || {
        let _held = packages.write().unwrap();
        panic!("expected by this test");
    });
    assert!(writer.join().is_err());
    let missing = ProviderIssueKind::Partial {
        message_key: "home.apps_incomplete",
    };
    let response = host.search("paint", Locale::EnUs);
    assert!(response.results.is_empty());
    assert_eq!(response.provider_issues[0].kind, missing);

    // The other apps are still found and listed, and both say what is missing.
    let response = host.search("notes", Locale::EnUs);
    assert!(response
        .results
        .iter()
        .any(|result| result.title == "Notes"));
    assert_eq!(response.provider_issues.len(), 1);
    assert_eq!(response.provider_issues[0].kind, missing);
    let home = host.home.snapshot(Locale::EnUs, demo_capabilities());
    let home = home.unwrap();
    assert_eq!(home.apps.len(), demo_app_registry().list().unwrap().len());
    assert!(home.apps_incomplete);

    for locale in [Locale::EnUs, Locale::JaJp] {
        let mut screen = SearchScreen::new(locale);
        screen.set_query("notes");
        let id = host.home.allocate_search_request_id();
        let query = screen.begin(id, SearchContext::default(), demo_capabilities());
        assert!(screen.receive(id, host.home.search(query.unwrap())));
        let frame = screen.frame();
        let text = |key| LocalizationCatalog.resolve(key, locale);
        assert!(!frame.rows.is_empty());
        assert!(frame.status.ends_with(&text("search.incomplete")));
        let apps = text("search.category.apps");
        let expected = format!("{apps}: {}", text("home.apps_incomplete"));
        assert_eq!(frame.issues[0].text, expected);
        let enter = screen.handle_key(SearchKey::Navigation(KeyCode::Enter));
        assert_eq!(enter, SearchKeyAction::Search);
    }
}

#[test]
fn a_whole_app_list_reports_nothing_missing() {
    let host = Host::new();
    host.install("com.example.paint", "Paint Box");
    let home = host.home.snapshot(Locale::EnUs, demo_capabilities());
    assert!(!home.unwrap().apps_incomplete);
    let response = host.search("paint", Locale::EnUs);
    assert!(response.provider_issues.is_empty());
}

#[test]
fn a_package_without_readable_text_hides_no_other_app() {
    // The Package Service installs all of these: it does not require UTF-8.
    let unreadable: [(&str, &[u8], &[u8]); 3] = [
        ("com.example.legacy-name", b"\x83\x79\x83\x43", b"1.0"),
        ("com.example.blank-name", b"  ", b"1.0"),
        ("com.example.legacy-version", b"Old Version", b"\xff\xfe"),
    ];
    let host = Host::new();
    host.install("com.example.paint", "Paint Box");
    for (id, name, version) in unreadable {
        host.install_raw(id, name, version);
    }
    for locale in [Locale::EnUs, Locale::JaJp] {
        assert_eq!(host.titles("paint", locale), ["Paint Box"]);
        assert!(!host.titles("home", locale).is_empty());
        // Without a readable name, the identifier says which package it is.
        for id in ["com.example.legacy-name", "com.example.blank-name"] {
            assert_eq!(host.titles(id, locale), [id]);
        }
        assert_eq!(host.titles("old version", locale), ["Old Version"]);
    }
    for (id, _, _) in unreadable {
        assert!(host.home_has(id));
    }
    assert!(host.home_has("com.example.paint"));
}
