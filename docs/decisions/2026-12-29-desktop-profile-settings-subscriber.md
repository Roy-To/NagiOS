# Desktop subscriber for Profile Settings

Status: proposed for boundary review · 2026-12-29

The authenticated Desktop Session holds one subscriber view alongside its
existing Profile Settings watch. It starts from an authorized snapshot.
Before deciding whether to display Home notifications, the Desktop asks the
watch for updates after its local cursor. The watch rechecks the stored Profile
scope on every read. The Desktop applies the complete ordered response and
replaces the view on a retention gap or a new stream. An invalid event sequence
leaves the old view intact while the Desktop requests a fresh authorized
snapshot. A failed read drops the view and the Desktop omits notifications.

The subscriber applies language, notification enablement and model preference
as values from the same committed stream. The existing display language and
theme restore path remains in use. The Desktop decides whether to compose a Home notification through its
existing presentation path. An approved model manager remains responsible for
model startup and downloads. The subscriber uses the existing stream, Settings
schema, and Profile authorization.

Host coverage checks replay of all three fields, duplicate and partial
changes, and replacement of a subscriber's view when a new owner starts.
Product acceptance still needs Linux observation of the real authorized
Session and delivery of the model choice to an approved model manager.

See [Settings sources](2026-12-28-m14-home-notifications-m11-settings-sources.md)
and [DEC-096](../product-decisions/DEC-096-settings-notifications-context-adaptive-staged.md).
