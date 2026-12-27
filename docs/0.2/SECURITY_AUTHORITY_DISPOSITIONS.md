# Nagi OS 0.2 security and authority dispositions

Status: **OPEN; release-blocking until each item has a disposition at the
release commit.** This ledger records public-safe scope and closure conditions.
It is not a vulnerability report, reproduction guide, or claim that the list is
the complete set of private reports.

The initial list is checked against `main` commit
`f109a1291ac2a081c9ab2223c04622bb645e915c` and the
[0.2 acceptance audit](ACCEPTANCE_AUDIT_20261223.md) on 2026-12-26. The
[security policy](../../SECURITY.md) remains the reporting route. Do not put
credentials, private report details, or steps that make an unresolved weakness
reproducible in this file.

## Disposition rules

- An item whose current disposition is **OPEN** blocks the 0.2 release until a
  fixed revision links the change and negative tests, or the responsible
  security/authority owner records why it is **NOT A RELEASE BLOCKER**. An
  explicit non-blocker decision records its public-safe reason and fixed
  revision. A missing proof is not a clean disposition.
- Closing an item requires its release condition to be met. A merged change by
  itself is not enough when the item also requires a target or restart test.
- Reassignment changes only the tracking owner or gate; it never changes an
  OPEN disposition or the release decision.
- Private vulnerability reports are handled through GitHub private reporting
  and are not reproduced here. Before release, the security owner must record a
  separate private confirmation that no unresolved report remains.
- Update a row when the release commit changes; carry the item forward until
  its evidence still applies to that commit.

## Unresolved public dispositions

| ID | Scope | Public concern | Current disposition | Release condition |
| --- | --- | --- | --- | --- |
| AUTH-01 | Caller and Session binding | Representative production services have not been shown to bind every request to the authenticated caller and live Session. See M08.07 and M10.04 in the [acceptance audit](ACCEPTANCE_AUDIT_20261223.md). | **OPEN — validation gap.** Host contract coverage is not target acceptance. | The release candidate runs the common negative suite on Linux and shows spoofed, expired, revoked, and cross-profile callers fail before the effect. |
| AUTH-02 | Revocation and restart | Linux release evidence has not shown that denied or revoked authority remains denied after restart through the common release path. See M08.01, M08.02, M08.06, and M28.06. | **OPEN — validation gap.** Component tests do not establish the release path. | A fixed Linux image proves cross-profile denial, Session expiry, attenuation, and durable denial after restart. |
| AUTH-03 | AI and background work | AI, background jobs, and outbound calls must use current authority and cannot elevate themselves. The production connection remains incomplete in M21 and M22 evidence. | **OPEN — implementation and target evidence.** Fixture authority is not release authority. | The release candidate demonstrates a current caller, Session, object, and capability decision before every effect, including after revocation; model output cannot grant authority. |
| APP-01 | App launch and public SDK | The sample app and representative first-party paths have not yet proved that only declared authority is received from the production package and launch paths. See M21.03. | **OPEN — implementation and target evidence.** | An out-of-tree sample and representative first-party apps run on the release path with declared rights only, and denied declarations have no effect. |
| NOTIFY-01 | Notification actions | Action activation still needs a reviewed disposition combining visibility/read authority with action authority. The core authority checks landed in [#1091](https://github.com/Roy-To/NagiOS/pull/1091) and [#1195](https://github.com/Roy-To/NagiOS/pull/1195). | **OPEN — target evidence.** | The fixed release revision enforces both requirements without revealing an unreadable item, and the negative target cases pass. |
| CONTRACT-01 | Public contract | The 0.2 public contract must not expose a first-party-only secret API. The [Host inspection](../../tests/test_public_contract.py) landed in [#1201](https://github.com/Roy-To/NagiOS/pull/1201). | **OPEN — release-commit evidence.** | The public-contract check is present at the release commit and passes with negative controls. |
| KERNEL-01 | Kernel boundary | Product policy must remain outside a modified kernel. The [current pin](../../tools/linux-boot/kernel-pins/linux-6.18.65/manifest.json) records no downstream patch. The [Host guard](../../tests/test_kernel_policy_boundary.py) landed in [#1207](https://github.com/Roy-To/NagiOS/pull/1207). | **OPEN — release-commit evidence.** | The release commit retains an unmodified upstream kernel plus ordinary configuration, or a separately reviewed architecture decision replaces it; the guard passes. |
| RELEASE-01 | Release gate | There is no final 0.2 release candidate with a complete security/authority negative run tied to its immutable source and build fingerprint. | **OPEN — release evidence.** | The release gate links a fixed Linux candidate, the negative permission suite, restart cases, service failures, and the private-report confirmation; every other row has a recorded disposition: closed with fixed evidence or **NOT A RELEASE BLOCKER** after an explicit decision by the responsible security/authority owner. Reassignment alone does not satisfy this condition. |

## Evidence checked on main

At main revision `8c681a256bb5207cac747bba6e8550d2e8a92cd5`, the public
contract inspection passed all six Host tests and the kernel guard passed both
Host tests, including their negative controls. The notification core test for
an unreadable item's action passed on macOS. CONTRACT-01 and KERNEL-01 still
require evidence from the release commit. NOTIFY-01 still requires the Linux
release negative cases. AUTH-01, AUTH-02, AUTH-03
and APP-01 still need their target authority and restart evidence.
RELEASE-01 remains open until the fixed release run and the private reporting
confirmation are recorded.

## Disposition decision examples

An explicit owner decision in these examples records a public-safe reason at a
fixed revision. It changes the current disposition; an assignment or due gate
does not.

| Example | Release decision |
| --- | --- |
| OPEN with no reassignment | BLOCK |
| OPEN after reassignment | BLOCK |
| NOT A RELEASE BLOCKER after explicit owner decision | DOES NOT BLOCK THIS ITEM |

The 0.2 release must not claim M29.05 PASS while any row above remains OPEN,
any disposition is missing, or the private-report confirmation is absent.
