//! Volume Manager storage for the boot-selected development Data mount.

use super::{
    AppStorageKind, FilesRootEntry, FilesRootEntryKind, FilesRootMetadata, CALENDAR_APP_GID,
    CALENDAR_APP_ID, CALENDAR_APP_UID, NOTES_APP_GID, NOTES_APP_UID, NOTIFICATION_PROFILE_SLOTS,
    SETTINGS_APP_GID, SETTINGS_APP_ID, SETTINGS_APP_UID, TERMINAL_APP_GID, TERMINAL_APP_ID,
    TERMINAL_APP_UID, USER_FILES_APP_GID, USER_FILES_APP_UID,
};
use nagi_model::{ObjectId, UserId};
use rustix::fs::{
    fchown, flock, fsync, linkat, mkdirat, openat2, renameat, renameat_with, statx, unlinkat,
    AtFlags, Dir, FileType, FlockOperation, Gid, Mode, OFlags, RenameFlags, ResolveFlags,
    StatxFlags, Uid,
};
use rustix::io::Errno;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

const OBJECT_DIRECTORY: &str = "objects";
const FILES_ROOT: &str = "root";
const NOTES_APP_ROOT: &str = "app-root";
const NOTES_APP_ROOT_RESERVATION: &str = "app-root.v2";
const LEGACY_NOTES_APP_ROOT_RESERVATION: &str = "app-root.v1";
const PROFILE_APP_ROOT: &str = "app-root";
const PROFILE_APP_ROOT_RESERVATION: &str = "app-root.v2";
const LEGACY_PROFILE_APP_ROOT_RESERVATION: &str = "app-root.v1";
const PROFILE_APP_ROOT_INTENT: &str = "app-root.intent.v1";
const FILES_ROOT_RESERVATION: &str = "files-root.v2";
const LEGACY_FILES_ROOT_RESERVATION: &str = "reservation.v1";
const RESERVATION: &str = "reservation.v1";
const MAX_ID_BYTES: usize = 128;
const MAX_RECORD_BYTES: u64 = 512;

fn storage_layout(kind: AppStorageKind) -> (&'static str, &'static str) {
    match kind {
        AppStorageKind::Notes => ("profile-notes-v1", "NAGI-NOTES-PROFILE-2"),
        AppStorageKind::Settings => ("profile-settings-v1", "NAGI-SETTINGS-PROFILE-1"),
        AppStorageKind::Calendar => ("profile-calendar-v1", "NAGI-CALENDAR-PROFILE-1"),
        AppStorageKind::Terminal => ("profile-terminal-v1", "NAGI-TERMINAL-PROFILE-1"),
        AppStorageKind::UserFiles => ("profile-files-v1", "NAGI-FILES-PROFILE-1"),
        AppStorageKind::Activity => ("profile-activity-v1", "NAGI-ACTIVITY-PROFILE-1"),
        AppStorageKind::LogicalSessions => (
            "profile-logical-sessions-v1",
            "NAGI-LOGICAL-SESSIONS-PROFILE-1",
        ),
        AppStorageKind::PermissionPolicy => (
            "profile-permission-policy-v1",
            "NAGI-PERMISSION-POLICY-PROFILE-1",
        ),
        AppStorageKind::Notifications => {
            ("profile-notifications-v1", "NAGI-NOTIFICATIONS-PROFILE-1")
        }
    }
}

fn parse_reservation(
    kind: AppStorageKind,
    scope: &str,
    record: &str,
) -> io::Result<(ObjectId, bool)> {
    let (_, heading) = storage_layout(kind);
    let (observed_heading, record) = record.split_once('\n').ok_or(io::ErrorKind::InvalidData)?;
    if kind == AppStorageKind::Notes && observed_heading == "NAGI-NOTES-PROFILE-1" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "legacy Notes reservation v1 is unsupported",
        ));
    }
    if observed_heading != heading {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let hex = record
        .strip_prefix(scope)
        .and_then(|suffix| suffix.strip_suffix('\n'))
        .ok_or(io::ErrorKind::InvalidData)?;
    let object = u64::from_str_radix(hex, 16).map_err(|_| io::ErrorKind::InvalidData)?;
    if object == 0 || hex != format!("{object:016x}") {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok((ObjectId(object), true))
}

pub(super) fn reserve(
    data: &impl AsFd,
    selected_mount_id: u64,
    selected_data_identity_sha256: &[u8; 32],
    user: UserId,
    profile: &str,
    principal: &str,
    kind: AppStorageKind,
) -> io::Result<(OwnedFd, ObjectId, bool, Option<OwnedFd>)> {
    if kind == AppStorageKind::UserFiles {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let profile_root = open_profile_root(data, selected_mount_id, user, profile, principal, kind)?;
    let (_, heading) = storage_layout(kind);
    flock(&profile_root, FlockOperation::NonBlockingLockExclusive)?;
    let objects = private_directory(&profile_root, OBJECT_DIRECTORY)?;
    let scope = format!("{:016x}\n{profile}\n{principal}\n", user.0);
    let (object, allow_initial_index) = match open_beneath(
        &profile_root,
        RESERVATION,
        OFlags::RDONLY | OFlags::NONBLOCK,
    ) {
        Ok(fd) => {
            let file = File::from(fd);
            let metadata = file.metadata()?;
            if !metadata.is_file()
                || metadata.uid() != 0
                || metadata.mode() & 0o777 != 0o600
                || metadata.nlink() != 1
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let mut record = String::new();
            (&file)
                .take(MAX_RECORD_BYTES + 1)
                .read_to_string(&mut record)?;
            let reservation = parse_reservation(kind, &scope, &record)?;
            file.sync_all()?;
            reservation
        }
        Err(Errno::NOENT) => {
            // A profile with existing objects needs its original reservation.
            for entry in Dir::read_from(&objects)? {
                let entry = entry?;
                if !matches!(entry.file_name().to_bytes(), b"." | b"..") {
                    return Err(io::ErrorKind::InvalidData.into());
                }
            }
            let mut random = [0; 8];
            File::open("/dev/urandom")?.read_exact(&mut random)?;
            let object = u64::from_le_bytes(random);
            if object == 0 {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            let mut pending = File::from(rustix::fs::openat(
                &profile_root,
                ".",
                OFlags::TMPFILE | OFlags::WRONLY | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            )?);
            writeln!(pending, "{heading}\n{scope}{object:016x}")?;
            pending.sync_all()?;
            // Atomic publication without replacing an existing reservation.
            linkat(
                &pending,
                c"",
                &profile_root,
                RESERVATION,
                AtFlags::EMPTY_PATH,
            )?;
            (ObjectId(object), true)
        }
        Err(error) => return Err(error.into()),
    };
    let app_process_directory = match kind {
        AppStorageKind::Notes => Some(reserve_notes_app_process_root(
            &profile_root,
            selected_mount_id,
            selected_data_identity_sha256,
            user,
            profile,
            principal,
            NOTES_APP_UID,
            NOTES_APP_GID,
        )?),
        AppStorageKind::Settings | AppStorageKind::Calendar | AppStorageKind::Terminal => {
            Some(reserve_profile_app_process_root(
                &profile_root,
                ProfileAppRootRequest {
                    selected_mount_id,
                    identity: ProfileAppRootIdentity {
                        kind,
                        user,
                        profile,
                        principal,
                        object,
                        data_identity_sha256: selected_data_identity_sha256,
                    },
                },
            )?)
        }
        AppStorageKind::Notifications
        | AppStorageKind::Activity
        | AppStorageKind::LogicalSessions
        | AppStorageKind::PermissionPolicy => None,
        AppStorageKind::UserFiles => return Err(io::ErrorKind::InvalidInput.into()),
    };
    profile_root.sync_all()?;
    Ok((
        objects.into(),
        object,
        allow_initial_index,
        app_process_directory.map(OwnedFd::from),
    ))
}

#[derive(Clone, Copy)]
struct ProfileAppRootPolicy {
    heading: &'static str,
    uid: u32,
    gid: u32,
    app_id: &'static str,
}

struct ProfileAppRootIdentity<'a> {
    kind: AppStorageKind,
    user: UserId,
    profile: &'a str,
    principal: &'a str,
    object: ObjectId,
    data_identity_sha256: &'a [u8; 32],
}

struct ProfileAppRootRequest<'a> {
    selected_mount_id: u64,
    identity: ProfileAppRootIdentity<'a>,
}

fn profile_app_process_binding(kind: AppStorageKind) -> io::Result<ProfileAppRootPolicy> {
    match kind {
        AppStorageKind::Settings => Ok(ProfileAppRootPolicy {
            heading: "NAGI-SETTINGS-APP-ROOT-2",
            uid: SETTINGS_APP_UID,
            gid: SETTINGS_APP_GID,
            app_id: SETTINGS_APP_ID,
        }),
        AppStorageKind::Calendar => Ok(ProfileAppRootPolicy {
            heading: "NAGI-CALENDAR-APP-ROOT-2",
            uid: CALENDAR_APP_UID,
            gid: CALENDAR_APP_GID,
            app_id: CALENDAR_APP_ID,
        }),
        // The number is the record layout, which Settings and Calendar share.
        AppStorageKind::Terminal => Ok(ProfileAppRootPolicy {
            heading: "NAGI-TERMINAL-APP-ROOT-2",
            uid: TERMINAL_APP_UID,
            gid: TERMINAL_APP_GID,
            app_id: TERMINAL_APP_ID,
        }),
        _ => Err(io::ErrorKind::InvalidInput.into()),
    }
}

fn legacy_profile_app_process_heading(kind: AppStorageKind) -> io::Result<&'static str> {
    match kind {
        AppStorageKind::Settings => Ok("NAGI-SETTINGS-APP-ROOT-1"),
        AppStorageKind::Calendar => Ok("NAGI-CALENDAR-APP-ROOT-1"),
        _ => Err(io::ErrorKind::InvalidInput.into()),
    }
}

fn profile_app_root_record(
    policy: ProfileAppRootPolicy,
    identity: &ProfileAppRootIdentity<'_>,
    inode: u64,
) -> String {
    let data_identity = lowercase_hex(identity.data_identity_sha256);
    format!(
        "{}\n{:016x}\n{}\n{}\n{}\n{:08x}\n{:08x}\n{:016x}\n{inode:016x}\n{data_identity}\n",
        policy.heading,
        identity.user.0,
        identity.profile,
        identity.principal,
        policy.app_id,
        policy.uid,
        policy.gid,
        identity.object.0,
    )
}

fn profile_app_root_intent_record(
    policy: ProfileAppRootPolicy,
    identity: &ProfileAppRootIdentity<'_>,
) -> String {
    let data_identity = lowercase_hex(identity.data_identity_sha256);
    format!(
        "NAGI-PROFILE-APP-ROOT-INTENT-1\n{:016x}\n{}\n{}\n{}\n{:08x}\n{:08x}\n{:016x}\n{data_identity}\n",
        identity.user.0,
        identity.profile,
        identity.principal,
        policy.app_id,
        policy.uid,
        policy.gid,
        identity.object.0,
    )
}

fn read_private_profile_app_record(
    parent: &impl AsFd,
    name: &str,
) -> io::Result<Option<(File, String)>> {
    let record = match open_beneath(parent, name, OFlags::RDONLY | OFlags::NONBLOCK) {
        Ok(fd) => File::from(fd),
        Err(Errno::NOENT) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    validate_private_root_reservation(&record)?;
    let mut observed = String::new();
    (&record)
        .take(MAX_RECORD_BYTES + 1)
        .read_to_string(&mut observed)?;
    if observed.len() as u64 > MAX_RECORD_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    record.sync_all()?;
    Ok(Some((record, observed)))
}

fn publish_profile_app_record(parent: &impl AsFd, name: &str, contents: &str) -> io::Result<()> {
    let mut pending = File::from(rustix::fs::openat(
        parent,
        ".",
        OFlags::TMPFILE | OFlags::WRONLY | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?);
    pending.write_all(contents.as_bytes())?;
    pending.sync_all()?;
    linkat(&pending, c"", parent, name, AtFlags::EMPTY_PATH)?;
    fsync(parent)?;
    Ok(())
}

fn retire_profile_app_record(parent: &impl AsFd, name: &str, expected: &str) -> io::Result<()> {
    let Some((record, observed)) = read_private_profile_app_record(parent, name)? else {
        return Ok(());
    };
    if observed != expected {
        return Err(io::ErrorKind::InvalidData.into());
    }
    drop(record);
    match unlinkat(parent, name, AtFlags::empty()) {
        Ok(()) => fsync(parent)?,
        Err(Errno::NOENT) => {}
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

fn retire_legacy_files_root_reservation_after_v2_sync(
    profile_root: &impl AsFd,
    expected: &str,
    sync_v2_parent: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    sync_v2_parent()?;
    retire_profile_app_record(profile_root, LEGACY_FILES_ROOT_RESERVATION, expected)
}

fn validate_legacy_profile_app_root_record(
    observed: &str,
    policy: ProfileAppRootPolicy,
    identity: &ProfileAppRootIdentity<'_>,
    inode: u64,
) -> io::Result<()> {
    let lines: Vec<_> = observed.split_terminator('\n').collect();
    let heading = legacy_profile_app_process_heading(identity.kind)?;
    let data_identity = lowercase_hex(identity.data_identity_sha256);
    // The v1 writer persisted the boot-local device after the app binding:
    // heading, user, profile, principal, AppId, uid, gid, device, inode, Data.
    let valid_device = lines.get(7).is_some_and(|value| {
        value.len() == 16
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            && u64::from_str_radix(value, 16).is_ok_and(|parsed| format!("{parsed:016x}") == *value)
    });
    if lines.len() != 10
        || lines[0] != heading
        || lines[1] != format!("{:016x}", identity.user.0)
        || lines[2] != identity.profile
        || lines[3] != identity.principal
        || lines[4] != policy.app_id
        || lines[5] != format!("{:08x}", policy.uid)
        || lines[6] != format!("{:08x}", policy.gid)
        || !valid_device
        || lines[8] != format!("{inode:016x}")
        || lines[9] != data_identity
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}

fn files_root_reservation_record(
    user: UserId,
    profile: &str,
    principal: &str,
    inode: u64,
    data_identity_sha256: &[u8; 32],
) -> String {
    let data_identity = lowercase_hex(data_identity_sha256);
    format!(
        "NAGI-FILES-PROFILE-2\n{:016x}\n{profile}\n{principal}\n{inode:016x}\n{data_identity}\n",
        user.0,
    )
}

fn validate_legacy_files_root_record(
    observed: &str,
    user: UserId,
    profile: &str,
    principal: &str,
    inode: u64,
) -> io::Result<()> {
    let lines: Vec<_> = observed.split_terminator('\n').collect();
    // The v1 writer stored a boot-local device number. Require its canonical
    // shape and the exact root inode, but do not compare that device number:
    // Linux may assign a different st_dev to the same verified Data volume
    // after restart.
    let valid_legacy_device = lines.get(4).is_some_and(|value| {
        value.len() == 16
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            && u64::from_str_radix(value, 16).is_ok_and(|parsed| format!("{parsed:016x}") == *value)
    });
    if lines.len() != 6
        || lines[0] != "NAGI-FILES-PROFILE-1"
        || lines[1] != format!("{:016x}", user.0)
        || lines[2] != profile
        || lines[3] != principal
        || !valid_legacy_device
        || lines[5] != format!("{inode:016x}")
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}

fn profile_app_root_path_exists(parent: &impl AsFd) -> io::Result<bool> {
    match open_beneath(parent, PROFILE_APP_ROOT, OFlags::RDONLY | OFlags::DIRECTORY) {
        Ok(_) => Ok(true),
        Err(Errno::NOENT) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// Resume provisioning only when an owner-only intent written before the
/// filesystem side effect matches this exact profile/app/Data reservation.
/// The incomplete root must still be empty; completed roots use their final
/// reservation record and may contain app data.
fn resume_empty_profile_app_root(parent: &impl AsFd, uid: u32, gid: u32) -> io::Result<File> {
    match mkdirat(parent, PROFILE_APP_ROOT, Mode::RWXU) {
        Ok(()) | Err(Errno::EXIST) => {}
        Err(error) => return Err(error.into()),
    }
    let root = File::from(open_beneath(
        parent,
        PROFILE_APP_ROOT,
        OFlags::RDONLY | OFlags::DIRECTORY,
    )?);
    let metadata = root.metadata()?;
    if metadata.mode() & 0o777 != 0o700 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let owner = (metadata.uid(), metadata.gid());
    if owner != (0, 0) && owner != (uid, gid) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    for entry in Dir::read_from(&root)? {
        if !matches!(entry?.file_name().to_bytes(), b"." | b"..") {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    if (metadata.uid(), metadata.gid()) == (0, 0) {
        fchown(&root, Some(Uid::from_raw(uid)), Some(Gid::from_raw(gid)))?;
    }
    root.sync_all()?;
    fsync(parent)?;
    let metadata = root.metadata()?;
    if metadata.uid() != uid || metadata.gid() != gid || metadata.mode() & 0o777 != 0o700 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(root)
}

/// Reserve an app-owned Settings, Calendar or Terminal directory. The intent is synced
/// before root creation, so only a matching owner-only record can resume an
/// interrupted first reservation. A root without a trusted record is rejected.
fn reserve_profile_app_process_root(
    profile_root: &impl AsFd,
    request: ProfileAppRootRequest<'_>,
) -> io::Result<File> {
    let identity = &request.identity;
    let policy = profile_app_process_binding(identity.kind)?;
    let expected_intent = profile_app_root_intent_record(policy, identity);
    let current = read_private_profile_app_record(profile_root, PROFILE_APP_ROOT_RESERVATION)?;
    let legacy =
        read_private_profile_app_record(profile_root, LEGACY_PROFILE_APP_ROOT_RESERVATION)?;
    let intent = read_private_profile_app_record(profile_root, PROFILE_APP_ROOT_INTENT)?;
    if intent
        .as_ref()
        .is_some_and(|(_, observed)| observed != &expected_intent)
    {
        return Err(io::ErrorKind::InvalidData.into());
    }

    if current.is_some() || legacy.is_some() {
        let root =
            open_private_app_directory(profile_root, PROFILE_APP_ROOT, policy.uid, policy.gid)?;
        require_same_mount(&root, request.selected_mount_id)?;
        let metadata = root.metadata()?;
        let expected = profile_app_root_record(policy, identity, metadata.ino());
        if let Some((_, observed)) = current.as_ref() {
            if observed != &expected {
                return Err(io::ErrorKind::InvalidData.into());
            }
        } else {
            let (_, observed) = legacy.as_ref().expect("legacy record checked above");
            validate_legacy_profile_app_root_record(observed, policy, identity, metadata.ino())?;
            publish_profile_app_record(profile_root, PROFILE_APP_ROOT_RESERVATION, &expected)?;
        }
        if let Some((_, observed)) = legacy.as_ref() {
            validate_legacy_profile_app_root_record(observed, policy, identity, metadata.ino())?;
            retire_profile_app_record(profile_root, LEGACY_PROFILE_APP_ROOT_RESERVATION, observed)?;
        }
        if intent.is_some() {
            retire_profile_app_record(profile_root, PROFILE_APP_ROOT_INTENT, &expected_intent)?;
        }
        return Ok(root);
    }

    if intent.is_none() {
        if profile_app_root_path_exists(profile_root)? {
            return Err(io::ErrorKind::InvalidData.into());
        }
        publish_profile_app_record(profile_root, PROFILE_APP_ROOT_INTENT, &expected_intent)?;
    }
    let root = resume_empty_profile_app_root(profile_root, policy.uid, policy.gid)?;
    require_same_mount(&root, request.selected_mount_id)?;
    let metadata = root.metadata()?;
    let expected = profile_app_root_record(policy, identity, metadata.ino());
    publish_profile_app_record(profile_root, PROFILE_APP_ROOT_RESERVATION, &expected)?;
    retire_profile_app_record(profile_root, PROFILE_APP_ROOT_INTENT, &expected_intent)?;
    Ok(root)
}

fn open_private_app_directory(
    parent: &impl AsFd,
    name: &str,
    uid: u32,
    gid: u32,
) -> io::Result<File> {
    let directory = File::from(open_beneath(
        parent,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY,
    )?);
    let metadata = directory.metadata()?;
    if metadata.uid() != uid || metadata.gid() != gid || metadata.mode() & 0o777 != 0o700 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(directory)
}

fn open_profile_root(
    data: &impl AsFd,
    selected_mount_id: u64,
    user: UserId,
    profile: &str,
    principal: &str,
    kind: AppStorageKind,
) -> io::Result<File> {
    if user.0 == 0
        || !valid_label(profile.strip_prefix("profile_").unwrap_or(""), false)
        || !valid_label(principal, true)
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    verify_profile_data_root(data, selected_mount_id)?;

    let (profile_directory, _) = storage_layout(kind);
    let profiles = private_directory(data, profile_directory)?;
    if kind == AppStorageKind::Notifications {
        // Slot admission and writes serialize under the same volume gate.
        flock(&profiles, FlockOperation::NonBlockingLockExclusive)?;
        match open_private_directory(&profiles, profile) {
            Ok(current) => return Ok(current),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
        if other_notification_reservations(&profiles, profile, NOTIFICATION_PROFILE_SLOTS)?
            >= NOTIFICATION_PROFILE_SLOTS
        {
            return Err(io::ErrorKind::StorageFull.into());
        }
    }
    private_directory(&profiles, profile)
}

fn verify_profile_data_root(data: &impl AsFd, selected_mount_id: u64) -> io::Result<()> {
    require_same_mount(data, selected_mount_id)?;
    let metadata = rustix::fs::fstat(data)?;
    if metadata.st_uid != 0 || metadata.st_mode & 0o022 != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

/// Serialize notification writes within the selected Data volume. Count
/// reserved slots as full even when their snapshot has not been created.
pub(super) fn with_notification_reservations<R>(
    data: &impl AsFd,
    selected_mount_id: u64,
    current_profile: &str,
    limit: usize,
    write: impl FnOnce(usize) -> R,
) -> io::Result<R> {
    if limit == 0
        || !valid_label(
            current_profile.strip_prefix("profile_").unwrap_or(""),
            false,
        )
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    verify_profile_data_root(data, selected_mount_id)?;
    let (directory, _) = storage_layout(AppStorageKind::Notifications);
    let profiles = open_private_directory(data, directory)?;
    flock(&profiles, FlockOperation::NonBlockingLockExclusive)?;
    open_private_directory(&profiles, current_profile)?;
    let reserved = other_notification_reservations(&profiles, current_profile, limit)?;
    Ok(write(reserved))
}

fn other_notification_reservations(
    profiles: &File,
    current_profile: &str,
    limit: usize,
) -> io::Result<usize> {
    let mut reserved = 0;
    for entry in Dir::read_from(profiles)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .to_str()
            .map_err(|_| io::ErrorKind::InvalidData)?;
        if matches!(name, "." | "..") || name == current_profile {
            continue;
        }
        if !valid_label(name.strip_prefix("profile_").unwrap_or(""), false) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        open_private_directory(profiles, name)?;
        reserved += 1;
        if reserved == limit {
            break;
        }
    }
    Ok(reserved)
}

pub(super) fn reserve_files_root(
    data: &impl AsFd,
    selected_mount_id: u64,
    selected_data_identity_sha256: &[u8; 32],
    user: UserId,
    profile: &str,
    principal: &str,
) -> io::Result<OwnedFd> {
    let kind = AppStorageKind::UserFiles;
    let profile_root = open_profile_root(data, selected_mount_id, user, profile, principal, kind)?;
    flock(&profile_root, FlockOperation::NonBlockingLockExclusive)?;
    let current = read_private_profile_app_record(&profile_root, FILES_ROOT_RESERVATION)?;
    let legacy = read_private_profile_app_record(&profile_root, LEGACY_FILES_ROOT_RESERVATION)?;
    let root = if current.is_some() || legacy.is_some() {
        open_files_private_directory(&profile_root, FILES_ROOT)?
    } else {
        provision_empty_files_directory(&profile_root, FILES_ROOT)?
    };
    require_same_mount(&root, selected_mount_id)?;
    let metadata = root.metadata()?;
    let expected = files_root_reservation_record(
        user,
        profile,
        principal,
        metadata.ino(),
        selected_data_identity_sha256,
    );

    if let Some((_, observed)) = current.as_ref() {
        if observed != &expected {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    if let Some((_, observed)) = legacy.as_ref() {
        validate_legacy_files_root_record(observed, user, profile, principal, metadata.ino())?;
    }

    if current.is_none() {
        // Publish the stable identity first. If publication or the following
        // directory sync fails, the v1 record remains available for retry.
        publish_profile_app_record(&profile_root, FILES_ROOT_RESERVATION, &expected)?;
    }
    if let Some((_, observed)) = legacy.as_ref() {
        // A retry can observe both names even when the prior v2 parent sync
        // failed. Re-sync the validated v2 name before unlinking the only
        // legacy recovery record; if this fails, v1 remains untouched.
        retire_legacy_files_root_reservation_after_v2_sync(&profile_root, observed, || {
            fsync(&profile_root)?;
            Ok(())
        })?;
    }
    profile_root.sync_all()?;
    Ok(root.into())
}

pub(super) fn open_files_path(
    root: &impl AsFd,
    relative: &Path,
    flags: OFlags,
    mode: Mode,
) -> io::Result<File> {
    if relative.as_os_str().is_empty()
        || !relative
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mount_id = files_mount_id(root)?;
    let file = openat2(
        root,
        relative,
        flags | OFlags::CLOEXEC,
        mode,
        files_resolve_flags(),
    )?;
    require_files_mount(&file, mount_id)?;
    Ok(File::from(file))
}

const fn files_resolve_flags() -> ResolveFlags {
    ResolveFlags::BENEATH
        .union(ResolveFlags::NO_MAGICLINKS)
        .union(ResolveFlags::NO_SYMLINKS)
        .union(ResolveFlags::NO_XDEV)
}

fn validate_files_path(path: &Path, allow_root: bool) -> io::Result<()> {
    let bytes = path.as_os_str().as_bytes();
    if bytes.is_empty() && allow_root {
        return Ok(());
    }
    if bytes == b"." && allow_root {
        return Ok(());
    }
    if path.is_absolute()
        || bytes.is_empty()
        || bytes
            .split(|byte| *byte == b'/')
            .any(|part| part.is_empty() || part == b"." || part == b"..")
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(())
}

fn files_mount_id(fd: &impl AsFd) -> io::Result<u64> {
    let stat = statx(fd, "", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID)?;
    if stat.stx_mask & StatxFlags::MNT_ID.bits() == 0 {
        return Err(io::ErrorKind::Unsupported.into());
    }
    Ok(stat.stx_mnt_id)
}

fn require_files_mount(fd: &impl AsFd, expected: u64) -> io::Result<()> {
    if files_mount_id(fd)? != expected {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

fn open_files_directory(root: &impl AsFd, mount_id: u64, relative: &Path) -> io::Result<OwnedFd> {
    validate_files_path(relative, true)?;
    let path = if relative.as_os_str().is_empty() {
        Path::new(".")
    } else {
        relative
    };
    let directory = openat2(
        root,
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        files_resolve_flags(),
    )?;
    require_files_mount(&directory, mount_id)?;
    Ok(directory)
}

fn files_parent_and_name(
    root: &impl AsFd,
    mount_id: u64,
    relative: &Path,
) -> io::Result<(OwnedFd, std::ffi::OsString)> {
    validate_files_path(relative, false)?;
    let name = relative
        .file_name()
        .filter(|name| name.as_bytes() != b"." && name.as_bytes() != b"..")
        .ok_or(io::ErrorKind::InvalidInput)?
        .to_os_string();
    let parent = relative.parent().unwrap_or_else(|| Path::new(""));
    Ok((open_files_directory(root, mount_id, parent)?, name))
}

fn statx_at(parent: &impl AsFd, name: &std::ffi::OsStr) -> io::Result<rustix::fs::Statx> {
    let requested = StatxFlags::BASIC_STATS | StatxFlags::MNT_ID;
    let stat = statx(parent, name, AtFlags::SYMLINK_NOFOLLOW, requested)?;
    if stat.stx_mask & (StatxFlags::TYPE | StatxFlags::INO | StatxFlags::MNT_ID).bits()
        != (StatxFlags::TYPE | StatxFlags::INO | StatxFlags::MNT_ID).bits()
    {
        return Err(io::ErrorKind::Unsupported.into());
    }
    Ok(stat)
}

fn statx_fd(fd: &impl AsFd) -> io::Result<rustix::fs::Statx> {
    let requested = StatxFlags::BASIC_STATS | StatxFlags::MNT_ID;
    let stat = statx(fd, "", AtFlags::EMPTY_PATH, requested)?;
    if stat.stx_mask & requested.bits() != requested.bits() {
        return Err(io::ErrorKind::Unsupported.into());
    }
    Ok(stat)
}

fn linux_device_number(major: u32, minor: u32) -> u64 {
    (u64::from(major & 0x0000_0fff) << 8)
        | u64::from(minor & 0x0000_00ff)
        | (u64::from(minor & 0xffff_ff00) << 12)
        | (u64::from(major & 0xffff_f000) << 32)
}

fn files_metadata(stat: &rustix::fs::Statx) -> FilesRootMetadata {
    let file_type = FileType::from_raw_mode(stat.stx_mode.into());
    let kind = if file_type.is_file() {
        FilesRootEntryKind::RegularFile
    } else if file_type.is_dir() {
        FilesRootEntryKind::Directory
    } else if file_type.is_symlink() {
        FilesRootEntryKind::Symlink
    } else {
        FilesRootEntryKind::Other
    };
    FilesRootMetadata {
        kind,
        device: linux_device_number(stat.stx_dev_major, stat.stx_dev_minor),
        inode: stat.stx_ino,
        size_bytes: stat.stx_size,
        mode: u32::from(stat.stx_mode),
        uid: stat.stx_uid,
        gid: stat.stx_gid,
        created_at_seconds: (stat.stx_mask & StatxFlags::BTIME.bits() != 0)
            .then_some(stat.stx_btime.tv_sec),
        modified_at_seconds: (stat.stx_mask & StatxFlags::MTIME.bits() != 0)
            .then_some(stat.stx_mtime.tv_sec),
    }
}

fn files_symlink_metadata_at(
    root: &impl AsFd,
    mount_id: u64,
    relative: &Path,
) -> io::Result<FilesRootMetadata> {
    let (parent, name) = files_parent_and_name(root, mount_id, relative)?;
    let stat = statx_at(&parent, &name)?;
    if stat.stx_mnt_id != mount_id {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(files_metadata(&stat))
}

pub(super) fn read_files_directory(
    root: &impl AsFd,
    relative: &Path,
) -> io::Result<Vec<FilesRootEntry>> {
    let mut values = Vec::new();
    visit_files_directory(root, relative, |entry| {
        values.push(entry);
        Ok(())
    })?;
    Ok(values)
}

pub(super) fn visit_files_directory(
    root: &impl AsFd,
    relative: &Path,
    mut visitor: impl FnMut(FilesRootEntry) -> io::Result<()>,
) -> io::Result<()> {
    let mount_id = files_mount_id(root)?;
    let directory = open_files_directory(root, mount_id, relative)?;
    let entries = Dir::read_from(&directory)?;
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        if matches!(name.to_bytes(), b"." | b"..") {
            continue;
        }
        let name = name
            .to_str()
            .map_err(|_| io::ErrorKind::InvalidData)?
            .to_owned();
        let child = if relative.as_os_str().is_empty() || relative == Path::new(".") {
            PathBuf::from(&name)
        } else {
            relative.join(&name)
        };
        visitor(FilesRootEntry {
            name,
            metadata: files_symlink_metadata_at(root, mount_id, &child)?,
        })?;
    }
    Ok(())
}

pub(super) fn files_symlink_metadata(
    root: &impl AsFd,
    relative: &Path,
) -> io::Result<FilesRootMetadata> {
    let mount_id = files_mount_id(root)?;
    if relative.as_os_str().is_empty() || relative == Path::new(".") {
        validate_files_path(relative, true)?;
        let stat = statx_fd(root)?;
        if stat.stx_mnt_id != mount_id {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        return Ok(files_metadata(&stat));
    }
    files_symlink_metadata_at(root, mount_id, relative)
}

fn sync_files_directory_at(root: &impl AsFd, mount_id: u64, relative: &Path) -> io::Result<()> {
    let directory = open_files_directory(root, mount_id, relative)?;
    rustix::fs::fsync(&directory)?;
    Ok(())
}

pub(super) fn sync_files_directory(root: &impl AsFd, relative: &Path) -> io::Result<()> {
    let mount_id = files_mount_id(root)?;
    sync_files_directory_at(root, mount_id, relative)
}

pub(super) fn sync_files_parent(root: &impl AsFd, relative: &Path) -> io::Result<()> {
    let mount_id = files_mount_id(root)?;
    validate_files_path(relative, false)?;
    let parent = relative.parent().unwrap_or_else(|| Path::new(""));
    sync_files_directory_at(root, mount_id, parent)
}

// The scoped owner is the sole writer. The trusted namespace keeps the
// attribute outside the Files app's authority even for user-owned entries.
const FILES_ENTRY_ID_ATTRIBUTE: &str = "trusted.nagi.files.identity";
const FILES_ENTRY_ID_VERSION: u8 = 1;
const FILES_ENTRY_ID_BYTES: usize = 17;

fn decode_files_entry_id(bytes: &[u8]) -> io::Result<u128> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    let Some((&FILES_ENTRY_ID_VERSION, id_bytes)) = bytes.split_first() else {
        return Err(invalid());
    };
    let id = u128::from_be_bytes(id_bytes.try_into().map_err(|_| invalid())?);
    if id == 0 {
        return Err(invalid());
    }
    Ok(id)
}

#[cfg(test)]
#[test]
fn files_entry_id_rejects_unknown_version_zero_and_wrong_length() {
    let mut record = [0; FILES_ENTRY_ID_BYTES];
    record[0] = FILES_ENTRY_ID_VERSION;
    assert_eq!(
        decode_files_entry_id(&record).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    record[16] = 7;
    assert_eq!(decode_files_entry_id(&record).unwrap(), 7);
    assert!(decode_files_entry_id(&record[..16]).is_err());
    record[0] = 2;
    assert!(decode_files_entry_id(&record).is_err());
}

fn open_files_identity_entry(
    root: &impl AsFd,
    relative: &Path,
    expected: FilesRootMetadata,
) -> io::Result<(OwnedFd, FilesRootMetadata)> {
    validate_files_path(relative, false)?;
    let mount_id = files_mount_id(root)?;
    if !matches!(
        expected.kind,
        FilesRootEntryKind::RegularFile | FilesRootEntryKind::Directory
    ) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // Resolve metadata again before the data open. In particular, do not
    // open a final symlink, socket, or special inode as a regular file.
    let current = files_symlink_metadata_at(root, mount_id, relative)?;
    let key = |metadata: FilesRootMetadata| (metadata.kind, metadata.device, metadata.inode);
    if key(current) != key(expected) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC;
    if expected.kind == FilesRootEntryKind::Directory {
        flags |= OFlags::DIRECTORY;
    }
    let fd = openat2(root, relative, flags, Mode::empty(), files_resolve_flags())?;
    require_files_mount(&fd, mount_id)?;
    let stat = statx_fd(&fd)?;
    let actual = files_metadata(&stat);
    if key(actual) != key(expected)
        || (actual.kind == FilesRootEntryKind::RegularFile && stat.stx_nlink != 1)
    {
        return Err(io::ErrorKind::InvalidData.into());
    }

    Ok((fd, actual))
}

fn read_files_entry_id(fd: &impl AsFd) -> io::Result<Option<u128>> {
    let mut stored = [0; FILES_ENTRY_ID_BYTES + 1];
    match rustix::fs::fgetxattr(fd, FILES_ENTRY_ID_ATTRIBUTE, &mut stored[..]) {
        Ok(count) => decode_files_entry_id(&stored[..count]).map(Some),
        Err(Errno::NODATA) => Ok(None),
        Err(Errno::RANGE) => Err(io::ErrorKind::InvalidData.into()),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn existing_durable_files_entry(
    root: &impl AsFd,
    relative: &Path,
    expected: FilesRootMetadata,
) -> io::Result<Option<(FilesRootMetadata, u128)>> {
    let (fd, actual) = open_files_identity_entry(root, relative, expected)?;
    Ok(read_files_entry_id(&fd)?.map(|id| (actual, id)))
}

pub(super) fn open_verified_files_entry(
    root: &impl AsFd,
    relative: &Path,
    expected: FilesRootMetadata,
    id: u128,
) -> io::Result<Option<(OwnedFd, FilesRootMetadata)>> {
    let (fd, actual) = open_files_identity_entry(root, relative, expected)?;
    Ok((read_files_entry_id(&fd)? == Some(id)).then_some((fd, actual)))
}

pub(super) fn durable_files_entry_id(
    root: &impl AsFd,
    relative: &Path,
    expected: FilesRootMetadata,
) -> io::Result<(FilesRootMetadata, u128)> {
    use rustix::fs::{fsetxattr, XattrFlags};
    use rustix::rand::{getrandom, GetRandomFlags};

    let (fd, actual) = open_files_identity_entry(root, relative, expected)?;
    if let Some(id) = read_files_entry_id(&fd)? {
        // A previous initializer may have written the attribute but failed
        // its sync. Do not publish that identity until this sync succeeds.
        fsync(&fd)?;
        return Ok((actual, id));
    }

    let mut new_id = [0; FILES_ENTRY_ID_BYTES];
    new_id[0] = FILES_ENTRY_ID_VERSION;
    if getrandom(&mut new_id[1..], GetRandomFlags::empty())? != FILES_ENTRY_ID_BYTES - 1 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    let generated = decode_files_entry_id(&new_id)?;
    let id = match fsetxattr(&fd, FILES_ENTRY_ID_ATTRIBUTE, &new_id, XattrFlags::CREATE) {
        Ok(()) => generated,
        Err(Errno::EXIST) => read_files_entry_id(&fd)?.ok_or(io::ErrorKind::InvalidData)?,
        Err(error) => return Err(error.into()),
    };
    fsync(&fd)?;
    Ok((actual, id))
}

pub(super) fn create_files_file(
    root: &impl AsFd,
    relative: &Path,
    contents: &[u8],
) -> io::Result<FilesRootMetadata> {
    let mount_id = files_mount_id(root)?;
    let (parent, name) = files_parent_and_name(root, mount_id, relative)?;
    let mut created = false;
    let result = (|| {
        let fd = openat2(
            &parent,
            &name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
            files_resolve_flags(),
        )?;
        created = true;
        let mut file = File::from(fd);
        require_files_mount(&file, mount_id)?;
        file.write_all(contents)?;
        file.sync_all()?;
        rustix::fs::fsync(&parent)?;
        files_symlink_metadata_at(root, mount_id, relative)
    })();
    if result.is_err() && created {
        let _ = unlinkat(&parent, &name, AtFlags::empty());
        let _ = rustix::fs::fsync(&parent);
    }
    result
}

pub(super) fn write_existing_files_file(
    root: &impl AsFd,
    relative: &Path,
    contents: &[u8],
) -> io::Result<FilesRootMetadata> {
    let mount_id = files_mount_id(root)?;
    let before = files_symlink_metadata_at(root, mount_id, relative)?;
    if before.kind != FilesRootEntryKind::RegularFile {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut file = File::from(openat2(
        root,
        relative,
        OFlags::WRONLY | OFlags::CLOEXEC,
        Mode::empty(),
        files_resolve_flags(),
    )?);
    require_files_mount(&file, mount_id)?;
    let opened = statx_fd(&file)?;
    let opened_metadata = files_metadata(&opened);
    if opened_metadata.kind != FilesRootEntryKind::RegularFile
        || opened_metadata.device != before.device
        || opened_metadata.inode != before.inode
    {
        return Err(io::ErrorKind::Other.into());
    }
    file.set_len(0)?;
    file.write_all(contents)?;
    file.sync_all()?;
    sync_files_parent(root, relative)?;
    files_symlink_metadata_at(root, mount_id, relative)
}

pub(super) fn create_files_directory(root: &impl AsFd, relative: &Path) -> io::Result<()> {
    let mount_id = files_mount_id(root)?;
    let (parent, name) = files_parent_and_name(root, mount_id, relative)?;
    mkdirat(&parent, &name, Mode::RWXU)?;
    rustix::fs::fsync(&parent)?;
    Ok(())
}

pub(super) fn unlink_files_entry(root: &impl AsFd, relative: &Path) -> io::Result<()> {
    let mount_id = files_mount_id(root)?;
    let (parent, name) = files_parent_and_name(root, mount_id, relative)?;
    let metadata = files_symlink_metadata_at(root, mount_id, relative)?;
    match metadata.kind {
        FilesRootEntryKind::RegularFile | FilesRootEntryKind::Symlink => {
            unlinkat(&parent, &name, AtFlags::empty())?;
        }
        FilesRootEntryKind::Directory => return Err(io::ErrorKind::IsADirectory.into()),
        FilesRootEntryKind::Other => return Err(io::ErrorKind::Unsupported.into()),
    }
    rustix::fs::fsync(&parent)?;
    Ok(())
}

pub(super) fn remove_empty_files_directory(root: &impl AsFd, relative: &Path) -> io::Result<()> {
    let mount_id = files_mount_id(root)?;
    let (parent, name) = files_parent_and_name(root, mount_id, relative)?;
    let metadata = files_symlink_metadata_at(root, mount_id, relative)?;
    if metadata.kind != FilesRootEntryKind::Directory {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    unlinkat(&parent, &name, AtFlags::REMOVEDIR)?;
    rustix::fs::fsync(&parent)?;
    Ok(())
}

pub(super) fn rename_files_entry(
    root: &impl AsFd,
    source: &Path,
    destination: &Path,
) -> io::Result<FilesRootMetadata> {
    let mount_id = files_mount_id(root)?;
    let (source_parent, source_name) = files_parent_and_name(root, mount_id, source)?;
    let (destination_parent, destination_name) =
        files_parent_and_name(root, mount_id, destination)?;
    let source_metadata = files_symlink_metadata_at(root, mount_id, source)?;
    if source_metadata.kind == FilesRootEntryKind::Symlink {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    if source_metadata.kind == FilesRootEntryKind::Directory {
        validate_files_tree_at(root, mount_id, source)?;
    } else if source_metadata.kind != FilesRootEntryKind::RegularFile {
        return Err(io::ErrorKind::Unsupported.into());
    }
    renameat_with(
        &source_parent,
        &source_name,
        &destination_parent,
        &destination_name,
        RenameFlags::NOREPLACE,
    )?;
    rustix::fs::fsync(&destination_parent)?;
    rustix::fs::fsync(&source_parent)?;
    files_symlink_metadata_at(root, mount_id, destination)
}

pub(super) fn replace_files_temp(
    root: &impl AsFd,
    temporary: &Path,
    destination: &Path,
    publish: impl FnOnce(&mut dyn FnMut() -> io::Result<()>) -> io::Result<()>,
) -> io::Result<()> {
    let mount_id = files_mount_id(root)?;
    validate_files_path(temporary, false)?;
    validate_files_path(destination, false)?;
    if temporary == destination {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    if temporary.parent().unwrap_or_else(|| Path::new(""))
        != destination.parent().unwrap_or_else(|| Path::new(""))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let (parent, temporary_name) = files_parent_and_name(root, mount_id, temporary)?;
    let (_, destination_name) = files_parent_and_name(root, mount_id, destination)?;
    let source_metadata = files_symlink_metadata_at(root, mount_id, temporary)?;
    if source_metadata.kind != FilesRootEntryKind::RegularFile {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    match files_symlink_metadata_at(root, mount_id, destination) {
        Ok(metadata) if metadata.kind == FilesRootEntryKind::RegularFile => {}
        Ok(_) => return Err(io::ErrorKind::InvalidInput.into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    publish(&mut || {
        renameat(&parent, &temporary_name, &parent, &destination_name).map_err(io::Error::from)
    })?;
    rustix::fs::fsync(&parent)?;
    Ok(())
}

fn validate_files_tree_at(root: &impl AsFd, mount_id: u64, relative: &Path) -> io::Result<()> {
    let metadata = files_symlink_metadata_at(root, mount_id, relative)?;
    match metadata.kind {
        FilesRootEntryKind::RegularFile => return Ok(()),
        FilesRootEntryKind::Symlink => return Err(io::ErrorKind::PermissionDenied.into()),
        FilesRootEntryKind::Other => return Err(io::ErrorKind::Unsupported.into()),
        FilesRootEntryKind::Directory => {}
    }
    let directory = open_files_directory(root, mount_id, relative)?;
    for entry in Dir::read_from(&directory)? {
        let entry = entry?;
        let name = entry.file_name();
        if matches!(name.to_bytes(), b"." | b"..") {
            continue;
        }
        let child = relative.join(std::ffi::OsStr::from_bytes(name.to_bytes()));
        validate_files_tree_at(root, mount_id, &child)?;
    }
    Ok(())
}

pub(super) fn validate_files_tree(root: &impl AsFd, relative: &Path) -> io::Result<()> {
    let mount_id = files_mount_id(root)?;
    validate_files_path(relative, false)?;
    validate_files_tree_at(root, mount_id, relative)
}

fn remove_files_path_at(
    root: &impl AsFd,
    mount_id: u64,
    relative: &Path,
    admit: &mut Option<impl FnOnce() -> io::Result<()>>,
) -> io::Result<()> {
    let (parent, name) = files_parent_and_name(root, mount_id, relative)?;
    let metadata = files_symlink_metadata_at(root, mount_id, relative)?;
    let flags = if metadata.kind == FilesRootEntryKind::Directory {
        let directory = open_files_directory(root, mount_id, relative)?;
        for entry in Dir::read_from(&directory)? {
            let entry = entry?;
            let child_name = entry.file_name();
            if matches!(child_name.to_bytes(), b"." | b"..") {
                continue;
            }
            remove_files_path_at(
                root,
                mount_id,
                &relative.join(std::ffi::OsStr::from_bytes(child_name.to_bytes())),
                admit,
            )?;
        }
        AtFlags::REMOVEDIR
    } else if matches!(
        metadata.kind,
        FilesRootEntryKind::RegularFile | FilesRootEntryKind::Symlink
    ) {
        AtFlags::empty()
    } else {
        return Err(io::ErrorKind::Unsupported.into());
    };
    if let Some(admit) = admit.take() {
        admit()?;
    }
    unlinkat(&parent, &name, flags)?;
    Ok(())
}

pub(super) fn remove_files_path(root: &impl AsFd, relative: &Path) -> io::Result<()> {
    remove_files_path_with_admission(root, relative, || Ok(()))
}

pub(super) fn remove_files_path_with_admission(
    root: &impl AsFd,
    relative: &Path,
    admit: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let mount_id = files_mount_id(root)?;
    validate_files_path(relative, false)?;
    let parent = relative.parent().unwrap_or_else(|| Path::new(""));
    remove_files_path_at(root, mount_id, relative, &mut Some(admit))?;
    sync_files_directory_at(root, mount_id, parent)
}

fn copy_files_path_at(
    root: &impl AsFd,
    mount_id: u64,
    source: &Path,
    destination: &Path,
    is_cancelled: &mut impl FnMut() -> bool,
    destination_created: &mut bool,
) -> io::Result<FilesRootMetadata> {
    if is_cancelled() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    let source_metadata = files_symlink_metadata_at(root, mount_id, source)?;
    if source_metadata.kind == FilesRootEntryKind::Directory && destination.starts_with(source) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    match source_metadata.kind {
        FilesRootEntryKind::RegularFile => {
            let (destination_parent, destination_name) =
                files_parent_and_name(root, mount_id, destination)?;
            let mut source_file = File::from(openat2(
                root,
                source,
                OFlags::RDONLY | OFlags::CLOEXEC,
                Mode::empty(),
                files_resolve_flags(),
            )?);
            require_files_mount(&source_file, mount_id)?;
            let opened = files_metadata(&statx_fd(&source_file)?);
            if opened.kind != FilesRootEntryKind::RegularFile
                || opened.device != source_metadata.device
                || opened.inode != source_metadata.inode
            {
                return Err(io::ErrorKind::Other.into());
            }
            let mut destination_file = File::from(openat2(
                &destination_parent,
                &destination_name,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
                files_resolve_flags(),
            )?);
            *destination_created = true;
            require_files_mount(&destination_file, mount_id)?;
            let mut buffer = [0_u8; 64 * 1024];
            loop {
                if is_cancelled() {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                let read = source_file.read(&mut buffer)?;
                if read == 0 {
                    break;
                }
                destination_file.write_all(&buffer[..read])?;
            }
            destination_file.sync_all()?;
            rustix::fs::fsync(&destination_parent)?;
            files_symlink_metadata_at(root, mount_id, destination)
        }
        FilesRootEntryKind::Directory => {
            create_files_directory(root, destination)?;
            *destination_created = true;
            let result = (|| {
                let directory = open_files_directory(root, mount_id, source)?;
                for entry in Dir::read_from(&directory)? {
                    let entry = entry?;
                    let name = entry.file_name();
                    if matches!(name.to_bytes(), b"." | b"..") {
                        continue;
                    }
                    if is_cancelled() {
                        return Err(io::ErrorKind::Interrupted.into());
                    }
                    copy_files_path_at(
                        root,
                        mount_id,
                        &source.join(std::ffi::OsStr::from_bytes(name.to_bytes())),
                        &destination.join(std::ffi::OsStr::from_bytes(name.to_bytes())),
                        is_cancelled,
                        destination_created,
                    )?;
                }
                sync_files_directory_at(root, mount_id, destination)?;
                files_symlink_metadata_at(root, mount_id, destination)
            })();
            result
        }
        FilesRootEntryKind::Symlink => Err(io::ErrorKind::PermissionDenied.into()),
        FilesRootEntryKind::Other => Err(io::ErrorKind::Unsupported.into()),
    }
}

pub(super) fn copy_files_path(
    root: &impl AsFd,
    source: &Path,
    destination: &Path,
    mut is_cancelled: impl FnMut() -> bool,
) -> io::Result<FilesRootMetadata> {
    validate_files_path(source, false)?;
    validate_files_path(destination, false)?;
    let mount_id = files_mount_id(root)?;
    let mut destination_created = false;
    let result = copy_files_path_at(
        root,
        mount_id,
        source,
        destination,
        &mut is_cancelled,
        &mut destination_created,
    );
    if result.is_err() && destination_created {
        remove_files_path_at(root, mount_id, destination, &mut Some(|| Ok(())))
            .map_err(|_| io::Error::other("copy failed and partial destination cleanup failed"))?;
        let parent = destination.parent().unwrap_or_else(|| Path::new(""));
        sync_files_directory_at(root, mount_id, parent)?;
    }
    result
}

pub(super) fn require_same_mount(fd: &impl AsFd, expected: u64) -> io::Result<()> {
    let requested = StatxFlags::TYPE | StatxFlags::MNT_ID;
    let stat = statx(fd, c"", AtFlags::EMPTY_PATH, requested)?;
    if stat.stx_mask & requested.bits() != requested.bits()
        || FileType::from_raw_mode(stat.stx_mode.into()) != FileType::Directory
        || stat.stx_mnt_id != expected
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}

pub(super) fn mount_id(fd: &impl AsFd) -> io::Result<u64> {
    let requested = StatxFlags::MNT_ID;
    let stat = statx(fd, c"", AtFlags::EMPTY_PATH, requested)?;
    if stat.stx_mask & requested.bits() != requested.bits() {
        return Err(io::ErrorKind::Unsupported.into());
    }
    Ok(stat.stx_mnt_id)
}

fn private_directory(parent: &impl AsFd, name: &str) -> io::Result<File> {
    match mkdirat(parent, name, Mode::RWXU) {
        Ok(()) | Err(Errno::EXIST) => {}
        Err(error) => return Err(error.into()),
    }
    let dir = open_private_directory(parent, name)?;
    rustix::fs::fsync(parent)?;
    Ok(dir)
}

fn open_files_private_directory(parent: &impl AsFd, name: &str) -> io::Result<File> {
    let dir = File::from(open_beneath(
        parent,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY,
    )?);
    let metadata = dir.metadata()?;
    if metadata.uid() != USER_FILES_APP_UID
        || metadata.gid() != USER_FILES_APP_GID
        || metadata.mode() & 0o777 != 0o700
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(dir)
}

/// Provision an empty User Files root for its fixed app identity. Existing
/// contents are never recursively reassigned; an old or unexpected owner with
/// data fails closed and requires an explicit migration outside this path.
fn provision_empty_files_directory(parent: &impl AsFd, name: &str) -> io::Result<File> {
    match mkdirat(parent, name, Mode::RWXU) {
        Ok(()) | Err(Errno::EXIST) => {}
        Err(error) => return Err(error.into()),
    }
    let dir = File::from(open_beneath(
        parent,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY,
    )?);
    let metadata = dir.metadata()?;
    if metadata.mode() & 0o777 != 0o700 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    for entry in Dir::read_from(&dir)? {
        if !matches!(entry?.file_name().to_bytes(), b"." | b"..") {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    if (metadata.uid(), metadata.gid()) != (USER_FILES_APP_UID, USER_FILES_APP_GID) {
        if (metadata.uid(), metadata.gid()) != (0, 0) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        fchown(
            &dir,
            Some(Uid::from_raw(USER_FILES_APP_UID)),
            Some(Gid::from_raw(USER_FILES_APP_GID)),
        )?;
        dir.sync_all()?;
        fsync(parent)?;
    }
    let metadata = dir.metadata()?;
    if metadata.uid() != USER_FILES_APP_UID
        || metadata.gid() != USER_FILES_APP_GID
        || metadata.mode() & 0o777 != 0o700
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(dir)
}

/// Provision an empty app-specific process root. Ownership is assigned only
/// while the directory is empty; an unexpected nonempty legacy root is never
/// recursively re-owned.
fn provision_empty_app_directory(
    parent: &impl AsFd,
    name: &str,
    uid: u32,
    gid: u32,
) -> io::Result<File> {
    match mkdirat(parent, name, Mode::RWXU) {
        Ok(()) | Err(Errno::EXIST) => {}
        Err(error) => return Err(error.into()),
    }
    let dir = File::from(open_beneath(
        parent,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY,
    )?);
    let metadata = dir.metadata()?;
    if metadata.mode() & 0o777 != 0o700 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    match (metadata.uid(), metadata.gid()) {
        (observed_uid, observed_gid) if (observed_uid, observed_gid) == (uid, gid) => {}
        (0, 0) => {
            for entry in Dir::read_from(&dir)? {
                if !matches!(entry?.file_name().to_bytes(), b"." | b"..") {
                    return Err(io::ErrorKind::InvalidData.into());
                }
            }
            fchown(&dir, Some(Uid::from_raw(uid)), Some(Gid::from_raw(gid)))?;
            dir.sync_all()?;
            fsync(parent)?;
        }
        _ => return Err(io::ErrorKind::PermissionDenied.into()),
    }
    let metadata = dir.metadata()?;
    if metadata.uid() != uid || metadata.gid() != gid || metadata.mode() & 0o777 != 0o700 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(dir)
}

fn reserve_notes_app_process_root(
    profile_root: &impl AsFd,
    selected_mount_id: u64,
    selected_data_identity_sha256: &[u8; 32],
    user: UserId,
    profile: &str,
    principal: &str,
    uid: u32,
    gid: u32,
) -> io::Result<File> {
    let root = provision_empty_app_directory(profile_root, NOTES_APP_ROOT, uid, gid)?;
    require_same_mount(&root, selected_mount_id)?;
    let metadata = root.metadata()?;
    let selected_data_identity = lowercase_hex(selected_data_identity_sha256);
    let expected = format!(
        "NAGI-NOTES-APP-ROOT-2\n{:016x}\n{profile}\n{principal}\norg.nagi.notes\n{uid:08x}\n{gid:08x}\n{:016x}\n{:016x}\n{selected_data_identity}\n",
        user.0,
        metadata.dev(),
        metadata.ino(),
    );
    match open_beneath(
        profile_root,
        NOTES_APP_ROOT_RESERVATION,
        OFlags::RDONLY | OFlags::NONBLOCK,
    ) {
        Ok(fd) => {
            let record = File::from(fd);
            let attributes = record.metadata()?;
            if !attributes.is_file()
                || attributes.uid() != 0
                || attributes.mode() & 0o777 != 0o600
                || attributes.nlink() != 1
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let mut observed = String::new();
            (&record)
                .take(MAX_RECORD_BYTES + 1)
                .read_to_string(&mut observed)?;
            if observed != expected {
                return Err(io::ErrorKind::InvalidData.into());
            }
            record.sync_all()?;
            retire_legacy_notes_app_root_record(
                profile_root,
                user,
                profile,
                principal,
                uid,
                gid,
                metadata.dev(),
                metadata.ino(),
            )?;
        }
        Err(Errno::NOENT) => match open_beneath(
            profile_root,
            LEGACY_NOTES_APP_ROOT_RESERVATION,
            OFlags::RDONLY | OFlags::NONBLOCK,
        ) {
            Ok(fd) => {
                let legacy = File::from(fd);
                validate_private_root_reservation(&legacy)?;
                let mut observed = String::new();
                (&legacy)
                    .take(MAX_RECORD_BYTES + 1)
                    .read_to_string(&mut observed)?;
                validate_legacy_notes_app_root_record(
                    &observed,
                    user,
                    profile,
                    principal,
                    uid,
                    gid,
                    metadata.dev(),
                    metadata.ino(),
                )?;
                legacy.sync_all()?;
                drop(legacy);
                publish_notes_app_root_record(profile_root, &expected)?;
                retire_legacy_notes_app_root_record(
                    profile_root,
                    user,
                    profile,
                    principal,
                    uid,
                    gid,
                    metadata.dev(),
                    metadata.ino(),
                )?;
            }
            Err(Errno::NOENT) => {
                for entry in Dir::read_from(&root)? {
                    if !matches!(entry?.file_name().to_bytes(), b"." | b"..") {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                }
                publish_notes_app_root_record(profile_root, &expected)?;
            }
            Err(error) => return Err(error.into()),
        },
        Err(error) => return Err(error.into()),
    }
    Ok(root)
}

fn validate_private_root_reservation(record: &File) -> io::Result<()> {
    let attributes = record.metadata()?;
    if !attributes.is_file()
        || attributes.uid() != 0
        || attributes.mode() & 0o777 != 0o600
        || attributes.nlink() != 1
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

fn retire_legacy_notes_app_root_record(
    profile_root: &impl AsFd,
    user: UserId,
    profile: &str,
    principal: &str,
    uid: u32,
    gid: u32,
    device: u64,
    inode: u64,
) -> io::Result<()> {
    let legacy = match open_beneath(
        profile_root,
        LEGACY_NOTES_APP_ROOT_RESERVATION,
        OFlags::RDONLY | OFlags::NONBLOCK,
    ) {
        Ok(fd) => File::from(fd),
        Err(Errno::NOENT) => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    validate_private_root_reservation(&legacy)?;
    let mut observed = String::new();
    (&legacy)
        .take(MAX_RECORD_BYTES + 1)
        .read_to_string(&mut observed)?;
    validate_legacy_notes_app_root_record(
        &observed, user, profile, principal, uid, gid, device, inode,
    )?;
    drop(legacy);
    match unlinkat(
        profile_root,
        LEGACY_NOTES_APP_ROOT_RESERVATION,
        AtFlags::empty(),
    ) {
        Ok(()) => fsync(profile_root)?,
        Err(Errno::NOENT) => {}
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

fn validate_legacy_notes_app_root_record(
    observed: &str,
    user: UserId,
    profile: &str,
    principal: &str,
    uid: u32,
    gid: u32,
    device: u64,
    inode: u64,
) -> io::Result<()> {
    let prefix = format!(
        "NAGI-NOTES-APP-ROOT-1\n{:016x}\n{profile}\n{principal}\norg.nagi.notes\n{uid:08x}\n{gid:08x}\n{:016x}\n{:016x}\n",
        user.0, device, inode,
    );
    let mount_id = observed
        .strip_prefix(&prefix)
        .and_then(|suffix| suffix.strip_suffix('\n'))
        .ok_or(io::ErrorKind::InvalidData)?;
    if mount_id.len() != 16
        || !mount_id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        || u64::from_str_radix(mount_id, 16).map_or(true, |value| {
            value == 0 || format!("{value:016x}") != mount_id
        })
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}

fn publish_notes_app_root_record(profile_root: &impl AsFd, expected: &str) -> io::Result<()> {
    let mut pending = File::from(rustix::fs::openat(
        profile_root,
        ".",
        OFlags::TMPFILE | OFlags::WRONLY | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?);
    pending.write_all(expected.as_bytes())?;
    pending.sync_all()?;
    linkat(
        &pending,
        c"",
        profile_root,
        NOTES_APP_ROOT_RESERVATION,
        AtFlags::EMPTY_PATH,
    )?;
    fsync(profile_root)?;
    Ok(())
}

fn lowercase_hex(bytes: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = Vec::with_capacity(bytes.len() * 2);
    for byte in bytes {
        encoded.push(HEX[(byte >> 4) as usize]);
        encoded.push(HEX[(byte & 0x0f) as usize]);
    }
    String::from_utf8(encoded).expect("lowercase hexadecimal is valid UTF-8")
}

fn open_private_directory(parent: &impl AsFd, name: &str) -> io::Result<File> {
    let dir = File::from(open_beneath(
        parent,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY,
    )?);
    let metadata = dir.metadata()?;
    if metadata.uid() != 0 || metadata.mode() & 0o777 != 0o700 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(dir)
}

fn open_beneath(parent: &impl AsFd, name: &str, flags: OFlags) -> rustix::io::Result<OwnedFd> {
    openat2(
        parent,
        name,
        flags | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
    )
}

fn valid_label(label: &str, principal: bool) -> bool {
    (1..=MAX_ID_BYTES).contains(&label.len())
        && label.bytes().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, b'_' | b'-')
                || (principal && matches!(c, b':' | b'.'))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct BindMountGuard {
        target: std::ffi::CString,
        mounted: bool,
    }

    impl BindMountGuard {
        fn unmount(mut self) -> io::Result<()> {
            let result = unsafe { umount2(self.target.as_ptr(), MNT_DETACH) };
            if result != 0 {
                return Err(io::Error::last_os_error());
            }
            self.mounted = false;
            Ok(())
        }
    }

    impl Drop for BindMountGuard {
        fn drop(&mut self) {
            if self.mounted {
                unsafe {
                    umount2(self.target.as_ptr(), MNT_DETACH);
                }
            }
        }
    }

    fn bind_mount_directory(source: &Path, target: &Path) -> io::Result<BindMountGuard> {
        use std::os::unix::ffi::OsStrExt;

        const MS_BIND: std::os::raw::c_ulong = 1 << 12;
        const MS_REC: std::os::raw::c_ulong = 1 << 14;
        const MS_PRIVATE: std::os::raw::c_ulong = 1 << 18;
        let source = std::ffi::CString::new(source.as_os_str().as_bytes())
            .map_err(|_| io::ErrorKind::InvalidInput)?;
        let target = std::ffi::CString::new(target.as_os_str().as_bytes())
            .map_err(|_| io::ErrorKind::InvalidInput)?;
        let result = unsafe {
            mount(
                source.as_ptr(),
                target.as_ptr(),
                std::ptr::null(),
                MS_BIND,
                std::ptr::null(),
            )
        };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        let guard = BindMountGuard {
            target,
            mounted: true,
        };
        let result = unsafe {
            mount(
                std::ptr::null(),
                guard.target.as_ptr(),
                std::ptr::null(),
                MS_REC | MS_PRIVATE,
                std::ptr::null(),
            )
        };
        if result != 0 {
            let error = io::Error::last_os_error();
            let _ = guard.unmount();
            return Err(error);
        }
        Ok(guard)
    }

    const MNT_DETACH: std::os::raw::c_int = 2;

    extern "C" {
        fn mount(
            source: *const std::os::raw::c_char,
            target: *const std::os::raw::c_char,
            filesystemtype: *const std::os::raw::c_char,
            mountflags: std::os::raw::c_ulong,
            data: *const std::ffi::c_void,
        ) -> std::os::raw::c_int;
        fn umount2(
            target: *const std::os::raw::c_char,
            flags: std::os::raw::c_int,
        ) -> std::os::raw::c_int;
    }

    #[test]
    fn notification_write_scope_counts_other_slots_and_serializes_writers() {
        use std::fs::{self, DirBuilder};
        use std::os::unix::fs::{symlink, DirBuilderExt};

        if !rustix::process::geteuid().is_root() {
            return;
        }
        let path = std::env::temp_dir().join(format!(
            "nagi-notification-volume-reservations-{}",
            std::process::id()
        ));
        DirBuilder::new().mode(0o700).create(&path).unwrap();
        let data = File::open(&path).unwrap();
        let mount = mount_id(&data).unwrap();
        let profiles = private_directory(&data, "profile-notifications-v1").unwrap();
        for name in ["profile_current", "profile_other", "profile_third"] {
            private_directory(&profiles, name).unwrap();
        }

        with_notification_reservations(&data, mount, "profile_current", 3, |reserved| {
            assert_eq!(reserved, 2);
            let blocked = with_notification_reservations(&data, mount, "profile_other", 3, |_| {
                panic!("another writer acquired the live reservation gate")
            })
            .unwrap_err();
            assert_eq!(blocked.kind(), io::ErrorKind::WouldBlock);
        })
        .unwrap();
        assert_eq!(
            with_notification_reservations(&data, mount, "profile_other", 1, |count| count)
                .unwrap(),
            1
        );
        for slot in 3..NOTIFICATION_PROFILE_SLOTS {
            private_directory(&profiles, &format!("profile_slot_{slot}")).unwrap();
        }
        let overflow = open_profile_root(
            &data,
            mount,
            UserId(1),
            "profile_overflow",
            "principal_overflow",
            AppStorageKind::Notifications,
        )
        .unwrap_err();
        assert_eq!(overflow.kind(), io::ErrorKind::StorageFull);
        assert!(!path
            .join("profile-notifications-v1/profile_overflow")
            .exists());
        assert_eq!(
            with_notification_reservations(
                &data,
                mount,
                "profile_current",
                NOTIFICATION_PROFILE_SLOTS,
                |count| count,
            )
            .unwrap(),
            NOTIFICATION_PROFILE_SLOTS - 1,
        );
        symlink(
            "profile_other",
            path.join("profile-notifications-v1/profile_link"),
        )
        .unwrap();
        assert!(with_notification_reservations(
            &data,
            mount,
            "profile_current",
            NOTIFICATION_PROFILE_SLOTS + 1,
            |_| { panic!("a foreign reservation entered the write scope") }
        )
        .is_err());
        drop((profiles, data));
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn notes_reservation_returns_stable_private_app_process_root() {
        use std::fs::{self, DirBuilder};
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

        let path = std::env::temp_dir().join(format!(
            "nagi-notes-app-process-root-{}",
            std::process::id()
        ));
        DirBuilder::new().mode(0o700).create(&path).unwrap();
        let data = File::open(&path).unwrap();
        // This regression must run with the same root authority as PID 1 so
        // it exercises root-owned Data provisioning and the app-root chown.
        assert_eq!(
            data.metadata().unwrap().uid(),
            0,
            "run this focused fixture as root; an unprivileged skip would hide coverage"
        );
        let mount_id = statx(&data, c"", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID)
            .unwrap()
            .stx_mnt_id;
        let selected_data_identity = [0x57; 32];
        let (user, profile, principal) = (UserId(6), "profile_notes", "principal_notes");
        let attach = || {
            reserve(
                &data,
                mount_id,
                &selected_data_identity,
                user,
                profile,
                principal,
                AppStorageKind::Notes,
            )
        };
        let (objects, object_id, allow_initial_index, root) = attach().unwrap();
        assert_ne!(object_id.0, 0);
        assert!(allow_initial_index);
        let root = root.unwrap();
        let first = File::from(root);
        let first_metadata = first.metadata().unwrap();
        assert_eq!(first_metadata.uid(), NOTES_APP_UID);
        assert_eq!(first_metadata.gid(), NOTES_APP_GID);
        assert_eq!(first_metadata.mode() & 0o777, 0o700);
        let reservation_path = path.join("profile-notes-v1/profile_notes/app-root.v2");
        let reservation = fs::read_to_string(&reservation_path).unwrap();
        assert_eq!(reservation.lines().count(), 10);
        assert_eq!(
            reservation.lines().last(),
            Some(lowercase_hex(&selected_data_identity).as_str())
        );
        fs::set_permissions(&reservation_path, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            attach().err().unwrap().kind(),
            io::ErrorKind::PermissionDenied,
            "the v2 marker must retain its private-file mode"
        );
        fs::set_permissions(&reservation_path, fs::Permissions::from_mode(0o600)).unwrap();
        fs::write(
            path.join("profile-notes-v1/profile_notes/app-root/persisted"),
            b"note",
        )
        .unwrap();
        fs::remove_file(&reservation_path).unwrap();
        let legacy_reservation_path = path.join("profile-notes-v1/profile_notes/app-root.v1");
        let legacy_record = format!(
            "NAGI-NOTES-APP-ROOT-1\n{:016x}\n{profile}\n{principal}\norg.nagi.notes\n{:08x}\n{:08x}\n{:016x}\n{:016x}\n{mount_id:016x}\n",
            user.0,
            NOTES_APP_UID,
            NOTES_APP_GID,
            first_metadata.dev(),
            first_metadata.ino(),
        );
        fs::write(&legacy_reservation_path, &legacy_record).unwrap();
        fs::set_permissions(&legacy_reservation_path, fs::Permissions::from_mode(0o600)).unwrap();
        drop(objects);
        let remounted = path.with_file_name(format!(
            "nagi-notes-app-process-root-remount-{}",
            std::process::id()
        ));
        DirBuilder::new().mode(0o700).create(&remounted).unwrap();
        let bind_mount = bind_mount_directory(&path, &remounted).unwrap();
        let remounted_data = File::open(&remounted).unwrap();
        let remounted_mount_id = statx(
            &remounted_data,
            c"",
            AtFlags::EMPTY_PATH,
            StatxFlags::MNT_ID,
        )
        .unwrap()
        .stx_mnt_id;
        assert_ne!(remounted_mount_id, mount_id);
        assert!(
            reserve(
                &remounted_data,
                mount_id,
                &selected_data_identity,
                user,
                profile,
                principal,
                AppStorageKind::Notes,
            )
            .is_err(),
            "the previous live mount ID must not be accepted after remount"
        );
        let (reopened_objects, reopened_id, reopened_allow_initial_index, reopened_root) = reserve(
            &remounted_data,
            remounted_mount_id,
            &selected_data_identity,
            user,
            profile,
            principal,
            AppStorageKind::Notes,
        )
        .unwrap();
        let reopened = File::from(reopened_root.unwrap());
        assert_eq!(reopened_id, object_id);
        assert!(reopened_allow_initial_index);
        assert_eq!(reopened.metadata().unwrap().ino(), first_metadata.ino());
        assert_eq!(
            fs::read(path.join("profile-notes-v1/profile_notes/app-root/persisted")).unwrap(),
            b"note"
        );
        let migrated_reservation = fs::read_to_string(&reservation_path).unwrap();
        assert_eq!(migrated_reservation.lines().count(), 10);
        assert_eq!(
            migrated_reservation.lines().last(),
            Some(lowercase_hex(&selected_data_identity).as_str())
        );
        assert!(
            !legacy_reservation_path.exists(),
            "successful v1 migration must durably retire the legacy marker"
        );

        // Simulate interruption after the v2 file and parent are synced but
        // before the old v1 marker is unlinked. Reopen must retire v1 before
        // accepting the durable v2 root.
        fs::write(&legacy_reservation_path, &legacy_record).unwrap();
        fs::set_permissions(&legacy_reservation_path, fs::Permissions::from_mode(0o600)).unwrap();
        let (interrupted_objects, _, _, interrupted_root) = reserve(
            &remounted_data,
            remounted_mount_id,
            &selected_data_identity,
            user,
            profile,
            principal,
            AppStorageKind::Notes,
        )
        .unwrap();
        drop((interrupted_objects, interrupted_root));
        assert!(
            !legacy_reservation_path.exists(),
            "v2 readback must finish interrupted v1 retirement"
        );
        assert_eq!(
            reserve(
                &remounted_data,
                remounted_mount_id,
                &[0x58; 32],
                user,
                profile,
                principal,
                AppStorageKind::Notes,
            )
            .unwrap_err()
            .kind(),
            io::ErrorKind::InvalidData,
            "the durable Notes root must reject a different selected Data identity"
        );
        let original = path.join("profile-notes-v1/profile_notes/app-root");
        let displaced = original.with_file_name("replaced-app-root");
        fs::rename(&original, &displaced).unwrap();
        DirBuilder::new().mode(0o700).create(&original).unwrap();
        let replacement = File::open(&original).unwrap();
        rustix::fs::fchown(
            &replacement,
            Some(Uid::from_raw(NOTES_APP_UID)),
            Some(Gid::from_raw(NOTES_APP_GID)),
        )
        .unwrap();
        drop(replacement);
        assert_eq!(
            attach().unwrap_err().kind(),
            io::ErrorKind::InvalidData,
            "a replacement app root must not inherit the old reservation"
        );
        assert_eq!(fs::read(displaced.join("persisted")).unwrap(), b"note");
        drop((first, reopened, reopened_objects, remounted_data, data));
        bind_mount.unmount().unwrap();
        fs::remove_dir(remounted).unwrap();
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn settings_and_calendar_roots_are_separate_and_reopen_with_exact_bindings() {
        use std::fs::{self, DirBuilder};
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

        let path =
            std::env::temp_dir().join(format!("nagi-profile-app-roots-{}", std::process::id()));
        DirBuilder::new().mode(0o700).create(&path).unwrap();
        let data = File::open(&path).unwrap();
        assert_eq!(
            data.metadata().unwrap().uid(),
            0,
            "run this focused fixture as root; an unprivileged skip would hide coverage"
        );
        let mount_id = statx(&data, c"", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID)
            .unwrap()
            .stx_mnt_id;
        let selected_data_identity = [0x69; 32];
        let user = UserId(12);
        let profile = "profile_apps";
        let principal = "principal_apps";
        let reserve_kind = |kind| {
            reserve(
                &data,
                mount_id,
                &selected_data_identity,
                user,
                profile,
                principal,
                kind,
            )
        };

        let (settings_objects, settings_object, _, settings_root) =
            reserve_kind(AppStorageKind::Settings).unwrap();
        let settings_root = File::from(settings_root.unwrap());
        let settings_metadata = settings_root.metadata().unwrap();
        assert_eq!(settings_metadata.uid(), SETTINGS_APP_UID);
        assert_eq!(settings_metadata.gid(), SETTINGS_APP_GID);
        assert_eq!(settings_metadata.mode() & 0o777, 0o700);
        let settings_marker = path.join("profile-settings-v1/profile_apps/app-root.v2");
        let settings_record = fs::read_to_string(&settings_marker).unwrap();
        let settings_policy = profile_app_process_binding(AppStorageKind::Settings).unwrap();
        let (settings_uid, settings_gid, settings_app) = (
            settings_policy.uid,
            settings_policy.gid,
            settings_policy.app_id,
        );
        let settings_fields: Vec<_> = settings_record.lines().collect();
        assert!(settings_record.contains(settings_app));
        assert!(settings_record.contains(&format!("{settings_uid:08x}")));
        assert!(settings_record.contains(&format!("{settings_gid:08x}")));
        assert!(settings_record.contains(&lowercase_hex(&selected_data_identity)));
        assert_eq!(settings_fields.len(), 10);
        assert_eq!(settings_fields[7], format!("{:016x}", settings_object.0));
        assert_eq!(
            settings_fields[8],
            format!("{:016x}", settings_metadata.ino())
        );
        assert_eq!(
            settings_record,
            profile_app_root_record(
                settings_policy,
                &ProfileAppRootIdentity {
                    kind: AppStorageKind::Settings,
                    user,
                    profile,
                    principal,
                    object: settings_object,
                    data_identity_sha256: &selected_data_identity,
                },
                settings_metadata.ino(),
            )
        );

        let (calendar_objects, calendar_object, _, calendar_root) =
            reserve_kind(AppStorageKind::Calendar).unwrap();
        let calendar_root = File::from(calendar_root.unwrap());
        let calendar_metadata = calendar_root.metadata().unwrap();
        assert_eq!(calendar_metadata.uid(), CALENDAR_APP_UID);
        assert_eq!(calendar_metadata.gid(), CALENDAR_APP_GID);
        assert_eq!(calendar_metadata.mode() & 0o777, 0o700);
        let calendar_marker = path.join("profile-calendar-v1/profile_apps/app-root.v2");
        let calendar_record = fs::read_to_string(&calendar_marker).unwrap();
        let calendar_policy = profile_app_process_binding(AppStorageKind::Calendar).unwrap();
        let (calendar_uid, calendar_gid, calendar_app) = (
            calendar_policy.uid,
            calendar_policy.gid,
            calendar_policy.app_id,
        );
        let calendar_fields: Vec<_> = calendar_record.lines().collect();
        assert!(calendar_record.contains(calendar_app));
        assert!(calendar_record.contains(&format!("{calendar_uid:08x}")));
        assert!(calendar_record.contains(&format!("{calendar_gid:08x}")));
        assert!(calendar_record.contains(&lowercase_hex(&selected_data_identity)));
        assert_eq!(calendar_fields.len(), 10);
        assert_eq!(calendar_fields[7], format!("{:016x}", calendar_object.0));
        assert_eq!(
            calendar_fields[8],
            format!("{:016x}", calendar_metadata.ino())
        );
        assert_eq!(
            calendar_record,
            profile_app_root_record(
                calendar_policy,
                &ProfileAppRootIdentity {
                    kind: AppStorageKind::Calendar,
                    user,
                    profile,
                    principal,
                    object: calendar_object,
                    data_identity_sha256: &selected_data_identity,
                },
                calendar_metadata.ino(),
            )
        );
        assert_ne!(settings_metadata.ino(), calendar_metadata.ino());

        let (_, _, _, reopened_settings_root) = reserve_kind(AppStorageKind::Settings).unwrap();
        let reopened_settings_root = File::from(reopened_settings_root.unwrap());
        let (_, _, _, reopened_calendar_root) = reserve_kind(AppStorageKind::Calendar).unwrap();
        let reopened_calendar_root = File::from(reopened_calendar_root.unwrap());
        assert_eq!(
            reopened_settings_root.metadata().unwrap().ino(),
            settings_metadata.ino()
        );
        assert_eq!(
            reopened_calendar_root.metadata().unwrap().ino(),
            calendar_metadata.ino()
        );
        assert_eq!(
            reserve(
                &data,
                mount_id,
                &[0x68; 32],
                user,
                profile,
                principal,
                AppStorageKind::Settings,
            )
            .unwrap_err()
            .kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(
            reserve(
                &data,
                mount_id,
                &[0x68; 32],
                user,
                profile,
                principal,
                AppStorageKind::Calendar,
            )
            .unwrap_err()
            .kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(
            reserve(
                &data,
                mount_id ^ 1,
                &selected_data_identity,
                user,
                profile,
                principal,
                AppStorageKind::Calendar,
            )
            .unwrap_err()
            .kind(),
            io::ErrorKind::InvalidData,
            "the live mount ID must still match during same-boot access"
        );

        // Terminal storage is added next to the areas that already exist.
        let (_, terminal_object, _, terminal_root) =
            reserve_kind(AppStorageKind::Terminal).unwrap();
        let terminal_root = File::from(terminal_root.unwrap());
        let terminal_metadata = terminal_root.metadata().unwrap();
        assert_eq!(terminal_metadata.uid(), TERMINAL_APP_UID);
        assert_eq!(terminal_metadata.gid(), TERMINAL_APP_GID);
        assert_eq!(terminal_metadata.mode() & 0o777, 0o700);
        let terminal_profile = path.join("profile-terminal-v1/profile_apps");
        let terminal_marker = terminal_profile.join("app-root.v2");
        let terminal_record = fs::read_to_string(&terminal_marker).unwrap();
        assert_eq!(
            terminal_record,
            format!(
                "NAGI-TERMINAL-APP-ROOT-2\n{:016x}\n{profile}\n{principal}\norg.nagi.terminal\n0000fff8\n0000fff8\n{:016x}\n{:016x}\n{}\n",
                user.0,
                terminal_object.0,
                terminal_metadata.ino(),
                lowercase_hex(&selected_data_identity),
            )
        );
        fs::write(terminal_profile.join("app-root/kept"), b"kept").unwrap();
        drop(terminal_root);
        let (_, _, _, reopened) = reserve_kind(AppStorageKind::Terminal).unwrap();
        assert_eq!(
            File::from(reopened.unwrap()).metadata().unwrap().ino(),
            terminal_metadata.ino()
        );
        assert_eq!(
            fs::read(terminal_profile.join("app-root/kept")).unwrap(),
            b"kept"
        );
        assert_eq!(
            fs::read_to_string(&settings_marker).unwrap(),
            settings_record
        );
        assert_eq!(
            fs::read_to_string(&calendar_marker).unwrap(),
            calendar_record
        );
        // Terminal never had a v1 record, so one is not migrated.
        fs::rename(&terminal_marker, terminal_profile.join("app-root.v1")).unwrap();
        assert!(reserve_kind(AppStorageKind::Terminal).is_err());
        assert!(!terminal_marker.exists());

        // A v1 record's device number is a boot-local mount detail. The same
        // stable Data identity and root inode permit one-way migration to v2.
        let legacy_device = settings_metadata.dev().wrapping_add(1);
        // Match the historical v1 writer exactly: heading, user, profile,
        // principal, AppId, uid, gid, boot-local device, inode, Data identity.
        let legacy_heading = legacy_profile_app_process_heading(AppStorageKind::Settings).unwrap();
        let legacy_record = format!(
            "{legacy_heading}\n{:016x}\n{profile}\n{principal}\n{settings_app}\n{settings_uid:08x}\n{settings_gid:08x}\n{legacy_device:016x}\n{:016x}\n{}\n",
            user.0,
            settings_metadata.ino(),
            lowercase_hex(&selected_data_identity),
        );
        let legacy_fields: Vec<_> = legacy_record.lines().collect();
        assert_eq!(legacy_fields.len(), 10);
        assert_eq!(legacy_fields[0], legacy_heading);
        assert_eq!(legacy_fields[1], format!("{:016x}", user.0));
        assert_eq!(legacy_fields[2], profile);
        assert_eq!(legacy_fields[3], principal);
        assert_eq!(legacy_fields[4], settings_app);
        assert_eq!(legacy_fields[5], format!("{settings_uid:08x}"));
        assert_eq!(legacy_fields[6], format!("{settings_gid:08x}"));
        assert_eq!(legacy_fields[7], format!("{legacy_device:016x}"));
        assert_eq!(
            legacy_fields[8],
            format!("{:016x}", settings_metadata.ino())
        );
        assert_eq!(legacy_fields[9], lowercase_hex(&selected_data_identity));
        assert_ne!(legacy_device, settings_metadata.dev());
        fs::remove_file(&settings_marker).unwrap();
        let legacy_marker = settings_marker.with_file_name("app-root.v1");
        fs::write(&legacy_marker, legacy_record).unwrap();
        fs::set_permissions(&legacy_marker, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            reserve(
                &data,
                mount_id,
                &[0x68; 32],
                user,
                profile,
                principal,
                AppStorageKind::Settings,
            )
            .unwrap_err()
            .kind(),
            io::ErrorKind::InvalidData,
            "legacy migration must retain the selected stable Data identity"
        );
        assert!(legacy_marker.exists());
        assert!(!settings_marker.exists());
        assert_eq!(
            reserve(
                &data,
                mount_id ^ 1,
                &selected_data_identity,
                user,
                profile,
                principal,
                AppStorageKind::Settings,
            )
            .unwrap_err()
            .kind(),
            io::ErrorKind::InvalidData,
            "legacy migration must still check the current live mount"
        );
        assert!(legacy_marker.exists());
        assert!(!settings_marker.exists());
        let (_, _, _, migrated_root) = reserve_kind(AppStorageKind::Settings).unwrap();
        assert_eq!(
            File::from(migrated_root.unwrap()).metadata().unwrap().ino(),
            settings_metadata.ino()
        );
        assert!(!legacy_marker.exists());
        assert!(settings_marker.exists());

        fs::set_permissions(&settings_marker, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            reserve_kind(AppStorageKind::Settings).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        drop((
            settings_objects,
            calendar_objects,
            settings_root,
            calendar_root,
            reopened_settings_root,
            reopened_calendar_root,
            data,
        ));
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn settings_and_calendar_roots_resume_trusted_interrupted_reservations() {
        use std::fs::{self, DirBuilder};
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

        let path = std::env::temp_dir().join(format!(
            "nagi-profile-app-root-recovery-{}",
            std::process::id()
        ));
        DirBuilder::new().mode(0o700).create(&path).unwrap();
        let data = File::open(&path).unwrap();
        assert_eq!(
            data.metadata().unwrap().uid(),
            0,
            "run this focused fixture as root; an unprivileged skip would hide coverage"
        );
        let mount_id = statx(&data, c"", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID)
            .unwrap()
            .stx_mnt_id;
        let selected_data_identity = [0x6a; 32];
        let user = UserId(13);
        let principal = "principal_recovery";
        let reserve_profile = |profile: &str, kind| {
            reserve(
                &data,
                mount_id,
                &selected_data_identity,
                user,
                profile,
                principal,
                kind,
            )
        };
        let app_root_path = |profile: &str, kind: AppStorageKind| {
            let (directory, _) = storage_layout(kind);
            path.join(directory).join(profile).join(PROFILE_APP_ROOT)
        };
        let final_record_path = |profile: &str, kind: AppStorageKind| {
            app_root_path(profile, kind).with_file_name(PROFILE_APP_ROOT_RESERVATION)
        };
        let intent_path = |profile: &str, kind: AppStorageKind| {
            app_root_path(profile, kind).with_file_name(PROFILE_APP_ROOT_INTENT)
        };
        let write_owner_record = |record_path: &std::path::Path, value: &str| {
            fs::write(record_path, value).unwrap();
            fs::set_permissions(record_path, fs::Permissions::from_mode(0o600)).unwrap();
        };
        let intent_for = |profile: &str,
                          kind: AppStorageKind,
                          object: ObjectId,
                          data_identity_sha256: &[u8; 32]| {
            let identity = ProfileAppRootIdentity {
                kind,
                user,
                profile,
                principal,
                object,
                data_identity_sha256,
            };
            profile_app_root_intent_record(profile_app_process_binding(kind).unwrap(), &identity)
        };

        // Crash after writing the intent but before creating the root.
        let absent_profile = "profile_absent";
        let (objects, absent_object, _, absent_root) =
            reserve_profile(absent_profile, AppStorageKind::Calendar).unwrap();
        drop((objects, absent_root));
        fs::remove_file(final_record_path(absent_profile, AppStorageKind::Calendar)).unwrap();
        fs::remove_dir(app_root_path(absent_profile, AppStorageKind::Calendar)).unwrap();
        let absent_intent = intent_for(
            absent_profile,
            AppStorageKind::Calendar,
            absent_object,
            &selected_data_identity,
        );
        write_owner_record(
            &intent_path(absent_profile, AppStorageKind::Calendar),
            &absent_intent,
        );
        let (_, _, _, resumed_absent_root) =
            reserve_profile(absent_profile, AppStorageKind::Calendar).unwrap();
        assert_eq!(
            File::from(resumed_absent_root.unwrap())
                .metadata()
                .unwrap()
                .uid(),
            CALENDAR_APP_UID
        );
        assert!(final_record_path(absent_profile, AppStorageKind::Calendar).exists());
        assert!(!intent_path(absent_profile, AppStorageKind::Calendar).exists());

        // Crash after mkdir, before chown or final-marker publication.
        let mkdir_profile = "profile_mkdir";
        let (objects, mkdir_object, _, mkdir_root) =
            reserve_profile(mkdir_profile, AppStorageKind::Settings).unwrap();
        let mkdir_root = File::from(mkdir_root.unwrap());
        rustix::fs::fchown(&mkdir_root, Some(Uid::from_raw(0)), Some(Gid::from_raw(0))).unwrap();
        drop((objects, mkdir_root));
        fs::remove_file(final_record_path(mkdir_profile, AppStorageKind::Settings)).unwrap();
        let mkdir_intent = intent_for(
            mkdir_profile,
            AppStorageKind::Settings,
            mkdir_object,
            &selected_data_identity,
        );
        write_owner_record(
            &intent_path(mkdir_profile, AppStorageKind::Settings),
            &mkdir_intent,
        );
        let (_, _, _, resumed_mkdir_root) =
            reserve_profile(mkdir_profile, AppStorageKind::Settings).unwrap();
        let resumed_mkdir_root = File::from(resumed_mkdir_root.unwrap());
        assert_eq!(
            resumed_mkdir_root.metadata().unwrap().uid(),
            SETTINGS_APP_UID
        );
        assert!(final_record_path(mkdir_profile, AppStorageKind::Settings).exists());
        assert!(!intent_path(mkdir_profile, AppStorageKind::Settings).exists());

        // Crash after chown and directory sync, before final-marker publication.
        let chowned_profile = "profile_chowned";
        let (objects, chowned_object, _, chowned_root) =
            reserve_profile(chowned_profile, AppStorageKind::Calendar).unwrap();
        drop((objects, chowned_root));
        fs::remove_file(final_record_path(chowned_profile, AppStorageKind::Calendar)).unwrap();
        let chowned_intent = intent_for(
            chowned_profile,
            AppStorageKind::Calendar,
            chowned_object,
            &selected_data_identity,
        );
        write_owner_record(
            &intent_path(chowned_profile, AppStorageKind::Calendar),
            &chowned_intent,
        );
        let (_, _, _, resumed_chowned_root) =
            reserve_profile(chowned_profile, AppStorageKind::Calendar).unwrap();
        assert_eq!(
            File::from(resumed_chowned_root.unwrap())
                .metadata()
                .unwrap()
                .gid(),
            CALENDAR_APP_GID
        );
        assert!(!intent_path(chowned_profile, AppStorageKind::Calendar).exists());

        // Crash after final-marker publication but before retiring the intent;
        // a completed root may already contain app data and must be preserved.
        let committed_profile = "profile_committed";
        let (objects, committed_object, _, committed_root) =
            reserve_profile(committed_profile, AppStorageKind::Calendar).unwrap();
        let committed_root = File::from(committed_root.unwrap());
        fs::write(
            app_root_path(committed_profile, AppStorageKind::Calendar).join("saved"),
            b"preserved",
        )
        .unwrap();
        let committed_intent = intent_for(
            committed_profile,
            AppStorageKind::Calendar,
            committed_object,
            &selected_data_identity,
        );
        write_owner_record(
            &intent_path(committed_profile, AppStorageKind::Calendar),
            &committed_intent,
        );
        drop((objects, committed_root));
        let (_, _, _, resumed_committed_root) =
            reserve_profile(committed_profile, AppStorageKind::Calendar).unwrap();
        drop(resumed_committed_root);
        assert_eq!(
            fs::read(app_root_path(committed_profile, AppStorageKind::Calendar).join("saved"))
                .unwrap(),
            b"preserved"
        );
        assert!(!intent_path(committed_profile, AppStorageKind::Calendar).exists());

        // A mismatched Data identity cannot authorize resumption or create a root.
        let mismatch_profile = "profile_mismatch";
        let (objects, mismatch_object, _, mismatch_root) =
            reserve_profile(mismatch_profile, AppStorageKind::Settings).unwrap();
        drop((objects, mismatch_root));
        fs::remove_file(final_record_path(
            mismatch_profile,
            AppStorageKind::Settings,
        ))
        .unwrap();
        fs::remove_dir(app_root_path(mismatch_profile, AppStorageKind::Settings)).unwrap();
        let wrong_data = [0x6b; 32];
        let wrong_data_intent = intent_for(
            mismatch_profile,
            AppStorageKind::Settings,
            mismatch_object,
            &wrong_data,
        );
        write_owner_record(
            &intent_path(mismatch_profile, AppStorageKind::Settings),
            &wrong_data_intent,
        );
        assert_eq!(
            reserve_profile(mismatch_profile, AppStorageKind::Settings)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        assert!(!app_root_path(mismatch_profile, AppStorageKind::Settings).exists());

        // A pending intent cannot authorize a nonempty directory without a
        // final receipt; no app root was returned before that receipt existed.
        let nonempty_profile = "profile_nonempty";
        let (objects, nonempty_object, _, nonempty_root) =
            reserve_profile(nonempty_profile, AppStorageKind::Calendar).unwrap();
        let nonempty_root = File::from(nonempty_root.unwrap());
        fs::write(
            app_root_path(nonempty_profile, AppStorageKind::Calendar).join("unexpected"),
            b"do not adopt",
        )
        .unwrap();
        drop((objects, nonempty_root));
        fs::remove_file(final_record_path(
            nonempty_profile,
            AppStorageKind::Calendar,
        ))
        .unwrap();
        let nonempty_intent = intent_for(
            nonempty_profile,
            AppStorageKind::Calendar,
            nonempty_object,
            &selected_data_identity,
        );
        write_owner_record(
            &intent_path(nonempty_profile, AppStorageKind::Calendar),
            &nonempty_intent,
        );
        assert_eq!(
            reserve_profile(nonempty_profile, AppStorageKind::Calendar)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(
            fs::read(app_root_path(nonempty_profile, AppStorageKind::Calendar).join("unexpected"))
                .unwrap(),
            b"do not adopt"
        );

        // An existing owner-owned but unrecorded root remains unknown and is
        // never retroactively claimed by the first reservation attempt.
        let unknown_profile = "profile_unknown";
        let (calendar_profiles, _) = storage_layout(AppStorageKind::Calendar);
        let calendar_profiles = private_directory(&data, calendar_profiles).unwrap();
        let unknown_profile_root = private_directory(&calendar_profiles, unknown_profile).unwrap();
        drop(unknown_profile_root);
        let unknown_root = app_root_path(unknown_profile, AppStorageKind::Calendar);
        DirBuilder::new().mode(0o700).create(&unknown_root).unwrap();
        let unknown_root_fd = File::open(&unknown_root).unwrap();
        rustix::fs::fchown(
            &unknown_root_fd,
            Some(Uid::from_raw(CALENDAR_APP_UID)),
            Some(Gid::from_raw(CALENDAR_APP_GID)),
        )
        .unwrap();
        drop(unknown_root_fd);
        assert_eq!(
            reserve_profile(unknown_profile, AppStorageKind::Calendar)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        assert!(!intent_path(unknown_profile, AppStorageKind::Calendar).exists());

        drop(data);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn files_reservation_pins_the_original_root_identity() {
        use std::fs::{self, DirBuilder};
        use std::os::unix::fs::DirBuilderExt;

        let path =
            std::env::temp_dir().join(format!("nagi-files-reservation-{}", std::process::id()));
        DirBuilder::new().mode(0o700).create(&path).unwrap();
        let data = File::open(&path).unwrap();
        // Root-owned profile provisioning is exercised in the Linux guest.
        if data.metadata().unwrap().uid() != 0 {
            fs::remove_dir(&path).unwrap();
            return;
        }
        let mount_id = statx(&data, c"", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID)
            .unwrap()
            .stx_mnt_id;
        let (user, profile, principal) = (UserId(3), "profile_fixture", "principal_fixture");
        let data_identity = [0x42; 32];
        let attach = |identity: &[u8; 32]| {
            reserve_files_root(&data, mount_id, identity, user, profile, principal)
        };
        let root = File::from(attach(&data_identity).unwrap());
        assert_eq!(root.metadata().unwrap().uid(), USER_FILES_APP_UID);
        assert_eq!(root.metadata().unwrap().gid(), USER_FILES_APP_GID);
        let root_metadata = root.metadata().unwrap();
        assert_eq!(
            fs::read_to_string(path.join("profile-files-v1/profile_fixture/files-root.v2"))
                .unwrap(),
            files_root_reservation_record(
                user,
                profile,
                principal,
                root_metadata.ino(),
                &data_identity,
            )
        );
        assert!(!path
            .join("profile-files-v1/profile_fixture/reservation.v1")
            .exists());
        fs::write(
            path.join("profile-files-v1/profile_fixture/root/file"),
            b"preserved",
        )
        .unwrap();
        let reopened = File::from(attach(&data_identity).unwrap());
        assert_eq!(
            root.metadata().unwrap().ino(),
            reopened.metadata().unwrap().ino()
        );
        assert_eq!(
            attach(&[0x43; 32]).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(
            fs::read(path.join("profile-files-v1/profile_fixture/root/file")).unwrap(),
            b"preserved"
        );
        assert!(reserve_files_root(
            &data,
            mount_id,
            &data_identity,
            user,
            profile,
            "another_principal"
        )
        .is_err());
        assert!(reserve_files_root(
            &data,
            mount_id.wrapping_add(1),
            &data_identity,
            user,
            profile,
            principal
        )
        .is_err());
        let original = path.join("profile-files-v1/profile_fixture/root");
        let displaced = original.with_file_name("old-root");
        fs::rename(&original, &displaced).unwrap();
        DirBuilder::new().mode(0o700).create(&original).unwrap();
        let replacement = File::open(&original).unwrap();
        rustix::fs::fchown(
            &replacement,
            Some(Uid::from_raw(USER_FILES_APP_UID)),
            Some(Gid::from_raw(USER_FILES_APP_GID)),
        )
        .unwrap();
        drop(replacement);
        assert_eq!(
            attach(&data_identity).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(fs::read(displaced.join("file")).unwrap(), b"preserved");
        drop((root, reopened, data));
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn files_reservation_migrates_legacy_device_binding_to_stable_data_identity() {
        use std::fs::{self, DirBuilder, Permissions};
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

        let path = std::env::temp_dir().join(format!(
            "nagi-files-reservation-migration-{}",
            std::process::id()
        ));
        DirBuilder::new().mode(0o700).create(&path).unwrap();
        let data = File::open(&path).unwrap();
        if data.metadata().unwrap().uid() != 0 {
            fs::remove_dir(&path).unwrap();
            return;
        }
        let mount_id = statx(&data, c"", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID)
            .unwrap()
            .stx_mnt_id;
        let (user, profile, principal) = (UserId(8), "profile_migration", "principal_migration");
        let profile_root = open_profile_root(
            &data,
            mount_id,
            user,
            profile,
            principal,
            AppStorageKind::UserFiles,
        )
        .unwrap();
        let root = provision_empty_files_directory(&profile_root, FILES_ROOT).unwrap();
        fs::write(
            path.join("profile-files-v1/profile_migration/root/preserved"),
            b"keep across device renumbering",
        )
        .unwrap();
        let metadata = root.metadata().unwrap();
        let old_device = metadata.dev().wrapping_add(1);
        let legacy_record = format!(
            "NAGI-FILES-PROFILE-1\n{:016x}\n{profile}\n{principal}\n{old_device:016x}\n{:016x}\n",
            user.0,
            metadata.ino(),
        );
        let legacy_path = path.join("profile-files-v1/profile_migration/reservation.v1");
        fs::write(&legacy_path, legacy_record.as_bytes()).unwrap();
        fs::set_permissions(&legacy_path, Permissions::from_mode(0o600)).unwrap();
        drop((root, profile_root));

        let data_identity = [0x5a; 32];
        let reopened = File::from(
            reserve_files_root(&data, mount_id, &data_identity, user, profile, principal).unwrap(),
        );
        let reopened_metadata = reopened.metadata().unwrap();
        let current_path = path.join("profile-files-v1/profile_migration/files-root.v2");
        assert_eq!(
            fs::read_to_string(&current_path).unwrap(),
            files_root_reservation_record(
                user,
                profile,
                principal,
                reopened_metadata.ino(),
                &data_identity,
            )
        );
        assert!(!legacy_path.exists());
        assert_eq!(
            fs::read(path.join("profile-files-v1/profile_migration/root/preserved")).unwrap(),
            b"keep across device renumbering"
        );

        // Model a crash after publishing v2 but before retiring the old
        // reservation. A retry validates both records and finishes migration.
        let legacy_path = path.join("profile-files-v1/profile_migration/reservation.v1");
        fs::write(&legacy_path, legacy_record.as_bytes()).unwrap();
        fs::set_permissions(&legacy_path, Permissions::from_mode(0o600)).unwrap();
        let migration_profile =
            File::open(path.join("profile-files-v1/profile_migration")).unwrap();
        let sync_failure = retire_legacy_files_root_reservation_after_v2_sync(
            &migration_profile,
            &legacy_record,
            || Err(io::Error::other("injected v2 parent sync failure")),
        )
        .unwrap_err();
        assert_eq!(sync_failure.kind(), io::ErrorKind::Other);
        assert_eq!(
            fs::read(&legacy_path).unwrap(),
            legacy_record.as_bytes(),
            "a failed v2 parent sync must leave the legacy reservation intact"
        );
        drop(migration_profile);

        let retried =
            reserve_files_root(&data, mount_id, &data_identity, user, profile, principal).unwrap();
        assert!(!legacy_path.exists());
        assert_eq!(
            File::from(retried).metadata().unwrap().ino(),
            reopened_metadata.ino()
        );

        assert_eq!(
            reserve_files_root(&data, mount_id, &[0x5b; 32], user, profile, principal,)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(
            fs::read(path.join("profile-files-v1/profile_migration/root/preserved")).unwrap(),
            b"keep across device renumbering"
        );
        drop((reopened, data));
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn files_root_does_not_reassign_nonempty_legacy_storage() {
        use std::fs::{self, DirBuilder};
        use std::os::unix::fs::DirBuilderExt;

        let path =
            std::env::temp_dir().join(format!("nagi-files-legacy-owner-{}", std::process::id()));
        DirBuilder::new().mode(0o700).create(&path).unwrap();
        let data = File::open(&path).unwrap();
        if data.metadata().unwrap().uid() != 0 {
            fs::remove_dir(&path).unwrap();
            return;
        }
        let mount_id = statx(&data, c"", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID)
            .unwrap()
            .stx_mnt_id;
        let (user, profile, principal) = (UserId(4), "profile_legacy", "principal_legacy");
        let profile_root = open_profile_root(
            &data,
            mount_id,
            user,
            profile,
            principal,
            AppStorageKind::UserFiles,
        )
        .unwrap();
        let legacy_root = private_directory(&profile_root, FILES_ROOT).unwrap();
        fs::write(
            path.join("profile-files-v1/profile_legacy/root/preserved"),
            b"keep",
        )
        .unwrap();
        drop(legacy_root);

        let error =
            reserve_files_root(&data, mount_id, &[0x63; 32], user, profile, principal).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        let reopened = File::open(path.join("profile-files-v1/profile_legacy/root")).unwrap();
        assert_eq!(reopened.metadata().unwrap().uid(), 0);
        assert_eq!(reopened.metadata().unwrap().gid(), 0);
        assert_eq!(
            fs::read(path.join("profile-files-v1/profile_legacy/root/preserved")).unwrap(),
            b"keep"
        );
        assert!(!path
            .join(format!("profile-files-v1/profile_legacy/{RESERVATION}"))
            .exists());
        assert!(!path
            .join("profile-files-v1/profile_legacy/files-root.v2")
            .exists());
        drop((reopened, profile_root, data));
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn kind_namespaces_accept_only_their_own_reservations() {
        use AppStorageKind::*;
        let scope = "0000000000000001\nprofile_fixture\nprincipal\n";
        let layouts = [
            (Notes, "profile-notes-v1", "NAGI-NOTES-PROFILE-2"),
            (Settings, "profile-settings-v1", "NAGI-SETTINGS-PROFILE-1"),
            (Calendar, "profile-calendar-v1", "NAGI-CALENDAR-PROFILE-1"),
            (Terminal, "profile-terminal-v1", "NAGI-TERMINAL-PROFILE-1"),
            (Activity, "profile-activity-v1", "NAGI-ACTIVITY-PROFILE-1"),
            (
                LogicalSessions,
                "profile-logical-sessions-v1",
                "NAGI-LOGICAL-SESSIONS-PROFILE-1",
            ),
            (
                PermissionPolicy,
                "profile-permission-policy-v1",
                "NAGI-PERMISSION-POLICY-PROFILE-1",
            ),
            (
                Notifications,
                "profile-notifications-v1",
                "NAGI-NOTIFICATIONS-PROFILE-1",
            ),
        ];
        for (kind, directory, heading) in layouts {
            assert_eq!(storage_layout(kind), (directory, heading));
            let record = format!("{heading}\n{scope}0000000000000002\n");
            for (candidate, _, _) in layouts {
                let result = parse_reservation(candidate, scope, &record);
                if candidate == kind {
                    assert_eq!(result.unwrap(), (ObjectId(2), true));
                } else {
                    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
                }
            }
        }
        let legacy = format!("NAGI-NOTES-PROFILE-1\n{scope}0000000000000002\n");
        assert_eq!(
            parse_reservation(Notes, scope, &legacy).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}
