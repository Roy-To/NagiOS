# M00 frozen Linux 0.1 regression inventory

Preserve the suite of checks and the measured limits at the two published tags in the [migration ledger](M00_MIGRATION_LEDGER.md). For a 0.2 comparison, bind each run to the candidate source, kernel/config, CPIO, System, independent Data, runner, scope, results and retirement record. The tags identify versioned code and the published assets identify baseline observations.

## Source anchors

| Path | v0.1.0 Git blob | v0.1.1 Git blob |
| --- | --- | --- |
| `tests/acceptance/registry.tsv` | `296d59a3873ecd14d9b54cf90461186f3a03b0a0` | `296d59a3873ecd14d9b54cf90461186f3a03b0a0` |
| `tests/acceptance/m0_doctor.sh` | `f94dd8a2c6fc235c75838fdaf7e2733e8a57368a` | `f94dd8a2c6fc235c75838fdaf7e2733e8a57368a` |
| `tests/acceptance/m0_launcher.sh` | `527d08c1b2543d9c93bf610946bec8df3a64fff4` | `527d08c1b2543d9c93bf610946bec8df3a64fff4` |
| `tools/linux-boot/boot_acceptance.py` | `531d358e8ed8ec333b549aa266e06d0c3718d875` | `531d358e8ed8ec333b549aa266e06d0c3718d875` |
| `tools/linux-boot/task24_interactive_acceptance.py` | `cf547f61c48ed3fbe51e8ee32ac2260f72842005` | `cf547f61c48ed3fbe51e8ee32ac2260f72842005` |
| `tools/linux-boot/product_first_boot_rfb.py` | — | `f310c7a1f38e64d6140ed51d544468984dea7493` |
| `tools/linux-boot/run_qemu_child.py` | `07da366e205f857c855ea2a0c9b8d2e7f4191956` | `40719142ef1b6b3bfd459f2213d3529b9aab11c5` |

The registry covers the M0 Host doctor and launcher checks. The Task24 and first-boot paths use fixed layouts and observation receipts. A dash means the path is absent from the tag. For 0.1, the separately prepared first-boot runner is tied to the recorded run; see the published acceptance scope below.

## Frozen evidence and gaps

| Scope | Frozen record and limit |
| --- | --- |
| Boot, registration and sign-out workflow | [0.1 acceptance](https://github.com/Roy-To/NagiOS/releases/download/v0.1.0/acceptance.json), [0.1.1 acceptance](https://github.com/Roy-To/NagiOS/releases/download/v0.1.1/acceptance.json). Preserve the 16 observation labels in each report, including Notes/Calendar save and same-guest readback after sign-out and re-login, Files/Settings launch and exit, and final sign-out. Separate formal phases and same-Data reboot readback fall outside this workflow. |
| Formal product phases left open | [0.1.1 release notes](https://github.com/Roy-To/NagiOS/releases/tag/v0.1.1): 2–5 (wrong credentials, restart and separate WS-10 observations), 9–10 (Files persistence), 11–14 (Settings persistence and credentials), and 15–16 (extended Calendar and same-Data restart). Preserve these obligations and record the phase actually exercised. |
| Predesignated CI phases 6–8 | [Identity CI for phases 6 and 8](https://github.com/Roy-To/NagiOS/actions/runs/47016078567/job/143945789987) and [PID 1 CI for phase 7](https://github.com/Roy-To/NagiOS/actions/runs/47025799841/job/143978337433). One exact passing test each covers revoke, exact synthetic child reap and prior-launch recovery. These are the approved CI checks for these phases. |
| Japanese display | Retain the 0.1 Japanese Desktop/Settings glyph observations and display-only runner disposition. The 0.1.1 asset marks Japanese display as untested on that candidate. Japanese IME was unavailable in both distributions. |
| Performance | [0.1 timing](https://github.com/Roy-To/NagiOS/releases/download/v0.1.0/timing.json) retains its earlier-source reference. [0.1.1 timing](https://github.com/Roy-To/NagiOS/releases/download/v0.1.1/timing.json) has 5 cold and 5 matched same-Data reboot runs. Keep all valid samples, the unmet 50 ms focus-update reference target and the complete-frame endpoint. Time to an interactive Desktop was unmeasured. |
| Evidence boundaries | Keep Host, compile, development/Linux guest, product and physical evidence distinct. Preserve failure and exclusion records and retain the results against the actual tested revision. |

The next target runs follow the approved [workstream checkpoints](M00_WORKSTREAM_CHECKPOINTS.md). Keep the frozen checks and add successor evidence without weakening their assertions.
