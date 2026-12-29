//! Home app list acceptance: the real package registry, the shared controller,
//! the drawn image and the keys.

use std::sync::Arc;
use std::time::Duration;

use nagi_model::AppId;
use nagi_package::{build_xapp, InstallPolicy, PackageService, PackageView, MAX_PACKAGE_BYTES};
use nagi_ui::interaction::KeyCode;
use nagi_ui::AccessibleRole;

use super::tests::{find, pixel, readable_at, text, LOCALES};
use super::*;
use crate::fixtures::{demo_app_registry, demo_capabilities, FixtureHomeSource};
use crate::home::{HomeData, HomeSnapshot};
use crate::search::SearchCoordinator;
use crate::{
    ActionAvailability, AppAvailability, AppRegistry, CapabilityContext, CompositeAppRegistry,
    HomeApp, HomeController, HomeError, HomeFrame, HomeKeyAction, HomePhase, HomeScreen, Locale,
    LocalizationCatalog, PackageRegistryAdapter, RegistryError, RegistrySnapshot, TypedAction,
};

fn snapshot(registry: RegistrySnapshot, capabilities: CapabilityContext) -> HomeSnapshot {
    let home = HomeController::new(
        Arc::new(registry),
        Arc::new(FixtureHomeSource::new(HomeData::default())),
        Arc::new(SearchCoordinator::new(Duration::from_millis(100), 10)),
        Vec::new(),
        true,
    );
    home.snapshot(Locale::EnUs, capabilities).unwrap()
}

fn ready(locale: Locale, apps: Vec<HomeApp>) -> HomeScreen {
    let mut screen = HomeScreen::new(locale);
    screen.receive(Ok(with_apps(apps)));
    screen
}

fn with_apps(apps: Vec<HomeApp>) -> HomeSnapshot {
    let mut snapshot = snapshot(RegistrySnapshot::default(), demo_capabilities());
    snapshot.apps = apps;
    snapshot
}

fn incomplete(apps: Vec<HomeApp>) -> HomeSnapshot {
    let mut snapshot = with_apps(apps);
    snapshot.apps_incomplete = true;
    snapshot
}

/// Apps named "App 10" and up, all of which can be started.
fn apps(count: usize) -> Vec<HomeApp> {
    let template = snapshot(demo_app_registry(), demo_capabilities())
        .apps
        .remove(0);
    let app = |index: usize| {
        let mut app = template.clone();
        let name = format!("App {}", 10 + index);
        app.descriptor.app_id = AppId::from_identifier(name.as_bytes());
        app.descriptor.launch_action = TypedAction::LaunchApp {
            app_id: app.descriptor.app_id,
        };
        app.descriptor.manifest_name_fallback = Some(name);
        app.action_availability = ActionAvailability::Ready;
        app
    };
    (0..count).map(app).collect()
}

fn install(packages: &mut PackageService, id: &str, name: &str) {
    let manifest = format!("id={id}\nname={name}\nversion=1.0\nentry=main\nsurfaces=compact\n");
    let mut bytes = vec![0; MAX_PACKAGE_BYTES];
    let manifest = manifest.as_bytes();
    let length = build_xapp(manifest, b"payload", &[], &[], &[], &[], &mut bytes).unwrap();
    let policy = InstallPolicy {
        developer_mode: true,
        require_signature: false,
    };
    let package = PackageView::parse(&bytes[..length]).unwrap();
    packages.install(&package, policy).unwrap();
}

#[test]
fn installed_packages_are_listed_and_never_offered_as_launchable() {
    let mut packages = PackageService::new();
    install(&mut packages, "com.example.calendar", "Calendar");
    install(&mut packages, "com.example.paint", "Paint");
    let installed = PackageRegistryAdapter::new(&packages);
    let first_party = demo_app_registry();
    let all = CompositeAppRegistry::new(vec![&first_party, &installed]);
    let registry = RegistrySnapshot::new(all.list().unwrap()).unwrap();
    for locale in LOCALES {
        let mut screen = HomeScreen::new(locale);
        screen.receive(Ok(snapshot(registry.clone(), demo_capabilities())));
        assert_eq!(screen.frame().rows.len(), 10);
        let reason = text(locale, "app.package.launcher_unavailable");
        for name in ["Calendar", "Paint"] {
            while !screen
                .frame()
                .rows
                .iter()
                .any(|row| row.selected && row.name == name)
            {
                assert_eq!(screen.handle_key(KeyCode::ArrowDown), HomeKeyAction::Redraw);
            }
            let image = draw_home(&screen.frame(), 320, 200);
            let (x, y) = find(&image, name, ColorRole::TextSecondary).unwrap();
            let color = rgba(ColorRole::TextSecondary);
            assert!(readable_at(&image, &reason, color, x, y + 11), "{name}");
            let open = text(locale, "search.key_open");
            assert!(!screen.frame().keys.contains(&open));

            assert_eq!(screen.handle_key(KeyCode::Enter), HomeKeyAction::Redraw);
            assert_eq!(screen.frame().status, reason);
            assert_eq!(screen.handle_key(KeyCode::Enter), HomeKeyAction::Ignored);
        }
        // Moving on takes the reason out of the status line.
        screen.handle_key(KeyCode::ArrowUp);
        assert_ne!(screen.frame().status, reason);
    }
}

#[test]
fn enter_starts_exactly_the_apps_the_registry_and_the_permissions_allow() {
    for capabilities in [demo_capabilities(), CapabilityContext::default()] {
        let allowed = capabilities != CapabilityContext::default();
        let registered = demo_app_registry().list().unwrap();
        let mut screen = HomeScreen::new(Locale::EnUs);
        screen.receive(Ok(snapshot(demo_app_registry(), capabilities)));
        assert_eq!(screen.handle_key(KeyCode::Enter), HomeKeyAction::Ignored);
        for app in registered {
            screen.handle_key(KeyCode::ArrowDown);
            let frame = screen.frame();
            let row = frame.rows.iter().find(|row| row.selected).unwrap();
            assert_eq!(row.app_id, app.app_id);
            let launches = allowed && app.availability == AppAvailability::HostPreview;
            assert_eq!(row.can_launch, launches, "{}", row.name);
            let preview = text(Locale::EnUs, "availability.host_preview");
            assert_eq!(row.availability == preview, launches, "{}", row.name);
            let open = text(Locale::EnUs, "search.key_open");
            assert_eq!(frame.keys.contains(&open), launches);
            let expected = if launches {
                HomeKeyAction::Launch(TypedAction::LaunchApp { app_id: app.app_id })
            } else {
                HomeKeyAction::Redraw
            };
            assert_eq!(screen.handle_key(KeyCode::Enter), expected, "{}", row.name);
        }
        if !allowed {
            let denied = text(Locale::EnUs, "availability.permission_required");
            let rows = screen.frame().rows;
            assert!(rows.iter().all(|row| row.availability == denied));
        }
    }
}

#[test]
fn an_action_for_another_app_is_refused() {
    let mut list = apps(2);
    list[0].descriptor.launch_action = list[1].descriptor.launch_action.clone();
    let mut screen = ready(Locale::EnUs, list);
    screen.handle_key(KeyCode::ArrowDown);
    assert_eq!(screen.handle_key(KeyCode::Enter), HomeKeyAction::Redraw);
    let unavailable = text(Locale::EnUs, "availability.unavailable");
    assert_eq!(screen.frame().status, unavailable);
}

#[test]
fn a_new_list_keeps_the_selected_app_or_selects_nothing() {
    let mut screen = ready(Locale::EnUs, apps(3));
    screen.handle_key(KeyCode::ArrowDown);
    screen.handle_key(KeyCode::ArrowDown);
    let chosen = apps(3)[1].descriptor.launch_action.clone();

    let mut moved = apps(3);
    moved.rotate_left(1);
    screen.receive(Ok(with_apps(moved)));
    let expected = HomeKeyAction::Launch(chosen);
    assert_eq!(screen.handle_key(KeyCode::Enter), expected);

    let mut removed = apps(3);
    removed.remove(1);
    screen.receive(Ok(with_apps(removed)));
    assert!(screen.frame().rows.iter().all(|row| !row.selected));
    assert_eq!(screen.handle_key(KeyCode::Enter), HomeKeyAction::Ignored);
    // The app is not selected again when it comes back.
    screen.receive(Ok(with_apps(apps(3))));
    assert_eq!(screen.handle_key(KeyCode::Enter), HomeKeyAction::Ignored);
}

#[test]
fn a_failed_load_does_not_forget_the_selected_app() {
    let error = || Err(HomeError::Registry(RegistryError::BackendUnavailable));
    let mut screen = ready(Locale::EnUs, apps(3));
    screen.handle_key(KeyCode::End);
    let chosen = apps(3)[2].descriptor.launch_action.clone();
    // The second failure follows a reload that failed as well.
    for _ in 0..2 {
        screen.receive(error());
        assert!(screen.frame().rows.is_empty());
        // Nothing can be started or moved to while no list is shown.
        assert_eq!(
            screen.handle_key(KeyCode::ArrowDown),
            HomeKeyAction::Ignored
        );
        assert_eq!(screen.handle_key(KeyCode::Enter), HomeKeyAction::Reload);
        assert_eq!(screen.handle_key(KeyCode::Enter), HomeKeyAction::Ignored);
    }
    let mut moved = apps(3);
    moved.rotate_left(1);
    screen.receive(Ok(with_apps(moved)));
    let expected = HomeKeyAction::Launch(chosen);
    assert_eq!(screen.handle_key(KeyCode::Enter), expected);

    // An app that is gone after the failure is not selected later either.
    screen.receive(error());
    screen.receive(Ok(with_apps(apps(2))));
    assert_eq!(screen.handle_key(KeyCode::Enter), HomeKeyAction::Ignored);
    screen.receive(Ok(with_apps(apps(3))));
    assert_eq!(screen.handle_key(KeyCode::Enter), HomeKeyAction::Ignored);
}

#[test]
fn loading_empty_and_failed_lists_each_say_so_and_only_a_failure_reloads() {
    for locale in LOCALES {
        let error = || Err(HomeError::Registry(RegistryError::BackendUnavailable));
        let mut failed = ready(locale, apps(3));
        failed.handle_key(KeyCode::ArrowDown);
        failed.receive(error());
        for (screen, message, role, reload) in [
            (
                HomeScreen::new(locale),
                "home.loading",
                AccessibleRole::ProgressIndicator,
                false,
            ),
            (
                ready(locale, Vec::new()),
                "home.no_apps",
                AccessibleRole::Status,
                false,
            ),
            (failed, "home.apps_error", AccessibleRole::Alert, true),
        ] {
            let mut screen = screen;
            let frame = screen.frame();
            let image = draw_home(&frame, 320, 200);
            let color = if reload {
                ColorRole::Danger
            } else {
                ColorRole::TextSecondary
            };
            assert!(
                find(&image, &text(locale, message), color).is_some(),
                "{message}"
            );
            assert!(find(&image, &text(locale, "home.title"), ColorRole::TextPrimary).is_some());
            assert!(!image.shows_selection && frame.rows.is_empty());
            let items = home_items(&frame);
            assert_eq!(items.len(), 2);
            assert_eq!(
                (items[0].node.role, items[0].node.name.as_str()),
                (role, message)
            );

            for (key, shown) in [
                ("home.key_reload", reload),
                ("search.key_select", false),
                ("search.key_open", false),
                ("search.key_close", true),
            ] {
                let label = find(&image, &text(locale, key), ColorRole::TextSecondary);
                assert_eq!(label.is_some(), shown, "{message} {key}");
            }
            for key in [
                KeyCode::ArrowDown,
                KeyCode::ArrowUp,
                KeyCode::Home,
                KeyCode::End,
            ] {
                assert_eq!(screen.handle_key(key), HomeKeyAction::Ignored);
            }
            assert_eq!(screen.handle_key(KeyCode::Escape), HomeKeyAction::Close);
            let action = screen.handle_key(KeyCode::Enter);
            assert_eq!(action == HomeKeyAction::Reload, reload, "{message}");
            if reload {
                assert_eq!(screen.phase(), HomePhase::Loading);
                assert_eq!(screen.handle_key(KeyCode::Enter), HomeKeyAction::Ignored);
                screen.receive(Ok(with_apps(apps(2))));
                assert_eq!(screen.frame().rows.len(), 2);
            }
        }
    }
}

#[test]
fn arrows_and_ends_move_the_framed_row_and_keep_it_in_view() {
    for locale in LOCALES {
        for height in [200, 90, 60] {
            let mut screen = ready(locale, apps(12));
            let shown = |screen: &HomeScreen, index: usize| {
                let image = draw_home(&screen.frame(), 320, height);
                let name = format!("App {}", 10 + index);
                let (_, y) = find(&image, &name, ColorRole::TextPrimary)
                    .unwrap_or_else(|| panic!("{name} is off screen at {height}"));
                assert_eq!(pixel(&image, 8, y), Some(rgba(ColorRole::Focus)), "{name}");
                assert!(image.shows_selection);
            };
            for index in 0..12 {
                assert_eq!(screen.handle_key(KeyCode::ArrowDown), HomeKeyAction::Redraw);
                shown(&screen, index);
            }
            assert_eq!(
                screen.handle_key(KeyCode::ArrowDown),
                HomeKeyAction::Ignored
            );
            assert_eq!(screen.handle_key(KeyCode::End), HomeKeyAction::Ignored);
            screen.handle_key(KeyCode::ArrowUp);
            shown(&screen, 10);
            screen.handle_key(KeyCode::Home);
            shown(&screen, 0);
            assert_eq!(screen.handle_key(KeyCode::ArrowUp), HomeKeyAction::Ignored);
            screen.handle_key(KeyCode::End);
            shown(&screen, 11);
        }
    }
}

#[test]
fn a_list_with_missing_apps_says_so_and_can_be_loaded_again() {
    for locale in LOCALES {
        let warning = text(locale, "home.apps_incomplete");
        let reload = text(locale, "home.key_reload");
        for count in [0, 2] {
            let mut screen = HomeScreen::new(locale);
            screen.receive(Ok(incomplete(apps(count))));
            let frame = screen.frame();
            assert!(frame.status.ends_with(&warning), "{}", frame.status);
            assert_eq!(frame.rows.len(), count);
            let image = draw_home(&frame, 320, 200);
            for shown in [&frame.status, &reload] {
                let found = find(&image, shown, ColorRole::TextSecondary);
                assert!(found.is_some(), "{shown}");
            }
            let items = home_items(&frame);
            let alerts = items
                .iter()
                .filter(|item| item.node.role == AccessibleRole::Alert);
            let names: Vec<_> = alerts.map(|item| item.node.name.as_str()).collect();
            assert_eq!(names, ["home.apps_incomplete"]);
            assert_eq!(items.len(), if count == 0 { 2 } else { 3 + count });

            assert_eq!(screen.handle_key(KeyCode::Enter), HomeKeyAction::Reload);
            // Until the answer nothing is listed, and Enter asks only once.
            assert_eq!(screen.phase(), HomePhase::Loading);
            assert!(screen.frame().rows.is_empty() && !screen.frame().incomplete);
            assert_eq!(screen.handle_key(KeyCode::Enter), HomeKeyAction::Ignored);
            screen.receive(Ok(with_apps(apps(3))));
            let frame = screen.frame();
            assert!(!frame.status.contains(&warning) && !frame.keys.contains(&reload));
            assert_eq!(screen.handle_key(KeyCode::Enter), HomeKeyAction::Ignored);
        }
    }
}

#[test]
fn a_selected_app_starts_from_a_list_with_missing_apps() {
    let mut screen = HomeScreen::new(Locale::EnUs);
    screen.receive(Ok(incomplete(apps(2))));
    screen.handle_key(KeyCode::ArrowDown);
    let reload = text(Locale::EnUs, "home.key_reload");
    assert!(!screen.frame().keys.contains(&reload));
    let chosen = HomeKeyAction::Launch(apps(1)[0].descriptor.launch_action.clone());
    assert_eq!(screen.handle_key(KeyCode::Enter), chosen);
}

#[test]
fn a_selected_app_that_could_not_be_read_is_selected_when_it_is_back() {
    let chosen = HomeKeyAction::Launch(apps(3)[2].descriptor.launch_action.clone());
    let mut screen = ready(Locale::EnUs, apps(3));
    screen.handle_key(KeyCode::End);
    screen.receive(Ok(incomplete(apps(2))));
    // Enter never starts another app in its place.
    assert!(screen.frame().rows.iter().all(|row| !row.selected));
    assert_eq!(screen.handle_key(KeyCode::Enter), HomeKeyAction::Reload);
    screen.receive(Ok(with_apps(apps(3))));
    assert_eq!(screen.handle_key(KeyCode::Enter), chosen);
}

/// A key is named exactly when pressing it in that state does something.
#[test]
fn the_named_keys_are_the_ones_that_work() {
    for locale in LOCALES {
        for count in 0..3 {
            for first_works in [true, false] {
                for presses in [
                    &[][..],
                    &[KeyCode::ArrowDown],
                    &[KeyCode::ArrowDown, KeyCode::Enter],
                ] {
                    let build = || {
                        let mut list = apps(count);
                        if let (Some(app), false) = (list.first_mut(), first_works) {
                            app.action_availability = AppAvailability::ComingSoon.action_state();
                        }
                        let mut screen = ready(locale, list);
                        for &key in presses {
                            screen.handle_key(key);
                        }
                        screen
                    };
                    let does = |key| build().handle_key(key) != HomeKeyAction::Ignored;
                    let opens =
                        matches!(build().handle_key(KeyCode::Enter), HomeKeyAction::Launch(_));
                    let keys = build().frame().keys;
                    let named = |key| keys.contains(&text(locale, key));
                    let context = format!("{count} {first_works} {presses:?}");
                    let moves = does(KeyCode::ArrowDown) || does(KeyCode::ArrowUp);
                    assert_eq!(named("search.key_select"), moves, "{context}");
                    assert_eq!(named("search.key_open"), opens, "{context}");
                }
            }
        }
    }
}

#[test]
fn tab_opens_search_whatever_became_of_the_app_list() {
    let error = Err(HomeError::Registry(RegistryError::BackendUnavailable));
    for locale in LOCALES {
        let mut failed = HomeScreen::new(locale);
        failed.receive(error.clone());
        let mut refused = ready(locale, apps(1));
        refused.apps_mut()[0].action_availability = AppAvailability::ComingSoon.action_state();
        refused.handle_key(KeyCode::ArrowDown);
        refused.handle_key(KeyCode::Enter);
        for mut screen in [
            HomeScreen::new(locale),
            failed,
            ready(locale, Vec::new()),
            ready(locale, apps(3)),
            refused,
        ] {
            let before = screen.frame();
            let hint = text(locale, "home.key_search");
            let items = screen.items();
            let shortcut = items
                .last()
                .filter(|item| item.node.name.as_str() == "home.key_search")
                .expect("the Search shortcut appears after the app list");
            assert_eq!(shortcut.node.role, AccessibleRole::Command);
            assert_eq!(shortcut.text.as_deref(), Some(hint.as_str()));
            assert!(!shortcut.node.focusable);
            assert!(!shortcut.node.state.focused);
            assert!(!shortcut.node.state.disabled);
            for (width, height) in [(320, 200), (240, 200), (640, 480)] {
                let image = draw_home(&before, width, height);
                assert!(find(&image, &hint, ColorRole::TextSecondary).is_some());
            }
            let action = screen.handle_key(KeyCode::Tab);
            assert_eq!(action, HomeKeyAction::OpenSearch(TypedAction::OpenSearch));
            // Coming back shows Home as it was left.
            assert_eq!(screen.frame(), before);
        }
    }
}

#[test]
fn the_drawn_search_hint_has_a_button_outline() {
    for locale in LOCALES {
        let frame = ready(locale, apps(3)).frame();
        let image = draw_home(&frame, 320, 200);
        let (x, y) = find(&image, &frame.search_key, ColorRole::TextSecondary)
            .expect("the Search entry is readable");
        assert_eq!(pixel(&image, x - 2, y - 2), Some(rgba(ColorRole::Border)));
    }
}

#[test]
fn the_search_hint_never_displaces_anything_else() {
    for locale in LOCALES {
        let mut screen = ready(locale, apps(3));
        screen.handle_key(KeyCode::ArrowDown);
        let frame = screen.frame();
        let mut named = 0;
        // Each key hint alone fits a line from the first width on.
        for width in [120, 160, 240, 320] {
            for height in 1..=200 {
                let image = draw_home(&frame, width, height);
                if find(&image, &frame.search_key, ColorRole::TextSecondary).is_none() {
                    continue;
                }
                named += 1;
                for key in &frame.keys {
                    let shown = find(&image, key, ColorRole::TextSecondary).is_some();
                    assert!(shown, "{key} {width}x{height}");
                }
                let title = find(&image, &frame.title, ColorRole::TextPrimary);
                assert!(title.is_some() && image.shows_selection, "{width}x{height}");
            }
        }
        assert!(named > 0);
    }
}

#[test]
fn small_surfaces_keep_the_row_and_report_when_they_cannot() {
    for locale in LOCALES {
        let mut screen = ready(locale, apps(3));
        screen.handle_key(KeyCode::ArrowDown);
        let frame = screen.frame();
        for height in 1..=120 {
            let image = draw_home(&frame, 320, height);
            let visible = |value: &str, role| find(&image, value, role).is_some();
            let row = visible("App 10", ColorRole::TextPrimary);
            assert_eq!(image.shows_selection, row, "{height}");
            assert_eq!(row, height >= 28, "row at {height}");
            assert_eq!(
                visible(&frame.status, ColorRole::TextSecondary),
                height >= 39
            );
            assert_eq!(
                visible(&frame.keys[0], ColorRole::TextSecondary),
                height >= 55
            );
            assert_eq!(visible(&frame.title, ColorRole::TextPrimary), height >= 73);
        }
        for width in [0, 1, 16, 17, 30, 60, 140] {
            let image = draw_home(&frame, width, 200);
            assert_eq!(image.rgba8.len(), usize::from(width) * 200 * 4);
            assert_eq!(image.shows_selection, width >= 60, "{width}");
        }
    }
}

#[test]
fn a_long_reason_never_pushes_the_selected_app_off_the_image() {
    for locale in LOCALES {
        let mut list = apps(3);
        list[0].action_availability = ActionAvailability::Unlaunchable {
            reason_key: "app.package.launcher_unavailable".to_owned(),
        };
        let mut screen = ready(locale, list);
        screen.handle_key(KeyCode::ArrowDown);
        screen.handle_key(KeyCode::Enter);
        for height in 28..=120 {
            let image = draw_home(&screen.frame(), 90, height);
            assert!(image.shows_selection, "{locale:?} {height}");
        }
    }
}

#[test]
fn an_unknown_reason_uses_the_general_text() {
    for locale in LOCALES {
        let mut list = apps(1);
        list[0].action_availability = ActionAvailability::Unavailable {
            reason_key: "app.not.in.the.catalog".to_owned(),
        };
        let row = ready(locale, list).frame().rows.remove(0);
        assert!(!row.can_launch);
        assert_eq!(row.availability, text(locale, "availability.unavailable"));
    }
}

#[test]
fn an_owner_refusal_keeps_the_app_selected_and_explains_that_it_did_not_open() {
    for locale in LOCALES {
        let mut screen = ready(locale, apps(2));
        screen.handle_key(KeyCode::ArrowDown);
        let frame = screen.frame();
        let chosen = frame.rows.iter().find(|row| row.selected).unwrap();
        let chosen_id = chosen.app_id;
        assert!(screen
            .items()
            .iter()
            .all(|item| item.node.name.as_str() != "home.open_refused"));
        screen.receive_open_refused(chosen_id);

        let frame = screen.frame();
        assert_eq!(frame.status, text(locale, "home.open_refused"));
        let refusal = text(locale, "home.open_refused");
        let error_nodes = screen
            .items()
            .into_iter()
            .filter(|item| item.node.name.as_str() == "home.open_refused")
            .collect::<Vec<_>>();
        assert_eq!(error_nodes.len(), 1);
        assert_eq!(error_nodes[0].node.role, AccessibleRole::Alert);
        let selected = frame.rows.iter().find(|row| row.selected).unwrap();
        assert_eq!(selected.app_id, chosen_id);
        assert_eq!(
            screen.handle_key(KeyCode::Enter),
            HomeKeyAction::Launch(TypedAction::LaunchApp { app_id: chosen_id })
        );
        assert_eq!(screen.handle_key(KeyCode::ArrowDown), HomeKeyAction::Redraw);
        assert!(screen
            .items()
            .iter()
            .all(|item| item.node.name.as_str() != "home.open_refused"));
        assert_ne!(screen.frame().status, refusal);
    }
}

#[test]
fn a_single_app_offers_selection_when_the_arrow_clears_an_owner_refusal() {
    for locale in LOCALES {
        let mut screen = ready(locale, apps(1));
        assert_eq!(screen.handle_key(KeyCode::ArrowDown), HomeKeyAction::Redraw);
        let select = text(locale, "search.key_select");
        assert!(!screen.frame().keys.contains(&select));

        let app_id = screen.frame().rows[0].app_id;
        assert_eq!(
            screen.handle_key(KeyCode::Enter),
            HomeKeyAction::Launch(TypedAction::LaunchApp { app_id })
        );
        screen.receive_open_refused(app_id);
        assert!(screen.frame().keys.contains(&select));

        assert_eq!(screen.handle_key(KeyCode::ArrowUp), HomeKeyAction::Redraw);
        let frame = screen.frame();
        assert!(frame.rows[0].selected);
        assert_ne!(frame.status, text(locale, "home.open_refused"));
        assert!(!frame.keys.contains(&select));
    }
}

#[test]
fn the_public_home_frame_keeps_its_existing_initializer_shape() {
    let frame = HomeFrame {
        phase: HomePhase::Ready,
        title: "Home".to_owned(),
        status: "No apps".to_owned(),
        incomplete: false,
        rows: Vec::new(),
        keys: Vec::new(),
        search_key: String::new(),
    };

    let items = home_items(&frame);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].node.role, AccessibleRole::Status);
}

#[test]
fn each_app_has_a_role_a_name_and_its_reason() {
    for locale in LOCALES {
        let mut list = apps(2);
        list[1].action_availability = AppAvailability::ComingSoon.action_state();
        let mut screen = ready(locale, list);
        screen.handle_key(KeyCode::End);
        let items = home_items(&screen.frame());
        assert_eq!(items[0].node.role, AccessibleRole::List);
        let works = text(locale, "availability.available");
        let reason = text(locale, "availability.coming_soon");
        let expected = [format!("App 10: {works}"), format!("App 11: {reason}")];
        let app_items = &items[1..items.len() - 1];
        assert_eq!(app_items.len(), expected.len());
        for (index, (item, name)) in app_items.iter().zip(&expected).enumerate() {
            let state = item.node.state;
            assert_eq!(item.node.role, AccessibleRole::ListItem);
            assert_eq!(item.text.as_ref(), Some(name));
            assert!(item.node.focusable);
            assert_eq!((state.focused, state.selected), (index == 1, index == 1));
            assert_eq!(state.disabled, index == 1);
        }
    }
}

#[test]
fn every_message_home_can_show_has_glyphs() {
    for locale in LOCALES {
        for (key, message) in LocalizationCatalog.all_strings(locale) {
            let own = [
                "home.title",
                "home.apps_section",
                "home.no_apps",
                "home.loading",
                "home.apps_error",
                "home.open_refused",
                "home.apps_incomplete",
                "home.key_reload",
                "home.key_search",
            ];
            let app = key.starts_with("app.") && !key.ends_with(".description");
            let drawn = own.contains(&key) || app;
            let missing = |character: &char| drawn && glyph(*character) == MISSING_GLYPH;
            let missing: String = message.chars().filter(missing).collect();
            assert!(missing.is_empty(), "{key}: {missing:?} in {message:?}");
        }
    }
}

#[test]
fn localized_home_tiles_keep_their_drawn_label_bound_to_the_same_app_id() {
    let files_id = AppId::from_identifier(b"org.nagi.files");
    let notes_id = AppId::from_identifier(b"org.nagi.notes");
    let known: Vec<HomeApp> = snapshot(demo_app_registry(), demo_capabilities())
        .apps
        .into_iter()
        .filter(|app| [files_id, notes_id].contains(&app.descriptor.app_id))
        .collect();
    assert_eq!(known.len(), 2);

    for (locale, files, notes) in [
        (Locale::EnUs, "Files", "Notes"),
        (Locale::JaJp, "ファイル", "ノート"),
    ] {
        let frame = ready(locale, known.clone()).frame();
        let (image, targets, _) = super::home::draw_home_with_targets(&frame, 320, 200);
        for (id, label) in [(files_id, files), (notes_id, notes)] {
            let row = frame.rows.iter().find(|row| row.app_id == id).unwrap();
            assert_eq!(row.name, label);
            let (x, y) =
                find(&image, label, ColorRole::TextSecondary).expect("localized tile text");
            let target = targets
                .iter()
                .find(|target| target.contains(x as u16, y as u16))
                .unwrap();
            assert_eq!(target.id, id);
        }
    }
}

#[test]
fn terminal_app_name_draws_the_desktop_label_in_both_locales() {
    let terminal_id = AppId::from_identifier(b"com.nagi.terminal");
    let terminal = snapshot(demo_app_registry(), demo_capabilities())
        .apps
        .into_iter()
        .find(|app| app.descriptor.app_id == terminal_id)
        .unwrap();

    for locale in LOCALES {
        let screen = ready(locale, vec![terminal.clone()]);
        let frame = screen.frame();
        assert_eq!(frame.rows[0].name, "Terminal");
        let image = draw_home(&frame, 320, 200);
        assert!(find(&image, "Terminal", ColorRole::TextSecondary).is_some());
    }
}

#[test]
fn terminal_search_renders_the_same_app_label_as_home_in_each_locale() {
    use crate::registry::AppSearchProvider;
    use crate::{SearchContext, SearchIdentity, SearchScreen};

    let terminal_id = AppId::from_identifier(b"com.nagi.terminal");
    let registry = Arc::new(demo_app_registry());
    let provider = AppSearchProvider::new(registry.clone(), true);
    let controller = HomeController::new(
        registry,
        Arc::new(FixtureHomeSource::new(HomeData::default())),
        Arc::new(SearchCoordinator::new(Duration::from_millis(100), 10)),
        vec![Arc::new(provider)],
        true,
    );
    for locale in LOCALES {
        let snapshot = controller.snapshot(locale, demo_capabilities()).unwrap();
        let home = ready(locale, snapshot.apps).frame();
        let label = home
            .rows
            .iter()
            .find(|row| row.app_id == terminal_id)
            .unwrap()
            .name
            .clone();
        assert_eq!(label, "Terminal");

        let mut search = SearchScreen::new(locale);
        search.set_query(&label);
        search.set_surface(320, 200);
        let query = search
            .begin(
                controller.allocate_search_request_id(),
                SearchContext::default(),
                demo_capabilities(),
            )
            .unwrap();
        let id = query.request_id;
        let response = controller.search(query).unwrap();
        let terminal = response
            .results
            .iter()
            .find(|row| row.identity == SearchIdentity::App(terminal_id))
            .unwrap();
        let result_id = terminal.result_id;
        assert!(search.receive(id, Ok(response)));
        let frame = search.frame();
        let row = frame
            .rows
            .iter()
            .find(|row| row.result_id == result_id)
            .unwrap();
        assert_eq!(row.title, label);
        assert!(!row.can_open, "availability belongs to the app descriptor");
        assert!(find(&draw(&frame, 320, 200), &label, ColorRole::TextPrimary).is_some());
    }
}

#[test]
fn home_pointer_targets_follow_the_drawn_apps_after_scrolling() {
    let mut screen = ready(Locale::EnUs, apps(9));
    screen.handle_key(KeyCode::End);
    let frame = screen.frame();
    let (image, targets, _) = super::home::draw_home_with_targets(&frame, 320, 200);
    assert_eq!(
        targets.last().map(|hit| hit.id),
        frame.rows.last().map(|row| row.app_id)
    );
    assert!(!targets.iter().any(|hit| hit.id == frame.rows[0].app_id));
    for target in targets {
        let row = frame
            .rows
            .iter()
            .find(|row| row.app_id == target.id)
            .unwrap();
        let (x, y) = find(&image, &row.name, ColorRole::TextPrimary).unwrap();
        assert!(target.contains(x as u16, y as u16), "{}", row.name);
        assert!(!target.contains(0, y as u16));
    }
    let (_, tiny_targets, _) = super::home::draw_home_with_targets(&frame, 24, 200);
    assert!(tiny_targets.is_empty());
}

#[test]
fn home_focus_and_click_target_return_when_the_selected_app_title_fits() {
    let mut installed = apps(1);
    installed[0].descriptor.manifest_name_fallback = Some("カレンダー".to_owned());
    let app_id = installed[0].descriptor.app_id;
    let mut frame = ready(Locale::JaJp, installed).frame();
    frame.rows[0].selected = false;
    let (plain, _, _) = super::home::draw_home_with_targets(&frame, 50, 200);
    frame.rows[0].selected = true;
    let (narrow, targets, _) = super::home::draw_home_with_targets(&frame, 50, 200);
    assert!(targets.is_empty());
    assert!(!narrow.shows_selection);
    assert!(narrow.rgba8 == plain.rgba8);

    let (wide, targets, _) = super::home::draw_home_with_targets(&frame, 320, 200);
    assert!(wide.shows_selection);
    let (x, y) = find(&wide, "カレンダー", ColorRole::TextPrimary).expect("visible app title");
    let [target] = targets.as_slice() else {
        panic!("expected only one app target");
    };
    assert_eq!(target.id, app_id);
    assert!(target.contains(x as u16, y as u16));
    assert_eq!(pixel(&wide, 8, y), Some(rgba(ColorRole::Focus)));
}
