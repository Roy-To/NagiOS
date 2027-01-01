#[cfg(unix)]
#[path = "registered_worker.rs"]
mod registered_worker;

use crate::store::MAX_SNAPSHOT_BYTES;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::thread;

#[cfg(target_os = "linux")]
use std::fs::{self, File};
#[cfg(target_os = "linux")]
use std::os::unix::fs::DirBuilderExt;
#[cfg(target_os = "linux")]
use std::path::PathBuf;

use nagi_identity_session::{
    decode_snapshot_with_migration, resolve_capability_principal, AuthenticatedInteractiveCaller,
    AuthenticatedProvisioningCaller, AuthenticatedSystemServicePrincipal, AuthorizationFailure,
    AuthorizationRequest, CallerContextId, CapabilityPrincipalAdapter, Clock,
    CurrentIdentityResolver, DenyCapabilityPrincipalAdapter, EndSessionResult, GuestCleanupFailure,
    GuestProfileCleaner, IdSourceFailure, IdentityAccessContext, IdentityAction,
    IdentityAuthorizer, IdentityError, IdentityIdSource, IdentityProvider, IdentityService,
    IdentitySnapshot, IdentitySnapshotMigrator, IdentitySnapshotStore, InMemorySnapshotStore,
    LiveStatus, LocalUserMetadata, MigrationFailure, NoIdentitySnapshotMigrator,
    NoopIdentityEventSink, PrincipalId, PrincipalMappingFailure, ProfileId, ProfileMetadata,
    ProfileRootAuthorizer, ProfileStorageBackend, ProviderLookupFailure, ProviderSubjectRef,
    RecoverySource, ResolutionError, ResolvedIdentity, SessionId, SnapshotStoreError,
    SnapshotStoreState, SnapshotVersion, StorageRootFailure, StoredSnapshot, TrustedCallerContext,
    TryClockError, TryLiveError, UnixMillis, UserId, UserStorageRootAdapter,
};
use nagi_model::{AppSessionId, ExecutionInstanceId, ObjectId, SurfaceId};

#[cfg(target_os = "linux")]
use nagi_identity_session::LinuxIdentitySnapshotStore;

#[derive(Clone)]
pub(crate) struct TestCaller {
    principal: PrincipalId,
    context: CallerContextId,
}

impl TestCaller {
    pub(crate) fn new(context: &str) -> Self {
        Self::with_principal(context, "system.identity-test")
    }

    fn with_principal(context: &str, principal: &str) -> Self {
        Self {
            principal: PrincipalId::new(principal).unwrap(),
            context: CallerContextId::new(format!("caller_{context}")).unwrap(),
        }
    }
}

impl TrustedCallerContext for TestCaller {
    fn principal_id(&self) -> &PrincipalId {
        &self.principal
    }

    fn context_id(&self) -> &CallerContextId {
        &self.context
    }
}

impl AuthenticatedInteractiveCaller for TestCaller {}
impl AuthenticatedProvisioningCaller for TestCaller {}
impl AuthenticatedSystemServicePrincipal for TestCaller {}
impl nagi_identity_session::caller_proof_seal::Interactive for TestCaller {}
impl nagi_identity_session::caller_proof_seal::SystemService for TestCaller {}
impl nagi_identity_session::caller_proof_seal::Provisioning for TestCaller {}

struct ProvisioningOnlyCaller {
    principal: PrincipalId,
    context: CallerContextId,
}

impl ProvisioningOnlyCaller {
    fn new() -> Self {
        Self {
            principal: PrincipalId::new("system.identity-provisioner-test").unwrap(),
            context: CallerContextId::new("caller_provisioner_test").unwrap(),
        }
    }
}

impl TrustedCallerContext for ProvisioningOnlyCaller {
    fn principal_id(&self) -> &PrincipalId {
        &self.principal
    }

    fn context_id(&self) -> &CallerContextId {
        &self.context
    }
}

impl AuthenticatedProvisioningCaller for ProvisioningOnlyCaller {}
impl nagi_identity_session::caller_proof_seal::Provisioning for ProvisioningOnlyCaller {}

#[derive(Clone, Default)]
struct SharedStore(Arc<Mutex<StoreState>>);

#[derive(Clone, Copy, PartialEq)]
enum CommitFault {
    BeforeRename,
    DirectorySync,
}

#[derive(Default)]
struct StoreState {
    current: Option<StoredSnapshot>,
    last_good: Option<StoredSnapshot>,
    high_water_version: Option<SnapshotVersion>,
    next_commit_fault: Option<CommitFault>,
    fail_reads: bool,
    read_barrier: Option<Arc<std::sync::Barrier>>,
}

impl SharedStore {
    fn fail_next_commit(&self) {
        self.0.lock().unwrap().next_commit_fault = Some(CommitFault::BeforeRename);
    }

    fn corrupt_current(&self, bytes: Vec<u8>) {
        let mut state = self.0.lock().unwrap();
        let version = state
            .high_water_version
            .or_else(|| state.current.as_ref().map(|snapshot| snapshot.version))
            .unwrap_or(SnapshotVersion::new(1));
        state.high_water_version = Some(version);
        state.current = Some(StoredSnapshot { bytes, version });
    }

    fn current(&self) -> Option<Vec<u8>> {
        self.0
            .lock()
            .unwrap()
            .current
            .as_ref()
            .map(|snapshot| snapshot.bytes.clone())
    }

    fn current_version(&self) -> Option<SnapshotVersion> {
        self.0
            .lock()
            .unwrap()
            .current
            .as_ref()
            .map(|snapshot| snapshot.version)
    }

    fn last_good_version(&self) -> Option<SnapshotVersion> {
        self.0
            .lock()
            .unwrap()
            .last_good
            .as_ref()
            .map(|snapshot| snapshot.version)
    }

    fn lose_current(&self) {
        self.0.lock().unwrap().current = None;
    }
}

impl IdentitySnapshotStore for SharedStore {
    fn current_snapshot_reader(&self) -> Option<nagi_identity_session::CurrentSnapshotReader> {
        let store = self.clone();
        Some(Arc::new(move || store.load_current()))
    }

    fn load_current_state(&self) -> Result<SnapshotStoreState, SnapshotStoreError> {
        let state = self.0.lock().unwrap();
        if state.fail_reads {
            return Err(SnapshotStoreError::Unavailable);
        }
        let observation = SnapshotStoreState {
            current: state.current.clone(),
            high_water_version: state.high_water_version,
        };
        let barrier = state.read_barrier.clone();
        drop(state);
        if let Some(barrier) = barrier {
            barrier.wait();
        }
        Ok(observation)
    }

    fn load_current(&self) -> Result<Option<StoredSnapshot>, SnapshotStoreError> {
        let state = self.0.lock().unwrap();
        if state.fail_reads {
            return Err(SnapshotStoreError::Unavailable);
        }
        let current = state.current.clone();
        let barrier = state.read_barrier.clone();
        drop(state);
        if let Some(barrier) = barrier {
            barrier.wait();
        }
        Ok(current)
    }

    fn load_last_known_good(&self) -> Result<Option<StoredSnapshot>, SnapshotStoreError> {
        Ok(self.0.lock().unwrap().last_good.clone())
    }

    // This contract fake intentionally has no recovery journal. It reports
    // its explicit test state as empty; production stores retain the trait's
    // fail-closed default unless they implement the durable journal contract.
    fn recovery_quarantined(&self) -> Result<bool, SnapshotStoreError> {
        Ok(false)
    }

    fn recovery_operation_active(&self) -> Result<bool, SnapshotStoreError> {
        Ok(false)
    }

    fn commit_atomic(
        &mut self,
        expected_version: Option<SnapshotVersion>,
        bytes: &[u8],
    ) -> Result<SnapshotVersion, SnapshotStoreError> {
        if bytes.len() > MAX_SNAPSHOT_BYTES {
            return Err(SnapshotStoreError::Unavailable);
        }
        IdentitySnapshot::from_json(bytes).map_err(|_| SnapshotStoreError::Unavailable)?;
        let mut state = self.0.lock().unwrap();
        let fault = state.next_commit_fault.take();
        if fault == Some(CommitFault::BeforeRename) {
            return Err(SnapshotStoreError::Unavailable);
        }
        if state.high_water_version != expected_version {
            return Err(SnapshotStoreError::Conflict);
        }
        let next_version = SnapshotVersion::new(match expected_version {
            Some(version) => version
                .get()
                .checked_add(1)
                .ok_or(SnapshotStoreError::Unavailable)?,
            None => 1,
        });
        if let Some(current) = &state.current {
            if IdentitySnapshot::from_json(&current.bytes).is_ok() {
                state.last_good = Some(current.clone());
            }
        }
        state.current = Some(StoredSnapshot {
            bytes: bytes.to_vec(),
            version: next_version,
        });
        state.high_water_version = Some(next_version);
        // A renamed snapshot can already be visible when directory fsync fails.
        if fault == Some(CommitFault::DirectorySync) {
            return Err(SnapshotStoreError::Unavailable);
        }
        Ok(next_version)
    }
}

#[derive(Clone)]
pub(crate) struct TestClock(Arc<AtomicU64>);

impl TestClock {
    pub(crate) fn at(now: u64) -> Self {
        Self(Arc::new(AtomicU64::new(now)))
    }

    fn set(&self, now: u64) {
        self.0.store(now, Ordering::SeqCst);
    }
}

impl Clock for TestClock {
    fn now(&self) -> UnixMillis {
        UnixMillis::new(self.0.load(Ordering::SeqCst))
    }

    fn try_now(&self) -> Result<UnixMillis, TryClockError> {
        Ok(self.now())
    }
}

#[derive(Clone)]
struct TryClock {
    now: Arc<AtomicU64>,
    failure: Arc<AtomicU64>,
}

impl TryClock {
    fn set_failure(&self, failure: Option<TryClockError>) {
        let value = match failure {
            None => 0,
            Some(TryClockError::Busy) => 1,
            Some(TryClockError::Unavailable) => 2,
            Some(TryClockError::Unsupported) => 3,
        };
        self.failure.store(value, Ordering::SeqCst);
    }
}

impl Clock for TryClock {
    fn now(&self) -> UnixMillis {
        UnixMillis::new(self.now.load(Ordering::SeqCst))
    }

    fn try_now(&self) -> Result<UnixMillis, TryClockError> {
        match self.failure.load(Ordering::SeqCst) {
            1 => return Err(TryClockError::Busy),
            2 => return Err(TryClockError::Unavailable),
            3 => return Err(TryClockError::Unsupported),
            _ => {}
        }
        Ok(self.now())
    }
}

#[derive(Default)]
pub(crate) struct TestIds {
    user: u64,
    profile: u64,
    session: u64,
    fail: bool,
}

impl IdentityIdSource for TestIds {
    fn next_user_id(&mut self) -> Result<UserId, IdSourceFailure> {
        if self.fail {
            return Err(IdSourceFailure::Unavailable);
        }
        self.user += 1;
        UserId::new(self.user).map_err(|_| IdSourceFailure::Unavailable)
    }

    fn next_profile_id(&mut self) -> Result<ProfileId, IdSourceFailure> {
        if self.fail {
            return Err(IdSourceFailure::Unavailable);
        }
        self.profile += 1;
        ProfileId::new(format!("profile_p{}", self.profile))
            .map_err(|_| IdSourceFailure::Unavailable)
    }

    fn next_session_id(&mut self) -> Result<SessionId, IdSourceFailure> {
        if self.fail {
            return Err(IdSourceFailure::Unavailable);
        }
        self.session += 1;
        SessionId::new(format!("session_s{}", self.session))
            .map_err(|_| IdSourceFailure::Unavailable)
    }
}

#[derive(Default)]
pub(crate) struct TestAuthorizer {
    denied: Option<IdentityAction>,
    unavailable: Option<IdentityAction>,
    deny_once: Option<IdentityAction>,
    fail_commit_on_denial: Option<(IdentityAction, SharedStore)>,
}

impl IdentityAuthorizer for TestAuthorizer {
    fn authorize(&mut self, request: &AuthorizationRequest) -> Result<(), AuthorizationFailure> {
        if self.deny_once == Some(request.action) {
            self.deny_once = None;
            if let Some((action, store)) = self.fail_commit_on_denial.take() {
                if action == request.action {
                    store.fail_next_commit();
                }
            }
            return Err(AuthorizationFailure::Denied);
        }
        if self.unavailable == Some(request.action) {
            return Err(AuthorizationFailure::Unavailable);
        }
        if self.denied == Some(request.action) {
            return Err(AuthorizationFailure::Denied);
        }
        Ok(())
    }
}

#[derive(Clone, Default)]
pub(crate) struct TestCleaner {
    attempts: Arc<Mutex<Vec<ProfileId>>>,
    cleaned: Arc<Mutex<Vec<ProfileId>>>,
    fail: Arc<std::sync::atomic::AtomicBool>,
}

impl GuestProfileCleaner for TestCleaner {
    fn cleanup_guest_profile(&mut self, profile_id: &ProfileId) -> Result<(), GuestCleanupFailure> {
        self.attempts.lock().unwrap().push(profile_id.clone());
        if self.fail.load(Ordering::SeqCst) {
            return Err(GuestCleanupFailure::Unavailable);
        }
        self.cleaned.lock().unwrap().push(profile_id.clone());
        Ok(())
    }
}

type TestService = IdentityService<
    SharedStore,
    TestIds,
    TestClock,
    TestAuthorizer,
    TestCleaner,
    NoopIdentityEventSink,
>;

fn new_service(store: SharedStore, cleaner: TestCleaner) -> (TestService, TestClock) {
    new_service_with_authorizer(store, cleaner, TestAuthorizer::default())
}

fn new_service_with_authorizer(
    store: SharedStore,
    cleaner: TestCleaner,
    authorizer: TestAuthorizer,
) -> (TestService, TestClock) {
    let clock = TestClock(Arc::new(AtomicU64::new(100)));
    let service = IdentityService::new(
        store,
        TestIds::default(),
        clock.clone(),
        authorizer,
        cleaner,
        NoopIdentityEventSink,
    );
    (service, clock)
}

fn new_service_with_ids(
    store: SharedStore,
    cleaner: TestCleaner,
    ids: TestIds,
) -> (TestService, TestClock) {
    let clock = TestClock(Arc::new(AtomicU64::new(100)));
    let service = IdentityService::new(
        store,
        ids,
        clock.clone(),
        TestAuthorizer::default(),
        cleaner,
        NoopIdentityEventSink,
    );
    (service, clock)
}

#[cfg(target_os = "linux")]
pub(crate) struct DurableTestDirectory(PathBuf);

#[cfg(target_os = "linux")]
impl DurableTestDirectory {
    pub(crate) fn new() -> Self {
        static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(1);
        let sequence = NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "nagi-c1-contract-store-{}-{sequence}",
            std::process::id()
        ));
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700).create(&path).unwrap();
        Self(path)
    }

    pub(crate) fn open(&self) -> File {
        File::open(&self.0).unwrap()
    }
}

#[cfg(target_os = "linux")]
impl Drop for DurableTestDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn metadata(name: &str) -> (LocalUserMetadata, ProfileMetadata) {
    (
        LocalUserMetadata::new(name).unwrap(),
        ProfileMetadata::new(name, Some("en-US".to_owned())).unwrap(),
    )
}

fn recover(service: &mut TestService, caller: &TestCaller) {
    service.recover(caller).unwrap();
}

#[test]
fn provisioning_proof_creates_users_and_profiles_without_an_interactive_session() {
    let mut service = new_service(SharedStore::default(), TestCleaner::default()).0;
    let recovery_caller = TestCaller::new("provisioning-proof-recovery");
    recover(&mut service, &recovery_caller);
    let provisioner = ProvisioningOnlyCaller::new();
    let (user, first_profile) = service
        .create_local_user(&provisioner, metadata("User").0, metadata("Home").1)
        .unwrap();
    let second_profile = service
        .create_profile(
            &provisioner,
            user,
            ProfileMetadata::new("Work", Some("en-US".to_owned())).unwrap(),
        )
        .unwrap();
    assert_ne!(first_profile, second_profile);
    assert!(service.snapshot().sessions.is_empty());
}

struct AllowProfileRoot;

impl ProfileRootAuthorizer for AllowProfileRoot {
    fn authorize_profile_root(
        &mut self,
        _caller: &dyn TrustedCallerContext,
        _identity: &ResolvedIdentity,
        _requested_profile: &ProfileId,
    ) -> Result<(), StorageRootFailure> {
        Ok(())
    }
}

struct DenyProfileRoot;

impl ProfileRootAuthorizer for DenyProfileRoot {
    fn authorize_profile_root(
        &mut self,
        _caller: &dyn TrustedCallerContext,
        _identity: &ResolvedIdentity,
        _requested_profile: &ProfileId,
    ) -> Result<(), StorageRootFailure> {
        Err(StorageRootFailure::Denied)
    }
}

#[derive(Clone, Debug)]
struct MemoryRoot(ProfileId);

#[derive(Clone, Default)]
struct MemoryProfileStorage {
    data: HashMap<(ProfileId, u64), Vec<u8>>,
    opens: Arc<AtomicUsize>,
}

impl ProfileStorageBackend for MemoryProfileStorage {
    type Root = MemoryRoot;

    fn open_profile_root(
        &mut self,
        _user_id: Option<UserId>,
        profile_id: &ProfileId,
    ) -> Result<Self::Root, StorageRootFailure> {
        self.opens.fetch_add(1, Ordering::SeqCst);
        Ok(MemoryRoot(profile_id.clone()))
    }

    fn read_object(
        &mut self,
        root: &Self::Root,
        object_id: ObjectId,
    ) -> Result<Vec<u8>, StorageRootFailure> {
        self.data
            .get(&(root.0.clone(), object_id.0))
            .cloned()
            .ok_or(StorageRootFailure::Unavailable)
    }

    fn write_object(
        &mut self,
        root: &Self::Root,
        object_id: ObjectId,
        data: &[u8],
    ) -> Result<(), StorageRootFailure> {
        self.data
            .insert((root.0.clone(), object_id.0), data.to_vec());
        Ok(())
    }
}

struct FakePrincipalAdapter(Result<PrincipalId, PrincipalMappingFailure>);

impl CapabilityPrincipalAdapter for FakePrincipalAdapter {
    fn principal_for(
        &self,
        identity: &ResolvedIdentity,
    ) -> Result<PrincipalId, PrincipalMappingFailure> {
        if !identity.is_live() {
            return Err(PrincipalMappingFailure::StaleSession);
        }
        self.0.clone()
    }
}

#[test]
fn identity_ids_are_validated_and_remain_distinct_from_app_runtime_ids() {
    assert!(UserId::new(0).is_err());
    assert!(ProfileId::new("session_s1").is_err());
    assert!(SessionId::new("profile_p1").is_err());
    assert!(SessionId::new("session_é").is_err());
    assert!(PrincipalId::new("Owner:Root").is_err());

    let user = UserId::new(7).unwrap();
    assert_eq!(UserId::from_model(user.to_model()).unwrap(), user);
    let app_session = AppSessionId(7);
    let execution = ExecutionInstanceId(7);
    let surface = SurfaceId(7);
    assert_eq!(app_session.0, execution.0);
    assert_eq!(execution.0, surface.0);
    // The equal payloads above remain different Rust types and cannot be
    // passed to APIs taking UserId, ProfileId, or SessionId.
    assert_eq!(user.get(), 7);
}

#[test]
fn offline_local_user_can_own_multiple_profiles_and_login_logout_is_idempotent() {
    let store = SharedStore::default();
    let (mut service, _) = new_service(store, TestCleaner::default());
    let caller = TestCaller::new("desktop");
    recover(&mut service, &caller);
    let (user_id, profile_a) = service
        .create_local_user(&caller, metadata("Nagi User").0, metadata("Home").1)
        .unwrap();
    let profile_b = service
        .create_profile(
            &caller,
            user_id,
            ProfileMetadata::new("Work", Some("ja-JP".into())).unwrap(),
        )
        .unwrap();
    assert_ne!(profile_a, profile_b);

    let session_id = service
        .login_local(
            &caller,
            user_id,
            profile_a.clone(),
            None,
            nagi_identity_session::IdempotencyKey::new("login-1").unwrap(),
        )
        .unwrap();
    let identity = service.resolve_current_identity(&caller).unwrap();
    assert_eq!(identity.user_id(), Some(user_id));
    assert_eq!(identity.profile_id(), &profile_a);
    assert_eq!(identity.session_id(), &session_id);

    assert_eq!(
        service.end_session(&caller, &session_id).unwrap(),
        EndSessionResult::Ended
    );
    assert!(!identity.is_live());
    assert_eq!(
        service.end_session(&caller, &session_id).unwrap(),
        EndSessionResult::AlreadyEnded
    );
    assert_eq!(
        service
            .login_local(
                &caller,
                user_id,
                profile_a,
                None,
                nagi_identity_session::IdempotencyKey::new("login-1").unwrap(),
            )
            .unwrap(),
        session_id
    );
    assert_eq!(
        service.resolve_current_identity(&caller).unwrap_err(),
        ResolutionError::Ended
    );
}

#[test]
fn ten_thousand_logouts_keep_the_snapshot_below_the_linux_limit() {
    let store = SharedStore::default();
    let (mut service, clock) = new_service(store.clone(), TestCleaner::default());
    let caller = TestCaller::new("session-retention");
    recover(&mut service, &caller);
    let (user_id, profile_id) = service
        .create_local_user(&caller, metadata("Owner").0, metadata("Home").1)
        .unwrap();
    let login = |service: &mut TestService, sequence: usize| {
        service
            .login_local(
                &caller,
                user_id,
                profile_id.clone(),
                None,
                nagi_identity_session::IdempotencyKey::new(format!("login-{sequence}")).unwrap(),
            )
            .unwrap()
    };

    for sequence in 0..10_000 {
        let session = login(&mut service, sequence);
        assert_eq!(
            service.end_session(&caller, &session),
            Ok(EndSessionResult::Ended)
        );
    }

    assert!(store.current().unwrap().len() < MAX_SNAPSHOT_BYTES);
    let last = service
        .snapshot()
        .sessions
        .last()
        .unwrap()
        .session_id
        .clone();
    assert_eq!(login(&mut service, 9_999), last);
    let fresh = login(&mut service, 10_000);
    assert_ne!(fresh, last);
    assert_eq!(
        service.end_session(&caller, &fresh),
        Ok(EndSessionResult::Ended)
    );
    clock.set(clock.now().get() + 5 * 60 * 1_000);
    let next = login(&mut service, 9_999);
    assert_ne!(next, last);
    assert_eq!(
        service
            .resolve_current_identity(&caller)
            .unwrap()
            .session_id(),
        &next
    );
    assert!(store.current().unwrap().len() < MAX_SNAPSHOT_BYTES);
}

#[test]
fn guest_cleanup_only_targets_its_ephemeral_profile() {
    let cleaner = TestCleaner::default();
    let cleaned = cleaner.cleaned.clone();
    let cleanup_fails = cleaner.fail.clone();
    let store = SharedStore::default();
    let (mut service, _) = new_service(store, cleaner);
    let local_caller = TestCaller::new("local");
    let guest_caller = TestCaller::new("guest");
    recover(&mut service, &local_caller);
    let (user_id, persistent_profile) = service
        .create_local_user(&local_caller, metadata("Owner").0, metadata("Main").1)
        .unwrap();
    let guest_session = service
        .create_guest_session(
            &guest_caller,
            None,
            nagi_identity_session::IdempotencyKey::new("guest-1").unwrap(),
        )
        .unwrap();
    assert_eq!(
        service
            .create_guest_session(
                &guest_caller,
                None,
                nagi_identity_session::IdempotencyKey::new("guest-1").unwrap(),
            )
            .unwrap(),
        guest_session
    );
    let guest_profile = service
        .snapshot()
        .sessions
        .iter()
        .find(|session| session.session_id == guest_session)
        .unwrap()
        .profile_id
        .clone();
    assert_ne!(persistent_profile, guest_profile);

    cleanup_fails.store(true, Ordering::SeqCst);
    assert_eq!(
        service.end_session(&guest_caller, &guest_session).unwrap(),
        EndSessionResult::GuestCleanupPending
    );
    cleanup_fails.store(false, Ordering::SeqCst);
    assert_eq!(
        service.end_session(&guest_caller, &guest_session).unwrap(),
        EndSessionResult::Ended
    );
    assert_eq!(*cleaned.lock().unwrap(), vec![guest_profile.clone()]);
    assert!(service.snapshot().profiles.iter().any(|profile| {
        profile.profile_id == persistent_profile && profile.owner_user_id == Some(user_id)
    }));
    assert!(!service
        .snapshot()
        .profiles
        .iter()
        .any(|profile| profile.profile_id == guest_profile));
}

#[test]
fn restart_retries_guest_cleanup_without_restoring_session_authority() {
    use nagi_identity_session::{GuestCleanupStatus, SessionEndReason, SessionLifecycle};

    let store = SharedStore::default();
    let cleaner = TestCleaner::default();
    let caller = TestCaller::new("guest-restart");
    let (mut service, _) = new_service(store.clone(), cleaner.clone());
    recover(&mut service, &caller);
    let (user_id, persistent_profile) = service
        .create_local_user(&caller, metadata("Owner").0, metadata("Home").1)
        .unwrap();
    let guest = service
        .create_guest_session(
            &caller,
            None,
            nagi_identity_session::IdempotencyKey::new("guest-before-restart").unwrap(),
        )
        .unwrap();
    let identity = service.resolve_current_identity(&caller).unwrap();
    let guest_profile = identity.profile_id().clone();
    assert_eq!(identity.session_id(), &guest);
    assert_eq!(identity.check_live(), Ok(()));
    drop(service);

    cleaner.fail.store(true, Ordering::SeqCst);
    let (mut restarted, _) = new_service(store.clone(), cleaner.clone());
    let report = restarted.recover(&caller).unwrap();
    assert_eq!(report.source, RecoverySource::Current);
    assert_eq!(report.interrupted_sessions_ended, 1);
    assert_eq!(report.guest_cleanups_pending, 1);
    assert_eq!(
        *cleaner.attempts.lock().unwrap(),
        vec![guest_profile.clone()]
    );
    assert!(cleaner.cleaned.lock().unwrap().is_empty());
    let durable = IdentitySnapshot::from_json(&store.current().unwrap()).unwrap();
    let ended = durable
        .sessions
        .iter()
        .find(|row| row.session_id == guest)
        .unwrap();
    assert!(matches!(
        ended.lifecycle,
        SessionLifecycle::Ended {
            reason: SessionEndReason::SystemRestart,
            ..
        }
    ));
    assert_eq!(ended.guest_cleanup, GuestCleanupStatus::Pending);
    assert_eq!(ended.profile_id, guest_profile);
    // The dropped issuer rejects its old handle before reading the snapshot.
    assert_eq!(identity.check_live(), Err(ResolutionError::Unavailable));
    assert_eq!(
        restarted.resolve_current_identity(&caller).unwrap_err(),
        ResolutionError::NoSession
    );
    drop(restarted);

    cleaner.fail.store(false, Ordering::SeqCst);
    let (mut retried, _) = new_service(store.clone(), cleaner.clone());
    let report = retried.recover(&caller).unwrap();
    assert_eq!(report.source, RecoverySource::Current);
    assert_eq!(report.interrupted_sessions_ended, 0);
    assert_eq!(report.guest_cleanups_pending, 0);
    assert_eq!(
        *cleaner.attempts.lock().unwrap(),
        vec![guest_profile.clone(), guest_profile.clone()]
    );
    assert_eq!(
        *cleaner.cleaned.lock().unwrap(),
        vec![guest_profile.clone()]
    );
    let durable = IdentitySnapshot::from_json(&store.current().unwrap()).unwrap();
    assert!(!durable
        .profiles
        .iter()
        .any(|row| row.profile_id == guest_profile));
    assert!(durable
        .profiles
        .iter()
        .any(|row| { row.profile_id == persistent_profile && row.owner_user_id == Some(user_id) }));
    let ended = durable
        .sessions
        .iter()
        .find(|row| row.session_id == guest)
        .unwrap();
    assert_eq!(ended.guest_cleanup, GuestCleanupStatus::Complete);
    assert_eq!(identity.check_live(), Err(ResolutionError::Unavailable));
    assert_eq!(
        retried.resolve_current_identity(&caller).unwrap_err(),
        ResolutionError::NoSession
    );
}

#[test]
fn stale_store_revision_is_rejected_after_lkg_recovery_from_missing_current() {
    let store = SharedStore::default();
    let caller = TestCaller::new("lkg-store-revision-aba");
    let (mut stale, _) = new_service(store.clone(), TestCleaner::default());
    recover(&mut stale, &caller);

    let (mut writer, _) = new_service(store.clone(), TestCleaner::default());
    recover(&mut writer, &caller);
    let (user_id, _) = writer
        .create_local_user(
            &caller,
            metadata("Committed owner").0,
            metadata("Primary").1,
        )
        .unwrap();
    writer
        .create_profile(
            &caller,
            user_id,
            ProfileMetadata::new("Later profile", None).unwrap(),
        )
        .unwrap();
    let highest_version = store.current_version().unwrap();
    let lkg_version = store.last_good_version().unwrap();
    assert!(highest_version.get() > lkg_version.get());

    store.lose_current();
    let missing_state = store.load_current_state().unwrap();
    assert!(missing_state.current.is_none());
    assert_eq!(missing_state.high_water_version, Some(highest_version));
    let (mut recovery, _) = new_service(store.clone(), TestCleaner::default());
    assert_eq!(
        recovery.recover(&caller).unwrap().source,
        RecoverySource::LastKnownGood
    );
    let first_recovery_version = store.current_version().unwrap();

    // Lose current again while the same older LKG remains. This makes the
    // durable high-water version exceed the LKG by more than one generation.
    store.lose_current();
    assert_eq!(
        recovery.recover(&caller).unwrap().source,
        RecoverySource::LastKnownGood
    );
    let recovered_version = store.current_version().unwrap();
    assert!(recovered_version.get() > first_recovery_version.get());
    assert!(recovered_version.get() > lkg_version.get() + 1);

    let lkg = store.load_last_known_good().unwrap().unwrap();
    assert_eq!(lkg.version, lkg_version);
    let mut stale_restore = store.clone();
    assert_eq!(
        stale_restore.commit_atomic(Some(lkg.version), &lkg.bytes),
        Err(SnapshotStoreError::Conflict),
        "an update based on the old LKG CAS revision must be rejected"
    );
    let recovered_bytes = store.current().unwrap();

    let stale_write = stale.create_local_user(
        &caller,
        metadata("Stale owner").0,
        metadata("Stale profile").1,
    );
    assert_eq!(
        stale_write,
        Err(IdentityError::StoreConflict),
        "recovery must retain a CAS high-water mark above the LKG version"
    );
    assert!(recovered_version.get() > highest_version.get());
    assert_eq!(store.current(), Some(recovered_bytes));
}

#[test]
fn older_lkg_recovery_blocks_reuse_of_guest_profile_id_from_lost_current() {
    let store = SharedStore::default();
    let cleaner = TestCleaner::default();
    let caller = TestCaller::new("lkg-guest-history-loss");
    let (mut writer, _) = new_service(store.clone(), cleaner.clone());
    recover(&mut writer, &caller);
    let (user_id, first_profile) = writer
        .create_local_user(&caller, metadata("Owner").0, metadata("Primary").1)
        .unwrap();
    let second_profile = writer
        .create_profile(
            &caller,
            user_id,
            ProfileMetadata::new("Second", None).unwrap(),
        )
        .unwrap();
    let guest = writer
        .create_guest_session(
            &caller,
            None,
            nagi_identity_session::IdempotencyKey::new("guest-current-only").unwrap(),
        )
        .unwrap();
    let lost_guest_profile = writer
        .snapshot()
        .sessions
        .iter()
        .find(|session| session.session_id == guest)
        .unwrap()
        .profile_id
        .clone();

    let high_water = store.current_version().unwrap();
    let lkg = store.load_last_known_good().unwrap().unwrap();
    assert_eq!(high_water.get(), lkg.version.get() + 1);
    let lkg_snapshot = IdentitySnapshot::from_json(&lkg.bytes).unwrap();
    assert!(lkg_snapshot
        .profiles
        .iter()
        .any(|profile| profile.profile_id == first_profile));
    assert!(lkg_snapshot
        .profiles
        .iter()
        .any(|profile| profile.profile_id == second_profile));
    assert!(!lkg_snapshot
        .profiles
        .iter()
        .any(|profile| profile.profile_id == lost_guest_profile));
    assert!(!lkg_snapshot
        .sessions
        .iter()
        .any(|session| session.profile_id == lost_guest_profile));

    store.lose_current();
    let (mut recovered, _) = new_service_with_ids(
        store.clone(),
        cleaner.clone(),
        TestIds {
            user: 1,
            profile: 2,
            session: 1,
            fail: false,
        },
    );
    assert_eq!(
        recovered.recover(&caller).unwrap().source,
        RecoverySource::LastKnownGood
    );
    assert!(!recovered.snapshot().profile_id_history_complete);
    assert!(!recovered
        .snapshot()
        .profiles
        .iter()
        .any(|profile| profile.profile_id == lost_guest_profile));
    assert!(!recovered
        .snapshot()
        .sessions
        .iter()
        .any(|session| session.profile_id == lost_guest_profile));
    assert!(
        cleaner.cleaned.lock().unwrap().is_empty(),
        "the lost guest record cannot drive cleanup of its old root"
    );

    let before = recovered.snapshot().clone();
    let attempted_reuse = recovered.create_guest_session(
        &caller,
        None,
        nagi_identity_session::IdempotencyKey::new("reused-lost-guest").unwrap(),
    );
    assert_eq!(
        attempted_reuse,
        Err(IdentityError::ProfileHistoryIncomplete)
    );
    assert_eq!(recovered.snapshot(), &before);
    assert_eq!(
        recovered.create_profile(
            &caller,
            user_id,
            ProfileMetadata::new("Blocked profile", None).unwrap()
        ),
        Err(IdentityError::ProfileHistoryIncomplete)
    );
    assert_eq!(
        recovered.create_local_user(
            &caller,
            metadata("Blocked owner").0,
            metadata("Blocked home").1
        ),
        Err(IdentityError::ProfileHistoryIncomplete)
    );
    assert_eq!(recovered.snapshot(), &before);

    let (mut restarted, _) = new_service_with_ids(
        store,
        cleaner,
        TestIds {
            user: 1,
            profile: 2,
            session: 1,
            fail: false,
        },
    );
    assert_eq!(
        restarted.recover(&caller).unwrap().source,
        RecoverySource::Current
    );
    assert!(!restarted.snapshot().profile_id_history_complete);
    assert_eq!(
        restarted.create_guest_session(
            &caller,
            None,
            nagi_identity_session::IdempotencyKey::new("restart-blocked-guest").unwrap()
        ),
        Err(IdentityError::ProfileHistoryIncomplete)
    );
}

#[test]
fn lkg_recovery_does_not_reuse_session_id_from_lost_generation() {
    let store = SharedStore::default();
    let cleaner = TestCleaner::default();
    let caller = TestCaller::new("lkg-session-id-generation");
    let (mut writer, _) = new_service(store.clone(), cleaner.clone());
    recover(&mut writer, &caller);
    let (user_id, profile_id) = writer
        .create_local_user(
            &caller,
            metadata("Session owner").0,
            metadata("Session profile").1,
        )
        .unwrap();
    let lost_guest_session = writer
        .create_guest_session(
            &caller,
            None,
            nagi_identity_session::IdempotencyKey::new("lost-session-generation").unwrap(),
        )
        .unwrap();

    store.lose_current();
    let (mut recovered, _) = new_service_with_ids(store.clone(), cleaner, TestIds::default());
    assert_eq!(
        recovered.recover(&caller).unwrap().source,
        RecoverySource::LastKnownGood
    );
    assert!(!recovered
        .snapshot()
        .sessions
        .iter()
        .any(|session| session.session_id == lost_guest_session));

    // Existing profiles remain usable after LKG recovery, while the session
    // identifier must not overlap the lost generation's history.
    let expected_generation = store.current_version().unwrap().get() + 1;
    let replacement = recovered
        .login_local(
            &caller,
            user_id,
            profile_id,
            None,
            nagi_identity_session::IdempotencyKey::new("login-after-lkg").unwrap(),
        )
        .unwrap();
    assert_ne!(
        replacement, lost_guest_session,
        "a reset ID source must not reuse a SessionId from a lost store generation"
    );
    assert_eq!(
        replacement.as_str(),
        format!("session_epoch.{expected_generation}_s1")
    );
}

#[test]
fn legacy_snapshot_defaults_profile_history_to_incomplete() {
    let mut legacy = serde_json::to_value(IdentitySnapshot::empty()).unwrap();
    legacy
        .as_object_mut()
        .unwrap()
        .remove("profile_id_history_complete");
    let bytes = serde_json::to_vec(&legacy).unwrap();

    let loaded = IdentitySnapshot::from_json(&bytes).unwrap();
    assert!(!loaded.profile_id_history_complete);
    assert!(IdentitySnapshot::empty().profile_id_history_complete);
}

#[test]
fn legacy_current_at_high_water_without_history_marker_fails_closed() {
    let store = SharedStore::default();
    let cleaner = TestCleaner::default();
    let caller = TestCaller::new("legacy-current-history-marker");
    let (mut writer, _) = new_service(store.clone(), cleaner.clone());
    recover(&mut writer, &caller);
    writer
        .create_local_user(
            &caller,
            metadata("Legacy owner").0,
            metadata("Legacy profile").1,
        )
        .unwrap();
    let guest = writer
        .create_guest_session(
            &caller,
            None,
            nagi_identity_session::IdempotencyKey::new("legacy-current-lost-guest").unwrap(),
        )
        .unwrap();
    let lost_profile = writer
        .snapshot()
        .sessions
        .iter()
        .find(|session| session.session_id == guest)
        .unwrap()
        .profile_id
        .clone();

    store.lose_current();
    let (mut recovered, _) = new_service_with_ids(
        store.clone(),
        cleaner.clone(),
        TestIds {
            user: 1,
            profile: 1,
            session: 1,
            fail: false,
        },
    );
    assert_eq!(
        recovered.recover(&caller).unwrap().source,
        RecoverySource::LastKnownGood
    );
    assert!(!recovered
        .snapshot()
        .profiles
        .iter()
        .any(|profile| profile.profile_id == lost_profile));

    // Simulate a previously written current snapshot that omitted the new
    // marker. Keep its actual commit version equal to the store high-water.
    {
        let mut state = store.0.lock().unwrap();
        let high_water = state.high_water_version.unwrap();
        let current = state.current.as_mut().unwrap();
        assert_eq!(current.version, high_water);
        let mut json: serde_json::Value = serde_json::from_slice(&current.bytes).unwrap();
        assert!(json
            .as_object_mut()
            .unwrap()
            .remove("profile_id_history_complete")
            .is_some());
        current.bytes = serde_json::to_vec(&json).unwrap();
    }

    let (mut restarted, _) = new_service_with_ids(
        store,
        cleaner,
        TestIds {
            user: 1,
            profile: 1,
            session: 1,
            fail: false,
        },
    );
    assert_eq!(
        restarted.recover(&caller).unwrap().source,
        RecoverySource::Current
    );
    assert!(!restarted.snapshot().profile_id_history_complete);
    assert_eq!(
        restarted.create_guest_session(
            &caller,
            None,
            nagi_identity_session::IdempotencyKey::new("legacy-marker-reuse").unwrap()
        ),
        Err(IdentityError::ProfileHistoryIncomplete),
        "the next generated ProfileId is the lost guest ID and must remain reserved"
    );
}

#[test]
fn incomplete_history_survives_existing_profile_use_and_lkg_recovery() {
    let store = SharedStore::default();
    let cleaner = TestCleaner::default();
    let caller = TestCaller::new("incomplete-history-existing-profile");
    let (mut writer, _) = new_service(store.clone(), cleaner.clone());
    recover(&mut writer, &caller);
    let (user_id, profile_id) = writer
        .create_local_user(
            &caller,
            metadata("Existing owner").0,
            metadata("Existing profile").1,
        )
        .unwrap();
    writer
        .create_guest_session(
            &caller,
            None,
            nagi_identity_session::IdempotencyKey::new("existing-use-lost-guest").unwrap(),
        )
        .unwrap();

    store.lose_current();
    let (mut degraded, _) = new_service(store.clone(), cleaner.clone());
    assert_eq!(
        degraded.recover(&caller).unwrap().source,
        RecoverySource::LastKnownGood
    );
    assert!(!degraded.snapshot().profile_id_history_complete);

    // Existing profiles remain usable even though allocating a new profile is
    // unsafe while the snapshot cannot prove complete ID history.
    let first_login = degraded
        .login_local(
            &caller,
            user_id,
            profile_id.clone(),
            None,
            nagi_identity_session::IdempotencyKey::new("existing-use-after-loss").unwrap(),
        )
        .unwrap();
    assert!(degraded
        .snapshot()
        .sessions
        .iter()
        .any(|session| session.session_id == first_login));
    assert!(!degraded.snapshot().profile_id_history_complete);

    let lkg = store.load_last_known_good().unwrap().unwrap();
    let lkg_snapshot = IdentitySnapshot::from_json(&lkg.bytes).unwrap();
    assert!(!lkg_snapshot.profile_id_history_complete);
    assert!(lkg.version.get() < store.current_version().unwrap().get());
    store.lose_current();

    let (mut restored, _) = new_service(store, cleaner);
    assert_eq!(
        restored.recover(&caller).unwrap().source,
        RecoverySource::LastKnownGood
    );
    assert!(!restored.snapshot().profile_id_history_complete);
    assert_eq!(
        restored.create_profile(
            &caller,
            user_id,
            ProfileMetadata::new("Unsafe new profile", None).unwrap()
        ),
        Err(IdentityError::ProfileHistoryIncomplete)
    );
    let second_login = restored
        .login_local(
            &caller,
            user_id,
            profile_id,
            None,
            nagi_identity_session::IdempotencyKey::new("existing-use-after-lkg").unwrap(),
        )
        .unwrap();
    assert!(restored
        .snapshot()
        .sessions
        .iter()
        .any(|session| session.session_id == second_login));
    assert!(!restored.snapshot().profile_id_history_complete);
}

#[test]
fn snapshot_rejects_cleaned_guest_profile_id_reuse_by_persistent_owner() {
    let store = SharedStore::default();
    let caller = TestCaller::new("snapshot-profile-history");
    let (mut service, _) = new_service(store, TestCleaner::default());
    recover(&mut service, &caller);
    let (user_id, _) = service
        .create_local_user(&caller, metadata("Owner").0, metadata("Primary").1)
        .unwrap();
    let guest = service
        .create_guest_session(
            &caller,
            None,
            nagi_identity_session::IdempotencyKey::new("history-guest").unwrap(),
        )
        .unwrap();
    let retired_profile = service
        .snapshot()
        .sessions
        .iter()
        .find(|session| session.session_id == guest)
        .unwrap()
        .profile_id
        .clone();
    assert_eq!(
        service.end_session(&caller, &guest).unwrap(),
        EndSessionResult::Ended
    );

    let mut invalid = service.snapshot().clone();
    let persistent = invalid
        .profiles
        .iter_mut()
        .find(|profile| profile.owner_user_id == Some(user_id))
        .unwrap();
    persistent.profile_id = retired_profile;
    let bytes = serde_json::to_vec(&invalid).unwrap();

    assert_eq!(
        IdentitySnapshot::from_json(&bytes),
        Err(nagi_identity_session::SnapshotError::InvalidProfileOwner),
        "the generated guest namespace cannot identify a persistent profile"
    );

    let mut duplicate_history = service.snapshot().clone();
    duplicate_history.profiles.clear();
    let mut duplicate_guest = duplicate_history.sessions[0].clone();
    duplicate_guest.session_id =
        nagi_identity_session::SessionId::new("session_history_duplicate").unwrap();
    duplicate_history.sessions.push(duplicate_guest);
    let duplicate_bytes = serde_json::to_vec(&duplicate_history).unwrap();
    assert_eq!(
        IdentitySnapshot::from_json(&duplicate_bytes),
        Err(nagi_identity_session::SnapshotError::InvalidSession),
        "a retired guest profile ID cannot occur in multiple session records"
    );
}

#[test]
fn cleaned_guest_ids_stay_unique_after_retry_history_is_compacted() {
    let store = SharedStore::default();
    let cleaner = TestCleaner::default();
    let caller = TestCaller::new("guest-profile-history");
    let (mut first, _) = new_service(store.clone(), cleaner.clone());
    recover(&mut first, &caller);
    let ended = first
        .create_guest_session(
            &caller,
            None,
            nagi_identity_session::IdempotencyKey::new("first-guest").unwrap(),
        )
        .unwrap();
    let old_profile = first
        .snapshot()
        .sessions
        .iter()
        .find(|session| session.session_id == ended)
        .unwrap()
        .profile_id
        .clone();
    assert_eq!(
        first.end_session(&caller, &ended).unwrap(),
        EndSessionResult::Ended
    );
    assert!(!first
        .snapshot()
        .profiles
        .iter()
        .any(|profile| profile.profile_id == old_profile));

    let (mut restarted, clock) = new_service_with_ids(
        store.clone(),
        cleaner,
        TestIds {
            user: 0,
            profile: 0,
            session: 0,
            fail: false,
        },
    );
    clock.set(clock.now().get() + 5 * 60 * 1_000);
    recover(&mut restarted, &caller);
    let next = restarted
        .create_guest_session(
            &caller,
            None,
            nagi_identity_session::IdempotencyKey::new("second-guest").unwrap(),
        )
        .unwrap();
    assert_ne!(next, ended);
    assert!(!restarted
        .snapshot()
        .sessions
        .iter()
        .any(|row| row.profile_id == old_profile));
    assert!(restarted
        .snapshot()
        .retired_legacy_guest_profiles
        .is_empty());
}

#[test]
fn cleaned_guest_profile_id_cannot_be_reassigned_to_a_persistent_owner() {
    let store = SharedStore::default();
    let cleaner = TestCleaner::default();
    let caller = TestCaller::new("guest-profile-ownership-history");
    let (mut first, _) = new_service(store.clone(), cleaner.clone());
    recover(&mut first, &caller);
    let (user_id, _) = first
        .create_local_user(&caller, metadata("Owner").0, metadata("Primary").1)
        .unwrap();
    let guest = first
        .create_guest_session(
            &caller,
            None,
            nagi_identity_session::IdempotencyKey::new("guest-to-clean").unwrap(),
        )
        .unwrap();
    let old_guest_profile = first
        .snapshot()
        .sessions
        .iter()
        .find(|session| session.session_id == guest)
        .unwrap()
        .profile_id
        .clone();
    assert_eq!(
        first.end_session(&caller, &guest).unwrap(),
        EndSessionResult::Ended
    );

    // Build a valid v1 snapshot from before guest IDs used store generations.
    let legacy_profile = ProfileId::new("profile_p2").unwrap();
    let mut legacy = first.snapshot().clone();
    legacy
        .sessions
        .iter_mut()
        .find(|row| row.session_id == guest)
        .unwrap()
        .profile_id = legacy_profile.clone();
    store.corrupt_current(legacy.to_json().unwrap());

    let (mut restarted, clock) = new_service_with_ids(
        store.clone(),
        cleaner,
        TestIds {
            user: 1,
            profile: 1,
            session: 1,
            fail: false,
        },
    );
    clock.set(clock.now().get() + 5 * 60 * 1_000);
    recover(&mut restarted, &caller);
    // A successful write compacts the expired session and persists its
    // legacy ID reservation.
    restarted
        .login_local(
            &caller,
            user_id,
            first.snapshot().profiles[0].profile_id.clone(),
            None,
            nagi_identity_session::IdempotencyKey::new("compact-legacy-guest").unwrap(),
        )
        .unwrap();
    let before = restarted.snapshot().clone();
    let reassigned = restarted.create_profile(
        &caller,
        user_id,
        ProfileMetadata::new("Replacement owner", None).unwrap(),
    );

    assert_eq!(reassigned, Err(IdentityError::IdCollision));
    assert_eq!(restarted.snapshot(), &before);
    assert!(!before
        .sessions
        .iter()
        .any(|row| row.profile_id == legacy_profile || row.profile_id == old_guest_profile));
    assert!(before
        .retired_legacy_guest_profiles
        .contains(&legacy_profile));
}

#[test]
fn pending_guest_cleanup_can_retry_after_the_same_caller_starts_another_session() {
    let cleaner = TestCleaner::default();
    let cleaned = cleaner.cleaned.clone();
    let cleanup_fails = cleaner.fail.clone();
    let (mut service, clock) = new_service(SharedStore::default(), cleaner);
    let caller = TestCaller::new("guest-retry-after-next");
    recover(&mut service, &caller);
    let guest_a = service
        .create_guest_session(
            &caller,
            None,
            nagi_identity_session::IdempotencyKey::new("guest-a").unwrap(),
        )
        .unwrap();
    let profile_a = service
        .snapshot()
        .sessions
        .iter()
        .find(|session| session.session_id == guest_a)
        .unwrap()
        .profile_id
        .clone();
    cleanup_fails.store(true, Ordering::SeqCst);
    assert_eq!(
        service.end_session(&caller, &guest_a).unwrap(),
        EndSessionResult::GuestCleanupPending
    );

    clock.set(clock.now().get() + 5 * 60 * 1_000);
    let guest_b = service
        .create_guest_session(
            &caller,
            None,
            nagi_identity_session::IdempotencyKey::new("guest-b").unwrap(),
        )
        .unwrap();
    let profile_b = service
        .snapshot()
        .sessions
        .iter()
        .find(|session| session.session_id == guest_b)
        .unwrap()
        .profile_id
        .clone();
    assert_ne!(profile_a, profile_b);

    cleanup_fails.store(false, Ordering::SeqCst);
    assert_eq!(
        service.end_session(&caller, &guest_a).unwrap(),
        EndSessionResult::Ended
    );
    assert_eq!(*cleaned.lock().unwrap(), vec![profile_a.clone()]);
    assert!(!service
        .snapshot()
        .profiles
        .iter()
        .any(|profile| profile.profile_id == profile_a));
    assert!(service
        .snapshot()
        .profiles
        .iter()
        .any(|profile| profile.profile_id == profile_b));
    assert_eq!(
        service
            .resolve_current_identity(&caller)
            .unwrap()
            .session_id(),
        &guest_b
    );

    assert_eq!(
        service.end_session(&caller, &guest_b).unwrap(),
        EndSessionResult::Ended
    );
    assert_eq!(*cleaned.lock().unwrap(), vec![profile_a, profile_b]);
}

#[test]
fn notes_autosave_and_screen_revalidation_share_storage_admission() {
    const BATCHES: u64 = 100;
    const OPERATIONS_PER_BATCH: u64 = 100;
    const ITERATIONS: u64 = BATCHES * OPERATIONS_PER_BATCH;
    let (mut service, _) = new_service(SharedStore::default(), TestCleaner::default());
    let caller = TestCaller::new("notes-autosave-admission");
    recover(&mut service, &caller);
    let (user_id, profile_id) = service
        .create_local_user(&caller, metadata("User").0, metadata("Home").1)
        .unwrap();
    service
        .login_local(
            &caller,
            user_id,
            profile_id.clone(),
            None,
            nagi_identity_session::IdempotencyKey::new("notes-autosave-admission").unwrap(),
        )
        .unwrap();
    let session = service.interactive_session(&caller).unwrap();
    let identity = session.identity().unwrap();
    let screen = session.revalidation_handle().unwrap();
    let mut storage = UserStorageRootAdapter::new(MemoryProfileStorage::default());
    let mut authorizer = AllowProfileRoot;
    let root = storage
        .resolve_root(
            &IdentityAccessContext::new(identity, &caller),
            &profile_id,
            &mut authorizer,
        )
        .unwrap();
    let note = ObjectId(7);
    let start = Barrier::new(2);

    let ((save_failures, first_save_error), check_failures) = thread::scope(|scope| {
        let autosave = scope.spawn(|| {
            let access = IdentityAccessContext::new(identity, &caller);
            let mut failures = 0;
            let mut first_error = None;
            for batch in 0..BATCHES {
                start.wait();
                for offset in 1..=OPERATIONS_PER_BATCH {
                    let revision = batch * OPERATIONS_PER_BATCH + offset;
                    if let Err(error) = storage.with_live_root_effect(
                        &access,
                        &root,
                        &profile_id,
                        &mut authorizer,
                        |root_io| root_io.write_object(note, &revision.to_le_bytes()),
                    ) {
                        failures += 1;
                        first_error.get_or_insert(error);
                    }
                }
            }
            (failures, first_error)
        });
        let mut failures = 0;
        for _ in 0..BATCHES {
            start.wait();
            for _ in 0..OPERATIONS_PER_BATCH {
                failures += usize::from(screen.check_live().is_err());
            }
        }
        (autosave.join().unwrap(), failures)
    });

    assert_eq!(
        save_failures, 0,
        "failed Notes autosaves in {ITERATIONS} pairs, first error: {first_save_error:?}"
    );
    assert_eq!(
        check_failures, 0,
        "failed screen revalidations in {ITERATIONS} pairs"
    );
    let saved = storage
        .read_object(
            &IdentityAccessContext::new(identity, &caller),
            &root,
            &profile_id,
            note,
            &mut authorizer,
        )
        .unwrap();
    assert_eq!(saved, ITERATIONS.to_le_bytes());
}

#[test]
fn settings_object_is_isolated_between_two_live_profiles_of_one_user() {
    // Exercise the storage adapter contract with synthetic in-memory profile storage.
    let (mut service, _) = new_service(SharedStore::default(), TestCleaner::default());
    let home = TestCaller::new("settings-home");
    let work = TestCaller::new("settings-work");
    recover(&mut service, &home);
    let (user, home_profile) = service
        .create_local_user(&home, metadata("User").0, metadata("Home").1)
        .unwrap();
    let work_profile = service
        .create_profile(&home, user, metadata("Work").1)
        .unwrap();
    for (caller, profile, key) in [
        (&home, &home_profile, "home-login"),
        (&work, &work_profile, "work-login"),
    ] {
        service
            .login_local(
                caller,
                user,
                profile.clone(),
                None,
                nagi_identity_session::IdempotencyKey::new(key).unwrap(),
            )
            .unwrap();
    }
    let home_session = service.interactive_session(&home).unwrap();
    let work_session = service.interactive_session(&work).unwrap();
    let home_access = IdentityAccessContext::new(home_session.identity().unwrap(), &home);
    let work_access = IdentityAccessContext::new(work_session.identity().unwrap(), &work);
    let mut roots = UserStorageRootAdapter::new(MemoryProfileStorage::default());
    let mut policy = AllowProfileRoot;
    let home_root = roots
        .resolve_root(&home_access, &home_profile, &mut policy)
        .unwrap();
    let work_root = roots
        .resolve_root(&work_access, &work_profile, &mut policy)
        .unwrap();

    // Same synthetic setting and object ID, with no session expiry or policy denial.
    let setting = ObjectId(9);
    let profiles = [
        (
            &home_access,
            &home_profile,
            &home_root,
            &work_root,
            &work_profile,
            b"alerts=on".as_slice(),
        ),
        (
            &work_access,
            &work_profile,
            &work_root,
            &home_root,
            &home_profile,
            b"alerts=off".as_slice(),
        ),
    ];
    for (access, profile, own, _, _, value) in profiles {
        roots
            .with_live_root_effect(access, own, profile, &mut policy, |io| {
                io.write_object(setting, value)
            })
            .unwrap();
    }
    for (access, profile, _, foreign, foreign_profile, _) in profiles {
        // A foreign root must be rejected even when it matches the requested profile.
        for requested_profile in [profile, foreign_profile] {
            assert_eq!(
                roots.with_live_root_effect(
                    access,
                    foreign,
                    requested_profile,
                    &mut policy,
                    |_| -> Result<(), _> {
                        panic!("foreign Settings root reached the write callback")
                    }
                ),
                Err(StorageRootFailure::CrossProfile)
            );
        }
    }
    for (access, profile, own, _, _, value) in profiles {
        let stored = roots
            .with_live_root_effect(access, own, profile, &mut policy, |io| {
                io.read_object(setting)
            })
            .unwrap();
        assert_eq!(stored, value);
    }
}

#[test]
fn storage_handle_is_profile_and_session_scoped_and_stale_use_is_denied() {
    let store = SharedStore::default();
    let (mut service, _) = new_service(store, TestCleaner::default());
    let owner = TestCaller::new("owner");
    let second = TestCaller::new("second");
    recover(&mut service, &owner);
    let (user_id, profile_a) = service
        .create_local_user(&owner, metadata("User").0, metadata("A").1)
        .unwrap();
    let profile_b = service
        .create_profile(&owner, user_id, ProfileMetadata::new("B", None).unwrap())
        .unwrap();
    let session_a = service
        .login_local(
            &owner,
            user_id,
            profile_a.clone(),
            None,
            nagi_identity_session::IdempotencyKey::new("login-a").unwrap(),
        )
        .unwrap();
    let identity_a = service.resolve_current_identity(&owner).unwrap();
    let mut roots = UserStorageRootAdapter::new(MemoryProfileStorage::default());
    let mut root_auth = AllowProfileRoot;
    let handle_a = roots
        .resolve_root(
            &IdentityAccessContext::new(&identity_a, &owner),
            &profile_a,
            &mut root_auth,
        )
        .unwrap();
    assert_eq!(
        service.login_local(
            &second,
            user_id,
            profile_a.clone(),
            None,
            nagi_identity_session::IdempotencyKey::new("same-profile").unwrap(),
        ),
        Err(IdentityError::ProfileAlreadyActive)
    );
    roots
        .write_object(
            &IdentityAccessContext::new(&identity_a, &owner),
            &handle_a,
            &profile_a,
            ObjectId(9),
            b"profile-a",
            &mut root_auth,
        )
        .unwrap();
    service.end_session(&owner, &session_a).unwrap();

    assert_eq!(
        roots.read_object(
            &IdentityAccessContext::new(&identity_a, &owner),
            &handle_a,
            &profile_a,
            ObjectId(9),
            &mut root_auth,
        ),
        Err(StorageRootFailure::StaleSession)
    );

    let session_b = service
        .login_local(
            &second,
            user_id,
            profile_b.clone(),
            None,
            nagi_identity_session::IdempotencyKey::new("login-b").unwrap(),
        )
        .unwrap();
    let identity_b = service.resolve_current_identity(&second).unwrap();
    assert_eq!(
        roots.read_object(
            &IdentityAccessContext::new(&identity_b, &second),
            &handle_a,
            &profile_b,
            ObjectId(9),
            &mut root_auth,
        ),
        Err(StorageRootFailure::CrossProfile)
    );
    assert_eq!(
        roots
            .resolve_root(
                &IdentityAccessContext::new(&identity_b, &second),
                &profile_a,
                &mut root_auth,
            )
            .unwrap_err(),
        StorageRootFailure::CrossProfile
    );
    assert_eq!(roots.into_backend().opens.load(Ordering::SeqCst), 1);
    service.end_session(&second, &session_b).unwrap();
}

#[test]
fn issued_identity_and_profile_handle_expire_without_a_fresh_resolve() {
    let (mut service, clock) = new_service(SharedStore::default(), TestCleaner::default());
    let caller = TestCaller::new("deadline");
    recover(&mut service, &caller);
    let (user_id, profile_id) = service
        .create_local_user(&caller, metadata("User").0, metadata("Home").1)
        .unwrap();
    service
        .login_local(
            &caller,
            user_id,
            profile_id.clone(),
            Some(UnixMillis::new(200)),
            nagi_identity_session::IdempotencyKey::new("deadline-login").unwrap(),
        )
        .unwrap();
    let identity = service.resolve_current_identity(&caller).unwrap();
    let backend = MemoryProfileStorage::default();
    let opens = backend.opens.clone();
    let mut roots = UserStorageRootAdapter::new(backend);
    let mut root_auth = AllowProfileRoot;
    let handle = roots
        .resolve_root(
            &IdentityAccessContext::new(&identity, &caller),
            &profile_id,
            &mut root_auth,
        )
        .unwrap();
    roots
        .write_object(
            &IdentityAccessContext::new(&identity, &caller),
            &handle,
            &profile_id,
            ObjectId(1),
            b"before-expiry",
            &mut root_auth,
        )
        .unwrap();

    clock.set(200);
    assert!(!identity.is_live());
    assert_eq!(
        roots.read_object(
            &IdentityAccessContext::new(&identity, &caller),
            &handle,
            &profile_id,
            ObjectId(1),
            &mut root_auth,
        ),
        Err(StorageRootFailure::StaleSession)
    );
    assert_eq!(
        roots.write_object(
            &IdentityAccessContext::new(&identity, &caller),
            &handle,
            &profile_id,
            ObjectId(2),
            b"after-expiry",
            &mut root_auth,
        ),
        Err(StorageRootFailure::StaleSession)
    );
    assert_eq!(opens.load(Ordering::SeqCst), 1);
}

#[test]
fn try_live_snapshot_marks_exact_expiry_logout_and_new_generation() {
    let (mut service, clock) = new_service(SharedStore::default(), TestCleaner::default());
    let caller = TestCaller::new("nonblocking-live");
    recover(&mut service, &caller);
    let (user_id, profile_id) = service
        .create_local_user(&caller, metadata("User").0, metadata("Home").1)
        .unwrap();
    let first_session = service
        .login_local(
            &caller,
            user_id,
            profile_id.clone(),
            Some(UnixMillis::new(200)),
            nagi_identity_session::IdempotencyKey::new("nonblocking-first").unwrap(),
        )
        .unwrap();
    let first = service.interactive_session(&caller).unwrap();
    let first_handle = first.revalidation_handle().unwrap();
    let first_live = first_handle.try_live_snapshot().unwrap();
    assert_eq!(first_live.status(), LiveStatus::Live);
    first_handle.check_live().unwrap();

    clock.set(200);
    assert_eq!(
        first_handle.try_live_snapshot().unwrap().status(),
        LiveStatus::Expired
    );
    assert!(first_handle.check_live().is_err());

    let second_session = service
        .login_local(
            &caller,
            user_id,
            profile_id,
            None,
            nagi_identity_session::IdempotencyKey::new("nonblocking-second").unwrap(),
        )
        .unwrap();
    assert_ne!(first_session, second_session);
    let second = service.resolve_current_identity(&caller).unwrap();
    let second_live = second.try_live_snapshot().unwrap();
    assert_eq!(second_live.status(), LiveStatus::Live);
    assert_ne!(first_live.generation(), second_live.generation());
    assert_eq!(
        first_handle.try_live_snapshot().unwrap().status(),
        LiveStatus::Revoked
    );

    service.end_session(&caller, &second_session).unwrap();
    assert_eq!(
        second.try_live_snapshot().unwrap().status(),
        LiveStatus::Revoked
    );
}

#[test]
fn try_live_snapshot_fails_closed_when_the_nonblocking_clock_is_busy_or_unavailable() {
    let clock = TryClock {
        now: Arc::new(AtomicU64::new(100)),
        failure: Arc::new(AtomicU64::new(0)),
    };
    let caller = TestCaller::new("nonblocking-clock-error");
    let mut service = IdentityService::new(
        SharedStore::default(),
        TestIds::default(),
        clock.clone(),
        TestAuthorizer::default(),
        TestCleaner::default(),
        NoopIdentityEventSink,
    );
    service.recover(&caller).unwrap();
    let (user_id, profile_id) = service
        .create_local_user(&caller, metadata("User").0, metadata("Home").1)
        .unwrap();
    service
        .login_local(
            &caller,
            user_id,
            profile_id,
            Some(UnixMillis::new(200)),
            nagi_identity_session::IdempotencyKey::new("nonblocking-clock").unwrap(),
        )
        .unwrap();
    let identity = service.resolve_current_identity(&caller).unwrap();

    clock.set_failure(Some(TryClockError::Busy));
    assert_eq!(
        identity.try_live_snapshot(),
        Err(TryLiveError::Clock(TryClockError::Busy))
    );
    clock.set_failure(Some(TryClockError::Unavailable));
    assert_eq!(
        identity.try_live_snapshot(),
        Err(TryLiveError::Clock(TryClockError::Unavailable))
    );
    clock.set_failure(Some(TryClockError::Unsupported));
    assert_eq!(
        identity.try_live_snapshot(),
        Err(TryLiveError::Clock(TryClockError::Unsupported))
    );
}

#[cfg(target_os = "linux")]
#[test]
fn durable_expiry_stays_revoked_after_restart() {
    let directory = DurableTestDirectory::new();
    let caller = TestCaller::new("durable-expiry-restart");
    let clock = TestClock(Arc::new(AtomicU64::new(100)));
    let mut service = IdentityService::new(
        LinuxIdentitySnapshotStore::open(directory.open()).unwrap(),
        TestIds::default(),
        clock.clone(),
        TestAuthorizer::default(),
        TestCleaner::default(),
        NoopIdentityEventSink,
    );
    service.recover(&caller).unwrap();
    let (user_id, profile_id) = service
        .create_local_user(&caller, metadata("Durable expiry").0, metadata("Home").1)
        .unwrap();
    let session_id = service
        .login_local(
            &caller,
            user_id,
            profile_id,
            Some(UnixMillis::new(200)),
            nagi_identity_session::IdempotencyKey::new("durable-expiry").unwrap(),
        )
        .unwrap();
    let context = service.interactive_session(&caller).unwrap();
    let handle = context.revalidation_handle().unwrap();
    assert_eq!(
        handle.try_live_snapshot().unwrap().status(),
        LiveStatus::Live
    );

    let mut effect_committed_after_deadline = false;
    assert_eq!(
        handle.with_live_session_effect(|| {
            clock.set(200);
            effect_committed_after_deadline = true;
        }),
        Ok(()),
        "expiry is checked at effect admission, not again at callback commit"
    );
    assert!(effect_committed_after_deadline);

    clock.set(200);
    assert_eq!(
        handle.try_live_snapshot().unwrap().status(),
        LiveStatus::Expired
    );
    assert_eq!(
        service.resolve_current_identity(&caller).unwrap_err(),
        ResolutionError::Expired
    );
    assert!(handle.check_live().is_err());
    assert_eq!(
        handle.try_live_snapshot().unwrap().status(),
        LiveStatus::Revoked
    );
    let persisted = service
        .snapshot()
        .sessions
        .iter()
        .find(|session| session.session_id == session_id)
        .unwrap();
    assert!(matches!(
        &persisted.lifecycle,
        nagi_identity_session::SessionLifecycle::Ended {
            reason: nagi_identity_session::SessionEndReason::Expired,
            ..
        }
    ));
    drop(service);

    // Restart before the deadline so recovery itself cannot turn an Active
    // row into an expiry result. The terminal Expired row must already be
    // durable before this boot begins.
    clock.set(150);
    let mut restarted = IdentityService::new(
        LinuxIdentitySnapshotStore::open(directory.open()).unwrap(),
        TestIds::default(),
        clock,
        TestAuthorizer::default(),
        TestCleaner::default(),
        NoopIdentityEventSink,
    );
    restarted.recover(&caller).unwrap();
    let recovered = restarted
        .snapshot()
        .sessions
        .iter()
        .find(|session| session.session_id == session_id)
        .expect("expired Session is present in the recovered durable record");
    assert!(matches!(
        &recovered.lifecycle,
        nagi_identity_session::SessionLifecycle::Ended {
            reason: nagi_identity_session::SessionEndReason::Expired,
            ..
        }
    ));
    assert!(handle.check_live().is_err());
    assert_eq!(
        handle.try_live_snapshot().unwrap().status(),
        LiveStatus::Revoked
    );
    assert!(restarted.resolve_current_identity(&caller).is_err());
}

#[test]
fn same_service_recovery_revokes_issued_identity_and_storage_leases() {
    let (mut service, _) = new_service(SharedStore::default(), TestCleaner::default());
    let caller = TestCaller::new("same-service-recovery");
    recover(&mut service, &caller);
    let (user_id, profile_id) = service
        .create_local_user(&caller, metadata("User").0, metadata("Home").1)
        .unwrap();
    service
        .login_local(
            &caller,
            user_id,
            profile_id.clone(),
            None,
            nagi_identity_session::IdempotencyKey::new("recovery-login").unwrap(),
        )
        .unwrap();
    let context = service.interactive_session(&caller).unwrap();
    let revalidation = context.revalidation_handle().unwrap();
    let identity = context.identity().unwrap();
    assert_eq!(
        identity.try_live_snapshot().unwrap().status(),
        LiveStatus::Live
    );
    let backend = MemoryProfileStorage::default();
    let opens = backend.opens.clone();
    let mut roots = UserStorageRootAdapter::new(backend);
    let mut root_auth = AllowProfileRoot;
    let handle = roots
        .resolve_root(
            &IdentityAccessContext::new(identity, &caller),
            &profile_id,
            &mut root_auth,
        )
        .unwrap();

    let report = service.recover(&caller).unwrap();
    assert_eq!(report.interrupted_sessions_ended, 1);
    assert!(revalidation.check_live().is_err());
    assert_eq!(
        revalidation.try_live_snapshot().unwrap().status(),
        LiveStatus::Revoked
    );
    assert!(!identity.is_live());
    assert_eq!(
        identity.try_live_snapshot().unwrap().status(),
        LiveStatus::Revoked
    );
    assert_eq!(
        service.resolve_current_identity(&caller).unwrap_err(),
        ResolutionError::Ended
    );
    assert_eq!(
        roots.read_object(
            &IdentityAccessContext::new(identity, &caller),
            &handle,
            &profile_id,
            ObjectId(3),
            &mut root_auth,
        ),
        Err(StorageRootFailure::StaleSession)
    );
    assert_eq!(opens.load(Ordering::SeqCst), 1);
}

#[test]
fn store_revision_overflow_fails_without_mutation() {
    let store = SharedStore::default();
    let bytes = IdentitySnapshot::empty().to_json().unwrap();
    let maximum = SnapshotVersion::new(u64::MAX);
    let previous = SnapshotVersion::new(u64::MAX - 1);
    {
        let mut state = store.0.lock().unwrap();
        state.current = Some(StoredSnapshot {
            bytes: bytes.clone(),
            version: maximum,
        });
        state.last_good = Some(StoredSnapshot {
            bytes: bytes.clone(),
            version: previous,
        });
        state.high_water_version = Some(maximum);
    }

    let mut writer = store.clone();
    assert_eq!(
        writer.commit_atomic(Some(maximum), &bytes),
        Err(SnapshotStoreError::Unavailable)
    );

    let state = store.0.lock().unwrap();
    assert_eq!(state.current.as_ref().unwrap().version, maximum);
    assert_eq!(state.last_good.as_ref().unwrap().version, previous);
    assert_eq!(state.high_water_version, Some(maximum));
}

#[test]
fn store_compare_and_swap_is_atomic_for_racing_writers() {
    let store = SharedStore::default();
    let bytes = IdentitySnapshot::empty().to_json().unwrap();
    let mut initial_writer = store.clone();
    let observed_version = initial_writer.commit_atomic(None, &bytes).unwrap();
    let barrier = Arc::new(std::sync::Barrier::new(3));

    let (first, second) = std::thread::scope(|scope| {
        let first_store = store.clone();
        let first_bytes = bytes.clone();
        let first_barrier = barrier.clone();
        let first = scope.spawn(move || {
            let mut writer = first_store;
            first_barrier.wait();
            writer.commit_atomic(Some(observed_version), &first_bytes)
        });

        let second_store = store.clone();
        let second_bytes = bytes.clone();
        let second_barrier = barrier.clone();
        let second = scope.spawn(move || {
            let mut writer = second_store;
            second_barrier.wait();
            writer.commit_atomic(Some(observed_version), &second_bytes)
        });

        barrier.wait();
        (first.join().unwrap(), second.join().unwrap())
    });

    let committed = match (first, second) {
        (Ok(version), Err(SnapshotStoreError::Conflict))
        | (Err(SnapshotStoreError::Conflict), Ok(version)) => version,
        results => panic!("expected exactly one CAS winner, got {results:?}"),
    };
    assert_eq!(committed.get(), observed_version.get() + 1);
    assert_eq!(store.current_version(), Some(committed));
}

#[test]
fn shared_store_compare_and_swap_rejects_a_stale_service_write() {
    let store = SharedStore::default();
    let (mut setup, _) = new_service(store.clone(), TestCleaner::default());
    let setup_caller = TestCaller::new("cas-setup");
    recover(&mut setup, &setup_caller);
    let (user_id, profile_id) = setup
        .create_local_user(&setup_caller, metadata("User").0, metadata("Home").1)
        .unwrap();

    let (mut service_a, _) = new_service(store.clone(), TestCleaner::default());
    let (mut service_b, _) = new_service(store.clone(), TestCleaner::default());
    let caller_a = TestCaller::new("cas-a");
    let caller_b = TestCaller::new("cas-b");
    recover(&mut service_a, &caller_a);
    recover(&mut service_b, &caller_b);

    let created = service_a
        .login_local(
            &caller_a,
            user_id,
            profile_id.clone(),
            None,
            nagi_identity_session::IdempotencyKey::new("cas-login-a").unwrap(),
        )
        .unwrap();
    assert_eq!(
        service_b.login_local(
            &caller_b,
            user_id,
            profile_id,
            None,
            nagi_identity_session::IdempotencyKey::new("cas-login-b").unwrap(),
        ),
        Err(IdentityError::StoreConflict)
    );
    let committed = IdentitySnapshot::from_json(&store.current().unwrap()).unwrap();
    let active = committed
        .sessions
        .iter()
        .filter(|session| {
            matches!(
                session.lifecycle,
                nagi_identity_session::SessionLifecycle::Active
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].session_id, created);
}

#[test]
fn caller_context_keys_are_bound_to_their_principal() {
    let store = SharedStore::default();
    let (mut service, _) = new_service(store.clone(), TestCleaner::default());
    let caller = TestCaller::new("same-context");
    let other_principal = TestCaller::with_principal("same-context", "system.other");
    recover(&mut service, &caller);
    let (user_id, profile_id) = service
        .create_local_user(&caller, metadata("User").0, metadata("Home").1)
        .unwrap();
    service
        .login_local(
            &caller,
            user_id,
            profile_id.clone(),
            None,
            nagi_identity_session::IdempotencyKey::new("caller-binding").unwrap(),
        )
        .unwrap();
    let identity = service.resolve_current_identity(&caller).unwrap();
    let before = store.load_current_state().unwrap();
    assert_eq!(
        service
            .resolve_current_identity(&other_principal)
            .unwrap_err(),
        ResolutionError::NoSession
    );
    assert!(matches!(
        service.interactive_session(&other_principal),
        Err(nagi_identity_session::InteractiveSessionError::Identity(
            ResolutionError::NoSession
        ))
    ));
    assert_eq!(store.load_current_state().unwrap(), before);
    assert_eq!(
        service
            .interactive_session(&caller)
            .unwrap()
            .identity()
            .unwrap()
            .session_id(),
        identity.session_id()
    );

    let backend = MemoryProfileStorage::default();
    let opens = backend.opens.clone();
    let mut roots = UserStorageRootAdapter::new(backend);
    assert_eq!(
        roots
            .resolve_root(
                &IdentityAccessContext::new(&identity, &other_principal),
                &profile_id,
                &mut AllowProfileRoot,
            )
            .unwrap_err(),
        StorageRootFailure::CallerMismatch
    );
    assert_eq!(opens.load(Ordering::SeqCst), 0);
}

#[test]
fn principal_mapping_fails_closed_and_never_grants_by_identifier_alone() {
    let store = SharedStore::default();
    let (mut service, _) = new_service(store, TestCleaner::default());
    let caller = TestCaller::new("principal");
    recover(&mut service, &caller);
    let (user_id, profile_id) = service
        .create_local_user(&caller, metadata("User").0, metadata("Home").1)
        .unwrap();
    service
        .login_local(
            &caller,
            user_id,
            profile_id,
            None,
            nagi_identity_session::IdempotencyKey::new("principal-login").unwrap(),
        )
        .unwrap();
    let identity = service.resolve_current_identity(&caller).unwrap();
    assert_eq!(
        resolve_capability_principal(&DenyCapabilityPrincipalAdapter, &identity),
        Err(PrincipalMappingFailure::Unavailable)
    );
    let allowed_id = PrincipalId::new("user:opaque-1").unwrap();
    assert_eq!(
        resolve_capability_principal(&FakePrincipalAdapter(Ok(allowed_id.clone())), &identity),
        Ok(allowed_id)
    );
    service.end_session(&caller, identity.session_id()).unwrap();
    assert_eq!(
        resolve_capability_principal(
            &FakePrincipalAdapter(Ok(PrincipalId::new("user:opaque-1").unwrap())),
            &identity,
        ),
        Err(PrincipalMappingFailure::StaleSession)
    );
}

#[test]
fn local_ai_reply_requires_the_original_live_desktop_lease() {
    use nagi_identity_session::{LocalAiAdmissionError, LocalAiRequestSession};
    use std::{cell::Cell, sync::Arc};

    let (mut service, clock) = new_service(SharedStore::default(), TestCleaner::default());
    let caller = TestCaller::new("local-ai-origin");
    let other_caller = TestCaller::new("local-ai-other");
    recover(&mut service, &caller);
    let (user, profile) = service
        .create_local_user(&caller, metadata("User").0, metadata("Home").1)
        .unwrap();
    let other_profile = service
        .create_profile(&caller, user, ProfileMetadata::new("Second", None).unwrap())
        .unwrap();
    let session_id = service
        .login_local(
            &caller,
            user,
            profile.clone(),
            None,
            nagi_identity_session::IdempotencyKey::new("local-ai-request-origin").unwrap(),
        )
        .unwrap();
    service
        .login_local(
            &other_caller,
            user,
            other_profile,
            Some(UnixMillis::new(200)),
            nagi_identity_session::IdempotencyKey::new("local-ai-request-other").unwrap(),
        )
        .unwrap();
    let lease = Arc::new(
        service
            .interactive_session(&caller)
            .unwrap()
            .revalidation_handle()
            .unwrap(),
    );
    let other_lease = Arc::new(
        service
            .interactive_session(&other_caller)
            .unwrap()
            .revalidation_handle()
            .unwrap(),
    );
    // A live Session alone cannot produce a spawn or reply binding.
    assert!(matches!(
        LocalAiRequestSession::accept(&lease, || Err::<(), _>("broker occupied")),
        Err(LocalAiAdmissionError::Broker("broker occupied"))
    ));
    let calls = Cell::new(0);
    let admit = |value| {
        calls.set(value);
        Ok::<_, ()>(())
    };
    let (request, ()) = LocalAiRequestSession::accept(&lease, || admit(1)).unwrap();
    assert_eq!(
        request.deliver(&other_lease, || calls.set(99)),
        Err(ResolutionError::Denied)
    );
    assert_eq!(calls.get(), 1);

    let (request, ()) = LocalAiRequestSession::accept(&lease, || admit(2)).unwrap();
    assert_eq!(request.revalidate_before_spawn(&Arc::clone(&lease)), Ok(()));
    let starts = Cell::new(0);
    let enqueue = || {
        starts.set(starts.get() + 1);
        Ok::<_, ()>(37)
    };
    assert_eq!(request.admit_spawn(&lease, enqueue), Ok(37));
    assert_eq!(
        request.admit_spawn(&other_lease, enqueue),
        Err(LocalAiAdmissionError::Session(ResolutionError::Denied))
    );
    assert_eq!(
        request.admit_spawn(&lease, || Err::<(), _>("start cancelled")),
        Err(LocalAiAdmissionError::Broker("start cancelled"))
    );
    assert_eq!(
        request.revalidate_before_spawn(&other_lease),
        Err(ResolutionError::Denied)
    );
    assert_eq!(
        request.deliver(&Arc::clone(&lease), || calls.set(3)),
        Ok(())
    );

    let (request, ()) = LocalAiRequestSession::accept(&lease, || admit(4)).unwrap();
    let (late_reply, ()) = LocalAiRequestSession::accept(&lease, || Ok::<_, ()>(())).unwrap();
    let (expiring, ()) = LocalAiRequestSession::accept(&other_lease, || admit(5)).unwrap();
    assert_eq!(
        service.end_session(&caller, &session_id),
        Ok(EndSessionResult::Ended)
    );
    assert_eq!(
        request.revalidate_before_spawn(&lease),
        Err(ResolutionError::Ended)
    );
    assert_eq!(
        request.admit_spawn(&lease, enqueue),
        Err(LocalAiAdmissionError::Session(ResolutionError::Ended))
    );
    assert_eq!(starts.get(), 1);
    assert_eq!(
        request.deliver(&lease, || calls.set(99)),
        Err(ResolutionError::Ended)
    );
    assert!(matches!(
        LocalAiRequestSession::accept(&lease, || admit(99)),
        Err(LocalAiAdmissionError::Session(ResolutionError::Ended))
    ));

    service
        .login_local(
            &caller,
            user,
            profile,
            None,
            nagi_identity_session::IdempotencyKey::new("local-ai-request-relogin").unwrap(),
        )
        .unwrap();
    let new_lease = Arc::new(
        service
            .interactive_session(&caller)
            .unwrap()
            .revalidation_handle()
            .unwrap(),
    );
    assert_eq!(
        late_reply.revalidate_before_spawn(&new_lease),
        Err(ResolutionError::Denied)
    );
    assert_eq!(
        late_reply.deliver(&new_lease, || calls.set(99)),
        Err(ResolutionError::Denied)
    );
    assert_eq!(calls.get(), 5);
    let (new_request, ()) = LocalAiRequestSession::accept(&new_lease, || Ok::<_, ()>(())).unwrap();
    assert_eq!(new_request.deliver(&new_lease, || calls.set(6)), Ok(()));

    clock.set(200);
    assert_eq!(
        expiring.revalidate_before_spawn(&other_lease),
        Err(ResolutionError::Expired)
    );
    assert_eq!(
        expiring.deliver(&other_lease, || calls.set(99)),
        Err(ResolutionError::Expired)
    );
    assert_eq!(calls.get(), 6);
}

#[test]
fn expiry_is_deterministic_and_stale_sessions_do_not_resolve() {
    let store = SharedStore::default();
    let (mut service, clock) = new_service(store, TestCleaner::default());
    let caller = TestCaller::new("expiry");
    recover(&mut service, &caller);
    let (user_id, profile_id) = service
        .create_local_user(&caller, metadata("User").0, metadata("Home").1)
        .unwrap();
    let session = service
        .login_local(
            &caller,
            user_id,
            profile_id,
            Some(UnixMillis::new(200)),
            nagi_identity_session::IdempotencyKey::new("expiry-login").unwrap(),
        )
        .unwrap();
    clock.set(200);
    assert_eq!(
        service.resolve_current_identity(&caller).unwrap_err(),
        ResolutionError::Expired
    );
    assert_eq!(
        service.end_session(&caller, &session).unwrap(),
        EndSessionResult::AlreadyEnded
    );
}

#[test]
fn duplicate_concurrent_login_returns_one_current_session_and_end_is_idempotent() {
    let store = SharedStore::default();
    let (mut service, _) = new_service(store, TestCleaner::default());
    let caller = TestCaller::new("concurrent");
    recover(&mut service, &caller);
    let (user_id, profile_id) = service
        .create_local_user(&caller, metadata("User").0, metadata("Home").1)
        .unwrap();
    let service = Arc::new(Mutex::new(service));
    let threads = (0..8)
        .map(|_| {
            let service = Arc::clone(&service);
            let caller = caller.clone();
            let profile_id = profile_id.clone();
            thread::spawn(move || {
                service
                    .lock()
                    .unwrap()
                    .login_local(
                        &caller,
                        user_id,
                        profile_id,
                        None,
                        nagi_identity_session::IdempotencyKey::new("same-request").unwrap(),
                    )
                    .unwrap()
            })
        })
        .collect::<Vec<_>>();
    let sessions = threads
        .into_iter()
        .map(|thread| thread.join().unwrap())
        .collect::<Vec<_>>();
    assert!(sessions.iter().all(|session| session == &sessions[0]));
    assert_eq!(
        service
            .lock()
            .unwrap()
            .snapshot()
            .sessions
            .iter()
            .filter(|s| {
                s.kind == nagi_identity_session::SessionKind::LocalUser
                    && matches!(s.lifecycle, nagi_identity_session::SessionLifecycle::Active)
            })
            .count(),
        1
    );
    assert_eq!(
        service
            .lock()
            .unwrap()
            .end_session(&caller, &sessions[0])
            .unwrap(),
        EndSessionResult::Ended
    );
    assert_eq!(
        service
            .lock()
            .unwrap()
            .end_session(&caller, &sessions[0])
            .unwrap(),
        EndSessionResult::AlreadyEnded
    );
}

#[test]
fn failed_snapshot_publication_never_announces_a_committed_user() {
    use nagi_identity_session::{IdentityEvent, IdentityEventKind, IdentityEventSink};

    #[derive(Clone, Default)]
    struct Events(Arc<Mutex<Vec<IdentityEventKind>>>);

    impl IdentityEventSink for Events {
        fn emit(&mut self, event: &IdentityEvent) -> bool {
            self.0.lock().unwrap().push(event.kind);
            true
        }
    }

    for fault in [CommitFault::BeforeRename, CommitFault::DirectorySync] {
        let store = SharedStore::default();
        let events = Events::default();
        let caller = TestCaller::new("snapshot-publication");
        let mut service = IdentityService::new(
            store.clone(),
            TestIds::default(),
            TestClock(Arc::new(AtomicU64::new(100))),
            TestAuthorizer::default(),
            TestCleaner::default(),
            events.clone(),
        );
        service.recover(&caller).unwrap();
        let previous = store.current_version().unwrap();
        events.0.lock().unwrap().clear();
        store.0.lock().unwrap().next_commit_fault = Some(fault);

        assert_eq!(
            service.create_local_user(&caller, metadata("User").0, metadata("Home").1),
            Err(IdentityError::StoreUnavailable)
        );
        assert!(service.snapshot().users.is_empty());
        assert_eq!(
            *events.0.lock().unwrap(),
            [IdentityEventKind::PersistenceCommitFailed]
        );

        let visible = store.load_current().unwrap().unwrap();
        let snapshot = IdentitySnapshot::from_json(&visible.bytes).unwrap();
        let published = fault == CommitFault::DirectorySync;
        assert_eq!(snapshot.users.len(), usize::from(published));
        assert_eq!(visible.version.get(), previous.get() + u64::from(published));
    }
}

#[test]
fn interrupted_commit_preserves_the_previous_complete_snapshot() {
    let store = SharedStore::default();
    let (mut service, _) = new_service(store.clone(), TestCleaner::default());
    let caller = TestCaller::new("write");
    recover(&mut service, &caller);
    let before = store.current().unwrap();
    store.fail_next_commit();
    assert_eq!(
        service.create_local_user(&caller, metadata("User").0, metadata("Home").1),
        Err(IdentityError::StoreUnavailable)
    );
    assert_eq!(store.current().unwrap(), before);
    assert!(service.snapshot().users.is_empty());
}

#[test]
fn corrupt_and_unknown_state_is_rejected_or_recovers_only_from_last_known_good() {
    let broken = IdentitySnapshot::from_json(b"{\"schema_version\":1").unwrap_err();
    assert_eq!(broken, nagi_identity_session::SnapshotError::Malformed);

    let mut unsupported = serde_json::to_value(IdentitySnapshot::empty()).unwrap();
    unsupported["schema_version"] = serde_json::json!(99);
    let unsupported = serde_json::to_vec(&unsupported).unwrap();
    assert_eq!(
        IdentitySnapshot::from_json(&unsupported).unwrap_err(),
        nagi_identity_session::SnapshotError::UnsupportedVersion(99)
    );

    let store = SharedStore::default();
    let (mut service, _) = new_service(store.clone(), TestCleaner::default());
    let caller = TestCaller::new("recover");
    recover(&mut service, &caller);
    service
        .create_local_user(&caller, metadata("User").0, metadata("Home").1)
        .unwrap();
    store.corrupt_current(b"truncated".to_vec());

    let (mut recovered, _) = new_service(store, TestCleaner::default());
    let report = recovered.recover(&caller).unwrap();
    assert_eq!(report.source, RecoverySource::LastKnownGood);
    assert!(recovered.snapshot().users.is_empty());
    assert_eq!(
        recovered.resolve_current_identity(&caller).unwrap_err(),
        ResolutionError::NoSession
    );
}

#[test]
fn corrupt_state_without_a_valid_backup_does_not_guess_an_identity() {
    let store = SharedStore::default();
    store.corrupt_current(b"not-json".to_vec());
    let (mut service, _) = new_service(store, TestCleaner::default());
    let caller = TestCaller::new("corrupt");
    assert_eq!(service.recover(&caller), Err(IdentityError::CorruptState));
    assert_eq!(
        service.resolve_current_identity(&caller).unwrap_err(),
        ResolutionError::Unavailable
    );
}

#[test]
fn recovery_rejects_missing_current_and_lkg_after_a_prior_commit() {
    let store = SharedStore::default();
    let caller = TestCaller::new("missing-current-and-lkg");
    let (mut writer, _) = new_service(store.clone(), TestCleaner::default());
    recover(&mut writer, &caller);
    writer
        .create_local_user(&caller, metadata("Owner").0, metadata("Home").1)
        .unwrap();
    {
        let mut state = store.0.lock().unwrap();
        assert!(state.high_water_version.is_some());
        state.current = None;
        state.last_good = None;
    }

    let (mut recovered, _) = new_service(store.clone(), TestCleaner::default());
    assert_eq!(
        recovered.recover(&caller),
        Err(IdentityError::CorruptState),
        "a previously committed store with no recoverable snapshot must not reset to empty"
    );
    assert!(store.current().is_none());
}

#[test]
fn recovery_rejects_current_payload_version_mismatched_with_high_water() {
    let store = SharedStore::default();
    let caller = TestCaller::new("current-version-high-water-mismatch");
    let (mut initial, _) = new_service(store.clone(), TestCleaner::default());
    recover(&mut initial, &caller);

    {
        let mut state = store.0.lock().unwrap();
        let high_water = state.high_water_version.unwrap();
        state.current.as_mut().unwrap().version = SnapshotVersion::new(high_water.get() + 1);
    }

    let (mut restarted, _) = new_service(store, TestCleaner::default());
    assert_eq!(
        restarted.recover(&caller),
        Err(IdentityError::StoreUnavailable)
    );
}

#[test]
fn recovery_rejects_lkg_version_above_high_water() {
    let store = SharedStore::default();
    let caller = TestCaller::new("lkg-version-above-high-water");
    let (mut writer, _) = new_service(store.clone(), TestCleaner::default());
    recover(&mut writer, &caller);
    writer
        .create_local_user(&caller, metadata("Owner").0, metadata("Profile").1)
        .unwrap();

    {
        let mut state = store.0.lock().unwrap();
        let high_water = state.high_water_version.unwrap();
        state.last_good.as_mut().unwrap().version = SnapshotVersion::new(high_water.get() + 1);
    }

    let (mut restarted, _) = new_service(store, TestCleaner::default());
    assert_eq!(
        restarted.recover(&caller),
        Err(IdentityError::StoreUnavailable)
    );
}

#[test]
fn lkg_selected_at_equal_high_water_still_marks_profile_history_incomplete() {
    let store = SharedStore::default();
    let caller = TestCaller::new("lkg-equal-high-water-history");
    let (mut writer, _) = new_service(store.clone(), TestCleaner::default());
    recover(&mut writer, &caller);
    let (user_id, profile_id) = writer
        .create_local_user(&caller, metadata("Owner").0, metadata("Profile").1)
        .unwrap();

    {
        let mut state = store.0.lock().unwrap();
        let same_generation = state.current.as_ref().unwrap().clone();
        assert_eq!(Some(same_generation.version), state.high_water_version);
        state.last_good = Some(same_generation);
        state.current.as_mut().unwrap().bytes = b"corrupt-current".to_vec();
    }

    let (mut restarted, _) = new_service(store, TestCleaner::default());
    assert_eq!(
        restarted.recover(&caller).unwrap().source,
        RecoverySource::LastKnownGood
    );
    assert!(!restarted.snapshot().profile_id_history_complete);
    assert_eq!(
        restarted.create_profile(
            &caller,
            user_id,
            ProfileMetadata::new("Blocked new profile", None).unwrap()
        ),
        Err(IdentityError::ProfileHistoryIncomplete)
    );
    assert!(restarted
        .login_local(
            &caller,
            user_id,
            profile_id,
            None,
            nagi_identity_session::IdempotencyKey::new("existing-login-after-equal-lkg").unwrap()
        )
        .is_ok());
}

#[test]
fn recovery_rejects_corrupt_lkg_when_current_is_missing() {
    let store = SharedStore::default();
    let caller = TestCaller::new("corrupt-lkg-with-missing-current");
    let (mut writer, _) = new_service(store.clone(), TestCleaner::default());
    recover(&mut writer, &caller);
    writer
        .create_local_user(&caller, metadata("Owner").0, metadata("Home").1)
        .unwrap();
    store.lose_current();
    {
        let mut state = store.0.lock().unwrap();
        state.last_good.as_mut().unwrap().bytes = b"corrupt-lkg".to_vec();
    }

    let (mut recovered, _) = new_service(store, TestCleaner::default());
    assert_eq!(recovered.recover(&caller), Err(IdentityError::CorruptState));
}

#[test]
fn restart_ends_sessions_and_does_not_reuse_old_session_ids() {
    let store = SharedStore::default();
    let cleaner = TestCleaner::default();
    let cleaned = cleaner.cleaned.clone();
    let (mut service, _) = new_service(store.clone(), cleaner);
    let caller = TestCaller::new("restart");
    recover(&mut service, &caller);
    let (user_id, profile_id) = service
        .create_local_user(&caller, metadata("User").0, metadata("Home").1)
        .unwrap();
    let old_session = service
        .login_local(
            &caller,
            user_id,
            profile_id.clone(),
            None,
            nagi_identity_session::IdempotencyKey::new("before-restart").unwrap(),
        )
        .unwrap();

    let (mut after_restart, _) = new_service(store, TestCleaner::default());
    let report = after_restart.recover(&caller).unwrap();
    assert_eq!(report.source, RecoverySource::Current);
    assert_eq!(report.interrupted_sessions_ended, 1);
    assert_eq!(
        after_restart.resolve_current_identity(&caller).unwrap_err(),
        ResolutionError::NoSession
    );
    let next_session = after_restart
        .login_local(
            &caller,
            user_id,
            profile_id,
            None,
            nagi_identity_session::IdempotencyKey::new("after-restart").unwrap(),
        )
        .unwrap();
    assert_ne!(next_session, old_session);
    assert_eq!(old_session.as_str(), "session_epoch.3_s1");
    assert!(cleaned.lock().unwrap().is_empty());
}

#[test]
fn entropy_failure_and_cross_user_profile_use_fail_closed() {
    let store = SharedStore::default();
    let (mut service, _) = new_service(store, TestCleaner::default());
    let caller_a = TestCaller::new("a");
    let caller_b = TestCaller::new("b");
    service.recover(&caller_a).unwrap();
    let (user_a, profile_a) = service
        .create_local_user(&caller_a, metadata("A").0, metadata("A").1)
        .unwrap();
    let (user_b, _profile_b) = service
        .create_local_user(&caller_b, metadata("B").0, metadata("B").1)
        .unwrap();
    assert_ne!(user_a, user_b);
    assert_eq!(
        service.login_local(
            &caller_b,
            user_b,
            profile_a,
            None,
            nagi_identity_session::IdempotencyKey::new("cross-user").unwrap(),
        ),
        Err(IdentityError::ProfileOwnershipMismatch)
    );

    let (store, _ids, _clock, mut policy, cleaner, events) = service
        .into_parts()
        .unwrap_or_else(|_| panic!("inactive issuer should yield its store parts"));
    let mut service = IdentityService::new(
        store,
        FailingIds,
        TestClock(Arc::new(AtomicU64::new(100))),
        std::mem::take(&mut policy),
        cleaner,
        events,
    );
    service.recover(&caller_a).unwrap();
    assert_eq!(
        service.create_profile(
            &caller_a,
            user_a,
            ProfileMetadata::new("Entropy", None).unwrap(),
        ),
        Err(IdentityError::IdSourceUnavailable)
    );
}

struct FailingIds;

impl IdentityIdSource for FailingIds {
    fn next_user_id(&mut self) -> Result<UserId, IdSourceFailure> {
        Err(IdSourceFailure::Unavailable)
    }
    fn next_profile_id(&mut self) -> Result<ProfileId, IdSourceFailure> {
        Err(IdSourceFailure::Unavailable)
    }
    fn next_session_id(&mut self) -> Result<SessionId, IdSourceFailure> {
        Err(IdSourceFailure::Unavailable)
    }
}

#[test]
fn test_fake_store_keeps_schema_bounded_and_rejects_unknown_fields() {
    let mut store = InMemorySnapshotStore::default();
    let snapshot = IdentitySnapshot::empty();
    store
        .commit_atomic(None, &snapshot.to_json().unwrap())
        .unwrap();
    let mut unknown = serde_json::to_value(snapshot).unwrap();
    unknown["credential"] = serde_json::json!("not-allowed");
    assert_eq!(
        IdentitySnapshot::from_json(&serde_json::to_vec(&unknown).unwrap()).unwrap_err(),
        nagi_identity_session::SnapshotError::Malformed
    );
}

#[test]
fn denied_profile_root_access_never_calls_the_storage_backend() {
    let (mut service, _) = new_service(SharedStore::default(), TestCleaner::default());
    let caller = TestCaller::new("denied-root");
    recover(&mut service, &caller);
    let (user_id, profile_id) = service
        .create_local_user(&caller, metadata("User").0, metadata("Home").1)
        .unwrap();
    service
        .login_local(
            &caller,
            user_id,
            profile_id.clone(),
            None,
            nagi_identity_session::IdempotencyKey::new("root-login").unwrap(),
        )
        .unwrap();
    let identity = service.resolve_current_identity(&caller).unwrap();
    let backend = MemoryProfileStorage::default();
    let opens = backend.opens.clone();
    let mut roots = UserStorageRootAdapter::new(backend);
    assert_eq!(
        roots
            .resolve_root(
                &IdentityAccessContext::new(&identity, &caller),
                &profile_id,
                &mut DenyProfileRoot,
            )
            .unwrap_err(),
        StorageRootFailure::Denied
    );
    assert_eq!(opens.load(Ordering::SeqCst), 0);
}

#[test]
fn provider_subject_resolution_preserves_the_stable_local_user_id() {
    struct OfflineProvider(UserId);
    impl IdentityProvider for OfflineProvider {
        fn resolve_subject(
            &self,
            subject: &ProviderSubjectRef,
        ) -> Result<Option<UserId>, ProviderLookupFailure> {
            assert_eq!(subject.provider(), "local-fixture");
            assert_eq!(subject.subject(), "fixture-subject");
            Ok(Some(self.0))
        }
    }

    let stable = UserId::new(42).unwrap();
    let external = ProviderSubjectRef::new("local-fixture", "fixture-subject").unwrap();
    assert!(!format!("{external:?}").contains("fixture-subject"));
    assert_eq!(
        OfflineProvider(stable).resolve_subject(&external),
        Ok(Some(stable))
    );
    assert_eq!(stable.to_model().0, 42);
}

#[test]
fn login_authorization_denial_publishes_no_session() {
    let store = SharedStore::default();
    let (mut setup, _) = new_service(store.clone(), TestCleaner::default());
    let caller = TestCaller::new("denied-login");
    recover(&mut setup, &caller);
    let (user_id, profile_id) = setup
        .create_local_user(&caller, metadata("User").0, metadata("Home").1)
        .unwrap();
    let (mut service, _) = new_service_with_authorizer(
        store,
        TestCleaner::default(),
        TestAuthorizer {
            denied: Some(IdentityAction::LoginLocalUser),
            unavailable: None,
            ..TestAuthorizer::default()
        },
    );
    service.recover(&caller).unwrap();
    assert_eq!(
        service.login_local(
            &caller,
            user_id,
            profile_id,
            None,
            nagi_identity_session::IdempotencyKey::new("denied").unwrap(),
        ),
        Err(IdentityError::AuthorizationDenied)
    );
    assert!(service.snapshot().sessions.is_empty());
}

#[test]
fn failed_post_commit_session_rollback_is_exposed_and_owner_can_retry_cancellation() {
    let store = SharedStore::default();
    let caller = TestCaller::new("post-commit-rollback-failure");
    let (mut setup, _) = new_service(store.clone(), TestCleaner::default());
    recover(&mut setup, &caller);
    let (user_id, profile_id) = setup
        .create_local_user(&caller, metadata("User").0, metadata("Home").1)
        .unwrap();

    let authorizer = TestAuthorizer {
        deny_once: Some(IdentityAction::ResolveCurrentIdentity),
        fail_commit_on_denial: Some((IdentityAction::ResolveCurrentIdentity, store.clone())),
        ..TestAuthorizer::default()
    };
    let (mut service, _) =
        new_service_with_authorizer(store.clone(), TestCleaner::default(), authorizer);
    service.recover(&caller).unwrap();
    let first_login = service.login_local(
        &caller,
        user_id,
        profile_id.clone(),
        None,
        nagi_identity_session::IdempotencyKey::new("rollback-fails").unwrap(),
    );
    assert_eq!(first_login, Err(IdentityError::StoreUnavailable));

    let session_id = service.snapshot().sessions[0].session_id.clone();
    assert!(matches!(
        service.snapshot().sessions[0].lifecycle,
        nagi_identity_session::SessionLifecycle::Active
    ));
    assert!(
        matches!(
            service.resolve_current_identity(&caller),
            Err(ResolutionError::NoSession)
        ),
        "a durable Active record without the published lease is not authority"
    );
    assert_eq!(
        service.login_local(
            &caller,
            user_id,
            profile_id.clone(),
            None,
            nagi_identity_session::IdempotencyKey::new("retry-before-cancel").unwrap(),
        ),
        Err(IdentityError::ProfileAlreadyActive)
    );

    assert_eq!(
        service.end_session(&caller, &session_id),
        Ok(EndSessionResult::Ended),
        "the recorded owner can retry cancellation without an active caller map or lease"
    );
    assert!(matches!(
        service.resolve_current_identity(&caller),
        Err(ResolutionError::Ended)
    ));
    assert!(matches!(
        IdentitySnapshot::from_json(&store.current().unwrap())
            .unwrap()
            .sessions[0]
            .lifecycle,
        nagi_identity_session::SessionLifecycle::Ended { .. }
    ));
    let next = service
        .login_local(
            &caller,
            user_id,
            profile_id,
            None,
            nagi_identity_session::IdempotencyKey::new("login-after-cancel").unwrap(),
        )
        .unwrap();
    assert_eq!(
        service
            .resolve_current_identity(&caller)
            .unwrap()
            .session_id(),
        &next
    );
}

#[test]
fn cancelling_orphaned_session_preserves_another_current_session_for_the_caller() {
    let store = SharedStore::default();
    let caller = TestCaller::new("orphan-cancel-preserves-current");
    let (mut setup, _) = new_service(store.clone(), TestCleaner::default());
    recover(&mut setup, &caller);
    let (user_id, orphan_profile) = setup
        .create_local_user(&caller, metadata("User").0, metadata("Home").1)
        .unwrap();
    let current_profile = setup
        .create_profile(
            &caller,
            user_id,
            ProfileMetadata::new("Work", Some("en-US".to_owned())).unwrap(),
        )
        .unwrap();

    let authorizer = TestAuthorizer {
        deny_once: Some(IdentityAction::ResolveCurrentIdentity),
        fail_commit_on_denial: Some((IdentityAction::ResolveCurrentIdentity, store.clone())),
        ..TestAuthorizer::default()
    };
    let (mut service, _) = new_service_with_authorizer(store, TestCleaner::default(), authorizer);
    service.recover(&caller).unwrap();
    assert_eq!(
        service.login_local(
            &caller,
            user_id,
            orphan_profile,
            None,
            nagi_identity_session::IdempotencyKey::new("orphan-before-current").unwrap(),
        ),
        Err(IdentityError::StoreUnavailable)
    );
    let orphan_session = service.snapshot().sessions[0].session_id.clone();
    assert!(matches!(
        service.resolve_current_identity(&caller),
        Err(ResolutionError::NoSession)
    ));

    let current_session = service
        .login_local(
            &caller,
            user_id,
            current_profile,
            None,
            nagi_identity_session::IdempotencyKey::new("current-after-orphan").unwrap(),
        )
        .unwrap();
    let current = service.interactive_session(&caller).unwrap();
    let current_handle = current.revalidation_handle().unwrap();
    assert_eq!(
        current_handle.try_live_snapshot().unwrap().status(),
        LiveStatus::Live
    );

    assert_eq!(
        service.end_session(&caller, &orphan_session),
        Ok(EndSessionResult::Ended)
    );
    assert_eq!(
        service
            .resolve_current_identity(&caller)
            .unwrap()
            .session_id(),
        &current_session,
        "ending an older orphan must not replace the caller's current Session"
    );
    assert!(current_handle.check_live().is_ok());
    assert!(matches!(
        service
            .snapshot()
            .sessions
            .iter()
            .find(|session| session.session_id == current_session)
            .unwrap()
            .lifecycle,
        nagi_identity_session::SessionLifecycle::Active
    ));
}

#[test]
fn expired_session_is_ended_before_a_new_session_becomes_current() {
    let (mut service, clock) = new_service(SharedStore::default(), TestCleaner::default());
    let caller = TestCaller::new("replace-expired");
    recover(&mut service, &caller);
    let (user_id, profile_id) = service
        .create_local_user(&caller, metadata("User").0, metadata("Home").1)
        .unwrap();
    let old = service
        .login_local(
            &caller,
            user_id,
            profile_id.clone(),
            Some(UnixMillis::new(150)),
            nagi_identity_session::IdempotencyKey::new("old-session").unwrap(),
        )
        .unwrap();
    let stale_identity = service.resolve_current_identity(&caller).unwrap();
    clock.set(150);
    let new = service
        .login_local(
            &caller,
            user_id,
            profile_id,
            None,
            nagi_identity_session::IdempotencyKey::new("new-session").unwrap(),
        )
        .unwrap();
    assert_ne!(old, new);
    assert!(!stale_identity.is_live());
    assert_eq!(
        service
            .resolve_current_identity(&caller)
            .unwrap()
            .session_id(),
        &new
    );
}

#[test]
fn migration_requires_an_explicit_converter_and_validates_its_output() {
    struct TestMigrator;
    impl IdentitySnapshotMigrator for TestMigrator {
        fn migrate_to_current(
            &self,
            source_version: u32,
            source: &[u8],
        ) -> Result<Vec<u8>, MigrationFailure> {
            if source_version != 0 {
                return Err(MigrationFailure::UnsupportedVersion);
            }
            let mut value: serde_json::Value =
                serde_json::from_slice(source).map_err(|_| MigrationFailure::InvalidLegacyState)?;
            value["schema_version"] = serde_json::json!(1);
            serde_json::to_vec(&value).map_err(|_| MigrationFailure::InvalidLegacyState)
        }
    }

    let mut legacy = serde_json::to_value(IdentitySnapshot::empty()).unwrap();
    legacy["schema_version"] = serde_json::json!(0);
    let legacy = serde_json::to_vec(&legacy).unwrap();
    let migrated = decode_snapshot_with_migration(&legacy, &TestMigrator).unwrap();
    assert_eq!(migrated.schema_version, 1);
    assert!(
        IdentitySnapshot::from_json(&legacy).unwrap_err()
            == nagi_identity_session::SnapshotError::UnsupportedVersion(0)
    );
    assert!(
        !migrated.profile_id_history_complete,
        "schema conversion alone cannot assert complete ProfileId history"
    );
    assert_eq!(
        decode_snapshot_with_migration(&legacy, &NoIdentitySnapshotMigrator),
        Err(nagi_identity_session::SnapshotError::MigrationFailed)
    );
}

// Mapping adapters may execute callbacks; success must not publish a stale identity.
struct MappingCallback<F: Fn()> {
    callback: F,
    calls: Arc<AtomicUsize>,
}

impl<F: Fn()> CapabilityPrincipalAdapter for MappingCallback<F> {
    fn principal_for(
        &self,
        _identity: &ResolvedIdentity,
    ) -> Result<PrincipalId, PrincipalMappingFailure> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        (self.callback)();
        PrincipalId::new("system.mapped").map_err(|_| PrincipalMappingFailure::Denied)
    }
}

#[test]
fn mapping_callback_expiry_must_reject_success() {
    let (mut service, clock) = new_service(SharedStore::default(), TestCleaner::default());
    let caller = TestCaller::new("mapping-expiry");
    recover(&mut service, &caller);
    service
        .create_guest_session(
            &caller,
            Some(UnixMillis::new(200)),
            nagi_identity_session::IdempotencyKey::new("map-expiry").unwrap(),
        )
        .unwrap();
    let identity = service.resolve_current_identity(&caller).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let adapter = MappingCallback {
        callback: || clock.set(200),
        calls: calls.clone(),
    };
    let result = resolve_capability_principal(&adapter, &identity);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(!identity.is_live());
    assert_eq!(result, Err(PrincipalMappingFailure::StaleSession));
}

#[test]
fn mapping_callback_logout_must_reject_success() {
    let (mut service, _) = new_service(SharedStore::default(), TestCleaner::default());
    let caller = TestCaller::new("mapping-logout");
    recover(&mut service, &caller);
    let session = service
        .create_guest_session(
            &caller,
            None,
            nagi_identity_session::IdempotencyKey::new("map-logout").unwrap(),
        )
        .unwrap();
    let identity = service.resolve_current_identity(&caller).unwrap();
    let service = std::cell::RefCell::new(service);
    let calls = Arc::new(AtomicUsize::new(0));
    let adapter = MappingCallback {
        callback: || {
            service.borrow_mut().end_session(&caller, &session).unwrap();
        },
        calls: calls.clone(),
    };
    let result = resolve_capability_principal(&adapter, &identity);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(!identity.is_live());
    assert_eq!(result, Err(PrincipalMappingFailure::StaleSession));
}

#[derive(Default)]
struct CountingBackend {
    inner: MemoryProfileStorage,
    reads: usize,
    writes: usize,
}
impl ProfileStorageBackend for CountingBackend {
    type Root = MemoryRoot;
    fn open_profile_root(
        &mut self,
        user: Option<UserId>,
        profile: &ProfileId,
    ) -> Result<Self::Root, StorageRootFailure> {
        self.inner.open_profile_root(user, profile)
    }
    fn read_object(
        &mut self,
        root: &Self::Root,
        object: ObjectId,
    ) -> Result<Vec<u8>, StorageRootFailure> {
        self.reads += 1;
        self.inner.read_object(root, object)
    }
    fn write_object(
        &mut self,
        root: &Self::Root,
        object: ObjectId,
        data: &[u8],
    ) -> Result<(), StorageRootFailure> {
        self.writes += 1;
        self.inner.write_object(root, object, data)
    }
}
struct CountingPrincipal(Arc<AtomicUsize>);
impl CapabilityPrincipalAdapter for CountingPrincipal {
    fn principal_for(&self, _: &ResolvedIdentity) -> Result<PrincipalId, PrincipalMappingFailure> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(PrincipalId::new("system.probe").unwrap())
    }
}
#[test]
fn recovery_by_b_must_revoke_a_before_backend_access() {
    let store = SharedStore::default();
    let (mut a, _) = new_service(store.clone(), TestCleaner::default());
    let caller = TestCaller::new("cross-instance");
    recover(&mut a, &caller);
    let (user, profile) = a
        .create_local_user(&caller, metadata("User").0, metadata("Home").1)
        .unwrap();
    a.login_local(
        &caller,
        user,
        profile.clone(),
        None,
        nagi_identity_session::IdempotencyKey::new("cross-instance").unwrap(),
    )
    .unwrap();
    let context = a.interactive_session(&caller).unwrap();
    let revalidation = context.revalidation_handle().unwrap();
    let identity = context.identity().unwrap();
    let access = IdentityAccessContext::new(identity, &caller);
    let mut roots = UserStorageRootAdapter::new(CountingBackend::default());
    let mut auth = AllowProfileRoot;
    let handle = roots.resolve_root(&access, &profile, &mut auth).unwrap();
    roots
        .write_object(
            &access,
            &handle,
            &profile,
            ObjectId(1),
            b"before",
            &mut auth,
        )
        .unwrap();
    let (mut b, _) = new_service(store.clone(), TestCleaner::default());
    assert_eq!(b.recover(&caller).unwrap().interrupted_sessions_ended, 1);
    assert_eq!(
        revalidation.try_live_snapshot().unwrap().status(),
        LiveStatus::Live,
        "a zero-wait lease snapshot does not read another issuer's durable recovery"
    );
    assert!(revalidation.check_live().is_err());
    let saved = IdentitySnapshot::from_json(&store.current().unwrap()).unwrap();
    assert!(matches!(
        saved.sessions[0].lifecycle,
        nagi_identity_session::SessionLifecycle::Ended { .. }
    ));
    let read = roots.read_object(&access, &handle, &profile, ObjectId(1), &mut auth);
    let write = roots.write_object(&access, &handle, &profile, ObjectId(1), b"after", &mut auth);
    let calls = Arc::new(AtomicUsize::new(0));
    let mapping = resolve_capability_principal(&CountingPrincipal(calls.clone()), identity);
    let current_mapping =
        a.capability_principal_for_current(&caller, &CountingPrincipal(calls.clone()));
    let backend = roots.into_backend();
    eprintln!("B persisted Ended; A live={}; read={read:?}; write={write:?}; mapping={mapping:?}; current_mapping={current_mapping:?}; reads={}; writes={} (1 setup write); mapping_calls={}", identity.is_live(), backend.reads, backend.writes, calls.load(Ordering::SeqCst));
    assert_eq!(
        (
            read,
            write,
            mapping,
            current_mapping,
            backend.reads,
            backend.writes,
            calls.load(Ordering::SeqCst)
        ),
        (
            Err(StorageRootFailure::StaleSession),
            Err(StorageRootFailure::StaleSession),
            Err(PrincipalMappingFailure::StaleSession),
            Err(PrincipalMappingFailure::StaleSession),
            0,
            1,
            0
        )
    );
}

#[test]
fn store_read_failure_must_deny_existing_identity_before_backend() {
    let store = SharedStore::default();
    let (mut service, _) = new_service(store.clone(), TestCleaner::default());
    let caller = TestCaller::new("unreadable-store");
    recover(&mut service, &caller);
    let (user, profile) = service
        .create_local_user(&caller, metadata("User").0, metadata("Home").1)
        .unwrap();
    service
        .login_local(
            &caller,
            user,
            profile.clone(),
            None,
            nagi_identity_session::IdempotencyKey::new("unreadable-store").unwrap(),
        )
        .unwrap();
    let identity = service.resolve_current_identity(&caller).unwrap();
    let access = IdentityAccessContext::new(&identity, &caller);
    let mut roots = UserStorageRootAdapter::new(CountingBackend::default());
    let mut auth = AllowProfileRoot;
    let handle = roots.resolve_root(&access, &profile, &mut auth).unwrap();
    store.0.lock().unwrap().fail_reads = true;
    assert_eq!(
        service.resolve_current_identity(&caller).unwrap_err(),
        ResolutionError::Unavailable
    );
    let read = roots.read_object(&access, &handle, &profile, ObjectId(1), &mut auth);
    let write = roots.write_object(&access, &handle, &profile, ObjectId(1), b"after", &mut auth);
    let calls = Arc::new(AtomicUsize::new(0));
    let mapping = resolve_capability_principal(&CountingPrincipal(calls.clone()), &identity);
    let backend = roots.into_backend();
    assert_eq!(
        (
            read,
            write,
            mapping,
            backend.reads,
            backend.writes,
            calls.load(Ordering::SeqCst)
        ),
        (
            Err(StorageRootFailure::Unavailable),
            Err(StorageRootFailure::Unavailable),
            Err(PrincipalMappingFailure::Unavailable),
            0,
            0,
            0
        )
    );

    store.0.lock().unwrap().fail_reads = false;
    assert_eq!(identity.check_live(), Ok(()));
    let mut recovered_roots = UserStorageRootAdapter::new(CountingBackend::default());
    recovered_roots
        .resolve_root(&access, &profile, &mut auth)
        .expect("a temporary current-store read failure must not revoke the Session");
    assert_eq!(
        resolve_capability_principal(&CountingPrincipal(calls.clone()), &identity),
        Ok(PrincipalId::new("system.probe").unwrap())
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

struct CallbackRootAuthorizer<F: FnMut()>(F);
impl<F: FnMut()> ProfileRootAuthorizer for CallbackRootAuthorizer<F> {
    fn authorize_profile_root(
        &mut self,
        _: &dyn TrustedCallerContext,
        _: &ResolvedIdentity,
        _: &ProfileId,
    ) -> Result<(), StorageRootFailure> {
        (self.0)();
        Ok(())
    }
}

#[test]
fn recovery_in_storage_authorizer_denies_open_read_write_before_backend() {
    for operation in 0..3 {
        let store = SharedStore::default();
        let (mut a, _) = new_service(store.clone(), TestCleaner::default());
        let caller = TestCaller::new("recovery-callback");
        recover(&mut a, &caller);
        let (user, profile) = a
            .create_local_user(&caller, metadata("User").0, metadata("Home").1)
            .unwrap();
        a.login_local(
            &caller,
            user,
            profile.clone(),
            None,
            nagi_identity_session::IdempotencyKey::new("callback-login").unwrap(),
        )
        .unwrap();
        let identity = a.resolve_current_identity(&caller).unwrap();
        let access = IdentityAccessContext::new(&identity, &caller);
        let backend = CountingBackend::default();
        let opens = backend.inner.opens.clone();
        let mut roots = UserStorageRootAdapter::new(backend);
        let handle = roots
            .resolve_root(&access, &profile, &mut AllowProfileRoot)
            .unwrap();
        let (mut b, _) = new_service(store.clone(), TestCleaner::default());
        let mut calls = 0;
        let mut authorizer = CallbackRootAuthorizer(|| {
            calls += 1;
            assert_eq!(b.recover(&caller).unwrap().interrupted_sessions_ended, 1);
        });
        let result = match operation {
            0 => roots
                .resolve_root(&access, &profile, &mut authorizer)
                .map(|_| ()),
            1 => roots
                .read_object(&access, &handle, &profile, ObjectId(1), &mut authorizer)
                .map(|_| ()),
            _ => roots.write_object(
                &access,
                &handle,
                &profile,
                ObjectId(1),
                b"after",
                &mut authorizer,
            ),
        };
        assert_eq!(result, Err(StorageRootFailure::StaleSession));
        assert_eq!(calls, 1);
        let backend = roots.into_backend();
        assert_eq!(
            (opens.load(Ordering::SeqCst), backend.reads, backend.writes),
            (1, 0, 0)
        );
    }
}

#[test]
fn recovery_in_principal_callback_denies_direct_and_service_mapping() {
    for service_method in [false, true] {
        let store = SharedStore::default();
        let (mut a, _) = new_service(store.clone(), TestCleaner::default());
        let caller = TestCaller::new("mapping-recovery");
        recover(&mut a, &caller);
        a.create_guest_session(
            &caller,
            None,
            nagi_identity_session::IdempotencyKey::new("mapping-recovery").unwrap(),
        )
        .unwrap();
        let identity = a.resolve_current_identity(&caller).unwrap();
        let (b, _) = new_service(store, TestCleaner::default());
        let b = std::cell::RefCell::new(b);
        let calls = Arc::new(AtomicUsize::new(0));
        let adapter = MappingCallback {
            callback: || {
                assert_eq!(
                    b.borrow_mut()
                        .recover(&caller)
                        .unwrap()
                        .interrupted_sessions_ended,
                    1
                );
            },
            calls: calls.clone(),
        };
        let result = if service_method {
            a.capability_principal_for_current(&caller, &adapter)
        } else {
            resolve_capability_principal(&adapter, &identity)
        };
        assert_eq!(result, Err(PrincipalMappingFailure::StaleSession));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(!identity.is_live());
    }
}

#[test]
fn current_store_corruption_cannot_use_last_known_good_for_authority() {
    let store = SharedStore::default();
    let (mut service, _) = new_service(store.clone(), TestCleaner::default());
    let caller = TestCaller::new("live-corruption");
    recover(&mut service, &caller);
    service
        .create_guest_session(
            &caller,
            None,
            nagi_identity_session::IdempotencyKey::new("live-corruption").unwrap(),
        )
        .unwrap();
    let context = service.interactive_session(&caller).unwrap();
    let handle = context.revalidation_handle().unwrap();
    let identity = context.identity().unwrap();
    store.corrupt_current(b"not-a-snapshot".to_vec());
    assert_eq!(handle.check_live(), Err(ResolutionError::CorruptState));
    assert!(!identity.is_live());
    let calls = Arc::new(AtomicUsize::new(0));
    assert_eq!(
        resolve_capability_principal(&CountingPrincipal(calls.clone()), identity),
        Err(PrincipalMappingFailure::CorruptState)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    let access = IdentityAccessContext::new(identity, &caller);
    let mut roots = UserStorageRootAdapter::new(CountingBackend::default());
    let mut auth = AllowProfileRoot;
    assert_eq!(
        roots
            .resolve_root(&access, identity.profile_id(), &mut auth)
            .map(|_| ()),
        Err(StorageRootFailure::CorruptState),
        "corrupt current state must not authorize from its last-known-good copy"
    );

    let report = service.recover(&caller).unwrap();
    assert_eq!(
        report.source,
        nagi_identity_session::RecoverySource::LastKnownGood
    );
    assert_eq!(handle.check_live(), Err(ResolutionError::Ended));
    assert_eq!(
        roots
            .resolve_root(&access, identity.profile_id(), &mut auth)
            .map(|_| ()),
        Err(StorageRootFailure::StaleSession),
        "only after explicit recovery replaces authority does the old handle become stale"
    );
}

#[test]
fn in_memory_current_reader_tracks_commit_corruption_and_failure() {
    let mut store = InMemorySnapshotStore::default();
    let reader = store.current_snapshot_reader().unwrap();
    let bytes = IdentitySnapshot::empty().to_json().unwrap();
    let version = store.commit_atomic(None, &bytes).unwrap();
    assert_eq!(reader().unwrap().unwrap().bytes, bytes);
    let independent = store.clone();
    store.corrupt_current_for_test(b"corrupt".to_vec());
    assert_eq!(reader().unwrap().unwrap().bytes, b"corrupt");
    assert_eq!(
        independent.load_current().unwrap().unwrap().version,
        version
    );
    assert_eq!(
        independent.current_snapshot_reader().unwrap()()
            .unwrap()
            .unwrap()
            .bytes,
        bytes
    );
    store.fail_reads();
    assert_eq!(reader(), Err(SnapshotStoreError::Unavailable));
}

#[test]
fn parallel_recovery_conflict_revokes_old_handles_and_new_session_still_works() {
    let store = SharedStore::default();
    let (mut a, clock) = new_service(store.clone(), TestCleaner::default());
    let caller = TestCaller::new("parallel-recover");
    recover(&mut a, &caller);
    let (user, profile) = a
        .create_local_user(&caller, metadata("User").0, metadata("Home").1)
        .unwrap();
    a.login_local(
        &caller,
        user,
        profile.clone(),
        None,
        nagi_identity_session::IdempotencyKey::new("parallel-recover").unwrap(),
    )
    .unwrap();
    let old_identity = a.resolve_current_identity(&caller).unwrap();
    let access = IdentityAccessContext::new(&old_identity, &caller);
    let mut roots = UserStorageRootAdapter::new(CountingBackend::default());
    let old_handle = roots
        .resolve_root(&access, &profile, &mut AllowProfileRoot)
        .unwrap();
    let (b, _) = new_service(store.clone(), TestCleaner::default());
    let (c, _) = new_service(store.clone(), TestCleaner::default());
    store.0.lock().unwrap().read_barrier = Some(Arc::new(std::sync::Barrier::new(2)));
    let mut results = Vec::new();
    thread::scope(|scope| {
        let caller = &caller;
        let rb = scope.spawn(move || {
            let mut service = b;
            service.recover(caller)
        });
        let rc = scope.spawn(move || {
            let mut service = c;
            service.recover(caller)
        });
        results.push(rb.join().unwrap());
        results.push(rc.join().unwrap());
    });
    store.0.lock().unwrap().read_barrier = None;
    assert_eq!(
        results
            .iter()
            .filter(|r| matches!(r, Ok(report) if report.interrupted_sessions_ended == 1))
            .count(),
        1
    );
    assert_eq!(
        results
            .iter()
            .filter(|r| matches!(r, Err(IdentityError::StoreConflict)))
            .count(),
        1
    );
    let read = roots.read_object(
        &access,
        &old_handle,
        &profile,
        ObjectId(1),
        &mut AllowProfileRoot,
    );
    let write = roots.write_object(
        &access,
        &old_handle,
        &profile,
        ObjectId(1),
        b"old",
        &mut AllowProfileRoot,
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let mapping = a.capability_principal_for_current(&caller, &CountingPrincipal(calls.clone()));
    assert_eq!(
        (read, write, mapping, calls.load(Ordering::SeqCst)),
        (
            Err(StorageRootFailure::StaleSession),
            Err(StorageRootFailure::StaleSession),
            Err(PrincipalMappingFailure::StaleSession),
            0
        )
    );
    let mut fresh = IdentityService::new(
        store,
        TestIds {
            session: 100,
            ..TestIds::default()
        },
        clock,
        TestAuthorizer::default(),
        TestCleaner::default(),
        NoopIdentityEventSink,
    );
    fresh.recover(&caller).unwrap();
    fresh
        .login_local(
            &caller,
            user,
            profile.clone(),
            None,
            nagi_identity_session::IdempotencyKey::new("new-session").unwrap(),
        )
        .unwrap();
    let current = fresh.resolve_current_identity(&caller).unwrap();
    let current_access = IdentityAccessContext::new(&current, &caller);
    let new_handle = roots
        .resolve_root(&current_access, &profile, &mut AllowProfileRoot)
        .unwrap();
    roots
        .write_object(
            &current_access,
            &new_handle,
            &profile,
            ObjectId(1),
            b"new",
            &mut AllowProfileRoot,
        )
        .unwrap();
    assert_eq!(
        roots.read_object(
            &current_access,
            &new_handle,
            &profile,
            ObjectId(1),
            &mut AllowProfileRoot
        ),
        Ok(b"new".to_vec())
    );
    assert!(fresh
        .capability_principal_for_current(&caller, &CountingPrincipal(calls.clone()))
        .is_ok());
    assert!(!old_identity.is_live());
    let backend = roots.into_backend();
    assert_eq!((backend.reads, backend.writes), (1, 1));
}

#[test]
fn failed_recovery_commit_does_not_publish_end_and_successful_retry_revokes() {
    let store = SharedStore::default();
    let (mut a, _) = new_service(store.clone(), TestCleaner::default());
    let caller = TestCaller::new("recover-commit-fail");
    recover(&mut a, &caller);
    a.create_guest_session(
        &caller,
        None,
        nagi_identity_session::IdempotencyKey::new("commit-fail").unwrap(),
    )
    .unwrap();
    let identity = a.resolve_current_identity(&caller).unwrap();
    let (mut b, _) = new_service(store.clone(), TestCleaner::default());
    store.fail_next_commit();
    assert_eq!(b.recover(&caller), Err(IdentityError::StoreUnavailable));
    assert!(identity.is_live());
    assert!(matches!(
        IdentitySnapshot::from_json(&store.current().unwrap())
            .unwrap()
            .sessions[0]
            .lifecycle,
        nagi_identity_session::SessionLifecycle::Active
    ));
    b.recover(&caller).unwrap();
    assert!(!identity.is_live());
}

#[test]
fn missing_reader_defaults_to_unavailable_without_cached_authority() {
    struct WithoutReader(SharedStore);
    impl IdentitySnapshotStore for WithoutReader {
        fn load_current_state(&self) -> Result<SnapshotStoreState, SnapshotStoreError> {
            self.0.load_current_state()
        }

        fn load_current(&self) -> Result<Option<StoredSnapshot>, SnapshotStoreError> {
            self.0.load_current()
        }
        fn load_last_known_good(&self) -> Result<Option<StoredSnapshot>, SnapshotStoreError> {
            self.0.load_last_known_good()
        }
        fn commit_atomic(
            &mut self,
            version: Option<SnapshotVersion>,
            bytes: &[u8],
        ) -> Result<SnapshotVersion, SnapshotStoreError> {
            self.0.commit_atomic(version, bytes)
        }

        fn recovery_quarantined(&self) -> Result<bool, SnapshotStoreError> {
            self.0.recovery_quarantined()
        }

        fn recovery_operation_active(&self) -> Result<bool, SnapshotStoreError> {
            self.0.recovery_operation_active()
        }
    }
    let mut service = IdentityService::new(
        WithoutReader(SharedStore::default()),
        TestIds::default(),
        TestClock(Arc::new(AtomicU64::new(100))),
        TestAuthorizer::default(),
        TestCleaner::default(),
        NoopIdentityEventSink,
    );
    let caller = TestCaller::new("no-reader");
    service.recover(&caller).unwrap();
    service
        .create_guest_session(
            &caller,
            None,
            nagi_identity_session::IdempotencyKey::new("no-reader").unwrap(),
        )
        .unwrap();
    assert_eq!(
        service.resolve_current_identity(&caller).unwrap_err(),
        ResolutionError::Unavailable
    );
    assert_eq!(
        service.capability_principal_for_current(
            &caller,
            &CountingPrincipal(Arc::new(AtomicUsize::new(0)))
        ),
        Err(PrincipalMappingFailure::Unavailable)
    );
}

#[test]
fn review_failed_rerecovery_must_not_rebase_stale_snapshot_or_resurrect_identity() {
    let store = SharedStore::default();
    let caller = TestCaller::new("independent-failure-atomicity");
    let (mut a, _) = new_service(store.clone(), TestCleaner::default());
    recover(&mut a, &caller);
    a.create_guest_session(
        &caller,
        None,
        nagi_identity_session::IdempotencyKey::new("old-session").unwrap(),
    )
    .unwrap();
    let old = a.resolve_current_identity(&caller).unwrap();
    let access = IdentityAccessContext::new(&old, &caller);
    let mut roots = UserStorageRootAdapter::new(CountingBackend::default());
    let mut auth = AllowProfileRoot;
    let handle = roots
        .resolve_root(&access, old.profile_id(), &mut auth)
        .unwrap();
    let mut b = IdentityService::new(
        store.clone(),
        TestIds {
            user: 100,
            profile: 100,
            session: 100,
            fail: false,
        },
        TestClock(Arc::new(AtomicU64::new(100))),
        TestAuthorizer::default(),
        TestCleaner::default(),
        NoopIdentityEventSink,
    );
    b.recover(&caller).unwrap();
    let (new_user, _) = b
        .create_local_user(
            &caller,
            metadata("B committed user").0,
            metadata("B committed home").1,
        )
        .unwrap();
    let new_session = b
        .create_guest_session(
            &caller,
            None,
            nagi_identity_session::IdempotencyKey::new("new-session").unwrap(),
        )
        .unwrap();
    assert!(!old.is_live());
    let before = store.current().unwrap();
    store.fail_next_commit();
    assert_eq!(a.recover(&caller), Err(IdentityError::StoreUnavailable));
    assert_eq!(store.current().unwrap(), before);
    let followup = a.create_local_user(&caller, metadata("A followup").0, metadata("A home").1);
    let after = IdentitySnapshot::from_json(&store.current().unwrap()).unwrap();
    let b_user_retained = after.users.iter().any(|u| u.user_id == new_user);
    let b_session_retained = after.sessions.iter().any(|s| s.session_id == new_session);
    eprintln!("followup={followup:?}; B user retained={b_user_retained}; B session retained={b_session_retained}; OLD IDENTITY LIVE AGAIN={}", old.is_live());
    let read = roots.read_object(&access, &handle, old.profile_id(), ObjectId(1), &mut auth);
    let write = roots.write_object(
        &access,
        &handle,
        old.profile_id(),
        ObjectId(1),
        b"stale",
        &mut auth,
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let mapping = resolve_capability_principal(&CountingPrincipal(calls.clone()), &old);
    let current_mapping =
        a.capability_principal_for_current(&caller, &CountingPrincipal(calls.clone()));
    let backend = roots.into_backend();
    eprintln!(
        "old handle read={read:?}; backend reads={}; old principal mapping={mapping:?}",
        backend.reads
    );
    assert_eq!(followup, Err(IdentityError::StoreConflict));
    assert_eq!(
        (backend.reads, backend.writes, calls.load(Ordering::SeqCst)),
        (0, 0, 0),
        "committed-ended identity must not reach backend or mapping adapter"
    );
    assert_eq!(write, Err(StorageRootFailure::StaleSession));
    assert_eq!(current_mapping, Err(PrincipalMappingFailure::StaleSession));
    assert_eq!(read, Err(StorageRootFailure::StaleSession));
    assert_eq!(mapping, Err(PrincipalMappingFailure::StaleSession));
    assert!(
        !old.is_live(),
        "failed recovery followed by ordinary write resurrected a committed-ended identity"
    );
    assert!(
        b_user_retained,
        "failed recovery must not cause loss of committed user"
    );
    assert!(
        b_session_retained,
        "failed recovery must not lose B session"
    );
}
