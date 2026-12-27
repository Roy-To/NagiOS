use nagi_system_service_recovery_contract::{
    C1RecoveryOperationCorrelation, SystemServiceRecoveryAdmissionScope,
};
use std::{io, num::NonZeroU64};

/// Scope and operation copied from one C1 runtime admission. Keeping these
/// values together prevents the PID 1 caller from pairing an admitted C1
/// operation with a separately selected scope at the C3 gate.
#[derive(Clone, Copy)]
pub(super) struct C1RuntimeAdmissionC3Correlation<'scope> {
    pub(super) scope: &'scope dyn SystemServiceRecoveryAdmissionScope,
    pub(super) claim: C1RecoveryOperationCorrelation,
}

pub(super) fn from_scope_operation<'scope>(
    scope: &'scope dyn SystemServiceRecoveryAdmissionScope,
    operation_id: NonZeroU64,
    operation_binding_digest: [u8; 32],
) -> io::Result<C1RuntimeAdmissionC3Correlation<'scope>> {
    if operation_binding_digest != *scope.binding_digest() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "C1 operation does not match the boot admission",
        ));
    }
    Ok(C1RuntimeAdmissionC3Correlation {
        scope,
        claim: C1RecoveryOperationCorrelation::new(operation_id, operation_binding_digest),
    })
}

pub(super) fn with_c3_gate<'effect, T, U, Gate, Effect>(
    correlation: C1RuntimeAdmissionC3Correlation<'_>,
    gate: Gate,
    effect: Effect,
) -> io::Result<U>
where
    Gate: FnOnce(
        &dyn SystemServiceRecoveryAdmissionScope,
        C1RecoveryOperationCorrelation,
        Box<dyn FnOnce() -> io::Result<T> + 'effect>,
    ) -> io::Result<U>,
    Effect: FnOnce() -> io::Result<T> + 'effect,
{
    gate(correlation.scope, correlation.claim, Box::new(effect))
}

#[cfg(test)]
mod tests {
    // This tests the PID 1 forwarding seam after C1 issues its opaque
    // admission; production still performs real C1 admission and C3 proof and
    // exact durable-receipt validation around the callback.
    use super::{from_scope_operation, with_c3_gate};
    use nagi_system_service_recovery_contract::{
        canonical_recovery_binding_digest, C1RecoveryOperationCorrelation,
        RecoveryLifecycleTransition, SystemServiceRecoveryAdmissionScope,
        SystemServiceRecoveryScopeInput,
    };
    use std::{cell::Cell, io, num::NonZeroU64};

    struct TestScope {
        service_id: &'static str,
        binding_digest: [u8; 32],
    }

    impl TestScope {
        fn new(service_id: &'static str) -> Self {
            const SIGNED_PACKAGE_SHA256: [u8; 32] = [0x11; 32];
            const EXECUTABLE_SHA256: [u8; 32] = [0x22; 32];
            let binding_digest =
                canonical_recovery_binding_digest(&SystemServiceRecoveryScopeInput {
                    service_id,
                    principal_id: "principal:owner",
                    caller_context_id: "caller:pid1",
                    mapping_generation: NonZeroU64::new(3).expect("nonzero fixture generation"),
                    role: "role:identity",
                    catalog_generation: NonZeroU64::new(5).expect("nonzero fixture generation"),
                    transition: RecoveryLifecycleTransition::Initial,
                    package_id: "package:identity",
                    package_app_id: 7,
                    canonical_entry: "bin/identity",
                    signed_package_sha256: &SIGNED_PACKAGE_SHA256,
                    executable_sha256: &EXECUTABLE_SHA256,
                    package_generation: 9,
                    c3_launch_generation: NonZeroU64::new(11).expect("nonzero fixture generation"),
                    uid: 1000,
                    gid: 1000,
                });
            Self {
                service_id,
                binding_digest,
            }
        }
    }

    impl SystemServiceRecoveryAdmissionScope for TestScope {
        fn service_id(&self) -> &str {
            self.service_id
        }

        fn principal_id(&self) -> &str {
            "principal:owner"
        }

        fn caller_context_id(&self) -> &str {
            "caller:pid1"
        }

        fn mapping_generation(&self) -> NonZeroU64 {
            NonZeroU64::new(3).expect("nonzero fixture generation")
        }

        fn role(&self) -> &str {
            "role:identity"
        }

        fn catalog_generation(&self) -> NonZeroU64 {
            NonZeroU64::new(5).expect("nonzero fixture generation")
        }

        fn transition(&self) -> RecoveryLifecycleTransition {
            RecoveryLifecycleTransition::Initial
        }

        fn package_id(&self) -> &str {
            "package:identity"
        }

        fn package_app_id(&self) -> u64 {
            7
        }

        fn canonical_entry(&self) -> &str {
            "bin/identity"
        }

        fn signed_package_sha256(&self) -> &[u8; 32] {
            &[0x11; 32]
        }

        fn executable_sha256(&self) -> &[u8; 32] {
            &[0x22; 32]
        }

        fn package_generation(&self) -> u64 {
            9
        }

        fn c3_launch_generation(&self) -> NonZeroU64 {
            NonZeroU64::new(11).expect("nonzero fixture generation")
        }

        fn credentials(&self) -> (u32, u32) {
            (1000, 1000)
        }

        fn binding_digest(&self) -> &[u8; 32] {
            &self.binding_digest
        }
    }

    fn exercise_c3_gate(
        scope: &TestScope,
        operation_id: NonZeroU64,
        operation_binding: [u8; 32],
        expected_scope: &TestScope,
        expected_operation_id: NonZeroU64,
        effect_calls: &Cell<usize>,
    ) -> io::Result<()> {
        let correlation = from_scope_operation(scope, operation_id, operation_binding)?;
        with_c3_gate(
            correlation,
            |admitted_scope,
             claim: C1RecoveryOperationCorrelation,
             effect: Box<dyn FnOnce() -> io::Result<()> + '_>| {
                // The production C3 gate performs scope, binding, proof, and
                // operation checks before calling the protected closure.
                if admitted_scope.service_id() != expected_scope.service_id()
                    || admitted_scope.binding_digest() != expected_scope.binding_digest()
                    || claim.binding_digest() != expected_scope.binding_digest()
                    || claim.operation_id() != expected_operation_id
                {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "test C3 gate rejected admission correlation",
                    ));
                }
                effect()
            },
            || {
                effect_calls.set(effect_calls.get() + 1);
                Ok(())
            },
        )
    }

    #[test]
    fn owner_registration_effect_runs_only_for_the_same_admission_correlation() {
        let scope = TestScope::new("service:identity");
        let operation_id = NonZeroU64::new(17).expect("nonzero fixture operation");
        let effects = Cell::new(0);

        exercise_c3_gate(
            &scope,
            operation_id,
            *scope.binding_digest(),
            &scope,
            operation_id,
            &effects,
        )
        .expect("matching C1 admission must enter the C3 gate");

        assert_eq!(effects.get(), 1, "protected registration effect runs once");
    }

    #[test]
    fn owner_registration_rejects_a_different_scope_before_the_effect() {
        let admitted_scope = TestScope::new("service:identity");
        let other_scope = TestScope::new("service:other");
        let operation_id = NonZeroU64::new(17).expect("nonzero fixture operation");
        let effects = Cell::new(0);

        let result = exercise_c3_gate(
            &admitted_scope,
            operation_id,
            *admitted_scope.binding_digest(),
            &other_scope,
            operation_id,
            &effects,
        );

        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(
            effects.get(),
            0,
            "a scope mismatch must not run registration"
        );
    }

    #[test]
    fn owner_registration_rejects_a_different_binding_before_the_effect() {
        let scope = TestScope::new("service:identity");
        let operation_id = NonZeroU64::new(17).expect("nonzero fixture operation");
        let other_scope = TestScope::new("service:other");
        let effects = Cell::new(0);

        let result = exercise_c3_gate(
            &scope,
            operation_id,
            *other_scope.binding_digest(),
            &scope,
            operation_id,
            &effects,
        );

        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(
            effects.get(),
            0,
            "a binding mismatch must not run registration"
        );
    }

    #[test]
    fn owner_registration_rejects_a_different_operation_before_the_effect() {
        let scope = TestScope::new("service:identity");
        let operation_id = NonZeroU64::new(17).expect("nonzero fixture operation");
        let other_operation_id = NonZeroU64::new(18).expect("nonzero fixture operation");
        let effects = Cell::new(0);

        let result = exercise_c3_gate(
            &scope,
            operation_id,
            *scope.binding_digest(),
            &scope,
            other_operation_id,
            &effects,
        );

        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(
            effects.get(),
            0,
            "an operation mismatch must not run registration"
        );
    }
}
