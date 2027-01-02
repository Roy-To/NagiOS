# Reclaim unreferenced package bodies during release boot

Status: Proposed for 09-M12.

The release PID 1 application inventory can retain a package body after an
index replacement or interrupted installation. Reclaim these bodies while
recovering the selected Data inventory, before publishing the package owner
or opening any package for launch. The boot-service inventory in initramfs is
a separate store.

Use the existing package-store exclusive lock for index validation, confirming
the index directory entry, enumerating the trusted directory, unlinking
unreferenced canonical body names, and syncing the directory. Keep a body
while any record refers to its digest. Refuse sweep on an unreadable or invalid
index, and keep unrelated names. A failed unlink or final sync leaves the
outcome unknown and stops recovery; the next boot recomputes candidates from
its validated index.

The startup call site is part of the safety contract. A live package owner can
retain a digest across lock acquisitions, so the lock alone is insufficient
for runtime reclamation. No index or body format changes. Older versions can
open the same inventory, whose referenced package bodies are kept.

## Interrupted body publication (2027-01-02)

An installer writes a private staging file, links it to the body name, and
then unlinks the staging name. A stop between the last two steps leaves one
file with two links. Requiring exactly one link made every later boot reject
the store, including after an interrupted first boot. A stop before the link
leaves a staging file that nothing removed, and PID 1 reuses the same process
and serial numbers after a restart, so the next install can collide with it.

Boot reclamation therefore also removes staging files whose names match the
ones this store generates. They must be private regular files of the store
owner. A second link is accepted only when a staging name and a body name in
the same directory are the same file. Any other link stops recovery before
anything is removed. Staging names are removed before unreferenced bodies, so
stopping during the sweep leaves a state the next boot can sweep again.
Runtime reads and installs still require exactly one link.
