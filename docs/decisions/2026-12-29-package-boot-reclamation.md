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
