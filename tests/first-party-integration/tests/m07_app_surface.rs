use nagi_first_party_integration::{
    host_preview_capabilities, insert_preview_file, IntegratedHost, OpenedObject,
};
use nagi_home_search::search::{ProviderIssue, ProviderIssueKind};
use nagi_home_search::surface::{category_list_node, category_nodes, draw, field_node};
use nagi_home_search::{
    Locale, LocalizationCatalog, SearchCategory, SearchContext, SearchKey, SearchKeyAction,
    SearchPhase, SearchScreen,
};
use nagi_ui::interaction::KeyCode;
use nagi_ui::{AccessibleRole, KeyboardOperation};

fn host_with_results() -> IntegratedHost {
    let host = IntegratedHost::new().unwrap();
    host.notes
        .create_note("旅行 plan")
        .unwrap()
        .flush()
        .unwrap();
    insert_preview_file(
        host.files.lock().unwrap().provider_mut(),
        "旅行 budget.txt",
        b"budget",
    )
    .unwrap();
    host
}

fn search(host: &IntegratedHost, screen: &mut SearchScreen, text: &str) {
    screen.set_query(text);
    let query = screen
        .begin(
            host.home.allocate_search_request_id(),
            SearchContext::default(),
            host_preview_capabilities(),
        )
        .unwrap();
    let request_id = query.request_id;
    assert!(screen.receive(request_id, host.home.search(query)));
}

#[test]
fn search_renders_notes_and_files_results_in_both_locales_at_bounded_sizes() {
    let host = host_with_results();
    let mut images = Vec::new();
    for locale in [Locale::EnUs, Locale::JaJp] {
        let mut screen = SearchScreen::new(locale);
        screen.set_surface(320, 200);
        search(&host, &mut screen, "旅行");
        assert_eq!(
            screen.handle_key(SearchKey::Navigation(KeyCode::ArrowDown)),
            SearchKeyAction::Redraw
        );
        assert_eq!(screen.frame().rows.len(), 2);

        let mut locale_image = None;
        for (width, height) in [(320, 200), (240, 160), (160, 120)] {
            screen.set_surface(width, height);
            let frame = screen.frame();
            assert!(frame.issues.is_empty(), "{locale:?}: {:?}", frame.issues);
            assert!(
                !frame.title.starts_with("search."),
                "{locale:?}: {}",
                frame.title
            );
            let image = draw(&frame, width, height);
            assert_eq!((image.width, image.height), (width, height));
            assert_eq!(
                image.rgba8.len(),
                usize::from(width) * usize::from(height) * 4
            );
            assert!(image.shows_selection, "{locale:?} {width}x{height}");
            locale_image.get_or_insert_with(|| image);
        }
        images.push(locale_image.unwrap());
    }
    assert_ne!(images[0].rgba8, images[1].rgba8);
}

#[test]
fn search_components_expose_accessibility_metadata_and_roving_focus() {
    let host = host_with_results();
    for locale in [Locale::EnUs, Locale::JaJp] {
        let mut screen = SearchScreen::new(locale);
        screen.set_surface(320, 200);
        search(&host, &mut screen, "旅行");
        let frame = screen.frame();

        let field = field_node(&frame);
        assert_eq!(field.role, AccessibleRole::SearchBox);
        assert_eq!(field.name.as_str(), "search.search_placeholder");
        assert!(field.state.focused);
        assert!(field.focusable);
        assert_eq!(field.keyboard, KeyboardOperation::EditText);

        let list = category_list_node(&frame).unwrap();
        assert_eq!(list.role, AccessibleRole::TabList);
        assert!(!list.focusable);
        assert_eq!(list.keyboard, KeyboardOperation::RovingFocus);
        let nodes = category_nodes(&frame);
        assert_eq!(nodes.len(), frame.categories.len());
        assert!(nodes.len() >= 3);
        for (node, tab) in nodes.iter().zip(&frame.categories) {
            assert_eq!(node.role, AccessibleRole::Tab);
            assert_eq!(
                node.name.as_str(),
                tab.category
                    .map_or("search.category.everything", |category| category
                        .localization_key())
            );
            assert_eq!(node.state.selected, tab.selected);
            assert_eq!(node.state.focused, tab.selected && frame.categories_focused);
            assert_eq!(node.focusable, tab.selected);
            assert_eq!(node.keyboard, KeyboardOperation::RovingFocus);
        }

        assert_eq!(
            screen.handle_key(SearchKey::Navigation(KeyCode::Tab)),
            SearchKeyAction::Redraw
        );
        let frame = screen.frame();
        assert!(!field_node(&frame).state.focused);
        let nodes = category_nodes(&frame);
        assert_eq!(nodes.iter().filter(|node| node.state.selected).count(), 1);
        assert_eq!(nodes.iter().filter(|node| node.state.focused).count(), 1);
        for (node, tab) in nodes.iter().zip(&frame.categories) {
            assert_eq!(node.state.selected, tab.selected);
            assert_eq!(node.state.focused, tab.selected);
            assert_eq!(node.focusable, tab.selected);
        }
    }
}

#[test]
fn search_keyboard_opens_the_result_from_the_focused_category() {
    let host = host_with_results();
    for locale in [Locale::EnUs, Locale::JaJp] {
        let mut screen = SearchScreen::new(locale);
        screen.set_surface(320, 200);
        search(&host, &mut screen, "旅行");

        assert_eq!(
            screen.handle_key(SearchKey::Navigation(KeyCode::Tab)),
            SearchKeyAction::Redraw
        );
        for category in [SearchCategory::Files, SearchCategory::Notes] {
            assert_eq!(
                screen.handle_key(SearchKey::Navigation(KeyCode::ArrowRight)),
                SearchKeyAction::Redraw
            );
            let frame = screen.frame();
            let [row] = frame.rows.as_slice() else {
                panic!("expected one result for {category:?}: {:?}", frame.rows);
            };
            assert_eq!(row.category, category);
            let focused = category_nodes(&frame)
                .into_iter()
                .find(|node| node.state.focused)
                .unwrap();
            assert_eq!(focused.name.as_str(), category.localization_key());

            assert_eq!(
                screen.handle_key(SearchKey::Navigation(KeyCode::Enter)),
                SearchKeyAction::Ignored
            );
            assert_eq!(
                screen.handle_key(SearchKey::Navigation(KeyCode::ArrowDown)),
                SearchKeyAction::Redraw
            );
            let SearchKeyAction::Open(action) =
                screen.handle_key(SearchKey::Navigation(KeyCode::Enter))
            else {
                panic!("expected to open the selected {category:?} result");
            };
            match (
                category,
                host.open(&action, &host_preview_capabilities()).unwrap(),
            ) {
                (SearchCategory::Files, OpenedObject::File { entry, contents }) => {
                    assert_eq!(entry.name.as_str(), "旅行 budget.txt");
                    assert_eq!(contents, b"budget");
                }
                (SearchCategory::Notes, OpenedObject::Note(note)) => {
                    assert_eq!(note.note().title, "旅行 plan");
                }
                _ => panic!("opened the wrong category"),
            }
        }
    }
}

#[test]
fn typing_with_category_focus_drops_the_old_selection_and_late_results() {
    let host = host_with_results();
    let mut screen = SearchScreen::new(Locale::JaJp);
    screen.set_surface(320, 200);
    search(&host, &mut screen, "旅行");
    let begin = |screen: &mut SearchScreen| {
        screen
            .begin(
                host.home.allocate_search_request_id(),
                SearchContext::default(),
                host_preview_capabilities(),
            )
            .unwrap()
    };
    let old_request = begin(&mut screen);
    let old_id = old_request.request_id;
    let earlier_results = host.home.search(old_request).unwrap();
    assert!(screen.receive(old_id, Ok(earlier_results.clone())));

    assert_eq!(
        screen.handle_key(SearchKey::Navigation(KeyCode::Tab)),
        SearchKeyAction::Redraw
    );
    assert_eq!(
        screen.handle_key(SearchKey::Navigation(KeyCode::ArrowRight)),
        SearchKeyAction::Redraw
    );
    assert_eq!(
        screen.handle_key(SearchKey::Navigation(KeyCode::ArrowDown)),
        SearchKeyAction::Redraw
    );
    assert!(screen.frame().rows[0].selected);
    assert_eq!(
        screen.handle_key(SearchKey::Text('券')),
        SearchKeyAction::Search
    );

    let new_request = begin(&mut screen);
    let new_id = new_request.request_id;
    let current_results = host.home.search(new_request);
    assert!(screen.receive(new_id, current_results));
    let frame = screen.frame();
    assert_eq!(frame.query, "旅行券");
    assert!(frame.rows.is_empty());
    assert!(field_node(&frame).state.focused);
    assert!(category_list_node(&frame).is_none());
    assert!(!screen.receive(old_id, Ok(earlier_results)));
    assert_eq!(
        screen.handle_key(SearchKey::Navigation(KeyCode::Enter)),
        SearchKeyAction::Ignored
    );
    assert_eq!(
        draw(&screen.frame(), 320, 200).rgba8,
        draw(&frame, 320, 200).rgba8
    );
}

#[test]
fn a_compact_search_surface_returns_focus_to_the_field_and_keeps_its_filter() {
    let host = host_with_results();
    for locale in [Locale::EnUs, Locale::JaJp] {
        let mut screen = SearchScreen::new(locale);
        screen.set_surface(320, 200);
        search(&host, &mut screen, "旅行");
        for key in [KeyCode::Tab, KeyCode::ArrowRight, KeyCode::ArrowDown] {
            assert_eq!(
                screen.handle_key(SearchKey::Navigation(key)),
                SearchKeyAction::Redraw
            );
        }
        let original = screen.frame();
        assert_eq!(original.rows.len(), 1);
        assert_eq!(original.rows[0].category, SearchCategory::Files);
        assert!(original.rows[0].selected);
        assert!(!field_node(&original).state.focused);

        screen.set_surface(74, 200);
        let compact = screen.frame();
        assert!(category_list_node(&compact).is_none());
        assert!(field_node(&compact).state.focused);
        assert_eq!(compact.rows, original.rows);
        assert_eq!(
            screen.handle_key(SearchKey::Navigation(KeyCode::ArrowLeft)),
            SearchKeyAction::Redraw
        );
        assert_eq!(screen.frame().caret, "旅".len());
        assert_eq!(screen.frame().rows, original.rows);

        screen.set_surface(320, 200);
        let restored = screen.frame();
        assert!(field_node(&restored).state.focused);
        assert!(draw(&restored, 320, 200).shows_selection);
        let SearchKeyAction::Open(action) =
            screen.handle_key(SearchKey::Navigation(KeyCode::Enter))
        else {
            panic!("resizing must preserve the visible file selection");
        };
        let OpenedObject::File { contents, .. } =
            host.open(&action, &host_preview_capabilities()).unwrap()
        else {
            panic!("resizing must not change the selected object");
        };
        assert_eq!(contents, b"budget");
    }
}

#[test]
fn partial_search_still_opens_available_files_and_retries_for_missing_notes() {
    let host = host_with_results();
    for locale in [Locale::EnUs, Locale::JaJp] {
        let mut screen = SearchScreen::new(locale);
        screen.set_surface(320, 200);
        screen.set_query("旅行");
        let begin = |screen: &mut SearchScreen| {
            screen
                .begin(
                    host.home.allocate_search_request_id(),
                    SearchContext::default(),
                    host_preview_capabilities(),
                )
                .unwrap()
        };
        let query = begin(&mut screen);
        let id = query.request_id;
        let mut partial = host.home.search(query).unwrap();
        let notes = partial
            .results
            .iter()
            .find(|row| row.category == SearchCategory::Notes)
            .unwrap()
            .provider_id
            .clone();
        partial
            .results
            .retain(|row| row.category != SearchCategory::Notes);
        partial.provider_issues.push(ProviderIssue {
            provider_id: notes,
            kind: ProviderIssueKind::TimedOut,
        });
        assert!(screen.receive(id, Ok(partial)));

        let incomplete = LocalizationCatalog.resolve("search.incomplete", locale);
        let frame = screen.frame();
        assert!(frame.status.ends_with(&incomplete));
        assert_eq!(frame.rows.len(), 1);
        assert_eq!(frame.rows[0].category, SearchCategory::Files);
        screen.handle_key(SearchKey::Navigation(KeyCode::ArrowDown));
        let SearchKeyAction::Open(file) = screen.handle_key(SearchKey::Navigation(KeyCode::Enter))
        else {
            panic!("the partial response must still allow the selected file to open");
        };
        let OpenedObject::File { contents, .. } =
            host.open(&file, &host_preview_capabilities()).unwrap()
        else {
            panic!("the visible result must be the file");
        };
        assert_eq!(contents, b"budget");

        screen.set_category(Some(SearchCategory::Notes));
        assert!(screen.frame().rows.is_empty());
        assert!(screen.frame().status.ends_with(&incomplete));
        assert_eq!(
            screen.handle_key(SearchKey::Navigation(KeyCode::Enter)),
            SearchKeyAction::Search
        );
        let query = begin(&mut screen);
        let id = query.request_id;
        assert!(screen.receive(id, host.home.search(query)));
        let final_frame = screen.frame();
        assert!(final_frame.issues.is_empty());
        assert!(!final_frame.status.ends_with(&incomplete));
        assert_eq!(final_frame.rows.len(), 1);
        assert_eq!(final_frame.rows[0].title, "旅行 plan");
    }
}

#[test]
fn search_keeps_waiting_when_a_current_delivery_contains_an_older_reply() {
    let host = host_with_results();
    let mut screen = SearchScreen::new(Locale::JaJp);
    screen.set_surface(320, 200);
    let begin = |screen: &mut SearchScreen, text: &str| {
        screen.set_query(text);
        screen
            .begin(
                host.home.allocate_search_request_id(),
                SearchContext::default(),
                host_preview_capabilities(),
            )
            .unwrap()
    };
    let old = begin(&mut screen, "budget");
    let cancelled = old.cancellation.clone();
    let old_reply = host.home.search(old).unwrap();
    assert_eq!(old_reply.results.len(), 1);
    assert_eq!(old_reply.results[0].category, SearchCategory::Files);
    let current = begin(&mut screen, "plan");
    let current_id = current.request_id;
    assert!(cancelled.is_cancelled());
    let loading = draw(&screen.frame(), 320, 200);

    assert!(!screen.receive(current_id, Ok(old_reply)));
    let still_loading = screen.frame();
    assert_eq!(still_loading.phase, SearchPhase::Loading);
    assert_eq!(still_loading.query, "plan");
    assert!(still_loading.rows.is_empty());
    assert_eq!(draw(&still_loading, 320, 200).rgba8, loading.rgba8);
    assert_eq!(
        screen.handle_key(SearchKey::Navigation(KeyCode::Enter)),
        SearchKeyAction::Ignored
    );

    assert!(screen.receive(current_id, host.home.search(current)));
    let frame = screen.frame();
    assert_eq!(frame.phase, SearchPhase::Ready);
    assert_eq!(frame.rows.len(), 1);
    assert_eq!(frame.rows[0].title, "旅行 plan");
    assert_eq!(frame.rows[0].category, SearchCategory::Notes);
}

#[test]
fn a_failed_current_search_can_retry_without_opening_a_previous_result() {
    use nagi_home_search::search::SearchError;

    let host = host_with_results();
    let mut screen = SearchScreen::new(Locale::JaJp);
    screen.set_surface(320, 200);
    search(&host, &mut screen, "旅行");
    screen.select_next();
    assert!(screen.selected_result().is_some());
    let begin = || host.home.allocate_search_request_id();
    let request = screen
        .begin(
            begin(),
            SearchContext::default(),
            host_preview_capabilities(),
        )
        .unwrap();
    assert!(screen.receive(request.request_id, Err(SearchError::Cancelled)));
    let error = screen.frame();
    assert_eq!(screen.phase(), SearchPhase::Failed);
    assert!(error.rows.is_empty());
    assert!(field_node(&error).state.focused);
    assert!(screen.open_selected().is_err());
    assert_eq!(
        screen.handle_key(SearchKey::Navigation(KeyCode::Enter)),
        SearchKeyAction::Search
    );

    let retry = screen
        .begin(
            begin(),
            SearchContext::default(),
            host_preview_capabilities(),
        )
        .unwrap();
    assert!(!screen.receive(request.request_id, Err(SearchError::Cancelled)));
    assert!(screen.receive(retry.request_id, host.home.search(retry)));
    assert_eq!(screen.phase(), SearchPhase::Ready);
    assert_eq!(screen.frame().rows.len(), 2);
    assert!(screen.selected_result().is_none());
}

#[test]
fn clearing_search_to_blank_retires_pending_work_without_opening_the_previous_selection() {
    let host = host_with_results();
    let mut screen = SearchScreen::new(Locale::JaJp);
    screen.set_surface(320, 200);
    search(&host, &mut screen, "旅行");
    screen.select_next();
    let request = screen
        .begin(
            host.home.allocate_search_request_id(),
            SearchContext::default(),
            host_preview_capabilities(),
        )
        .unwrap();
    let id = request.request_id;
    let cancellation = request.cancellation.clone();
    let result = host.home.search(request);

    screen.set_query(" \u{3000} ");
    assert!(cancellation.is_cancelled());
    assert!(screen
        .begin(
            host.home.allocate_search_request_id(),
            SearchContext::default(),
            host_preview_capabilities(),
        )
        .is_none());
    assert!(!screen.receive(id, result));
    assert_eq!(screen.phase(), SearchPhase::Idle);
    assert!(screen.frame().rows.is_empty());
    assert!(screen.open_selected().is_err());
    assert_eq!(
        screen.handle_key(SearchKey::Navigation(KeyCode::Enter)),
        SearchKeyAction::Ignored
    );
}

#[test]
fn search_keeps_same_named_files_and_notes_distinct_through_opening() {
    let host = IntegratedHost::new().unwrap();
    let title = "同じ名前";
    host.notes.create_note(title).unwrap().flush().unwrap();
    insert_preview_file(
        host.files.lock().unwrap().provider_mut(),
        title,
        b"distinct file",
    )
    .unwrap();
    let mut screen = SearchScreen::new(Locale::JaJp);
    screen.set_surface(320, 200);
    search(&host, &mut screen, title);
    let all = screen.frame();
    assert_eq!(all.rows.len(), 2);
    assert!(all.rows.iter().all(|row| row.title == title));
    assert_ne!(all.rows[0].result_id, all.rows[1].result_id);

    for category in [SearchCategory::Files, SearchCategory::Notes] {
        screen.set_category(Some(category));
        assert!(screen.open_selected().is_err());
        screen.select_next();
        let action = screen.open_selected().unwrap();
        match (
            category,
            host.open(&action, &host_preview_capabilities()).unwrap(),
        ) {
            (SearchCategory::Files, OpenedObject::File { entry, contents }) => {
                assert_eq!(entry.name.as_str(), title);
                assert_eq!(contents, b"distinct file");
            }
            (SearchCategory::Notes, OpenedObject::Note(note)) => {
                assert_eq!(note.note().title, title)
            }
            _ => panic!("the open action did not resolve to {category:?}"),
        }
    }
}
