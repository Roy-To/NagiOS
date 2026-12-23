# Accounts and Consent

This document describes who is signed in to the Linux edition of Nagi 0.1
and how that user's decisions authorize applications. The rules come from
[ADR 0049](../decisions/0049-signed-package-launch-manifests.md),
[ADR 0051](../decisions/0051-user-consent-for-manifest-grants.md),
[ADR 0060](../decisions/0060-trusted-consent-dialog.md),
[ADR 0063](../decisions/0063-desktop-owner-login.md) and
[ADR 0064](../decisions/0064-login-attempt-throttling.md). On Linux, the
Nagi identity is bound to Linux credentials as set out in
[DEC-083](../product-decisions/DEC-083-nagi-identity-linux-credentials-binding.md),
and permissions are enforced as set out in
[DEC-084](../product-decisions/DEC-084-nagi-permission-linux-sandbox-enforcement.md).
Spec §23 (permission model) and §24 (Developer Mode) are the 0.1 baseline
requirements.

## Owner account

**First run.** PID 1 draws the OS-owned setup screen and takes every key
until the owner has signed in
([`login_screen.rs`](../../user/nagi-init/src/login_screen.rs)):

1. The user chooses the system language (English / 日本語).
2. The user creates the owner account: a name, then a password entered
   twice.

**Later boots.** The same screen unlocks the owner account.

**Sign-in path.** PID 1 hands one submitted sign-in to the signed
`org.nagi.login` package, which runs as its own Linux process with no
grants and no surfaces. Login forwards it over the service broker for
authentication
([`tools/linux-boot/task24-login`](../../tools/linux-boot/task24-login),
[`linux_initial_login_sender.rs`](../../user/nagi-init/src/linux_initial_login_sender.rs)).
The password is checked against the persisted credential and the canonical
identity mapping
([`nagi-linux-account-verifier`](../../user/nagi-linux-account-verifier)).
That result is joined to the broker's admission of the exact peer before
the Identity service (C1) issues a caller or a Session
([`nagi-identity-session`](../../crates/nagi-identity-session),
[`linux_initial_login_transaction.rs`](../../user/nagi-init/src/linux_initial_login_transaction.rs)).
Linux UIDs and PIDs are never the source of a Nagi principal.

**Stored credential.** Only a credential is persisted, never a password
([`nagi-account-credential`](../../crates/nagi-account-credential)):

- a random 16-byte salt;
- the iteration count (600,000 for new credentials);
- the PBKDF2-HMAC-SHA256 output.

The record is versioned and carries a SHA-256 of its body. It is stored on
the Data volume as `owner-account-identity.v1`. Verification is
constant-time. A corrupt record is refused rather than read as another
account.

**Throttling.** After three failed unlocks, attempts wait 5 s, doubling up
to 60 s. The PID 1 login transaction keeps the failure count and persists
it; when it cannot persist the count, the attempt is refused
([`linux_login_throttle.rs`](../../user/nagi-init/src/linux_login_throttle.rs)).

**Password change.** Not available in 0.1 Settings. The own-kernel design
in [ADR 0066](../decisions/0066-owner-password-change.md) is not part of the
Linux 0.1 release.

**Readiness.** In the acceptance serial order, `nagi-init: state=ready`
follows the Session attach and the Identity handshake
([`task24_recovery_serials.py`](../../tools/linux-boot/task24_recovery_serials.py)).
See [boot-trust-and-system-updates.md](boot-trust-and-system-updates.md)
for what PID 1 verifies before services start.

## What an application may ask for

An application launches only from a signed package (ADR 0049). The
application identity and its `grant=` requests come from the signed
manifest, never from the process. The 0.1 release manifests for Login,
Notes and Calendar request no grants
([`user/nagi-init/manifests`](../../user/nagi-init/manifests)).

A capability is effective only when all of these hold:

1. the application session is live;
2. its signed manifest requests the capability;
3. the signed-in user's recorded decision allows it.

Services treat anything but an explicit grant as denied. Developer Mode
and the Owner role do not imply consent.

## Deciding

The OS-owned consent dialog (Deny / Allow once / Allow) is drawn by PID 1
over every application and takes every key while open
([`consent_dialog.rs`](../../user/nagi-init/src/consent_dialog.rs)). Its
input rules are:

- Input counts only after the dialog frame is presented.
- A choice needs both a press and its release, on the same key or button.
- Focus starts on Deny.
- Escape records nothing.

In the Linux build this module is compiled only for development images; it
is excluded from release builds. The Settings → Permissions view is built
only for the own kernel.

## Acceptance

Release acceptance is the QEMU desktop test on the signed release package:
register an owner, sign in, save, sign out and back in, and sign out to the
unlock screen. Its record is `acceptance.json` in the package. See the
[0.1 release notes](../releases/linux-0.1-preview.en.md).

## Open work

- Standard and guest accounts, and account recovery.
- Password change in Settings.
- Automatic idle lock.
- Consent prompts in the release build and the Settings → Permissions
  view on Linux.
- Foreground/background and selected-file consent.

## Own-kernel record

The own-kernel 0.1 design drew the same screens from init, took the salt
from `SYS_RANDOM_GET`, stored the credential in an `owner-account` record in
User Data, and verified the flow with `./nagi login`, `./nagi consent` and
`./nagi isolated-process`. It also had Settings → Permissions and password
change ([ADR 0065](../decisions/0065-consent-settings-view.md),
ADR 0066). That code is frozen and its results are not Linux acceptance
evidence ([DEC-123](../product-decisions/DEC-123-kernel-unification-and-linux-0.1.md)).
