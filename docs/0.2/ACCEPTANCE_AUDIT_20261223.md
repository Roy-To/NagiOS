# 0.2 受入対応表の全体点検（2026-12-23）

状態: 点検メモ。マイルストーンの PASS を決めるものではありません。

## 1. この文書について

[Linux 0.2 受入対応表](../Nagi_OS_0.2_Linux_Acceptance_Crosswalk.md)の M00〜M30 の受入項目（`Mxx.nn`）を、1項目ずつ今の `main` と照合しました。

- 照合した `main`: `81913fcb398cb49edbba2b96d6e4e9ad1324e52d`（2026-12-23 13:10 JST ごろ）。最初は `1f475406604feb9a3fac940e1d866faec981f771` で照合し、その後に入った #1033、#1035、#1044、#1068、#1070、#1071、#1075 の分を見直しました。
- 照合の方法: 実装とテストのファイルを読み、テスト名と中身から各項目に当たる試験を探しました。対応表が挙げる根拠リンクは、すべて `main` に存在しました。
- `docs/implementation_status.md` は読んでいません（AGENTS.md の指示どおり、全体は読まない）。

### 判定の意味

| 判定 | 意味 |
| --- | --- |
| ある | その項目が求める範囲の実装と試験ファイルが `main` にある。 |
| 一部 | 実装か試験の一部だけがある。多くは「Host の試験はあるが、項目が求める Linux 実機（target）での確認がない」。 |
| ない | 実装も試験も見つからない。 |
| 推測 | 判定に自信がない。読んだ範囲での見立てで、確認が要る。 |

「試験ファイルがある」と「試験を実行して通った」は分けて書きます。実行の記録は 2 章の表と 5 章にだけあります。表にない試験は、今回は実行していません。表の各行の「根拠」は試験ファイルの場所を示すもので、実行して通ったことを意味しません。

### 前提として押さえておくこと

- [M00 の開始承認](M00_WORKSTREAM_CHECKPOINTS.md)では、通知（M14）、SDK（M21）、0.2 のアプリ更新、音声、Writer/Sheets/Slides は「段階6」で、段階2〜4のあとに要否を決める条件付きです。必須範囲は段階0〜5と7です。
- 2026-12-23 に、Terminal（M27.05）を 0.2 の必須に入れる決定がありました（[DEC-130](../product-decisions/DEC-130-terminal-0.2-scope.md)、設計書は `docs/architecture/terminal-0.2-design.md`）。`main` には設計書7章の1（解析・コマンド表・スクロールバック）の `user/nagi-terminal` だけが入っています。
- 公開済みの Linux 0.1 は v0.1.0 と v0.1.1（どちらも prerelease）です。v0.1.1 の `acceptance.json` は、起動から登録・ログイン・デスクトップ・Notes・Calendar・Files・Settings・ログアウトまでを1台のゲストで通したと記録しています。日本語表示はこの候補で再試験していない（`NOT_RETESTED_ON_THIS_CANDIDATE`）と記録しています。
- リポジトリにある `m13`〜`m25` などの名前（例: `user/nagi-init/src/m20_granite.rs`）は 0.1 時代の番号で、0.2 の M 番号とは一致しません。

## 2. 今回実行した試験

この点検のために、次のコマンドを実行しました。`user/nagi-terminal` と `user/nagi-home-search` は 81913fc で、`tools/nagi-cli`、`user/nagi-albert-linux-tests`、`./nagi dev verify` は 8632e77 で、それ以外は 1f47540 で実行しました。1f47540 から 81913fc までにコードが変わったのは、`tools/nagi-cli/src/diagnostics.rs`、`user/nagi-albert/src`、`user/nagi-home-search`、新しい `user/nagi-terminal` だけです（ほかは文書）。

```sh
cargo test --manifest-path <クレート>/Cargo.toml
./nagi dev verify
```

| 対象 | 結果 | 関係する項目 |
| --- | --- | --- |
| `./nagi dev verify` | PASS（登録 32 件、状態ファイル 25 件を検証。1f47540 と 8632e77 の両方） | M00.01, M01 |
| `tools/nagi-cli` | 8632e77 で 184 通過（1f47540 では 168 通過、2 失敗。下の注1） | M01, M02, M04 |
| `tools/legal` | 32 通過 | M03 |
| `crates/nagi-i18n` | 58 通過 | M06 |
| `user/nagi-localization` | 8 通過 | M06 |
| `user/nagi-ui` | 84 通過 | M07 |
| `crates/nagi-capability` | 37 通過 | M08 |
| `crates/nagi-identity-session` | 204 通過、13 無視 | M08 |
| `crates/nagi-peer-authenticated-connection` | 12 通過 | M08, M10 |
| `crates/nagi-nipc-v1-stream` | 6 通過 | M10 |
| `crates/nagi-init-service-call` | 41 通過 | M10 |
| `apps/nagi-settings` | 41 通過 | M11 |
| `crates/nagi-slot-manifest`（`--features sign`） | 7 通過（機能指定なしでは 0 件） | M12 |
| `user/nagi-package` | 14 通過 | M12 |
| `user/nagi-init-package-provider` | 22 通過 | M12, M15 |
| `crates/nagi-job-scheduler` | 115 通過 | M13 |
| `crates/nagi-system-service-launch` | 35 通過 | M13, M15 |
| `crates/nagi-notification-core` | 48 通過 | M14 |
| `tools/nagi-installer` | 36 通過 | M15 |
| `crates/nagi-system-service-recovery-contract` | 4 通過 | M15 |
| `crates/nagi-model` | 9 通過 | M16 |
| `user/nagi-model-manager` | 197 通過 | M16 |
| `crates/nagi-action-ipc` | 2 通過 | M17 |
| `crates/nagi-wayback` | 30 通過 | M18, M25 |
| `user/nagi-history` | 88 通過 | M18, M25 |
| `crates/nagi-search-core` | 52 通過 | M19 |
| `crates/nagi-search-ipc` | 3 通過 | M19 |
| `user/nagi-search` | 83 通過、2 無視 | M19 |
| `tests/first-party-integration` | 28 通過 | M22 |
| `apps/nagi-files` | 150 通過、1 無視 | M17, M23 |
| `user/nagi-notes` | 151 通過 | M17, M24 |
| `user/nagi-home-search` | 81913fc で 124 通過（1f47540 では 116 通過） | M26 |
| `user/nagi-terminal` | 81913fc で 10 通過 | M27 |
| `user/nagi-albert-linux-tests` | 8632e77 で 212 通過（1f47540 では 193 通過） | M27 |
| `user/nagi-init-linux-tests` | 293 通過、1 失敗、2 無視（下の注2） | M07, M09, M13 ほか |
| `crates/nagi-service-contract`, `crates/nagi-persistence-contract` | 試験 0 件 | M10, M15 |

- 注1: `tools/nagi-cli` の失敗 2 件（`legal_delegation_preserves_json_and_error_exit_status`、`delegated_legal_outputs_are_deterministic_and_notice_remains_a_candidate`）は、`tools/legal` をオフラインで呼ぶ前の準備がこの環境になく、依存クレートを取れずに止まったものです。CI には事前準備の手順（`ci.yml` の「Prepare and verify standalone Legal before offline CLI delegation」）があります。`tools/legal` の試験で依存クレートを取ったあと、8632e77 で再実行すると、この2件も通りました。環境の準備不足による失敗だったと見ています。
- 注2: `user/nagi-init-linux-tests` の `fifo_bootstrap_markers_are_rejected_without_blocking` は、全体を並列で実行したときに `No child processes` で失敗し、単独で2回実行すると通りました。並列実行で子プロセスの回収がぶつかる不安定な試験の可能性があります（推測）。直していません。
- `crates/nagi-c1-session-runtime` には単独の `Cargo.toml` がなく、単独では実行していません。
- Host の試験しか実行していません。Linux ゲスト（QEMU）の受入試験は実行していません。
- 参考: `main` の 1f47540 で Nagi CI（`ubuntu-host`、`windows-launcher` ほか）は成功しています。その中でどの手順が実際に走ったかは、変更範囲の判定に左右されるため確かめていません。

## 3. 集計

| 判定 | 項目数 |
| --- | --- |
| ある | 51 |
| 一部 | 123 |
| ない | 29 |
| 合計 | 203 |

「推測」と書いた項目は 21 件で、上の数に含まれます。「ある」のうち 18 件は、項目の文面が target を求めていないと判断し、Host の試験だけで「ある」としたものです（表では「なし（Host のみ）」と書いています）。

大きく足りないところ:

1. **Linux 実機での受入が、ほぼどの項目にもない。** Host の試験は厚いものの、「target で」「再起動後も」と求める項目の多くは一部どまりです。target の証拠があるのは、v0.1.1 の起動〜アプリ一巡の記録、Task24 の開発用経路、5章の main の起動試験（QEMU、PID 1 は開発用の設定付き）だけです。
2. **M27.05 Terminal はほとんど実装がない。** 0.2 の必須に入ったばかりで、`main` にあるのは解析・コマンド表・スクロールバックだけです。専用領域のファイル操作、画面と入力、PID1 からの起動と隔離はまだです。
3. **M16.04 ローカル Granite の実応答がない。** Linux のリリースイメージで動いた証拠がありません。
4. **M12 のマニフェストが1つにまとまっていない。** パッケージの検証は `user/nagi-package`、`tools/nagi-installer`（SDK 経由）、`crates/nagi-slot-manifest` などに分かれ、0.1 形式からの移行もありません。
5. **M11 の共通 Settings サービスがない。** Settings アプリの保存は丈夫ですが、言語・通知・モデルが共通サービスを使う形になっていません。
6. **M20 の Context / App Session / Surface の統一契約がない。** Files と Albert が個別に Context を出しているだけです。
7. **M28〜M30 はほぼ手つかず。** 基準負荷での統合試験、0.2 のリリース成果物、クリーン環境での再現はまだありません。

## 4. 項目ごとの結果

### M00 リリース系統の開始と 0.1 の凍結

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M00.01 | ある | `tools/nagi-cli/src/development.rs`。今回 `./nagi dev verify` が PASS | なし |
| M00.02 | 一部 | GitHub Releases の v0.1.0 / v0.1.1 と `SHA256SUMS`、`docs/releases/linux-0.1-preview.*.md` | 公開物・ハッシュ・ソースを1つの受領記録にまとめる（対応表の記述「Releases は空」は古い） |
| M00.03 | 一部（推測） | `docs/0.2/M00_0_1_REGRESSION_INVENTORY.md`、`M00_MIGRATION_LEDGER.md` | 受入条件を弱めた変更がないことを機械的に確かめる手段がない |
| M00.04 | ある | `docs/0.2/M00_WORKSTREAM_CHECKPOINTS.md`（2026-12-17 にレーン A〜G を承認） | なし。ただし `integration-next-phase/state.json` は IN_PROGRESS のまま古い |

### M01 開発の土台

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M01.01 | ある | `development.rs` の `registry_and_active_workstream_state_validate_from_repository` | なし |
| M01.02 | ある | `registry_validation_rejects_duplicate_ids_branches_dependencies_and_unsafe_paths` | なし |
| M01.03 | ある | `validator_rejects_unknown_status_and_missing_next_action`、今回の `dev verify` | なし |
| M01.04 | ある | `tools/nagi-cli/tests/cli.rs` の `dev_status_resume_and_verify_read_the_registered_workstream` | なし |
| M01.05 | ある | `state_loading_rejects_symlinks_that_escape_the_repository` ほか | なし |
| M01.06 | 一部 | 上の resume 試験。復元後の再開を扱う PR #785 は Draft | 別の開発者がクリーンな checkout から再開する通し試験 |

### M02 ビルドの来歴と成果物の指紋

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M02.01 | ある | `development/fingerprint.rs` の `canonical_inputs_produce_a_deterministic_sha256_digest` | なし |
| M02.02 | ある | `source_revision_change_is_classified`、`feature_target_and_toolchain_changes_have_specific_classes` | なし |
| M02.03 | ある | `requested_missing_artifact_fails_closed`、`cli.rs` の `fingerprint_binary_and_library_dispatch_fail_closed_for_missing_artifacts` | なし |
| M02.04 | ある | `secret_like_environment_values_are_never_emitted` | なし |
| M02.05 | 一部 | `.github/workflows/0.2-host-integration.yml` に指紋の手順。`build-provenance/state.json` は BLOCKED のまま | 状態ファイルを今の実態に合わせ、共有 CI が登録を認識することを確かめる |
| M02.06 | 一部 | `release-kernel-provenance.yml`（カーネルの来歴証明） | カーネル以外（rootfs、アプリ、パッチ）を含め、公開物から入力まで辿る |

### M03 ライセンス / SBOM / リリース準拠

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M03.01 | ある | `tools/legal/tests`（重複 JSON キーなどを拒否） | なし |
| M03.02 | ある | `generated_spdx_is_deterministic_except_for_creation_time_and_has_valid_shape` | なし |
| M03.03 | ある | `offline_fixture_scan_parses_lock_metadata_and_sorts_components` | なし |
| M03.04 | ある | `unknown_license_survives_inventory_sbom_and_roundtrip` | なし |
| M03.05 | ある | `sbom_and_notice_outputs_exclude_host_paths_credentials_and_upstream_text` | なし |
| M03.06 | 一部 | `cli.rs` の NOTICE 候補の試験（今回はこの環境で失敗、2章の注1） | 固定したリリースのソースから SBOM / NOTICE 候補を作る手順をリリース工程に組み込む |

### M04 診断 / 観測の土台

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M04.01 | ある | `tools/nagi-cli/src/diagnostics.rs` の秘匿化の試験多数 | なし |
| M04.02 | ある | `tools/nagi-cli/src/diagnostics.rs` の `json_lines_sink_propagates_writer_failures_without_panicking`（#1044）、`crates/nagi-job-scheduler/src/tests.rs` | なし（Host のみ） |
| M04.03 | 一部 | `crash_record_validation_enforces_event_and_recovery_bounds`、`json_lines_sink_writes_one_bounded_redacted_record_per_event`（#1044）、通知の `diagnostics_events_are_rate_limited_to_a_bounded_window` | 共通の診断経路での頻度の上限（記録の大きさの上限は #1044 で入った） |
| M04.04 | 一部 | 上の crash capture の試験。`diagnostics/state.json` は PARTIAL | Linux 上で実際にクラッシュ / 健康状態のスナップショットを作る |
| M04.05 | 一部 | `tools/nagi-cli/src/development.rs` の診断報告は `source_commit` と `source_worktree_dirty` を記録（`diagnostic_report_hashes_logs_and_records_artifact_metadata`）。`tools/nagi-cli/src/diagnostics.rs` の検証報告は `source_commit` を検証 | 報告にビルドの指紋（M02）まで入れ、その試験を足す |
| M04.06 | ない（推測） | 方針は `docs/0.2/DEVELOPMENT_ARCHITECTURE.md`（デバッグログを Activity と呼ばない）にあるが、試験は `tests/` の下を含めて見つからない | 診断の記録が Activity に混ざらないことの試験 |

### M05 システム統合試験の基盤

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M05.01 | ある | `tools/linux-boot/test_boot_acceptance.py` ほか | なし |
| M05.02 | 一部 | `tools/linux-boot/task24_recovery_serials.py` などの失敗注入 | 失敗注入を共通の基盤として再現できる形にする |
| M05.03 | 一部 | `tools/nagi-cli/src/run_receipt.rs`、`tools/nagi-cli/tests/run_receipt_cli.rs` | Linux ゲストの実行結果にソースと成果物の識別を必ず付ける |
| M05.04 | 一部（推測） | `doctor` の試験（`wrong_program_output_is_not_a_pass` など） | Host の fixture の結果を target の PASS と書けない仕組み |
| M05.05 | 一部 | `tools/linux-boot/run_qemu_child.py` などの QEMU 経路。`test-plat-01/state.json` は IN_PROGRESS | 製品の契約を変えずに QEMU アダプタを足せることを示す |
| M05.06 | 一部 | `ci.yml` は `cancel-in-progress: true`（main でも取り消される） | リリース用の実行を取り消されない形で固定のソースに結びつける |

### M06 ローカライズ / 多言語

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M06.01 | ある | `crates/nagi-i18n` の `resolves_first_class_english_and_japanese_messages` | なし |
| M06.02 | ある | `english_fallback_is_used_when_a_selected_entry_is_missing`、`missing_key_is_diagnosed_and_never_exposes_the_raw_key` | なし |
| M06.03 | ある | `rejects_invalid_locale_schema_keys_and_placeholders` ほか | なし |
| M06.04 | ある | 起動試験 `tools/linux-boot/run_main_audit_checks.py` を英語と日本語で実行し、`accounts/system-locale.v1` に選んだ言語が保存され、2つのデスクトップの画面が違うことを確かめた（[run 51360148914](https://github.com/Roy-To/NagiOS/actions/runs/51360148914)、c0db4df）。比べた画面はデスクトップだけで、各アプリの画面は比べていない。ほかに `apps/nagi-settings` の日本語描画の試験 | なし（QEMU の起動イメージ。PID 1 は開発用の設定付き、5章）。Settings で変えた言語がほかのアプリに伝わることは、まだ確かめていない |
| M06.05 | 一部（推測） | `missing_message_diagnostic_preserves_id_across_display_locales`、`sdk/rust/src/app_contract/identity.rs` の `identifier_validation_is_locale_and_path_independent` | 内部 ID が言語に依らないことを横断で確かめる試験 |

### M07 UI デザインシステム

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M07.01 | 一部 | `user/nagi-ui`（84 試験） | 実際のシェルとアプリで部品の見た目と動きが揃うことの参照試験 |
| M07.02 | ある | 起動試験 `tools/linux-boot/run_main_audit_checks.py` は Tab と Enter だけでデスクトップのフォーカスを動かし、各アプリを開く。Tab で次のアプリへ移れたことは、各アプリの入力が Data に保存されたことで確かめた。フォーカスの表示は比べていない（[run 51360148914](https://github.com/Roy-To/NagiOS/actions/runs/51360148914)）。フォーカスの状態は Host の `focus_cannot_be_assigned_to_disabled_targets` ほか | なし（QEMU の起動イメージ。PID 1 は開発用の設定付き、5章） |
| M07.03 | 一部 | `english_and_japanese_layout_use_resolved_text_and_bounded_sizes` | 実アプリで個別の調整なしに両言語が収まることを確かめる |
| M07.04 | 一部 | `accessibility_metadata_keeps_role_name_state_and_keyboard_contract` | 代表アプリの実際の部品にメタデータがあることを確かめる |
| M07.05 | 一部 | `nagi-ui` を使うのは Home/Search、Notes、Calendar、nagi-init など | 一人称アプリが独自の部品を持っていないことの点検 |

### M08 ID・Session・Capability・権限

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M08.01 | 一部 | `crates/nagi-identity-session`、`crates/nagi-capability` の `manifest_to_grant_check_revoke_flow_and_principal_isolation` | Linux 上で別プロファイルの読み取りが失敗することを確かめる |
| M08.02 | 一部 | `confirmed_expiry_reclaims_its_profile_root`、`crates/nagi-c1-session-runtime/tests` | 実サービスの要求で期限切れ / 無効な Session が拒否されることを Linux で確かめる |
| M08.03 | ある | `unknown_capabilities_and_unrequested_access_are_denied_by_default`、`explicit_deny_takes_precedence_over_a_matching_allow` | なし（Host のみ） |
| M08.04 | 一部 | `user/nagi-clipboard` の `attenuation_never_strengthens_rights`、`user/nagi-posix/src/process.rs` の `native_spawn_rights_only_attenuate`（どちらも個別の部品） | Linux の共通の権限経路で、委任後に権限を強められないことの試験 |
| M08.05 | ある | `tests/identity-session/contract.rs`（`crates/nagi-identity-session/src/lib.rs` が `#[path]` で取り込み、2章の実行に含まれる）の `guest_cleanup_only_targets_its_ephemeral_profile`、`restart_retries_guest_cleanup_without_restoring_session_authority`、`pending_guest_cleanup_can_retry_after_the_same_caller_starts_another_session` | なし（Host のみ） |
| M08.06 | 一部 | `principal_supports_ai_and_other_common_actor_kinds`、ジョブの `stale_authorization_denial_preserves_record_events_and_new_cancel_control` | AI と背景ジョブが自分で権限を上げられないことを Linux で確かめる |
| M08.07 | 一部 | `interactive_context_binds_effect_and_profile_root_to_same_caller_and_profile`、`crates/nagi-peer-authenticated-connection` | 代表サービスすべてで要求を認証済みの呼び出し元と Session に結びつける |

### M09 OS の中核と公開 ABI

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M09.01 | 一部 | v0.1.1 の `acceptance.json`、`qemu-release-smoke.yml`（12/21 の main で成功） | 凍結した 0.1 の回帰一式を 0.2 の main で通す |
| M09.02 | 一部 | `crates/nagi-abi` の `bootstrap_channel_syscall_numbers_and_layout_are_stable`（独自カーネル時代の ABI） | Linux 版の公開 ABI / IDL の版と差分を公開する |
| M09.03 | 一部 | `crates/nagi-capability` の権限の試験（Host） | Linux 上で権限の弱化をリリースを止める試験として走らせる |
| M09.04 | 一部（推測） | 方針は AGENTS.md と DEC-042。機械的な確認はない | 製品の方針がカーネル側に入っていないことの点検手段 |
| M09.05 | 一部 | `qemu-release-smoke.yml`（x86-64、v0.1.1 の資産） | 0.2 の main のイメージで同じ確認を続ける |

### M10 システムサービスの IPC 契約

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M10.01 | 一部 | `crates/nagi-init-service-call` の `socket_call_uses_the_existing_carrier_for_request_and_response` | 公開された発見と呼び出しを Linux で確かめる |
| M10.02 | ある | `contract_version_mismatch_is_rejected_independently` | なし（Host のみ） |
| M10.03 | 一部 | `crates/nagi-nipc-v1-stream` の `oversized_declared_payload_is_rejected_before_body_read`、`typed_action_adapter_rejects_malformed_typed_reply_payload` | 形の壊れた要求の試験を増やす（別タスクの fuzz と重なる） |
| M10.04 | 一部（推測） | `crates/nagi-peer-authenticated-connection`（接続相手の資格情報で照合）、`crates/nagi-calendar-search-adapter/tests/contract.rs` の `spoof_and_revoked_publish_are_rejected`（Calendar だけ） | 中身の欄で呼び出し元を偽れないことの、共通の IPC での直接の試験 |
| M10.05 | ある | `correlation_id_mismatch_is_rejected_independently`、取り消しの試験多数 | なし（Host のみ） |
| M10.06 | 一部 | Host の契約試験は今回通過。target は Task24 の1経路だけ | target のサービス呼び出しを受入試験にする |

### M11 Settings / 設定サービス

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M11.01 | ある | `apps/nagi-settings` の `invalid_locale_and_theme_fall_back_independently` ほか | なし |
| M11.02 | 一部 | `settings_store_uses_only_the_owner_issued_scope_for_snapshot_io` | 共通サービスで、許されない範囲への書き込みが失敗する試験 |
| M11.03 | 一部 | `tests/settings-config/precedence.rs` の `overrides_follow_the_selected_user_profile_and_app` | 共通サービスでのプロファイル分離 |
| M11.04 | ある | `truncated_and_single_bit_corruptions_reject_reload_and_block_replacement`、`save_failed_preferences_remain_retryable_until_successful_readback` | なし（Settings アプリの範囲） |
| M11.05 | ない | 版付きの変更通知の仕組みが見つからない | 購読と版付きの変更通知 |
| M11.06 | ない | 言語は Settings アプリから PID1 に写すだけ。通知とモデルの設定は共通サービスにない | 言語・通知・モデルが共通サービスを使う |

### M12 アプリのマニフェスト / パッケージの寿命

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M12.01 | ある | `user/nagi-package`、`user/nagi-init-package-provider` の `parses_real_package_bytes_and_rejects_duplicate_or_missing_manifest_fields` | なし |
| M12.02 | 一部 | `rejects_traversal_and_unsigned_install_without_developer_mode`、`apps/nagi-settings` の `rejects_wrong_identity_name_version_entry_grants_surfaces_and_non_elf` | 一つの公開マニフェストで ID・版・権限の不正を拒否する |
| M12.03 | ある | `rejects_duplicate_single_fields_duplicate_surfaces_and_missing_fields`、`tools/nagi-installer` の `duplicate_capabilities_in_prior_and_target_are_rejected_before_recovery_writes` | なし |
| M12.04 | 一部 | `user/nagi-package` は `tools/nagi-pkg` と `nagi-init-package-provider` が共有。`tools/nagi-installer` は SDK の別の型 | インストーラ・SDK・Home・Supervisor が同じ型を使う |
| M12.05 | ない | 0.1 形式からの移行が見つからない | 0.1 のパッケージ形式の版付き移行 |

### M13 App Supervisor と背景ジョブ

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M13.01 | 一部 | `user/nagi-init/src/supervisor.rs`（起動と終了の記録）、`crates/nagi-system-service-launch` | 起動・準備完了・停止・クラッシュを一貫して観測できるようにする |
| M13.02 | 一部（推測） | `user/libnagi/src/service.rs` の `RestartPolicy` と `CrashLoop`。`user/nagi-init/src/main.rs` の登録は `RestartPolicy::Never` | Linux の監督でクラッシュの繰り返しを止める試験 |
| M13.03 | 一部 | `cancelling_prerequisite_observes_dependent_failure_policies`、`c3_launch_failure_stops_before_c1_recovery` | サービスの依存失敗をアプリ監督でも明示する |
| M13.04 | ある | `crates/nagi-job-scheduler` の `cancellation_propagates_to_child_work_and_timeout_uses_virtual_time` ほか | なし（Host のみ） |
| M13.05 | ある | 取り消しの試験多数（`cancelling_paused_job_is_terminal_idempotent_and_blocks_resume` など） | なし（Host のみ） |
| M13.06 | 一部 | `queued_start_rechecks_handler_authority_without_invoking_provider`、`resume_requires_current_authorization_before_dispatch` | Session の所有と結びつけた確認を Linux で行う |
| M13.07 | ない | target で管理アプリと背景ジョブを起動した記録がない | 参照用の管理アプリと背景ジョブを target で起動する |

### M14 通知サービス

この項目は段階6（条件付き）です。通知の Host 側は別タスクで補強中です。

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M14.01 | ある | `crates/nagi-notification-core`、`tests/notification-core/acceptance.rs`（今回 48 通過） | なし |
| M14.02 | ない | target の通知サービスが見つからない | Linux 上のサービスで発行・照会・既読・却下 |
| M14.03 | 一部 | `profiles_are_isolated_for_query_update_and_action` | target での確認 |
| M14.04 | 一部 | `sensitive_content_is_redacted_before_storage_query_ui_export_and_diagnostics` | target での確認 |
| M14.05 | 一部 | `action_resolution_revalidates_source_and_permission_without_executing_payload` | target での確認 |
| M14.06 | 一部 | `quiet_focus_policy_permit_defer_suppress_and_provider_failure_are_explicit` | 実際の集中モード設定との接続 |
| M14.07 | 一部 | `atomic_commit_rejects_stale_writers_and_nonconsecutive_generations`、`corrupt_store_recovers_to_read_only_empty_state_without_inventing_records` | サービスとして再起動後も状態が残ることを確かめる |
| M14.08 | ない | UI アダプタが見つからない | 代表的な通知を UI に表示する |

### M15 更新 / インストール

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M15.01 | ある | `tools/nagi-installer`（今回 36 通過） | なし |
| M15.02 | 一部 | `crates/nagi-system-service-launch` の `boot_launch_uses_the_installed_package_from_the_reopened_store` | 参照パッケージを target でインストールして起動する |
| M15.03 | 一部 | `interrupted_first_install_recovers_to_empty_then_accepts_retry` ほか | target での中断と回復 |
| M15.04 | 一部 | `interruption_after_inventory_switch_restores_previous_version_on_recovery`、`crates/nagi-slot-manifest` の `trials_may_not_lower_the_rollback_index` | target での切り替え失敗と巻き戻し（システム A/B とアプリは別に） |
| M15.05 | ある | `directory_source_rejects_symlinks`、`corrupt_inventory_and_symlinked_package_sources_fail_closed`、`rejects_traversal_and_unsigned_install_without_developer_mode` | なし（Host のみ） |
| M15.06 | 一部 | `inventory_round_trip_keeps_apps_isolated_and_uninstall_preserves_user_data` | アプリとシステムの更新でデータが残ることを target で確かめる |
| M15.07 | 一部 | `install_plan_is_read_only_and_fresh_install_commits_inventory_atomically`、`inventory_lists_real_slots_and_empty_store_as_empty` | target の一覧が永続状態と一致することを確かめる |
| M15.08 | 一部（推測） | 署名と来歴の確認（`rejects_missing_invalid_or_cross_domain_signatures`） | パッケージの来歴を報告として出す |

### M16 モデル実行 / モデル置き場

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M16.01 | ある | `user/nagi-model-manager` の `cached_digest_never_substitutes_for_actual_hash`、`does_not_install_manifest_without_an_integrity_digest` | なし（Host のみ） |
| M16.02 | 一部 | `capacity_denial_missing_and_corrupt_reopen_are_failure_atomic` | target で登録が再起動後も残ることを確かめる |
| M16.03 | 一部 | `dropping_the_service_unloads_once_and_unload_is_idempotent`、`crates/nagi-model` のメモリ予約の試験 | 方針に沿った読み込み / 解放を target で確かめる |
| M16.04 | ない | Linux のリリースイメージで Granite が応答した証拠がない。`model-runtime/state.json` は PARTIAL | Session に結びついた Granite の実呼び出し |
| M16.05 | ある | `cancellation_timeout_and_bounds_are_structured_errors` ほか | なし（Host のみ） |
| M16.06 | 一部 | `decision_confidence_and_provider_output_never_authorize_actions` | target で特権操作を直接呼べないことを確かめる |
| M16.07 | 一部（推測） | `construction_and_selection_do_not_open_or_load_a_model`、`user/nagi-model-manager/src/runtime.rs` の `exposes_backend_health_and_resource_reporting_and_handles_unavailable_backend` | モデルがない状態で OS 全体が使えることを target で確かめる |

### M17 Resource / Document / Object / Action の共通契約

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M17.01 | 一部 | `apps/nagi-files` の `memory_copy_move_and_rename_preserve_expected_identity`、`user/nagi-search` の `existing_stable_object_id_survives_rename_and_file_store_restart` | 共通モデルの版付き安定 ID を Files と Notes で揃える |
| M17.02 | 一部 | `crates/nagi-action-ipc` の `intent_round_trips_and_rejects_malformed_payloads`（試験 2 件） | 共通の Action スキーマの拒否試験を増やす |
| M17.03 | 一部 | `apps/nagi-files/src/actions.rs` に `ActionRisk::Unknown` の定義だけ。使う試験はない | 危険度不明を安全扱いしないことの試験 |
| M17.04 | ない（推測） | 点検する手段が見つからない（`tools/nagi-pkg/src/contract_tests.rs` の `public_contract_runs_manifest_to_intent_state_and_shutdown_flow` は公開契約が動くことの試験で、隠し API がないことは確かめていない） | 公開契約に一人称専用の隠し API がないことの点検 |
| M17.05 | 一部 | `tests/first-party-integration` の `files_search_and_operations_use_real_service_and_share_activity` | Files と Notes の操作を共通モデルで表す |

### M18 Activity / Transaction / Revision / Checkpoint / Wayback

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M18.01 | ある | `user/nagi-history` の `delegated_revisions_are_filtered_by_actor_not_requester_or_viewer` ほか | なし（Host のみ） |
| M18.02 | ある | `committed_aborted_and_partial_transactions_have_distinct_states` | なし（Host のみ） |
| M18.03 | 一部 | `crates/nagi-wayback` の改ざん検出の試験 | target の Activity が再起動後も残ることを確かめる |
| M18.04 | ある | `user/nagi-history/src/activity.rs` の `redacts_sensitive_metadata_and_never_copies_payload_bytes`、`crates/nagi-wayback/src/tests.rs` の `sensitive_metadata_cannot_store_raw_values_and_payload_state_is_explicit` | なし（Host のみ） |
| M18.05 | 一部 | `checkpoint_record_references_backend_state_and_queries_by_workspace_time_and_object` | 実際の提供者で保存と復元 |
| M18.06 | 一部 | `interrupted_in_place_restore_recovers_the_pre_attempt_workspace` | 実際の提供者での確認 |
| M18.07 | 一部 | `mock_restore_success_updates_state_and_records_restore_activity`（模擬） | 実際の復元で Activity を記録する |
| M18.08 | ある | `irreversible_unknown_failed_and_conditional_actions_do_not_offer_unsafe_undo` | なし（Host のみ） |

### M19 Search / Index / Workspace

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M19.01 | 一部 | `crates/nagi-search-core` の `exact_prefix_substring_and_utf8_title_search_have_stable_order_and_rationale` | target で AI なしの完全一致検索を確かめる |
| M19.02 | 一部 | `notes_search_policy_filters_before_candidate_text_is_returned`、`files_search_respects_the_service_capability_authorizer` | 存在そのものが漏れないことを target で確かめる |
| M19.03 | 一部 | `files_rename_trash_and_restore_replace_search_candidates`、`notes_update_and_delete_replace_search_candidates` | target での差分更新 |
| M19.04 | 一部 | `activity_and_checkpoint_results_keep_distinct_canonical_identity` | 時間で絞る照会の試験 |
| M19.05 | 一部 | `apps/nagi-files` の `workspace_action_adds_a_reference_without_moving_the_file` | 検索基盤の Workspace として target で確かめる |
| M19.06 | 一部（推測） | `user/nagi-search` の意味検索の性能試験。無効化の試験名は見つからない | 意味検索を切っても基本検索が動く試験 |
| M19.07 | 一部 | `user/nagi-search/tests/backend_recovery.rs`、`failed_snapshot_write_keeps_previous_in_memory_and_durable_state` | target で再起動後も残ることを確かめる |

### M20 Context / App Session / Surface

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M20.01 | 一部 | `apps/nagi-files` の `selected_context_snapshot_is_published_through_a_typed_boundary`、`user/nagi-albert/src/assistant_context.rs` | 共通の Context 契約を作る |
| M20.02 | 一部（推測） | `services/nagi-ai/src/browser_context.rs` の `summarize_uses_public_api_and_keeps_logical_context_and_page_untrusted`（Albert の公開 API だけを通してページを受け取る） | 中核がほかのアプリのメモリも読まないことの確認 |
| M20.03 | ない | 論理 Session を再起動で保つ契約が見つからない | 論理 Session の契約と試験 |
| M20.04 | 一部（推測） | Albert の `only_the_assistant_receives_the_page_as_untrusted_context`、`a_refused_request_reads_nothing_from_the_page`（#1033） | Context の取得に権限の絞り込みをかける |
| M20.05 | 一部 | `crates/nagi-desktop-surface-contract`（24 試験、未実行） | 将来の機器の種類を契約に埋め込まないことの確認 |

### M21 SDK / アプリの生態系

この項目は段階6（条件付き）です。`sdk` は別の担当で、#246 は別の PR です。

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M21.01 | 一部 | `samples/hello-nagi` | 公開 SDK だけでツリーの外からビルドする |
| M21.02 | ない | target でのインストールと起動の記録がない | 検証・インストール・起動を Linux で通す |
| M21.03 | ない（推測） | SDK の見本アプリで確かめる試験は見つからない。参考として `user/libnagi/src/launch.rs` に `only_declared_apps_launch_and_grants_follow_live_sessions` があるが、0.1 の起動経路の試験 | 見本アプリが宣言した権限だけを受け取ることの試験 |
| M21.04 | ある | `sdk/rust` の `manifest_contract_rejects_incompatible_sdk_major_version` | なし（未実行） |
| M21.05 | 一部 | `error_envelope_roundtrips_stable_code_and_localization_key` | 生成したバインディングで契約の fixture を往復させる |
| M21.06 | ない | Level 0 から深い統合へ進む見本がない | 段階的な統合の見本 |

### M22 一人称アプリの共通枠組み

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M22.01 | 一部 | `tests/first-party-integration`（Files・Notes・Search・Activity・Wayback） | 重複したローカル型が残っていないかの点検 |
| M22.02 | ある | `tests/first-party-integration`（今回 28 通過） | なし |
| M22.03 | 一部 | 起動試験 `tools/linux-boot/run_main_audit_checks.py` で、Notes・Calendar・Files の入力が実際の Data（ext4）に保存されたことを読み戻して確かめた（[run 51360148914](https://github.com/Roy-To/NagiOS/actions/runs/51360148914)） | Home・Search・Activity・Wayback のアダプタは起動イメージにない |
| M22.04 | 一部 | `notes_feed_search_activity_and_wayback_with_canonical_ids`、`open_follows_the_file_identity_after_a_rename` | target で ID の一致を通しで確かめる |
| M22.05 | 一部 | `agent_files_mutation_fails_closed_without_delegation_provenance`、`apps/nagi-settings` の `product_identity_is_fixed_and_manifest_has_no_broad_grants` | 全一人称アプリの隠し権限の点検 |

### M23 Files 0.2

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M23.01 | 一部 | `apps/nagi-files`（152 試験）。起動試験 `tools/linux-boot/run_main_audit_checks.py` では作成（フォルダ）だけを target で確かめた（[run 51360148914](https://github.com/Roy-To/NagiOS/actions/runs/51360148914)） | 複製・移動・名前の変更・ごみ箱・復元・完全削除を target で確かめる |
| M23.02 | ある | `permanent_delete_requires_a_bound_one_use_confirmation`、`sandbox_permanent_delete_requires_confirmation_and_removes_trash_data` | なし（Host のみ） |
| M23.03 | 一部 | `memory_copy_move_and_rename_preserve_expected_identity` | target での確認 |
| M23.04 | 一部 | `selected_context_snapshot_is_published_through_a_typed_boundary` | 共通 Context への接続（M20） |
| M23.05 | ある | `workspace_action_adds_a_reference_without_moving_the_file` | なし（Host のみ） |
| M23.06 | 一部 | `search_filters_inaccessible_resources_and_keeps_metadata_only_results` | target での確認 |
| M23.07 | 一部 | `activity_and_wayback_hooks_receive_transaction_and_truthful_reversibility`、`agent_mutation_fails_closed_when_activity_is_unavailable` | target での確認 |
| M23.08 | 一部 | `checkpoint_failure_is_visible_and_does_not_fake_checkpoint_success`、`files_read_authorized_rename_captures_a_real_wayback_snapshot` | target での確認 |

### M24 Notes 0.2

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M24.01 | ある | 起動試験 `tools/linux-boot/run_main_audit_checks.py`：作成・保存・閉じる・開き直す・再起動後に本文を書き換えて保存・もう一度再起動して開く。画面の一致に加え、Data の最新の版に題名と書き換えた本文があることを英語と日本語で確かめた（[run 51360148914](https://github.com/Roy-To/NagiOS/actions/runs/51360148914)、c0db4df）。Host では `creates_edits_saves_closes_and_reopens_with_stable_identities` | なし（QEMU の起動イメージ。PID 1 は開発用の設定付き、5章） |
| M24.02 | 一部 | `failed_save_keeps_dirty_content_and_retry_persists_it`、`close_failure_keeps_document_open_and_dirty_until_retry_succeeds` | target での自動保存の障害試験 |
| M24.03 | 一部 | `host_backend_never_overwrites_a_revision_written_by_another_store_instance`。起動試験 `tools/linux-boot/run_main_audit_checks.py` は、Data の版の番号が古い順に並び、最新の版に書き換えがあることを確かめた（[run 51360148914](https://github.com/Roy-To/NagiOS/actions/runs/51360148914)） | 古い版の中身が変わらないことを target で確かめる |
| M24.04 | 一部 | `revision_restore_is_reversible_and_restore_as_copy_gets_new_object_ids` | target での確認 |
| M24.05 | 一部 | `notes_search_policy_filters_before_candidate_text_is_returned` | target での確認 |
| M24.06 | 一部（推測） | `autosave_coalesces_several_edits_and_marks_the_session_clean_only_after_commit`、`user/nagi-history/src/view.rs` の `timeline_groups_by_transaction_filters_and_renders_actor_time_summary_result_and_targets` | Notes の編集が Activity にまとまりで記録されることの直接の試験 |
| M24.07 | 一部 | `albert_page_and_selection_reference_survives_host_persistence` | target で別アプリからの参照を往復させる |

### M25 Activity と Wayback のアプリ

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M25.01 | 一部 | `user/nagi-history` の `activity_views_only_label_the_viewing_user_as_you`。4種類の主体を見分ける試験は見つからない | USER / AGENT / AUTOMATION / SYSTEM を画面で見分ける試験 |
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
| M26.02 | ある | `coming_soon_app_is_not_launchable`、`enter_starts_exactly_the_apps_the_registry_and_the_permissions_allow` | なし（Host のみ） |
| M26.03 | 一部 | `one_query_finds_a_file_and_a_note_and_opens_the_selected_one` | target で実際の提供者を照会する |
| M26.04 | 一部 | `home_drops_workspace_and_continuation_metadata_without_visibility_rights` | target での確認 |
| M26.05 | ある | `a_slow_older_search_does_not_replace_the_newer_rows` | なし（Host のみ） |
| M26.06 | 一部（推測） | 字句検索の試験（Host）。AI を切った状態の明示的な試験は見つからない | AI を切った状態での試験 |
| M26.07 | 一部 | `file_and_note_fixtures_return_typed_open_object_actions`、`an_action_for_another_app_is_refused` | target の UI で型付きの Action を使う |

### M27 Albert / Terminal / 中核体験

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M27.01 | ない | 現在の Linux target で実際の HTTPS サイトを描画した記録がない（旧ゲスト経路は引き継がない） | Servo を固定し、Linux で実サイトを描画する |
| M27.02 | 一部 | `user/nagi-albert/src/assistant_context.rs` の `a_page_that_changes_while_it_is_read_is_not_shared`、`sign_in_details_in_the_address_are_not_shared`（#1033） | target での確認 |
| M27.03 | 一部 | `bookmarking_a_page_again_after_a_restart_keeps_every_bookmark`、`a_page_that_cannot_be_stored_does_not_spoil_the_saved_session` | target での確認 |
| M27.04 | 一部 | `user/nagi-notes` の `albert_page_and_selection_reference_survives_host_persistence` | target で公開契約を通して受け渡す |
| M27.05 | 一部 | `user/nagi-terminal`（#1071）の `parse_rejects_pipes_redirection_variables_and_bad_input`、`lookup_finds_only_commands_in_the_table`。外部プログラムを動かさない作りだが、ファイル・画面・起動の部分はない | 設計書7章の2〜4（専用領域、画面と入力、PID1 からの起動と隔離）と、権限の境界を越えないことの target 試験 |
| M27.06 | ない（推測） | Linux 0.1 にブラウザは含まれない | 対応表の案（振る舞いの等価 fixture）で代替を合意する |

### M28 全体統合 / 安全 / 負荷 / アクセシビリティ

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M28.01 | ない | 基準負荷での試験がない | 基準負荷（4 vCPU / 8 GiB）での OOM 試験 |
| M28.02 | ない | 同上 | 負荷中の操作性の測定 |
| M28.03 | ない | 同上 | 音声の途切れの測定 |
| M28.04 | ない | 同上 | モデル実行が機械を独占しないことの測定 |
| M28.05 | ない | 同上 | ハンドルとメモリの漏れの測定 |
| M28.06 | 一部 | `crates/nagi-capability` の `committed_revoke_and_explicit_deny_survive_failed_checks_and_reload` | 再起動をまたいだ拒否を target で確かめる |
| M28.07 | ない | 同上 | 1サービスのクラッシュで他が壊れないことの注入試験 |
| M28.08 | 一部 | 起動試験 `tools/linux-boot/run_main_audit_checks.py`：同じ Data で3回起動し、保存した文字が残ることを Data から読み戻して確かめた（[run 51360148914](https://github.com/Roy-To/NagiOS/actions/runs/51360148914)） | サービス単体の再起動をまたいだ確認 |
| M28.09 | 一部（推測） | 部品単位では `tests/writer-core/acceptance.rs` の `h01_create_insert_move_delete_and_read_without_ai`、`tests/m24-embedding/contract.rs` の `missing_model_is_reported_as_unavailable`。中核アプリをモデルなしで通した記録はない | AI なしでの通し試験（target） |
| M28.10 | 一部 | 起動試験 `tools/linux-boot/run_main_audit_checks.py` は Notes・Calendar・Files をキーボードだけで操作し、入力が Data に保存されたことまで確かめた（[run 51360148914](https://github.com/Roy-To/NagiOS/actions/runs/51360148914)）。Settings は画面を撮るだけで、合否には入っていない。Host では Settings のキーボード試験、`user/nagi-ui` | Home・Search・Terminal など起動イメージにない中核アプリと、Settings の操作結果を target で確かめる |
| M28.11 | ある | 起動試験 `tools/linux-boot/run_main_audit_checks.py` が英語と日本語の両方で通った（[run 51360148914](https://github.com/Roy-To/NagiOS/actions/runs/51360148914)、c0db4df） | なし（簡易試験の範囲。基準負荷での統合試験は M28 のほかの項目。PID 1 は開発用の設定付き、5章） |
| M28.12 | 一部 | 起動試験 `tools/linux-boot/run_main_audit_checks.py` の `result.json` に、ソースのコミットと起動イメージの各ファイルのハッシュを記録（[run 51360148914](https://github.com/Roy-To/NagiOS/actions/runs/51360148914)） | 基準負荷での統合結果を固定のビルド指紋に結びつける |

### M29 リリースの仕上げ / 文書 / 参照機器

| 項目 | 判定 | 根拠 | 残りの作業 |
| --- | --- | --- | --- |
| M29.01 | 一部 | `release-kernel-provenance.yml`、`tools/nagi-release/verify_draft_provenance.py` | クリーンな checkout から 0.2 のビルドを再現する |
| M29.02 | 一部 | `sdk/README.md`、`docs/0.2` の各文書 | 公開契約ごとの版の文書 |
| M29.03 | 一部 | `docs/releases/linux-0.1-preview.en.md` の Known limitations（0.1 のもの） | 0.2 の既知の制限 |
| M29.04 | 一部 | `tools/legal`（M03） | リリース用の SBOM / NOTICE 候補を作る |
| M29.05 | ない（推測） | 安全上の未解決事項の一覧が見つからない | 安全と権限の欠陥の処置を記録する |
| M29.06 | 一部（推測） | 方針は対応表と M00 の承認文書 | 幅広い機器対応を前提にしていないことの確認 |
| M29.07 | 一部（推測） | `docs/architecture/unified-device-application-model.md`（機器の種類を上位の契約から分ける設計、0.1 の QEMU x86-64 参照機） | 0.2 の x86-64 参照機器計画と、機器固有の振る舞いが上位サービスに漏れないことの確認 |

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

## 5. 起動試験で確かめた項目（2026-12-23 追記）

[#1121](https://github.com/Roy-To/NagiOS/pull/1121) で足した手動のワークフロー `.github/workflows/qemu-main-audit-checks.yml` を、`main` の `c0db4df11f23b256c97dd240db01ba95e32d5fec` で動かしました（[run 51360148914](https://github.com/Roy-To/NagiOS/actions/runs/51360148914)、英語・日本語とも合格）。これをもとに M06.04・M07.02・M24.01・M28.11 を「ある」にし、M22.03・M23.01・M24.03・M28.08・M28.10・M28.12 は「一部」のまま根拠を足しました。

- 試験は `tools/linux-boot/run_main_audit_checks.py` です。同じ Data で3回起動し、2回目の起動の後にメモの本文を書き換えます。合格には画面の一致に加えて、最後に Data（ext4）を読み、メモの題名・最新の版の書き換えた本文・予定の名前・フォルダの名前・選んだ言語が保存されていることが要ります。
- 起動イメージは `tools/linux-boot/build_main_image.py` が試験用の使い捨ての鍵で作り、カーネルは公開済みの v0.1.1 のものです。**PID 1 は開発用の設定（`linux_dev_ws10`・`linux_dev_notes_performance`・`linux_dev_system_mount`）を付けて作られます。** 製品版と同じ PID 1 での確認ではありません。
- QEMU（TCG、4 vCPU、8 GiB、640×480）での結果で、実機での確認ではありません。これは 0.2 の正式な受入の合格ではありません。
- #1121 のレビューの軽微な指摘（3回目の起動の画面比較が書き換えの有無を見ていない、フォルダの確認が種類と場所を見ていない）は残っています。どちらも合格は Data の確認で決まるため、上の判定には響きません。

## 6. この点検の限界

- テスト名と中身の一部から判定しました。試験が項目の条件をすべて満たしているかは、一つずつ深くは読んでいません。
- 「ない」は「今回の探し方では見つからなかった」という意味です。別の名前で実装がある可能性があります。独立レビューの指摘を受け、`tests/<名前>/` の下にあって `#[path]` で各クレートに取り込まれている試験も含め、リポジトリ全体の関数名から「推測」の項目を探し直しました。
- 開いている PR（#1072、#1081、#1082、#785 など）の中身は判定に入れていません。
- 対応表自体が REVIEW NOTE / PROVISIONAL です。対応表が変われば判定も変わります。
