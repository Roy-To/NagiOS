# Profile notification focus

## Decision

Add a Focus mode choice to the signed-in Settings Profile page. Focus mode
hides the notification strip on Home while leaving the notifications preference
and the notification record intact. When focus is off, Home shows the strip
only if notifications are enabled and the existing owner returns a visible
record. Turning focus off neither republishes notifications nor changes their
expiry, priority, lifecycle, or access rules. The current release Desktop can
open Home or Settings at a time, so the next Home open always reflects the
latest committed focus choice.

The existing authorized Profile Settings object owns the choice. Its bounded
schema-1 payload stores an optional `notification_focus` boolean. An older
snapshot without the field means focus is off. The previous reader preserves
unknown fields during a rewrite and simply omits the new display behavior.
The new reader rejects invalid types. Changing focus alone can preserve
legacy display values under the same single-choice check as existing fields.
Home uses the live Profile observation for both choices, and an unavailable
or invalid Settings observation leaves its notification strip hidden.

## Verification

Check the old-settings default, ordered writes, malformed boolean rejection,
and preservation through an unrelated Settings rewrite. Cover keyboard and
pointer handling of the focus choice and require the existing saved
notification preference to survive both transitions. This change covers Home
presentation. Delivery policy for future surfaces remains in the Notification
owner under its existing authorization.
