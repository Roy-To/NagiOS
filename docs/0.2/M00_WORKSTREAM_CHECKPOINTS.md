# M00 workstream checkpoints

The Integration Owner, **Roy-To**, approved the start of lanes A–G on **2026-12-17**. The decision is recorded in the release coordination board on **2026-12-17 at 13:05 JST**, in the M00 activation and lane-assignment entries. The approved planning input is the 2026-12-15 roadmap, SHA-256 `3714b2222d6bf083653b6ef10a1615ad96a0930bd2e5fa7ed3aa1cf8935c15a9`. The 0.2 integration branch is `main`. This checkpoint records the authorization to start. Acceptance for each milestone still requires the evidence in the [Linux acceptance crosswalk](../Nagi_OS_0.2_Linux_Acceptance_Crosswalk.md).

| Lane | Start | Approved scope | Dependencies and first deliverable |
| --- | --- | --- | --- |
| A · Integration and release | 2026-12-17 | M00–M05, M28–M30 | Freeze the 0.1 references and establish the migration, build provenance and test evidence. M28 takes accepted target-lane inputs. M29 needs M02–M03 and M28, plus applicable M21 evidence. M30 needs the required M00–M29 gates. |
| B · System and security | 2026-12-17 | M08–M10; M13 as the app and job lifecycle dependency | Start from the frozen Linux boot and session baseline. Version caller and session binding, rights, ABI and IPC together. M13 needs M08, M10 and D's M12 manifest and lifecycle contract. |
| C · Settings and UI | 2026-12-17 | M06, M07 and M11 | M06 starts from M01. M07 uses M06 and M09. M11 uses M06, M08 and M10. Start with catalog and UI contracts and fixtures. M14 notification activation is outside this checkpoint. |
| D · Installation and recovery | 2026-12-17 | M12 and M15 | Start with the M12 manifest and verified package contract using M02–M03 and M08–M10. M15 then needs M12–M13, storage and recovery evidence. |
| E · AI | 2026-12-17 | M16 | Start with provider scope, cancellation and resource policy. Target adoption needs M08, M10, M13 and F's M17 typed action boundary. Audio and voice are outside this checkpoint. |
| F · Common platform | 2026-12-17 | M17–M20 | Start with stable Resource and Action identifiers after B's M08/M10 contracts. M18 builds on M17. M19 uses M17–M18, with M16 for semantic search only. M20 also needs M07, M08 and M10. |
| G · Browser | 2026-12-17 | Albert only, within M27 | Start with the established Albert path and normalize fixtures for Servo and the WPE compatibility candidate. Target adoption follows the shared UI, authority, IPC and applicable platform contracts in the crosswalk. Keep the engine decision and target acceptance open pending evidence. |

The required release boundary covers roadmap stages 0–5 and 7: M00–M10 foundations; Wayland and Japanese input; Albert; local AI and search (M16–M20); installation and recovery (M12/M15); and integration and release (M28–M30). Stage 6 remains conditional on a decision after stages 2–4. It covers the 0.2 application updates, notifications, SDK, audio, and Writer, Sheets and Slides. Lane H and its NDP work in [#246](https://github.com/Roy-To/NagiOS/pull/246) remain outside the activation. Previously authorized standalone SDK integrations may continue under their existing scope.

Proceed from the foundations to the display and input path, then prepare the browser and local AI/search in parallel. Use the [Linux implementation draft](../Nagi_OS_0.2_Linux_Implementation_Spec_Draft.md#5-proposed-parallel-execution-lanes) for producer and consumer boundaries. Changes affecting authentication, sessions, storage ownership, signing, PID 1 or `nagi-init` still require the designated boundary review. Each target receipt should record the fixed source, input artifacts, scope, negative cases and result.

See the [migration ledger](M00_MIGRATION_LEDGER.md) and [frozen 0.1 regression inventory](M00_0_1_REGRESSION_INVENTORY.md).
