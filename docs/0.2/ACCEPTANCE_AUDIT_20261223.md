# 0.2 受入対応表の全体点検（2026-12-23、12-24・12-26・12-29 に見直し。2027-01-02 は M02.05・M09.05 を追補）

状態: 点検メモ。マイルストーンの PASS を決めるものではありません。

## 1. この文書について

[Linux 0.2 受入対応表](../Nagi_OS_0.2_Linux_Acceptance_Crosswalk.md)の M00〜M30 の受入項目（`Mxx.nn`）を、1項目ずつ今の `main` と照合しました。

- 照合した `main`: `8062f7aaa8790d42491d3fea7590b54c87d2162d`（2026-12-26）。最初は 12/23 に `81913fcb398cb49edbba2b96d6e4e9ad1324e52d`、12/24 に `7ba7d76ba237c1bbb790e38521fef9753277b993`、12/26 に `1c31c59a32b98e365114119d5f58a8b5dcb9afdb` で照合しました。12/26 には #1219 の点検表を起点に、`1c31c59` 以降に `main` へ入った PR（#1201〜#1266）のうち、点検表の項目に当たる差分を見直しました。
- 12/27 の追補: `f6880c81a7bde18a89085cd5ce1ab73e70c07f5e` で #1275 と #1279 の取込みを確認し、M20.03 と M18.03 に固定 Host 実行を追加しました。
- 12/29 の追補: `40f28ca704aa26b70223e757a90b4c571cb90488` で M07.01 と M07.04 の Host 実行を照合しました。 `3363b5fff99b07254593fcb83d0dc44779566a19` で M14.08 の固定開発ゲスト実行を確認しました。
- 照合の方法: 実装とテストのファイルを読み、テスト名と中身から各項目に当たる試験を探しました。対応表が挙げる根拠リンクは、すべて `main` に存在しました。「ある」の根拠は、項目ごとに試験を実行した時点の版と結果（2章）、または承認の文書（M00.04）までたどりました。
- `docs/implementation_status.md` はリポジトリの現在地を確認するために参照しましたが、受入判定の根拠には使っていません。各判定の根拠は4章の各行に示します。

### 判定の意味

| 判定 | 意味 |
| --- | --- |
| ある | その項目が求める範囲を満たす根拠がある。試験が必要な項目は、対象の実装と実行記録を照合した。M00.04 は承認の文書で確かめた。 |
| 一部 | 実装か試験の一部だけがある。多くは「Host の試験はあるが、項目が求める Linux 実機（target）での確認がない」。 |
| ない | 実装も試験も見つからない。 |
| 推測 | 判定に自信がない。読んだ範囲での見立てで、確認が要る。 |

「対象外」は決定で 0.2 の受入範囲から外れた項目です。「ある」の件数には含めません。

「試験ファイルがある」と「試験を実行して通った」は分けて書きます。「ある」の行には、根拠の試験と実行記録（2章の記号、例: [CI]）か、承認の文書（M00.04）を書きます。「一部」「ない」の行の「根拠」は試験ファイルの場所を示すもので、実行の記号がない限り、実行して通ったことを意味しません。

### 前提として押さえておくこと

- [M00 の開始承認](M00_WORKSTREAM_CHECKPOINTS.md)では、通知（M14）、SDK（M21）、0.2 のアプリ更新、音声、Writer/Sheets/Slides は「段階6」で、段階2〜4のあとに要否を決める条件付きです。必須範囲は段階0〜5と7です。
- 2026-12-23 に、Terminal（M27.05）を 0.2 の必須に入れる決定がありました（[DEC-130](../product-decisions/DEC-130-terminal-0.2-scope.md)、設計書は `docs/architecture/terminal-0.2-design.md`）。12/24 の `main` の `user/nagi-terminal` には、設計書7章の1（解析・コマンド表・スクロールバック）・2（作業領域のコマンド）・4a（画面とキー入力の層、製品の実行ファイル）と、[起動の設計書](../architecture/terminal-0.2-launch-design.md)の P1（`/data` を作業領域として開く、#1138）・P2（起動直後に自分で seccomp を足す、#1139）までが入っています。PID 1 から起動する部分（P3〜P7）はまだで、起動イメージに Terminal は入っていません。
- 公開済みの Linux 0.1 は v0.1.0 と v0.1.1（どちらも prerelease）です。v0.1.1 の `acceptance.json` は、起動から登録・ログイン・デスクトップ・Notes・Calendar・Files・Settings・ログアウトまでを1台のゲストで通したと記録しています。日本語表示はこの候補で再試験していない（`NOT_RETESTED_ON_THIS_CANDIDATE`）と記録しています。
- リポジトリにある `m13`〜`m25` などの名前（例: `user/nagi-init/src/m20_granite.rs`）は 0.1 時代の番号で、0.2 の M 番号とは一致しません。

## 2. 根拠にした実行（2026-12-24・12-26・12-28・12-29 に見直し）

4章で引用する実行記録を、実行時の版と対象範囲とともに示します。各行の記号は下の表を参照します。M00.04 の根拠は承認の文書です。M03.01 のリポジトリ全体の `tools/legal check --root .` は、12/24 に `7ba7d76` で手元実行しました。CI の `tools/legal` 試験は fixture が対象です。

| 記号 | 実行 | コミット | 結果 | 主な中身 |
| --- | --- | --- | --- | --- |
| CI | [Nagi CI の ubuntu-host](https://github.com/Roy-To/NagiOS/actions/runs/51514099566/job/159202271785) | 7ba7d76 | 成功 | workspace 全体（`tools/nagi-cli`・`crates/nagi-i18n`・`crates/nagi-job-scheduler`・`user/nagi-history`・`user/nagi-ui` など）、`tools/legal`（32 件）、`tools/nagi-installer`（36 件）、`apps/nagi-files`、`user/nagi-notes`、`crates/nagi-search-core`、`crates/nagi-desktop-surface-contract`（24 件）、`./nagi dev verify`（登録 32 件、状態ファイル 25 件） |
| CI2 | [Nagi CI の ubuntu-host](https://github.com/Roy-To/NagiOS/actions/runs/53149492526/job/164585260726) と [windows-launcher](https://github.com/Roy-To/NagiOS/actions/runs/53149492526/job/164585260650) | 472e02f0 | 成功 | fingerprint unit / CLI tests と `dev verify`（Ubuntu: 登録32件・state 25件）。Windows launcher の registered-state verification も成功。M02.05 の追補のみ |
| ID | [Identity Session](https://github.com/Roy-To/NagiOS/actions/runs/51216002640) | 41c98df | 成功 | `crates/nagi-identity-session`（`tests/identity-session` を含む）。この後 `main` までこのクレートは変わっていない |
| NT | [Notification core](https://github.com/Roy-To/NagiOS/actions/runs/51264300145) | 84a47ae | 成功 | `crates/nagi-notification-core` の 63 件（#1072 の 12 件、#1083 の 3 件を含む）。この後 `main` まで変わっていない |
| HS | [Home Search host contracts](https://github.com/Roy-To/NagiOS/actions/runs/51514099667) | 7ba7d76 | 成功 | `user/nagi-home-search`（133 件）、`tests/first-party-integration`（35 件） |
| UI | [Home Search host contracts](https://github.com/Roy-To/NagiOS/actions/runs/52410406194) と [Nagi CI の ubuntu-host](https://github.com/Roy-To/NagiOS/actions/runs/52410406147/job/162121472098) | 40f28ca7 | 成功 | Desktop と Files の共通焦点枠、Files の選択移動、Home と Search の代表部品のアクセシビリティ情報 |
| TM | [Terminal host tests](https://github.com/Roy-To/NagiOS/actions/runs/51494416601) | dfccb44 | 成功 | `user/nagi-terminal` の 80 件（`tests/self_restrict.rs` の seccomp の試験を含む）。この後 `main` まで変わっていない |
| 手元 | この点検で実行（Linux x86_64、`nightly-2025-08-01`） | 7ba7d76 | 成功 | 下の注1。この実行当時は CI では走っていなかったクレートで、実行のリンクはない |
| L | 2026-12-26 の焦点試験（aarch64 macOS Host、`nightly-2025-08-01`） | 1c31c59 | 成功 | 下の注2。注2に挙げる焦点試験を実行し、対応する項目で Host の結果を根拠にした |
| H | 2026-12-26 の焦点試験（Linux x86_64 Host、`nightly-2025-08-01`） | 8062f7aa | 成功（2件 skip） | 下の注3。注3に挙げる焦点試験を実行し、対応する項目で Host の結果を根拠にした |
| B1 | [起動試験 audit checks](https://github.com/Roy-To/NagiOS/actions/runs/51514918140) | 7ba7d76 | 成功（英語・日本語） | `tools/linux-boot/run_main_audit_checks.py`（英語・日本語）。5章 |
| B2 | [起動試験 boot check](https://github.com/Roy-To/NagiOS/actions/runs/51515142474) | 7ba7d76 | 成功（既知の失敗だけ。5章） | `run_main_image_flow.py`（英語・日本語）と `run_main_image_scenarios.py` の edits・power-cut・data-full・data-full-start・fast-typing。5章 |
| B3 | [長時間の試験](https://github.com/Roy-To/NagiOS/actions/runs/51453325655) | 794190c | 成功 | `run_main_image_longrun.py`。保存と再起動を各言語 30 回と、入力の上限。5章 |
| B4 | [固定開発ゲスト試験](https://github.com/Roy-To/NagiOS/actions/runs/52162854085)（attempt 1） | 493933c6 | 成功（英語・日本語） | [完了票](https://github.com/Roy-To/NagiOS/actions/runs/52162854085/artifacts/17997861548)。両入力で初回と同一 Data 再起動の媒体・Identity 開始と準備完了を各8件確認。署名済み組込み6件を8回読戻し、初回 index の中断残骸が消えたことを確認。`release_accepted=false` |
| B5 | [固定 Home 通知表示試験](https://github.com/Roy-To/NagiOS/actions/runs/52415548372)（attempt 1） | 3363b5ff | 成功（英日・キー／ポインター） | [完了票](https://github.com/Roy-To/NagiOS/actions/runs/52415548372/artifacts/18101123245)。Home 通知表示4/4、同じ Data での設定読戻し4/4、System/Data のみ8/8、5アプリ入力60/60。 `release_accepted=false` |

- 注1（手元、12/24）: `crates/nagi-capability`（37 件）、`crates/nagi-init-service-call`（41 件）、`crates/nagi-wayback`（30 件）、`tools/provenance-sbom-contract`（15 件）、`crates/nagi-nipc-v1-stream`（6 件）、`crates/nagi-peer-authenticated-connection`（12 件）を `cargo test` で、`tools/linux-boot/test_boot_acceptance.py`（36 件）を `unittest` で実行し、すべて通りました。`tools/legal` の `check --root .` もリポジトリ全体で構造の誤り 0 件でした。このうち6クレートは、12/26 に追加された `.github/workflows/standalone-crates-host.yml` が PR と main への push で実行します。12/26 時点で、その経路に当たる最新の成功実行は [#1190 の 51886021733](https://github.com/Roy-To/NagiOS/actions/runs/51886021733)（`b333b5e2`、6ジョブすべて成功）で、その後の `main` まで6クレートと workflow の内容は変わっていません。`test_boot_acceptance.py` とリポジトリ全体への `tools/legal check` は、まだ CI の実行対象ではありません。
- 注2（L）: 固定 `main` で、workspace の `nagi-action-ipc` 4/4、`nagi-history` 89/89、`nagi-search` 70/70（既存の性能参考試験1件 ignored）、`nagi-home-search` 135/135、`nagi-settings-watch-contract` 2/2、`nagi-pkg` の公開契約試験1/1、`nagi-package` の配布 manifest 試験1/1、`nagi-files` の保存障害4/4と危険度不明1/1、`nagi-notification-core` の M14.05 5/5、`nagi-capability` の別 Host process 1/1、`nagi-first-party-integration` 37/37・M17 共有モデル1/1・M25/M26 3/3を実行し、すべて通りました。最初の共有 target 試行は古い x86_64 成果物を拾ってリンカー停止したため、判定には点検専用 target で固定 toolchain を明示した再実行だけを使っています。
- 注3（H）: 固定 `main` 8062f7aa の Linux x86_64 Host で、`test_main_image_evidence.py` 4/4、`test_pinned_candidate_receipt.py` 3/3、`test_kernel_policy_boundary.py` 2/2、`test_public_contract.py` 6/6、`test_security_authority_dispositions.py` 1/1、`test_service_lifecycle_log.py` 2/2、`test_main_image_baseline.py` 6/6、`test_m28_real_ai_evidence.py` 9件（8成功、1 skip）、`test_run_m28_real_ai.py` 22件（21成功、1 skip）、`tools/llama` の `test_measure_granite.py` 4/4、`nagi-pkg` の `manifest_diagnostics` 7/7、`nagi-installer` の `metadata_contract` 14/14、`nagi-notification-core` 64/64、`nagi-files` の `context_handoff` 1/1、`first-party-integration` の `m07_focus_outline` 7/7、`nagi-init-package-provider` の `installed_package_receipt` 3/3、`nagi-app-context-contract` 2/2、`nagi-package` の XAPP 対照 3/3を実行し、失敗はありませんでした。skip は2件です。`test_m28_real_ai_evidence.py` の1件は `e2fsprogs` が無かったためです。`test_run_m28_real_ai.py` の1件は実行要約に理由の記載がありません。
- CI の workspace の試験は、PID 1 の 34 件を Host では飛ばし、同じジョブの別の手順（ディスクを付けない QEMU）で実行しています。
- 起動試験（B1〜B5）は、QEMU（TCG、4 vCPU、8 GiB）で、試験用の使い捨ての鍵で作った起動イメージを使います。PID 1 は開発用の設定付きです（5章）。0.2 の正式な受入の合格ではありません。
- 12/23 の点検で手元で実行した結果（各クレートの件数と、並列実行で不安定だった `fifo_bootstrap_markers_are_rejected_without_blocking`）は、#1084 と #1123 の版のこの章にあります。

## 3. 集計

| 判定 | 項目数 |
| --- | --- |
| ある | 77 |
| 一部 | 107 |
| ない | 18 |
| 対象外 | 1 |
| 合計 | 203 |

「推測」と書いた項目は 8 件で、上の数に含まれます。「ある」のうち 39 件は、項目の文面が target を求めていないと判断し、Host の試験だけで「ある」としたものです（表の「残りの作業」に「なし（Host のみ）」と書いた行）。

12/24 の版から、12/26 の固定 `main` で実行できる Host 上の条件がそろった8項目を「ある」に上げました。M06.05、M17.02、M17.03、M17.05、M19.06、M24.06、M25.01、M26.06です。`1c31c59` 以降の PR では、M05.03、M05.04、M09.04、M12.02、M15.08、M17.04、M20.01、M20.04、M23.04の9項目を追加で「ある」にしました。M11.05は版付き変更通知の単体契約と試験が入ったため「一部」、M12.05は0.1.1の XAPP v1 互換対照はあるが0.1形式からの移行がないため「ない」のままです。AI・Home・Settingsの製品接続、target での再起動、負荷、実機描画を求める行は、Host 試験が増えても「一部」のままです。

12/27 の追補で、別プロセスの Ubuntu Host 証拠がそろった M20.03 を「一部」に更新しました。12/28 の追補で、版表と既知の制限の文書がそろった M29.02 と M29.03 を「ある」に更新しました。12/29 の追補では、代表部品の参照試験とアクセシビリティ情報を確認した M07.01 と M07.04 を「ある」にしました。同日の開発ゲストで確認した M14.08 にも実行記録を追加しました。M11.05 は変更通知の製品側の接続を追記し、M11.06 は共通の保存経路と一部の利用を確認したため「一部」に更新しました。

「ある」の 77 件のうち、M00.04 は承認の文書、M29.02 と M29.03 は 0.2 向けの文書、M29.06 は承認済みの機器対応方針とリリース条件で確認しました。残りの 73 件は、根拠の試験を実行して通った記録があります。そのうち 55 件はリンクのある実行（CI と起動試験）で、18 件（M03.01、12/26 の Host 点検17項目）は固定 `main` の点検実行 L/H または 12/24 の手元実行だけです。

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
| M02.05 | ある | fingerprint implementation と source-owner State は既に main に採用済み。採用 commit `bc7f8384e8` と、別の PR #34 merge commit `b4f42ec9` は区別する。main `472e02f0` の [Nagi CI `53149492526`（CI2）](https://github.com/Roy-To/NagiOS/actions/runs/53149492526) で fingerprint tests と共有登録検証が成功し、Ubuntu `dev verify` は登録32件・state 25件を検証、Windows launcher も state verification 成功。元の `build-provenance/state.json` は採用時の証拠として保持され、旧 BLOCKED は登録前の履歴 | なし（Host のみ）。Host foundation の範囲。release artifact から入力への追跡は M02.06 の残り） |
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
| M06.04 | ある | 起動試験 `tools/linux-boot/run_main_audit_checks.py` を英語と日本語で実行し、`accounts/system-locale.v1` に選んだ言語が保存され、2つのデスクトップの画面が違うことを確かめた（B1）。比べた画面はデスクトップだけで、各アプリの画面は比べていない。ほかに `apps/nagi-settings` の日本語描画の試験。日本語のデスクトップと Notes 本体の名称は #1143 で「メモ」に揃えた。Home/Search の「ノート」は別の表示経路（実行: B1、CI） | なし（QEMU の起動イメージ。PID 1 は開発用の設定付き、5章）。Settings で変えた言語がほかのアプリに伝わることは、まだ確かめていない |
| M06.05 | ある（Host のみ） | 従来の `missing_message_diagnostic_preserves_id_across_display_locales` と SDK の識別子試験に、Home・Search・Notes・Files・Activity を英語と日本語で往復し、内部の app / object / event ID が言語で変わらないことを確かめる `cross_app_internal_ids_remain_locale_neutral` を追加した（#1184。実行: L） | なし（Host のみ） |

### M07 UI デザインシステム

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M07.01 | ある（Host のみ） | Desktop と Files の実描画コードを同じ焦点枠の画素参照に照合。明暗両テーマ、端での切詰めと空矩形、Files で選択を動かした後に古い枠が消えることを確認（実行: UI） | なし（Host のみ）。Linux ゲストの実画面は M07 全体の受入で確認する |
| M07.02 | ある | 起動試験 `tools/linux-boot/run_main_audit_checks.py` は Tab と Enter だけでデスクトップのフォーカスを動かし、各アプリを開く。Tab で次のアプリへ移れたことは、各アプリの入力が Data に保存されたことで確かめた。フォーカスの表示は比べていない（B1）。フォーカスの状態は Host の `focus_cannot_be_assigned_to_disabled_targets` ほか（実行: B1、CI） | なし（QEMU の起動イメージ。PID 1 は開発用の設定付き、5章） |
| M07.03 | 一部 | 固定 `f94fe25a` の Host 9件で Home/Search の字形と狭幅表示、Calendar の日本語長文、Notes の英日ボタンを確認。[B5開発ゲスト完了票](https://github.com/Roy-To/NagiOS/actions/runs/52415548372/artifacts/18101123245)（`3363b5ff`）では、Homeの固定320×200領域で通知の2行を英日・両入力4通りの字形に照合し、Homeを閉じると通知帯が消えることを確認 | 残りの画面・画面幅で表示と操作対象が収まることを製品Linuxで確認する |
| M07.04 | ある（Host のみ） | Home のアプリ項目に role と名前、Search の入力欄に描画と一致する名前・状態があることを、製品と同じ部品の `each_app_has_a_role_a_name_and_its_reason` と `field_metadata_matches_the_drawn_field` で確認（実行: UI） | なし（Host のみ）。Linux ゲストで支援技術に伝わることは M07 全体の受入で確認する |
| M07.05 | 一部 | 共有 `nagi-ui` のフォーカス表示を、Calendar #1333 の予定一覧2件と Notes #1335 の狭幅編集欄1件で固定 `434912cc` の macOS Host にて確認。Settings #1340 の Desktop 経由のフォーカス画素は [固定 Ubuntu Host](https://github.com/Roy-To/NagiOS/actions/runs/52024494027/job/160886503296) の該当試験で確認 | 未点検の部品と Linux の実画面を確認する |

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
| M09.05 | 一部 | `qemu-release-smoke.yml`（x86-64、v0.1.1 の資産）。`qemu-main-boot.yml` は `build_main_image.py` で PID 1 を `--release` ビルドする。`linux_dev_*` cfg 名も指定するが、`nagi-init/build.rs` が非 debug profile で `nagi_release_build` を設定し、開発専用コードは `not(nagi_release_build)` 条件下に限られる。直近の成功 run [53056933272](https://github.com/Roy-To/NagiOS/actions/runs/53056933272) は `fb180bc9` の記録で、照合対象 main `472e02f0` の起動証拠ではない | 照合対象 main `472e02f0` の QEMU 起動結果を確認する。workflow の設定や古い run から現 main の起動成功を推定しない |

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
| M11.05 | 一部 | #1206 の版付き変更契約を、同じ Profile の認可済み保存値を読む `SessionSettings` と `ProfileSettingsWatch` に接続。#1420 は確定済みの変更を保存順に再生し、認可済みの読戻しと照合する。固定 Linux Host の [release-desktop](https://github.com/Roy-To/NagiOS/actions/runs/52410406139/job/162120767001) は Settings 子の保存読戻しと言語の反映を確認 | 実 Linux Session の購読側で3設定の版付き変更が各1回届き、owner の再起動後に新しい snapshot を受け取ることを確認する |
| M11.06 | 一部 | 言語・通知の有効設定・モデルの選択を同じ Profile Settings の保存経路で扱う。Desktop は保存済み言語を読み、B5 の開発ゲストでは Home の通知設定が同じ Data の再起動後も有効だった | 実 Linux Session で3設定を同じ owner から読み書きし、モデル選択を受け取る製品側の経路を確認する |

### M12 アプリのマニフェスト / パッケージの寿命

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M12.01 | ある | `user/nagi-package`、`user/nagi-init-package-provider` の `parses_real_package_bytes_and_rejects_duplicate_or_missing_manifest_fields`（実行: CI） | なし |
| M12.02 | ある（Host のみ） | `tools/nagi-pkg/tests/manifest_diagnostics.rs` の `one_public_manifest_entry_rejects_invalid_id_version_and_capability` が同じ公開 manifest の不正 ID・版・capability を拒否し、`tools/nagi-installer/tests/metadata_contract.rs` の `sdk_adapter_preserves_the_manifest_rejection_reason` が SDK 投影でも拒否理由を保つ。7/7、14/14（実行: H） | なし（Host のみ） |
| M12.03 | ある | `rejects_duplicate_single_fields_duplicate_surfaces_and_missing_fields`、`tools/nagi-installer` の `duplicate_capabilities_in_prior_and_target_are_rejected_before_recovery_writes`（実行: CI） | なし |
| M12.04 | 一部 | #1257 の Host 結合試験は公開 SDK 型を導入側へ渡し、同じ署名済み世代から Home の一覧と起動参照を取得する。#1396 は SDK・CLI・Installer の版成分を同じ u64 範囲にそろえ、範囲外を同じ理由で拒否する。実 main `434912cc` と同じ対象ソースで SDK 68件・Package Provider 15件が成功 | 0.2 の製品経路は XAPP v1 の署名済み投影を使用する。投影外の項目は [0.2 の既知の制限](REFERENCE_ENVIRONMENTS_AND_LIMITATIONS.md#known-limits-of-the-development-evidence) として確定。#1477 では同じ不正 SDK manifest を SDK・Installer・Package Provider が同じ理由で拒否し、再読込後も未登録であることを Ubuntu Host で確認した。製品での全 SDK 項目の伝達は 0.2 対象外 |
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
| M14.07 | 一部 | [固定開発ゲスト試験](https://github.com/Roy-To/NagiOS/actions/runs/52407300282)（`0ad27496`、attempt 1）の[完了票](https://github.com/Roy-To/NagiOS/actions/runs/52407300282/artifacts/18094704970)で、同じ合成 Data と同じ通知 owner を使った2 boot を確認。既読は再起動後も保持され、再起動後の却下が保存された | リリース候補の通常起動経路で同じ状態遷移を確認し、却下状態が次の起動後も読めることを確かめる |
| M14.08 | ある（開発イメージ） | PID 1 の通知を既存の Desktop owner から Home 内に表示。Profile Settings で通知を有効にし、英日・キー／ポインターの4経路で通知の2行を字形照合し、Home を閉じると帯が消えることを確かめた（実行: B5） | リリース候補での正式受入 |

### M15 更新 / インストール

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M15.01 | ある | `tools/nagi-installer`（36 件）（実行: CI） | なし |
| M15.02 | ある（開発ゲスト） | [開発ゲスト実行 52429194998](https://github.com/Roy-To/NagiOS/actions/runs/52429194998)（固定 `5dbd2c53`、attempt 1）の[完了票](https://github.com/Roy-To/NagiOS/actions/runs/52429194998/artifacts/18106026940)で、初回索引の復旧後と同一 Data の再起動後に、認証済み Login が使った導入世代、署名 XAPP と実行物の SHA-256 が停止後の署名済み在庫に一致。組込み Login を開発ゲストの参照パッケージとして確認。 `release_accepted=false` | なし（開発ゲストの参照パッケージ）。配布候補の確認は M30、外部 SDK の製品導入は M21.02 |
| M15.03 | 一部 | Installer の Host 対照では初回導入と一部書込み後の更新の復旧・再試行を確認（`f6880c81` の14件に含む）。[固定開発ゲスト試験](https://github.com/Roy-To/NagiOS/actions/runs/52421159473)（`f12c81cd`、attempt 1）の[完了票](https://github.com/Roy-To/NagiOS/actions/runs/52421159473/artifacts/18102274335)で、初回索引の一時ファイルを同期した直後、公開前にゲストを停止。同一の合成 Data で復旧と再起動を行い、署名済み組込みパッケージの在庫が一致した。3回の起動はいずれも System/Data の2媒体、`release_accepted=false` | 一般アプリの更新中断と復旧を target で確認する |
| M15.04 | 一部 | アプリは `rollback_restores_only_the_interrupted_sdk_update` が対象だけを旧版へ戻し、別アプリの確定済み更新を保持（同 Host 14件に含む）。システムは `authenticated_slot_images_allow_retry_without_changing_the_confirmed_slot` が合成バンドルの途中書込み拒否、確定スロット保持、再試行を確認（`f6880c81` の macOS Host 8/8）。[#1468](https://github.com/Roy-To/NagiOS/pull/1468)（main `81b0fc78`）の Host 子プロセス対照では、中断後に旧版、別アプリ、同じ Data を保ち、再試行が成功。取込済みの [#1470](https://github.com/Roy-To/NagiOS/pull/1470)（main `e6bb94df`）は、占有済み更新先の内容を保全し、Ubuntu Host の再試行対照まで成功 | target での切り替え失敗と巻き戻し（System A/B とアプリは別に） |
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
| M18.03 | 一部 | `crates/nagi-wayback` の改ざん検出の試験。#1279 の `reopening_the_two_slot_archive_reads_the_latest_confirmed_activity` はファイルを使う Host fixture を開き直し、最新の確定世代と Activity を照合（[固定 Ubuntu Host、成功](https://github.com/Roy-To/NagiOS/actions/runs/51971795537)）。[英語の開発ゲスト完了票](https://github.com/Roy-To/NagiOS/actions/runs/53073503516/artifacts/18375016104)（固定 `82340aa9`、attempt 1）で、同じ合成 Data の2回の起動に同じ Activity イベントが残り、再起動後にその項目から編集済みの Notes を開いた。両起動の System/Data を照合し、6項目が成功した | 正式なリリース候補で、再起動後に同じ Activity 項目から同じ対象を開けることを確かめる |
| M18.04 | ある | `user/nagi-history/src/activity.rs` の `redacts_sensitive_metadata_and_never_copies_payload_bytes`、`crates/nagi-wayback/src/tests.rs` の `sensitive_metadata_cannot_store_raw_values_and_payload_state_is_explicit`（実行: CI、手元） | なし（Host のみ） |
| M18.05 | 一部 | `checkpoint_record_references_backend_state_and_queries_by_workspace_time_and_object` | 実際の提供者で保存と復元 |
| M18.06 | 一部 | `interrupted_in_place_restore_recovers_the_pre_attempt_workspace` | 実際の提供者での確認 |
| M18.07 | 一部 | `mock_restore_success_updates_state_and_records_restore_activity`（模擬） | 実際の復元で Activity を記録する |
| M18.08 | ある | `irreversible_unknown_failed_and_conditional_actions_do_not_offer_unsafe_undo`（実行: CI） | なし（Host のみ） |

### M19 Search / Index / Workspace

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M19.01 | 一部 | 固定 `f94fe25a` の統合Hostでは日本語の完全一致が前方・部分一致より先に並び、型付き操作で同じFiles資源の内容を読めた。[Files専用の英語開発ゲスト票](https://github.com/Roy-To/NagiOS/actions/runs/52433258966/artifacts/18109062310)（候補 `cea9d139`、attempt 1）では、同意後に既知の合成フォルダ名を検索し、一致候補の表示と非一致時の空結果を確認 | Linux製品で日本語の完全一致と検索結果を開く操作、Home Searchの実providerを確認する |
| M19.02 | 一部 | `notes_search_policy_filters_before_candidate_text_is_returned`、`files_search_respects_the_service_capability_authorizer` | 存在そのものが漏れないことを target で確かめる |
| M19.03 | 一部 | `files_rename_trash_and_restore_replace_search_candidates`、`notes_update_and_delete_replace_search_candidates`。[固定Files検索の開発ゲスト票](https://github.com/Roy-To/NagiOS/actions/runs/52433258966/artifacts/18109062310)（`cea9d139`、attempt 1）で、改名前の結果の消失、改名後の一致、ごみ箱中の除外、復元後の再表示を確認 | 製品の共有索引で、Files と Notes の変更が反映されることを確かめる |
| M19.04 | 一部 | `activity_and_checkpoint_results_keep_distinct_canonical_identity` | 時間で絞る照会の試験 |
| M19.05 | 一部 | `apps/nagi-files` の `workspace_action_adds_a_reference_without_moving_the_file` | 検索基盤の Workspace として target で確かめる |
| M19.06 | ある（Host のみ） | `user/nagi-search` の `basic_lexical_search_works_when_the_semantic_provider_is_disabled` が、埋め込み provider の Unavailable と lexical 検索の成功を同じ試験で確かめる（#1181。実行: L） | なし（Host のみ） |
| M19.07 | 一部 | 固定 `f94fe25a` の HostFileBackend を開き直し、検索結果が同じ安定IDを返すことを確認。Hostの `backend_recovery` は不確定書込み後に確定世代を復元し、再度書けることを確認 | Linux target の同一 Data 再起動後に、正規の検索 provider が直前の確定索引世代を再度開いたことを確認する。その索引で再検索し、再起動前と同じ名前・型付き資源 ID が返ることを確かめる。 |

### M20 Context / App Session / Surface

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M20.01 | ある（Host のみ） | `crates/nagi-app-context-contract` の共通 `ContextSession` が明示的な publish・checkpoint・論理 session の再開を持ち、`context.rs` 2/2 が固定する。`apps/nagi-files/tests/context_handoff.rs` は Files の選択状態を `ContextPublisher` 経由で publish する（1/1、実行: H） | なし（Host のみ） |
| M20.02 | 一部（推測） | `services/nagi-ai/src/browser_context.rs` の `summarize_uses_public_api_and_keeps_logical_context_and_page_untrusted`（Albert の公開 API だけを通してページを受け取る） | 中核がほかのアプリのメモリも読まないことの確認 |
| M20.03 | 一部 | #1275 の `restart_restores_the_logical_session_without_restoring_live_context` は別 Host プロセスで論理 Session ID を復元し、再開直後に旧 Context が戻らず、旧実行からの publish が拒否されることを確認（[固定 Ubuntu Host、1/1](https://github.com/Roy-To/NagiOS/actions/runs/51969392405)）。[開発ゲスト専用票](https://github.com/Roy-To/NagiOS/actions/runs/52440280916/artifacts/18111254195)（`a20b6e39`、attempt 1）は、同じ Data の再起動後に保存済み Notes を開き、論理 Session ID と owner が同じことを確認 | 製品 Linux で新しい実行 ID に切り替わることと、旧実行からの Context publish を拒否することを確認する。開発票は `release_accepted=false` |
| M20.04 | ある（Host のみ） | `crates/nagi-app-context-contract/tests/context.rs` の `acquisition_rechecks_permissions_and_discloses_only_requested_fields` が取得ごとの権限再確認、要求 field だけの開示、拒否、detach 後の拒否を確かめ（2/2）、Files handoff が owner mapping と新しい Read grant を要求する（1/1）。実行: H | なし（Host のみ） |
| M20.05 | 一部 | `crates/nagi-desktop-surface-contract`（24 件、CI で通過） | 将来の機器の種類を契約に埋め込まないことの確認 |

### M21 SDK / アプリの生態系

この項目は段階6（条件付き）です。`sdk` は別の担当で、#246 は別の PR です。

[#1232](https://github.com/Roy-To/NagiOS/pull/1232) と [#1234](https://github.com/Roy-To/NagiOS/pull/1234) の Ubuntu Host 試験は main に取込済みです。[固定実行 52310915257](https://github.com/Roy-To/NagiOS/actions/runs/52310915257)（`fe2ff386`）では、checkout 外の SDK ビルドと導入・起動・権限・intent のジョブが成功しました。試験、workflow、使用する SDK・Installer・依存クレートのソースは固定 main `40f28ca7` と一致します。 署名つきの見本を扱う [#1461](https://github.com/Roy-To/NagiOS/pull/1461) の試験と workflow は、固定実行 `75597435` と取込後の main `434912cc` で同じ内容です。

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M21.01 | 一部 | Ubuntu Host で checkout 外の Cargo プロジェクトが公開 Rust SDK だけを直接依存にしてネイティブの見本をビルド。[#1458 の固定 Ubuntu Host](https://github.com/Roy-To/NagiOS/actions/runs/52422746263)（`f3ea2481`） では公開手順の外部実行と、独立した作業領域から生成した NAPP・XAPP のバイト一致も確認 | 0.2 で配布する SDK の固定版でも外部ビルドを確認する |
| M21.02 | 一部 | [#1461 の固定 Ubuntu Host](https://github.com/Roy-To/NagiOS/actions/runs/52427872700) では不正署名を拒否し、在庫を再オープンして未導入を確認。[固定 main `d33cc2cf` の Linux 開発イメージ](https://github.com/Roy-To/NagiOS/actions/runs/52789269248) では、署名済み見本を導入し、監督から起動して終了を確認した。同じ実行ファイルと導入世代を、停止後の Data から読み戻した | 正式配布候補のパッケージ導入・監督起動を確認する |
| M21.03 | 一部 | [#1591 の固定 Ubuntu Host](https://github.com/Roy-To/NagiOS/actions/runs/52797226231) で、未宣言権限の拒否、一回許可の終了時失効、次回起動での同意の取り直し、同意要求を閉じた後の再要求を確認。[Linux 開発起動票](https://github.com/Roy-To/NagiOS/actions/runs/52789269248/artifacts/18256069478) は実子起動中の未宣言権限拒否と終了後の起動登録の消滅を記録 | 製品の同意画面と IPC を通じ、宣言済みの権限が同意後にだけ使え、拒否時は操作が実行されないことを確認する |
| M21.04 | ある | `sdk/rust` の `manifest_contract_rejects_incompatible_sdk_major_version`（実行: CI） | なし |
| M21.05 | ある（Host のみ） | [#1458 の固定 Ubuntu Host](https://github.com/Roy-To/NagiOS/actions/runs/52422746263)（`f3ea2481`） で `sdk/tests/check_application.py` が生成物3点のバイト一致を検査。外部 C・Rust の共通 `application@1` fixture、Rust の IPC エラーのコードとローカライズキーを含む4件を確認。実行時の workflow は `a7b5ae40` の main に同じ内容で取込済み | なし（Host のみ） |
| M21.06 | 一部（Host のみ） | [固定 Ubuntu Host](https://github.com/Roy-To/NagiOS/actions/runs/52797226231) で、公開 SDK の見本が宣言済み intent を受理し、未宣言なら起動時の引数に渡さないことを確認。0.2 の署名済み XAPP v1 では intent 宣言が未投影で、製品の intent 配送は未対応 | 製品の intent 配送は [0.2 の既知の制限](REFERENCE_ENVIRONMENTS_AND_LIMITATIONS.md) に記載 |

### M22 一人称アプリの共通枠組み

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M22.01 | 一部 | `tests/first-party-integration`（Files・Notes・Search・Activity・Wayback） | 重複したローカル型が残っていないかの点検 |
| M22.02 | ある | `tests/first-party-integration`（35 件）（実行: HS） | なし |
| M22.03 | 一部 | [#1449](https://github.com/Roy-To/NagiOS/pull/1449) のHomeとActivityの製品接続を、[英語の開発ゲスト専用票](https://github.com/Roy-To/NagiOS/actions/runs/52437058789/artifacts/18110401730)（固定 `45dde13f`、attempt 1）で確認。保存済みの編集対象とActivityの対象が一致し、HomeのActivityから比較用と異なる編集済みNotes画面を開いた。固定 `18ffeeac` の関連Hostも9件成功。B5 の開発ゲストでも Home を含む5アプリの入力を確認。[英語の開発ゲスト完了票](https://github.com/Roy-To/NagiOS/actions/runs/53071170962/artifacts/18374295892)（固定 `6aa042e8`、attempt 1）で、同じ検索語から Files と Notes の対象を表示し、選んだノート・ファイル・フォルダーを開いた。 | 製品Linuxで横断検索とWaybackの実アダプタを検証する |
| M22.04 | 一部 | `notes_feed_search_activity_and_wayback_with_canonical_ids`、`open_follows_the_file_identity_after_a_rename` | target で ID の一致を通しで確かめる |
| M22.05 | 一部 | `agent_files_mutation_fails_closed_without_delegation_provenance`。製品収録の5アプリの manifest を `shipped_first_party_manifests_declare_only_explicit_authority` で照合。Files の宣言は `search.query` と `files.search` の2件のみで、`test_files_manifest_grants_only_the_two_search_capabilities` でも確認（Host）。Settings は `product_identity_is_fixed_and_manifest_has_no_broad_grants` も確認 | target で、各アプリの実効権限が宣言内に収まり、宣言外の操作を拒否することを確かめる |

### M23 Files 0.2

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M23.01 | 一部 | 開発起動でフォルダ作成（B1）、改名・ごみ箱・復元（B2）を Data から読戻し。[固定Files複製・移動の開発ゲスト票](https://github.com/Roy-To/NagiOS/actions/runs/52160927660/artifacts/17997370526)（`3fd0c26c`、attempt 1）で複製の別 inode と移動前後のパスを確認 | 通常の確認画面で完全削除を拒否した場合の保持と、承認後の対象だけの消失を、停止後の同じ Data で確かめる |
| M23.02 | ある | `permanent_delete_requires_a_bound_one_use_confirmation`、`sandbox_permanent_delete_requires_confirmation_and_removes_trash_data`（実行: CI） | なし（Host のみ） |
| M23.03 | 一部 | `memory_copy_move_and_rename_preserve_expected_identity`。[固定Files複製・移動の開発ゲスト票](https://github.com/Roy-To/NagiOS/actions/runs/52160927660/artifacts/17997370526)（`3fd0c26c`、attempt 1）で同一 ext4 ボリューム内の移動前後の inode 一致を確認 | Linux 製品で対象の型付き資源 ID が移動後も一致することを確認する |
| M23.04 | ある（Host のみ） | `apps/nagi-files/tests/context_handoff.rs` の `files_selection_requires_owner_mapping_and_a_fresh_context_read_grant` が、mapped resource だけを publish し、unmapped を拒否し、再起動後の stale execution を拒否し、新しい grant で再取得できることを1/1で確かめる（実行: H） | なし（Host のみ） |
| M23.05 | ある | `workspace_action_adds_a_reference_without_moving_the_file`（実行: CI） | なし（Host のみ） |
| M23.06 | 一部 | `search_filters_inaccessible_resources_and_keeps_metadata_only_results`。[固定Files検索の開発ゲスト票](https://github.com/Roy-To/NagiOS/actions/runs/52433258966/artifacts/18109062310)（`cea9d139`、attempt 1）では、拒否後の結果非表示、許可後の表示、同じ Files 起動での再検索、別の Files 起動での再同意を確認 | ログアウト・OS 再起動後の再同意と、別プロファイルから資源の存在が漏れないことを Linux 製品で確かめる |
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
| M25.03 | 一部 | [英語の開発ゲスト専用票](https://github.com/Roy-To/NagiOS/actions/runs/52437058789/artifacts/18110401730)（固定 `45dde13f`、attempt 1）で、Home の Activity から保存済みの編集対象と同じ Notes を開き、対照画面と区別した（4項目成功）。[別の英語の開発ゲスト完了票](https://github.com/Roy-To/NagiOS/actions/runs/53073503516/artifacts/18375016104)（固定 `82340aa9`、attempt 1）で、再起動後にも同じ Activity 項目から編集済み Notes を開いた | 正式なリリース候補で Activity から対象の資源を開けることを確かめる |
| M25.04 | 一部 | `confirmed_conditional_undo_forwards_each_declared_inverse_exactly_once` | target のアプリでの確認 |
| M25.05 | 一部 | `action_affordances_never_offer_undo_for_failed_or_irreversible_events` | target のアプリでの確認 |
| M25.06 | 一部 | Wayback の復元試験（Host） | target で文書を復元する |
| M25.07 | 一部 | `fully_pinned_store_blocks_recovery_but_still_allows_restore_as_copy` | target での確認 |
| M25.08 | 一部 | `checkpoint_timeline_shows_pins_scope_and_time`、`fully_pinned_store_blocks_recovery_but_still_allows_restore_as_copy` | 掃除のあとも固定が残ることを target で確かめる |
| M25.09 | 一部 | `detail_and_checkpoint_views_fail_closed_on_visibility_policy`、`user/nagi-history/src/activity.rs` の `redacts_sensitive_metadata_and_never_copies_payload_bytes` | target のアプリの表示で秘密の中身が出ないことを確かめる |

### M26 Home と Search のアプリ

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M26.01 | 一部 | 製品 Home が Desktop owner の登録簿から許可済みアプリを受け取ることを固定 Ubuntu Host で確認。固定 `9a680610` の[開発ゲスト完了票](https://github.com/Roy-To/NagiOS/actions/runs/52430550134/artifacts/18107556548)では、英日・キーボードとポインターの4通りで、登録済み Notes を同一 Data 再起動後に Home Search から開いた | 複数の登録アプリの一覧と導入・起動可否の変化を製品 Linux で確認する |
| M26.02 | ある | 起動不可と登録・権限による起動制限を既存Host試験で確認。[#1471取込後の固定Ubuntu Host](https://github.com/Roy-To/NagiOS/actions/runs/52439743417/job/162219669347)（`a20b6e39`）で、Desktop ownerが起動を拒否すると理由を表示し、明示Enterの後だけ次の型付き起動要求を送り、受理後に初めて起動成功とすることを確認 | なし（Host のみ）。開発ゲストの登録済みNotes起動はM26.07を参照 |
| M26.03 | 一部 | [英語の開発ゲスト完了票](https://github.com/Roy-To/NagiOS/actions/runs/53071170962/artifacts/18374295892)（固定 `6aa042e8`、attempt 1）で、合成 Data の Files と Notes を同じ検索語で照会した。同意前は対象行なし、個別同意後に両方の結果を表示し、各取消し後は他方だけを表示した。サインアウト後に同じ Profile で再ログインすると両方の対象行が消えた。Host は `one_query_finds_a_file_and_a_note_and_opens_the_selected_one` を確認。 [第3起動の英語開発ゲスト完了票](https://github.com/Roy-To/NagiOS/actions/runs/53085051586/artifacts/18378923891)（固定 `2a16c779`、attempt 1）では、停止した合成 Data の複製で検索と再ログインを行い、その複製を再起動した。第3起動の System/Data と10項目を確認し、再起動直後は両方の結果が出ず、Notes と Files で別々に再同意すると両方の結果が戻った。 | 製品Linuxでの横断検索を確認する |
| M26.04 | 一部 | `home_drops_workspace_and_continuation_metadata_without_visibility_rights` | target での確認 |
| M26.05 | ある | `a_slow_older_search_does_not_replace_the_newer_rows`（実行: HS） | なし（Host のみ） |
| M26.06 | ある（Host のみ） | `user/nagi-home-search` の `home_lexical_search_works_when_the_ai_provider_is_disabled` が、AI provider の Unavailable を問題として記録しつつ、Home の字句検索結果を返す。基盤側の同じ対照は M19.06（#1181。実行: L） | なし（Host のみ） |
| M26.07 | 一部 | [固定 Ubuntu Host](https://github.com/Roy-To/NagiOS/actions/runs/52427863814)で Home の選択から Desktop owner へ型付き `OpenApp` が届くことを確認。[開発ゲスト完了票](https://github.com/Roy-To/NagiOS/actions/runs/52430550134/artifacts/18107556548)では、同一 Data 再起動後に英日・両入力で登録済み Notes を Home Search から開いた。[英語の開発ゲスト完了票](https://github.com/Roy-To/NagiOS/actions/runs/53071170962/artifacts/18374295892)（固定 `6aa042e8`、attempt 1）で、リソース選択から一致する Notes の表題と本文、Files のプレビュー、フォルダー初ページをそれぞれ表示した。 | Files/Notes のリソース選択と型付き `OpenObject` の配送を製品Linuxで確認する |

### M27 Albert / Terminal / 中核体験

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M27.01 | ない | 現在の Linux target で実際の HTTPS サイトを描画した記録がない（旧ゲスト経路は引き継がない） | Servo を固定し、Linux で実サイトを描画する |
| M27.02 | 一部 | 固定 `45dde13f` の Albert Host 14件で、ユーザーによる許可、Nagi Bar 限定、ページ切替時の読取拒否、公開 Context のサイズ制限を確認 | 実ブラウザーのページと選択を Linux target の公開 Context 経路で確認する |
| M27.03 | 一部 | 固定 `45dde13f` の Albert Host 7件で、再起動後に既存ブックマークを保つこと、保存できないページがあっても履歴とセッションの復元を妨げないことを確認 | Linux target のブラウザーで実際のセッション、履歴、ブックマークを保存し再起動で復元する |
| M27.04 | 一部 | #1188 の Notes Host 試験は、合成のページIDと選択を型付き `NotesAction::AddReference` で追加し、新しい Notes インスタンスで読戻した。固定 `18ffeeac` で参照の追加、旧版・ごみ箱からの復元、コピーを含む Notes 7件と、Albert の共有設定・アシスタント限定の読み出しを含む別の Host 試験14件が成功 | 実 Albert から同じページと選択を、承認された公開経路で別の一人称アプリに渡して Linux target で読戻す |
| M27.05 | 一部 | [#1469](https://github.com/Roy-To/NagiOS/pull/1469) 取込後の固定 `29ed4ad2` で [Ubuntu Terminal Host 88件](https://github.com/Roy-To/NagiOS/actions/runs/52438471916/job/162215307052) が成功。Terminal製品ELFの固定muslクロスリンクと静的ELF検査が通り、査読候補と全バイト一致。[別の固定Ubuntu release-desktop](https://github.com/Roy-To/NagiOS/actions/runs/52429095658/job/162183838176)（`5dbd2c53`）で、Desktopからのキー起動、ポインターによる選択、Terminal専用領域の割当を確認。Terminalのコマンド境界と画面の既存Host対照も成功 | 対象を同梱したイメージで実ゲストの起動・終了と作業領域を確認する |
| M27.06 | ない（推測） | Linux 0.1 にブラウザは含まれない | 対応表の案（振る舞いの等価 fixture）で代替を合意する |

### M28 全体統合 / 安全 / 負荷 / アクセシビリティ

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M28.01 | ない | 基準負荷での試験がない | 基準負荷（4 vCPU / 8 GiB）での OOM 試験 |
| M28.02 | ない | 基準負荷での試験がない。長時間の試験（B3）は負荷をかけずに開く時間を測っただけで、Notes を開く時間が 30 回で約2倍に伸びた（#1141） | 負荷中の操作性の測定 |
| M28.03 | 対象外 | 0.2 の対象外（[DEC-133](../product-decisions/DEC-133-audio-0.2-scope.md)） | — |
| M28.04 | ない | 基準負荷での試験がない | モデル実行が機械を独占しないことの測定 |
| M28.05 | 一部 | 長時間の試験（B3）で、保存と再起動を 30 回くり返しても、QEMU のメモリ（ホストから見た使用量）の増え方は 1.4% 以下だった（#1141 の表）。この試験は回ごとに QEMU を止めて新しいプロセスで起動し直して測るため、示すのは「Data の中身が増えても、起動ごとのメモリがほとんど増えない」ことだけで、1回の起動の中のメモリやハンドルの漏れの証拠ではない | 1回の長い起動の中でのメモリとハンドルの測定。基準負荷での測定 |
| M28.06 | 一部 | `crates/nagi-capability` の `committed_revoke_and_explicit_deny_survive_failed_checks_and_reload` に加え、`committed_revoke_and_explicit_deny_survive_a_fresh_host_process` が、revoke と明示 deny を別の Host プロセスへ書き渡して復元後も拒否することを確かめる（#1188。実行: L） | 再起動をまたいだ拒否を target で確かめる |
| M28.07 | ない | 同上 | 1サービスのクラッシュで他が壊れないことの注入試験 |
| M28.08 | 一部 | 起動試験 `tools/linux-boot/run_main_audit_checks.py`：同じ Data で3回起動し、保存した文字が残ることを Data から読み戻して確かめた（B1）。長時間の試験で同じ Data を 30 回起動しても前の回までの内容が残った（B3）。power-cut の場面で、電源断の後も前に保存した内容が残った（B2）。#1189 の Files 保存障害試験4件は、tag 索引の同期、trash 移動前後、二重 trash の再開後の整合を Host で確かめる（実行: L） | サービス単体の再起動をまたいだ確認。Data の空きが 0 になると起動できなくなり、保存した内容を開けなくなる（#1119、v0.1.1 でも起きる） |
| M28.09 | 一部（推測） | 部品単位では `tests/writer-core/acceptance.rs` の `h01_create_insert_move_delete_and_read_without_ai`、`tests/m24-embedding/contract.rs` の `missing_model_is_reported_as_unavailable`。中核アプリをモデルなしで通した記録はない | AI なしでの通し試験（target） |
| M28.10 | 一部 | [開発ゲスト完了票](https://github.com/Roy-To/NagiOS/actions/runs/52179560468/artifacts/18003987361)（`7c7a99b7`）でHome、Notes、Calendar、Files、Settingsの開く・操作・戻るを英日・両入力で60/60、Settingsの同一Data再起動後の読戻しを4/4確認。[別の開発完了票](https://github.com/Roy-To/NagiOS/actions/runs/52430550134/artifacts/18107556548)（`9a680610`）でHome SearchからNotesを開く操作を4/4確認 | 開発イメージ未収録のTerminalと正式候補の入力・フォーカス経路を確認する |
| M28.11 | ある | 起動試験 `tools/linux-boot/run_main_audit_checks.py`（B1）と、毎日の起動試験の登録から再起動して読み戻す流れ（B2）が、英語と日本語の両方で通った（実行: B1、B2） | なし（簡易試験の範囲。基準負荷での統合試験は M28 のほかの項目。PID 1 は開発用の設定付き、5章） |
| M28.12 | 一部 | 起動試験 `tools/linux-boot/run_main_audit_checks.py` の `result.json` に、ソースのコミットと起動イメージの各ファイルのハッシュを記録（B1） | 基準負荷での統合結果を固定のビルド指紋に結びつける |

### M29 リリースの仕上げ / 文書 / 参照機器

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M29.01 | 一部 | 固定 `0ad27496` の `nagi-pkg` と固定 `3363b5ff` の `nagi-init` を Linux x86-64 musl 向けにクロスビルド。同じ絶対パスに順に作った独立 clean checkout と別々の空 Cargo target では、各 ELF が全バイト一致。異なる絶対パスでは差が残った。後続の通常 Ubuntu ビルドでは、[main `901a90b2`](https://github.com/Roy-To/NagiOS/actions/runs/52841970477/artifacts/18277669176) と[main `ba2fa32e`](https://github.com/Roy-To/NagiOS/actions/runs/52844171583/artifacts/18278648272) の別々の空 Cargo target で静的な PID 1 ELF をビルドし、5,427,424 バイトと SHA-256 `f066e48511e1d5dd2b17ef82a86e9a7ee23c81491b75aed1683958230a2155ee` が一致。いずれも起動準備の ELF 検査に通り、開発用マーカーは 0 件 | Linux 製品の固定入力から未署名の出力一式を再現する |
| M29.02 | ある | [Package と SDK の契約版表](PACKAGE_SDK_CONTRACT_VERSIONS.md) に独立した公開契約18件の版と互換条件を記載。固定 `01f33d32` の版表・来歴の Host 検査30件成功 | なし（文書） |
| M29.03 | ある | [0.2 の参照環境と既知の制限](REFERENCE_ENVIRONMENTS_AND_LIMITATIONS.md) に既存の開発結果と、正式受入に必要な追加証拠を記載（#1401） | なし（文書） |
| M29.04 | 一部 | 同じ2つの実 ELF に対応する Cargo 依存を独立ビルドの記録で照合し、`tools/legal` で SPDX と NOTICE の候補を各2回生成。CLI は31、PID 1は107の依存名と版の組を含み、それぞれ同一バイト。2つの候補に含まれるレジストリアーカイブは重複を除いて53件で、固定 lock の checksum と一致。固定アーカイブの宣言のうち既存SPDX構文検査を通ったCLI 25件、PID 1 50件を候補に記載し、審査状態とライセンス結論（`NOASSERTION`）を保持。同じ53アーカイブ内のライセンス・通知の参照ファイル123点を実バイトで照合。リンクしたツールチェーンの入力も別台帳で照合。固定 `f94fe25a` の Homeを含む開発構成のアプリ5本、Login、Identity、PID 1の計8 ELFも、実ビルドと依存を照合してSPDXとNOTICEの候補を各2回生成。8 ELFに対応する59アーカイブ（重複除外）を各ビルドの固定 lock と照合し、全アーカイブのライセンス・通知の参照ファイル138点のSHA-256を記録。固定アーカイブの宣言のうち既存SPDX構文検査を通った56件を候補へ反映し、ライセンス結論は全件 `NOASSERTION` のまま | 固定リリース全体の同梱物を照合し、ライセンスの未判定を解消する |
| M29.05 | ない | `docs/0.2/SECURITY_AUTHORITY_DISPOSITIONS.md` が未解決事項を `OPEN; release-blocking` として列挙し、AUTH・APP・NOTIFY・CONTRACT・KERNEL・RELEASE などの未解決項目が残る。`test_security_authority_dispositions.py` 1/1（実行: H）は文書と項目の整合を確かめるが、未解決のリリース阻害欠陥は解消していない | 安全と権限の欠陥を解消し、未解決がないことを記録する |
| M29.06 | ある | [0.2 仕様 §5.1〜5.2](Nagi_OS_0.2_Codex_Implementation_Spec.md#51-physical-hardware-policy) と [DEC-102](../product-decisions/DEC-102-hardware-support-staged-multidevice-linux-drivers.md) は、任意 PC や幅広い機器への対応を 0.2 のリリース条件から外している。[M30 の受入](Nagi_OS_0.2_Codex_Implementation_Spec.md#02-m30--nagi-os-02-release) はリリース候補の QEMU 受入を求める | なし（方針）。選定機器での検証は M29.07 |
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
