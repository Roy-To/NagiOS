# 0.2 受入対応表の全体点検（2026-12-23、12-24・12-26 に見直し）

状態: 点検メモ。マイルストーンの PASS を決めるものではありません。

## 1. この文書について

[Linux 0.2 受入対応表](../Nagi_OS_0.2_Linux_Acceptance_Crosswalk.md)の M00〜M30 の受入項目（`Mxx.nn`）を、1項目ずつ今の `main` と照合しました。

- 照合した `main`: `8062f7aaa8790d42491d3fea7590b54c87d2162d`（2026-12-26）。最初は 12/23 に `81913fcb398cb49edbba2b96d6e4e9ad1324e52d`、12/24 に `7ba7d76ba237c1bbb790e38521fef9753277b993`、12/26 に `1c31c59a32b98e365114119d5f58a8b5dcb9afdb` で照合しました。12/26 には #1219 の点検表を起点に、`1c31c59` 以降に `main` へ入った PR（#1201〜#1266）のうち、点検表の項目に当たる差分を見直しました。
- 12/27 の追補: `f6880c81a7bde18a89085cd5ce1ab73e70c07f5e` で #1275 と #1279 の取込みを確認し、M20.03 と M18.03 に固定 Host 実行を追加しました。
- 照合の方法: 実装とテストのファイルを読み、テスト名と中身から各項目に当たる試験を探しました。対応表が挙げる根拠リンクは、すべて `main` に存在しました。「ある」の根拠は、項目ごとに試験を実行した時点の版と結果（2章）、または承認の文書（M00.04）までたどりました。
- `docs/implementation_status.md` はリポジトリの現在地を確認するために参照しましたが、受入判定の根拠には使っていません。各判定の根拠は4章の各行に示します。

### 判定の意味

| 判定 | 意味 |
| --- | --- |
| ある | その項目が求める範囲を満たす根拠がある。試験が必要な項目は、対象の実装と実行記録を照合した。M00.04 は承認の文書で確かめた。 |
| 一部 | 実装か試験の一部だけがある。多くは「Host の試験はあるが、項目が求める Linux 実機（target）での確認がない」。 |
| ない | 実装も試験も見つからない。 |
| 推測 | 判定に自信がない。読んだ範囲での見立てで、確認が要る。 |

「試験ファイルがある」と「試験を実行して通った」は分けて書きます。「ある」の行には、根拠の試験と実行記録（2章の記号、例: [CI]）か、承認の文書（M00.04）を書きます。「一部」「ない」の行の「根拠」は試験ファイルの場所を示すもので、実行の記号がない限り、実行して通ったことを意味しません。

### 前提として押さえておくこと

- [M00 の開始承認](M00_WORKSTREAM_CHECKPOINTS.md)では、通知（M14）、SDK（M21）、0.2 のアプリ更新、音声、Writer/Sheets/Slides は「段階6」で、段階2〜4のあとに要否を決める条件付きです。必須範囲は段階0〜5と7です。
- 2026-12-23 に、Terminal（M27.05）を 0.2 の必須に入れる決定がありました（[DEC-130](../product-decisions/DEC-130-terminal-0.2-scope.md)、設計書は `docs/architecture/terminal-0.2-design.md`）。12/24 の `main` の `user/nagi-terminal` には、設計書7章の1（解析・コマンド表・スクロールバック）・2（作業領域のコマンド）・4a（画面とキー入力の層、製品の実行ファイル）と、[起動の設計書](../architecture/terminal-0.2-launch-design.md)の P1（`/data` を作業領域として開く、#1138）・P2（起動直後に自分で seccomp を足す、#1139）までが入っています。PID 1 から起動する部分（P3〜P7）はまだで、起動イメージに Terminal は入っていません。
- 公開済みの Linux 0.1 は v0.1.0 と v0.1.1（どちらも prerelease）です。v0.1.1 の `acceptance.json` は、起動から登録・ログイン・デスクトップ・Notes・Calendar・Files・Settings・ログアウトまでを1台のゲストで通したと記録しています。日本語表示はこの候補で再試験していない（`NOT_RETESTED_ON_THIS_CANDIDATE`）と記録しています。
- リポジトリにある `m13`〜`m25` などの名前（例: `user/nagi-init/src/m20_granite.rs`）は 0.1 時代の番号で、0.2 の M 番号とは一致しません。

## 2. 根拠にした実行（2026-12-24・12-26・12-28 に見直し）

4章で引用する実行記録を、実行時の版と対象範囲とともに示します。各行の記号は下の表を参照します。M00.04 の根拠は承認の文書です。M03.01 のリポジトリ全体の `tools/legal check --root .` は、12/24 に `7ba7d76` で手元実行しました。CI の `tools/legal` 試験は fixture が対象です。

| 記号 | 実行 | コミット | 結果 | 主な中身 |
| --- | --- | --- | --- | --- |
| CI | [Nagi CI の ubuntu-host](https://github.com/Roy-To/NagiOS/actions/runs/51514099566/job/159202271785) | 7ba7d76 | 成功 | workspace 全体（`tools/nagi-cli`・`crates/nagi-i18n`・`crates/nagi-job-scheduler`・`user/nagi-history`・`user/nagi-ui` など）、`tools/legal`（32 件）、`tools/nagi-installer`（36 件）、`apps/nagi-files`、`user/nagi-notes`、`crates/nagi-search-core`、`crates/nagi-desktop-surface-contract`（24 件）、`./nagi dev verify`（登録 32 件、状態ファイル 25 件） |
| ID | [Identity Session](https://github.com/Roy-To/NagiOS/actions/runs/51216002640) | 41c98df | 成功 | `crates/nagi-identity-session`（`tests/identity-session` を含む）。この後 `main` までこのクレートは変わっていない |
| NT | [Notification core](https://github.com/Roy-To/NagiOS/actions/runs/51264300145) | 84a47ae | 成功 | `crates/nagi-notification-core` の 63 件（#1072 の 12 件、#1083 の 3 件を含む）。この後 `main` まで変わっていない |
| HS | [Home Search host contracts](https://github.com/Roy-To/NagiOS/actions/runs/51514099667) | 7ba7d76 | 成功 | `user/nagi-home-search`（133 件）、`tests/first-party-integration`（35 件） |
| TM | [Terminal host tests](https://github.com/Roy-To/NagiOS/actions/runs/51494416601) | dfccb44 | 成功 | `user/nagi-terminal` の 80 件（`tests/self_restrict.rs` の seccomp の試験を含む）。この後 `main` まで変わっていない |
| 手元 | この点検で実行（Linux x86_64、`nightly-2025-08-01`） | 7ba7d76 | 成功 | 下の注1。この実行当時は CI では走っていなかったクレートで、実行のリンクはない |
| L | 2026-12-26 の焦点試験（aarch64 macOS Host、`nightly-2025-08-01`） | 1c31c59 | 成功 | 下の注2。注2に挙げる焦点試験を実行し、対応する項目で Host の結果を根拠にした |
| H | 2026-12-26 の焦点試験（Linux x86_64 Host、`nightly-2025-08-01`） | 8062f7aa | 成功（2件 skip） | 下の注3。注3に挙げる焦点試験を実行し、対応する項目で Host の結果を根拠にした |
| B1 | [起動試験 audit checks](https://github.com/Roy-To/NagiOS/actions/runs/51514918140) | 7ba7d76 | 成功（英語・日本語） | `tools/linux-boot/run_main_audit_checks.py`（英語・日本語）。5章 |
| B2 | [起動試験 boot check](https://github.com/Roy-To/NagiOS/actions/runs/51515142474) | 7ba7d76 | 成功（既知の失敗だけ。5章） | `run_main_image_flow.py`（英語・日本語）と `run_main_image_scenarios.py` の edits・power-cut・data-full・data-full-start・fast-typing。5章 |
| B3 | [長時間の試験](https://github.com/Roy-To/NagiOS/actions/runs/51453325655) | 794190c | 成功 | `run_main_image_longrun.py`。保存と再起動を各言語 30 回と、入力の上限。5章 |
| B4 | [固定開発ゲスト試験](https://github.com/Roy-To/NagiOS/actions/runs/52162854085)（attempt 1） | 493933c6 | 成功（英語・日本語） | [完了票](https://github.com/Roy-To/NagiOS/actions/runs/52162854085/artifacts/17997861548)。両入力で初回と同一 Data 再起動の媒体・Identity 開始と準備完了を各8件確認。署名済み組込み6件を8回読戻し、初回 index の中断残骸が消えたことを確認。`release_accepted=false` |

- 注1（手元、12/24）: `crates/nagi-capability`（37 件）、`crates/nagi-init-service-call`（41 件）、`crates/nagi-wayback`（30 件）、`tools/provenance-sbom-contract`（15 件）、`crates/nagi-nipc-v1-stream`（6 件）、`crates/nagi-peer-authenticated-connection`（12 件）を `cargo test` で、`tools/linux-boot/test_boot_acceptance.py`（36 件）を `unittest` で実行し、すべて通りました。`tools/legal` の `check --root .` もリポジトリ全体で構造の誤り 0 件でした。このうち6クレートは、12/26 に追加された `.github/workflows/standalone-crates-host.yml` が PR と main への push で実行します。12/26 時点で、その経路に当たる最新の成功実行は [#1190 の 51886021733](https://github.com/Roy-To/NagiOS/actions/runs/51886021733)（`b333b5e2`、6ジョブすべて成功）で、その後の `main` まで6クレートと workflow の内容は変わっていません。`test_boot_acceptance.py` とリポジトリ全体への `tools/legal check` は、まだ CI の実行対象ではありません。
- 注2（L）: 固定 `main` で、workspace の `nagi-action-ipc` 4/4、`nagi-history` 89/89、`nagi-search` 70/70（既存の性能参考試験1件 ignored）、`nagi-home-search` 135/135、`nagi-settings-watch-contract` 2/2、`nagi-pkg` の公開契約試験1/1、`nagi-package` の配布 manifest 試験1/1、`nagi-files` の保存障害4/4と危険度不明1/1、`nagi-notification-core` の M14.05 5/5、`nagi-capability` の別 Host process 1/1、`nagi-first-party-integration` 37/37・M17 共有モデル1/1・M25/M26 3/3を実行し、すべて通りました。最初の共有 target 試行は古い x86_64 成果物を拾ってリンカー停止したため、判定には点検専用 target で固定 toolchain を明示した再実行だけを使っています。
- 注3（H）: 固定 `main` 8062f7aa の Linux x86_64 Host で、`test_main_image_evidence.py` 4/4、`test_pinned_candidate_receipt.py` 3/3、`test_kernel_policy_boundary.py` 2/2、`test_public_contract.py` 6/6、`test_security_authority_dispositions.py` 1/1、`test_service_lifecycle_log.py` 2/2、`test_main_image_baseline.py` 6/6、`test_m28_real_ai_evidence.py` 9件（8成功、1 skip）、`test_run_m28_real_ai.py` 22件（21成功、1 skip）、`tools/llama` の `test_measure_granite.py` 4/4、`nagi-pkg` の `manifest_diagnostics` 7/7、`nagi-installer` の `metadata_contract` 14/14、`nagi-notification-core` 64/64、`nagi-files` の `context_handoff` 1/1、`first-party-integration` の `m07_focus_outline` 7/7、`nagi-init-package-provider` の `installed_package_receipt` 3/3、`nagi-app-context-contract` 2/2、`nagi-package` の XAPP 対照 3/3を実行し、失敗はありませんでした。skip は2件です。`test_m28_real_ai_evidence.py` の1件は `e2fsprogs` が無かったためです。`test_run_m28_real_ai.py` の1件は実行要約に理由の記載がありません。
- CI の workspace の試験は、PID 1 の 34 件を Host では飛ばし、同じジョブの別の手順（ディスクを付けない QEMU）で実行しています。
- 起動試験（B1〜B4）は、QEMU（TCG、4 vCPU、8 GiB）で、試験用の使い捨ての鍵で作った起動イメージを使います。PID 1 は開発用の設定付きです（5章）。0.2 の正式な受入の合格ではありません。
- 12/23 の点検で手元で実行した結果（各クレートの件数と、並列実行で不安定だった `fifo_bootstrap_markers_are_rejected_without_blocking`）は、#1084 と #1123 の版のこの章にあります。

## 3. 集計

| 判定 | 項目数 |
| --- | --- |
| ある | 70 |
| 一部 | 108 |
| ない | 25 |
| 合計 | 203 |

「推測」と書いた項目は 9 件で、上の数に含まれます。「ある」のうち 35 件は、項目の文面が target を求めていないと判断し、Host の試験だけで「ある」としたものです（表では「なし（Host のみ）」と書いています）。

12/24 の版から、12/26 の固定 `main` で実行できる Host 上の条件がそろった8項目を「ある」に上げました。M06.05、M17.02、M17.03、M17.05、M19.06、M24.06、M25.01、M26.06です。`1c31c59` 以降の PR では、M05.03、M05.04、M09.04、M12.02、M15.08、M17.04、M20.01、M20.04、M23.04の9項目を追加で「ある」にしました。M11.05は版付き変更通知の単体契約と試験が入ったため「一部」、M12.05は0.1.1の XAPP v1 互換対照はあるが0.1形式からの移行がないため「ない」のままです。AI・Home・Settingsの製品接続、target での再起動、負荷、実機描画を求める行は、Host 試験が増えても「一部」のままです。

12/27 の追補で、別プロセスの Ubuntu Host 証拠がそろった M20.03 を「一部」に更新しました。12/28 の追補で、版表と既知の制限の文書がそろった M29.02 と M29.03 を「ある」に更新しました。

「ある」の 70 件のうち、M00.04 は承認の文書、M29.02 と M29.03 は 0.2 向けの文書で確認しました。残りの 67 件は、根拠の試験を実行して通った記録があります。そのうち 49 件はリンクのある実行（CI と起動試験）で、18 件（M03.01、12/26 の Host 点検17項目）は固定 `main` の点検実行 L/H または 12/24 の手元実行だけです。

大きく足りないところ:

1. **Linux 実機での受入が、ほぼどの項目にもない。** Host の試験は厚いものの、「target で」「再起動後も」と求める項目の多くは一部どまりです。target の証拠があるのは、v0.1.1 の起動〜アプリ一巡の記録、Task24 の開発用経路、5章の main の起動試験（QEMU、PID 1 は開発用の設定付き）だけです。
2. **M27.05 Terminal は起動画面から開けない。** Terminal 本体（作業領域のコマンド、画面と入力、自分で足す seccomp）は入りましたが、PID 1 から起動する部分（起動の設計書の P3〜P7）はまだで、起動イメージに Terminal はありません。
3. **M16.04 ローカル Granite の実応答がない。** Linux のリリースイメージで動いた証拠がありません。
4. **M12 のマニフェストが1つにまとまっていない。** パッケージの検証は `user/nagi-package`、`tools/nagi-installer`（SDK 経由）、`crates/nagi-slot-manifest` などに分かれ、0.1 形式からの移行もありません。
5. **M11 の共通 Settings サービスがない。** Settings アプリの保存は丈夫ですが、言語・通知・モデルが共通サービスを使う形になっていません。
6. **M20 の Context / App Session / Surface の統一契約がない。** Files と Albert が個別に Context を出しているだけです。
7. **M28〜M30 はほぼ手つかず。** 基準負荷での統合試験、0.2 のリリース成果物、クリーン環境での再現はまだありません。
8. **Data の空きが 0 になると起動しなくなる（#1119）。** 空きを戻しても同じ Data では起動せず、保存した内容を開けなくなります。毎日の起動試験で既知の失敗として毎回再現しています（公開済みの v0.1.1 でも起きます）。M24.02 と M28.08 に関わります。

CI で走っていない根拠: #1165 で6つの standalone クレートが CI に入ったため、12/24 に挙げていた M03.04・M08.03・M10.02・M10.05・M18.02・M18.04 のうちクレート試験は CI で検出できるようになりました。M03.01 のリポジトリ全体への `tools/legal check` と、M05.01 の一部（`tools/linux-boot/test_boot_acceptance.py`）は、まだ `main` の CI のどのワークフローでも走っていません。

## 4. 項目ごとの結果

### M00 リリース系統の開始と 0.1 の凍結

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M00.01 | ある | `tools/nagi-cli/src/development.rs`。CI の `./nagi dev verify` が PASS（登録 32 件、状態ファイル 25 件、7ba7d76）（実行: CI） | なし |
| M00.02 | 一部 | GitHub Releases の v0.1.0 / v0.1.1 と `SHA256SUMS`、`docs/releases/linux-0.1-preview.*.md` | 公開物・ハッシュ・ソースを1つの受領記録にまとめる（対応表の記述「Releases は空」は古い） |
| M00.03 | 一部（推測） | `docs/0.2/M00_0_1_REGRESSION_INVENTORY.md`、`M00_MIGRATION_LEDGER.md` | 受入条件を弱めた変更がないことを機械的に確かめる手段がない |
| M00.04 | ある | `docs/0.2/M00_WORKSTREAM_CHECKPOINTS.md`（2026-12-17 にレーン A〜G を承認）（実行: 該当なし。承認の文書で確かめる項目） | なし。ただし `integration-next-phase/state.json` は IN_PROGRESS のまま古い |

### M01 開発の土台

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M01.01 | ある | `development.rs` の `registry_and_active_workstream_state_validate_from_repository`（実行: CI） | なし |
| M01.02 | ある | `registry_validation_rejects_duplicate_ids_branches_dependencies_and_unsafe_paths`（実行: CI） | なし |
| M01.03 | ある | `validator_rejects_unknown_status_and_missing_next_action`、CI の `./nagi dev verify`（実行: CI） | なし |
| M01.04 | ある | `tools/nagi-cli/tests/cli.rs` の `dev_status_resume_and_verify_read_the_registered_workstream`（実行: CI） | なし |
| M01.05 | ある | `state_loading_rejects_symlinks_that_escape_the_repository` ほか（実行: CI） | なし |
| M01.06 | 一部 | 上の resume 試験。復元後の再開を扱う PR #785 は Draft | 別の開発者がクリーンな checkout から再開する通し試験 |

### M02 ビルドの来歴と成果物の指紋

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M02.01 | ある | `development/fingerprint.rs` の `canonical_inputs_produce_a_deterministic_sha256_digest`（実行: CI） | なし |
| M02.02 | ある | `source_revision_change_is_classified`、`feature_target_and_toolchain_changes_have_specific_classes`（実行: CI） | なし |
| M02.03 | ある | `requested_missing_artifact_fails_closed`、`cli.rs` の `fingerprint_binary_and_library_dispatch_fail_closed_for_missing_artifacts`（実行: CI） | なし |
| M02.04 | ある | `secret_like_environment_values_are_never_emitted`（実行: CI） | なし |
| M02.05 | 一部 | `.github/workflows/0.2-host-integration.yml` に指紋の手順。`build-provenance/state.json` は BLOCKED のまま | 状態ファイルを今の実態に合わせ、共有 CI が登録を認識することを確かめる |
| M02.06 | 一部 | `release-kernel-provenance.yml`（カーネルの来歴証明） | カーネル以外（rootfs、アプリ、パッチ）を含め、公開物から入力まで辿る |

### M03 ライセンス / SBOM / リリース準拠

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M03.01 | ある | 項目そのもの（リポジトリの法務メタデータがすべて読めること）は、`tools/legal` の `check --root .` をリポジトリ全体に実行し、構造の誤り 0 件だった（手元）。CI で通る `tools/legal` の試験（32 件）は一時ディレクトリの fixture を読むもので、リポジトリのメタデータは読んでいない（実行: 手元） | なし |
| M03.02 | ある | `generated_spdx_is_deterministic_except_for_creation_time_and_has_valid_shape`（実行: CI） | なし |
| M03.03 | ある | `offline_fixture_scan_parses_lock_metadata_and_sorts_components`（実行: CI） | なし |
| M03.04 | ある | `tools/provenance-sbom-contract/tests/contracts.rs` の `unknown_license_survives_inventory_sbom_and_roundtrip`（実行: 手元、CI） | なし |
| M03.05 | ある | `sbom_and_notice_outputs_exclude_host_paths_credentials_and_upstream_text`（実行: CI） | なし |
| M03.06 | 一部 | `cli.rs` の NOTICE 候補の試験（`delegated_legal_outputs_are_deterministic_and_notice_remains_a_candidate`、CI で通過） | 固定したリリースのソースから SBOM / NOTICE 候補を作る手順をリリース工程に組み込む |

### M04 診断 / 観測の土台

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M04.01 | ある | `tools/nagi-cli/src/diagnostics.rs` の秘匿化の試験多数（実行: CI） | なし |
| M04.02 | ある | `tools/nagi-cli/src/diagnostics.rs` の `json_lines_sink_propagates_writer_failures_without_panicking`（#1044）、`crates/nagi-job-scheduler/src/tests.rs`（実行: CI） | なし（Host のみ） |
| M04.03 | 一部 | `crash_record_validation_enforces_event_and_recovery_bounds`、`json_lines_sink_writes_one_bounded_redacted_record_per_event`（#1044）、通知の `diagnostics_events_are_rate_limited_to_a_bounded_window` | 共通の診断経路での頻度の上限（記録の大きさの上限は #1044 で入った） |
| M04.04 | 一部 | 上の crash capture の試験。`diagnostics/state.json` は PARTIAL | Linux 上で実際にクラッシュ / 健康状態のスナップショットを作る |
| M04.05 | 一部 | `tools/nagi-cli/src/development.rs` の診断報告は `source_commit` と `source_worktree_dirty` を記録（`diagnostic_report_hashes_logs_and_records_artifact_metadata`）。`tools/nagi-cli/src/diagnostics.rs` の検証報告は `source_commit` を検証 | 報告にビルドの指紋（M02）まで入れ、その試験を足す |
| M04.06 | ない（推測） | 方針は `docs/0.2/DEVELOPMENT_ARCHITECTURE.md`（デバッグログを Activity と呼ばない）にあるが、試験は `tests/` の下を含めて見つからない | 診断の記録が Activity に混ざらないことの試験 |

### M05 システム統合試験の基盤

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M05.01 | ある | `tools/linux-boot/test_boot_acceptance.py`（36 件）。CI では Task24 の試験の土台（`test_task24_*.py`、74 件）と `tools/linux-boot` の補助の試験（実行: 手元、CI） | なし |
| M05.02 | 一部 | `tools/linux-boot/task24_recovery_serials.py` などの失敗注入。起動試験の power-cut と data-full の場面（#1125、B2）は、電源断と Data の空きなしを QEMU の外から同じ手順で起こす | 電源を切る瞬間が書き込みの前か後かは毎回同じにならない（結果には記録される）。サービス単位の失敗注入を共通の基盤にする |
| M05.03 | ある（Host のみ） | `tools/linux-boot/main_image_evidence.py` が source と bundle の kernel・initramfs・system・data-template・init の SHA-256 を検証し、`pinned_candidate_receipt.py` が source・workflow source・run_id・attempt・artifact hash を記録して照合する。`test_main_image_evidence.py` 4/4、`test_pinned_candidate_receipt.py` 3/3（実行: H） | なし（Host のみ） |
| M05.04 | ある（Host のみ） | `test_main_image_evidence.py` の `require_guest_check()` が `host_fixture`、`product_acceptance`、不明 scope を拒否し、`development_guest`・source/artifact 一致・6条件すべて true を要求する。host/不明 scope 拒否、条件欠落拒否、不完全観測で exit 1・`passed: false` の負の対照も 4/4（実行: H） | なし（Host のみ） |
| M05.05 | 一部 | `tools/linux-boot/run_qemu_child.py` などの QEMU 経路。`test-plat-01/state.json` は IN_PROGRESS | 製品の契約を変えずに QEMU アダプタを足せることを示す |
| M05.06 | 一部 | `ci.yml` は `cancel-in-progress: true`（main でも取り消される） | リリース用の実行を取り消されない形で固定のソースに結びつける |

### M06 ローカライズ / 多言語

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M06.01 | ある | `crates/nagi-i18n` の `resolves_first_class_english_and_japanese_messages`（実行: CI） | なし |
| M06.02 | ある | `english_fallback_is_used_when_a_selected_entry_is_missing`、`missing_key_is_diagnosed_and_never_exposes_the_raw_key`（実行: CI） | なし |
| M06.03 | ある | `rejects_invalid_locale_schema_keys_and_placeholders` ほか（実行: CI） | なし |
| M06.04 | ある | 起動試験 `tools/linux-boot/run_main_audit_checks.py` を英語と日本語で実行し、`accounts/system-locale.v1` に選んだ言語が保存され、2つのデスクトップの画面が違うことを確かめた（B1）。比べた画面はデスクトップだけで、各アプリの画面は比べていない。ほかに `apps/nagi-settings` の日本語描画の試験。日本語では、デスクトップのタイルは「メモ」、開いた Notes の画面は「ノート」と名前が揃っていない（#1124、直していない）（実行: B1、CI） | なし（QEMU の起動イメージ。PID 1 は開発用の設定付き、5章）。Settings で変えた言語がほかのアプリに伝わることは、まだ確かめていない |
| M06.05 | ある（Host のみ） | 従来の `missing_message_diagnostic_preserves_id_across_display_locales` と SDK の識別子試験に、Home・Search・Notes・Files・Activity を英語と日本語で往復し、内部の app / object / event ID が言語で変わらないことを確かめる `cross_app_internal_ids_remain_locale_neutral` を追加した（#1184。実行: L） | なし（Host のみ） |

### M07 UI デザインシステム

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M07.01 | 一部 | `user/nagi-ui`（84 試験） | 実際のシェルとアプリで部品の見た目と動きが揃うことの参照試験 |
| M07.02 | ある | 起動試験 `tools/linux-boot/run_main_audit_checks.py` は Tab と Enter だけでデスクトップのフォーカスを動かし、各アプリを開く。Tab で次のアプリへ移れたことは、各アプリの入力が Data に保存されたことで確かめた。フォーカスの表示は比べていない（B1）。フォーカスの状態は Host の `focus_cannot_be_assigned_to_disabled_targets` ほか（実行: B1、CI） | なし（QEMU の起動イメージ。PID 1 は開発用の設定付き、5章） |
| M07.03 | 一部 | `english_and_japanese_layout_use_resolved_text_and_bounded_sizes` | 実アプリで個別の調整なしに両言語が収まることを確かめる |
| M07.04 | 一部 | `accessibility_metadata_keeps_role_name_state_and_keyboard_contract` | 代表アプリの実際の部品にメタデータがあることを確かめる |
| M07.05 | 一部 | `nagi-ui` を使うのは Home/Search、Notes、Calendar、nagi-init など | 一人称アプリが独自の部品を持っていないことの点検 |

### M08 ID・Session・Capability・権限

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M08.01 | 一部 | `crates/nagi-identity-session`、`crates/nagi-capability` の `manifest_to_grant_check_revoke_flow_and_principal_isolation` | Linux 上で別プロファイルの読み取りが失敗することを確かめる |
| M08.02 | 一部 | `confirmed_expiry_reclaims_its_profile_root`、`crates/nagi-c1-session-runtime/tests` | 実サービスの要求で期限切れ / 無効な Session が拒否されることを Linux で確かめる |
| M08.03 | ある | `unknown_capabilities_and_unrequested_access_are_denied_by_default`、`explicit_deny_takes_precedence_over_a_matching_allow`（実行: 手元、CI） | なし（Host のみ） |
| M08.04 | 一部 | `user/nagi-clipboard` の `attenuation_never_strengthens_rights`、`user/nagi-posix/src/process.rs` の `native_spawn_rights_only_attenuate`（どちらも個別の部品） | Linux の共通の権限経路で、委任後に権限を強められないことの試験 |
| M08.05 | ある | `tests/identity-session/contract.rs`（`crates/nagi-identity-session/src/lib.rs` が `#[path]` で取り込み、ID の実行に含まれる）の `guest_cleanup_only_targets_its_ephemeral_profile`、`restart_retries_guest_cleanup_without_restoring_session_authority`、`pending_guest_cleanup_can_retry_after_the_same_caller_starts_another_session`（実行: ID） | なし（Host のみ） |
| M08.06 | 一部 | `principal_supports_ai_and_other_common_actor_kinds`、ジョブの `stale_authorization_denial_preserves_record_events_and_new_cancel_control` | AI と背景ジョブが自分で権限を上げられないことを Linux で確かめる |
| M08.07 | 一部 | `interactive_context_binds_effect_and_profile_root_to_same_caller_and_profile`、`crates/nagi-peer-authenticated-connection` | 代表サービスすべてで要求を認証済みの呼び出し元と Session に結びつける |

### M09 OS の中核と公開 ABI

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M09.01 | 一部 | v0.1.1 の `acceptance.json`、`qemu-release-smoke.yml`（12/21 の main で成功） | 凍結した 0.1 の回帰一式を 0.2 の main で通す |
| M09.02 | 一部 | `crates/nagi-abi` の `bootstrap_channel_syscall_numbers_and_layout_are_stable`（独自カーネル時代の ABI） | Linux 版の公開 ABI / IDL の版と差分を公開する |
| M09.03 | 一部 | `crates/nagi-capability` の権限の試験（Host） | Linux 上で権限の弱化をリリースを止める試験として走らせる |
| M09.04 | ある（Host のみ） | `tests/test_kernel_policy_boundary.py` が downstream patch 空、patch ファイル・patch コマンドなし、`CONFIG_NAGI_*` なし、fragment/full config 一致、required symbol 一致を検証し、検出器の負の対照と実ピン木 `tools/linux-boot/kernel-pins/linux-6.18.65` の清潔さを2/2で確かめる（実行: H） | なし（Host のみ） |
| M09.05 | 一部 | `qemu-release-smoke.yml`（x86-64、v0.1.1 の資産）。`qemu-main-boot.yml`（#1099）が毎日 `main` のイメージを x86-64 の QEMU で起動している（B2） | 製品版の構成の PID 1 のイメージで同じ確認を続ける（今の起動試験の PID 1 は開発用の設定付き、5章） |

### M10 システムサービスの IPC 契約

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M10.01 | 一部 | `crates/nagi-init-service-call` の `socket_call_uses_the_existing_carrier_for_request_and_response` | 公開された発見と呼び出しを Linux で確かめる |
| M10.02 | ある | `contract_version_mismatch_is_rejected_independently`（実行: 手元、CI） | なし（Host のみ） |
| M10.03 | 一部 | `crates/nagi-nipc-v1-stream` の `oversized_declared_payload_is_rejected_before_body_read`、`typed_action_adapter_rejects_malformed_typed_reply_payload`。fuzz の対象 `fuzz/fuzz_targets/nipc_receive.rs`（#1082）。ただし毎日の `parser-regressions.yml` が実際に回すのは `writer_markdown` と `sheets_formula` だけで、この対象を実行した記録は確かめていない | NIPC の fuzz を実行し、その記録を残す |
| M10.04 | 一部（推測） | `crates/nagi-peer-authenticated-connection`（接続相手の資格情報で照合）、`crates/nagi-calendar-search-adapter/tests/contract.rs` の `spoof_and_revoked_publish_are_rejected`（Calendar だけ） | 中身の欄で呼び出し元を偽れないことの、共通の IPC での直接の試験 |
| M10.05 | ある | `correlation_id_mismatch_is_rejected_independently`、取り消しの試験多数（実行: 手元、CI） | なし（Host のみ） |
| M10.06 | 一部 | Host の契約試験は今回通過。target は Task24 の1経路だけ | target のサービス呼び出しを受入試験にする |

### M11 Settings / 設定サービス

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M11.01 | ある | `user/nagi-init/src/settings_store/codec/tests.rs` の `invalid_locale_and_theme_fall_back_independently` ほか（`apps/nagi-settings` は `#[path]` で取り込む）（実行: CI） | なし |
| M11.02 | 一部 | `settings_store_uses_only_the_owner_issued_scope_for_snapshot_io` | 共通サービスで、許されない範囲への書き込みが失敗する試験 |
| M11.03 | 一部 | `tests/settings-config/precedence.rs` の `overrides_follow_the_selected_user_profile_and_app` | 共通サービスでのプロファイル分離 |
| M11.04 | ある | `user/nagi-init/src/settings_store/preferences/tests.rs` の `truncated_and_single_bit_corruptions_reject_reload_and_block_replacement`、`settings_store/panel/tests.rs` の `save_failed_preferences_remain_retryable_until_successful_readback`（実行: CI） | なし（Settings アプリの範囲） |
| M11.05 | 一部 | `crates/nagi-settings-watch-contract` の `all_three_settings_share_one_ordered_stream_without_noop_events`、`retention_gap_and_new_incarnation_require_a_fresh_snapshot`。単一 scope の snapshot・単調な revision・取りこぼし時の再 snapshot を試験した（#1206。実行: L） | 製品 Settings の言語・通知・モデルをこの契約へ接続し、認可と保存済み値の所有者から stream を作る |
| M11.06 | ない | 言語・通知・モデルの3種を同じ stream に載せる単体契約は #1206 で入ったが、製品 Settings から使う共通サービスはまだない | 言語・通知・モデルが共通サービスを使う |

### M12 アプリのマニフェスト / パッケージの寿命

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M12.01 | ある | `user/nagi-package`、`user/nagi-init-package-provider` の `parses_real_package_bytes_and_rejects_duplicate_or_missing_manifest_fields`（実行: CI） | なし |
| M12.02 | ある（Host のみ） | `tools/nagi-pkg/tests/manifest_diagnostics.rs` の `one_public_manifest_entry_rejects_invalid_id_version_and_capability` が同じ公開 manifest の不正 ID・版・capability を拒否し、`tools/nagi-installer/tests/metadata_contract.rs` の `sdk_adapter_preserves_the_manifest_rejection_reason` が SDK 投影でも拒否理由を保つ。7/7、14/14（実行: H） | なし（Host のみ） |
| M12.03 | ある | `rejects_duplicate_single_fields_duplicate_surfaces_and_missing_fields`、`tools/nagi-installer` の `duplicate_capabilities_in_prior_and_target_are_rejected_before_recovery_writes`（実行: CI） | なし |
| M12.04 | 一部 | #1257 取込済みの `validated_sdk_json_reaches_the_signed_install_without_a_second_parser` は公開 SDK 型を導入側へ渡し、同じ署名済み世代から Home の一覧と起動参照を取得する。版・権限が一致しない更新は拒否し旧世代を保つ（`f6880c81` の macOS Host 1/1） | 製品で同じ SDK manifest を信頼済み入力として受け取り、Installer・Home・Supervisor が必要な項目を保って変換する経路を確認する |
| M12.05 | ない | `user/nagi-package/src/lib.rs` の `accepts_v01_xapp_without_rewriting_the_signed_bytes` と `rejects_an_unknown_xapp_format_even_when_signed_by_the_fixture_key` が、0.1.1 の XAPP v1 を書き換えずに受け入れ、未知形式を拒否する Host 対照（3/3、実行: H）。ただし 0.1 形式から 0.2 への移行そのものではない | 案: 0.2 でも XAPP v1 を維持し、形式移行は設けない。製品のパッケージ受入は別途確認する |

### M13 App Supervisor と背景ジョブ

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M13.01 | 一部 | 固定開発ゲスト B4 の Identity（`nagi.identity`）で、英日・両入力・両 boot の開始と準備完了を、同じ boot 内の同じ世代で各8件確認 | Linux の監督で停止とクラッシュの終端を同じ実行へ結び付けて観測する |
| M13.02 | 一部 | `user/libnagi/src/service.rs` の `RestartPolicy` と `CrashLoop`。`test_service_lifecycle_log.py` の Python ハーネスは 2/2 成功（実行: H）。うち1件が `user/nagi-init/src/linux_service_restart_budget.rs` の Rust 単体試験をコンパイルして実行する。製品側では、`linux_init.rs` は restart budget を実サービス監督へ接続しておらず、`main.rs` の登録も `RestartPolicy::Never` のまま | Linux の監督でクラッシュの繰り返しを止める target 試験 |
| M13.03 | 一部 | `cancelling_prerequisite_observes_dependent_failure_policies`、`c3_launch_failure_stops_before_c1_recovery` | サービスの依存失敗をアプリ監督でも明示する |
| M13.04 | ある | `crates/nagi-job-scheduler` の `retries_use_bounded_virtual_backoff_and_stop_at_attempt_limit`、`cancellation_propagates_to_child_work_and_timeout_uses_virtual_time` ほか（実行: CI） | なし（Host のみ） |
| M13.05 | ある | 取り消しの試験多数（`cancelling_paused_job_is_terminal_idempotent_and_blocks_resume` など）（実行: CI） | なし（Host のみ） |
| M13.06 | 一部 | `queued_start_rechecks_handler_authority_without_invoking_provider`、`resume_requires_current_authorization_before_dispatch` | Session の所有と結びつけた確認を Linux で行う |
| M13.07 | ない | target で管理アプリと背景ジョブを起動した記録がない | 参照用の管理アプリと背景ジョブを target で起動する |

### M14 通知サービス

この項目は段階6（条件付き）です。通知の Host 側は別タスクで補強中です。

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M14.01 | ある | `crates/nagi-notification-core`、`tests/notification-core/acceptance.rs`（63 件）（実行: NT） | なし |
| M14.02 | ない | target の通知サービスが見つからない | Linux 上のサービスで発行・照会・既読・却下 |
| M14.03 | 一部 | `profiles_are_isolated_for_query_update_and_action`。#1072 で足した Host の試験（NT で通過） | target での確認 |
| M14.04 | 一部 | `sensitive_content_is_redacted_before_storage_query_ui_export_and_diagnostics`。#1072 の試験と、復元・移行した記録に平文の非公開値があれば拒む #1083 の試験（NT で通過） | target での確認 |
| M14.05 | 一部 | `action_resolution_revalidates_source_and_permission_without_executing_payload` に加え、#1195 の `m14_05_action_activation_does_not_expose_unreadable_notification_state` ほか4件が、操作時に現在の Read と ResolveAction を確かめ、現在の Read 権限で読めない通知の存在・期限・状態を同じ NotFound に隠し、実行を呼ばないことを確認した（実行: L） | target での確認 |
| M14.06 | 一部 | `quiet_focus_policy_permit_defer_suppress_and_provider_failure_are_explicit`。#1072 で足した Host の試験（NT で通過） | 実際の集中モード設定との接続 |
| M14.07 | 一部 | `atomic_commit_rejects_stale_writers_and_nonconsecutive_generations`、`corrupt_store_recovers_to_read_only_empty_state_without_inventing_records` | サービスとして再起動後も状態が残ることを確かめる |
| M14.08 | ない | UI アダプタが見つからない | 代表的な通知を UI に表示する |

### M15 更新 / インストール

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M15.01 | ある | `tools/nagi-installer`（36 件）（実行: CI） | なし |
| M15.02 | 一部 | `boot_launch_uses_the_installed_package_from_the_reopened_store` が、合成の署名つきパッケージを永続ストアに導入し、再openしたストアから取得した実行バイトを模擬起動担当へ渡す（`f6880c81` の macOS Host 1/1） | 参照パッケージを target でインストールして起動する |
| M15.03 | 一部 | Installer の Host 対照で初回導入と一部書込み後の更新を復旧して再試行（`f6880c81` の14件に含む）。B4 は新しい開発 Data に置いた初回 index の中断残骸が初回起動後に消え、署名済み在庫が同一 Data 再起動後も一致することを確認 | 実際の書込み中断と回復、および一般アプリの更新中断を target で確認する |
| M15.04 | 一部 | アプリは `rollback_restores_only_the_interrupted_sdk_update` が対象だけを旧版へ戻し、別アプリの確定済み更新を保持（同 Host 14件に含む）。システムは `authenticated_slot_images_allow_retry_without_changing_the_confirmed_slot` が合成バンドルの途中書込み拒否、確定スロット保持、再試行を確認（`f6880c81` の macOS Host 8/8） | target での切り替え失敗と巻き戻し（システム A/B とアプリは別に） |
| M15.05 | ある | `directory_source_rejects_symlinks`、`corrupt_inventory_and_symlinked_package_sources_fail_closed`、`rejects_traversal_and_unsigned_install_without_developer_mode`（実行: CI） | なし（Host のみ） |
| M15.06 | 一部 | `inventory_round_trip_keeps_apps_isolated_and_uninstall_preserves_user_data`。アプリ更新の `sdk_update_retains_app_data_and_keeps_inventory_aligned_with_the_active_package` は中断後の書込み内容と同じファイルの device/inode を再open、回復と再試行後に照合（同 Host 14件に含む） | アプリとシステムの更新でデータが残ることを target で確かめる |
| M15.07 | 一部 | Installer の Host 対照で一覧切替前の旧版を復旧。B4 は固定 System の署名済み組込み6件を、英日・両入力・両 boot の停止後 Data から読戻し、版・世代・パッケージと実行物の SHA-256 が8回とも一致したことを確認 | 製品の一覧を通常の導入・更新・削除後に取得し、永続状態と照合する |
| M15.08 | ある（Host のみ） | `user/nagi-init-package-provider/examples/installed_package_receipt.rs` の `receipt_reports_the_reopened_generation_and_rejects_missing_authority` が、再オープンした generation・version・signed package SHA-256・executable SHA-256・trusted key SHA-256 を報告し、別鍵・権限欠損を拒否する。3/3（実行: H） | なし（Host のみ） |

### M16 モデル実行 / モデル置き場

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M16.01 | ある | `user/nagi-model-manager` の `cached_digest_never_substitutes_for_actual_hash`、`does_not_install_manifest_without_an_integrity_digest`（実行: CI） | なし（Host のみ） |
| M16.02 | 一部 | `capacity_denial_missing_and_corrupt_reopen_are_failure_atomic` | target で登録が再起動後も残ることを確かめる |
| M16.03 | 一部 | `dropping_the_service_unloads_once_and_unload_is_idempotent`、`crates/nagi-model` のメモリ予約の試験 | 方針に沿った読み込み / 解放を target で確かめる |
| M16.04 | ない | Linux のリリースイメージで Granite が応答した証拠がない。`model-runtime/state.json` は PARTIAL | Session に結びついた Granite の実呼び出し |
| M16.05 | ある | `cancellation_timeout_and_bounds_are_structured_errors` ほか（実行: CI） | なし（Host のみ） |
| M16.06 | 一部 | `decision_confidence_and_provider_output_never_authorize_actions` | target で特権操作を直接呼べないことを確かめる |
| M16.07 | 一部（推測） | `construction_and_selection_do_not_open_or_load_a_model`、`user/nagi-model-manager/src/runtime.rs` の `exposes_backend_health_and_resource_reporting_and_handles_unavailable_backend` | モデルがない状態で OS 全体が使えることを target で確かめる |

### M17 Resource / Document / Object / Action の共通契約

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M17.01 | 一部 | `apps/nagi-files` の `memory_copy_move_and_rename_preserve_expected_identity`、`user/nagi-search` の `existing_stable_object_id_survives_rename_and_file_store_restart` | 共通モデルの版付き安定 ID を Files と Notes で揃える |
| M17.02 | ある（Host のみ） | `crates/nagi-action-ipc` の `intent_round_trips_and_rejects_malformed_payloads`、`intent_rejects_every_invalid_length_and_encoding_shape`、`result_rejects_unknown_status_invalid_counts_and_trailing_bytes` が、長さ・UTF-8・状態・件数・末尾バイトの不正を拒む（#1183。実行: L） | なし（Host のみ） |
| M17.03 | ある（Host のみ） | `apps/nagi-files/src/action_api.rs` の `unknown_action_risk_requires_confirmation_before_dispatch` は `ActionRisk::Unknown` を配送せず確認を要求する。Files の呼出しは配送前に catalog の危険度を引き直す（#1186。実行: L） | なし（Host のみ） |
| M17.04 | ある（Host のみ） | `tests/test_public_contract.py` の `test_public_contracts_have_no_first_party_only_apis` が `idl/application.nidl`、`sdk/rust/src/generated.rs`、`sdk/rust/src/lib.rs`、C header、`app_contract` 配下を走査し、純正アプリ専用 API を拒否する。検出器の負の対照を含む 6/6（実行: H） | なし（Host のみ） |
| M17.05 | ある（Host のみ） | `tests/first-party-integration/tests/m17_common_model.rs` の `notes_and_files_mutations_share_activity_and_checkpoint_actions` が、Notes 作成と Files 改名を同じ Activity/Checkpoint の型付き Action で辿る（#1186。実行: L） | なし（Host のみ） |

### M18 Activity / Transaction / Revision / Checkpoint / Wayback

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M18.01 | ある | `user/nagi-history` の `delegated_revisions_are_filtered_by_actor_not_requester_or_viewer` ほか（実行: CI） | なし（Host のみ） |
| M18.02 | ある | `committed_aborted_and_partial_transactions_have_distinct_states`（実行: 手元、CI） | なし（Host のみ） |
| M18.03 | 一部 | `crates/nagi-wayback` の改ざん検出の試験。#1279 の `reopening_the_two_slot_archive_reads_the_latest_confirmed_activity` はファイルを使う Host fixture を開き直し、最新の確定世代と Activity を照合（[固定 Ubuntu Host、成功](https://github.com/Roy-To/NagiOS/actions/runs/51971795537)） | Linux 製品の Activity が再起動後も残ることを確かめる |
| M18.04 | ある | `user/nagi-history/src/activity.rs` の `redacts_sensitive_metadata_and_never_copies_payload_bytes`、`crates/nagi-wayback/src/tests.rs` の `sensitive_metadata_cannot_store_raw_values_and_payload_state_is_explicit`（実行: CI、手元） | なし（Host のみ） |
| M18.05 | 一部 | `checkpoint_record_references_backend_state_and_queries_by_workspace_time_and_object` | 実際の提供者で保存と復元 |
| M18.06 | 一部 | `interrupted_in_place_restore_recovers_the_pre_attempt_workspace` | 実際の提供者での確認 |
| M18.07 | 一部 | `mock_restore_success_updates_state_and_records_restore_activity`（模擬） | 実際の復元で Activity を記録する |
| M18.08 | ある | `irreversible_unknown_failed_and_conditional_actions_do_not_offer_unsafe_undo`（実行: CI） | なし（Host のみ） |

### M19 Search / Index / Workspace

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M19.01 | 一部 | `crates/nagi-search-core` の `exact_prefix_substring_and_utf8_title_search_have_stable_order_and_rationale` | target で AI なしの完全一致検索を確かめる |
| M19.02 | 一部 | `notes_search_policy_filters_before_candidate_text_is_returned`、`files_search_respects_the_service_capability_authorizer` | 存在そのものが漏れないことを target で確かめる |
| M19.03 | 一部 | `files_rename_trash_and_restore_replace_search_candidates`、`notes_update_and_delete_replace_search_candidates` | target での差分更新 |
| M19.04 | 一部 | `activity_and_checkpoint_results_keep_distinct_canonical_identity` | 時間で絞る照会の試験 |
| M19.05 | 一部 | `apps/nagi-files` の `workspace_action_adds_a_reference_without_moving_the_file` | 検索基盤の Workspace として target で確かめる |
| M19.06 | ある（Host のみ） | `user/nagi-search` の `basic_lexical_search_works_when_the_semantic_provider_is_disabled` が、埋め込み provider の Unavailable と lexical 検索の成功を同じ試験で確かめる（#1181。実行: L） | なし（Host のみ） |
| M19.07 | 一部 | `user/nagi-search/tests/backend_recovery.rs`、`failed_snapshot_write_keeps_previous_in_memory_and_durable_state` | target で再起動後も残ることを確かめる |

### M20 Context / App Session / Surface

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M20.01 | ある（Host のみ） | `crates/nagi-app-context-contract` の共通 `ContextSession` が明示的な publish・checkpoint・論理 session の再開を持ち、`context.rs` 2/2 が固定する。`apps/nagi-files/tests/context_handoff.rs` は Files の選択状態を `ContextPublisher` 経由で publish する（1/1、実行: H） | なし（Host のみ） |
| M20.02 | 一部（推測） | `services/nagi-ai/src/browser_context.rs` の `summarize_uses_public_api_and_keeps_logical_context_and_page_untrusted`（Albert の公開 API だけを通してページを受け取る） | 中核がほかのアプリのメモリも読まないことの確認 |
| M20.03 | 一部 | #1275 の `restart_restores_the_logical_session_without_restoring_live_context` は別 Host プロセスで論理 Session ID を復元し、再開直後に旧 Context が戻らず、旧実行からの publish が拒否されることを確認（[固定 Ubuntu Host、1/1](https://github.com/Roy-To/NagiOS/actions/runs/51969392405)） | Linux 製品の永続化経路で、対象アプリのプロセス再起動後に同じ論理 Session を再開できるか確認する |
| M20.04 | ある（Host のみ） | `crates/nagi-app-context-contract/tests/context.rs` の `acquisition_rechecks_permissions_and_discloses_only_requested_fields` が取得ごとの権限再確認、要求 field だけの開示、拒否、detach 後の拒否を確かめ（2/2）、Files handoff が owner mapping と新しい Read grant を要求する（1/1）。実行: H | なし（Host のみ） |
| M20.05 | 一部 | `crates/nagi-desktop-surface-contract`（24 件、CI で通過） | 将来の機器の種類を契約に埋め込まないことの確認 |

### M21 SDK / アプリの生態系

この項目は段階6（条件付き）です。`sdk` は別の担当で、#246 は別の PR です。

[試験専用 Draft #1232](https://github.com/Roy-To/NagiOS/pull/1232) の
固定 `40fa3cf2` で、[Ubuntu Host の専用ジョブ](https://github.com/Roy-To/NagiOS/actions/runs/51908386551/job/160487735109)
が成功しました。M21.01〜.03 の補足根拠です。Draft の試験は
`main` の判定・集計とは分けて扱います。

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M21.01 | 一部 | `samples/hello-nagi`。#1232 の Ubuntu Host では checkout 外の新規 Cargo プロジェクトが公開 Rust SDK だけを依存先としてネイティブの見本をビルドした | main に取り込まれた手順で、同じ外部ビルドを確認する |
| M21.02 | ない | #1232 の Ubuntu Host で SDK 型の検証、インストーラによる一時ストアへの導入、再オープン後の一覧、導入済みバイナリの別プロセス起動と終了出力を確認。製品の署名つき起動経路の実行記録はない | Linux 製品の経路で検証・導入・起動を確認する |
| M21.03 | ない（推測） | #1232 の Ubuntu Host で、起動中の見本アプリのセッションに対し、宣言と同意がある権限は許可、未宣言の権限は拒否、終了後は旧セッションの許可が失効すると `LaunchRegistry` が判断することを確認 | 製品で見本アプリが受け取る実効権限を確認する。Draft は Host の判定契約を対象とし、OS の隔離や権限の実行を構成しない |
| M21.04 | ある | `sdk/rust` の `manifest_contract_rejects_incompatible_sdk_major_version`（実行: CI） | なし |
| M21.05 | 一部 | `error_envelope_roundtrips_stable_code_and_localization_key`。固定 `f6880c81` の macOS Host で `sdk/tests/check_application.py` が生成3ファイルのバイト一致、C クライアント実行、Rust のサービス／操作 ID と画面種別の対照2/2を確認 | 生成バインディングで IPC エラーなどの契約 fixture を往復させる |
| M21.06 | ない | [#1234 の固定 Ubuntu Host](https://github.com/Roy-To/NagiOS/actions/runs/51911337641/job/160497092736)（`1579e2b6`）で、見本が intent の未宣言を拒否し、明示した宣言で受理し、異なる版を拒否することを確認。未取込 Draft の補足根拠 | main に段階的な見本を用意し、製品の IPC と intent 配送を確認する |

### M22 一人称アプリの共通枠組み

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M22.01 | 一部 | `tests/first-party-integration`（Files・Notes・Search・Activity・Wayback） | 重複したローカル型が残っていないかの点検 |
| M22.02 | ある | `tests/first-party-integration`（35 件）（実行: HS） | なし |
| M22.03 | 一部 | 起動試験 `tools/linux-boot/run_main_audit_checks.py` で、Notes・Calendar・Files の入力が実際の Data（ext4）に保存されたことを読み戻して確かめた（B1） | Home・Search・Activity・Wayback のアダプタは起動イメージにない |
| M22.04 | 一部 | `notes_feed_search_activity_and_wayback_with_canonical_ids`、`open_follows_the_file_identity_after_a_rename` | target で ID の一致を通しで確かめる |
| M22.05 | 一部 | `agent_files_mutation_fails_closed_without_delegation_provenance`、`apps/nagi-settings` の `product_identity_is_fixed_and_manifest_has_no_broad_grants` | 全一人称アプリの隠し権限の点検 |

### M23 Files 0.2

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M23.01 | 一部 | `apps/nagi-files`（Host）。起動試験では、作成（フォルダ、B1）と、edits の場面の名前の変更・ごみ箱へ移す・復元（B2）を、Data から読み戻して target で確かめた | 複製・移動・完全削除を target で確かめる（複製は #1109 で製品の画面に出たが、起動試験にはない） |
| M23.02 | ある | `permanent_delete_requires_a_bound_one_use_confirmation`、`sandbox_permanent_delete_requires_confirmation_and_removes_trash_data`（実行: CI） | なし（Host のみ） |
| M23.03 | 一部 | `memory_copy_move_and_rename_preserve_expected_identity` | target での確認 |
| M23.04 | ある（Host のみ） | `apps/nagi-files/tests/context_handoff.rs` の `files_selection_requires_owner_mapping_and_a_fresh_context_read_grant` が、mapped resource だけを publish し、unmapped を拒否し、再起動後の stale execution を拒否し、新しい grant で再取得できることを1/1で確かめる（実行: H） | なし（Host のみ） |
| M23.05 | ある | `workspace_action_adds_a_reference_without_moving_the_file`（実行: CI） | なし（Host のみ） |
| M23.06 | 一部 | `search_filters_inaccessible_resources_and_keeps_metadata_only_results` | target での確認 |
| M23.07 | 一部 | `activity_and_wayback_hooks_receive_transaction_and_truthful_reversibility`、`agent_mutation_fails_closed_when_activity_is_unavailable` | target での確認 |
| M23.08 | 一部 | `checkpoint_failure_is_visible_and_does_not_fake_checkpoint_success`、`files_read_authorized_rename_captures_a_real_wayback_snapshot` | target での確認 |

### M24 Notes 0.2

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M24.01 | ある | 起動試験 `tools/linux-boot/run_main_audit_checks.py`：作成・保存・閉じる・開き直す・再起動後に本文を書き換えて保存・もう一度再起動して開く。画面の一致に加え、Data の最新の版に題名と書き換えた本文があることを英語と日本語で確かめた（B1）。Host では `creates_edits_saves_closes_and_reopens_with_stable_identities`。長時間の試験では、同じ Data で 30 回起動し、前の回までのメモが本文まで残ることを確かめた（B3）（実行: B1、B3、CI） | なし（QEMU の起動イメージ。PID 1 は開発用の設定付き、5章） |
| M24.02 | 一部 | `failed_save_keeps_dirty_content_and_retry_persists_it`、`close_failure_keeps_document_open_and_dirty_until_retry_succeeds`。起動試験の data-full（B2）で、Data がいっぱいのときに保存したメモが「全部あるか、まったくないか」になることだけを target で確かめた | target での自動保存の障害試験（変更が残ること、成功と表示しないこと）。空きを戻した後に保存できない件は #1119 |
| M24.03 | 一部 | `host_backend_never_overwrites_a_revision_written_by_another_store_instance`。起動試験 `tools/linux-boot/run_main_audit_checks.py` は、Data の版の番号が古い順に並び、最新の版に書き換えがあることを確かめた（B1） | 古い版の中身が変わらないことを target で確かめる |
| M24.04 | 一部 | `revision_restore_is_reversible_and_restore_as_copy_gets_new_object_ids` | target での確認 |
| M24.05 | 一部 | `notes_search_policy_filters_before_candidate_text_is_returned` | target での確認 |
| M24.06 | ある（Host のみ） | `tests/first-party-integration` の `one_notes_edit_batch_is_grouped_in_one_shared_activity_transaction` が、題名と本文の保存を1件の flush にまとめ、3つの Activity 記録が同じ transaction になり、次の flush は別 transaction になることを確かめる（#1182。実行: L） | なし（Host のみ） |
| M24.07 | 一部 | `albert_page_and_selection_reference_survives_host_persistence` に加え、`albert_reference_roundtrips_through_public_action_and_fresh_host_view` が、Albert の page/selection を公開 Action で Notes に追加し、保存器を開き直して同じ ID と参照を読む（#1188） | target で別アプリからの参照を往復させる |

### M25 Activity と Wayback のアプリ

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M25.01 | ある（Host のみ） | `user/nagi-history` の `activity_view_distinguishes_the_four_required_actor_kinds` が、USER / AGENT / AUTOMATION / SYSTEM に英語・日本語の異なる表示を与える（#1182。実行: L） | なし（Host のみ） |
| M25.02 | 一部 | `failed_files_operation_is_recorded_as_failure_without_success_wording` | target のアプリでの確認 |
| M25.03 | ない | target で Activity から資源を開いた記録がない | target での確認 |
| M25.04 | 一部 | `confirmed_conditional_undo_forwards_each_declared_inverse_exactly_once` | target のアプリでの確認 |
| M25.05 | 一部 | `action_affordances_never_offer_undo_for_failed_or_irreversible_events` | target のアプリでの確認 |
| M25.06 | 一部 | Wayback の復元試験（Host） | target で文書を復元する |
| M25.07 | 一部 | `fully_pinned_store_blocks_recovery_but_still_allows_restore_as_copy` | target での確認 |
| M25.08 | 一部 | `checkpoint_timeline_shows_pins_scope_and_time`、`fully_pinned_store_blocks_recovery_but_still_allows_restore_as_copy` | 掃除のあとも固定が残ることを target で確かめる |
| M25.09 | 一部 | `detail_and_checkpoint_views_fail_closed_on_visibility_policy`、`user/nagi-history/src/activity.rs` の `redacts_sensitive_metadata_and_never_copies_payload_bytes` | target のアプリの表示で秘密の中身が出ないことを確かめる |

### M26 Home と Search のアプリ

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M26.01 | 一部 | `user/nagi-home-search` の `first_party_apps_are_data_driven_and_unavailable_apps_are_not_fake_ready`、`a_source_that_cannot_be_read_takes_only_its_own_apps_away`（#1075） | 実際の登録簿（M12）から一覧を作る |
| M26.02 | ある | `coming_soon_app_is_not_launchable`、`enter_starts_exactly_the_apps_the_registry_and_the_permissions_allow`（実行: HS） | なし（Host のみ） |
| M26.03 | 一部 | `one_query_finds_a_file_and_a_note_and_opens_the_selected_one` | target で実際の提供者を照会する |
| M26.04 | 一部 | `home_drops_workspace_and_continuation_metadata_without_visibility_rights` | target での確認 |
| M26.05 | ある | `a_slow_older_search_does_not_replace_the_newer_rows`（実行: HS） | なし（Host のみ） |
| M26.06 | ある（Host のみ） | `user/nagi-home-search` の `home_lexical_search_works_when_the_ai_provider_is_disabled` が、AI provider の Unavailable を問題として記録しつつ、Home の字句検索結果を返す。基盤側の同じ対照は M19.06（#1181。実行: L） | なし（Host のみ） |
| M26.07 | 一部 | `file_and_note_fixtures_return_typed_open_object_actions`、`an_action_for_another_app_is_refused` | target の UI で型付きの Action を使う |

### M27 Albert / Terminal / 中核体験

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M27.01 | ない | 現在の Linux target で実際の HTTPS サイトを描画した記録がない（旧ゲスト経路は引き継がない） | Servo を固定し、Linux で実サイトを描画する |
| M27.02 | 一部 | `user/nagi-albert/src/assistant_context.rs` の `a_page_that_changes_while_it_is_read_is_not_shared`、`sign_in_details_in_the_address_are_not_shared`（#1033） | target での確認 |
| M27.03 | 一部 | #1089 のブックマーク製品実装と `bookmarking_a_page_again_after_a_restart_keeps_every_bookmark`、`a_page_that_cannot_be_stored_does_not_spoil_the_saved_session` | target での確認 |
| M27.04 | 一部 | `user/nagi-notes` の `albert_page_and_selection_reference_survives_host_persistence` | target で公開契約を通して受け渡す |
| M27.05 | 一部 | `user/nagi-terminal`：解析とコマンド表（#1071）、作業領域のコマンド（#1100・#1101）、画面とキー入力（#1104・#1114・#1115）、`/data` を作業領域として開く（#1138）、起動直後に自分で seccomp を足して `execve`・`execveat`・`memfd_create` を拒む（#1139、`tests/self_restrict.rs`）。80 件が TM で通過。外部プログラムを動かさない作り | [起動の設計書](../architecture/terminal-0.2-launch-design.md)の P3〜P7（保存領域の種類と片付け、PID 1 からの起動、タイル、パッケージとイメージ、起動試験）。P3〜P6 は別の担当で、署名とイメージは 12/26 より後。権限の境界を越えないことの target 試験 |
| M27.06 | ない（推測） | Linux 0.1 にブラウザは含まれない | 対応表の案（振る舞いの等価 fixture）で代替を合意する |

### M28 全体統合 / 安全 / 負荷 / アクセシビリティ

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M28.01 | ない | 基準負荷での試験がない | 基準負荷（4 vCPU / 8 GiB）での OOM 試験 |
| M28.02 | ない | 基準負荷での試験がない。長時間の試験（B3）は負荷をかけずに開く時間を測っただけで、Notes を開く時間が 30 回で約2倍に伸びた（#1141） | 負荷中の操作性の測定 |
| M28.03 | ない | 同上 | 音声の途切れの測定 |
| M28.04 | ない | 同上 | モデル実行が機械を独占しないことの測定 |
| M28.05 | 一部 | 長時間の試験（B3）で、保存と再起動を 30 回くり返しても、QEMU のメモリ（ホストから見た使用量）の増え方は 1.4% 以下だった（#1141 の表）。この試験は回ごとに QEMU を止めて新しいプロセスで起動し直して測るため、示すのは「Data の中身が増えても、起動ごとのメモリがほとんど増えない」ことだけで、1回の起動の中のメモリやハンドルの漏れの証拠ではない | 1回の長い起動の中でのメモリとハンドルの測定。基準負荷での測定 |
| M28.06 | 一部 | `crates/nagi-capability` の `committed_revoke_and_explicit_deny_survive_failed_checks_and_reload` に加え、`committed_revoke_and_explicit_deny_survive_a_fresh_host_process` が、revoke と明示 deny を別の Host プロセスへ書き渡して復元後も拒否することを確かめる（#1188。実行: L） | 再起動をまたいだ拒否を target で確かめる |
| M28.07 | ない | 同上 | 1サービスのクラッシュで他が壊れないことの注入試験 |
| M28.08 | 一部 | 起動試験 `tools/linux-boot/run_main_audit_checks.py`：同じ Data で3回起動し、保存した文字が残ることを Data から読み戻して確かめた（B1）。長時間の試験で同じ Data を 30 回起動しても前の回までの内容が残った（B3）。power-cut の場面で、電源断の後も前に保存した内容が残った（B2）。#1189 の Files 保存障害試験4件は、tag 索引の同期、trash 移動前後、二重 trash の再開後の整合を Host で確かめる（実行: L） | サービス単体の再起動をまたいだ確認。Data の空きが 0 になると起動できなくなり、保存した内容を開けなくなる（#1119、v0.1.1 でも起きる） |
| M28.09 | 一部（推測） | 部品単位では `tests/writer-core/acceptance.rs` の `h01_create_insert_move_delete_and_read_without_ai`、`tests/m24-embedding/contract.rs` の `missing_model_is_reported_as_unavailable`。中核アプリをモデルなしで通した記録はない | AI なしでの通し試験（target） |
| M28.10 | 一部 | 起動試験 `tools/linux-boot/run_main_audit_checks.py` は Notes・Calendar・Files をキーボードだけで操作し、入力が Data に保存されたことまで確かめた（B1）。Settings は画面を撮るだけで、合否には入っていない。Host では Settings のキーボード試験、`user/nagi-ui` | Home・Search・Terminal など起動イメージにない中核アプリと、Settings の操作結果を target で確かめる |
| M28.11 | ある | 起動試験 `tools/linux-boot/run_main_audit_checks.py`（B1）と、毎日の起動試験の登録から再起動して読み戻す流れ（B2）が、英語と日本語の両方で通った（実行: B1、B2） | なし（簡易試験の範囲。基準負荷での統合試験は M28 のほかの項目。PID 1 は開発用の設定付き、5章） |
| M28.12 | 一部 | 起動試験 `tools/linux-boot/run_main_audit_checks.py` の `result.json` に、ソースのコミットと起動イメージの各ファイルのハッシュを記録（B1） | 基準負荷での統合結果を固定のビルド指紋に結びつける |

### M29 リリースの仕上げ / 文書 / 参照機器

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M29.01 | 一部 | `release-kernel-provenance.yml`、`tools/nagi-release/verify_draft_provenance.py` | クリーンな checkout から 0.2 のビルドを再現する |
| M29.02 | ある | [Package と SDK の契約版表](PACKAGE_SDK_CONTRACT_VERSIONS.md) に独立した公開契約18件の版と互換条件を記載。固定 `01f33d32` の版表・来歴の Host 検査30件成功 | なし（文書） |
| M29.03 | ある | [0.2 の参照環境と既知の制限](REFERENCE_ENVIRONMENTS_AND_LIMITATIONS.md) に既存の開発結果と、正式受入に必要な追加証拠を記載（#1401） | なし（文書） |
| M29.04 | 一部 | `tools/legal`（M03） | リリース用の SBOM / NOTICE 候補を作る |
| M29.05 | ない | `docs/0.2/SECURITY_AUTHORITY_DISPOSITIONS.md` が未解決事項を `OPEN; release-blocking` として列挙し、AUTH・APP・NOTIFY・CONTRACT・KERNEL・RELEASE などの未解決項目が残る。`test_security_authority_dispositions.py` 1/1（実行: H）は文書と項目の整合を確かめるが、未解決のリリース阻害欠陥は解消していない | 安全と権限の欠陥を解消し、未解決がないことを記録する |
| M29.06 | 一部（推測） | 方針は対応表と M00 の承認文書 | 幅広い機器対応を前提にしていないことの確認 |
| M29.07 | 一部 | [0.2 の仮想参照機と実機の計画](REFERENCE_ENVIRONMENTS_AND_LIMITATIONS.md)。B4 は同じ QEMU 構成の英日・両入力で操作60件と、初回・同一 Data 再起動の System/Data 媒体8件を確認 | 別構成や選定した実機で、同じ上位サービスの契約とデータ読戻しを比較する |

### M30 Nagi OS 0.2 のリリース

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M30.01 | ない | M00〜M29 の必須ゲートが揃っていない | 必須ゲートの PASS |
| M30.02 | ない | 0.2 のリリースのコミットがない | リリースのコミットを固定する |
| M30.03 | ない | 0.2 の QEMU 受入がない（0.1.1 のスモークのみ） | リリースの QEMU 受入 |
| M30.04 | 一部 | 0.1 の `SHA256SUMS` と `verification.json` の仕組み | 0.2 の成果物で同じ確認 |
| M30.05 | ない | 同上 | クリーン環境での再現 |
| M30.06 | ない | 同上 | 0.2 の一人称中核アプリの受入 |
| M30.07 | ない | 同上 | 文書を実際の機能に合わせる |
| M30.08 | 一部 | `ROADMAP.md`、`docs/Nagi_OS_0.3_Architecture_Roadmap.md` | 0.3 の予定を 0.2 の機能と書いていないかの点検 |

## 5. 起動試験で確かめた項目（2026-12-24 に見直し）

起動試験は次の3つのワークフローです。どれも `tools/linux-boot/build_main_image.py` が試験用の使い捨ての鍵で起動イメージを作り、QEMU（TCG、4 vCPU、8 GiB、640×480）で動かし、最後に Data（ext4）を読んで、保存された文字が打った文字と同じかを確かめます。

- `qemu-main-audit-checks.yml`（手動、#1121）＝ B1。同じ Data で3回起動し、2回目の起動の後にメモの本文を書き換えます。合格には画面の一致に加えて、メモの題名・最新の版の書き換えた本文・予定の名前・フォルダの名前・選んだ言語が Data にあることが要ります。12/24 に `main` の 7ba7d76 で動かし、英語・日本語とも合格でした。
- `qemu-main-boot.yml`（毎日と手動、#1099・#1112・#1120・#1125・#1148）＝ B2。登録・各アプリ・Sign out・再起動して読み戻す流れと、次の場面です。edits（パスワードを間違えた後に正しく入れる、Notes・Calendar・Files の編集・削除・復元）、power-cut（保存の直後に電源を切る）、data-full と data-full-start（Data の空きをなくす）、fast-typing（毎秒約14文字と約32文字で打つ）。12/24 に `main` の 7ba7d76 で動かしました。流れ・edits・power-cut は英語・日本語とも合格でした。data-full と data-full-start は #1119 の既知の失敗、fast-typing は毎秒約32文字でメモの本文が一致しない #1128 の既知の失敗だけで、ほかの確認（毎秒約14文字の一致を含む）はすべて通りました。
- `qemu-main-longrun.yml`（手動、#1126）＝ B3。保存と再起動を各言語 30 回くり返し、入力の上限と、開く時間とメモリを記録します。794190c の実行は合格でしたが、Notes を開く時間が 30 回で約2倍に伸びました（#1141）。12/24 14:02 JST に 7ba7d76 で始めた実行の結果は、この版には入れていません。

試験は通っても、次の既知の失敗を警告として出しています（`tools/linux-boot/run_main_image_scenarios.py` の `KNOWN_FAILURES`）。

- data-full・data-full-start: Data の空きが 0 になると起動せず、空きを戻しても起動しない（#1119）。
- fast-typing: 毎秒約32文字では、保存された文字が打った文字と一致しない回がある（#1128。Issue は閉じたが、試験では既知の失敗として残している）。毎秒約14文字では一致する。

限界:

- **PID 1 は開発用の設定（`linux_dev_ws10`・`linux_dev_notes_performance`・`linux_dev_system_mount` など）を付けて作られます。** 製品版と同じ PID 1 での確認ではありません。カーネルは公開済みの v0.1.1 のものです。
- QEMU での結果で、実機での確認ではありません。これは 0.2 の正式な受入の合格ではありません。
- Terminal・Home・Search・Activity・Wayback は起動イメージになく、起動試験では確かめていません。
- #1121 のレビューの軽微な指摘（3回目の起動の画面比較が書き換えの有無を見ていない、フォルダの確認が種類と場所を見ていない）は、#1121 の時点で残っていました。どちらも合格は Data の確認で決まるため、判定には響きません。

## 6. この点検の限界

- テスト名と中身の一部から判定しました。試験が項目の条件をすべて満たしているかは、一つずつ深くは読んでいません。
- 「ない」は「今回の探し方では見つからなかった」という意味です。別の名前で実装がある可能性があります。独立レビューの指摘を受け、`tests/<名前>/` の下にあって `#[path]` で各クレートに取り込まれている試験も含め、リポジトリ全体の関数名から「推測」の項目を探し直しました。
- 開いている PR（12/26 の時点では診断 #1180、Home の配布経路 #1170、取得再試行 #1190、ローカル AI の設計 #1177 など）の中身は判定に入れていません。
- 12/26 の見直しでは、12/24 以降に `main` へ入った差分のうち、点検表の項目に当たるものだけを読み直しました。判定を上げた8項目は固定 `main` の焦点試験 L を通しています。それ以外の「一部」「ない」は 12/24 の判定と根拠を保っています。
- 対応表自体が REVIEW NOTE / PROVISIONAL です。対応表が変われば判定も変わります。
