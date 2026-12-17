# Albert Servo and WPE measurement record

Use one copy per paired run. Record actual values before starting. Mark a missing prerequisite as `skipped` with its reason. Run Servo first, then WPE, on the same Linux image and hardware. Use a fresh browser profile for each engine and retain the same tab for the reload check.

## Shared inputs

| Input | Planned value or required record |
|---|---|
| Fixture | `index.html` from `364ee923df0bf372a6d52df8be1032e3e98990fc`, SHA-256 `3b40f392017678a5ad192ab9358027278b611478202de14c8dd20434151bd75a`. Verify the served bytes for each engine. |
| Fixture origin | `http://127.0.0.1:8765/index.html` on both engines. Serve only the fixture directory via the loopback command in the README. |
| Display and input | Proposed 1280 × 720 CSS-pixel viewport at scale 1. Record actual viewport, scale, compositor/version, presentation path, Japanese IME/version, locale, keyboard layout and conversion method. Use the same configuration for both engines. |
| Resource limits | Proposed x86-64 reference configuration with 4 vCPU and 8 GiB RAM. Record the Linux image digest, kernel, CPU/VM configuration, swap and any stricter process limit. Apply the same limits to both engines. |
| Run identity | Record date/time, pair ID, operator, fixture server command, both launch commands and the evidence directory. Keep private paths and account information out of any shared report. |

## Build and launch settings

| Required record | Servo | WPE WebKit |
|---|---|---|
| Source and artifact | Reference revision `b820a9679a784877f91b4acc90c2c6e849f18d3b`. Record the actual revision, executable SHA-256, Albert adapter or servoshell, and patch set. | Evaluation target is WPEPlatform 2.54 or later. Record exact source revision or package version, executable SHA-256, launcher and patch set. |
| Build | Record Rust toolchain, Cargo.lock SHA-256, feature flags, renderer, media stack and resource bundle digest. | Record compiler, CMake options, graphics and media features, and versions of `wpe-webkit-2.0`, `wpe-platform-2.0` and `wpe-platform-wayland-2.0`. |
| Runtime | Record Wayland/surface path, IME connection, flags, profile initialization and observed viewport. | Record explicit Wayland platform selection, IME connection, flags, profile initialization and observed viewport. Record a legacy Cog run separately if used. |

## Fixture results

Enter `pass`, `fail` or `skipped` for each engine. For a failure, note the observed behavior. Record evidence filenames and SHA-256 values beside each result.

| Operation | Pass condition | Servo | WPE |
|---|---|---|---|
| Open and focus | Visible fixture heading and labeled input, JSON `grid=true`, visible focus moves to the confirmation button via Tab. Record `secureContext` as an observation. | | |
| Submit Japanese input | Enter and commit 「日本語入力」 with the configured IME, without paste or drop. Activate the confirmation button. JSON shows equal positive start/end counts, `submitted=true`, `exactCommit=true` and `imeCommitMatched=true`. | | |
| Reload | Reload the same tab twice. The first reload reports `restoredAfterReload=true`, then the second reports `false`. | | |
| Edit and reload | Commit and submit again, then change the field without resubmitting. The page reports `submitted=false`, and reload reports `restoredAfterReload=false`. | | |

For the performance record, measure from engine launch to the first visibly presented fixture frame in a fresh browser process. Record one timestamp pair per observation and the number of runs. Use an identical procedure for both engines and state whether OS caches were warm. For settled memory, predeclare one idle interval and a single metric for both engines, such as process-tree PSS. Include subprocesses and record the sampling source. Compare the raw results only when both runs share the pinned conditions.

## Representative HTTPS results

Freeze the site and operation list before the first run using the provisional list in DEC-115. Record one row per site and operation (navigation, layout, sign-in using an approved test account where applicable, primary operation, Japanese input, and media where applicable). Use the same starting page and success condition on both engines. Confirm that the intended page and operation work, since a load event can also accompany an error page.

| Site and operation | Expected visible outcome | Servo result / evidence digest | WPE result / evidence digest |
|---|---|---|---|
| | | | |

Capture only evidence permitted for the test and omit credentials and private content. Keep development-host observations, Linux Albert target results and DEC-115 engine adoption decisions separate.
