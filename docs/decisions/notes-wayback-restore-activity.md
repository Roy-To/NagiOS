# Notes revision restore and Activity recording

Status: Proposed

The Notes profile owner restores an exact saved revision as a new revision of
the same live note. The existing compare-and-swap checks the current revision
and the previous version remains available for recovery. A restore is an
explicit user operation. Ordinary edits, deletion and trash recovery keep their
current meanings. The Notes reader previews the immediately preceding saved
revision on the existing surface and accepts confirmation only once the
question and document identity are visible. The request carries the exact
displayed note and both revisions on the existing authenticated Notes channel.

The existing profile Activity reservation records a confirmed restore as
`ObjectRestored`. A successful Notes write and an Activity append are separate
effects. Append only after the Notes provider confirms the write, with fresh
validation of the existing Session. An uncertain write gets no success event
and is never automatically retried. If the append fails after a confirmed
restore, report the incomplete Activity record separately and retain the
restored revision. No new permission or storage reservation is needed.

Edit-only data keeps the existing `NAGNOTE1` layout. The first restore writes
`NAGNOTE2`. Its rows add one byte for the action, with 0 for edit and 1 for
restore. Retain row order, event IDs, identity fields and the existing row cap.
Readers reject unknown action codes and malformed rows. A reader from before
this change refuses the new header and leaves it intact. On downgrade, Activity
is unavailable when the profile already contains a restore event. The Notes
document store remains readable with its existing format.
