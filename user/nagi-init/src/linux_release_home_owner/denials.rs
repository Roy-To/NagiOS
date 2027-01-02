//! The user's saved refusals of Home resource searches.
//!
//! A saved refusal only ever takes a search away. Without one, the signed
//! declaration, the Supervisor, and this Session's consent decide as before.

use std::sync::Mutex;

use nagi_home_owner_channel::SearchTarget;
use nagi_profile_volume_notes_owner::permission_contract::{
    AccessRequest, CapabilityDefinition, CapabilityId, CapabilityRegistry, CapabilityScope,
    PrincipalId, UnixTimestamp,
};
use nagi_profile_volume_notes_owner::{PermissionPolicyChange, PermissionPolicyOutcome};

use super::grants;
use crate::profile_volume_notes_owner::{AuthorizedPermissionPolicy, ProfileVolumeNotesOwnerError};

/// `None` when the Profile's policy could not be opened, which refuses every
/// search. Each Home launch opens it again.
pub(in super::super) struct SavedDenials(Mutex<Option<AuthorizedPermissionPolicy>>);

impl SavedDenials {
    pub(in super::super) fn new(policy: Option<AuthorizedPermissionPolicy>) -> Self {
        Self(Mutex::new(policy))
    }

    /// Whether the confirmed policy holds no refusal of `target`. An
    /// unreadable policy refuses. Call this outside any C1 Session effect.
    pub(super) fn permits(&self, target: SearchTarget) -> bool {
        let Some((registry, request)) = search_request(target) else {
            return false;
        };
        self.0.lock().is_ok_and(|policy| {
            policy
                .as_ref()
                .is_some_and(|policy| policy.explicitly_denies(registry, &request) == Ok(false))
        })
    }

    /// Save a refusal of `target` that outlives this Session. Desktop calls it
    /// only after the user chose so on its own confirmation screen. Anything
    /// but `Applied` and `Unchanged` must not be shown as saved.
    #[allow(dead_code, reason = "called by the Desktop confirmation screen")]
    pub(in super::super) fn deny(
        &self,
        target: SearchTarget,
        now: UnixTimestamp,
    ) -> Result<PermissionPolicyOutcome, ProfileVolumeNotesOwnerError> {
        use ProfileVolumeNotesOwnerError::Unavailable;

        let (registry, request) = search_request(target).ok_or(Unavailable)?;
        let mut policy = self.0.lock().map_err(|_| Unavailable)?;
        let policy = policy.as_mut().ok_or(Unavailable)?;
        if policy.explicitly_denies(registry.clone(), &request)? {
            return Ok(PermissionPolicyOutcome::Unchanged);
        }
        policy.restrict(registry, &request, PermissionPolicyChange::Deny, now)
    }
}

/// The saved identity of one search: Home, the capability that its signed
/// manifest declares, and the app that owns the searched resources.
fn search_request(target: SearchTarget) -> Option<(CapabilityRegistry, AccessRequest)> {
    let capability = CapabilityId::new(std::str::from_utf8(grants::RESOURCE_SEARCH).ok()?).ok()?;
    let mut registry = CapabilityRegistry::new();
    registry
        .register(CapabilityDefinition {
            id: capability.clone(),
            description: "Search the resources of another app from Home".into(),
        })
        .ok()?;
    let request = AccessRequest::new(
        PrincipalId::new(std::str::from_utf8(grants::HOME).ok()?).ok()?,
        capability.clone(),
        CapabilityScope::Opaque {
            namespace: capability,
            resource: target.owner_app_id().to_owned(),
        },
    );
    Some((registry, request))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::profile_volume_notes_owner::denial_in_force;
    use nagi_profile_volume_notes_owner::permission_contract::{
        FailingPolicyStore, GrantLifetime, GrantSource, InMemoryPolicyStore, PermissionEvaluator,
        PolicyStore, SessionId,
    };

    const SAVED_AT: u64 = 1_000;

    fn denied<S: PolicyStore>(store: S, target: SearchTarget, now: u64) -> Result<bool, ()> {
        let (registry, request) = search_request(target).unwrap();
        let evaluator = PermissionEvaluator::new(registry, store);
        denial_in_force(
            UnixTimestamp::from_unix_seconds(now),
            SessionId::new("session_later").unwrap(),
            |context| Ok(evaluator.explain(&request, context).reason()),
        )
        .map_err(|_| ())
    }

    fn reopened(saved: &str) -> InMemoryPolicyStore {
        InMemoryPolicyStore::from_json(saved.as_bytes()).unwrap()
    }

    /// The bytes that a saved refusal of Files leaves.
    fn files_refused() -> String {
        let (registry, request) = search_request(SearchTarget::Files).unwrap();
        let mut evaluator = PermissionEvaluator::new(registry, InMemoryPolicyStore::new());
        evaluator
            .deny(
                &request,
                GrantLifetime::Persistent,
                GrantSource::User,
                None,
                UnixTimestamp::from_unix_seconds(SAVED_AT),
                None,
            )
            .unwrap();
        evaluator.into_store().to_json().unwrap()
    }

    #[test]
    fn a_saved_refusal_takes_away_only_its_own_search() {
        let saved = files_refused();
        // An earlier clock must not bring the search back.
        for now in [SAVED_AT + 1, SAVED_AT, SAVED_AT - 1, 0] {
            assert_eq!(denied(reopened(&saved), SearchTarget::Files, now), Ok(true));
            assert_eq!(
                denied(reopened(&saved), SearchTarget::Notes, now),
                Ok(false)
            );
        }
        // No saved choice leaves the other checks to decide.
        for target in [SearchTarget::Files, SearchTarget::Notes] {
            assert_eq!(
                denied(InMemoryPolicyStore::new(), target, SAVED_AT),
                Ok(false)
            );
        }
    }

    #[test]
    fn an_unreadable_policy_refuses_every_search() {
        let unopened = SavedDenials::new(None);
        for target in [SearchTarget::Files, SearchTarget::Notes] {
            assert_eq!(denied(FailingPolicyStore, target, SAVED_AT), Err(()));
            assert!(!unopened.permits(target));
            assert!(unopened
                .deny(target, UnixTimestamp::from_unix_seconds(SAVED_AT))
                .is_err());
        }
    }

    /// These strings are stored on the user's Data.
    #[test]
    fn the_saved_identity_uses_the_existing_product_names() {
        for (target, app) in [
            (SearchTarget::Files, "org.nagi.files"),
            (SearchTarget::Notes, "org.nagi.notes"),
        ] {
            let (_, request) = search_request(target).unwrap();
            assert_eq!(
                request,
                AccessRequest::new(
                    PrincipalId::new("org.nagi.home").unwrap(),
                    CapabilityId::new("home.resources.search").unwrap(),
                    CapabilityScope::Opaque {
                        namespace: CapabilityId::new("home.resources.search").unwrap(),
                        resource: app.into(),
                    },
                )
            );
        }
    }

    /// CI selects Home owner tests by name, so the selected consent test runs
    /// these as well.
    pub(in super::super) fn check_all() {
        a_saved_refusal_takes_away_only_its_own_search();
        an_unreadable_policy_refuses_every_search();
        the_saved_identity_uses_the_existing_product_names();
    }
}
