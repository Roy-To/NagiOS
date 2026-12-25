# ADR 0076: Home lists and opens apps without a consent decision

Status: accepted (approved by the product owner on 2026-12-25); not implemented
Date: 2026-12-25
Amends: ADR 0051 (user consent for manifest grants), for two capabilities of
one application

## Context

ADR 0051 makes a signed manifest's `grant=` line only a request. It takes
effect once an authenticated, unlocked user allows it.

Home (`org.nagi.home`) is part of the OS and is where the user finds and opens
apps. It needs two platform capabilities:

- `apps.discover`: read the list of installed apps that can be started;
- `apps.launch`: ask PID 1 to open the app the user chose.

Under ADR 0051 Home could show no app until the user had answered a prompt.
The release build does not contain the consent dialog (ADR 0060), so there the
answer could never be given. Neither capability reads user data.

## Decision

1. **The exception.** For `org.nagi.home`, and only for `apps.discover` and
   `apps.launch`, a missing user decision does not withhold the capability.
2. **What is still required, on every request.**
   - The launch of this Home process is live, and so is its Session.
   - The verified, signed manifest declares the capability.
   - PID 1's fixed table lists the same application and capability. The table
     is compiled in. Its only entries are the two above. No manifest, setting
     or message can add to it.

   If either the declaration or the table entry is missing, PID 1 refuses.
3. **Everything else keeps ADR 0051.**
   - Another application that declares either capability is refused, because
     it is not in the table.
   - Any other capability of Home still needs the user's decision. This
     includes searching files and notes.
   - The exception stands in only for a decision that has not been made. A
     recorded `Deny` still refuses. No `Allow` is recorded on the user's
     behalf, and no prompt is queued.
4. **What opening an app grants.** Nothing is passed on. The opened app is
   checked as if it had been opened from the desktop, and gets only its own
   grants. PID 1 checks the chosen app itself and does not trust Home's list.
5. **Refusals.** Home is told only that the list is unavailable or that the
   app was not opened. The reason goes to PID 1's log.

Adding an application or a capability to the table needs a new decision by the
product owner and a new ADR.

## Alternatives

- **Ask for consent, as ADR 0051 does.** The release build would first need
  the dialog. Until the user answered, Home would be empty.
- **Trust the signature alone.** One mistaken manifest line in any signed
  package would then be enough. The table keeps the two checks independent.

## Acceptance

These tests are written before the implementation:

- another application that declares both capabilities is refused both;
- Home without the declaration is refused;
- Home's other capabilities are refused without consent, even when declared;
- a recorded `Deny` refuses;
- a Home launch that has ended is refused.

The design is in
[`home-launch-0.2-design.md`](../architecture/home-launch-0.2-design.md).
