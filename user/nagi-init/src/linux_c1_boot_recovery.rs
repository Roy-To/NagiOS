use super::super::linux_c1_runtime_admission_correlation::{
    from_scope_operation, with_c3_gate, C1RuntimeAdmissionC3Correlation,
};
use super::super::linux_init_c3_slot_journal::{
    C3DurableNormalExitReceipt, C3DurableSlotReceipt, C3SlotState, PriorBootClear,
    PriorBootClearedReceipt,
};
use super::super::linux_init_c3_system_service_owner::C3DurableNormalExitTerminalReceipt;
#[cfg(any(
    all(linux_task24_initial_login_runtime, not(nagi_release_build)),
    all(
        nagi_release_build,
        linux_task24_owner_co_location,
        linux_task24_initial_login_runtime,
        feature = "desktop-login",
        feature = "system-service-readiness"
    )
))]
use super::super::linux_initial_login_c2::C1InitialLoginAuthority;
#[cfg(all(linux_task24_initial_login_runtime, not(nagi_release_build)))]
use super::super::linux_initial_login_owner::LinuxInitialLoginOwner;
use super::{AuthenticatedBootService, PreviousIdentityTerminal};
use crate::profile_volume_notes_owner::BootVolumeInput;
use nagi_identity_session::{
    c1_linux_boot_identity_service_from_store, C1LinuxBootIdentityService,
    C1PreviousBootTerminalGate, C1PreviousLaunchTerminalGate, C1RecoveryOperationIdentity,
    C1SystemServiceRecoveryEffectGate, C1SystemServiceRecoveryReceiptAdapter,
    C1SystemServiceRuntimeAdmission, C1SystemServiceRuntimeHandoff,
    C1VerifiedBootSystemServicePrincipal, Clock, GuestProfileCleaner, IdentityAuthorizer,
    IdentityError, IdentityEventSink, IdentityIdSource, IdentityService,
    LinuxIdentitySnapshotStore, RecoveryEffectGateError,
};
#[cfg(any(
    all(linux_task24_initial_login_runtime, not(nagi_release_build)),
    all(
        nagi_release_build,
        linux_task24_owner_co_location,
        linux_task24_initial_login_runtime,
        feature = "desktop-login",
        feature = "system-service-readiness"
    )
))]
use nagi_identity_session::{IdempotencyKey, UnixMillis};
use nagi_linux_account_verifier::LinuxAccountVerifier;
use nagi_system_service_recovery_contract::{
    C1RecoveryOperationCorrelation, RecoveryClientError, SystemServiceRecoveryAdmissionScope,
    VerifiedRecoveryBootCatalog,
};
#[cfg(not(nagi_release_build))]
use nagi_system_service_recovery_contract::{C1RecoveryReceiptClient, C3RecoverySlotGate};
use std::io;
#[cfg(not(nagi_release_build))]
use std::os::fd::AsRawFd;
use std::path::Path;

/// Seal the caller while the exact C3 slot is live. The owned principal only
/// identifies the caller for C1; the recovery effect still needs its own gate.
pub(super) fn seal_boot_service_principal(
    boot: &AuthenticatedBootService<'_>,
    catalog: &VerifiedRecoveryBootCatalog,
) -> io::Result<C1VerifiedBootSystemServicePrincipal> {
    boot.with_verified_system_mapping(catalog, |binding| {
        C1VerifiedBootSystemServicePrincipal::from_live_binding(&binding)
    })?
    .map_err(|error| io::Error::new(io::ErrorKind::PermissionDenied, format!("{error:?}")))
}

#[derive(Debug)]
pub(in crate::linux_init) enum BootIdentityRecoveryError {
    Principal(io::Error),
    Data(io::Error),
    Recovery(IdentityError),
    LiveEffect(io::Error),
}

pub(in crate::linux_init) struct SelectedBootIdentityRuntime<'boot, 'package> {
    boot: &'boot AuthenticatedBootService<'package>,
    #[cfg(all(
        linux_task24_owner_co_location,
        linux_task24_initial_login_runtime,
        feature = "desktop-login"
    ))]
    data: &'boot BootVolumeInput,
    // Retain the selected account verifier beside the recovered snapshot store
    // while the login owner is unavailable.
    verifier: LinuxAccountVerifier,
    #[cfg(any(
        linux_task24_initial_login_runtime,
        all(linux_boot_owner_registration, feature = "desktop-login")
    ))]
    principal: C1VerifiedBootSystemServicePrincipal,
    identity: C1LinuxBootIdentityService,
    handoff: C1SystemServiceRuntimeHandoff,
    receipt: C3DurableSlotReceipt,
}

#[cfg(all(nagi_release_build, linux_task24_initial_login_runtime))]
fn recover_after_current_boot_live_receipt<R>(
    require_receipt: impl FnOnce() -> io::Result<()>,
    recover_from_verified_data: impl FnOnce() -> Result<R, BootIdentityRecoveryError>,
) -> Result<R, BootIdentityRecoveryError> {
    require_receipt().map_err(BootIdentityRecoveryError::LiveEffect)?;
    recover_from_verified_data()
}

#[cfg(all(test, nagi_release_build, linux_task24_initial_login_runtime))]
pub(in crate::linux_init) fn recover_after_current_boot_live_receipt_for_test(
    require_receipt: impl FnOnce() -> io::Result<()>,
    recover_from_verified_data: impl FnOnce() -> Result<(), BootIdentityRecoveryError>,
) -> Result<(), BootIdentityRecoveryError> {
    recover_after_current_boot_live_receipt(require_receipt, recover_from_verified_data)
}

impl<'package> AuthenticatedBootService<'package> {
    #[cfg(all(nagi_release_build, linux_task24_initial_login_runtime))]
    pub(in crate::linux_init) fn recover_verified_identity_data<'boot>(
        &'boot self,
        catalog: &VerifiedRecoveryBootCatalog,
    ) -> Result<SelectedBootIdentityRuntime<'boot, 'package>, BootIdentityRecoveryError> {
        recover_after_current_boot_live_receipt(
            || {
                self.owner
                    .c3
                    .require_current_boot_live_receipt(self.recovery_scope(), &self.proof)
            },
            || {
                let data = self.verified_identity_data.as_ref().ok_or_else(|| {
                    BootIdentityRecoveryError::Data(io::Error::new(
                        io::ErrorKind::NotFound,
                        "C3 authenticated boot did not retain its verified Identity Data root",
                    ))
                })?;
                let open = || {
                    #[cfg(nagi_dev_ab_identity)]
                    {
                        let (accounts, _) = data.verified_identity_paths()?;
                        let verifier = data
                            .selected_data_root()?
                            .prepare_account_verifier(accounts)?;
                        Ok((self.open_development_ab_c1_store()?, verifier))
                    }
                    #[cfg(not(nagi_dev_ab_identity))]
                    {
                        let (accounts, snapshots) = data.verified_identity_paths()?;
                        open_boot_identity(data, snapshots, accounts)
                    }
                };
                self.recover_selected_identity_data_inner(catalog, data, open)
            },
        )
    }

    #[cfg(not(nagi_release_build))]
    pub(in crate::linux_init) fn recover_selected_identity_data<'boot>(
        &'boot self,
        catalog: &VerifiedRecoveryBootCatalog,
        data: &'boot BootVolumeInput,
        snapshot_path: &Path,
        account_path: &Path,
    ) -> Result<SelectedBootIdentityRuntime<'boot, 'package>, BootIdentityRecoveryError> {
        self.recover_selected_identity_data_inner(catalog, data, || {
            open_boot_identity(data, snapshot_path, account_path)
        })
    }

    fn recover_selected_identity_data_inner<'boot>(
        &'boot self,
        catalog: &VerifiedRecoveryBootCatalog,
        data: &'boot BootVolumeInput,
        open: impl Fn() -> io::Result<(LinuxIdentitySnapshotStore, LinuxAccountVerifier)>,
    ) -> Result<SelectedBootIdentityRuntime<'boot, 'package>, BootIdentityRecoveryError> {
        let principal = seal_boot_service_principal(self, catalog)
            .map_err(BootIdentityRecoveryError::Principal)?;
        let (previous, (store, mut verifier)) = validate_previous_identity_terminal_before_open(
            self.lifecycle.previous_identity_terminal.as_ref(),
            self.lifecycle.slot.c3_launch_generation(),
            self.recovery_scope(),
            || open().map_err(BootIdentityRecoveryError::Data),
        )?;
        let (mut identity, mut event_reader) =
            c1_linux_boot_identity_service_from_store(store, &principal);
        if let Some(previous) = previous {
            // C1's terminal write may report OutcomeUnknown after a durable
            // rename. Preserve this exact C3 receipt across one same-Data
            // reopen so C1 can read back and C3 can revalidate before retry.
            match reconcile_previous_identity_terminal(self, &principal, &mut identity, &previous) {
                Ok(()) => {}
                Err(PreviousLaunchReconcileAttempt::RetryAfterReopen) => {
                    drop(identity);
                    drop(event_reader);
                    let (retry_store, retry_verifier) =
                        open().map_err(BootIdentityRecoveryError::Data)?;
                    verifier = retry_verifier;
                    let (retry_identity, retry_event_reader) =
                        c1_linux_boot_identity_service_from_store(retry_store, &principal);
                    identity = retry_identity;
                    event_reader = retry_event_reader;
                    reconcile_previous_identity_terminal(
                        self,
                        &principal,
                        &mut identity,
                        &previous,
                    )
                    .map_err(|_| {
                        BootIdentityRecoveryError::Recovery(IdentityError::StoreUnavailable)
                    })?;
                }
                Err(PreviousLaunchReconcileAttempt::Failed) => {
                    return Err(BootIdentityRecoveryError::Recovery(
                        IdentityError::StoreUnavailable,
                    ));
                }
            }
            drop(identity);
            drop(event_reader);
            let (reopened_store, reopened_verifier) =
                open().map_err(BootIdentityRecoveryError::Data)?;
            verifier = reopened_verifier;
            let (reopened_identity, reopened_event_reader) =
                c1_linux_boot_identity_service_from_store(reopened_store, &principal);
            identity = reopened_identity;
            event_reader = reopened_event_reader;
        }
        let (handoff, receipt) = recover_boot_identity(self, &principal, &mut identity)?;
        Ok(SelectedBootIdentityRuntime {
            boot: self,
            #[cfg(all(
                linux_task24_owner_co_location,
                linux_task24_initial_login_runtime,
                feature = "desktop-login"
            ))]
            data,
            verifier,
            #[cfg(any(
                linux_task24_initial_login_runtime,
                all(linux_boot_owner_registration, feature = "desktop-login")
            ))]
            principal,
            identity,
            handoff,
            receipt,
        })
    }
}

fn pre_login_locale(verifier: &LinuxAccountVerifier) -> nagi_localization::Locale {
    use nagi_localization::Locale;
    match verifier.load_system_locale().and_then(Locale::parse) {
        Some(locale) => {
            #[cfg(not(nagi_release_build))]
            super::super::log_pid1_stderr(format_args!(
                "NAGI_DEV_SYSTEM_LOCALE_RESTORED locale={}",
                locale.code()
            ));
            locale
        }
        None => {
            #[cfg(not(nagi_release_build))]
            super::super::log_pid1_stderr(format_args!(
                "NAGI_DEV_SYSTEM_LOCALE_DEFAULTED reason=missing_or_unavailable"
            ));
            Locale::EnUs
        }
    }
}

impl<'boot, 'package> SelectedBootIdentityRuntime<'boot, 'package> {
    /// Report the selected journal only while its latest row is the one this
    /// runtime's recovery committed.
    #[cfg(nagi_dev_ab_identity)]
    pub(in crate::linux_init) fn report_development_ab_readback(
        &self,
    ) -> Result<(), BootIdentityRecoveryError> {
        self.boot
            .report_development_ab_readback(&self.receipt)
            .map_err(BootIdentityRecoveryError::LiveEffect)
    }

    pub(in crate::linux_init) fn verify_continuing_admission(
        &mut self,
    ) -> Result<(), BootIdentityRecoveryError> {
        let admission = self
            .identity
            .enter_system_service_runtime_admission(&self.handoff, self.boot.recovery_scope())
            .map_err(BootIdentityRecoveryError::Recovery)?;
        let correlation = c1_runtime_admission_c3_correlation(&admission)
            .map_err(BootIdentityRecoveryError::LiveEffect)?;
        let ((), receipt) = with_c3_gate(
            correlation,
            |scope, claim, effect| {
                self.boot.owner.c3.with_durable_live_continuation_gate(
                    scope,
                    &self.boot.proof,
                    claim,
                    effect,
                )
            },
            || {
                self.identity
                    .validate_system_service_runtime_handoff(&self.handoff)
                    .map_err(|error| io::Error::other(format!("{error:?}")))
            },
        )
        .map_err(BootIdentityRecoveryError::LiveEffect)?;
        require_correlated_live_receipt(correlation.scope, correlation.claim, &receipt)
            .map_err(BootIdentityRecoveryError::LiveEffect)?;
        self.receipt = receipt;
        drop(admission);
        Ok(())
    }

    #[cfg(all(
        nagi_release_build,
        linux_task24_owner_co_location,
        linux_task24_initial_login_runtime,
        feature = "desktop-login",
        feature = "system-service-readiness"
    ))]
    pub(in crate::linux_init) fn into_initial_login_authority(
        self,
        request_key: IdempotencyKey,
        expires_at: Option<UnixMillis>,
    ) -> Result<
        super::super::linux_task24_endpoint_launch::BootLoginIssuer<'boot>,
        BootIdentityRecoveryError,
    > {
        let admission = self.boot.recovery_admission();
        C1InitialLoginAuthority::new(
            self.identity,
            self.handoff,
            admission,
            self.verifier,
            request_key,
            expires_at,
        )
        .map_err(BootIdentityRecoveryError::Recovery)
    }

    #[cfg(all(
        nagi_release_build,
        linux_boot_owner_registration,
        feature = "desktop-login"
    ))]
    pub(in crate::linux_init) fn release_owner_login_name(
        &mut self,
        console: &mut super::super::linux_owner_registration_console::BootOwnerConsole,
    ) -> io::Result<Vec<u8>> {
        use nagi_linux_account_verifier::OwnerAccountSaveError;
        match self.verifier.require_unprovisioned_private_directory() {
            Ok(()) => self.run_owner_registration(console)?,
            Err(OwnerAccountSaveError::AlreadyExists) => {}
            Err(error) => return Err(io::Error::other(format!("{error:?}"))),
        }
        self.verifier
            .owner_login_name()
            .map_err(|_| io::Error::other("owner account unavailable"))
    }

    /// Development images only: give this installation a second local user and
    /// Profile through the gates that registered the owner.
    #[cfg(all(feature = "linux-dev-second-profile", nagi_dev_second_profile))]
    pub(in crate::linux_init) fn register_development_second_profile(
        &mut self,
    ) -> io::Result<(
        nagi_identity_session::UserId,
        nagi_identity_session::ProfileId,
    )> {
        let admission = self
            .identity
            .enter_system_service_runtime_admission(&self.handoff, self.boot.recovery_scope())
            .map_err(|error| io::Error::other(format!("{error:?}")))?;
        let correlation = c1_runtime_admission_c3_correlation(&admission)?;
        let (second, receipt) = with_c3_gate(
            correlation,
            |scope, claim, effect| {
                self.boot.owner.c3.with_durable_live_continuation_gate(
                    scope,
                    &self.boot.proof,
                    claim,
                    effect,
                )
            },
            || {
                nagi_identity_session::register_development_second_profile_with_runtime_admission(
                    &mut self.identity,
                    &self.principal,
                    &admission,
                )
                .map_err(|error| io::Error::other(format!("{error:?}")))
            },
        )?;
        require_correlated_live_receipt(correlation.scope, correlation.claim, &receipt)?;
        self.receipt = receipt;
        Ok(second)
    }

    pub(in crate::linux_init) fn system_locale(&self) -> nagi_localization::Locale {
        pre_login_locale(&self.verifier)
    }

    #[cfg(all(linux_boot_owner_registration, feature = "desktop-login"))]
    pub(in crate::linux_init) fn run_owner_registration(
        &mut self,
        console: &mut super::super::linux_owner_registration_console::BootOwnerConsole,
    ) -> io::Result<()> {
        #[cfg(nagi_release_build)]
        let label = "nagi-init: owner registration denied";
        #[cfg(not(nagi_release_build))]
        let label = "NAGI_DEV_OWNER_REGISTRATION_DENIED";
        let Self {
            boot,
            verifier,
            principal,
            identity,
            handoff,
            receipt,
            ..
        } = self;
        let boot_scope = boot.recovery_scope();
        let screen = crate::login_screen::selected_data_owner_registration(
            verifier,
            pre_login_locale(verifier),
            |account_name| {
                let admission = identity
                    .enter_system_service_runtime_admission(handoff, boot_scope)
                    .inspect_err(|_| {
                        super::super::log_pid1_stderr(format_args!(
                            "{label} stage=c1-admission"
                        ));
                    })
                    .map_err(|_| io::Error::other("owner registration admission denied"))?;
                let correlation = c1_runtime_admission_c3_correlation(&admission).inspect_err(|_| {
                    super::super::log_pid1_stderr(format_args!(
                        "{label} stage=c1-c3-correlation"
                    ));
                })?;
                let (binding, current_receipt) = with_c3_gate(
                    correlation,
                    |scope, claim, effect| {
                        boot.owner.c3.with_durable_live_continuation_gate(
                            scope,
                            &boot.proof,
                            claim,
                            effect,
                        )
                    },
                    || {
                        nagi_identity_session::provision_c1_linux_first_owner_binding_with_runtime_admission(
                            identity,
                            principal,
                            &admission,
                            account_name,
                        )
                        .inspect_err(|error| {
                            // The C1 provisioning error is an enum with no account data.
                            super::super::log_pid1_stderr(format_args!(
                                "{label} stage=c1-provision error={error:?}"
                            ));
                        })
                        .map_err(|_| io::Error::other("C1 owner provisioning denied"))
                    },
                )
                    .inspect_err(|error| {
                        super::super::log_pid1_stderr(format_args!(
                            "{label} stage=c3-continuation kind={}",
                            error.kind()
                        ));
                    })?;
                let admitted_scope = correlation.scope;
                let claim = correlation.claim;
                require_correlated_live_receipt(admitted_scope, claim, &current_receipt).inspect_err(
                    |_| {
                        super::super::log_pid1_stderr(format_args!(
                            "{label} stage=c3-receipt"
                        ));
                    },
                )?;
                *receipt = current_receipt;
                Ok::<_, io::Error>(binding)
            },
        )
        .map_err(|error| io::Error::other(format!("{error:?}")))?;
        console
            .run_registration(
                screen,
                |console, observe_idle| {
                    #[cfg(all(linux_task24_owner_co_location, linux_task24_initial_login_runtime))]
                    {
                        crate::linux_init::wait_for_task24_input(
                            |slice| {
                                observe_idle();
                                console.next_key_timeout(slice)
                            },
                            || boot.poll_task24_required_identity_exit(),
                        )?
                        .ok_or_else(|| {
                            io::Error::other("required Identity exited during registration")
                        })
                    }
                    #[cfg(not(all(
                        linux_task24_owner_co_location,
                        linux_task24_initial_login_runtime
                    )))]
                    {
                        let _ = observe_idle;
                        console.next_key()
                    }
                },
                |stage| {
                    if cfg!(nagi_release_build) {
                        super::super::log_pid1_stderr(format_args!("{stage}"));
                    }
                },
            )
            .map_err(|error| {
                use super::super::linux_owner_registration_console::RegistrationConsoleError;
                use crate::login_screen::LinuxRegistrationError;
                let stage = match error {
                    RegistrationConsoleError::Io(_) => "console",
                    RegistrationConsoleError::CredentialUnavailable => "derive",
                    RegistrationConsoleError::Save(LinuxRegistrationError::Identity(_)) => {
                        "identity"
                    }
                    RegistrationConsoleError::Save(LinuxRegistrationError::Save(_)) => {
                        "account-store"
                    }
                    RegistrationConsoleError::Save(LinuxRegistrationError::RegistrationSave(
                        nagi_linux_account_verifier::OwnerRegistrationSaveError::Locale(_),
                    )) => "locale-store",
                    RegistrationConsoleError::Save(LinuxRegistrationError::RegistrationSave(
                        nagi_linux_account_verifier::OwnerRegistrationSaveError::Account(_),
                    )) => "account-store",
                };
                super::super::log_pid1_stderr(format_args!("{label} stage={stage}"));
                io::Error::other("owner registration failed")
            })
    }
}

#[cfg(all(linux_task24_owner_co_location, linux_task24_initial_login_runtime))]
impl AuthenticatedBootService<'_> {
    pub(in crate::linux_init) fn poll_task24_required_identity_exit(&self) -> io::Result<bool> {
        let result = match self.owner.c3.poll() {
            Ok(None) => self.proof.with_live_authority_effect(|| false),
            Ok(Some(crate::linux_init::LifecycleEvent::ServiceExited {
                service,
                status,
                required: true,
            })) => {
                #[cfg(not(nagi_release_build))]
                crate::linux_init::log_pid1_stderr(format_args!(
                    "NAGI_DEV_TASK24_REQUIRED_IDENTITY_EXIT status={status:?} service={service}"
                ));
                Ok(true)
            }
            Ok(Some(_)) => Err(io::Error::other(
                "unexpected C3 event while monitoring Identity",
            )),
            Err(error) => Err(error),
        };
        result.inspect_err(|_| {
            #[cfg(not(nagi_release_build))]
            crate::linux_init::log_pid1_stderr(format_args!(
                "NAGI_DEV_TASK24_REQUIRED_IDENTITY_MONITOR_UNAVAILABLE"
            ));
        })
    }
}

#[cfg(all(
    nagi_release_build,
    linux_task24_owner_co_location,
    linux_task24_initial_login_runtime,
    feature = "linux-notification-owner",
    feature = "system-service-readiness"
))]
pub(in crate::linux_init) use identity_ready::AuthenticatedIdentityReady;

#[cfg(all(
    linux_task24_owner_co_location,
    linux_task24_initial_login_runtime,
    feature = "desktop-login",
    feature = "system-service-readiness"
))]
mod identity_ready {
    use super::AuthenticatedBootService;
    use crate::linux_init::{
        linux_task24_endpoint_launch::{
            identity_listener::PendingIdentityListener, BootIdentityHandshakes, BootLoginIssuer,
            BootLoginRun, BootLoginSupervisor,
        },
        pid1_live_peer_supplier::{PeerDenial, SessionLease},
    };
    use std::io;
    use std::time::{Duration, Instant};

    /// Produced only after committing READY for the registered Identity
    /// instance on the exact attached Session.
    pub(in crate::linux_init) struct AuthenticatedIdentityReady {
        #[cfg(feature = "linux-notification-owner")]
        lease: SessionLease,
    }

    #[cfg(feature = "linux-notification-owner")]
    impl AuthenticatedIdentityReady {
        pub(in crate::linux_init) fn matches(self, lease: SessionLease) -> bool {
            self.lease == lease
        }
    }

    impl AuthenticatedBootService<'_> {
        /// Complete the exact Identity handshake before publishing PID 1 READY.
        /// Control I/O stays outside the C1/C3 effect gates.
        pub(in crate::linux_init) fn complete_and_publish_identity_ready(
            &self,
            authority: &BootLoginIssuer<'_>,
            attached: SessionLease,
            run: &BootLoginRun,
            handshakes: &BootIdentityHandshakes<'_>,
            listener: &PendingIdentityListener,
            publish_ready: impl FnOnce() -> Result<(), PeerDenial>,
        ) -> Result<AuthenticatedIdentityReady, PeerDenial> {
            let plan = run
                .identity_ready
                .as_ref()
                .ok_or(PeerDenial::RequiredServiceMissing)?;
            let instance = run.run_owner.run();
            let boundary = run.run_owner.readiness_boundary();
            listener.with_ready_owner(|launch_lease, spawn_proof, supervisor_record| {
                let control = self
                    .proof
                    .endpoint()
                    .ok_or(PeerDenial::StalePeer)?
                    .try_clone_to_owned()
                    .map(std::os::unix::net::UnixStream::from)
                    .map_err(|_| PeerDenial::Unavailable)?;
                let deadline = Instant::now() + Duration::from_secs(5);
                let event = std::thread::scope(|scope| {
                    let worker = std::thread::Builder::new()
                        .spawn_scoped(scope, || {
                            launch_lease.complete_system_service_handshake_before_ready(
                                instance,
                                &self.proof,
                                &run.directory,
                                handshakes,
                                &BootLoginSupervisor,
                                boundary,
                                plan,
                                deadline,
                            )
                        })
                        .map_err(|_| PeerDenial::Unavailable)?;
                    let status =
                        crate::linux_init::linux_task24_identity_ready::confirm_identity_readiness(
                            &control,
                            deadline,
                            |challenge| {
                                self.with_ready_identity_session(authority, attached, || {
                                    self.proof
                                        .with_live_authority_effect(|| {
                                            plan.confirm_control_challenge(challenge)
                                        })
                                        .map_err(|_| PeerDenial::StalePeer)?
                                })
                                .map_err(|_| io::Error::from(io::ErrorKind::PermissionDenied))
                            },
                        );
                    let event = worker
                        .join()
                        .map_err(|_| PeerDenial::RequestOutcomeUnknown)??;
                    status.map_err(|_| PeerDenial::HandshakeIncomplete)?;
                    Ok(event)
                })?;
                #[cfg(not(nagi_release_build))]
                crate::linux_init::log_pid1_stderr(format_args!(
                    "NAGI_DEV_TASK24_IDENTITY_HANDSHAKE_COMPLETED"
                ));
                self.with_ready_identity_session(authority, attached, || {
                    launch_lease.with_current_system_service_ready_owner(
                        spawn_proof,
                        supervisor_record,
                        &event,
                        |_registration, _endpoint| publish_ready(),
                    )
                })?;
                crate::linux_init::linux_c3_boot_launch::log_service_observation(
                    self.recovery_admission(),
                    crate::linux_init::linux_service_lifecycle_log::Observation::Ready,
                );
                Ok(AuthenticatedIdentityReady {
                    #[cfg(feature = "linux-notification-owner")]
                    lease: attached,
                })
            })
        }

        fn with_ready_identity_session<T>(
            &self,
            authority: &BootLoginIssuer<'_>,
            attached: SessionLease,
            consume: impl FnOnce() -> Result<T, PeerDenial>,
        ) -> Result<T, PeerDenial> {
            let _runtime = authority
                .enter_runtime_admission(self.recovery_scope())
                .map_err(|_| PeerDenial::Unavailable)?;
            authority.with_ready_session(attached, consume)
        }
    }
}

#[cfg(all(
    linux_task24_owner_co_location,
    linux_task24_initial_login_runtime,
    feature = "desktop-login",
    not(nagi_release_build)
))]
mod task24 {
    use super::*;
    use crate::linux_init::task24_login_cancellation::{
        login_input_action, LoginInputAction, VerifiedLoginCancellation,
    };
    use crate::linux_init::{
        linux_owner_registration_console::UnlockInputOutcome,
        linux_task24_endpoint_launch::{
            start_verified_login, BootInitialLoginRoute, BootLoginRun, EndpointOwners,
            LoginChildLaunch, LoginCompletion, LoginLifecycle, VerifiedLoginChild,
        },
        pid1_live_peer_supplier::{PeerDenial, Pid1ReadinessAtomicBoundary, SessionLease},
    };
    use std::time::Instant;

    type Runtime<'boot, 'package> = RecoveredBootIdentity<
        'boot,
        'package,
        nagi_identity_session::LinuxIdentityIdSource,
        nagi_identity_session::LinuxIdentityClock,
        nagi_identity_session::C1LinuxBootIdentityAuthorizer,
        nagi_identity_session::C1LinuxGuestProfileCleanupUnavailable,
        nagi_identity_session::LinuxIdentityEventSink,
    >;

    impl Runtime<'_, '_> {
        pub(in crate::linux_init) fn poll_task24_required_identity_exit(&self) -> io::Result<bool> {
            self.boot.poll_task24_required_identity_exit()
        }

        #[cfg(feature = "system-service-readiness")]
        pub(in crate::linux_init) fn complete_and_publish_task24_ready(
            &self,
            attached: SessionLease,
            run: &BootLoginRun,
            listener: &crate::linux_init::linux_task24_endpoint_launch::identity_listener::PendingIdentityListener,
            publish_ready: impl FnOnce() -> Result<(), PeerDenial>,
        ) -> Result<(), PeerDenial> {
            let handshakes =
                crate::linux_init::linux_task24_endpoint_launch::BootIdentityHandshakes::new(
                    run.run_owner.run(),
                    &run.instances,
                );
            self.boot
                .complete_and_publish_identity_ready(
                    &self.identity,
                    attached,
                    run,
                    &handshakes,
                    listener,
                    publish_ready,
                )
                .map(|_| ())
        }
    }

    impl<'boot, 'package> SelectedBootIdentityRuntime<'boot, 'package> {
        #[cfg(all(linux_dev_ws10, not(nagi_release_build), linux_task24_notes_consumer))]
        pub(in crate::linux_init) fn ws10_check_previous_logout(&self) -> io::Result<()> {
            use nagi_identity_session::{SessionEndReason, SessionLifecycle};
            let [session] = self.identity.snapshot().sessions.as_slice() else {
                return Err(io::Error::other(
                    "WS-10 expected one previous fixture Session",
                ));
            };
            if !matches!(
                session.lifecycle,
                SessionLifecycle::Ended {
                    reason: SessionEndReason::UserLogout,
                    ..
                }
            ) {
                return Err(io::Error::other(
                    "WS-10 previous UserLogout was not preserved",
                ));
            }
            crate::linux_init::log_pid1_stderr(format_args!(
                "NAGI_DEV_WS10_PREVIOUS_SESSION_ENDED reason=UserLogout"
            ));
            Ok(())
        }

        #[cfg(all(linux_task24_settings, not(nagi_release_build)))]
        pub(in crate::linux_init) fn l9_check_previous_logout(
            &self,
            expected: &nagi_identity_session::SessionId,
        ) -> io::Result<()> {
            use nagi_identity_session::{SessionEndReason, SessionKind, SessionLifecycle};

            let snapshot = self.identity.snapshot();
            let mut matching = snapshot
                .sessions
                .iter()
                .filter(|session| &session.session_id == expected);
            if !matches!(
                (matching.next(), matching.next()),
                (Some(session), None) if session.kind == SessionKind::LocalUser
                    && matches!(session.lifecycle, SessionLifecycle::Ended {
                        reason: SessionEndReason::UserLogout, ..
                    })
            ) {
                return Err(io::Error::other(
                    "L9 previous Session did not end through UserLogout",
                ));
            }
            crate::linux_init::log_pid1_stderr(format_args!(
                "NAGI_DEV_L9_PREVIOUS_LOGOUT session={}",
                expected.as_str(),
            ));
            Ok(())
        }

        pub(in crate::linux_init) fn prepare_task24_route(
            &self,
            run: &BootLoginRun,
        ) -> Result<BootInitialLoginRoute, PeerDenial> {
            self.identity
                .validate_system_service_runtime_handoff(&self.handoff)
                .map_err(|_| PeerDenial::Unavailable)?;
            run.run_owner
                .readiness_boundary()
                .with_owner_gate(run.run_owner.run(), None, || {
                    BootInitialLoginRoute::from_recovered_boot(self.boot, run)
                })
        }

        pub(in crate::linux_init) fn owner_login_name(&self) -> io::Result<Vec<u8>> {
            self.verifier
                .owner_login_name()
                .map_err(|_| io::Error::other("owner account unavailable"))
        }

        pub(in crate::linux_init) fn owner_registration_required(&self) -> io::Result<bool> {
            use nagi_linux_account_verifier::OwnerAccountSaveError;
            match self.verifier.require_unprovisioned_private_directory() {
                Ok(()) => Ok(true),
                Err(OwnerAccountSaveError::AlreadyExists) => Ok(false),
                Err(error) => Err(io::Error::other(format!("{error:?}"))),
            }
        }

        /// Reuse the recovered store and its exact C3 handoff for the first
        /// checkout. The process lifecycle remains owned by the caller.
        pub(in crate::linux_init) fn start_task24_login(
            self,
            lifecycle: &mut LoginLifecycle,
            selection: LoginChildLaunch,
            package: &VerifiedLoginChild<'_>,
            route: BootInitialLoginRoute,
            owners: &EndpointOwners<'_>,
            request_key: IdempotencyKey,
            expires_at: Option<UnixMillis>,
            console: &mut crate::linux_init::linux_owner_registration_console::BootOwnerConsole,
            unlock: &mut crate::login_screen::LinuxOwnerUnlock<'_>,
            input: crate::linux_init::linux_owner_registration_console::task24_input::RequestRoute,
        ) -> Result<
            (
                Runtime<'boot, 'package>,
                Result<LoginCompletion, PeerDenial>,
            ),
            BootIdentityRecoveryError,
        > {
            if !route.matches(self.boot, owners.run) {
                return Err(BootIdentityRecoveryError::LiveEffect(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "initial login route belongs to a different boot run",
                )));
            }
            let runtime = RecoveredBootIdentity {
                boot: self.boot,
                data: self.data,
                receipt: self.receipt,
                principal: self.principal,
                identity: C1InitialLoginAuthority::new(
                    self.identity,
                    self.handoff,
                    self.boot.recovery_admission(),
                    self.verifier,
                    request_key,
                    expires_at,
                )
                .map_err(BootIdentityRecoveryError::Recovery)?,
            };
            let failures = runtime
                .identity
                .login_failures()
                .map_err(BootIdentityRecoveryError::LiveEffect)?;
            unlock.resume_throttle(failures);
            let attached = loop {
                let input_outcome = console
                    .read_unlock(unlock, || runtime.poll_task24_required_identity_exit())
                    .map_err(BootIdentityRecoveryError::LiveEffect)?;
                if runtime
                    .poll_task24_required_identity_exit()
                    .map_err(BootIdentityRecoveryError::LiveEffect)?
                {
                    return Err(BootIdentityRecoveryError::LiveEffect(io::Error::other(
                        "required Identity exited before processing unlock input",
                    )));
                }
                let submission = match input_outcome {
                    UnlockInputOutcome::Submitted(submission) => submission,
                    UnlockInputOutcome::Closed => {
                        let closed = VerifiedLoginCancellation::from_input_close(
                            || runtime.identity.require_unattached(),
                            || lifecycle.active_len(),
                            || owners.run.instances.has_unresolved_cleanup(),
                            PeerDenial::UnresolvedSpawnCleanup,
                        )
                        .map(LoginCompletion::Cancelled);
                        return Ok((runtime, closed));
                    }
                };
                let deadline = Instant::now() + std::time::Duration::from_secs(300);
                let result = start_verified_login(
                    lifecycle,
                    &selection,
                    package,
                    &route,
                    owners,
                    &runtime.identity,
                    |channel| submission.submit(channel, input, deadline),
                    deadline,
                );
                let input_action = result
                    .as_ref()
                    .err()
                    .map(|error| {
                        login_input_action(
                            error,
                            |error| {
                                matches!(
                                    error,
                                    PeerDenial::AccountRejected | PeerDenial::AccountThrottled
                                )
                            },
                            |error| matches!(error, PeerDenial::RequestDeadlineExpired),
                        )
                    })
                    .unwrap_or(LoginInputAction::Return);
                match input_action {
                    LoginInputAction::RetryRejected => {
                        let failures = runtime
                            .identity
                            .login_failures()
                            .map_err(BootIdentityRecoveryError::LiveEffect)?;
                        if matches!(result, Err(PeerDenial::AccountThrottled)) {
                            unlock.resume_throttle(failures);
                        } else {
                            unlock.rejected(failures);
                        }
                        console
                            .present_unlock(unlock)
                            .map_err(BootIdentityRecoveryError::LiveEffect)?;
                    }
                    LoginInputAction::RetryExpired => {
                        if let Err(error) = runtime.identity.require_unattached() {
                            break Err(error);
                        }
                        crate::linux_init::log_pid1_stderr(format_args!(
                            "NAGI_DEV_TASK24_LOGIN_ATTEMPT_EXPIRED"
                        ));
                    }
                    LoginInputAction::Return => break result,
                }
            };
            let attached = attached.map(|session| {
                if runtime.identity.reset_login_failures().is_ok() {
                    unlock.succeeded();
                    LoginCompletion::Attached(session)
                } else {
                    LoginCompletion::ThrottleResetFailed(session)
                }
            });
            Ok((runtime, attached))
        }
    }
}

/// Keep the authenticated C3 launch borrowed for as long as PID 1 retains
/// the recovered C1 runtime and the corresponding live C3 receipt.
#[cfg(all(linux_task24_initial_login_runtime, not(nagi_release_build)))]
pub(in crate::linux_init) struct RecoveredBootIdentity<'boot, 'package, I, C, A, G, E> {
    boot: &'boot AuthenticatedBootService<'package>,
    data: &'boot BootVolumeInput,
    receipt: C3DurableSlotReceipt,
    principal: C1VerifiedBootSystemServicePrincipal,
    identity: C1InitialLoginAuthority<'boot, LinuxIdentitySnapshotStore, I, C, A, G, E>,
}

#[cfg(all(linux_task24_initial_login_runtime, not(nagi_release_build)))]
impl<I, C, A, G, E> RecoveredBootIdentity<'_, '_, I, C, A, G, E>
where
    I: IdentityIdSource,
    C: Clock,
    A: IdentityAuthorizer,
    G: GuestProfileCleaner,
    E: IdentityEventSink,
{
    pub(in crate::linux_init) fn reconcile_after_normal_exit(
        &self,
        package_owner: &nagi_init_package_provider::package_trust::PackageServiceSessionOwner<'_>,
    ) -> io::Result<C3DurableNormalExitReceipt> {
        use nagi_system_service_recovery_contract::{
            validate_recovery_receipts, C1RecoveryReceiptClient,
        };

        if package_owner.is_quarantined() {
            return Err(io::Error::other("boot package owner is quarantined"));
        }
        let (expected_exit, deadline) = self.request_and_reap_normal_identity_exit()?;
        self.identity.with_identity_for_terminal(|identity| {
            let scope = self.boot.recovery_scope();
            let mut client = C1SystemServiceRecoveryReceiptAdapter::new_for_verified_boot_principal(
                identity,
                &self.principal,
            );
            let mut gate = BootTerminalGate {
                boot: self.boot,
                expected: expected_exit,
                deadline,
                receipt: None,
                used: false,
            };
            let terminal = client
                .reconcile_terminal(scope, &mut gate)
                .map_err(|error| {
                    io::Error::other(format!("C1/C3 terminal reconciliation: {error:?}"))
                })?;
            let slot = gate
                .receipt
                .ok_or_else(|| io::Error::other("C3 terminal receipt absent"))?;
            if package_owner.is_quarantined() {
                return Err(io::Error::other("boot package owner is quarantined"));
            }
            validate_recovery_receipts(scope, &terminal, &slot).map_err(|error| {
                io::Error::other(format!("C1/C3 terminal receipt mismatch: {error:?}"))
            })?;
            client
                .consume_terminal_receipt(scope, terminal)
                .map_err(|error| io::Error::other(format!("C1 terminal readback: {error:?}")))?;
            Ok(slot)
        })
    }

    #[cfg(linux_task24_notes_consumer)]
    pub(in crate::linux_init) fn check_notes_session(
        &self,
        lease: super::super::pid1_live_peer_supplier::SessionLease,
    ) -> Result<(), nagi_identity_session::ResolutionError> {
        self.identity.check_notes_session(lease)
    }

    #[cfg(linux_task24_notes_consumer)]
    pub(in crate::linux_init) fn end_app_sessions(
        &self,
        issued: &nagi_identity_session::C1IssuedInteractiveSession,
        owners: &mut crate::profile_volume_notes_owner::AppStorageOwners,
    ) -> io::Result<nagi_identity_session::SessionEndReason> {
        let reason = self.finish_notes_session(issued, |identity, admission| {
            issued.end_session_with_runtime_admission(identity, admission)
        })?;
        owners.end().map_err(io::Error::other)?;
        Ok(reason)
    }

    #[cfg(all(linux_dev_ws10, not(nagi_release_build), linux_task24_notes_consumer))]
    pub(in crate::linux_init) fn revoke_app_sessions(
        &self,
        issued: &nagi_identity_session::C1IssuedInteractiveSession,
        owners: &mut crate::profile_volume_notes_owner::AppStorageOwners,
    ) -> io::Result<nagi_identity_session::SessionEndReason> {
        let reason = self.finish_notes_session(issued, |identity, admission| {
            issued.revoke_session_with_runtime_admission(identity, admission)
        })?;
        if reason != nagi_identity_session::SessionEndReason::Revoked {
            return Err(io::Error::other(
                "WS-10 Session revocation was not confirmed",
            ));
        }
        owners.revoke().map_err(io::Error::other)?;
        Ok(reason)
    }

    #[cfg(linux_task24_notes_consumer)]
    fn finish_notes_session(
        &self,
        issued: &nagi_identity_session::C1IssuedInteractiveSession,
        mut finish: impl FnMut(
            &mut IdentityService<LinuxIdentitySnapshotStore, I, C, A, G, E>,
            &nagi_identity_session::C1SystemServiceRuntimeAdmission<'_>,
        ) -> Result<
            nagi_identity_session::EndSessionResult,
            nagi_identity_session::C1InitialInteractiveSessionError,
        >,
    ) -> io::Result<nagi_identity_session::SessionEndReason> {
        use nagi_identity_session::{
            C1InitialInteractiveSessionError, EndSessionResult, SessionLifecycle,
        };
        use std::time::{Duration, Instant};

        let admission = self
            .identity
            .enter_runtime_admission(self.boot.recovery_scope())
            .map_err(|error| io::Error::other(format!("{error:?}")))?;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            // Release the identity mutex between attempts and keep the exact
            // RuntimeActive admission throughout the retry window.
            let reason = self.identity.with_identity_for_terminal(|identity| {
                match finish(identity, &admission) {
                    Ok(EndSessionResult::Ended | EndSessionResult::AlreadyEnded) => identity
                        .snapshot()
                        .sessions
                        .iter()
                        .find_map(|session| match &session.lifecycle {
                            SessionLifecycle::Ended { reason, .. }
                                if &session.session_id == issued.session_id() =>
                            {
                                Some(*reason)
                            }
                            _ => None,
                        })
                        .map(Some)
                        .ok_or_else(|| io::Error::other("C1 Notes Session end reason unavailable")),
                    Err(C1InitialInteractiveSessionError::Identity(
                        IdentityError::SessionLeaseBusy,
                    )) => Ok(None),
                    _ => Err(io::Error::other("C1 Notes Session end not confirmed")),
                }
            })?;
            if let Some(reason) = reason {
                return Ok(reason);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "C1 Notes Session effects remained busy",
                ));
            }
            std::thread::sleep(remaining.min(super::POLL_INTERVAL));
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "C1 Notes Session effects remained busy",
                ));
            }
        }
    }

    #[cfg(all(linux_dev_ws10, not(nagi_release_build), linux_task24_notes_consumer))]
    pub(in crate::linux_init) fn ws10_stop_identity(&self) -> io::Result<()> {
        self.boot.owner.c3.ws10_kill_and_reap(
            self.boot.recovery_scope(),
            &self.boot.proof.process_identity(),
            super::RETIREMENT_BUDGET,
            super::POLL_INTERVAL,
        )
    }

    fn request_and_reap_normal_identity_exit(
        &self,
    ) -> io::Result<(C3DurableNormalExitReceipt, std::time::Instant)> {
        let scope = self.boot.recovery_scope();
        let live = &self.receipt;
        if live.state() != C3SlotState::Live
            || live.service_id() != scope.service_id()
            || live.catalog_generation() != scope.catalog_generation()
            || live.c3_launch_generation() != scope.c3_launch_generation()
            || live.scope_binding_digest() != scope.binding_digest()
            || live.c1_operation_id().is_none()
        {
            return Err(io::Error::other(
                "C3 live receipt does not match the current Identity scope",
            ));
        }

        let registered = self.boot.owner.c3.registered_process_identity(scope)?;
        let process = self.boot.proof.process_identity();
        let slot = self.boot.proof.service_slot_identity();
        if !process.same_instance(&registered)
            || process.process_id() != self.boot.proof.process_id()
            || self.boot.proof.launch_generation() != scope.c3_launch_generation()
            || slot.service_id() != scope.service_id()
            || slot.catalog_generation() != scope.catalog_generation()
            || !self.boot.proof.is_live()?
        {
            return Err(io::Error::other(
                "C3 Identity launch is not live for the exact boot scope",
            ));
        }

        let control_fd = self
            .boot
            .proof
            .endpoint()
            .ok_or_else(|| io::Error::other("C3 Identity control endpoint is unavailable"))?
            .as_raw_fd();
        let deadline = std::time::Instant::now()
            .checked_add(super::RETIREMENT_BUDGET)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "C3 deadline overflow"))?;
        self.boot.proof.with_live_authority_effect(|| {
            // The signed Task24 Identity service treats EOF on its inherited
            // C3 control endpoint as its planned, successful shutdown path.
            if std::time::Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "C3 Identity exit deadline expired before shutdown request",
                ));
            }
            let result = unsafe { libc::shutdown(control_fd, libc::SHUT_WR) };
            if result == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        })??;
        crate::linux_init::log_pid1_stderr(format_args!("NAGI_DEV_TASK24_IDENTITY_EXIT_REQUESTED"));

        // C3 remains the sole owner of the process reaper and journal. Its
        // bounded wait returns only after the exact current child is reaped
        // and any terminal journal transition has been read back.
        self.boot
            .owner
            .c3
            .reap_until_quiescent_until(deadline, super::POLL_INTERVAL)?;
        let terminal = self
            .boot
            .owner
            .c3
            .latest_durable_normal_exit_scope_snapshot_until(deadline)?
            .ok_or_else(|| io::Error::other("C3 normal Identity exit proof is unavailable"))?;
        let expected_scope =
            crate::c3_system_service_recovery::RecoveryScopeSnapshot::capture(scope);
        if terminal.scope_snapshot() != &expected_scope
            || terminal.service_id() != scope.service_id()
            || terminal.catalog_generation() != scope.catalog_generation()
            || terminal.c3_launch_generation() != scope.c3_launch_generation()
            || terminal.scope_binding_digest() != scope.binding_digest()
            || terminal.process_id().get() != u64::from(process.process_id())
            || Some(terminal.c1_operation_id()) != live.c1_operation_id()
        {
            return Err(io::Error::other(
                "C3 normal Identity exit proof does not match the exact live launch",
            ));
        }
        ensure_normal_exit_deadline(deadline)?;
        log_task24_c3_normal_exit_receipt(
            "NAGI_DEV_TASK24_C3_IDENTITY_NORMAL_EXIT_REAPED",
            &terminal,
        );
        Ok((terminal, deadline))
    }

    #[cfg(all(linux_task24_owner_co_location, feature = "desktop-login"))]
    pub(in crate::linux_init) fn app_storage_owners(
        &self,
    ) -> io::Result<crate::profile_volume_notes_owner::AppStorageOwners> {
        self.data
            .try_clone()
            .map(crate::profile_volume_notes_owner::pending_with_boot_volume)
    }

    #[cfg(all(linux_task24_owner_co_location, feature = "desktop-login"))]
    pub(in crate::linux_init) fn request_notes_attachment(
        &self,
        lease: super::super::pid1_live_peer_supplier::SessionLease,
        owner: &mut crate::profile_volume_notes_owner::AppStorageOwners,
    ) -> Result<
        (
            crate::profile_volume_notes_owner::AuthorizedNotesAttachment,
            nagi_identity_session::ResolvedIdentity,
            std::sync::Arc<nagi_identity_session::C1IssuedInteractiveSession>,
        ),
        crate::profile_volume_notes_owner::ProfileVolumeNotesOwnerError,
    > {
        self.identity.request_notes_attachment(lease, owner)
    }

    #[cfg(linux_task24_settings)]
    pub(in crate::linux_init) fn change_owner_password(
        &self,
        lease: super::super::pid1_live_peer_supplier::SessionLease,
        current: &[u8],
        next: &[u8],
    ) -> crate::settings_store::password::PasswordResult {
        self.identity.change_owner_password(lease, current, next)
    }

    #[cfg(any(linux_task24_settings, feature = "linux-settings-surface"))]
    pub(in crate::linux_init) fn mirror_settings_locale(
        &self,
        lease: super::super::pid1_live_peer_supplier::SessionLease,
        locale: nagi_localization::Locale,
    ) -> io::Result<()> {
        self.identity.mirror_settings_locale(lease, locale)
    }

    #[cfg(all(linux_task24_owner_co_location, feature = "desktop-login"))]
    pub(in crate::linux_init) fn request_settings_snapshot(
        &self,
        lease: super::super::pid1_live_peer_supplier::SessionLease,
        owners: &mut crate::profile_volume_notes_owner::AppStorageOwners,
    ) -> Result<
        crate::profile_volume_notes_owner::AuthorizedProfileSnapshot,
        crate::profile_volume_notes_owner::ProfileVolumeNotesOwnerError,
    > {
        self.identity.request_profile_snapshot(
            lease,
            owners,
            crate::profile_volume_notes_owner::ProfileSnapshotKind::Settings,
        )
    }
    #[cfg(all(linux_task24_owner_co_location, feature = "desktop-login"))]
    pub(in crate::linux_init) fn request_calendar_snapshot(
        &self,
        lease: super::super::pid1_live_peer_supplier::SessionLease,
        owners: &mut crate::profile_volume_notes_owner::AppStorageOwners,
    ) -> Result<
        crate::profile_volume_notes_owner::AuthorizedProfileSnapshot,
        crate::profile_volume_notes_owner::ProfileVolumeNotesOwnerError,
    > {
        self.identity.request_profile_snapshot(
            lease,
            owners,
            crate::profile_volume_notes_owner::ProfileSnapshotKind::Calendar,
        )
    }

    #[cfg(all(
        linux_task24_owner_co_location,
        feature = "desktop-login",
        feature = "linux-notification-owner"
    ))]
    #[allow(dead_code)]
    pub(in crate::linux_init) fn request_notification_snapshot(
        &self,
        lease: super::super::pid1_live_peer_supplier::SessionLease,
        owners: &mut crate::profile_volume_notes_owner::AppStorageOwners,
    ) -> Result<
        crate::profile_volume_notes_owner::AuthorizedNotificationSnapshot,
        crate::profile_volume_notes_owner::ProfileVolumeNotesOwnerError,
    > {
        self.identity.request_notification_snapshot(lease, owners)
    }

    #[cfg(all(linux_task24_owner_co_location, feature = "desktop-login"))]
    pub(in crate::linux_init) fn request_files_root(
        &self,
        lease: super::super::pid1_live_peer_supplier::SessionLease,
        owners: &mut crate::profile_volume_notes_owner::AppStorageOwners,
    ) -> Result<
        crate::profile_volume_notes_owner::AuthorizedFilesRoot,
        crate::profile_volume_notes_owner::ProfileVolumeNotesOwnerError,
    > {
        self.identity.request_files_root(lease, owners)
    }

    /// Enter C1 issuer activity before C3's exact live gate. The issuer
    /// mutex has been released before the effect, while the C1 guard stays
    /// held through the C3 callback and durable receipt validation.
    pub(super) fn with_live_effect<R>(
        &mut self,
        effect: impl FnOnce() -> io::Result<R>,
    ) -> Result<R, BootIdentityRecoveryError> {
        let admission = self
            .identity
            .enter_runtime_admission(self.boot.recovery_scope())
            .map_err(BootIdentityRecoveryError::Recovery)?;
        let correlation = c1_runtime_admission_c3_correlation(&admission)
            .map_err(BootIdentityRecoveryError::LiveEffect)?;
        let (result, receipt) = with_c3_gate(
            correlation,
            |scope, claim, effect| {
                self.boot.owner.c3.with_durable_live_continuation_gate(
                    scope,
                    &self.boot.proof,
                    claim,
                    effect,
                )
            },
            effect,
        )
        .map_err(BootIdentityRecoveryError::LiveEffect)?;
        require_correlated_live_receipt(correlation.scope, correlation.claim, &receipt)
            .map_err(BootIdentityRecoveryError::LiveEffect)?;
        self.receipt = receipt;
        drop(admission);
        Ok(result)
    }
}

/// Recover the issuer and enter the first-login path while PID 1 still owns
/// the authenticated boot service. The Task24 launcher is supplied by the
/// existing owner and is consumed by the first-login adapter.
#[cfg(all(linux_task24_initial_login_runtime, not(nagi_release_build)))]
pub(super) fn recover_and_start_initial_login<'boot, 'package, I, C, A, G, E, Login>(
    boot: &'boot AuthenticatedBootService<'package>,
    catalog: &VerifiedRecoveryBootCatalog,
    data: &'boot BootVolumeInput,
    snapshot_path: &Path,
    account_path: &Path,
    mut create_identity: impl FnMut(
        LinuxIdentitySnapshotStore,
    ) -> IdentityService<LinuxIdentitySnapshotStore, I, C, A, G, E>,
    request_key: IdempotencyKey,
    expires_at: Option<UnixMillis>,
    login: &mut Login,
) -> Result<
    (
        RecoveredBootIdentity<'boot, 'package, I, C, A, G, E>,
        Result<Login::Attached, Login::Error>,
    ),
    BootIdentityRecoveryError,
>
where
    I: IdentityIdSource,
    C: Clock,
    A: IdentityAuthorizer,
    G: GuestProfileCleaner,
    E: IdentityEventSink,
    Login: LinuxInitialLoginOwner<
        C1InitialLoginAuthority<'boot, LinuxIdentitySnapshotStore, I, C, A, G, E>,
    >,
{
    let caller =
        seal_boot_service_principal(boot, catalog).map_err(BootIdentityRecoveryError::Principal)?;
    let (previous, (store, mut verifier)) = validate_previous_identity_terminal_before_open(
        boot.lifecycle.previous_identity_terminal.as_ref(),
        boot.lifecycle.slot.c3_launch_generation(),
        boot.recovery_scope(),
        || {
            open_boot_identity(data, snapshot_path, account_path)
                .map_err(BootIdentityRecoveryError::Data)
        },
    )?;
    let mut identity = create_identity(store);
    if let Some(previous) = previous {
        match reconcile_previous_identity_terminal(boot, &caller, &mut identity, &previous) {
            Ok(()) => {}
            Err(PreviousLaunchReconcileAttempt::RetryAfterReopen) => {
                drop(identity);
                let (retry_store, retry_verifier) =
                    open_boot_identity(data, snapshot_path, account_path)
                        .map_err(BootIdentityRecoveryError::Data)?;
                verifier = retry_verifier;
                identity = create_identity(retry_store);
                reconcile_previous_identity_terminal(boot, &caller, &mut identity, &previous)
                    .map_err(|_| {
                        BootIdentityRecoveryError::Recovery(IdentityError::StoreUnavailable)
                    })?;
            }
            Err(PreviousLaunchReconcileAttempt::Failed) => {
                return Err(BootIdentityRecoveryError::Recovery(
                    IdentityError::StoreUnavailable,
                ));
            }
        }
        drop(identity);
        let (reopened_store, reopened_verifier) =
            open_boot_identity(data, snapshot_path, account_path)
                .map_err(BootIdentityRecoveryError::Data)?;
        verifier = reopened_verifier;
        identity = create_identity(reopened_store);
    }
    let (handoff, receipt) = recover_boot_identity(boot, &caller, &mut identity)?;
    let runtime = RecoveredBootIdentity {
        boot,
        data,
        receipt,
        principal: caller,
        identity: C1InitialLoginAuthority::new(
            identity,
            handoff,
            boot.recovery_admission(),
            verifier,
            request_key,
            expires_at,
        )
        .map_err(BootIdentityRecoveryError::Recovery)?,
    };
    let attached = login.start_and_accept(&runtime.identity);
    Ok((runtime, attached))
}

#[cfg(all(linux_task24_initial_login_runtime, not(nagi_release_build)))]
struct BootTerminalGate<'boot, 'package> {
    boot: &'boot AuthenticatedBootService<'package>,
    expected: C3DurableNormalExitReceipt,
    deadline: std::time::Instant,
    receipt: Option<C3DurableNormalExitReceipt>,
    used: bool,
}

#[cfg(all(linux_task24_initial_login_runtime, not(nagi_release_build)))]
impl nagi_system_service_recovery_contract::C3RecoverySlotGate for BootTerminalGate<'_, '_> {
    fn with_reconciliation_gate<R>(
        &mut self,
        scope: &dyn SystemServiceRecoveryAdmissionScope,
        claim: C1RecoveryOperationCorrelation,
        reconcile: impl FnOnce() -> R,
    ) -> Result<R, nagi_system_service_recovery_contract::RecoveryClientError> {
        use nagi_system_service_recovery_contract::RecoveryClientError;

        let retained = self.boot.recovery_scope();
        if self.used
            || !std::ptr::addr_eq(scope, retained)
            || claim.binding_digest() != retained.binding_digest()
        {
            return Err(RecoveryClientError::Rejected);
        }
        self.used = true;
        // Normal child retirement has already committed an exact C3
        // normal-exit row carrying this C1 correlation. Reuse that proof
        // under the C3 owner gate instead of appending a generic
        // ClearedAndAbsent row, which would hide the normal-exit evidence
        // needed by the next cold boot.
        let mut normal_exit_gate = self
            .boot
            .owner
            .c3
            .durable_normal_exit_gate_until(&self.expected, self.deadline);
        let result = normal_exit_gate.with_reconciliation_gate(retained, claim, reconcile)?;
        self.receipt = Some(self.expected.clone());
        Ok(result)
    }
}

struct BootPreviousLaunchTerminalGate<'boot, 'receipt, 'package> {
    boot: &'boot AuthenticatedBootService<'package>,
    expected: &'receipt C3DurableNormalExitReceipt,
    // Bounds C3's gated journal reread and scope-validation callback. C1's
    // durable reconciliation write begins only after that gate returns.
    deadline: std::time::Instant,
    used: bool,
}

impl C1PreviousLaunchTerminalGate for BootPreviousLaunchTerminalGate<'_, '_, '_> {
    type TerminalReceipt = C3DurableNormalExitTerminalReceipt;

    fn with_previous_launch_reconciliation_gate<R>(
        &mut self,
        current_scope: &dyn SystemServiceRecoveryAdmissionScope,
        claim: C1RecoveryOperationCorrelation,
        validate_previous_scope: impl FnOnce(
            &dyn SystemServiceRecoveryAdmissionScope,
        ) -> Result<
            R,
            nagi_system_service_recovery_contract::RecoveryClientError,
        >,
    ) -> Result<
        (R, Self::TerminalReceipt),
        nagi_system_service_recovery_contract::RecoveryClientError,
    > {
        use nagi_system_service_recovery_contract::RecoveryClientError;

        if self.used
            || !std::ptr::addr_eq(current_scope, self.boot.recovery_scope())
            || claim.binding_digest() != self.expected.scope_binding_digest()
        {
            return Err(RecoveryClientError::Rejected);
        }
        self.used = true;
        let mut gate = self
            .boot
            .owner
            .c3
            .durable_normal_exit_gate_until(self.expected, self.deadline);
        gate.with_journal_bound_previous_scope(claim, validate_previous_scope)
    }
}

struct BootPreviousBootTerminalGate<'boot, 'receipt, 'package> {
    boot: &'boot AuthenticatedBootService<'package>,
    expected: &'receipt PriorBootClear,
    deadline: std::time::Instant,
    used: bool,
}

impl C1PreviousBootTerminalGate for BootPreviousBootTerminalGate<'_, '_, '_> {
    type TerminalReceipt = PriorBootClearedReceipt;

    fn with_previous_boot_reconciliation_gate<R>(
        &mut self,
        current_scope: &dyn SystemServiceRecoveryAdmissionScope,
        claim: C1RecoveryOperationCorrelation,
        validate_previous_scope: impl FnOnce(
            &dyn SystemServiceRecoveryAdmissionScope,
        ) -> Result<R, RecoveryClientError>,
    ) -> Result<(R, Self::TerminalReceipt), RecoveryClientError> {
        if self.used || !std::ptr::addr_eq(current_scope, self.boot.recovery_scope()) {
            return Err(RecoveryClientError::Rejected);
        }
        self.used = true;
        self.boot
            .owner
            .c3
            .with_durable_prior_boot_cleared_gate_until(
                self.expected,
                current_scope,
                claim,
                self.deadline,
                validate_previous_scope,
            )
    }
}

fn validate_previous_identity_terminal(
    previous: Option<&PreviousIdentityTerminal>,
    reserved_generation: std::num::NonZeroU64,
    current_scope: &dyn SystemServiceRecoveryAdmissionScope,
) -> Result<Option<PreviousIdentityTerminal>, BootIdentityRecoveryError> {
    let current_generation = current_scope.c3_launch_generation();
    if reserved_generation != current_generation {
        return Err(BootIdentityRecoveryError::LiveEffect(io::Error::new(
            io::ErrorKind::InvalidData,
            "C3 current scope differs from its reserved boot generation",
        )));
    }

    let catalog = previous.map(PreviousIdentityTerminal::service_and_catalog);
    super::validate_previous_launch_catalog(
        catalog,
        current_scope.service_id(),
        current_scope.catalog_generation(),
    )
    .map_err(BootIdentityRecoveryError::LiveEffect)?;
    super::validate_previous_launch_generation(previous, current_generation)
        .map_err(BootIdentityRecoveryError::LiveEffect)?;
    // A previous boot can leave only a slot reservation or an uncorrelated
    // child. The clearance validates C3's next generation, but only a
    // correlated record can enter C1's previous-operation receipt gate.
    // The ordinary new-intent path still rejects an unresolved C1 journal.
    Ok(previous
        .filter(|terminal| match terminal {
            PreviousIdentityTerminal::NormalExit(_) => true,
            PreviousIdentityTerminal::PriorBootCleared(clear) => clear.has_c1_claim(),
        })
        .cloned())
}

/// Validate previous C3 evidence before opening the selected C1 store. Keeping
/// the open operation behind this boundary makes fail-closed ordering testable
/// without touching any selected Data root.
pub(in crate::linux_init) fn validate_previous_identity_terminal_before_open<T>(
    previous: Option<&PreviousIdentityTerminal>,
    reserved_generation: std::num::NonZeroU64,
    current_scope: &dyn SystemServiceRecoveryAdmissionScope,
    open: impl FnOnce() -> Result<T, BootIdentityRecoveryError>,
) -> Result<(Option<PreviousIdentityTerminal>, T), BootIdentityRecoveryError> {
    let previous =
        validate_previous_identity_terminal(previous, reserved_generation, current_scope)?;
    let opened = open()?;
    Ok((previous, opened))
}

fn ensure_normal_exit_deadline(deadline: std::time::Instant) -> io::Result<()> {
    if std::time::Instant::now() >= deadline {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "C3 normal Identity exit deadline expired",
        ));
    }
    Ok(())
}

pub(in crate::linux_init) fn log_task24_c3_normal_exit_receipt(
    marker: &str,
    receipt: &C3DurableNormalExitReceipt,
) {
    crate::linux_init::log_pid1_stderr(format_args!(
        "{marker} service={} catalog_generation={} c3_launch_generation={} launch_instance_id={} process_id={} c1_operation_id={} terminal_revision={} terminal_operation_id={}",
        receipt.service_id(),
        receipt.catalog_generation().get(),
        receipt.c3_launch_generation().get(),
        receipt.launch_instance_id().get(),
        receipt.process_id().get(),
        receipt.c1_operation_id().get(),
        receipt.terminal_revision().get(),
        receipt.terminal_operation_id().get(),
    ));
}

enum PreviousLaunchReconcileAttempt {
    RetryAfterReopen,
    Failed,
}

fn reconcile_previous_identity_terminal<I, C, A, G, E>(
    boot: &AuthenticatedBootService<'_>,
    caller: &C1VerifiedBootSystemServicePrincipal,
    identity: &mut IdentityService<LinuxIdentitySnapshotStore, I, C, A, G, E>,
    previous: &PreviousIdentityTerminal,
) -> Result<(), PreviousLaunchReconcileAttempt>
where
    I: IdentityIdSource,
    C: Clock,
    A: IdentityAuthorizer,
    G: GuestProfileCleaner,
    E: IdentityEventSink,
{
    let current_scope = boot.recovery_scope();
    // Start one absolute budget before C1 admission reaches the C3 gate. If
    // C1 preflight consumes it, C3 fails closed before invoking its callback.
    let deadline = std::time::Instant::now()
        .checked_add(super::RETIREMENT_BUDGET)
        .ok_or(PreviousLaunchReconcileAttempt::Failed)?;
    let mut adapter =
        C1SystemServiceRecoveryReceiptAdapter::new_for_verified_boot_principal(identity, caller);
    let reconciliation = match previous {
        PreviousIdentityTerminal::NormalExit(expected) => {
            let mut gate = BootPreviousLaunchTerminalGate {
                boot,
                expected,
                deadline,
                used: false,
            };
            adapter.reconcile_previous_launch_terminal(current_scope, &mut gate)
        }
        PreviousIdentityTerminal::PriorBootCleared(expected) => {
            let mut gate = BootPreviousBootTerminalGate {
                boot,
                expected,
                deadline,
                used: false,
            };
            adapter.reconcile_previous_boot_terminal(current_scope, &mut gate)
        }
    };
    let terminal = match reconciliation {
        Ok(terminal) => terminal,
        Err(nagi_system_service_recovery_contract::RecoveryClientError::OutcomeUnknown) => {
            return Err(PreviousLaunchReconcileAttempt::RetryAfterReopen);
        }
        Err(_) => return Err(PreviousLaunchReconcileAttempt::Failed),
    };
    adapter
        .consume_previous_launch_terminal_receipt(terminal)
        .map_err(|_| PreviousLaunchReconcileAttempt::RetryAfterReopen)?;
    #[cfg(all(linux_task24_initial_login_runtime, not(nagi_release_build)))]
    match previous {
        PreviousIdentityTerminal::NormalExit(receipt) => log_task24_c3_normal_exit_receipt(
            "NAGI_DEV_TASK24_PREVIOUS_IDENTITY_TERMINAL_CONSUMED",
            receipt,
        ),
        PreviousIdentityTerminal::PriorBootCleared(_) => super::super::log_pid1_stderr(
            format_args!("NAGI_DEV_WS10_PRIOR_ABNORMAL_RECOVERY_CONFIRMED"),
        ),
    }
    Ok(())
}

// This contract fixture intentionally stays separate from BootTerminalGate.
// It tests the receipt adapter contract without claiming a production C3
// journal or rebooted Task24 login result.
#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
#[path = "linux_c1_prior_launch_gate_fixture.rs"]
mod prior_launch_gate_fixture;

struct BootRecoveryGate<'boot, 'package> {
    boot: &'boot AuthenticatedBootService<'package>,
    receipt: Option<C3DurableSlotReceipt>,
    used: bool,
}

impl C1SystemServiceRecoveryEffectGate for BootRecoveryGate<'_, '_> {
    fn apply_recovery_effect<R>(
        &mut self,
        scope: &dyn SystemServiceRecoveryAdmissionScope,
        operation: C1RecoveryOperationIdentity,
        effect: impl FnOnce() -> Result<R, IdentityError>,
    ) -> Result<Result<R, IdentityError>, RecoveryEffectGateError> {
        let admission = self.boot.recovery_scope();
        if self.used
            || !std::ptr::eq(scope, admission)
            || operation.binding_digest() != admission.binding_digest()
        {
            return Err(RecoveryEffectGateError::Unavailable);
        }
        self.used = true;
        let claim = correlated_c3_claim(self.boot, scope, operation)
            .map_err(|_| RecoveryEffectGateError::Unavailable)?;
        let (result, receipt) = self
            .boot
            .owner
            .c3
            .with_durable_live_effect_gate(scope, &self.boot.proof, claim, effect)
            .map_err(|_| RecoveryEffectGateError::Unavailable)?;
        require_correlated_live_receipt(scope, claim, &receipt)
            .map_err(|_| RecoveryEffectGateError::Unavailable)?;
        self.receipt = Some(receipt);
        Ok(result)
    }
}

fn correlated_c3_claim(
    boot: &AuthenticatedBootService<'_>,
    scope: &dyn SystemServiceRecoveryAdmissionScope,
    operation: C1RecoveryOperationIdentity,
) -> io::Result<C1RecoveryOperationCorrelation> {
    if !std::ptr::eq(scope, boot.recovery_scope()) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "C1 operation does not match the boot admission",
        ));
    }
    claim_for_admitted_scope(scope, operation)
}

fn c1_runtime_admission_c3_correlation<'admission>(
    admission: &'admission C1SystemServiceRuntimeAdmission<'_>,
) -> io::Result<C1RuntimeAdmissionC3Correlation<'admission>> {
    // The non-clone C1 admission already binds the handoff to this scope.
    // Keep both correlated values together so the C3 gate cannot be called
    // with the admission's operation and a separately selected scope. C3
    // still validates its own proof, durable Live row, and exact receipt.
    let operation = admission.operation_identity();
    from_scope_operation(
        admission.scope(),
        operation.operation_id(),
        *operation.binding_digest(),
    )
}

fn claim_for_admitted_scope(
    scope: &dyn SystemServiceRecoveryAdmissionScope,
    operation: C1RecoveryOperationIdentity,
) -> io::Result<C1RecoveryOperationCorrelation> {
    from_scope_operation(scope, operation.operation_id(), *operation.binding_digest())
        .map(|correlation| correlation.claim)
}

fn require_correlated_live_receipt(
    scope: &dyn SystemServiceRecoveryAdmissionScope,
    claim: C1RecoveryOperationCorrelation,
    receipt: &C3DurableSlotReceipt,
) -> io::Result<()> {
    if receipt.state() != C3SlotState::Live
        || receipt.c1_operation_id() != Some(claim.operation_id())
        || receipt.service_id() != scope.service_id()
        || receipt.catalog_generation() != scope.catalog_generation()
        || receipt.c3_launch_generation() != scope.c3_launch_generation()
        || receipt.scope_binding_digest() != claim.binding_digest()
    {
        return Err(io::Error::other(
            "C3 live receipt does not match the C1 operation",
        ));
    }
    Ok(())
}

/// Start recovery after principal issuance releases its gate and retain both
/// owners' evidence for the same authenticated boot launch.
fn recover_boot_identity<I, C, A, G, E>(
    boot: &AuthenticatedBootService<'_>,
    caller: &C1VerifiedBootSystemServicePrincipal,
    identity: &mut IdentityService<LinuxIdentitySnapshotStore, I, C, A, G, E>,
) -> Result<(C1SystemServiceRuntimeHandoff, C3DurableSlotReceipt), BootIdentityRecoveryError>
where
    I: IdentityIdSource,
    C: Clock,
    A: IdentityAuthorizer,
    G: GuestProfileCleaner,
    E: IdentityEventSink,
{
    let scope = boot.recovery_scope();
    let mut gate = BootRecoveryGate {
        boot,
        receipt: None,
        used: false,
    };
    let handoff =
        C1SystemServiceRecoveryReceiptAdapter::new_for_verified_boot_principal(identity, caller)
            .recover_with_new_intent_into_runtime(scope, &mut gate)
            .map_err(BootIdentityRecoveryError::Recovery)?;
    let receipt = gate
        .receipt
        .filter(|receipt| {
            let operation = handoff.operation_identity();
            receipt.c1_operation_id() == Some(operation.operation_id())
                && receipt.scope_binding_digest() == operation.binding_digest()
        })
        .ok_or(BootIdentityRecoveryError::Recovery(
            IdentityError::StoreUnavailable,
        ))?;
    Ok((handoff, receipt))
}

/// Open the actual C1 snapshot store and retain the verifier on the same
/// owner-selected Data volume. Both relative paths come from the boot owner.
fn open_boot_identity(
    data: &BootVolumeInput,
    snapshot_path: &Path,
    account_path: &Path,
) -> io::Result<(LinuxIdentitySnapshotStore, LinuxAccountVerifier)> {
    let (directory, verifier) = data.identity_inputs_for_boot(account_path, snapshot_path)?;
    let store = LinuxIdentitySnapshotStore::open(directory).map_err(|error| {
        io::Error::other(format!("identity snapshot directory rejected: {error:?}"))
    })?;
    Ok((store, verifier))
}
