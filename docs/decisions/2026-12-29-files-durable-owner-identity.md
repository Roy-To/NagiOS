# Durable identity in the Linux Files owner

Status: Proposed
Date: 2026-12-29
Milestones: M17.01, M23.03, M23.07, M22.04

The Files owner assigns an identity to a new entry and assigns one to an old
entry the first time it is read after authorization. A rename, move, or restore
within the same Data mount retains the identity. A copy or replacement gets
its own identity. The identifier carries no access rights.

The proposed backing field is a trusted extended attribute on the existing
regular file or directory. Its record consists of one version byte followed
by a nonzero 128-bit identifier in big-endian order. The owner opens the entry
inside the issued root, confirms the opened identity and Data mount, and sets
the attribute exclusively. A caller racing the assignment reads the winning
value. Sync the opened entry before returning its identifier. A malformed or
unknown record is an error. Links and unsupported entry types are ineligible.
The Files service returns metadata and the durable identity from this one
observation of an opened entry, under its existing Read check. It does not
accept a legacy FileEntry or convert an old device/inode key into a durable
identity. A future Open operation must verify the supplied durable identifier
against an existing persisted value without assigning one to a replacement.

The owner needs to demonstrate access with its current privileges on the
product Data mount before this is connected. This design adds no privileges.

An older product ignores the extra attribute. Its existing file operations
can read the contents, but they still return the old device/inode identity.
Existing tag and trash indexes, typed ResourceId consumers, and Activity must
be reconciled before switching the product to the new identifier. Never attach
an old index entry to a new object based on a reused inode. Any shared ObjectId
mapping follows the existing common model contract and needs a separate
consumer review.

Acceptance requires an owner-scoped Linux test of authorized lazy assignment,
parallel assignment, rename/move/trash/restore, copy and delete/recreate, and
reopen of the same Data. Check that an unauthorized caller cannot trigger
assignment or read the identifier. The production Activity connection and the
shared Search/Activity/Wayback round trip require their own acceptance runs.
