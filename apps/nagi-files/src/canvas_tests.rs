use super::*;
use crate::{EntryAvailability, FileEntry, FileName, FilesViewState, Location, ResourceId};

#[derive(Clone, Debug, Eq, PartialEq)]
enum DrawCommand {
    Fill(FilesCanvasRect, ColorRole),
    Frame(FilesCanvasRect, ColorRole),
    Text(FilesCanvasRect, String, TypeRole, ColorRole),
}

#[derive(Default)]
struct RecordingCanvas {
    commands: Vec<DrawCommand>,
}

impl FilesCanvas for RecordingCanvas {
    fn fill_rect(&mut self, bounds: FilesCanvasRect, color: ColorRole) {
        self.commands.push(DrawCommand::Fill(bounds, color));
    }

    fn frame_rect(&mut self, bounds: FilesCanvasRect, color: ColorRole) {
        self.commands.push(DrawCommand::Frame(bounds, color));
    }

    fn text(
        &mut self,
        bounds: FilesCanvasRect,
        value: &str,
        typography: TypeRole,
        color: ColorRole,
    ) {
        self.commands.push(DrawCommand::Text(
            bounds,
            value.to_owned(),
            typography,
            color,
        ));
    }
}

#[test]
fn draws_selected_layout_and_inspector_through_canvas() {
    let id = ResourceId(41);
    let entry = FileEntry {
        id,
        name: FileName::parse("quarterly-plan.md").unwrap(),
        location: Location::root(),
        kind: EntryKind::File,
        size_bytes: Some(42),
        created_at: None,
        modified_at: None,
        tags: Vec::new(),
        availability: EntryAvailability::Available,
    };
    let mut state = FilesViewState::new(Location::root());
    state.entries.push(entry);
    state.select(id, false).unwrap();
    let layout = state.layout();

    let mut canvas = RecordingCanvas::default();
    draw_three_pane(
        &mut canvas,
        FilesCanvasRect::new(0, 0, 380, 200),
        &layout,
        localization::text(Locale::EnUs, "files.empty").unwrap(),
        Locale::EnUs,
    );

    assert!(canvas.commands.iter().any(|command| matches!(
        command,
        DrawCommand::Text(_, value, _, _) if value == "Resources"
    )));
    assert!(canvas.commands.iter().any(|command| matches!(
        command,
        DrawCommand::Text(_, value, _, _) if value.contains("quarterly-plan.md")
    )));
    assert!(canvas.commands.iter().any(|command| matches!(
        command,
        DrawCommand::Text(_, value, _, _) if value == "Metadata"
    )));
    assert!(canvas.commands.iter().any(|command| matches!(
        command,
        DrawCommand::Text(_, value, _, _) if value == "Kind: File"
    )));
    assert!(canvas.commands.iter().any(|command| matches!(
        command,
        DrawCommand::Text(_, value, _, _) if value == "Size"
    )));
    assert!(canvas.commands.iter().any(|command| matches!(
        command,
        DrawCommand::Text(_, value, _, _) if value == "42 B"
    )));
    assert!(canvas.commands.iter().any(|command| matches!(
        command,
        DrawCommand::Text(_, value, _, _) if value == "Home"
    )));
    assert!(canvas
        .commands
        .iter()
        .any(|command| matches!(command, DrawCommand::Fill(_, ColorRole::Selection))));
    assert!(canvas
        .commands
        .iter()
        .any(|command| matches!(command, DrawCommand::Frame(_, ColorRole::Focus))));
}

#[test]
fn resource_hit_test_matches_drawn_row_bounds_and_ignores_adjacent_pixels() {
    let id = ResourceId(42);
    let entry = FileEntry {
        id,
        name: FileName::parse("report.txt").unwrap(),
        location: Location::root(),
        kind: EntryKind::File,
        size_bytes: Some(12),
        created_at: None,
        modified_at: None,
        tags: Vec::new(),
        availability: EntryAvailability::Available,
    };
    let mut state = FilesViewState::new(Location::root());
    state.entries.push(entry);
    state.select(id, false).unwrap();
    let layout = state.layout();
    let bounds = FilesCanvasRect::new(0, 0, 320, 200);
    let mut canvas = RecordingCanvas::default();
    draw_three_pane(
        &mut canvas,
        bounds,
        &layout,
        localization::text(Locale::EnUs, "files.empty").unwrap(),
        Locale::EnUs,
    );
    let row = canvas
        .commands
        .iter()
        .find_map(|command| match command {
            DrawCommand::Fill(bounds, ColorRole::Selection) => Some(*bounds),
            _ => None,
        })
        .expect("selected resource row has a visible highlight");

    assert_eq!(hit_test_resource(bounds, &layout, row.x, row.y), Some(id));
    assert_eq!(
        hit_test_resource(
            bounds,
            &layout,
            row.x + row.width - 1,
            row.y + row.height - 1
        ),
        Some(id)
    );
    assert_eq!(hit_test_resource(bounds, &layout, row.x - 1, row.y), None);
    assert_eq!(
        hit_test_resource(bounds, &layout, row.x + row.width, row.y),
        None
    );
    assert_eq!(
        hit_test_resource(bounds, &layout, row.x, row.y + row.height),
        None
    );
}

fn text_file(id: u128, name: &str) -> FileEntry {
    FileEntry {
        id: ResourceId(id),
        name: FileName::parse(name).unwrap(),
        location: Location::root(),
        kind: EntryKind::File,
        size_bytes: Some(1),
        created_at: None,
        modified_at: None,
        tags: Vec::new(),
        availability: EntryAvailability::Available,
    }
}

fn draw(state: &FilesViewState, bounds: FilesCanvasRect, locale: Locale) -> RecordingCanvas {
    let mut canvas = RecordingCanvas::default();
    draw_three_pane(&mut canvas, bounds, &state.layout(), "", locale);
    canvas
}

fn row_bounds(canvas: &RecordingCanvas, label: &str) -> Option<FilesCanvasRect> {
    canvas.commands.iter().find_map(|command| match command {
        DrawCommand::Text(bounds, value, _, _) if value == label => Some(*bounds),
        _ => None,
    })
}

#[test]
fn focused_row_stays_visible_and_hit_testable_in_a_list_longer_than_the_pane() {
    let bounds = FilesCanvasRect::new(0, 0, 320, 200);
    let mut state = FilesViewState::new(Location::root());
    for index in 0..40 {
        state
            .entries
            .push(text_file(index + 1, &format!("item-{index:02}")));
    }

    let top = draw(&state, bounds, Locale::EnUs);
    assert!(row_bounds(&top, "F: item-00").is_some());
    assert!(row_bounds(&top, "F: item-39").is_none());

    for index in [39_u128, 20, 0] {
        let id = ResourceId(index + 1);
        state.select(id, false).unwrap();
        let canvas = draw(&state, bounds, Locale::EnUs);
        let row = row_bounds(&canvas, &format!("F: item-{index:02}"))
            .expect("the focused row must be drawn");
        assert_eq!(
            hit_test_resource(bounds, &state.layout(), row.x, row.y),
            Some(id)
        );
    }
}

#[test]
fn focus_frame_marks_only_the_focused_row_of_a_multiple_selection() {
    let mut state = FilesViewState::new(Location::root());
    state.entries = vec![text_file(1, "first"), text_file(2, "second")];
    state.select(ResourceId(1), false).unwrap();
    state.select(ResourceId(2), true).unwrap();
    let canvas = draw(&state, FilesCanvasRect::new(0, 0, 320, 200), Locale::EnUs);

    let selected = canvas
        .commands
        .iter()
        .filter(|command| matches!(command, DrawCommand::Fill(_, ColorRole::Selection)))
        .count();
    let framed: Vec<_> = canvas
        .commands
        .iter()
        .filter_map(|command| match command {
            DrawCommand::Frame(bounds, ColorRole::Focus) => Some(*bounds),
            _ => None,
        })
        .collect();
    assert_eq!(selected, 2);
    assert_eq!(framed.len(), 1);
    assert_eq!(
        framed[0].y,
        row_bounds(&canvas, "F: second").expect("second row").y
    );
}

#[test]
fn breadcrumb_root_follows_the_locale_and_folder_names_stay_as_stored() {
    let state = FilesViewState::new(Location::parse("Home/資料").unwrap());
    let bounds = FilesCanvasRect::new(0, 0, 320, 200);
    for (locale, expected) in [
        (Locale::EnUs, "Home - Home - 資料"),
        (Locale::JaJp, "ホーム - Home - 資料"),
    ] {
        let canvas = draw(&state, bounds, locale);
        assert!(row_bounds(&canvas, expected).is_some(), "{expected}");
    }
}

fn assert_within(inner: FilesCanvasRect, outer: FilesCanvasRect) {
    assert!(
        inner.x >= outer.x
            && inner.y >= outer.y
            && inner.x + inner.width <= outer.x + outer.width
            && inner.y + inner.height <= outer.y + outer.height,
        "{inner:?} is outside {outer:?}"
    );
}

#[test]
fn low_screen_draw_commands_stay_inside_the_assigned_bounds() {
    let mut state = FilesViewState::new(Location::parse("Home/資料").unwrap());
    state.entries.push(text_file(41, "report.txt"));
    state.select(ResourceId(41), false).unwrap();
    for height in [1, 2, 8, 22, 27, 32, 44, 64] {
        let outer = FilesCanvasRect::new(10, 20, 320, height);
        let canvas = draw(&state, outer, Locale::JaJp);
        for command in &canvas.commands {
            let bounds = match command {
                DrawCommand::Fill(bounds, _)
                | DrawCommand::Frame(bounds, _)
                | DrawCommand::Text(bounds, _, _, _) => *bounds,
            };
            assert_within(bounds, outer);
        }
    }
}

#[test]
fn low_inspector_never_draws_a_label_without_its_value() {
    let mut state = FilesViewState::new(Location::root());
    let mut entry = text_file(42, "report.txt");
    entry.size_bytes = Some(42);
    entry.location = Location::parse("reports/current").unwrap();
    state.entries.push(entry);
    state.select(ResourceId(42), false).unwrap();
    let layout = state.layout();

    for height in 0..=180 {
        let mut canvas = RecordingCanvas::default();
        draw_inspector(
            &mut canvas,
            FilesCanvasRect::new(0, 0, 120, height),
            &layout,
            Locale::EnUs,
        );
        let texts = canvas.commands.iter().filter_map(|command| match command {
            DrawCommand::Text(_, value, _, _) => Some(value.as_str()),
            _ => None,
        });
        let texts: Vec<_> = texts.collect();
        assert_eq!(
            texts.contains(&"Size"),
            texts.contains(&"42 B"),
            "orphan Size pair at height {height}"
        );
        assert_eq!(
            texts.contains(&"Location"),
            texts.iter().any(|value| value.ends_with("current")),
            "orphan Location pair at height {height}"
        );
    }
}

#[test]
fn deep_breadcrumbs_keep_the_current_folder_at_the_end() {
    let state =
        FilesViewState::new(Location::parse("projects/2031/planning/reports/current").unwrap());
    let bounds = FilesCanvasRect::new(0, 0, 320, 200);
    for (locale, expected) in [
        (Locale::EnUs, "Home - … - reports - current"),
        (Locale::JaJp, "ホーム - … - reports - current"),
    ] {
        let canvas = draw(&state, bounds, locale);
        assert!(row_bounds(&canvas, expected).is_some(), "{expected}");
    }
}

fn caption_width_without_renderer(value: &str) -> i32 {
    value
        .chars()
        .map(|character| if character.is_ascii() { 7 } else { 10 })
        .sum()
}

#[test]
fn long_breadcrumbs_fit_the_drawn_width_while_keeping_the_current_name() {
    for (locale, location, current) in [
        (
            Locale::EnUs,
            "archive/2031/planning/reports/quarterly-operations-review/final-report.txt",
            "final-report.txt",
        ),
        (
            Locale::JaJp,
            "資料/2031/計画/報告/四半期運営レビューと将来計画/最終報告書",
            "最終報告書",
        ),
    ] {
        let state = FilesViewState::new(Location::parse(location).unwrap());
        let canvas = draw(&state, FilesCanvasRect::new(0, 0, 320, 200), locale);
        let (breadcrumb, value) = canvas
            .commands
            .iter()
            .find_map(|command| match command {
                DrawCommand::Text(bounds, value, _, _) if bounds.y == 2 => Some((*bounds, value)),
                _ => None,
            })
            .expect("breadcrumb is drawn");

        assert!(value.ends_with(current), "{value}");
        assert!(caption_width_without_renderer(value) <= breadcrumb.width);
    }
}

#[test]
fn long_resource_rows_keep_distinct_name_endings_and_hit_targets() {
    let bounds = FilesCanvasRect::new(0, 0, 320, 200);
    let mut state = FilesViewState::new(Location::root());
    for (id, ending) in [(41, "原本.txt"), (42, "控え.txt")] {
        state.entries.push(text_file(
            id,
            &format!("共有フォルダーに置いた長い名前の年度末報告書{ending}"),
        ));
    }
    let canvas = draw(&state, bounds, Locale::JaJp);
    let layout = state.layout();
    for (id, ending) in [(41, "原本.txt"), (42, "控え.txt")] {
        let (row, label) = canvas
            .commands
            .iter()
            .find_map(|command| match command {
                DrawCommand::Text(row, label, _, _)
                    if label.starts_with("F: ") && label.ends_with(ending) =>
                {
                    Some((*row, label))
                }
                _ => None,
            })
            .expect("the row retains its kind marker and distinct name ending");
        assert!(caption_width_without_renderer(label) <= row.width);
        assert_eq!(
            hit_test_resource(bounds, &layout, row.x, row.y),
            Some(ResourceId(id))
        );
    }
}

#[test]
fn hidden_resource_rows_do_not_accept_pointer_hits_at_the_pane_cutoff() {
    let id = ResourceId(44);
    let mut state = FilesViewState::new(Location::root());
    state.entries.push(text_file(44, "report.txt"));
    state.select(id, false).unwrap();
    let layout = state.layout();

    for width in [44, 47, 48, 142] {
        let bounds = FilesCanvasRect::new(0, 0, width, 200);
        let canvas = draw(&state, bounds, Locale::EnUs);
        assert!(!canvas.commands.iter().any(|command| matches!(
            command,
            DrawCommand::Text(_, value, _, _) if value.starts_with("F: ")
        )));
        let resources = pane_bounds(bounds)[1];
        assert_eq!(
            hit_test_resource(
                bounds,
                &layout,
                resources.x + 3,
                resources.y + PANE_TITLE_HEIGHT,
            ),
            None
        );
    }

    let bounds = FilesCanvasRect::new(0, 0, 143, 200);
    let canvas = draw(&state, bounds, Locale::EnUs);
    let row = row_bounds(&canvas, "F: …t").expect("the kind marker and name tail fit at width 143");
    assert_eq!(hit_test_resource(bounds, &layout, row.x, row.y), Some(id));
}

#[test]
fn long_inspector_locations_keep_the_deepest_segments_visible() {
    let mut state = FilesViewState::new(Location::root());
    let mut entry = text_file(43, "final-report.txt");
    entry.location = Location::parse("archive/2031/planning/reports/final-report.txt").unwrap();
    state.entries.push(entry);
    state.select(ResourceId(43), false).unwrap();
    let layout = state.layout();
    let mut canvas = RecordingCanvas::default();
    draw_inspector(
        &mut canvas,
        FilesCanvasRect::new(0, 0, 260, 300),
        &layout,
        Locale::EnUs,
    );

    assert!(canvas.commands.iter().any(|command| matches!(
        command,
        DrawCommand::Text(_, value, _, _)
            if value == "… - reports - final-report.txt"
    )));
}

#[test]
fn long_inspector_locations_fit_the_value_width_and_keep_their_terminal_text() {
    for (locale, location, terminal) in [
        (
            Locale::EnUs,
            "archive/2031/planning/reports/final-report.txt",
            "t.txt",
        ),
        (
            Locale::JaJp,
            "資料/2031/計画/報告/四半期運営レビューと将来計画/最終報告書",
            "報告書",
        ),
    ] {
        for width in [240, 320] {
            let mut state = FilesViewState::new(Location::root());
            let mut entry = text_file(44, "final-report.txt");
            entry.location = Location::parse(location).unwrap();
            state.entries.push(entry);
            state.select(ResourceId(44), false).unwrap();

            let canvas = draw(&state, FilesCanvasRect::new(0, 0, width, 200), locale);
            let (bounds, value) = canvas
                .commands
                .iter()
                .find_map(|command| match command {
                    DrawCommand::Text(bounds, value, TypeRole::Caption, ColorRole::TextPrimary)
                        if value.starts_with('…') =>
                    {
                        Some((*bounds, value))
                    }
                    _ => None,
                })
                .expect("the abbreviated inspector location is drawn");

            assert!(value.ends_with(terminal), "{value}");
            assert!(
                caption_width_without_renderer(value) <= bounds.width,
                "{value} does not fit {} pixels",
                bounds.width
            );
        }
    }
}

#[test]
fn unknown_size_uses_a_supported_placeholder_in_every_locale() {
    for locale in [Locale::EnUs, Locale::JaJp] {
        let mut state = FilesViewState::new(Location::root());
        let mut entry = text_file(45, "unknown-size.bin");
        entry.size_bytes = None;
        state.entries.push(entry);
        state.select(ResourceId(45), false).unwrap();

        let canvas = draw(&state, FilesCanvasRect::new(0, 0, 320, 200), locale);
        assert!(canvas.commands.iter().any(|command| matches!(
            command,
            DrawCommand::Text(_, value, TypeRole::Caption, ColorRole::TextPrimary)
                if value == "-"
        )));
        assert!(!canvas.commands.iter().any(|command| matches!(
            command,
            DrawCommand::Text(_, value, _, _) if value.contains('—')
        )));
    }
}
