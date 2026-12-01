use super::{parse_id, Entry, Reference, Reply, Request};
use crate::{
    Actor, CapabilityAuthorizer, FileEntry, FileName, FilesService, FilesystemProvider, Location,
};

pub fn dispatch<P: FilesystemProvider, A: CapabilityAuthorizer>(
    service: &mut FilesService<P, A>,
    request: Request,
) -> Reply {
    dispatch_checked(service, request).unwrap_or(Reply::Rejected)
}

fn dispatch_checked<P: FilesystemProvider, A: CapabilityAuthorizer>(
    service: &mut FilesService<P, A>,
    request: Request,
) -> Option<Reply> {
    let actor = Actor::App;
    Some(match request {
        Request::List {
            directory,
            trash: false,
        } => Reply::Listed {
            entries: service
                .list(&Location::parse(&directory).ok()?)
                .ok()?
                .into_iter()
                .map(Entry::from)
                .collect(),
        },
        Request::List {
            directory,
            trash: true,
        } => {
            if !directory.is_empty() {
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
        Request::Read { resource } => {
            let source = checked_source(service, resource)?;
            let (contents, _) = service.open_file(&source, actor).ok()?;
            Reply::Read { contents }
        }
        Request::Create { parent, name } => {
            let (entry, _) = service
                .create_folder(
                    &Location::parse(&parent).ok()?,
                    &FileName::parse(&name).ok()?,
                    actor,
                )
                .ok()?;
            Reply::Changed {
                entry: entry.into(),
            }
        }
        Request::Rename { resource, name } => {
            let source = checked_source(service, resource)?;
            let (entry, _) = service
                .rename(&source, &FileName::parse(&name).ok()?, actor)
                .ok()?;
            Reply::Changed {
                entry: entry.into(),
            }
        }
        Request::Move {
            resource,
            destination,
            name,
        } => {
            let source = checked_source(service, resource)?;
            let (entry, _) = service
                .move_item(
                    &source,
                    &Location::parse(&destination).ok()?,
                    &FileName::parse(&name).ok()?,
                    actor,
                )
                .ok()?;
            Reply::Changed {
                entry: entry.into(),
            }
        }
        Request::Trash { resource } => {
            let source = checked_source(service, resource)?;
            let (entry, _) = service.trash(&source, actor).ok()?;
            Reply::Trashed {
                id: entry.id.to_string(),
            }
        }
        Request::Restore { trash_id } => {
            let (entry, _) = service.restore(parse_id(&trash_id)?, actor).ok()?;
            Reply::Changed {
                entry: entry.into(),
            }
        }
    })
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
    use crate::{CapabilityGrant, CapabilityRight, CapabilitySet, InMemoryProvider};

    fn reference(path: &str, entry: &Entry) -> Reference {
        Reference {
            location: path.into(),
            id: entry.id.clone(),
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
        let Reply::Listed { mut entries } = dispatch(
            &mut files,
            Request::List {
                directory: String::new(),
                trash: false,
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
            },
        ) else {
            panic!("list trash")
        };
        assert_eq!(entries[0].id, id);
        let Reply::Changed { entry: restored } =
            dispatch(&mut files, Request::Restore { trash_id: id })
        else {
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
