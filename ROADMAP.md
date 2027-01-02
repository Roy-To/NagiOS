# Minagi Roadmap

This roadmap describes target scope, not a release schedule or a claim that a
feature is present. Each release's notes and acceptance record describe what
that release was tested to do. For 0.2, the
[acceptance audit (Japanese)](docs/0.2/ACCEPTANCE_AUDIT_20261223.md) checks
each acceptance item against `main`.

Minagi is a Nagi-owned userland running on the Linux kernel
([DEC-123](docs/product-decisions/DEC-123-kernel-unification-and-linux-0.1.md)).
Development of the earlier custom kernel has ended. Its milestone records
M0–M30 are kept as history and are not used as acceptance evidence for the
Linux line.

## 0.1 Developer Preview (Linux)

The [staged release and acceptance decision](docs/product-decisions/DEC-103-testing-release-evidence-baseline-ai-assisted-staged.md#1212-リリース受入基準-b案2026-11-25)
sets the direction for publishing the Linux preview around verified QEMU
configurations. Physical hardware support requires evidence for the specific
configuration. The milestone boundaries and names below are provisional (DEC-123).

| Milestone | Intended outcome | Status |
| --- | --- | --- |
| L0–L6 | Linux x86-64 QEMU boot, Minagi PID 1 and service lifecycle, Identity and sessions, Notes save/restart/read, read-only System and writable Data, measured input latency. | Development-image acceptance passed in [PR #163](https://github.com/Roy-To/NagiOS/pull/163). |
| L7 | Desktop basics: a shell after login, launching and switching apps. | Desktop and all four app launches verified. |
| L8 | Files. | Opened Files and returned to the desktop. |
| L9 | Settings, including English and Japanese. | Opened Settings in English and Japanese in separate runs. Saving preferences is unavailable. |
| L10 | Calendar. | Saved and reopened an event after signing back in. |
| L11 | Release build hardening: login, Data and Notes paths in release PID 1, Data selection without the kernel command line, a verified boot chain, a pinned kernel, app isolation, and a security review. | The 16-step desktop test passed. See the preview guides for timing results and unmeasured targets. |
| L12 | Release artifacts: QEMU image, checksums, source revision and build manifest, notices, reproducibility evidence, and documentation. | The x86-64 QEMU guide covers the split boot files and checksum verification. |

The L7–L11 observations above refer to signed candidate `712d904b` in QEMU.
They cover the tested workflows only.

We published the Linux 0.1 Developer Preview as
[v0.1.0](https://github.com/Roy-To/NagiOS/releases/tag/v0.1.0) on 2026-12-14
and [v0.1.1](https://github.com/Roy-To/NagiOS/releases/tag/v0.1.1) on
2026-12-16 (UTC dates), both as GitHub pre-releases. The v0.1.1 release notes list the
fixes, the QEMU checks, the measured startup and response times, and the
limits carried over from 0.1. A sign-out issue seen once during 0.1 testing
did not recur in the 0.1.1 checks. Its cause is still unknown.

The 0.1 scope is intentionally narrow. A `PARTIAL` result or a host-only test
does not satisfy guest acceptance. Performance targets follow
[DEC-116](docs/product-decisions/DEC-116-performance-targets-and-minimum-requirements.md).

The confirmed public scope is B: the Minagi desktop and first-party apps
Minagi Notes, Minagi Files, Minagi Settings, and Minagi Calendar. Automatic
idle lock is not implemented in 0.1. The
[English](docs/releases/linux-0.1-preview.en.md) and
[Japanese](docs/releases/linux-0.1-preview.ja.md) guides describe the scope B package,
its `BOOT.md` instructions and the limits of the QEMU results.

## Later versions

### 0.2 (in development)

The [M00 approval](docs/0.2/M00_WORKSTREAM_CHECKPOINTS.md) started the 0.2
work lanes on 2026-12-17, with `main` as the integration branch. No 0.2 release exists
yet, and no 0.2 milestone has passed release acceptance. The release scope
includes:

- OS foundations: identity and permissions, service IPC, settings,
  localization, a UI design system, diagnostics and test platforms.
- Wayland-based display and Japanese text input.
- The Albert browser and the
  [Terminal app](docs/product-decisions/DEC-130-terminal-0.2-scope.md).
- Local AI with a model runtime and a Granite model, and search across apps.
- Updated Files and Notes, Activity and Wayback, and Home and Search.
- Built-in apps only, updated together with the OS, with recovery from an
  interrupted update and rollback of a failed switch to a new System version.

Voice is outside the 0.2 scope
([DEC-133](docs/product-decisions/DEC-133-audio-0.2-scope.md)).
Minagi 0.2 has one user, with no way to create a second user. Installing,
updating and removing apps other than the built-in ones is planned for 0.3
([DEC-134](docs/product-decisions/DEC-134-0.2-single-user-and-built-in-apps.md)).
SDK tests continue as development checks.
Notifications, the SDK, and the Writer, Sheets and Slides apps are conditional
candidates that will be decided after the earlier stages. The
[Linux acceptance crosswalk](docs/Nagi_OS_0.2_Linux_Acceptance_Crosswalk.md)
lists the acceptance items for each milestone.

### 0.3 (planned)

0.3 is planned as the Agentic System release: an agent runtime, personal
memory and a personal profile, actions that span several apps,
natural-language automation, and agent actions that can be undone with
Wayback. Installing, updating and removing apps other than the built-in
ones also moves to 0.3. See §28 and §40 of the
[0.2 specification](docs/Nagi_OS_0.2_Codex_Implementation_Spec.md#28-03-boundary)
and the [0.3 architecture roadmap](docs/product-decisions/roadmaps/Nagi_OS_0.3_Architecture_Roadmap_Revised.md).
None of these are 0.2 features. For them, 0.2 is planned to provide stable
public contracts so that 0.3 can call the same actions that people and apps
use. Those contracts have not passed 0.2 release acceptance.

### 0.4 and later

See the [product decisions](docs/product-decisions/README.md) and their
roadmaps.

See the [staged release and acceptance decision](docs/product-decisions/DEC-103-testing-release-evidence-baseline-ai-assisted-staged.md#1212-リリース受入基準-b案2026-11-25)
for the relationship between release order, authorized parallel development,
and final human release approval. Release dates remain provisional.

## Related guides

- [Developer onboarding and diagnostics](docs/developer-preview/README.md)
- [SDK surface and sample workflow](sdk/README.md)
- [Contribution workflow](CONTRIBUTING.md)
- [Security policy](SECURITY.md)
- [Third-party notices](THIRD_PARTY_NOTICES.md)
