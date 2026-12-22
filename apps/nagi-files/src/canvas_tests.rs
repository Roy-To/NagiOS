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
        FilesCanvasRect::new(0, 0, 320, 200),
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
