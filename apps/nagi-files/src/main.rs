use std::collections::BTreeSet;
use std::io::{self, Write};
use std::path::PathBuf;

use nagi_files::localization::{self, Locale};
use nagi_files::{
    preview_cli, render_three_pane, Actor, CancellationToken, CapabilityGrant, CapabilityRight,
    CapabilitySet, FileName, FilesApp, FilesError, FilesErrorKind, FilesSearchProvider,
    FilesService, Location, LocationItem, ResourceId, SandboxProvider,
};

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let mut root: Option<PathBuf> = None;
    let mut rights = Vec::new();
    let mut locale = Locale::EnUs;
    let mut allow_seen = false;
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--help" | "-h" => {
                println!(
                    "Nagi Files host preview\n\nUsage: nagi-files-preview <sandbox-root> --allow <rights> [--locale en-US|ja-JP]\nRights: read,enumerate,create,write,rename,move,delete,restore,permanent-delete\nThe sandbox is the only host directory this preview can access."
                );
                return Ok(());
            }
            "--allow" => {
                let value = args.next().ok_or("--allow needs a comma-separated value")?;
                rights = parse_rights(&value)?;
                allow_seen = true;
            }
            "--locale" => {
                let value = args.next().ok_or("--locale needs en-US or ja-JP")?;
                locale = Locale::parse(&value);
            }
            value if value.starts_with('-') => return Err(format!("unknown option: {value}")),
            value if root.is_none() => root = Some(PathBuf::from(value)),
            value => return Err(format!("unexpected argument: {value}")),
        }
    }
    if !allow_seen {
        return Err("choose explicit sandbox rights with --allow".into());
    }
    let root = root.ok_or("provide an explicit sandbox root")?;
    let provider = SandboxProvider::new(&root)
        .map_err(|error| format!("sandbox unavailable: {}", localized_error(locale, &error)))?;
    let capabilities = CapabilitySet::from_grants(
        rights
            .into_iter()
            .map(|right| CapabilityGrant::allow(Location::root(), right)),
    );
    let mut service = FilesService::new(provider, capabilities);
    let mut app = FilesApp::new(Location::root());
    app.refresh(&mut service)
        .map_err(|error| localized_error(locale, &error))?;
    let search = FilesSearchProvider::default();
    let mut uncertain_saves = BTreeSet::new();

    println!(
        "{} - sandbox: {} (host preview; Nagi target integration: not run)",
        localization::text(locale, "files.title").unwrap_or("Files"),
        service.provider().sandbox_root().map_or_else(
            || "authorized directory FD".to_owned(),
            |path| path.display().to_string()
        )
    );
    println!(
        "{}",
        localization::text(locale, "files.preview.rights_notice")
            .unwrap_or("Only the explicit --allow rights are granted inside this sandbox.")
    );
    print_help(locale);
    loop {
        render(&app, locale);
        print!("{}> ", app.state.location);
        io::stdout().flush().map_err(|error| error.to_string())?;
        let mut line = String::new();
        if io::stdin()
            .read_line(&mut line)
            .map_err(|error| error.to_string())?
            == 0
        {
            break;
        }
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let (command, rest) = line.split_once(' ').unwrap_or((line, ""));
        if command == "open" {
            match open_preview_item(&mut service, &mut app, rest, locale, &mut uncertain_saves) {
                Ok(Some(output)) => println!("{output}"),
                Ok(None) => {}
                Err(error) => report_preview_error(&mut app, locale, &error, false),
            }
            continue;
        }
        let common_result = preview_cli::dispatch_input_line(
            line,
            &mut service,
            &mut app,
            |result| {
                clear_uncertain_saves_for_open(
                    result.action_id,
                    &result.affected,
                    &mut uncertain_saves,
                );
                report_operation(result);
            },
            |contents| println!("{contents}"),
        );
        if let Some(result) = common_result {
            if let Err(error) = result {
                report_preview_error(&mut app, locale, &error, false);
            }
            continue;
        }
        if let Some(result) = preview_cli::dispatch_preview_only_line(line, &mut app) {
            if let Err(error) = result {
                println!("{}", localized_error(locale, &error));
            }
            continue;
        }
        let result = match command {
            "quit" | "exit" => break,
            "help" => {
                print_help(locale);
                continue;
            }
            "clear" => {
                app.state.clear_selection();
                Ok(())
            }
            "toggle-inspector" => {
                app.state.toggle_inspector();
                Ok(())
            }
            "save" => save_selected(&mut service, &mut app, rest, &mut uncertain_saves),
            "rename" => rename_item(&mut service, &mut app, rest),
            "copy" => copy_item(&mut service, &mut app, rest),
            "move" => move_item(&mut service, &mut app, rest),
            "duplicate" => duplicate_item(&mut service, &mut app, rest),
            "trash" => trash_item(&mut service, &mut app, rest),
            "trash-list" => print_trash(&mut service),
            "restore" => restore_item(&mut service, &mut app, rest),
            "delete-permanently" => permanently_delete(&mut service, &mut app, rest, locale),
            "tags" => set_tags(&mut service, &mut app, rest),
            "search" => print_search(&search, &mut service, &app, rest),
            "context" => print_context(&app),
            _ => Err(FilesError::new(FilesErrorKind::InvalidLocation)),
        };
        if let Err(error) = result {
            report_preview_error(&mut app, locale, &error, command == "save");
        }
    }
    Ok(())
}

fn save_requires_reopen_message(locale: Locale) -> &'static str {
    localization::text(locale, "files.preview.save_requires_reopen")
        .expect("save recovery message exists in the English catalog")
}

fn parse_rights(value: &str) -> Result<Vec<CapabilityRight>, String> {
    let mut rights = Vec::new();
    for item in value
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
    {
        let right = match item {
            "read" => CapabilityRight::Read,
            "enumerate" => CapabilityRight::Enumerate,
            "create" => CapabilityRight::Create,
            "write" => CapabilityRight::Write,
            "rename" => CapabilityRight::Rename,
            "move" => CapabilityRight::Move,
            "delete" => CapabilityRight::Delete,
            "restore" => CapabilityRight::Restore,
            "permanent-delete" => CapabilityRight::PermanentDelete,
            "metadata" => CapabilityRight::SetMetadata,
            "workspace-reference" => CapabilityRight::WorkspaceReference,
            other => return Err(format!("unknown capability right: {other}")),
        };
        if !rights.contains(&right) {
            rights.push(right);
        }
    }
    Ok(rights)
}

fn render(app: &FilesApp, locale: Locale) {
    let here = render_breadcrumbs(&app.state.breadcrumbs, locale);
    println!("\n{here}");
    println!("{}", render_listing(app, locale));
}

fn render_listing(app: &FilesApp, locale: Locale) -> String {
    let layout = app.state.layout();
    let message = match app.state.load_state {
        nagi_files::ViewLoadState::Error(kind) => localized_error(locale, &FilesError::new(kind)),
        _ => localization::text(locale, "files.empty")
            .unwrap_or("This folder is empty.")
            .to_owned(),
    };
    render_three_pane(&layout, &message, locale)
}

fn render_breadcrumbs(items: &[LocationItem], locale: Locale) -> String {
    items
        .iter()
        .map(|item| {
            if item.location.is_root() {
                localization::text(locale, "files.sidebar.home").unwrap_or(&item.label)
            } else {
                item.label.as_str()
            }
        })
        .collect::<Vec<_>>()
        .join(" / ")
}

fn print_help(locale: Locale) {
    println!(
        "{} ls | cd <relative-path> | up | select <n> | select-add <n> | next | previous | clear | toggle-inspector\n\
         mkdir <name> | save <text> | rename <n> <name> | copy <n> <destination> [name]\n\
         move <n> <destination> [name] | duplicate <n> | trash <n> | trash-list\n\
         restore <trash-index> | delete-permanently <trash-index> | tags <n> <tag,tag>\n\
         open [<n>] | search <text> | context | help | quit",
        localization::text(locale, "files.preview.commands_label").unwrap_or("Commands:")
    );
}

// Keep this adapter in the preview binary so it can localize binary output
// without changing the shared dispatch_input_line API used by other callers.
fn open_preview_item<P: nagi_files::FilesystemProvider, A: nagi_files::CapabilityAuthorizer>(
    service: &mut FilesService<P, A>,
    app: &mut FilesApp,
    value: &str,
    locale: Locale,
    uncertain_saves: &mut BTreeSet<ResourceId>,
) -> Result<Option<String>, FilesError> {
    let entry = if value.is_empty() {
        let focused = app
            .state
            .focused
            .filter(|id| app.state.selected.contains(id))
            .ok_or_else(|| FilesError::new(FilesErrorKind::NotFound))?;
        app.state
            .entries
            .iter()
            .find(|entry| entry.id == focused)
            .cloned()
            .ok_or_else(|| FilesError::new(FilesErrorKind::NotFound))?
    } else {
        app.state
            .entries
            .get(preview_cli::parse_index(value, app.state.entries.len())?)
            .cloned()
            .ok_or_else(|| FilesError::new(FilesErrorKind::NotFound))?
    };
    if entry.kind == nagi_files::EntryKind::Folder {
        return app.navigate(service, entry.child_location()).map(|()| None);
    }

    let (contents, result) = service.open_file(&entry, Actor::User)?;
    clear_uncertain_saves_for_open(result.action_id, &result.affected, uncertain_saves);
    report_operation(&result);
    Ok(Some(localized_opened_contents(&contents, locale)))
}

fn clear_uncertain_saves_for_open(
    action_id: &str,
    affected: &[ResourceId],
    uncertain_saves: &mut BTreeSet<ResourceId>,
) {
    if action_id == "files.open" {
        for resource in affected {
            uncertain_saves.remove(resource);
        }
    }
}

fn localized_opened_contents(contents: &[u8], locale: Locale) -> String {
    match std::str::from_utf8(contents) {
        Ok(text) => text.to_owned(),
        Err(_) => localization::text(locale, "files.preview.binary_file")
            .unwrap_or("Binary file ({bytes} bytes).")
            .replace("{bytes}", &contents.len().to_string()),
    }
}

fn save_selected<P: nagi_files::FilesystemProvider, A: nagi_files::CapabilityAuthorizer>(
    service: &mut FilesService<P, A>,
    app: &mut FilesApp,
    contents: &str,
    uncertain_saves: &mut BTreeSet<ResourceId>,
) -> Result<(), FilesError> {
    if contents.is_empty() {
        return Err(FilesError::new(FilesErrorKind::InvalidName));
    }
    let selected_id = app
        .state
        .focused
        .filter(|id| app.state.selected.contains(id))
        .ok_or_else(|| FilesError::new(FilesErrorKind::NotFound))?;
    let source = app
        .state
        .entries
        .iter()
        .find(|entry| entry.id == selected_id)
        .cloned()
        .ok_or_else(|| FilesError::new(FilesErrorKind::NotFound))?;
    if uncertain_saves.contains(&source.id) {
        return Err(FilesError::new(FilesErrorKind::PartialFailure).at(source.child_location()));
    }
    let (saved, result) = service
        .write_file(&source, contents.as_bytes(), Actor::User)
        .map_err(|error| {
            if error.kind == FilesErrorKind::PartialFailure {
                uncertain_saves.insert(source.id);
            }
            error
        })?;
    report_operation(&result);
    if let Some(entry) = app
        .state
        .entries
        .iter_mut()
        .find(|entry| entry.id == saved.id)
    {
        *entry = saved;
    }
    Ok(())
}

fn rename_item<P: nagi_files::FilesystemProvider, A: nagi_files::CapabilityAuthorizer>(
    service: &mut FilesService<P, A>,
    app: &mut FilesApp,
    value: &str,
) -> Result<(), FilesError> {
    let (index, name) = value
        .split_once(' ')
        .ok_or_else(|| FilesError::new(FilesErrorKind::InvalidName))?;
    let entry = app
        .state
        .entries
        .get(preview_cli::parse_index(index, app.state.entries.len())?)
        .ok_or_else(|| FilesError::new(FilesErrorKind::NotFound))?
        .clone();
    let (_, result) = service.rename(&entry, &FileName::parse(name)?, Actor::User)?;
    report_operation(&result);
    app.refresh(service)
}

fn copy_item<P: nagi_files::FilesystemProvider, A: nagi_files::CapabilityAuthorizer>(
    service: &mut FilesService<P, A>,
    app: &mut FilesApp,
    value: &str,
) -> Result<(), FilesError> {
    let mut parts = value.splitn(3, ' ');
    let index = parts.next().unwrap_or("");
    let destination = transfer_destination(&app.state.location, parts.next())?;
    let entry = app
        .state
        .entries
        .get(preview_cli::parse_index(index, app.state.entries.len())?)
        .ok_or_else(|| FilesError::new(FilesErrorKind::NotFound))?
        .clone();
    let name = match parts.next() {
        Some(name) => FileName::parse(name)?,
        None => entry.name.clone(),
    };
    let (_, result) = service.copy(
        &entry,
        &destination,
        &name,
        Actor::User,
        &CancellationToken::new(),
    )?;
    report_operation(&result);
    app.refresh(service)
}

fn move_item<P: nagi_files::FilesystemProvider, A: nagi_files::CapabilityAuthorizer>(
    service: &mut FilesService<P, A>,
    app: &mut FilesApp,
    value: &str,
) -> Result<(), FilesError> {
    let mut parts = value.splitn(3, ' ');
    let index = parts.next().unwrap_or("");
    let destination = transfer_destination(&app.state.location, parts.next())?;
    let entry = app
        .state
        .entries
        .get(preview_cli::parse_index(index, app.state.entries.len())?)
        .ok_or_else(|| FilesError::new(FilesErrorKind::NotFound))?
        .clone();
    let name = match parts.next() {
        Some(name) => FileName::parse(name)?,
        None => entry.name.clone(),
    };
    let (_, result) = service.move_item(&entry, &destination, &name, Actor::User)?;
    report_operation(&result);
    app.refresh(service)
}

fn transfer_destination(base: &Location, value: Option<&str>) -> Result<Location, FilesError> {
    let value = value
        .filter(|value| !value.is_empty())
        .ok_or_else(|| FilesError::new(FilesErrorKind::InvalidLocation))?;
    preview_cli::resolve_location(base, value)
}

fn duplicate_item<P: nagi_files::FilesystemProvider, A: nagi_files::CapabilityAuthorizer>(
    service: &mut FilesService<P, A>,
    app: &mut FilesApp,
    value: &str,
) -> Result<(), FilesError> {
    let entry = app
        .state
        .entries
        .get(preview_cli::parse_index(value, app.state.entries.len())?)
        .ok_or_else(|| FilesError::new(FilesErrorKind::NotFound))?
        .clone();
    let (_, result) = service.duplicate(&entry, Actor::User, &CancellationToken::new())?;
    report_operation(&result);
    app.refresh(service)
}

fn trash_item<P: nagi_files::FilesystemProvider, A: nagi_files::CapabilityAuthorizer>(
    service: &mut FilesService<P, A>,
    app: &mut FilesApp,
    value: &str,
) -> Result<(), FilesError> {
    let entry = app
        .state
        .entries
        .get(preview_cli::parse_index(value, app.state.entries.len())?)
        .ok_or_else(|| FilesError::new(FilesErrorKind::NotFound))?
        .clone();
    let (_, result) = service.trash(&entry, Actor::User)?;
    report_operation(&result);
    app.refresh(service)
}

fn print_trash<P: nagi_files::FilesystemProvider, A: nagi_files::CapabilityAuthorizer>(
    service: &mut FilesService<P, A>,
) -> Result<(), FilesError> {
    for (index, item) in service.list_trash()?.iter().enumerate() {
        println!(
            "{}  {} ({:?})",
            index + 1,
            item.original_location,
            item.kind
        );
    }
    Ok(())
}

fn set_tags<P: nagi_files::FilesystemProvider, A: nagi_files::CapabilityAuthorizer>(
    service: &mut FilesService<P, A>,
    app: &mut FilesApp,
    value: &str,
) -> Result<(), FilesError> {
    let (index, values) = value
        .split_once(' ')
        .ok_or_else(|| FilesError::new(FilesErrorKind::InvalidName))?;
    let entry = app
        .state
        .entries
        .get(preview_cli::parse_index(index, app.state.entries.len())?)
        .ok_or_else(|| FilesError::new(FilesErrorKind::NotFound))?
        .clone();
    let tags = values
        .split(',')
        .map(nagi_files::Tag::parse)
        .collect::<Result<Vec<_>, _>>()?;
    let (_, result) = service.set_tags(&entry, &tags, Actor::User)?;
    report_operation(&result);
    app.refresh(service)
}

fn restore_item<P: nagi_files::FilesystemProvider, A: nagi_files::CapabilityAuthorizer>(
    service: &mut FilesService<P, A>,
    app: &mut FilesApp,
    value: &str,
) -> Result<(), FilesError> {
    let trash = service.list_trash()?;
    let item = trash
        .get(preview_cli::parse_index(value, trash.len())?)
        .ok_or_else(|| FilesError::new(FilesErrorKind::NotFound))?;
    let (_, result) = service.restore(item.id, Actor::User)?;
    report_operation(&result);
    app.refresh(service)
}

fn permanently_delete<P: nagi_files::FilesystemProvider, A: nagi_files::CapabilityAuthorizer>(
    service: &mut FilesService<P, A>,
    app: &mut FilesApp,
    value: &str,
    locale: Locale,
) -> Result<(), FilesError> {
    let trash = service.list_trash()?;
    let item = trash
        .get(preview_cli::parse_index(value, trash.len())?)
        .ok_or_else(|| FilesError::new(FilesErrorKind::NotFound))?;
    let challenge = service.request_permanent_delete(item.id)?;
    print!(
        "{} {:?} [y/N] ",
        localization::text(locale, "files.confirm.permanent_delete")
            .unwrap_or("Delete permanently?"),
        item.original_location.as_str(),
    );
    io::stdout()
        .flush()
        .map_err(|_| FilesError::new(FilesErrorKind::ProviderFailure))?;
    let mut confirmation = String::new();
    io::stdin()
        .read_line(&mut confirmation)
        .map_err(|_| FilesError::new(FilesErrorKind::ProviderFailure))?;
    if !matches!(
        confirmation.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ) {
        return Err(FilesError::new(FilesErrorKind::Cancelled));
    }
    let result = service.confirm_permanent_delete(challenge, Actor::User)?;
    report_operation(&result);
    app.refresh(service)
}

fn print_context(app: &FilesApp) -> Result<(), FilesError> {
    let context = app.context_snapshot();
    println!("Current location: {}", context.current_location);
    println!("Selected resources: {:?}", context.selected_resources);
    println!("Focused resource: {:?}", context.focused_resource);
    Ok(())
}

fn print_search<P: nagi_files::FilesystemProvider, A: nagi_files::CapabilityAuthorizer>(
    search: &FilesSearchProvider,
    service: &mut FilesService<P, A>,
    app: &FilesApp,
    query: &str,
) -> Result<(), FilesError> {
    for record in search.search(service, &app.state.location, query, 100)? {
        println!(
            "{:>3}  {}  ({:?}, {})",
            record.resource_id,
            record.location,
            record.kind,
            record
                .size_bytes
                .map_or("-".to_owned(), |n| format!("{n} B"))
        );
    }
    Ok(())
}

fn report_operation(result: &nagi_files::OperationResult) {
    println!(
        "{} applied (transaction {}). Activity: {:?}; checkpoint: {:?}; reversible: {:?}",
        result.action_id,
        result.transaction_id.0,
        result.activity,
        result.checkpoint,
        result.reversibility
    );
}

fn localized_error(locale: Locale, error: &FilesError) -> String {
    localization::error_message(locale, error)
}

fn report_preview_error(
    app: &mut FilesApp,
    locale: Locale,
    error: &FilesError,
    save_command: bool,
) {
    if error.kind == FilesErrorKind::PartialFailure {
        app.state.navigate_to(app.state.location.clone());
        app.state.load_state = nagi_files::ViewLoadState::Error(error.kind);
    }
    if save_command && error.kind == FilesErrorKind::PartialFailure {
        println!("{}", save_requires_reopen_message(locale));
    } else {
        println!("{}", localized_error(locale, error));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nagi_files::{InMemoryProvider, ViewLoadState};

    #[test]
    fn preview_requires_a_fresh_listing_after_partial_failure() {
        let mut provider = InMemoryProvider::new();
        let folder = Location::parse("archive").unwrap();
        provider.insert_folder(&folder).unwrap();
        let location = Location::parse("archive/report.txt").unwrap();
        let entry = provider.insert_file(&location, b"before").unwrap();
        let rights = CapabilitySet::from_grants([CapabilityGrant::allow(
            folder.clone(),
            CapabilityRight::Enumerate,
        )]);
        let mut service = FilesService::new(provider, rights);
        let mut app = FilesApp::new(folder.clone());
        app.refresh(&mut service).unwrap();
        app.state.select(entry.id, false).unwrap();

        report_preview_error(
            &mut app,
            Locale::EnUs,
            &FilesError::new(FilesErrorKind::Conflict),
            false,
        );
        assert_eq!(app.state.focused, Some(entry.id));
        report_preview_error(
            &mut app,
            Locale::EnUs,
            &FilesError::new(FilesErrorKind::PartialFailure),
            false,
        );
        assert_eq!(app.state.location, folder);
        assert!(app.state.entries.is_empty());
        assert!(app.state.selected.is_empty());
        assert_eq!(
            app.state.load_state,
            ViewLoadState::Error(FilesErrorKind::PartialFailure)
        );
        let failed_listing = render_listing(&app, Locale::EnUs);
        let error = FilesError::new(FilesErrorKind::PartialFailure);
        assert!(failed_listing.contains(&localized_error(Locale::EnUs, &error)));
        assert!(!failed_listing.contains("This folder is empty."));

        app.refresh(&mut service).unwrap();
        assert!(render_listing(&app, Locale::EnUs).contains("report.txt"));
        assert_eq!(app.state.entries[0].id, entry.id);
        assert_eq!(app.state.focused, None);
    }

    #[test]
    fn render_breadcrumbs_localizes_japanese_root() {
        let items = [
            LocationItem {
                label: "Home".to_owned(),
                location: Location::root(),
            },
            LocationItem {
                label: "保存資料".to_owned(),
                location: Location::parse("保存資料").unwrap(),
            },
        ];

        assert_eq!(
            render_breadcrumbs(&items, Locale::JaJp),
            "ホーム / 保存資料"
        );
        assert_eq!(render_breadcrumbs(&items, Locale::EnUs), "Home / 保存資料");
    }

    #[test]
    fn preview_open_localizes_binary_notice_without_rewriting_text_content() {
        assert_eq!(
            localized_opened_contents(&[0xff, 0xfe], Locale::EnUs),
            "Binary file (2 bytes)."
        );
        assert_eq!(
            localized_opened_contents(&[0xff, 0xfe], Locale::JaJp),
            "UTF-8形式でないデータ (2 bytes) です。"
        );
        assert_eq!(
            localized_opened_contents(b"Binary file (2 bytes).", Locale::JaJp),
            "Binary file (2 bytes)."
        );
    }

    #[test]
    fn host_preview_open_returns_localized_binary_output_for_the_child_path() {
        let mut provider = InMemoryProvider::new();
        let location = Location::parse("binary.dat").unwrap();
        provider.insert_file(&location, &[0xff, 0xfe]).unwrap();
        let rights = CapabilitySet::from_grants([
            CapabilityGrant::allow(Location::root(), CapabilityRight::Enumerate),
            CapabilityGrant::allow(Location::root(), CapabilityRight::Read),
        ]);
        let mut service = FilesService::new(provider, rights);
        let mut app = FilesApp::new(Location::root());
        app.refresh(&mut service).unwrap();

        let mut uncertain_saves = BTreeSet::new();
        uncertain_saves.insert(app.state.entries[0].id);
        let output = open_preview_item(
            &mut service,
            &mut app,
            "1",
            Locale::JaJp,
            &mut uncertain_saves,
        )
        .unwrap();

        assert_eq!(
            output.as_deref(),
            Some("UTF-8形式でないデータ (2 bytes) です。")
        );
        assert_eq!(app.state.entries.len(), 1);
        assert_eq!(app.state.entries[0].child_location(), location);
        assert!(uncertain_saves.is_empty());
    }

    #[test]
    fn only_successful_open_actions_clear_affected_uncertain_saves() {
        let opened = ResourceId(1);
        let untouched = ResourceId(2);
        let mut uncertain_saves = BTreeSet::new();
        uncertain_saves.insert(opened);
        uncertain_saves.insert(untouched);

        clear_uncertain_saves_for_open("files.rename", &[opened], &mut uncertain_saves);
        assert!(uncertain_saves.contains(&opened));

        clear_uncertain_saves_for_open("files.open", &[opened], &mut uncertain_saves);
        assert!(!uncertain_saves.contains(&opened));
        assert!(uncertain_saves.contains(&untouched));
    }
}
