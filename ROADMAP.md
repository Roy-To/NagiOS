# Minagi Roadmap

This roadmap describes target scope, not a release schedule or a claim that a
feature is present. Acceptance results are recorded in
[`docs/implementation_status.md`](docs/implementation_status.md) and the owning
workstream documents.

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
They cover the tested workflows only. In 0.1.1 we plan to investigate a single
sign-out issue that did not recur in subsequent tests.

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

- **0.2:** Albert browser, local AI runtime, voice, semantic search, A/B boot and
  recovery. Activation requires the Linux 0.1 Developer Preview to be published
  (DEC-123).
- **0.3:** Personal Agent.
- **0.4 and later:** see the [product decisions](docs/product-decisions/README.md)
  and their roadmaps.

See the [staged release and acceptance decision](docs/product-decisions/DEC-103-testing-release-evidence-baseline-ai-assisted-staged.md#1212-リリース受入基準-b案2026-11-25)
for the relationship between release order, authorized parallel development,
and final human release approval. Release dates remain provisional.

## Related guides

- [Developer onboarding and diagnostics](docs/developer-preview/README.md)
- [SDK surface and sample workflow](sdk/README.md)
- [Contribution workflow](CONTRIBUTING.md)
- [Security policy](SECURITY.md)
- [Third-party notices](THIRD_PARTY_NOTICES.md)
