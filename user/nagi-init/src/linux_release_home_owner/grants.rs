//! Which app may ask PID 1 for the app list and to open an app (ADR 0076).

use libnagi::launch::GrantCheck;
use nagi_model::AppId;

pub(crate) const DISCOVER: &[u8] = b"apps.discover";
pub(crate) const LAUNCH: &[u8] = b"apps.launch";

/// The only capabilities that take effect without a decision by the user. A
/// new entry needs a decision by the product owner and a new ADR.
const WITHOUT_DECISION: [(&[u8], &[u8]); 2] =
    [(b"org.nagi.home", DISCOVER), (b"org.nagi.home", LAUNCH)];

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
