//! Which live Home launch may ask PID 1 to discover apps, open apps, or search.

use libnagi::launch::{GrantCheck, LaunchRecord};
use nagi_model::AppId;

pub(crate) const HOME: &[u8] = b"org.nagi.home";
pub(crate) const DISCOVER: &[u8] = b"apps.discover";
pub(crate) const LAUNCH: &[u8] = b"apps.launch";
pub(crate) const RESOURCE_SEARCH: &[u8] = b"home.resources.search";

/// The only capabilities that take effect without a decision by the user. A
/// new entry needs a decision by the product owner and a new ADR.
const WITHOUT_DECISION: [(&[u8], &[u8]); 2] = [(HOME, DISCOVER), (HOME, LAUNCH)];

/// Whether the live launch `app_id` may use `capability` on the Home channel.
///
/// `check` is what the Supervisor says for exactly that launch and capability.
/// It covers that the launch is live, that the signed manifest declares the
/// capability, and what the user decided. The table is required as well, and
/// replaces only a decision that was not made: a recorded `Deny` still refuses.
///
/// Everything outside the table is refused here, whatever the user decided.
/// Other services ask the Supervisor themselves, as ADR 0051 says.
pub(crate) fn permitted(app_id: AppId, capability: &[u8], check: GrantCheck) -> bool {
    let listed = WITHOUT_DECISION
        .iter()
        .any(|(app, listed)| AppId::from_identifier(app) == app_id && *listed == capability);
    listed && matches!(check, GrantCheck::Granted | GrantCheck::ConsentRequired)
}

/// A live signed Home launch may ask Desktop for provider-specific consent.
/// The caller must still check the selected provider's current Session consent
/// before any resource lookup or open. Supervisor Deny always takes precedence.
pub(crate) fn may_request_resource_search(app_id: AppId, check: GrantCheck) -> bool {
    app_id == AppId::from_identifier(HOME)
        && matches!(check, GrantCheck::Granted | GrantCheck::ConsentRequired)
}

#[cfg(any(feature = "linux-notes-app", feature = "linux-files-app"))]
pub(in super::super) fn launch_may_request_resource_search(launch: &LaunchRecord) -> bool {
    may_request_resource_search(
        launch.app_id,
        crate::supervisor::check_grant(launch.app_id, launch.app_session_id, RESOURCE_SEARCH),
    )
}
