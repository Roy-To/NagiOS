# M00 Linux migration ledger

Decision reference: release coordination board, **2026-12-17 13:05 JST**. Integration Owner: **Roy-To**. Integration branch: `main`. This checkpoint is based on public main `9b148ecd23994d32734a4cd9ecea9a1b164f2ade`, after [#786](https://github.com/Roy-To/NagiOS/pull/786). Protect the `release/0.1` line and retain both published baselines. Apply [DEC-123](../product-decisions/DEC-123-kernel-unification-and-linux-0.1.md) to the historical M30 prerequisite.

| Frozen baseline | Source commit | Published checksum list SHA-256 |
| --- | --- | --- |
| [v0.1.0](https://github.com/Roy-To/NagiOS/releases/tag/v0.1.0) | `712d904b12cf95da424331487779d1fa15979eea` | `3d5b82e857115cb370d2cbba2f03aaad2f1b4b8ae21a2e3df5814e20ddb73fb3` ([SHA256SUMS](https://github.com/Roy-To/NagiOS/releases/download/v0.1.0/SHA256SUMS)) |
| [v0.1.1](https://github.com/Roy-To/NagiOS/releases/tag/v0.1.1), `release/0.1` | `fb259400b945f8987fd31866fe1f305a3fc8c787` | `25e291916462b34fa9977b02c678f150cc540bae13da753d9cd393bbad0f86fe` ([SHA256SUMS](https://github.com/Roy-To/NagiOS/releases/download/v0.1.1/SHA256SUMS)) |

| Migration input | Evidence retained | 0.2 next gate |
| --- | --- | --- |
| Vetted Linux boot and signed storage | Release checksum lists bind kernel, initramfs, signed System metadata, System image, Data template, public key, and source/config distribution. The v0.1.1 public redownload receipt has SHA-256 `7d35064c50f9585457e90fd51f4166641b43fd70ab8404b178b935a47d08336b`. | A retains exact inputs. B and D prove the versioned launch, storage/session and package boundaries. |
| Development baseline | Main CI run [49815843101](https://github.com/Roy-To/NagiOS/actions/runs/49815843101/job/153484975768) recorded dev verify PASS for 32 registrations and 25 state files. | M01–M05 attach fresh evidence to their own source and target. The seven registrations without state at this base are os-core, platform-apis, first-party-apps, ai-runtime, sdk, developer-tooling and documentation. Resolve them through the relevant owners. |
| Desktop, locale and apps | Preserve published acceptance and known limitations at each tag. Both releases record the ordinary registration/Unlock/Desktop and save/sign-out/relogin/readback workflow. | C and B establish locale, UI and system contracts. Add target Wayland and Japanese input evidence before broader app acceptance. |
| Browser, AI and common platform | Retain the release notes' bounded scope and distinguish host contracts, existing candidate branches and target evidence. | Establish common IDs and authority first. Compare Albert compatibility and prove typed, bounded local AI/search paths under the respective checkpoints. |
| Existing main integrations and bundles | Retain each reviewed fixed diff and dependency. The base includes WL1–WL3, MO1 and SL1–SL2 along with reviewed standalone integrations. | Re-read published head and changed paths before pickup, keep overlapping paths ordered, and record independent review and required CI before approval. |

Source decisions and the approved start scopes are recorded in [the workstream checkpoints](M00_WORKSTREAM_CHECKPOINTS.md). Existing release proof and deliberately untested cases are listed in [the regression inventory](M00_0_1_REGRESSION_INVENTORY.md).
