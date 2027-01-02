# Nagi OS 0.2 security and authority dispositions

Status: **OPEN; release-blocking until each item has a disposition at the
release commit.** This ledger records public-safe scope and closure conditions.
It is not a vulnerability report, reproduction guide, or claim that the list is
the complete set of private reports.

The initial list is checked against `main` commit
`f109a1291ac2a081c9ab2223c04622bb645e915c` and the
[0.2 acceptance audit](ACCEPTANCE_AUDIT_20261223.md) on 2026-12-26. On
2027-01-02 every row was checked again against `main` commit
`4c35407d6b8c691db715b8a45a2009e843a2c2a8`; see
[Row check on 2027-01-02](#row-check-on-2027-01-02). The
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

## Evidence checked on main (2026-12-27)

At main revision `8c681a256bb5207cac747bba6e8550d2e8a92cd5`, the public
contract inspection passed all six Host tests and the kernel guard passed both
Host tests, including their negative controls. The notification core test for
an unreadable item's action passed on macOS. CONTRACT-01 and KERNEL-01 still
require evidence from the release commit. NOTIFY-01 still requires the Linux
release negative cases. AUTH-01, AUTH-02, AUTH-03
and APP-01 still need their target authority and restart evidence.
RELEASE-01 remains open until the fixed release run and the private reporting
confirmation are recorded.

## Row check on 2027-01-02

Every row above was checked against `main` commit
`4c35407d6b8c691db715b8a45a2009e843a2c2a8`, the pull requests merged since
the previous update (#1363, 2026-12-27), and the GitHub Actions records
named below. **No row is closed and no row changed its disposition.** No 0.2
release candidate exists: the latest published release is the 0.1.1
prerelease, so no row can meet a condition that names the release candidate,
the release commit, or a fixed Linux release image.

Kinds of evidence are kept apart as follows. None of them is release
acceptance.

- **Host**: tests on a development computer or a GitHub-hosted Ubuntu runner.
  No Minagi image is booted.
- **Development boot**: a Minagi development image booted in QEMU. Such runs
  record `release_accepted=false` or an equivalent development label.
- **Local**: run for this check on Linux x86_64 with `nightly-2025-08-01` at
  `4c35407d`. There is no Actions link for these runs.

"Remaining" names what the release condition still lacks; it does not
narrow the condition. "Owner decision" lists questions that only
the responsible security/authority owner can answer. This check makes none of
those decisions and records no **NOT A RELEASE BLOCKER** disposition.

### AUTH-01 — Caller and Session binding

- **On main (Host):** the Identity Session workflow run
  [53122425543](https://github.com/Roy-To/NagiOS/actions/runs/53122425543)
  (Ubuntu, `58a14242`) passed
  `interactive_context_binds_effect_and_profile_root_to_same_caller_and_profile`,
  which since #1506 also requires a caller mismatch and a profile mismatch to
  fail before the protected effect, and `confirmed_expiry_reclaims_its_profile_root`,
  which since #1520 covers a Session that expires during authorization. The
  standalone crates run
  [53247555686](https://github.com/Roy-To/NagiOS/actions/runs/53247555686)
  (Ubuntu, `8b4f7762`) passed the `nagi-init-service-call` reply-routing cases
  from #1513, including
  `stale_or_wrong_response_is_rejected_before_the_caller_can_accept_it`.
  `reference_transport_delivers_each_clients_authenticated_principal` (#1300)
  passed once locally, with a lockfile generated for the run because the crate
  has none checked in; no Actions record of it was found.
- **Not current:** after run 53122425543, `crates/nagi-capability` changed on
  main. The Identity Session workflow at `8b4f7762` failed to compile
  (run [53247555592](https://github.com/Roy-To/NagiOS/actions/runs/53247555592),
  the scheduler build error fixed by #1683) and has not run since.
- **Remaining:** every check above is a component or fixture test. There is no
  runnable common negative suite, and no run on a Linux release candidate
  shows spoofed, expired, revoked, and cross-profile callers failing before
  the effect across representative production services.
- **Tests needed to close:** the common negative suite, implemented and run
  on the release candidate, with those four caller cases for each
  representative production service.
- **Owner decision:** which services are the "representative production
  services". This ledger does not name the set.

### AUTH-02 — Revocation and restart

- **On main (Host):** run 53122425543 (Ubuntu, `58a14242`) passed
  `runtime_revocation_stays_revoked_after_logout_retry_and_reopen` and
  `restart_ends_the_saved_session_and_reauthentication_persists_user_profile_without_id_reuse`,
  the latter with the retired-effect check from #1495. Locally at `4c35407d`,
  `committed_revoke_and_explicit_deny_survive_a_fresh_host_process` and
  `committed_revoke_and_explicit_deny_survive_failed_checks_and_reload`
  (`nagi-capability`) and the two Profile policy tests from #1491
  (`confirmed_policy_survives_reopen_and_stays_in_its_profile`,
  `policy_restrictions_keep_the_snapshot_write_outcome`) passed. No Actions
  record of the #1491 tests was found.
- **Remaining:** at `4c35407d`, the PID 1 entry point to the Profile policy
  storage is still marked as unused until the Settings and enforcement
  callers are connected (#1491 records the same gap).
  No fixed Linux image shows denial that survives restart through the common
  release path.
- **Tests needed to close:** on a fixed Linux image, cross-profile denial,
  Session expiry, attenuation, and a revoked or denied grant that stays denied
  after restart, each through the release path.
- **Owner decision:** none beyond the release condition.

### AUTH-03 — AI and background work

- **On main (Host):** the scheduler run
  [53252357415](https://github.com/Roy-To/NagiOS/actions/runs/53252357415)
  (Ubuntu, `4c35407d`, current main) passed the reopen and authority cases,
  including `reopened_runtime_checks_current_authority_for_the_persisted_profile`,
  `reopened_registered_worker_retry_rechecks_authorization_before_start`, and
  `queued_registered_host_worker_does_not_start_after_authority_is_denied`.
  Run 53122425543 (Ubuntu, `58a14242`) passed
  `local_ai_reply_requires_the_original_live_desktop_lease` and
  `local_ai_queue_inserts_the_exact_lease_and_refuses_starts_after_logout`
  (#1498).
- **Remaining:** when merged, #1534 recorded the scheduler's connection to
  the live C1 product Session as pending, and #1498 left the product Home
  connection to separate work; none of the pull requests read for this check
  completes either connection. No release-path run checks caller, Session, object,
  and capability before each AI, background, or outbound effect, including
  after revocation. No test on the release path shows that model output
  cannot grant authority.
- **Tests needed to close:** on the release candidate, each effect preceded
  by the current decision, the same effect refused after revocation, and a
  negative case in which model output requests authority and none is
  granted.
- **Owner decision:** none beyond the release condition.

### APP-01 — App launch and public SDK

- **On main:** the M21 product path run
  [53247555540](https://github.com/Roy-To/NagiOS/actions/runs/53247555540)
  (`8b4f7762`; the only later changes on main are in the scheduler,
  `user/nagi-history`, and the acceptance audit) passed
  "Signed install, product launch, and undeclared grant denial". This is a
  **development boot**: it builds and boots the signed development image.
  Host: #1591's run
  [52797226231](https://github.com/Roy-To/NagiOS/actions/runs/52797226231)
  checked one-time consent across launches; #1679 rejects duplicate
  capability requests. The first-party manifest checks in M22.05 are Host
  only.
- **Remaining:** no release-path run. Representative first-party apps have
  not been run with declared rights only, and no release run shows that a
  denied declaration has no effect.
- **Tests needed to close:** the out-of-tree sample and the representative
  first-party apps on the release path, each using only declared rights,
  with a denied declaration causing no effect.
- **Owner decision:** (1) which first-party apps are "representative";
  (2) whether the SDK (Stage 6) is in the 0.2 scope. The
  [M00 checkpoint](M00_WORKSTREAM_CHECKPOINTS.md) keeps Stage 6 conditional.
  Until the owner records a decision, the row stays **OPEN**.

### NOTIFY-01 — Notification actions

- **On main (Host):** the notification core run
  [53247555688](https://github.com/Roy-To/NagiOS/actions/runs/53247555688)
  (Ubuntu, `8b4f7762`; the crate's own files are unchanged in `4c35407d`) passed
  `m14_05_action_activation_does_not_expose_unreadable_notification_state`,
  `m14_05_activation_requires_current_read_and_records_it_as_a_capability_denial`,
  `m14_05_missing_resolve_action_is_recorded_as_an_action_denial`,
  `m14_export_requires_notification_visibility`, and
  `m14_state_changes_require_notification_visibility`. The PID 1 release parts
  run [53246033899](https://github.com/Roy-To/NagiOS/actions/runs/53246033899)
  (Ubuntu, `4afc8cdd`) passed
  `desktop_policy_can_show_a_notice_but_cannot_activate_its_action` and
  `desktop_policy_keeps_operations_inside_its_bound_profile`. PID 1 code
  changed after `4afc8cdd`, and that workflow failed at `8b4f7762` because of
  the scheduler build error fixed by #1683.
- **Development boot:** notification display and reboot readback are
  recorded for development images only (M14.07 and M14.08 in the acceptance
  audit).
- **Remaining:** the negative target cases on the fixed release revision.
- **Tests needed to close:** on the release revision, activation that
  requires both read and action authority, and an unreadable item whose
  action attempt reveals nothing about it.
- **Owner decision:** whether notifications (Stage 6) are in the 0.2 scope.
  Until the owner records a decision, the row stays **OPEN**.

### CONTRACT-01 — Public contract

- **On main (Host):** the Nagi CI `ubuntu-host` job in run
  [53247187646](https://github.com/Roy-To/NagiOS/actions/runs/53247187646)
  (`fcc44921`) passed `tests/test_public_contract.py`, including
  `test_public_contracts_have_no_first_party_only_apis`. Locally at
  `4c35407d` it passed 6/6 with its negative controls. `sdk/` changed after
  the previous update (#1564, #1679), and the inspection still passes.
- **Remaining:** the `ubuntu-host` job runs only when its change-scope check
  selects it, so a run of this test at the release commit has to be recorded
  as release evidence.
- **Tests needed to close:** the same test, with its negative controls, run
  and recorded at the release commit.
- **Owner decision:** none beyond the release condition.

### KERNEL-01 — Kernel boundary

- **On main (Host):** the pin `linux-6.18.65` is unchanged since 2026-11-29
  and still lists no downstream patch. Locally at `4c35407d`,
  `tests/test_kernel_policy_boundary.py` passed 2/2, including its negative
  control. The same Nagi CI run 53247187646 (`fcc44921`) passed both tests.
- **Remaining:** a recorded run of the guard at the release commit.
- **Tests needed to close:** the guard run and recorded at the release commit
  with an unmodified upstream kernel plus ordinary configuration.
- **Owner decision:** only if the kernel is to change, the separately
  reviewed architecture decision that the release condition names.

### RELEASE-01 — Release gate

- **On main:** no 0.2 release candidate. The pinned candidate workflow runs
  on main (latest [53220084270](https://github.com/Roy-To/NagiOS/actions/runs/53220084270),
  `0deb13f5`) are development boots. The release smoke workflow uses 0.1.1
  assets.
- **Remaining:** the fixed Linux candidate, the negative permission suite,
  restart cases, service failures, a recorded disposition for every other
  row, and the private-report confirmation.
- **Tests needed to close:** the release gate run on the fixed candidate,
  linking the runs above and the tests listed in each row.
- **Owner decision:** the security owner's private confirmation that no
  unresolved private report remains; the name of the responsible
  security/authority owner, which this ledger does not record; and, for each
  row that is not closed with fixed evidence, either that evidence or an
  explicit owner decision.

### Summary

| ID | Done on main (kind) | Remains for the release condition | Awaiting owner decision |
| --- | --- | --- | --- |
| AUTH-01 | Caller, profile, and expiry fixture tests (Host) | Common negative suite does not exist; release candidate run | Representative service set |
| AUTH-02 | Revocation and restart component tests (Host, Local) | Policy callers not connected; fixed Linux image restart run | — |
| AUTH-03 | Scheduler and local AI Session checks (Host) | Product Session connection; release-path effect and model-output cases | — |
| APP-01 | Undeclared grant denial (development boot); consent (Host) | Release path; representative first-party apps | Representative app set; Stage 6 SDK scope |
| NOTIFY-01 | Read and action authority tests (Host); display (development boot) | Negative target cases on release revision | Stage 6 notification scope |
| CONTRACT-01 | Inspection 6/6 (Host, Local) | Recorded run at release commit | — |
| KERNEL-01 | Guard 2/2, pin unchanged (Host, Local) | Recorded run at release commit | Only if the kernel changes |
| RELEASE-01 | — | Release candidate and gate run | Private-report confirmation; owner named; each row's disposition |

Closed: 0 of 8. Open: 8 of 8. Rows with an owner decision pending: AUTH-01,
APP-01, NOTIFY-01, RELEASE-01 (KERNEL-01 only if the kernel changes).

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
