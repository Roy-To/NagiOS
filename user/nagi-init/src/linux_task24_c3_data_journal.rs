//! Task24-only adapter from the verified development Data root to C3's
//! service-scoped durable journal path.

#[cfg(any(nagi_dev_ab_identity, test))]
use super::linux_mount_prerequisites::development_ab_selection::{JournalMode, JournalSelection};
use crate::profile_volume_notes_owner::{BootVolumeInput, SelectedDataRoot};
use crate::task24_c3_journal_bootstrap_contract::{
    c3_first_provision_marker_bytes, has_only_known_data_journal_entries,
    identity_paths_avoid_data_journal, is_fresh_data_journal_bootstrap,
    product_c3_first_provision_marker_bytes, product_data_journal_bootstrap_bytes,
    DATA_BOOTSTRAP_MARKER_BYTES, DATA_BOOTSTRAP_MARKER_NAME, DATA_JOURNAL_DIRECTORY,
    DATA_JOURNAL_FILE, DATA_JOURNAL_LOCK_FILE, PRODUCT_C3_FIRST_PROVISION_MARKER_NAME,
    PRODUCT_C3_FIRST_PROVISION_STAGING_NAME, PRODUCT_C3_JOURNAL_STAGING_NAME,
    PRODUCT_DATA_JOURNAL_BOOTSTRAP_COMPLETE_NAME,
    PRODUCT_DATA_JOURNAL_BOOTSTRAP_COMPLETE_STAGING_NAME,
    PRODUCT_DATA_JOURNAL_BOOTSTRAP_PENDING_NAME,
    PRODUCT_DATA_JOURNAL_BOOTSTRAP_PENDING_STAGING_NAME,
};
use rustix::fs::{
    mkdirat, openat, renameat_with, statat, unlinkat, AtFlags, Mode, OFlags, RenameFlags,
};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

const C3_FIRST_PROVISION_SUFFIX: &str = ".first-provision";
const C3_FIRST_PROVISION_STAGING_SUFFIX: &str = ".pending";
const C3_LOCK_SUFFIX: &str = ".lock";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum C3DataBootstrapMode {
    DevelopmentPreview,
    Release,
}

impl C3DataBootstrapMode {
    const fn current_build() -> Self {
        if cfg!(nagi_release_build) {
            Self::Release
        } else {
            Self::DevelopmentPreview
        }
    }
}

/// Keeps the selected Data journal directory alive for the entire C3 owner
/// lifetime while supplying a path C3 can canonicalize beneath that mount.
pub(super) struct Task24C3DataJournalDirectory {
    _directory: File,
    journal_path: PathBuf,
    product_bootstrap: Option<ProductBootstrap>,
    product_journal_open_authorization: Option<ProductC3JournalOpenAuthorization>,
}

struct ProductBootstrap {
    data_root: SelectedDataRoot,
    marker_bytes: Vec<u8>,
    state: ProductBootstrapState,
    authorization: Option<ProductC3FirstProvisionAuthorization>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum ProductBootstrapState {
    Pending,
    ExistingUnmarked,
    Initialized,
}

pub(super) struct ProductC3FirstProvisionAuthorization {
    service_id: String,
    journal_path: PathBuf,
}

/// Proof that the selected product Data root, service identity, and exact
/// journal directory were validated before C3 opens this journal. This permits
/// a validated genesis-only journal to reopen without granting permission to
/// create or repair one.
pub(super) struct ProductC3JournalOpenAuthorization {
    service_id: String,
    journal_path: PathBuf,
}

impl ProductC3FirstProvisionAuthorization {
    pub(super) fn matches(&self, service_id: &str, journal_path: &Path) -> bool {
        self.service_id == service_id && self.journal_path == journal_path
    }
}

impl ProductC3JournalOpenAuthorization {
    pub(super) fn matches(&self, service_id: &str, journal_path: &Path) -> bool {
        self.service_id == service_id && self.journal_path == journal_path
    }
}

impl Task24C3DataJournalDirectory {
    pub(super) fn open(root: &SelectedDataRoot, service_id: &str) -> io::Result<Self> {
        let directory = root
            .retain_identity_snapshot_directory(Path::new(DATA_JOURNAL_DIRECTORY))
            .map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!("Task24 C3 Data journal directory rejected: {error}"),
                )
            })?;
        let journal_path = PathBuf::from(format!(
            "/proc/self/fd/{}/{}",
            directory.as_raw_fd(),
            DATA_JOURNAL_FILE
        ));
        prepare_c3_first_provision_marker(
            &directory,
            service_id,
            C3DataBootstrapMode::current_build(),
        )?;
        Ok(Self {
            _directory: directory,
            journal_path,
            product_bootstrap: None,
            product_journal_open_authorization: None,
        })
    }

    /// Open or initialize only the release Identity C3 journal under the
    /// exact Mount-verified Data root. Product bootstrap uses distinct
    /// persistent markers and never consumes the development marker.
    pub(super) fn open_product(data: &BootVolumeInput, service_id: &str) -> io::Result<Self> {
        let (accounts, snapshots) = data.verified_identity_paths()?;
        Self::open_product_with_verified_identity_paths(data, service_id, accounts, snapshots)
    }

    fn open_product_with_verified_identity_paths(
        data: &BootVolumeInput,
        service_id: &str,
        accounts: &Path,
        snapshots: &Path,
    ) -> io::Result<Self> {
        // This must run before open_or_begin_product_bootstrap, which can
        // publish durable markers and create the journal directory. The
        // paths come from the same signed Data selection retained by
        // BootVolumeInput; do not let C3 reserve a C1 account/snapshot path.
        if !identity_paths_avoid_data_journal(accounts, snapshots) {
            return Err(invalid_marker(
                "verified C1 account or snapshot path overlaps C3 Data journal reservations",
            ));
        }
        let filesystem_uuid = data.verified_filesystem_uuid()?.to_owned();
        let marker_bytes = product_data_journal_bootstrap_bytes(service_id, &filesystem_uuid)
            .ok_or_else(|| invalid_marker("verified product Data bootstrap identity is invalid"))?;
        Self::open_product_scope(data.selected_data_root()?, service_id, marker_bytes, true)
    }

    /// Reuse the owner and marker protocol inside a private development attempt directory.
    #[cfg(any(nagi_dev_ab_identity, test))]
    pub(super) fn open_development_ab(
        data: &BootVolumeInput,
        service_id: &str,
        selection: &JournalSelection,
    ) -> io::Result<Self> {
        let (accounts, snapshots) = data.verified_identity_paths()?;
        let name = selection.directory_name();
        let path = Path::new(&name);
        if !identity_paths_avoid_data_journal(accounts, snapshots)
            || accounts.starts_with(path)
            || snapshots.starts_with(path)
        {
            return Err(invalid_marker(
                "verified C1 path overlaps the C3 trial reservation",
            ));
        }
        let mut marker_bytes =
            product_data_journal_bootstrap_bytes(service_id, data.verified_filesystem_uuid()?)
                .ok_or_else(|| invalid_marker("invalid development C3 bootstrap identity"))?;
        marker_bytes.extend_from_slice(name.as_bytes());
        marker_bytes.push(b'\n');
        let trial = selection.mode == JournalMode::Trial;
        let data_root = data.selected_data_root()?;
        if trial {
            match mkdirat(data_root.as_fd(), name.as_str(), Mode::from_raw_mode(0o700)) {
                Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                Err(error) => return Err(error.into()),
            }
            data_root.sync_all()?;
        }
        let attempt_root = data_root.retain_identity_snapshot_directory(path)?;
        if attempt_root.metadata()?.mode() & 0o7777 != 0o700 {
            return Err(invalid_marker(
                "development C3 attempt directory must be private mode 0700",
            ));
        }
        let root = SelectedDataRoot::from_selected_volume(attempt_root)?;
        let root_fd = root.as_fd();
        if trial
            && path_exists_at(root_fd, DATA_JOURNAL_DIRECTORY)?
            && !path_exists_at(root_fd, PRODUCT_DATA_JOURNAL_BOOTSTRAP_PENDING_NAME)?
            && !path_exists_at(root_fd, PRODUCT_DATA_JOURNAL_BOOTSTRAP_COMPLETE_NAME)?
        {
            return Err(invalid_marker(
                "development C3 journal is missing its attempt marker",
            ));
        }
        Self::open_product_scope(root, service_id, marker_bytes, trial)
    }

    /// C1 and C3 must reopen together under the selected trial. The C1
    /// account verifier still uses the account path signed for the Data root.
    #[cfg(any(nagi_dev_ab_identity, test))]
    pub(super) fn open_development_c1_store(
        &self,
        mode: &JournalMode,
    ) -> io::Result<nagi_identity_session::LinuxIdentitySnapshotStore> {
        use nagi_identity_session::LinuxIdentitySnapshotStore;

        let root = &self
            .product_bootstrap
            .as_ref()
            .ok_or_else(|| invalid_marker("development Identity attempt root is missing"))?
            .data_root;
        const SNAPSHOTS: &str = "c1-snapshots";
        if *mode == JournalMode::Trial {
            match mkdirat(root.as_fd(), SNAPSHOTS, Mode::RWXU) {
                Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                Err(error) => return Err(error.into()),
            }
            root.sync_all()?;
        }
        let directory = root.retain_identity_snapshot_directory(Path::new(SNAPSHOTS))?;
        let store = match mode {
            JournalMode::Trial => LinuxIdentitySnapshotStore::open(directory),
            JournalMode::Confirmed => LinuxIdentitySnapshotStore::reopen_recovery_store(directory),
        };
        store.map_err(|error| io::Error::other(format!("development C1 store rejected: {error:?}")))
    }

    fn open_product_scope(
        root: SelectedDataRoot,
        service_id: &str,
        marker_bytes: Vec<u8>,
        allow_bootstrap: bool,
    ) -> io::Result<Self> {
        let (directory, state, allow_genesis) = if allow_bootstrap {
            open_or_begin_product_bootstrap(&root, service_id, &marker_bytes)?
        } else {
            let root_fd = root.as_fd();
            let marker =
                open_private_marker_at(root_fd, PRODUCT_DATA_JOURNAL_BOOTSTRAP_COMPLETE_NAME)?
                    .ok_or_else(|| {
                        invalid_marker("confirmed development C3 bootstrap marker is missing")
                    })?;
            if read_bounded(&marker, marker_bytes.len())? != marker_bytes
                || path_exists_at(root_fd, PRODUCT_DATA_JOURNAL_BOOTSTRAP_PENDING_NAME)?
                || path_exists_at(root_fd, PRODUCT_DATA_JOURNAL_BOOTSTRAP_PENDING_STAGING_NAME)?
                || path_exists_at(
                    root_fd,
                    PRODUCT_DATA_JOURNAL_BOOTSTRAP_COMPLETE_STAGING_NAME,
                )?
            {
                return Err(invalid_marker(
                    "confirmed development C3 bootstrap marker is invalid",
                ));
            }
            let directory = open_product_journal_directory(&root)?;
            validate_product_journal_entries(&directory, false, true)?;
            (directory, ProductBootstrapState::Initialized, false)
        };
        let journal_path = PathBuf::from(format!(
            "/proc/self/fd/{}/{}",
            directory.as_raw_fd(),
            DATA_JOURNAL_FILE
        ));
        let authorization = allow_genesis.then(|| ProductC3FirstProvisionAuthorization {
            service_id: service_id.to_owned(),
            journal_path: journal_path.clone(),
        });
        Ok(Self {
            _directory: directory,
            product_bootstrap: Some(ProductBootstrap {
                data_root: root,
                marker_bytes,
                state,
                authorization,
            }),
            product_journal_open_authorization: Some(ProductC3JournalOpenAuthorization {
                service_id: service_id.to_owned(),
                journal_path: journal_path.clone(),
            }),
            journal_path,
        })
    }

    pub(super) fn journal_path(&self) -> &Path {
        &self.journal_path
    }

    pub(super) fn product_first_provision_authorization(
        &self,
    ) -> Option<&ProductC3FirstProvisionAuthorization> {
        self.product_bootstrap
            .as_ref()
            .and_then(|bootstrap| bootstrap.authorization.as_ref())
    }

    pub(super) fn product_journal_open_authorization(
        &self,
    ) -> Option<&ProductC3JournalOpenAuthorization> {
        self.product_journal_open_authorization.as_ref()
    }

    /// Call only after C3 has opened and validated the exact journal. This
    /// makes the durable complete marker certify initialized storage, never
    /// a previous launch or terminal outcome.
    pub(super) fn finish_product_bootstrap_after_journal_open(&self) -> io::Result<()> {
        let Some(bootstrap) = self.product_bootstrap.as_ref() else {
            return Ok(());
        };
        match bootstrap.state {
            ProductBootstrapState::Initialized => Ok(()),
            ProductBootstrapState::Pending => {
                promote_pending_product_marker(&bootstrap.data_root, &bootstrap.marker_bytes)
            }
            ProductBootstrapState::ExistingUnmarked => {
                publish_product_marker(
                    bootstrap.data_root.as_fd(),
                    PRODUCT_DATA_JOURNAL_BOOTSTRAP_COMPLETE_NAME,
                    &bootstrap.marker_bytes,
                )?;
                bootstrap.data_root.sync_all()
            }
        }
    }
}

fn open_or_begin_product_bootstrap(
    data_root: &SelectedDataRoot,
    service_id: &str,
    bootstrap_bytes: &[u8],
) -> io::Result<(File, ProductBootstrapState, bool)> {
    let root_fd = data_root.as_fd();
    let pending_staging =
        path_exists_at(root_fd, PRODUCT_DATA_JOURNAL_BOOTSTRAP_PENDING_STAGING_NAME)?;
    let complete_staging = path_exists_at(
        root_fd,
        PRODUCT_DATA_JOURNAL_BOOTSTRAP_COMPLETE_STAGING_NAME,
    )?;
    let pending = open_private_marker_at(root_fd, PRODUCT_DATA_JOURNAL_BOOTSTRAP_PENDING_NAME)?;
    let initialized =
        open_private_marker_at(root_fd, PRODUCT_DATA_JOURNAL_BOOTSTRAP_COMPLETE_NAME)?;
    let directory_exists = path_exists_at(root_fd, DATA_JOURNAL_DIRECTORY)?;
    if (pending.is_some() && pending_staging)
        || (pending.is_some() && complete_staging)
        || (initialized.is_some() && (pending_staging || complete_staging))
    {
        return Err(invalid_marker(
            "product C3 Data bootstrap has conflicting staged markers",
        ));
    }
    if pending.is_some() && initialized.is_some() {
        return Err(invalid_marker(
            "product C3 Data bootstrap has conflicting state markers",
        ));
    }
    if pending.is_none() && initialized.is_none() && pending_staging {
        if directory_exists {
            return Err(invalid_marker(
                "staged initial C3 bootstrap marker conflicts with an existing journal directory",
            ));
        }
        publish_product_marker(
            root_fd,
            PRODUCT_DATA_JOURNAL_BOOTSTRAP_PENDING_NAME,
            bootstrap_bytes,
        )?;
        data_root.sync_all()?;
        return open_or_begin_product_bootstrap(data_root, service_id, bootstrap_bytes);
    }
    if pending.is_none() && initialized.is_none() && complete_staging && !directory_exists {
        return Err(invalid_marker(
            "staged completion marker has no existing C3 journal directory",
        ));
    }
    for marker in [pending.as_ref(), initialized.as_ref()]
        .into_iter()
        .flatten()
    {
        if read_bounded(marker, bootstrap_bytes.len())?.as_slice() != bootstrap_bytes {
            return Err(invalid_marker(
                "product C3 Data bootstrap marker identity mismatch",
            ));
        }
    }

    if initialized.is_some() {
        if !directory_exists {
            return Err(invalid_marker(
                "initialized product C3 journal directory is missing",
            ));
        }
        let directory = open_product_journal_directory(data_root)?;
        validate_product_journal_entries(&directory, false, true)?;
        return Ok((directory, ProductBootstrapState::Initialized, false));
    }

    if pending.is_some() {
        if !directory_exists {
            create_product_journal_directory(data_root)?;
        }
        let directory = open_product_journal_directory(data_root)?;
        let allow_genesis = prepare_pending_product_journal(&directory, service_id)?;
        return Ok((directory, ProductBootstrapState::Pending, allow_genesis));
    }

    if directory_exists {
        let directory = open_product_journal_directory(data_root)?;
        validate_product_journal_entries(&directory, false, true)?;
        return Ok((directory, ProductBootstrapState::ExistingUnmarked, false));
    }

    publish_product_marker(
        root_fd,
        PRODUCT_DATA_JOURNAL_BOOTSTRAP_PENDING_NAME,
        bootstrap_bytes,
    )?;
    data_root.sync_all()?;
    create_product_journal_directory(data_root)?;
    let directory = open_product_journal_directory(data_root)?;
    let allow_genesis = prepare_pending_product_journal(&directory, service_id)?;
    Ok((directory, ProductBootstrapState::Pending, allow_genesis))
}

fn create_product_journal_directory(data_root: &SelectedDataRoot) -> io::Result<()> {
    match mkdirat(
        data_root.as_fd(),
        DATA_JOURNAL_DIRECTORY,
        Mode::from_raw_mode(0o700),
    ) {
        Ok(()) | Err(rustix::io::Errno::EXIST) => {}
        Err(error) => return Err(error.into()),
    }
    data_root.sync_all()
}

fn open_product_journal_directory(data_root: &SelectedDataRoot) -> io::Result<File> {
    let directory = data_root
        .retain_identity_snapshot_directory(Path::new(DATA_JOURNAL_DIRECTORY))
        .map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("product C3 Data journal directory rejected: {error}"),
            )
        })?;
    let metadata = directory.metadata()?;
    if metadata.mode() & 0o777 != 0o700 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "product C3 journal directory must be owner-private mode 0700",
        ));
    }
    Ok(directory)
}

fn prepare_pending_product_journal(directory: &File, service_id: &str) -> io::Result<bool> {
    let names = read_directory_entries(directory)?;
    let allowed = [
        DATA_JOURNAL_FILE,
        DATA_JOURNAL_LOCK_FILE,
        PRODUCT_C3_FIRST_PROVISION_MARKER_NAME,
        PRODUCT_C3_FIRST_PROVISION_STAGING_NAME,
        PRODUCT_C3_JOURNAL_STAGING_NAME,
    ];
    if names
        .iter()
        .any(|name| !allowed.iter().any(|allowed| name == allowed))
    {
        return Err(invalid_marker(
            "pending product C3 journal contains an unexpected entry",
        ));
    }
    let journal_exists = names.iter().any(|name| name == DATA_JOURNAL_FILE);
    let lock_exists = names.iter().any(|name| name == DATA_JOURNAL_LOCK_FILE);
    let staging_journal_exists = names
        .iter()
        .any(|name| name == PRODUCT_C3_JOURNAL_STAGING_NAME);
    if journal_exists && (!lock_exists || staging_journal_exists) {
        return Err(invalid_marker(
            "product C3 journal has an incomplete or conflicting pair",
        ));
    }
    if staging_journal_exists && !lock_exists {
        return Err(invalid_marker(
            "product C3 staging row exists without its durable lock",
        ));
    }

    let marker_bytes = product_c3_first_provision_marker_bytes(service_id)
        .ok_or_else(|| invalid_marker("official catalog service ID is not canonical"))?;
    let marker = open_private_marker(directory, PRODUCT_C3_FIRST_PROVISION_MARKER_NAME)?;
    let staged_marker = open_private_marker(directory, PRODUCT_C3_FIRST_PROVISION_STAGING_NAME)?;
    match (marker, staged_marker) {
        (Some(marker), None) => {
            if read_bounded(&marker, marker_bytes.len())?.as_slice() != marker_bytes {
                return Err(invalid_marker("product C3 first-provision marker mismatch"));
            }
            // Valid interruption points are before the C3 lock, after the
            // lock, during the staged genesis write, or after the genesis
            // rename. Every shape lacking a lock or pairing was rejected
            // above; C3 performs exact-genesis validation before resuming.
            Ok(true)
        }
        (None, Some(_)) => {
            if journal_exists || lock_exists || staging_journal_exists {
                return Err(invalid_marker(
                    "staged product C3 marker conflicts with journal state",
                ));
            }
            publish_marker_at(
                directory.as_fd(),
                PRODUCT_C3_FIRST_PROVISION_STAGING_NAME,
                PRODUCT_C3_FIRST_PROVISION_MARKER_NAME,
                &marker_bytes,
            )?;
            directory.sync_all()?;
            Ok(true)
        }
        (None, None) if journal_exists && lock_exists && !staging_journal_exists => Ok(true),
        (None, None) if !journal_exists && !lock_exists && !staging_journal_exists => {
            publish_marker_at(
                directory.as_fd(),
                PRODUCT_C3_FIRST_PROVISION_STAGING_NAME,
                PRODUCT_C3_FIRST_PROVISION_MARKER_NAME,
                &marker_bytes,
            )?;
            directory.sync_all()?;
            Ok(true)
        }
        (Some(_), Some(_)) => Err(invalid_marker(
            "product C3 first-provision marker has duplicate published and staged forms",
        )),
        _ => Err(invalid_marker(
            "pending product C3 journal has incomplete durable state",
        )),
    }
}

fn validate_product_journal_entries(
    directory: &File,
    allow_product_marker: bool,
    require_journal_pair: bool,
) -> io::Result<()> {
    let names = read_directory_entries(directory)?;
    if names.iter().any(|name| {
        name != DATA_JOURNAL_FILE
            && name != DATA_JOURNAL_LOCK_FILE
            && !(allow_product_marker && name == PRODUCT_C3_FIRST_PROVISION_MARKER_NAME)
    }) {
        return Err(invalid_marker(
            "product C3 journal directory contains an unexpected entry",
        ));
    }
    let journal = names.iter().any(|name| name == DATA_JOURNAL_FILE);
    let lock = names.iter().any(|name| name == DATA_JOURNAL_LOCK_FILE);
    if require_journal_pair && (!journal || !lock) || journal != lock {
        return Err(invalid_marker(
            "product C3 journal and lock must be present together",
        ));
    }
    Ok(())
}

fn promote_pending_product_marker(
    data_root: &SelectedDataRoot,
    expected_bytes: &[u8],
) -> io::Result<()> {
    let root_fd = data_root.as_fd();
    let pending = open_private_marker_at(root_fd, PRODUCT_DATA_JOURNAL_BOOTSTRAP_PENDING_NAME)?;
    let initialized =
        open_private_marker_at(root_fd, PRODUCT_DATA_JOURNAL_BOOTSTRAP_COMPLETE_NAME)?;
    match (pending, initialized) {
        (Some(pending), None) => {
            if read_bounded(&pending, expected_bytes.len())?.as_slice() != expected_bytes {
                return Err(invalid_marker(
                    "pending product C3 marker changed before commit",
                ));
            }
            renameat_with(
                root_fd,
                PRODUCT_DATA_JOURNAL_BOOTSTRAP_PENDING_NAME,
                root_fd,
                PRODUCT_DATA_JOURNAL_BOOTSTRAP_COMPLETE_NAME,
                RenameFlags::NOREPLACE,
            )
            .map_err(io::Error::from)?;
            data_root.sync_all()
        }
        (None, Some(initialized)) => {
            if read_bounded(&initialized, expected_bytes.len())?.as_slice() == expected_bytes {
                Ok(())
            } else {
                Err(invalid_marker("completed product C3 marker changed"))
            }
        }
        _ => Err(invalid_marker(
            "pending product C3 bootstrap state changed before commit",
        )),
    }
}

fn prepare_c3_first_provision_marker(
    directory: &File,
    service_id: &str,
    mode: C3DataBootstrapMode,
) -> io::Result<()> {
    let names = read_directory_entries(directory)?;
    let c3_marker_name = format!("{DATA_JOURNAL_FILE}{C3_FIRST_PROVISION_SUFFIX}");
    let lock_name = format!("{DATA_JOURNAL_FILE}{C3_LOCK_SUFFIX}");
    if !has_only_known_data_journal_entries(&names, &c3_marker_name) {
        return Err(invalid_marker(
            "Task24 C3 journal directory has an unexpected entry",
        ));
    }
    if mode == C3DataBootstrapMode::Release {
        if names
            .iter()
            .any(|name| name == std::ffi::OsStr::new(DATA_BOOTSTRAP_MARKER_NAME))
        {
            return Err(invalid_marker(
                "development Task24 C3 bootstrap marker is unavailable in release Data",
            ));
        }
        // Release opens only a pre-provisioned C3 journal. Do not create,
        // rewrite, or consume first-provision evidence in this path.
        return Ok(());
    }
    let Some(bootstrap_marker) = open_private_marker(directory, DATA_BOOTSTRAP_MARKER_NAME)? else {
        // Once the generic first-provision marker is gone, C3 must open its
        // existing journal or consume an already staged C3 marker itself.
        return Ok(());
    };
    if read_bounded(&bootstrap_marker, DATA_BOOTSTRAP_MARKER_BYTES.len())?.as_slice()
        != DATA_BOOTSTRAP_MARKER_BYTES
    {
        return Err(invalid_marker("Task24 C3 Data bootstrap marker mismatch"));
    }

    let c3_marker_bytes = c3_first_provision_marker_bytes(service_id)
        .ok_or_else(|| invalid_marker("verified C3 service ID is not canonical"))?;
    if !is_fresh_data_journal_bootstrap(&names, &c3_marker_name) {
        return Err(invalid_marker(
            "Task24 C3 journal bootstrap directory is not fresh",
        ));
    }
    require_missing(directory, DATA_JOURNAL_FILE)?;
    require_missing(directory, &lock_name)?;

    let published = match open_private_marker(directory, &c3_marker_name)? {
        Some(existing) => existing,
        None => {
            let staging_name = format!("{c3_marker_name}{C3_FIRST_PROVISION_STAGING_SUFFIX}");
            let marker_fd = openat(
                directory,
                staging_name.as_str(),
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                Mode::from_raw_mode(0o600),
            )
            .map_err(io::Error::from)?;
            let mut marker = File::from(marker_fd);
            validate_private_file(&marker)?;
            marker.write_all(&c3_marker_bytes)?;
            marker.sync_all()?;
            drop(marker);
            publish_marker_without_replacement(directory, &staging_name, &c3_marker_name)?;
            open_private_marker(directory, &c3_marker_name)?
                .ok_or_else(|| invalid_marker("C3 first-provision marker disappeared"))?
        }
    };

    if read_bounded(&published, c3_marker_bytes.len())?.as_slice() != c3_marker_bytes {
        return Err(invalid_marker(
            "C3 first-provision marker readback mismatch",
        ));
    }

    // Sync the exact read/write marker descriptor, then its name, before
    // consuming the generic one-time bootstrap authorization.
    published.sync_all()?;
    directory.sync_all()?;

    drop(bootstrap_marker);
    unlinkat(directory, DATA_BOOTSTRAP_MARKER_NAME, AtFlags::empty()).map_err(io::Error::from)?;
    directory.sync_all()?;
    Ok(())
}

fn publish_marker_without_replacement(
    directory: &File,
    staging_name: &str,
    marker_name: &str,
) -> io::Result<()> {
    renameat_with(
        directory,
        staging_name,
        directory,
        marker_name,
        RenameFlags::NOREPLACE,
    )
    .map_err(io::Error::from)
}

fn open_private_marker(directory: &File, name: &str) -> io::Result<Option<File>> {
    open_private_marker_at(directory.as_fd(), name)
}

fn open_private_marker_at(directory: BorrowedFd<'_>, name: &str) -> io::Result<Option<File>> {
    match statat(directory, name, AtFlags::SYMLINK_NOFOLLOW) {
        Err(rustix::io::Errno::NOENT) => Ok(None),
        Err(error) => Err(error.into()),
        Ok(_) => {
            let fd = openat(
                directory,
                name,
                // Keep the validated marker descriptor write-capable so the
                // exact bytes read below can be synced on that same inode.
                OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
                Mode::empty(),
            )
            .map_err(io::Error::from)?;
            let file = File::from(fd);
            validate_private_file(&file)?;
            Ok(Some(file))
        }
    }
}

fn require_missing(directory: &File, name: &str) -> io::Result<()> {
    match statat(directory, name, AtFlags::SYMLINK_NOFOLLOW) {
        Err(rustix::io::Errno::NOENT) => Ok(()),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "Task24 C3 first provision cannot replace existing journal state",
        )),
        Err(error) => Err(error.into()),
    }
}

fn path_exists_at(directory: BorrowedFd<'_>, name: &str) -> io::Result<bool> {
    match statat(directory, name, AtFlags::SYMLINK_NOFOLLOW) {
        Err(rustix::io::Errno::NOENT) => Ok(false),
        Ok(_) => Ok(true),
        Err(error) => Err(error.into()),
    }
}

fn publish_product_marker(
    directory: BorrowedFd<'_>,
    marker_name: &str,
    expected_bytes: &[u8],
) -> io::Result<()> {
    let staging_name = format!("{marker_name}.new");
    publish_marker_at(directory, &staging_name, marker_name, expected_bytes)
}

fn publish_marker_at(
    directory: BorrowedFd<'_>,
    staging_name: &str,
    marker_name: &str,
    expected_bytes: &[u8],
) -> io::Result<()> {
    let existing = open_private_marker_at(directory, marker_name)?;
    let staged_exists = path_exists_at(directory, staging_name)?;
    if existing.is_some() && staged_exists {
        return Err(invalid_marker(
            "published product C3 marker has a duplicate staging name",
        ));
    }
    if let Some(existing) = existing {
        if read_bounded(&existing, expected_bytes.len())?.as_slice() != expected_bytes {
            return Err(invalid_marker("product C3 marker readback mismatch"));
        }
        return Ok(());
    }

    let mut staging = match open_private_marker_at(directory, staging_name)? {
        Some(staging) => staging,
        None => {
            let fd = openat(
                directory,
                staging_name,
                OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                Mode::from_raw_mode(0o600),
            )
            .map_err(io::Error::from)?;
            File::from(fd)
        }
    };
    validate_private_file(&staging)?;
    staging.set_len(0)?;
    staging.seek(SeekFrom::Start(0))?;
    staging.write_all(expected_bytes)?;
    staging.sync_all()?;
    staging.seek(SeekFrom::Start(0))?;
    if read_bounded(&staging, expected_bytes.len())?.as_slice() != expected_bytes {
        return Err(invalid_marker("staged product C3 marker readback mismatch"));
    }
    drop(staging);

    renameat_with(
        directory,
        staging_name,
        directory,
        marker_name,
        RenameFlags::NOREPLACE,
    )
    .map_err(io::Error::from)?;
    let published = open_private_marker_at(directory, marker_name)?
        .ok_or_else(|| invalid_marker("published product C3 marker disappeared"))?;
    if read_bounded(&published, expected_bytes.len())?.as_slice() != expected_bytes {
        return Err(invalid_marker(
            "published product C3 marker readback mismatch",
        ));
    }
    published.sync_all()
}

fn validate_private_file(file: &File) -> io::Result<()> {
    let metadata = file.metadata()?;
    if !metadata.file_type().is_file()
        || metadata.uid() != 0
        || metadata.mode() & 0o777 != 0o600
        || metadata.nlink() != 1
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Task24 C3 marker is not a private, singly linked regular file",
        ));
    }
    Ok(())
}

fn read_bounded(file: &File, expected_len: usize) -> io::Result<Vec<u8>> {
    if file.metadata()?.len() != expected_len as u64 {
        return Err(invalid_marker("Task24 C3 marker length mismatch"));
    }
    let mut bytes = Vec::with_capacity(expected_len);
    Read::take(file, expected_len.saturating_add(1) as u64).read_to_end(&mut bytes)?;
    if bytes.len() != expected_len {
        return Err(invalid_marker("Task24 C3 marker readback length mismatch"));
    }
    Ok(bytes)
}

fn invalid_marker(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn read_directory_entries(directory: &File) -> io::Result<Vec<std::ffi::OsString>> {
    read_directory_entries_at(directory.as_fd())
}

fn read_directory_entries_at(directory: BorrowedFd<'_>) -> io::Result<Vec<std::ffi::OsString>> {
    let path = format!("/proc/self/fd/{}", directory.as_raw_fd());
    std::fs::read_dir(path)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{open_private_marker, publish_marker_without_replacement};
    #[cfg(target_os = "linux")]
    use super::{
        prepare_c3_first_provision_marker, C3DataBootstrapMode, Task24C3DataJournalDirectory,
        C3_FIRST_PROVISION_SUFFIX, C3_LOCK_SUFFIX,
    };
    use crate::task24_c3_journal_bootstrap_contract::DATA_BOOTSTRAP_MARKER_NAME;
    #[cfg(target_os = "linux")]
    use crate::task24_c3_journal_bootstrap_contract::{
        c3_first_provision_marker_bytes, product_data_journal_bootstrap_bytes,
        DATA_BOOTSTRAP_MARKER_BYTES, DATA_JOURNAL_DIRECTORY, DATA_JOURNAL_FILE,
        DATA_JOURNAL_LOCK_FILE, PRODUCT_C3_JOURNAL_STAGING_NAME,
        PRODUCT_DATA_JOURNAL_BOOTSTRAP_COMPLETE_NAME,
        PRODUCT_DATA_JOURNAL_BOOTSTRAP_COMPLETE_STAGING_NAME,
        PRODUCT_DATA_JOURNAL_BOOTSTRAP_PENDING_NAME,
    };
    use std::ffi::CString;
    use std::fs::{self, File};
    #[cfg(target_os = "linux")]
    use std::io::Write;
    use std::os::unix::ffi::OsStrExt;
    #[cfg(target_os = "linux")]
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::thread;
    use std::time::{Duration, Instant};

    static NEXT_TEST_DIRECTORY: AtomicU64 = AtomicU64::new(1);
    const FIFO_TEST_DIRECTORY_ENV: &str = "NAGI_TASK24_C3_FIFO_TEST_DIRECTORY";

    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "nagi-task24-c3-marker-{}-{}",
                std::process::id(),
                NEXT_TEST_DIRECTORY.fetch_add(1, Ordering::Relaxed),
            ));
            fs::create_dir(&path).expect("create private test directory");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
                .expect("set private test directory mode");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn fifo_bootstrap_markers_are_rejected_without_blocking() {
        if let Some(directory) = std::env::var_os(FIFO_TEST_DIRECTORY_ENV) {
            run_fifo_marker_checks(Path::new(&directory));
            return;
        }

        let directory = TestDirectory::new();
        let mut child = Command::new(std::env::current_exe().expect("test executable path"))
            .arg("fifo_bootstrap_markers_are_rejected_without_blocking")
            .arg("--nocapture")
            .env(FIFO_TEST_DIRECTORY_ENV, directory.path())
            .spawn()
            .expect("spawn FIFO marker regression child");
        wait_for_fifo_test_child(&mut child);
    }

    #[test]
    fn c3_first_provision_marker_publish_is_atomic_and_no_replace() {
        let directory = TestDirectory::new();
        let marker_directory = File::open(directory.path()).expect("open marker directory");
        let staging_name = "system-service-slot.v1.first-provision.pending";
        let marker_name = "system-service-slot.v1.first-provision";
        let staging_path = directory.path().join(staging_name);
        let marker_path = directory.path().join(marker_name);
        let marker_bytes = b"complete marker bytes\n";

        fs::write(&staging_path, marker_bytes).expect("write complete staged marker");
        File::open(&staging_path)
            .expect("open staged marker")
            .sync_all()
            .expect("sync staged marker");
        publish_marker_without_replacement(&marker_directory, staging_name, marker_name)
            .expect("atomically publish staged marker");
        assert_eq!(fs::read(&marker_path).unwrap(), marker_bytes);
        assert!(!staging_path.exists(), "published staging name remains");

        fs::write(&staging_path, b"replacement bytes\n").expect("create second staged marker");
        let error =
            publish_marker_without_replacement(&marker_directory, staging_name, marker_name)
                .expect_err("existing marker must not be replaced");
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&marker_path).unwrap(), marker_bytes);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn exact_existing_c3_marker_is_synced_before_bootstrap_consumption() {
        let service_id = "org.nagi.dev.task24-identity";
        let directory = TestDirectory::new();
        let marker_directory = File::open(directory.path()).expect("open marker directory");
        let bootstrap_path = directory.path().join(DATA_BOOTSTRAP_MARKER_NAME);
        let c3_marker_name = format!("{DATA_JOURNAL_FILE}{C3_FIRST_PROVISION_SUFFIX}");
        let c3_marker_path = directory.path().join(&c3_marker_name);
        let c3_marker_bytes = c3_first_provision_marker_bytes(service_id).unwrap();

        let mut bootstrap = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&bootstrap_path)
            .expect("create generic bootstrap marker");
        bootstrap
            .write_all(DATA_BOOTSTRAP_MARKER_BYTES)
            .expect("write generic bootstrap marker");
        bootstrap.sync_all().expect("sync generic bootstrap marker");
        drop(bootstrap);

        let mut c3_marker = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&c3_marker_path)
            .expect("create exact C3 marker");
        c3_marker
            .write_all(&c3_marker_bytes)
            .expect("write exact C3 marker");
        c3_marker.sync_all().expect("sync exact C3 marker");
        drop(c3_marker);
        marker_directory
            .sync_all()
            .expect("sync pre-existing marker entries");

        prepare_c3_first_provision_marker(
            &marker_directory,
            service_id,
            C3DataBootstrapMode::DevelopmentPreview,
        )
        .expect("reuse and sync exact existing C3 marker");

        assert!(
            !bootstrap_path.exists(),
            "bootstrap marker was not consumed"
        );
        assert_eq!(fs::read(c3_marker_path).unwrap(), c3_marker_bytes);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn product_data_first_journal_is_genesis_only_and_reopens_without_exit_proof() {
        let service_id = "nagi.identity.fixture.initial";
        let directory = TestDirectory::new();
        assert_eq!(unsafe { libc::geteuid() }, 0, "fixture requires PID-1 root");
        let data = product_boot_volume(&directory);

        let bootstrap = Task24C3DataJournalDirectory::open_product(&data, service_id)
            .expect("begin product Data bootstrap");
        let marker_bytes = product_data_journal_bootstrap_bytes(
            service_id,
            data.verified_filesystem_uuid().unwrap(),
        )
        .unwrap();
        let root_path = directory.path();
        assert_eq!(
            fs::read(root_path.join(PRODUCT_DATA_JOURNAL_BOOTSTRAP_PENDING_NAME)).unwrap(),
            marker_bytes
        );
        assert!(!root_path
            .join(PRODUCT_DATA_JOURNAL_BOOTSTRAP_COMPLETE_NAME)
            .exists());
        let authorization = bootstrap
            .product_first_provision_authorization()
            .expect("only a pending exact product root authorizes genesis");
        let owner = super::super::linux_init_c3_system_service_owner::
            LinuxC3SystemServiceSlotOwner::new_with_product_first_provision(
                service_id,
                bootstrap.journal_path(),
                authorization,
            )
            .expect("create exact product genesis journal");
        assert!(owner
            .latest_durable_normal_exit_scope_snapshot()
            .expect("read genesis history")
            .is_none());
        bootstrap
            .finish_product_bootstrap_after_journal_open()
            .expect("commit initialized root marker after C3 readback");
        assert!(!root_path
            .join(PRODUCT_DATA_JOURNAL_BOOTSTRAP_PENDING_NAME)
            .exists());
        assert_eq!(
            fs::read(root_path.join(PRODUCT_DATA_JOURNAL_BOOTSTRAP_COMPLETE_NAME)).unwrap(),
            marker_bytes
        );
        drop(owner);
        drop(bootstrap);

        let reopened = Task24C3DataJournalDirectory::open_product(&data, service_id)
            .expect("reopen initialized product journal");
        assert!(reopened.product_first_provision_authorization().is_none());
        let open_authorization = reopened
            .product_journal_open_authorization()
            .expect("validated product root authorizes open-only genesis readback");
        assert!(super::super::linux_init_c3_system_service_owner::
            LinuxC3SystemServiceSlotOwner::new_with_journal(
                service_id,
                reopened.journal_path(),
            )
            .is_err(), "generic journal open cannot consume product-root genesis authority");
        let reopened_owner = super::super::linux_init_c3_system_service_owner::
            LinuxC3SystemServiceSlotOwner::new_with_product_journal_open(
                service_id,
                reopened.journal_path(),
                open_authorization,
            )
            .expect("existing product journal is open-only");
        assert!(reopened_owner
            .latest_durable_normal_exit_scope_snapshot()
            .expect("read reopened genesis history")
            .is_none());
    }

    #[test]
    fn development_ab_uses_only_the_selected_journal_and_confirmation_cannot_bootstrap() {
        use super::super::linux_init_c3_system_service_owner::LinuxC3SystemServiceSlotOwner;
        use super::super::linux_mount_prerequisites::development_ab_selection::{
            read_for_system, JournalMode,
        };

        let service_id = "nagi.identity.fixture.initial";
        let directory = TestDirectory::new();
        assert_eq!(unsafe { libc::geteuid() }, 0, "fixture requires PID-1 root");
        let data = product_boot_volume(&directory);
        let a = Task24C3DataJournalDirectory::open_product(&data, service_id).unwrap();
        let (_, signed_snapshots) = data.verified_identity_paths().unwrap();
        fs::create_dir_all(directory.path().join(signed_snapshots)).unwrap();
        let a_marker = directory
            .path()
            .join(PRODUCT_DATA_JOURNAL_BOOTSTRAP_PENDING_NAME);
        let a_marker_before = fs::read(&a_marker).unwrap();

        let digest = "a".repeat(64);
        let select = |mode, attempt| {
            let descriptor = format!(
                "nagi-development-ab 1\nsystem-sha256={digest}\njournal-attempt={attempt}\nmode={mode}\n"
            );
            read_for_system(descriptor.as_bytes(), &digest).unwrap()
        };
        let attempt = "d938c13a-620d-4bf3-9871-56c4c1fa377d";
        let trial = select("trial", attempt);
        let confirmed = select("confirmed", attempt);
        let foreign = select("confirmed", "e938c13a-620d-4bf3-9871-56c4c1fa377d");
        let scope = directory.path().join(trial.directory_name());
        assert!(
            Task24C3DataJournalDirectory::open_development_ab(&data, service_id, &confirmed)
                .is_err()
        );
        assert!(!scope.exists());

        let b =
            Task24C3DataJournalDirectory::open_development_ab(&data, service_id, &trial).unwrap();
        assert_ne!(a.journal_path(), b.journal_path());
        assert!(
            Task24C3DataJournalDirectory::open_development_ab(&data, service_id, &confirmed)
                .is_err()
        );
        let owner = LinuxC3SystemServiceSlotOwner::new_with_product_first_provision(
            service_id,
            b.journal_path(),
            b.product_first_provision_authorization().unwrap(),
        )
        .unwrap();
        b.finish_product_bootstrap_after_journal_open().unwrap();
        assert!(b
            .open_development_c1_store(&JournalMode::Confirmed)
            .is_err());
        let trial_snapshots = scope.join("c1-snapshots");
        assert!(!trial_snapshots.exists());
        drop(b.open_development_c1_store(&JournalMode::Trial).unwrap());
        assert!(trial_snapshots.is_dir());
        assert!(b
            .open_development_c1_store(&JournalMode::Confirmed)
            .is_err());
        assert_eq!(
            fs::read_dir(directory.path().join(signed_snapshots))
                .unwrap()
                .count(),
            0,
            "trial C1 must never open the shared snapshot store",
        );
        drop(owner);
        drop(b);

        let reopened =
            Task24C3DataJournalDirectory::open_development_ab(&data, service_id, &confirmed)
                .unwrap();
        assert!(reopened.product_first_provision_authorization().is_none());
        assert!(reopened
            .open_development_c1_store(&JournalMode::Confirmed)
            .is_err());
        LinuxC3SystemServiceSlotOwner::new_with_product_journal_open(
            service_id,
            reopened.journal_path(),
            reopened.product_journal_open_authorization().unwrap(),
        )
        .unwrap();
        assert!(
            Task24C3DataJournalDirectory::open_development_ab(&data, service_id, &foreign).is_err()
        );
        let foreign_scope = directory.path().join(foreign.directory_name());
        assert!(!foreign_scope.exists());

        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&foreign_scope)
            .unwrap();
        let foreign_journal = foreign_scope.join(DATA_JOURNAL_DIRECTORY);
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&foreign_journal)
            .unwrap();
        for name in [DATA_JOURNAL_FILE, DATA_JOURNAL_LOCK_FILE] {
            fs::copy(
                scope.join(DATA_JOURNAL_DIRECTORY).join(name),
                foreign_journal.join(name),
            )
            .unwrap();
        }
        let foreign_trial = select("trial", "e938c13a-620d-4bf3-9871-56c4c1fa377d");
        assert!(Task24C3DataJournalDirectory::open_development_ab(
            &data,
            service_id,
            &foreign_trial
        )
        .is_err());
        assert!(!foreign_scope
            .join(PRODUCT_DATA_JOURNAL_BOOTSTRAP_PENDING_NAME)
            .exists());
        assert!(!foreign_scope
            .join(PRODUCT_DATA_JOURNAL_BOOTSTRAP_COMPLETE_NAME)
            .exists());
        assert_eq!(fs::read(a_marker).unwrap(), a_marker_before);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn product_bootstrap_rejects_identity_path_overlap_before_persistent_changes() {
        let service_id = "nagi.identity.fixture.path-overlap";
        for (accounts_path, snapshots_path) in [
            (DATA_JOURNAL_DIRECTORY, "identity/snapshots"),
            ("accounts", PRODUCT_DATA_JOURNAL_BOOTSTRAP_PENDING_NAME),
        ] {
            let directory = TestDirectory::new();
            assert_eq!(unsafe { libc::geteuid() }, 0, "fixture requires PID-1 root");
            if accounts_path == "accounts" {
                fs::create_dir(directory.path().join("accounts")).expect("create C1 accounts data");
                fs::write(
                    directory.path().join("accounts/profile.bin"),
                    b"account bytes",
                )
                .expect("write existing C1 account data");
            }
            if snapshots_path == "identity/snapshots" {
                fs::create_dir_all(directory.path().join("identity/snapshots"))
                    .expect("create C1 snapshot data");
                fs::write(
                    directory.path().join("identity/snapshots/snapshot.bin"),
                    b"snapshot bytes",
                )
                .expect("write existing C1 snapshot data");
            }

            let data =
                product_boot_volume_with_identity_paths(&directory, accounts_path, snapshots_path);
            let mut entries_before: Vec<_> = fs::read_dir(directory.path())
                .expect("read Data root before C3 open")
                .map(|entry| entry.expect("read Data root entry").file_name())
                .collect();
            entries_before.sort();

            let error = Task24C3DataJournalDirectory::open_product(&data, service_id)
                .err()
                .expect("overlapping verified C1 and C3 paths must be rejected");
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
            assert!(error
                .to_string()
                .contains("verified C1 account or snapshot path overlaps"));

            let mut entries_after: Vec<_> = fs::read_dir(directory.path())
                .expect("read Data root after rejected C3 open")
                .map(|entry| entry.expect("read Data root entry").file_name())
                .collect();
            entries_after.sort();
            assert_eq!(
                entries_after, entries_before,
                "rejected open changed Data root"
            );
            if accounts_path == "accounts" {
                assert_eq!(
                    fs::read(directory.path().join("accounts/profile.bin")).unwrap(),
                    b"account bytes"
                );
            }
            if snapshots_path == "identity/snapshots" {
                assert_eq!(
                    fs::read(directory.path().join("identity/snapshots/snapshot.bin")).unwrap(),
                    b"snapshot bytes"
                );
            }
            assert!(
                !directory
                    .path()
                    .join(PRODUCT_DATA_JOURNAL_BOOTSTRAP_COMPLETE_NAME)
                    .exists(),
                "rejected open published a completion marker"
            );
            assert!(
                !directory.path().join(DATA_JOURNAL_DIRECTORY).exists(),
                "rejected open created the C3 journal in a C1-selected path"
            );
            assert!(
                !directory
                    .path()
                    .join(PRODUCT_DATA_JOURNAL_BOOTSTRAP_PENDING_NAME)
                    .exists(),
                "rejected open published a pending marker over a C1 path"
            );
            for name in [
                DATA_JOURNAL_FILE,
                DATA_JOURNAL_LOCK_FILE,
                PRODUCT_C3_JOURNAL_STAGING_NAME,
            ] {
                assert!(
                    !directory
                        .path()
                        .join(DATA_JOURNAL_DIRECTORY)
                        .join(name)
                        .exists(),
                    "rejected open wrote C3 journal data"
                );
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn product_data_bootstrap_resumes_after_genesis_marker_consumption() {
        let service_id = "nagi.identity.fixture.resume";
        let directory = TestDirectory::new();
        assert_eq!(unsafe { libc::geteuid() }, 0, "fixture requires PID-1 root");
        let data = product_boot_volume(&directory);

        let interrupted = Task24C3DataJournalDirectory::open_product(&data, service_id)
            .expect("begin first product bootstrap");
        let authorization = interrupted
            .product_first_provision_authorization()
            .expect("first root state provides a one-time authorization");
        let first_owner = super::super::linux_init_c3_system_service_owner::
            LinuxC3SystemServiceSlotOwner::new_with_product_first_provision(
                service_id,
                interrupted.journal_path(),
                authorization,
            )
            .expect("write and read back genesis before simulated interruption");
        // Deliberately omit finish_product_bootstrap_after_journal_open to
        // model interruption after genesis and its inner marker are durable
        // but before the Data-root complete marker is published.
        drop(first_owner);
        drop(interrupted);

        let resumed = Task24C3DataJournalDirectory::open_product(&data, service_id)
            .expect("resume the same selected Data root");
        let authorization = resumed.product_first_provision_authorization();
        let resumed_owner = if let Some(authorization) = authorization {
            super::super::linux_init_c3_system_service_owner::
                LinuxC3SystemServiceSlotOwner::new_with_product_first_provision(
                    service_id,
                    resumed.journal_path(),
                    authorization,
                )
                .expect("resume the exact authorized product genesis stage")
        } else {
            let open_authorization = resumed
                .product_journal_open_authorization()
                .expect("validated pending product root authorizes existing journal open");
            super::super::linux_init_c3_system_service_owner::
                LinuxC3SystemServiceSlotOwner::new_with_product_journal_open(
                    service_id,
                    resumed.journal_path(),
                    open_authorization,
                )
                .expect("reopen the exact durable genesis without exit evidence")
        };
        assert!(resumed_owner
            .latest_durable_normal_exit_scope_snapshot()
            .expect("read resumed history")
            .is_none());
        resumed
            .finish_product_bootstrap_after_journal_open()
            .expect("finish root marker after exact journal readback");
        assert!(directory
            .path()
            .join(PRODUCT_DATA_JOURNAL_BOOTSTRAP_COMPLETE_NAME)
            .exists());
        drop(resumed_owner);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn product_data_bootstrap_rewrites_only_its_partial_genesis_stage() {
        let service_id = "nagi.identity.fixture.stage";
        let directory = TestDirectory::new();
        assert_eq!(unsafe { libc::geteuid() }, 0, "fixture requires PID-1 root");
        let data = product_boot_volume(&directory);
        let bootstrap = Task24C3DataJournalDirectory::open_product(&data, service_id)
            .expect("begin product bootstrap");
        let journal_directory = bootstrap.journal_path().parent().unwrap();
        let lock_path = journal_directory.join(DATA_JOURNAL_LOCK_FILE);
        let lock = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(lock_path)
            .expect("persist first lock entry");
        lock.sync_all().unwrap();
        let staging_path = journal_directory.join(PRODUCT_C3_JOURNAL_STAGING_NAME);
        let mut staged = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&staging_path)
            .expect("create private partial task-owned staging journal");
        staged
            .write_all(b"interrupted genesis bytes")
            .expect("write partial task-owned staging journal");
        staged
            .sync_all()
            .expect("sync partial task-owned staging journal");
        drop(staged);
        File::open(journal_directory).unwrap().sync_all().unwrap();
        drop(lock);
        let authorization = bootstrap.product_first_provision_authorization().unwrap();
        let owner = super::super::linux_init_c3_system_service_owner::
            LinuxC3SystemServiceSlotOwner::new_with_product_first_provision(
                service_id,
                bootstrap.journal_path(),
                authorization,
            )
            .expect("resume only the pending product genesis stage");
        assert!(owner
            .latest_durable_normal_exit_scope_snapshot()
            .unwrap()
            .is_none());
        assert!(!staging_path.exists());
        bootstrap
            .finish_product_bootstrap_after_journal_open()
            .expect("publish complete after exact journal validation");
        drop(owner);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn product_data_existing_journal_stays_open_only_and_resumes_complete_marker() {
        let service_id = "nagi.identity.fixture.existing";
        let directory = TestDirectory::new();
        assert_eq!(unsafe { libc::geteuid() }, 0, "fixture requires PID-1 root");
        let journal_directory = directory.path().join(DATA_JOURNAL_DIRECTORY);
        fs::create_dir(&journal_directory).expect("create existing journal directory");
        fs::set_permissions(&journal_directory, fs::Permissions::from_mode(0o700))
            .expect("set private journal directory mode");
        let journal_path = journal_directory.join(DATA_JOURNAL_FILE);
        super::super::linux_init_c3_slot_journal::C3SlotJournal::create(&journal_path, service_id)
            .expect("seed a pre-existing, valid C3 journal without product markers");
        drop(
            super::super::linux_init_c3_slot_journal::C3SlotJournal::open(
                &journal_path,
                service_id,
            )
            .expect("verify seeded journal"),
        );

        let data = product_boot_volume(&directory);
        let bootstrap = Task24C3DataJournalDirectory::open_product(&data, service_id)
            .expect("open existing product journal without first-provision state");
        assert!(bootstrap.product_first_provision_authorization().is_none());
        let open_authorization = bootstrap
            .product_journal_open_authorization()
            .expect("selected product root authorizes existing journal open");
        let owner = super::super::linux_init_c3_system_service_owner::
            LinuxC3SystemServiceSlotOwner::new_with_product_journal_open(
                service_id,
                bootstrap.journal_path(),
                open_authorization,
            )
            .expect("existing journal uses the verified product-root open-only path");

        let marker_bytes = product_data_journal_bootstrap_bytes(
            service_id,
            data.verified_filesystem_uuid().unwrap(),
        )
        .unwrap();
        let staged_complete = directory
            .path()
            .join(PRODUCT_DATA_JOURNAL_BOOTSTRAP_COMPLETE_STAGING_NAME);
        let mut staged = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&staged_complete)
            .expect("simulate interruption while publishing completion marker");
        staged
            .write_all(b"partial completion marker")
            .expect("write interrupted completion marker stage");
        staged.sync_all().expect("sync interrupted marker stage");
        drop(staged);
        File::open(directory.path())
            .unwrap()
            .sync_all()
            .expect("sync interrupted completion marker entry");
        drop(owner);
        drop(bootstrap);

        let resumed = Task24C3DataJournalDirectory::open_product(&data, service_id)
            .expect("reopen selected Data after interrupted completion marker");
        assert!(resumed.product_first_provision_authorization().is_none());
        let open_authorization = resumed
            .product_journal_open_authorization()
            .expect("selected product root authorizes exact journal readback");
        let resumed_owner = super::super::linux_init_c3_system_service_owner::
            LinuxC3SystemServiceSlotOwner::new_with_product_journal_open(
                service_id,
                resumed.journal_path(),
                open_authorization,
            )
            .expect("revalidate existing journal before completing root marker");
        resumed
            .finish_product_bootstrap_after_journal_open()
            .expect("rewrite only the partial completion stage after C3 readback");
        assert!(!staged_complete.exists());
        assert_eq!(
            fs::read(
                directory
                    .path()
                    .join(PRODUCT_DATA_JOURNAL_BOOTSTRAP_COMPLETE_NAME)
            )
            .unwrap(),
            marker_bytes
        );
        assert!(resumed_owner
            .latest_durable_normal_exit_scope_snapshot()
            .expect("read existing journal history")
            .is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn product_data_bootstrap_rejects_markers_from_another_service_or_data_root() {
        let service_id = "nagi.identity.fixture.reject";
        let wrong_uuid = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
        for (marker_service_id, marker_uuid) in [
            ("nagi.identity.fixture.other", None),
            (service_id, Some(wrong_uuid)),
        ] {
            let directory = TestDirectory::new();
            assert_eq!(unsafe { libc::geteuid() }, 0, "fixture requires PID-1 root");
            let data = product_boot_volume(&directory);
            let marker_uuid = marker_uuid.unwrap_or(data.verified_filesystem_uuid().unwrap());
            let marker_bytes =
                product_data_journal_bootstrap_bytes(marker_service_id, marker_uuid).unwrap();
            let marker_path = directory
                .path()
                .join(PRODUCT_DATA_JOURNAL_BOOTSTRAP_PENDING_NAME);
            let mut marker = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&marker_path)
                .expect("create mismatched product bootstrap marker");
            marker
                .write_all(&marker_bytes)
                .expect("write mismatched product bootstrap marker");
            marker
                .sync_all()
                .expect("sync mismatched product bootstrap marker");
            drop(marker);
            File::open(directory.path())
                .unwrap()
                .sync_all()
                .expect("sync mismatched marker entry");

            let error = Task24C3DataJournalDirectory::open_product(&data, service_id)
                .err()
                .expect("service or selected Data mismatch must fail closed");
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
            assert!(!directory.path().join(DATA_JOURNAL_DIRECTORY).exists());
            assert_eq!(fs::read(marker_path).unwrap(), marker_bytes);
        }
    }

    #[cfg(target_os = "linux")]
    fn product_boot_volume(
        directory: &TestDirectory,
    ) -> crate::profile_volume_notes_owner::BootVolumeInput {
        crate::profile_volume_notes_owner::BootVolumeInput::from_verified_data_root(
            crate::VerifiedDataRoot::test_fixture(
                File::open(directory.path()).expect("open verified fixture Data root"),
            )
            .expect("create opaque verified-root fixture"),
        )
    }

    #[cfg(target_os = "linux")]
    fn product_boot_volume_with_identity_paths(
        directory: &TestDirectory,
        accounts_path: &str,
        snapshots_path: &str,
    ) -> crate::profile_volume_notes_owner::BootVolumeInput {
        crate::profile_volume_notes_owner::BootVolumeInput::from_verified_data_root(
            crate::VerifiedDataRoot::test_fixture_with_identity_paths(
                File::open(directory.path()).expect("open verified fixture Data root"),
                accounts_path,
                snapshots_path,
            )
            .expect("create verified-root identity-path fixture"),
        )
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn release_rejection_preserves_development_bootstrap_marker() {
        let service_id = "org.nagi.dev.task24-identity";
        let directory = TestDirectory::new();
        let marker_directory = File::open(directory.path()).expect("open marker directory");
        let bootstrap_path = directory.path().join(DATA_BOOTSTRAP_MARKER_NAME);
        let c3_marker_name = format!("{DATA_JOURNAL_FILE}{C3_FIRST_PROVISION_SUFFIX}");
        let c3_marker_path = directory.path().join(&c3_marker_name);

        let mut bootstrap = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&bootstrap_path)
            .expect("create generic development bootstrap marker");
        bootstrap
            .write_all(DATA_BOOTSTRAP_MARKER_BYTES)
            .expect("write generic development bootstrap marker");
        bootstrap.sync_all().expect("sync generic bootstrap marker");
        drop(bootstrap);
        marker_directory
            .sync_all()
            .expect("sync development marker entry");

        let error = prepare_c3_first_provision_marker(
            &marker_directory,
            service_id,
            C3DataBootstrapMode::Release,
        )
        .expect_err("release must reject a development bootstrap marker");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);

        let mut names = fs::read_dir(directory.path())
            .expect("read marker directory after release rejection")
            .map(|entry| entry.expect("read marker entry").file_name())
            .collect::<Vec<_>>();
        names.sort();
        assert_eq!(
            names,
            vec![std::ffi::OsString::from(DATA_BOOTSTRAP_MARKER_NAME)]
        );
        assert_eq!(
            fs::read(&bootstrap_path).expect("read preserved bootstrap marker"),
            DATA_BOOTSTRAP_MARKER_BYTES,
        );
        assert!(!c3_marker_path.exists(), "release created a C3 marker");
        assert!(
            !directory.path().join(DATA_JOURNAL_FILE).exists(),
            "release created a C3 journal"
        );
        assert!(
            !directory
                .path()
                .join(format!("{DATA_JOURNAL_FILE}{C3_LOCK_SUFFIX}"))
                .exists(),
            "release created a C3 journal lock"
        );
    }

    fn run_fifo_marker_checks(directory: &Path) {
        let names = [
            DATA_BOOTSTRAP_MARKER_NAME,
            "system-service-slot.v1.first-provision",
        ];
        for name in names {
            let fifo_path = directory.join(name);
            let fifo_cstring =
                CString::new(fifo_path.as_os_str().as_bytes()).expect("FIFO path has no NUL bytes");
            assert_eq!(
                unsafe { libc::mkfifo(fifo_cstring.as_ptr(), 0o600) },
                0,
                "create FIFO marker",
            );
            let marker_directory = File::open(directory).expect("open test directory");
            let error = open_private_marker(&marker_directory, name)
                .expect_err("FIFO bootstrap marker must be rejected");
            assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
            drop(marker_directory);
            fs::remove_file(fifo_path).expect("remove FIFO marker");
        }
    }

    fn wait_for_fifo_test_child(child: &mut Child) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = child.try_wait().expect("poll FIFO marker child") {
                assert!(status.success(), "FIFO marker child failed: {status}");
                return;
            }
            if Instant::now() >= deadline {
                // A broken blocking open is isolated to this child. Kill and
                // poll for its reap without allowing cleanup to hang the
                // parent test process.
                let kill_result = child.kill();
                let reap_deadline = Instant::now() + Duration::from_secs(1);
                loop {
                    match child.try_wait() {
                        Ok(Some(status)) => panic!(
                            "FIFO marker child exceeded 5-second deadline; kill={kill_result:?}, child reaped with {status}"
                        ),
                        Ok(None) if Instant::now() < reap_deadline => {
                            thread::sleep(Duration::from_millis(10));
                        }
                        Ok(None) => panic!(
                            "FIFO marker child exceeded 5-second deadline; kill={kill_result:?}, child reap unconfirmed after 1-second deadline"
                        ),
                        Err(error) => panic!(
                            "FIFO marker child exceeded 5-second deadline; kill={kill_result:?}, child reap failed: {error}"
                        ),
                    }
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}
