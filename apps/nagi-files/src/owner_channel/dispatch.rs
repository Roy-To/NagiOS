use super::{parse_id, Entry, PageCursor, Reference, Reply, Request};
use crate::{
    Actor, CapabilityAuthorizer, DurableResourceId, FileEntry, FileName, FilesError,
    FilesErrorKind, FilesSearchProvider, FilesService, FilesystemProvider, ListingDirection,
    Location, OperationKind,
};
use std::io;

pub fn dispatch<P: FilesystemProvider, A: CapabilityAuthorizer>(
    service: &mut FilesService<P, A>,
    request: Request,
) -> Reply {
    let mut check_active = || Ok(());
    dispatch_with_check(service, request, &mut check_active)
}

/// Dispatches one request and lets a trusted owner poll the exact child while
/// a streaming list operation is in progress. The callback conveys no Files
/// authority and is only consulted inside the existing Enumerate operation.
pub fn dispatch_with_check<P: FilesystemProvider, A: CapabilityAuthorizer>(
    service: &mut FilesService<P, A>,
    request: Request,
    check_active: &mut dyn FnMut() -> io::Result<()>,
) -> Reply {
    dispatch_with_directory_identity(service, request, None, check_active)
}

/// Keep listings for the Home selection tied to the Files owner's identity.
/// The binding comes from the owner, independent of the client request.
pub fn dispatch_with_directory_identity<P: FilesystemProvider, A: CapabilityAuthorizer>(
    service: &mut FilesService<P, A>,
    request: Request,
    directory_identity: Option<(&Location, DurableResourceId)>,
    check_active: &mut dyn FnMut() -> io::Result<()>,
) -> Reply {
    dispatch_observing_full_storage(
        service,
        request,
        directory_identity,
        check_active,
        &mut || {},
    )
}

/// Like `dispatch_with_directory_identity`, and calls `create_found_no_room`
/// when this request's new item failed because the storage was full. The reply
/// does not say so; it stays the same as for any other provider failure.
pub fn dispatch_observing_full_storage<P: FilesystemProvider, A: CapabilityAuthorizer>(
    service: &mut FilesService<P, A>,
    request: Request,
    directory_identity: Option<(&Location, DurableResourceId)>,
    check_active: &mut dyn FnMut() -> io::Result<()>,
    create_found_no_room: &mut dyn FnMut(),
) -> Reply {
    let mut check_files =
        || check_active().map_err(|_| crate::FilesError::new(FilesErrorKind::ProviderUnavailable));
    dispatch_checked(
        service,
        request,
        directory_identity,
        &mut check_files,
        create_found_no_room,
    )
    .unwrap_or(Reply::Rejected)
}

/// Search is dispatched separately so callers must supply a live grant check
/// for the same child, in addition to the Files service's location policy.
pub fn dispatch_search<P: FilesystemProvider, A: CapabilityAuthorizer>(
    service: &mut FilesService<P, A>,
    query: &str,
    check_grants: &mut dyn FnMut() -> io::Result<()>,
) -> Reply {
    dispatch_search_with_index_hints(service, query, &|_| None, check_grants)
}

/// Use verified owner IDs only as metadata lookup hints. The live traversal
/// still determines the complete result, including new or moved entries.
pub fn dispatch_search_with_index_hints<P: FilesystemProvider, A: CapabilityAuthorizer>(
    service: &mut FilesService<P, A>,
    query: &str,
    index_hint: &dyn Fn(&Location) -> Option<DurableResourceId>,
    check_grants: &mut dyn FnMut() -> io::Result<()>,
) -> Reply {
    let mut check =
        || check_grants().map_err(|_| FilesError::new(FilesErrorKind::ProviderUnavailable));
    if query.len() > super::MAX_SEARCH_QUERY_BYTES || query.trim().is_empty() || check().is_err() {
        return Reply::Rejected;
    }
    let Ok(records) = FilesSearchProvider::default().search_with_index_hints(
        service,
        &Location::root(),
        query,
        crate::backend::DIRECTORY_PAGE_SIZE,
        index_hint,
        &mut check,
    ) else {
        return Reply::Rejected;
    };
    Reply::SearchResults {
        entries: records
            .into_iter()
            .map(|record| Entry {
                id: record.resource_id.to_string(),
                name: record.title,
                parent: record
                    .location
                    .parent()
                    .unwrap_or_else(Location::root)
                    .as_str()
                    .to_owned(),
                kind: record.kind.into(),
                size: record.size_bytes,
            })
            .collect(),
    }
}

fn dispatch_checked<P: FilesystemProvider, A: CapabilityAuthorizer>(
    service: &mut FilesService<P, A>,
    request: Request,
    directory_identity: Option<(&Location, DurableResourceId)>,
    check_active: &mut dyn FnMut() -> Result<(), crate::FilesError>,
    create_found_no_room: &mut dyn FnMut(),
) -> Option<Reply> {
    let actor = Actor::App;
    Some(match request {
        Request::OpenHomeItem => Reply::Rejected,
        Request::List {
            directory,
            trash: false,
            after,
            before,
        } => {
            let (cursor, direction) = listing_position(after, before)?;
            let directory = Location::parse(&directory).ok()?;
            let page = match directory_identity {
                Some((selected, id)) if *selected == directory => {
                    service.list_durable_directory_page(
                        &directory,
                        id,
                        cursor.as_ref(),
                        direction,
                        check_active,
                    )
                }
                _ => service.list_page_cancellable(
                    &directory,
                    cursor.as_ref(),
                    direction,
                    check_active,
                ),
            }
            .ok()?;
            Reply::Listed {
                entries: page.entries.into_iter().map(Entry::from).collect(),
                has_previous: page.has_previous,
                has_next: page.has_next,
            }
        }
        Request::List {
            directory,
            trash: true,
            after,
            before,
        } => {
            if !directory.is_empty() || after.is_some() || before.is_some() {
                return None;
            }
            Reply::TrashListed {
                entries: service
                    .list_trash()
                    .ok()?
                    .into_iter()
                    .map(Into::into)
                    .collect(),
            }
        }
        Request::Search { .. } | Request::RequestPermanentDelete { .. } => return None,
        Request::Read { resource } => {
            let source = checked_source(service, resource)?;
            let (contents, _) = service.open_file(&source, actor).ok()?;
            Reply::Read { contents }
        }
        Request::Create { parent, name } => {
            let created = service.create_folder(
                &Location::parse(&parent).ok()?,
                &FileName::parse(&name).ok()?,
                actor,
            );
            if matches!(&created, Err(error) if error.kind == FilesErrorKind::StorageFull) {
                create_found_no_room();
            }
            mutation_reply(OperationKind::CreateFolder, created, |(entry, _)| {
                Reply::Changed {
                    entry: entry.into(),
                }
            })?
        }
        Request::Rename { resource, name } => {
            let source = checked_source(service, resource)?;
            mutation_reply(
                OperationKind::Rename,
                service.rename(&source, &FileName::parse(&name).ok()?, actor),
                |(entry, _)| Reply::Changed {
                    entry: entry.into(),
                },
            )?
        }
        Request::Move {
            resource,
            destination,
            name,
        } => {
            let source = checked_source(service, resource)?;
            mutation_reply(
                OperationKind::Move,
                service.move_item(
                    &source,
                    &Location::parse(&destination).ok()?,
                    &FileName::parse(&name).ok()?,
                    actor,
                ),
                |(entry, _)| Reply::Changed {
                    entry: entry.into(),
                },
            )?
        }
        Request::Copy {
            resource,
            destination,
            name,
        } => {
            let source = checked_source(service, resource)?;
            match service.copy_cancellable(
                &source,
                &Location::parse(&destination).ok()?,
                &FileName::parse(&name).ok()?,
                actor,
                &crate::CancellationToken::new(),
                check_active,
            ) {
                Ok((entry, _)) => Reply::Changed {
                    entry: entry.into(),
                },
                Err(error)
                    if matches!(
                        error.kind,
                        FilesErrorKind::Conflict
                            | FilesErrorKind::AlreadyExists
                            | FilesErrorKind::DestinationInsideSource
                    ) =>
                {
                    Reply::Conflict
                }
                Err(error) if OperationKind::Copy.requires_reconciliation(error.kind) => {
                    Reply::ReconciliationRequired
                }
                Err(_) => return None,
            }
        }
        Request::Duplicate { resource } => {
            let source = checked_source(service, resource)?;
            match service.duplicate_cancellable(
                &source,
                actor,
                &crate::CancellationToken::new(),
                check_active,
            ) {
                Ok((entry, _)) => Reply::Changed {
                    entry: entry.into(),
                },
                Err(error)
                    if matches!(
                        error.kind,
                        FilesErrorKind::Conflict | FilesErrorKind::AlreadyExists
                    ) =>
                {
                    Reply::Conflict
                }
                Err(error) if OperationKind::Duplicate.requires_reconciliation(error.kind) => {
                    Reply::ReconciliationRequired
                }
                Err(_) => return None,
            }
        }
        Request::Trash { resource } => {
            let source = checked_source(service, resource)?;
            mutation_reply(
                OperationKind::Trash,
                service.trash(&source, actor),
                |(entry, _)| Reply::Trashed {
                    id: entry.id.to_string(),
                },
            )?
        }
        Request::Restore {
            trash_id,
            destination,
            name,
        } => {
            let trash_id = parse_id(&trash_id)?;
            let result = match (destination, name) {
                (None, None) => service.restore(trash_id, actor),
                (Some(destination), Some(name)) => service.restore_as(
                    trash_id,
                    &Location::parse(&destination).ok()?,
                    &FileName::parse(&name).ok()?,
                    actor,
                ),
                _ => return None,
            };
            match result {
                Ok((entry, _)) => Reply::Changed {
                    entry: entry.into(),
                },
                Err(error)
                    if matches!(
                        error.kind,
                        FilesErrorKind::Conflict | FilesErrorKind::AlreadyExists
                    ) =>
                {
                    Reply::RestoreConflict {
                        destination: error.location.map(|location| location.as_str().to_owned()),
                    }
                }
                Err(error) if OperationKind::Restore.requires_reconciliation(error.kind) => {
                    Reply::ReconciliationRequired
                }
                Err(_) => return None,
            }
        }
    })
}

fn mutation_reply<T>(
    kind: OperationKind,
    result: Result<T, FilesError>,
    success: impl FnOnce(T) -> Reply,
) -> Option<Reply> {
    match result {
        Ok(value) => Some(success(value)),
        Err(error) if kind.requires_reconciliation(error.kind) => Some(Reply::ReconciliationRequired),
        Err(_) => None,
    }
}

fn listing_position(
    after: Option<PageCursor>,
    before: Option<PageCursor>,
) -> Option<(Option<crate::ListingCursor>, ListingDirection)> {
    match (after, before) {
        (None, None) => Some((None, ListingDirection::First)),
        (Some(cursor), None) => Some((
            Some(cursor.into_listing_cursor().ok()?),
            ListingDirection::After,
        )),
        (None, Some(cursor)) => Some((
            Some(cursor.into_listing_cursor().ok()?),
            ListingDirection::Before,
        )),
        (Some(_), Some(_)) => None,
    }
}

fn checked_source<P: FilesystemProvider, A: CapabilityAuthorizer>(
    service: &mut FilesService<P, A>,
    reference: Reference,
) -> Option<FileEntry> {
    let location = Location::parse(&reference.location).ok()?;
    let entry = service.metadata(&location).ok()?;
    (entry.id == parse_id(&reference.id)? && entry.child_location() == location).then_some(entry)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::owner_channel::{encode_message, MAX_REPLY};
    use crate::{CapabilityGrant, CapabilityRight, CapabilitySet, InMemoryProvider};

    fn reference(path: &str, entry: &Entry) -> Reference {
        Reference {
            location: path.into(),
            id: entry.id.clone(),
        }
    }

    #[test]
    fn bound_directory_list_requires_durable_identity_support() {
        let selected = Location::parse("projects").unwrap();
        let mut provider = InMemoryProvider::new();
        provider.insert_folder(&selected).unwrap();
        provider
            .insert_file(&Location::parse("projects/plan.txt").unwrap(), b"")
            .unwrap();
        let grants = CapabilitySet::from_grants([CapabilityGrant::allow(
            Location::root(),
            CapabilityRight::Enumerate,
        )]);
        let mut files = FilesService::new(provider, grants);
        let list = || Request::List {
            directory: selected.as_str().to_owned(),
            trash: false,
            after: Some(PageCursor {
                folder: false,
                name: "agenda.txt".into(),
            }),
            before: None,
        };

        assert!(matches!(dispatch(&mut files, list()), Reply::Listed { .. }));
        assert!(matches!(
            dispatch_with_directory_identity(
                &mut files,
                list(),
                Some((&selected, DurableResourceId(1))),
                &mut || Ok(()),
            ),
            Reply::Rejected
        ));
    }

    #[test]
    fn search_requires_a_live_grant_and_omits_denied_matches_in_a_wide_directory() {
        let mut provider = InMemoryProvider::new();
        for index in 0..crate::backend::DIRECTORY_PAGE_SIZE {
            provider
                .insert_file(&Location::parse(&format!("a{index:03}")).unwrap(), b"")
                .unwrap();
        }
        let visible = Location::parse("visible-report").unwrap();
        let hidden = Location::parse("denied-report").unwrap();
        let entry = provider.insert_file(&visible, b"visible body").unwrap();
        provider.insert_file(&hidden, b"denied body").unwrap();
        let mut rights = CapabilitySet::from_grants([CapabilityGrant::allow(
            Location::root(),
            CapabilityRight::Enumerate,
        )]);
        rights.grant(CapabilityGrant::allow(visible, CapabilityRight::Read));
        let mut files = FilesService::new(provider, rights);
        let query = "report";
        assert!(matches!(
            dispatch(&mut files, Request::Search { query: query.into() }),
            Reply::Rejected
        ));
        assert!(matches!(
            dispatch_search(&mut files, query, &mut || Err(io::ErrorKind::PermissionDenied.into())),
            Reply::Rejected
        ));
        let mut checks = 0;
        assert!(matches!(
            dispatch_search(&mut files, query, &mut || {
                checks += 1;
                if checks > 5 {
                    Err(io::ErrorKind::PermissionDenied.into())
                } else {
                    Ok(())
                }
            }),
            Reply::Rejected
        ));
        let Reply::SearchResults { entries } = dispatch_search(&mut files, query, &mut || Ok(()))
        else {
            panic!("authorized search");
        };
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, entry.id.to_string());
        assert_eq!(entries[0].name, "visible-report");

        let hint = DurableResourceId::from_owner_id("00000000000000000000000000000051").unwrap();
        let Reply::SearchResults { entries } = dispatch_search_with_index_hints(
            &mut files,
            query,
            &|_| Some(hint),
            &mut || Ok(()),
        ) else {
            panic!("the live search must recover from an unsupported index hint");
        };
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, entry.id.to_string());
        assert_eq!(entries[0].name, "visible-report");
    }

    #[test]
    fn blank_search_is_rejected_before_consent_is_requested() {
        let mut files =
            FilesService::new(InMemoryProvider::new(), CapabilitySet::from_grants([]));
        for query in ["", "  ", "　", "\t　\n"] {
            let reply = dispatch_search(&mut files, query, &mut || {
                panic!("a blank search must not reach the consent callback")
            });
            assert!(matches!(reply, Reply::Rejected));
        }
    }

    #[test]
    fn seven_operations_use_the_service_and_keep_trashed_data_recoverable() {
        use CapabilityRight::*;
        let mut provider = InMemoryProvider::new();
        provider
            .insert_file(&Location::parse("document").unwrap(), b"hello")
            .unwrap();
        let rights = CapabilitySet::from_grants(
            [Enumerate, Read, Create, Rename, Move, Delete, Restore]
                .into_iter()
                .map(|right| CapabilityGrant::allow(Location::root(), right)),
        );
        let mut files = FilesService::new(provider, rights);
        let Reply::Listed { mut entries, .. } = dispatch(
            &mut files,
            Request::List {
                directory: String::new(),
                trash: false,
                after: None,
                before: None,
            },
        ) else {
            panic!("list")
        };
        let file = entries.remove(0);
        let Reply::Read { contents } = dispatch(
            &mut files,
            Request::Read {
                resource: reference("document", &file),
            },
        ) else {
            panic!("read")
        };
        assert_eq!(contents, b"hello");
        assert!(matches!(
            dispatch(
                &mut files,
                Request::Create {
                    parent: String::new(),
                    name: "folder".into()
                }
            ),
            Reply::Changed { .. }
        ));
        let Reply::Changed { entry: renamed } = dispatch(
            &mut files,
            Request::Rename {
                resource: reference("document", &file),
                name: "renamed".into(),
            },
        ) else {
            panic!("rename")
        };
        let Reply::Changed { entry: moved } = dispatch(
            &mut files,
            Request::Move {
                resource: reference("renamed", &renamed),
                destination: "folder".into(),
                name: "renamed".into(),
            },
        ) else {
            panic!("move")
        };
        let Reply::Trashed { id } = dispatch(
            &mut files,
            Request::Trash {
                resource: reference("folder/renamed", &moved),
            },
        ) else {
            panic!("trash")
        };
        let Reply::TrashListed { entries } = dispatch(
            &mut files,
            Request::List {
                directory: String::new(),
                trash: true,
                after: None,
                before: None,
            },
        ) else {
            panic!("list trash")
        };
        assert_eq!(entries[0].id, id);
        let Reply::Changed { entry: restored } = dispatch(
            &mut files,
            Request::Restore {
                trash_id: id,
                destination: None,
                name: None,
            },
        ) else {
            panic!("restore")
        };
        let Reply::Read { contents } = dispatch(
            &mut files,
            Request::Read {
                resource: reference("folder/renamed", &restored),
            },
        ) else {
            panic!("read after restore")
        };
        assert_eq!(contents, b"hello");
    }

    #[test]
    fn duplicate_uses_unique_sibling_names_without_overwriting_existing_files() {
        use CapabilityRight::*;

        let mut provider = InMemoryProvider::new();
        let source = provider
            .insert_file(&Location::parse("report.txt").unwrap(), b"original")
            .unwrap();
        let rights = CapabilitySet::from_grants(
            [Enumerate, Read, Create]
                .into_iter()
                .map(|right| CapabilityGrant::allow(Location::root(), right)),
        );
        let mut files = FilesService::new(provider, rights);
        let source = Entry::from(source);

        let first = match dispatch(
            &mut files,
            Request::Duplicate {
                resource: reference("report.txt", &source),
            },
        ) {
            Reply::Changed { entry } => entry,
            _ => panic!("duplicate"),
        };
        assert_eq!(first.name, "report copy.txt");
        assert_ne!(first.id, source.id);

        let second = match dispatch(
            &mut files,
            Request::Duplicate {
                resource: reference("report.txt", &source),
            },
        ) {
            Reply::Changed { entry } => entry,
            _ => panic!("second duplicate"),
        };
        assert_eq!(second.name, "report copy 2.txt");
        assert_ne!(second.id, first.id);

        for (path, contents) in [
            ("report.txt", b"original".as_slice()),
            ("report copy.txt", b"original".as_slice()),
            ("report copy 2.txt", b"original".as_slice()),
        ] {
            let Reply::Read { contents: actual } = dispatch(
                &mut files,
                Request::Read {
                    resource: reference(
                        path,
                        if path == "report.txt" {
                            &source
                        } else if path == "report copy.txt" {
                            &first
                        } else {
                            &second
                        },
                    ),
                },
            ) else {
                panic!("read {path}")
            };
            assert_eq!(actual, contents);
        }
    }

    #[test]
    fn copy_preserves_the_name_and_reports_a_destination_conflict_without_overwriting() {
        use CapabilityRight::*;

        let mut provider = InMemoryProvider::new();
        provider
            .insert_folder(&Location::parse("archive").unwrap())
            .unwrap();
        provider
            .insert_folder(&Location::parse("other").unwrap())
            .unwrap();
        let source = provider
            .insert_file(&Location::parse("report.txt").unwrap(), b"source")
            .unwrap();
        provider
            .insert_file(&Location::parse("archive/report.txt").unwrap(), b"existing")
            .unwrap();
        let rights = CapabilitySet::from_grants(
            [Enumerate, Read, Create]
                .into_iter()
                .map(|right| CapabilityGrant::allow(Location::root(), right)),
        );
        let mut files = FilesService::new(provider, rights);
        let source = Entry::from(source);

        assert!(matches!(
            dispatch(
                &mut files,
                Request::Copy {
                    resource: reference("report.txt", &source),
                    destination: "archive".into(),
                    name: "report.txt".into(),
                }
            ),
            Reply::Conflict
        ));
        let Reply::Listed { mut entries, .. } = dispatch(
            &mut files,
            Request::List {
                directory: "archive".into(),
                trash: false,
                after: None,
                before: None,
            },
        ) else {
            panic!("list destination")
        };
        let existing = entries.remove(0);
        let Reply::Read { contents } = dispatch(
            &mut files,
            Request::Read {
                resource: reference("archive/report.txt", &existing),
            },
        ) else {
            panic!("read existing destination")
        };
        assert_eq!(contents, b"existing");

        let Reply::Changed { entry: copied } = dispatch(
            &mut files,
            Request::Copy {
                resource: reference("report.txt", &source),
                destination: "other".into(),
                name: "report.txt".into(),
            },
        ) else {
            panic!("copy to an empty destination")
        };
        assert_eq!(copied.name, "report.txt");
        let Reply::Read { contents } = dispatch(
            &mut files,
            Request::Read {
                resource: reference("other/report.txt", &copied),
            },
        ) else {
            panic!("read copied file")
        };
        assert_eq!(contents, b"source");
    }

    #[test]
    fn copy_into_a_descendant_reports_a_conflict_through_the_owner_channel() {
        use CapabilityRight::*;

        let mut provider = InMemoryProvider::new();
        let source = provider
            .insert_folder(&Location::parse("folder").unwrap())
            .unwrap();
        provider
            .insert_folder(&Location::parse("folder/nested").unwrap())
            .unwrap();
        let rights = CapabilitySet::from_grants(
            [Enumerate, Read, Create]
                .into_iter()
                .map(|right| CapabilityGrant::allow(Location::root(), right)),
        );
        let mut files = FilesService::new(provider, rights);
        let source = Entry::from(source);

        assert!(matches!(
            dispatch(
                &mut files,
                Request::Copy {
                    resource: reference("folder", &source),
                    destination: "folder/nested".into(),
                    name: "copy".into(),
                }
            ),
            Reply::Conflict
        ));
        assert!(matches!(
            dispatch(
                &mut files,
                Request::Copy {
                    resource: reference("folder", &source),
                    destination: "folder".into(),
                    name: "folder".into(),
                }
            ),
            Reply::Conflict
        ));
    }

    #[test]
    fn copy_operations_poll_owner_activity_and_leave_no_partial_copy() {
        use CapabilityRight::*;

        for (duplicate, failing_check) in [(false, 2), (true, 4)] {
            let mut provider = InMemoryProvider::new();
            let source = provider
                .insert_folder(&Location::parse("folder").unwrap())
                .unwrap();
            for name in ["a.txt", "b.txt", "c.txt"] {
                provider
                    .insert_file(&Location::parse(&format!("folder/{name}")).unwrap(), b"x")
                    .unwrap();
            }
            let rights = CapabilitySet::from_grants(
                [Enumerate, Read, Create]
                    .into_iter()
                    .map(|right| CapabilityGrant::allow(Location::root(), right)),
            );
            let mut files = FilesService::new(provider, rights);
            let source = Entry::from(source);
            let mut checks = 0;
            let mut check_active = || {
                checks += 1;
                if checks == failing_check {
                    Err(io::ErrorKind::BrokenPipe.into())
                } else {
                    Ok(())
                }
            };
            let request = if duplicate {
                Request::Duplicate {
                    resource: reference("folder", &source),
                }
            } else {
                Request::Copy {
                    resource: reference("folder", &source),
                    destination: String::new(),
                    name: "copy".into(),
                }
            };

            assert!(matches!(
                dispatch_with_check(&mut files, request, &mut check_active),
                Reply::Rejected
            ));
            assert_eq!(checks, failing_check);
            let copied_name = if duplicate { "folder copy" } else { "copy" };
            assert_eq!(
                files
                    .metadata(&Location::parse(copied_name).unwrap())
                    .unwrap_err()
                    .kind,
                FilesErrorKind::NotFound
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn failed_copy_removes_a_partial_destination_and_preserves_the_source() {
        use std::fs;
        use std::os::unix::net::UnixListener;
        use std::path::PathBuf;

        struct TestDirectory(PathBuf);
        impl Drop for TestDirectory {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        let root = std::env::temp_dir().join(format!(
            "nagi-files-owner-duplicate-failure-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(root.join("bundle")).unwrap();
        fs::write(root.join("bundle/first.txt"), b"keep me").unwrap();
        let _unsupported = UnixListener::bind(root.join("bundle/z-socket")).unwrap();
        let root = TestDirectory(root);
        let provider = crate::SandboxProvider::new(&root.0).unwrap();
        let source = provider
            .metadata(&Location::parse("bundle").unwrap())
            .unwrap();
        let source = Entry::from(source);
        let rights = CapabilitySet::from_grants(
            [
                CapabilityRight::Read,
                CapabilityRight::Enumerate,
                CapabilityRight::Create,
            ]
            .into_iter()
            .map(|right| CapabilityGrant::allow(Location::root(), right)),
        );
        let mut files = FilesService::new(provider, rights);

        assert!(matches!(
            dispatch(
                &mut files,
                Request::Copy {
                    resource: reference("bundle", &source),
                    destination: String::new(),
                    name: "bundle copy".into(),
                }
            ),
            Reply::Rejected
        ));
        assert!(!root.0.join("bundle copy").exists());
        assert_eq!(
            fs::read(root.0.join("bundle/first.txt")).unwrap(),
            b"keep me"
        );
    }

    #[test]
    fn restore_conflict_is_typed_and_the_existing_restore_as_path_preserves_both_files() {
        use std::fs;
        use std::path::PathBuf;
        use CapabilityRight::*;

        struct TestDirectory(PathBuf);
        impl Drop for TestDirectory {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let root = std::env::temp_dir().join(format!(
            "nagi-files-restore-as-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let root = TestDirectory(root);
        fs::create_dir(root.0.join("archive")).unwrap();
        fs::write(root.0.join("archive/report.txt"), b"trashed contents").unwrap();
        let mut provider = crate::SandboxProvider::new(&root.0).unwrap();
        let trashed = provider
            .trash(&Location::parse("archive/report.txt").unwrap())
            .unwrap();
        fs::remove_dir(root.0.join("archive")).unwrap();
        fs::write(root.0.join("report.txt"), b"new contents").unwrap();
        let rights = CapabilitySet::from_grants(
            [Enumerate, Read, Restore]
                .into_iter()
                .map(|right| CapabilityGrant::allow(Location::root(), right)),
        );
        let mut files = FilesService::new(provider, rights);
        let id = trashed.id.to_string();

        assert!(matches!(
            dispatch(
                &mut files,
                Request::Restore {
                    trash_id: id.clone(),
                    destination: None,
                    name: None,
                }
            ),
            Reply::RestoreConflict { destination: Some(destination) }
                if destination == "report.txt"
        ));

        let Reply::Changed { entry: _restored } = dispatch(
            &mut files,
            Request::Restore {
                trash_id: id,
                destination: Some(String::new()),
                name: Some("report-restored.txt".into()),
            },
        ) else {
            panic!("restore as")
        };
        assert_eq!(
            fs::read(root.0.join("report.txt")).unwrap(),
            b"new contents"
        );
        assert_eq!(
            fs::read(root.0.join("report-restored.txt")).unwrap(),
            b"trashed contents"
        );
    }

    #[test]
    fn restore_as_requires_permission_for_both_locations() {
        let original = Location::parse("archive/report.txt").unwrap();
        let destination = Location::parse("restored/report.txt").unwrap();
        for (allow_original, allow_destination) in [(true, false), (false, true), (true, true)] {
            let mut provider = InMemoryProvider::new();
            provider.insert_folder(&original.parent().unwrap()).unwrap();
            provider.insert_folder(&destination.parent().unwrap()).unwrap();
            let entry = provider.insert_file(&original, b"payload").unwrap();
            let trashed = provider.trash(&original).unwrap();
            let grants = [
                (allow_original, &original),
                (allow_destination, &destination),
            ]
            .into_iter()
            .filter(|(allowed, _)| *allowed)
            .map(|(_, location)| CapabilityGrant::allow(location.clone(), CapabilityRight::Restore));
            let mut files = FilesService::new(provider, CapabilitySet::from_grants(grants));

            let reply = dispatch(
                &mut files,
                Request::Restore {
                    trash_id: trashed.id.to_string(),
                    destination: Some("restored".into()),
                    name: Some("report.txt".into()),
                },
            );
            if allow_original && allow_destination {
                assert!(matches!(reply, Reply::Changed { entry: restored }
                    if restored.id == entry.id.to_string() && restored.parent == "restored"));
                assert_eq!(
                    files.provider().read_file(&destination, 32).unwrap(),
                    b"payload"
                );
                assert!(files.provider().list_trash().unwrap().is_empty());
            } else {
                assert!(matches!(reply, Reply::Rejected));
                assert_eq!(files.provider().list_trash().unwrap(), vec![trashed]);
                assert_eq!(
                    files.provider().read_file(&destination, 32).unwrap_err().kind,
                    FilesErrorKind::NotFound
                );
            }
        }
    }

    #[test]
    fn list_channel_returns_bounded_pages_with_a_reusable_position() {
        use CapabilityRight::Enumerate;

        let mut provider = InMemoryProvider::new();
        for index in 0..130 {
            provider
                .insert_file(&Location::parse(&format!("item-{index:03}")).unwrap(), b"x")
                .unwrap();
        }
        let rights =
            CapabilitySet::from_grants([CapabilityGrant::allow(Location::root(), Enumerate)]);
        let mut files = FilesService::new(provider, rights);

        let first_reply = dispatch(
            &mut files,
            Request::List {
                directory: String::new(),
                trash: false,
                after: None,
                before: None,
            },
        );
        assert!(encode_message(&first_reply, MAX_REPLY).is_ok());
        let Reply::Listed {
            entries: first,
            has_previous: first_previous,
            has_next: first_next,
        } = first_reply
        else {
            panic!("first page")
        };
        assert_eq!(first.len(), crate::DIRECTORY_PAGE_SIZE);
        assert!(!first_previous);
        assert!(first_next);
        let cursor = PageCursor {
            folder: false,
            name: first.last().unwrap().name.clone(),
        };
        let Reply::Listed {
            entries: second,
            has_previous,
            has_next,
        } = dispatch(
            &mut files,
            Request::List {
                directory: String::new(),
                trash: false,
                after: Some(cursor),
                before: None,
            },
        )
        else {
            panic!("second page")
        };
        assert_eq!(second.len(), crate::DIRECTORY_PAGE_SIZE);
        assert!(has_previous);
        assert!(has_next);
        assert!(first.last().unwrap().name < second.first().unwrap().name);
    }

    #[test]
    fn listing_channel_rechecks_owner_cancellation_before_returning_the_page() {
        use CapabilityRight::Enumerate;

        let mut provider = InMemoryProvider::new();
        provider
            .insert_file(&Location::parse("item").unwrap(), b"x")
            .unwrap();
        let rights =
            CapabilitySet::from_grants([CapabilityGrant::allow(Location::root(), Enumerate)]);
        let mut files = FilesService::new(provider, rights);
        let mut checks = 0;
        let mut check_active = || {
            checks += 1;
            if checks == 2 {
                Err(io::ErrorKind::BrokenPipe.into())
            } else {
                Ok(())
            }
        };

        assert!(matches!(
            dispatch_with_check(
                &mut files,
                Request::List {
                    directory: String::new(),
                    trash: false,
                    after: None,
                    before: None,
                },
                &mut check_active,
            ),
            Reply::Rejected
        ));
        assert_eq!(checks, 2);
    }

    #[test]
    fn checks_authorization_location_and_resource_identity() {
        let mut provider = InMemoryProvider::new();
        let file = provider
            .insert_file(&Location::parse("document").unwrap(), b"protected")
            .unwrap();
        let rights = CapabilitySet::from_grants([CapabilityGrant::allow(
            Location::root(),
            CapabilityRight::Read,
        )]);
        let mut files = FilesService::new(provider, rights);
        let entry = Entry::from(file);
        for request in [
            Request::List {
                directory: String::new(),
                trash: false,
                after: None,
                before: None,
            },
            Request::Trash {
                resource: reference("document", &entry),
            },
            Request::Read {
                resource: reference("../document", &entry),
            },
            Request::Read {
                resource: Reference {
                    location: "document".into(),
                    id: crate::ResourceId(999).to_string(),
                },
            },
        ] {
            assert!(matches!(dispatch(&mut files, request), Reply::Rejected));
        }
        assert!(matches!(
            dispatch(
                &mut files,
                Request::Read {
                    resource: reference("document", &entry)
                }
            ),
            Reply::Read { .. }
        ));
    }
}
