# Proposed ADR: Home notification presentation and Settings sources

Status: proposed

Date: 2026-12-28

Scope: M14.08, M11.05, M11.06

Related: [ADR 0076](0076-home-app-list-and-launch-without-consent.md), [DEC-096](../product-decisions/DEC-096-settings-notifications-context-adaptive-staged.md), [Settings watch contract](../../crates/nagi-settings-watch-contract/README.md)

## Context

M14.08 requires a representative first-party notification to appear through a UI adapter on the Linux target. Notification Core already builds an authorized, localized and redacted `NotificationUiView`. M14.02 is responsible for the formal service, its caller identity and its persistence. Home already offers a first-party surface within the authenticated Desktop Session. Its application grant covers app discovery and launch.

M11.05 and M11.06 require a product Settings service and one ordered stream for language, notification enablement and model preference. The Host contract already defines a scope snapshot, monotonic change cursor and replacement snapshot after a retention gap or stream change.

## Decision

### Show a read-only notification inside Home

Place the first presentation inside the existing Home view. The authenticated Desktop Session's UI owner draws the presentation within Home's displayed region using the existing composition path. The Home child receives no notification value, store handle, or service access. Its signed manifest grants stay as specified in ADR 0076.

The UI owner takes a projected `NotificationUiView` through the formal M14.02 route. The service resolves the authenticated Session and Profile from the existing caller, runs the ordinary Read decision, and applies visibility, expiry and redaction before producing the value. If this route has no existing authorized UI caller, the slot remains empty until the ownership decision supplies one. Action labels remain redacted by the same projection. The first increment shows a representative notice only.

Before displaying a pending view, the UI owner checks that the Session and Profile instance still match and that the view has not expired. Updates that can invalidate a held view require a fresh authorized read. Closing Home, ending the Session, changing Profile or denying Read clears the slot and any pending view. No separate always-running UI is required.

### Supply all three settings from the authenticated Profile owner

Use the existing Profile Settings persistence owner as the source of the effective language, notification enablement and model preference. The existing authenticated Settings operation is the write route. The Linux Settings owner currently persists locale and theme through `SettingsSnapshotScope`. Its locale, not the app's display cache, seeds the language field. No persisted notification or model field is established by the existing Settings codec. After a successful durable write, publish the effective change through a single instance of the M11 watch contract associated with that Profile scope and owner incarnation. A refused write or an unchanged effective value emits no change. For an unknown write result, read the authoritative value and revision through the existing access path before publishing. Never resend the write to reconcile it. A restarted owner reads the effective values again and starts a fresh stream identity. Consumers replace their snapshot after a gap, a restart, or a Profile switch.

The Desktop receives confirmed choices from the existing write owner in storage revision order. Before replay, it reauthorizes its Profile snapshot and confirms that the retained sequence ends at the stored revision and effective choices. If the write owner could not confirm an outcome or the bounded queue leaves a gap, the Desktop uses a fresh authoritative snapshot whenever it cannot reconstruct the sequence. Intermediate choices are kept only for the live Desktop Session.

The M14 service consumes the notification setting and the selected language from this interface with the same authenticated Profile binding. The model manager reads the stored preference, then independently reports runtime availability and health. A preference does not select an unverified model, initiate a download or establish runtime availability.

### Persist notification enablement and model preference

The 2026-12-28 owner decision assigns both optional fields to the existing Profile Settings object. Schema 1 keeps the same container, storage key and authorization. `notifications_enabled` accepts a JSON boolean and defaults to disabled when absent. `model_preference` accepts `automatic`, `standard` or `lite` and defaults to `automatic` when absent. Missing fields on older snapshots do not require migration or an immediate write. The owner rejects an unsupported notification or model value or type, including null, and leaves the snapshot untouched. Writing either choice changes only its key in an existing object. The owner checks that an unreadable or absent legacy language or theme was preserved against the same expected revision. A new object uses the current language and default theme.

A schema 1 binary from before this change ignores these keys when reading preferences and preserves them as unknown fields when saving language or theme. Its runtime uses the notification and model behavior of that binary. On return to the newer binary, the stored choices take effect again. Replacing the Profile Settings object with an older backup that predates the fields restores their defaults. The existing compare-and-replace and unknown-outcome handling applies to both optional fields.

## Alternatives

A standalone notification center would add another lifecycle and display owner before one notification can be verified. Letting the Home process fetch notifications would require a separate capability and consent path. Composing the redacted view under the existing Desktop UI owner keeps first presentation within Home and preserves the ownership of notification data.

Separate notification and model setting stores would let consumers observe changes in different orders and require reconciliation across restarts. The existing Profile settings owner can publish one identity and ordered stream over already-authorized, durable effective values.

## Acceptance

- Host: a localized representative notification appears in the Home presentation for an authorized, live same-Profile caller; denied, expired, dismissed and previous-session views are cleared. Test title, body, source and action-label redaction and confirm that no view payload reaches the Home child.
- Host: language, notification and model changes share one ordered stream. Test denied writes, duplicate/no-op values, failed persistence, missed changes, owner restart and Profile switching. Confirm that changing preference does not start a model.
- Target: using the formal M14.02 endpoint, publish a synthetic first-party notice, observe Home showing the authorized localized view, then verify its disappearance after expiry or Session change and confirm that a denied notice did not appear. For M11.05/06, observe all three values from the same Settings owner, one successful authorized persistent change per field, and a fresh snapshot in a new owner incarnation.
- Keep this proposal at design status until Astra-R and another independent reviewer have no P1/P2 on the same head. Formal service registration and the authorized caller are prerequisites. Capture product observations and development Host evidence separately.
