# 0.2 受入対応表の全体点検（2026-12-23、12-24・12-26・12-29 に見直し。2027-01-02 に全203項目を数え直し）

状態: 点検メモ。マイルストーンの PASS を決めるものではありません。0.2 の受入に合格したことを示すものでもありません。

## 1. この文書について

[Linux 0.2 受入対応表](../Nagi_OS_0.2_Linux_Acceptance_Crosswalk.md)の M00〜M30 の受入項目（`Mxx.nn`）を、1項目ずつ今の `main` と GitHub Actions の実行の記録に照合しました。

- 照合した `main`: `4c35407d6b8c691db715b8a45a2009e843a2c2a8`（2027-01-02、#1683 の取り込み）。それまでの版（12/23 の `81913fc`、12/24 の `7ba7d76`、12/26 の `8062f7aa` と `1c31c59`、12/27 の `f6880c81`、12/29 の `40f28ca7`・`3363b5ff`、1/2 の `472e02f0`）での判定は、この版の4章ですべて照合し直しました。
- 照合の方法: 対応表の各項目の文と「Linux acceptance work」を読み、今の `main` で実装と試験を探し、その試験名が Actions の job のログに実行され通った行として出ているかを確かめました。12/26 以降に `main` へ入った PR（511本）は題名で当たりを付け、関係するものは本文と変更を読みました。
- 判定は点検した時点の `main`（`4c35407d`）のものです。その後 `main` に入った #1684（Model Manager の更新の状態遷移）・#1686（開発用の System A/B の読み戻しで復旧後の Identity の行を受け付ける）・#1687（M28 の計測の記録を別の行に出す）は、M16.03・M15.04・M28.01・M28.02 に関わりますが、新しい成功した run がないので判定は変わりません（各行に書きました）。
- `docs/implementation_status.md` は受入判定の根拠に使っていません。
- Actions の artifact の中身は、この点検では読めませんでした。起動試験の結果は、job のログに出た内容だけを根拠にしています。ログに試験名が出ない起動試験（結果を artifact にだけ書くもの）は、job の成否と試験の作り（確認が1つでも失敗すると止まる）から読んだことを行に書きました。

### 判定の意味

| 判定 | 意味 |
| --- | --- |
| ある | その項目が求める範囲を満たす根拠がある。試験が要る項目は、対象の実装と、その試験名が実行され通った Actions の run を照合した。承認や文書で確かめる項目は、その文書で確かめた。 |
| 一部 | 実装か試験の一部だけがある。多くは「Host の試験はあるが、項目が求める Linux の起動イメージ（target）での確認がない」。 |
| ない | 実装も試験も見つからない。 |
| 推測 | 判定に自信がない。読んだ範囲での見立てで、確認が要る。 |

「対象外」は決定で 0.2 の受入範囲から外れた項目です。「ある」の件数には含めません。

この版から、次の決まりで判定しました。

- 根拠は run の番号と試験名で書きます。Actions の run で実行の記録が見つからない試験は、手元で通っていても「ある」の根拠にしません（12/24〜12/26 の手元実行 L・H だけで「ある」にしていた項目は、同じ試験名の run を探し直し、見つからないものは「一部」にしました）。
- 試験ファイルがあるだけの行には「実行記録なし」と書きます。
- 起動した Minagi（QEMU）で確かめたものと、Host だけで確かめたものを「確かめた場所」の列で分けます。QEMU の起動試験は、どれも PID 1 を開発用の設定（`linux_dev_*` などの feature、`scope: development_*`、`release_accepted=false`）で作った起動イメージを使うので、すべて「QEMU（開発用）」と書きます。開発用の起動は正式な受入ではありません。項目が target での確認を求める場合、開発用の起動だけでは「ある」にしていません。
- 「ある」にするのは、項目の文が求める範囲を満たし、さらに対応表のその章の「Linux acceptance work」がその項目に当たる確認を Linux・target・実際の（fixture でない）提供者や画面で求めている場合は、その確認まで済んでいるときだけです。その確認は正式な（リリース設定の）起動イメージで行うもので、開発用の起動や Host の試験では足りません。正式な起動イメージはまだなく、作るには実装が要る（M05.05）ので、該当する項目はすべて「一部」で、残りの種類に (b) が入ります。Host の試験・fixture・CI・版の文書そのものを求める項目（例: M01.01〜M01.05、M02.01〜M02.05、M03.02・M03.05、M12.01〜M12.03、M17.02〜M17.05）は、その章のほかの行と比べたうえで、Host の試験で「ある」にしています。この基準は 1/2 のレビューを受けてそろえたもので、12/24〜1/2 の版より厳しく、前の版で Host の試験（と開発用の起動）だけで「ある」だった39項目を「一部」にしました（3章）。
- QEMU の run の版が今の `main` より古く、その後に関係するファイルが変わったものは「版が古い」と書きます。
- 1章の「判定の意味」の表は、12/24〜1/2 の版から言い回しを変えました。「ある」は「その試験名が実行され通った Actions の run を照合した」と条件を足し、前の版で M00.04 だけに書いていた「承認の文書で確かめる」を、承認や文書で確かめる項目全般（M00.02・M00.04・M29.02・M29.06）に広げ、「一部」の「Linux 実機（target）」は「Linux の起動イメージ（target）」と書き直しました。target は、対応表が参照にする QEMU（x86-64、UEFI）の起動イメージのことで、条件は弱めていません。
- 「残りの種類」の列は、「ある」になるまでに要るものを3つに分けます。(a) 起動して確かめるだけ（製品コードを変えずに、試験の実行・起動試験の追加・Actions での実行で済む）、(b) 実装が要る、(c) 本人の判断が要る。正式な起動イメージでの確認が要る項目は、その起動イメージを作る実装（M05.05）が先に要るので (b) を付けています。6章にまとめます。

### 前提として押さえておくこと

- [M00 の開始承認](M00_WORKSTREAM_CHECKPOINTS.md)では、通知（M14）、SDK（M21）、0.2 のアプリ更新、音声、Writer/Sheets/Slides は「段階6」で、段階2〜4のあとに要否を決める条件付きです。必須範囲は段階0〜5と7です。音声（M28.03）は [DEC-133](../product-decisions/DEC-133-audio-0.2-scope.md) で 0.2 の対象外です。
- Terminal（M27.05）は 0.2 の必須です（[DEC-130](../product-decisions/DEC-130-terminal-0.2-scope.md)）。Terminal と Home は、`tools/linux-boot/build_main_image.py` で開発用の設定を付けたときだけ起動イメージに入ります。
- 公開済みの Linux 0.1 は v0.1.0 と v0.1.1（どちらも prerelease）だけです。0.2 のリリースとタグはありません（2027-01-02 に Releases の API で確認）。
- リポジトリにある `m13`〜`m25` などの名前（例: `user/nagi-init/src/m20_granite.rs`）は 0.1 時代の番号で、0.2 の M 番号とは一致しません。

## 2. 根拠にした実行（2027-01-02 に照合し直し）

4章で引用する主な run です。4章の各行には、その行で使った run 番号と試験名を直接書いています。

### Host の試験

| run | workflow | 版 | 結果 | 主に確かめた中身 |
| --- | --- | --- | --- | --- |
| [53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377) | Nagi CI（ubuntu-host job 164912405660、windows-launcher job 164912405591、task24-release-dev-entry-gate job 164912405547） | `4c35407d`（点検した時点の main の先頭） | 成功 | workspace 全体の試験、`./nagi dev verify`（登録32件・state 25件）、`./nagi test --acceptance --host-only --ci`、`tools/legal`・`tools/nagi-installer`・`apps/nagi-files`・`user/nagi-notes`・`user/nagi-history`・`user/nagi-search`・`crates/nagi-desktop-surface-contract` など、Task24 の Desktop・Settings・Home 通知の試験 |
| [53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259) | Home Search host contracts | `9961d185`（main との差は `crates/nagi-job-scheduler` だけ） | 成功 | `user/nagi-home-search`、`tests/first-party-integration` |
| [53247555686](https://github.com/Roy-To/NagiOS/actions/runs/53247555686) | Standalone crate host tests | `8b4f7762` | 成功 | `nagi-capability`、`nagi-init-service-call`、`nagi-wayback`、`provenance-sbom-contract`、`nagi-nipc-v1-stream`、`nagi-peer-authenticated-connection` |
| [53247555688](https://github.com/Roy-To/NagiOS/actions/runs/53247555688) | Nagi notification core | `8b4f7762` | 成功 | `crates/nagi-notification-core` |
| [53247555497](https://github.com/Roy-To/NagiOS/actions/runs/53247555497) | Terminal host tests | `8b4f7762`（その後 `user/nagi-terminal` は不変） | 成功 | `user/nagi-terminal` の93件（seccomp の試験を含む） |
| [53252357415](https://github.com/Roy-To/NagiOS/actions/runs/53252357415) | Nagi Job Scheduler host | `4c35407d` | 成功 | `crates/nagi-job-scheduler` |
| [53247555528](https://github.com/Roy-To/NagiOS/actions/runs/53247555528) / [53145155299](https://github.com/Roy-To/NagiOS/actions/runs/53145155299) | Calendar product host tests / Calendar Search host contracts | `8b4f7762` / `1cdbff80` | 成功 | Calendar の画面と検索の契約 |
| [53247818178](https://github.com/Roy-To/NagiOS/actions/runs/53247818178) | NDP Developer Platform host checks | `9961d185` | 成功 | 公開 manifest の検証 |
| [53252357362](https://github.com/Roy-To/NagiOS/actions/runs/53252357362) | Product app executables | `4c35407d` | 成功 | 製品アプリの実行ファイル（Terminal の ELF 検査を含む） |
| [53218482132](https://github.com/Roy-To/NagiOS/actions/runs/53218482132) | Nagi synthetic parser regressions | `0deb13f5` | 成功 | `nipc_receive` の fuzz（120秒）ほか |
| [53122425543](https://github.com/Roy-To/NagiOS/actions/runs/53122425543) | Nagi Identity Session Host Contract | `58a14242`（版が古い） | 成功 | `crates/nagi-identity-session`。main の最新の [53247555592](https://github.com/Roy-To/NagiOS/actions/runs/53247555592)（`8b4f7762`）は、依存の `nagi-job-scheduler` のコンパイル失敗（#1683 で修正）で試験まで進まず、その後は workflow の path 条件に当たらないため再実行されていない |
| [53247555514](https://github.com/Roy-To/NagiOS/actions/runs/53247555514) | PID 1 release component tests | `8b4f7762` | release-desktop job は成功、storage-and-identity job は同じコンパイル失敗 | PID 1 の Desktop・Terminal の部品 |
| PR の枝の run | M21 external SDK Linux Host [53244704586](https://github.com/Roy-To/NagiOS/actions/runs/53244704586)（#1668 の head `7f1625d6`）、Servo S-1 Linux Host probe [53161063026](https://github.com/Roy-To/NagiOS/actions/runs/53161063026)（#1664 の head `f7339671`）、Files app context contract [52406962864](https://github.com/Roy-To/NagiOS/actions/runs/52406962864)（#1450 の head）、Release source legal candidates [53111074598](https://github.com/Roy-To/NagiOS/actions/runs/53111074598)（#1657 の head `dc872dac`） | 取り込み済みの PR の版 | 成功 | 対象のファイルがその後 main で変わっていないものだけを根拠にした（例外は各行に書いた） |

### 起動した Minagi（QEMU、すべて開発用）

| run | workflow | 版 | 結果 | 主に確かめた中身 |
| --- | --- | --- | --- | --- |
| [53218519566](https://github.com/Roy-To/NagiOS/actions/runs/53218519566) | Minagi main boot check（毎日） | `0deb13f5` | 成功（既知の失敗だけ） | `run_main_image_flow.py` の英語・日本語（登録・Notes・Calendar・Files・Sign out・再起動後の読み戻し）、`run_main_image_scenarios.py` の edits・power-cut・fast-typing（英日）。data-full・data-full-start は #1119 の既知の失敗。5章 |
| [53220084270](https://github.com/Roy-To/NagiOS/actions/runs/53220084270) | Minagi pinned development candidate（HOME_SEARCH=search） | `0deb13f5` | 成功 | `run_main_image_scenarios.py --scenario home-search-setup --locale en --home-public-result`。Home の横断検索（英語のみ）。5章 |
| [53227330378](https://github.com/Roy-To/NagiOS/actions/runs/53227330378) | Minagi E-4 development Home inference（QUESTION_LOCALE=ja） | `b3b0cfbd` | 成功 | 日本語の質問に Home の AI（Granite）が回答。`scope: development_guest`、`formal_e4_accepted: false`、`generated_tokens: 10`、回答の中身は人が画面で確かめる前提（`human_visual_review_required: true`）。5章 |
| [52761773303](https://github.com/Roy-To/NagiOS/actions/runs/52761773303)、[52415548372](https://github.com/Roy-To/NagiOS/actions/runs/52415548372) | 同（FIVE_APP_INPUT・HOME_NOTIFICATION_DISPLAY・PROFILE_SETTINGS） | 候補 `0c10b4b4`、`3363b5ff`（版が古い） | 成功 | 5アプリのキーとポインターの操作、Home の通知表示、同じ Data での設定の読み戻し（英日） |
| [52407300282](https://github.com/Roy-To/NagiOS/actions/runs/52407300282) | 同（NOTIFICATION_REBOOT） | `0ad27496`（版が古い） | 成功 | 通知の発行、再起動後の既読・却下の保存 |
| [52162854085](https://github.com/Roy-To/NagiOS/actions/runs/52162854085) | 同（PACKAGE_INVENTORY・PACKAGE_BOOTSTRAP_RECOVERY） | `493933c6`（版が古い） | 成功 | 署名済み組込みアプリの在庫の読み戻し、Identity の開始と準備完了 |
| [52437058789](https://github.com/Roy-To/NagiOS/actions/runs/52437058789)、[52458412725](https://github.com/Roy-To/NagiOS/actions/runs/52458412725)、[53073503516](https://github.com/Roy-To/NagiOS/actions/runs/53073503516)、[52440280916](https://github.com/Roy-To/NagiOS/actions/runs/52440280916) | 同（NOTES_ACTIVITY、NOTES_ACTIVITY_REBOOT、NOTES_ACTIVITY_REBOOT_ONLY、NOTES_LOGICAL_REBOOT） | 版が古い | 成功 | Notes の Activity と再起動 |
| [52160927660](https://github.com/Roy-To/NagiOS/actions/runs/52160927660)、[52433258966](https://github.com/Roy-To/NagiOS/actions/runs/52433258966)、[52445004706](https://github.com/Roy-To/NagiOS/actions/runs/52445004706) | 同（FILES_MOVE、FILES_SEARCH_CONSENT、FILES_DELETE_CONFIRMATION） | 版が古い | 成功 | Files の移動、検索の同意、完全削除の確認 |
| [52491276717](https://github.com/Roy-To/NagiOS/actions/runs/52491276717) | 同（TERMINAL_INPUT） | 候補 `63da1a59`（版が古い） | 成功 | Terminal の入力（英日・キーとポインター・2回の起動） |
| [53247555540](https://github.com/Roy-To/NagiOS/actions/runs/53247555540) | M21 external SDK Linux product path | `8b4f7762` | 成功 | SDK の見本アプリ（`scope: development_sdk_sample`、`release_accepted=false`） |
| [52464668339](https://github.com/Roy-To/NagiOS/actions/runs/52464668339)、[51514097697](https://github.com/Roy-To/NagiOS/actions/runs/51514097697) | Minagi main long-use check | `1d4bfe4a`、`7ba7d76b`（版が古い） | 成功 | 同じ起動の中の QEMU のメモリと記述子、30回の保存と再起動 |
| [51906552919](https://github.com/Roy-To/NagiOS/actions/runs/51906552919) | Minagi M28 baseline load probe | `459c0156`（版が古い） | 成功 | 合成負荷の下の4アプリ、ゲストの OOM なし |
| [52760105470](https://github.com/Roy-To/NagiOS/actions/runs/52760105470) | M15 Linux System A/B development（#1578 の head） | `aca8feab`（版が古い） | 成功 | System の A/B の切り替えと戻り |
| [51514918140](https://github.com/Roy-To/NagiOS/actions/runs/51514918140) | Minagi main audit checks | `7ba7d76b`（版が古い。これより新しい run はない） | 成功 | 3回の起動と英日のデスクトップの比較 |
| [52659374097](https://github.com/Roy-To/NagiOS/actions/runs/52659374097) | Minagi release boot smoke | `f4ae8056` | 成功 | 公開済みの v0.1.1 を初回の登録の画面まで起動（0.2 ではない） |

## 3. 集計

| 判定 | 項目数（2027-01-02） | 前の版（1/2 の追補まで） |
| --- | --- | --- |
| ある | 27 | 77 |
| 一部 | 168 | 107 |
| ない | 7 | 18 |
| 対象外 | 1 | 1 |
| 合計 | 203 | 203 |

「推測」と書いた項目は7件で、上の数に含まれます。

「ある」の27件の確かめた場所は、Host だけが23件、文書が4件です。どれも、項目の文と対応表の Linux acceptance work が Host の試験・fixture・CI・文書そのものを求めるもので、同じ章のほかの行（特に同じ Linux acceptance work の文から来る行）と1つずつ比べました。根拠の run は、点検した時点の main（`4c35407d`）の run か、その後 main まで対象のファイルが変わっていない run だけです。起動した Minagi での確認で「ある」にした項目はありません。正式な（リリース設定の）起動イメージがまだないため、target での確認を求める項目はすべて「一部」です（1章）。

### 判定を変えた項目（63件）

前の版で Host の試験（と開発用の起動）だけで「ある」だったもののうち39件は、対応表の Linux acceptance work が target での確認を求めるため、1章の基準で「一部」にしました。理由の欄に「1章の基準」と書いた行です。

| 項目 | 前 → 今 | 理由 |
| --- | --- | --- |
| M00.01 | ある → 一部 | `./nagi dev verify` は通るが、対応表の「clean registry」に対し、古い IN_PROGRESS の state が残る（1章の基準） |
| M00.02 | 一部 → ある | `M00_MIGRATION_LEDGER.md` が 0.1.0・0.1.1 の版と `SHA256SUMS` のハッシュを記録しており、Releases のタグの版と取り直した `SHA256SUMS` のハッシュが一致した（文書）。不変の参照は台帳の commit SHA とハッシュ |
| M03.01 | ある → 一部 | 根拠が手元実行だけだった。リポジトリ全体の `nagi-legal check --root` は PR #1657 の run 53111074598 でしか動いておらず、その後 main で変わった |
| M03.03 | ある → 一部 | リポジトリ全体の走査の根拠が PR #1657 の run 53111074598 だけで、点検した時点の main の記録ではない（M03.01 と同じ）。CI の試験は fixture を走査するだけ |
| M03.04 | ある → 一部 | fixture の試験は通っているが、対応表の M03 の2文目は固定のリリースの source から作る候補の中で unknown・conflicting が見えることを求める（M03.06 と同じ文。1章の基準） |
| M04.01 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M04.02 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M04.06 | ない → 一部 | #1502 の `notes_activity_readback_requires_a_typed_edit_record` が run 53252357377 で通った。Notes 以外と target はまだ |
| M05.01 | ある → 一部 | 1回通ったことは決定性を示さず、harness の実行の決定性を確かめる試験名がない（1章の基準） |
| M05.03 | ある → 一部 | 根拠の run（`0deb13f5`）の後に試験ファイルが変わり、点検した時点の main で Actions に実行の記録がない（M03.01 と同じ） |
| M05.04 | ある → 一部 | 根拠の `test_main_image_evidence.py` は手元実行だけで、Actions の記録がない |
| M06.01 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M06.02 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M06.03 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M06.04 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M06.05 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M07.01 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M07.02 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M07.04 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M08.03 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M08.05 | ある → 一部 | Identity Session が今の main の依存で通った記録がない（最新の成功は `58a14242`） |
| M10.02 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M10.05 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M11.01 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M11.04 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M12.05 | ない → 一部 | 0.1.1 の XAPP v1 を書き換えずに受け入れる試験が run 53252357377 で通った。0.1 形式からの移行の要否は本人の判断 |
| M13.04 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M13.05 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M13.07 | ない → 一部（推測） | 開発用の起動でのアプリ起動（run 52162854085）と、Host での背景 worker の起動（run 53252357415）がある |
| M14.02 | ない → 一部 | 開発用の起動で通知の発行と再起動後の保存を確かめた（run 52407300282、版が古い） |
| M14.08 | ある → 一部 | 根拠が開発用の起動だけ |
| M15.02 | ある → 一部 | 根拠が開発用の起動だけ |
| M15.05 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M15.08 | ある → 一部 | 根拠の試験が手元実行だけで、Actions の記録がない |
| M16.01 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M16.04 | ない → 一部 | run 53227330378 で、開発用の起動の Home が日本語の質問に Granite で回答した。正式な E-4 ではなく、回答の中身は機械では確かめていない |
| M16.05 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M18.01 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M18.02 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M18.04 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M18.08 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M19.06 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M20.01 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M20.04 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M21.04 | ある → 一部 | 対応表の M21 は Rust SDK と C ABI の両方を保つことを求めるが、C ABI（`nagi_sdk.h`）には SDK の版の表記がない（M21.05 と同じ文。1章の基準） |
| M21.05 | ある → 一部 | C と Rust の host client の往復が、#1668 の枝の run 53244704586 にしか記録がなく、その後 main で SDK が変わった（M12.04 と同じ扱い）。Rust 側の4件は run 53252357377 で ok |
| M23.02 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M23.04 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M23.05 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M24.01 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M24.06 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M25.01 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M26.02 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M26.05 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M26.06 | ある → 一部 | Host の試験は通っているが、対応表の Linux acceptance work が target での確認を求める（1章の基準） |
| M27.01 | ない → 一部 | Ubuntu Host の Servo が試験用の HTTPS のページを Albert の枠の下で描いた（run 53161063026）。実際のサイトでも target でもない |
| M28.01 | ない → 一部 | 開発用の起動の合成負荷でゲストの OOM がなかった（run 51906552919、版が古い） |
| M28.02 | ない → 一部 | 同じ run の負荷中の各アプリの初回の画面の変化の時間がある。基準の負荷ではない |
| M28.04 | ない → 一部（推測） | 開発用の E-4 で生成中も Home の画面が更新された（run 53227330378）。独占しないことの計測はない |
| M28.07 | ない → 一部 | Host の障害の切り離しの試験が run 53252357377 で通った。target での注入はない |
| M28.11 | ある → 一部 | 英日の簡易試験は開発用の起動だけ |
| M29.03 | ある → 一部 | 根拠の文書自身が、M29.03 にはリリース候補での確認が残ると書いている |
| M30.07 | ない → 一部 | #1670 で README などを公開済みの範囲と「0.2 は開発中」に合わせた（文書）。0.2 のリリース文書はない |

このほか、手元実行（L・H）だけを根拠にしていた「ある」のうち、M09.04、M12.02、M17.02〜M17.05 などは、同じ試験名が Actions の run で通っていたので、根拠を run に差し替えて「ある」のままにしました。M10.03・M18.05・M18.06・M20.05 は Host の試験が新しく通りましたが、1章の基準で「一部」のままです。M01.06 は、#785 の試験が別の作業場所での再開を確かめていますが、人が別の checkout から再開した記録ではないので、厳しい方に読んで「一部」のままです。

### 大きく足りないところ

1. **正式な（リリース設定の）起動イメージでの受入が、どの項目にもない。** 起動試験はどれも開発用の PID 1 で、`release_accepted=false` です。Home と Terminal は開発用の設定を付けたときだけ起動イメージに入ります。
2. **起動試験の多くは版が古い。** 点検した時点の main（`4c35407d`）に近い起動の記録は `0deb13f5`（1/2 の毎日の試験と Home の横断検索）と `b3b0cfbd`（E-4）だけで、その後 #1668 で起動試験の仕組みと PID 1 の Home の表示が変わりました。
3. **M16.04 のローカル AI は、開発用の起動で10トークンの回答が出たところまで。** 回答の中身は人が画面で確かめる前提で、正式な E-4 ではありません。
4. **M12 のマニフェストが1つにまとまっていない。** 0.1 形式からの移行の要否も決まっていません。
5. **M11 の共通 Settings サービスがない。** Settings アプリの保存は丈夫ですが、言語・通知・モデルが共通サービスを使う形になっていません。
6. **M28〜M30 はほとんど残っている。** 基準の負荷での統合試験、0.2 のリリース成果物、クリーンな環境での再現はまだありません。
7. **Data の空きが 0 の状態では起動しない（#1119）。** 毎日の起動試験で、12/26〜1/2 の8回とも英日で再現しています。空きを作れば同じ Data で起動し、前の内容も残ります（5章）。M24.02 と M28.08 に関わります。
8. **試験はあるが、どの Actions の workflow でも実行されていないものがある。** 例: `tools/linux-boot/test_boot_acceptance.py`、`test_main_image_evidence.py`、`crates/nagi-service-contract`、`crates/nagi-settings-watch-contract`、`crates/nagi-profile-volume-owner`、`crates/nagi-slot-manifest`（feature `sign` が要る）、`crates/nagi-app-context-contract` の大半、Settings の Linux 向けの画面の試験の一部、`qemu-notes-revision-checks.yml`（#1675、run は0件）。これらを根拠にする項目は「ある」にしていません。

## 4. 項目ごとの結果

各行の「確かめた場所」は、QEMU（開発用）・Host・文書の別です。「残りの種類」は (a) 起動して確かめるだけ、(b) 実装が要る、(c) 本人の判断が要る、です（6章）。

### M00 リリース系統の開始と 0.1 の凍結

| 項目 | 判定 | 確かめた場所 | 根拠 | 残りの作業 | 残りの種類 |
| --- | --- | --- | --- | --- | --- |
| M00.01 | 一部 | Host | 点検した時点の main `4c35407d` の Nagi CI ubuntu-host（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)）の `./nagi dev verify` が `PASS development state: 32 registered workstreams, 25 state files validated; branch main at 4c35407d…`。同じ job の `./nagi test --acceptance --host-only --ci` も `PASS=2 FAIL=0` | 対応表の M00 の Linux acceptance work は「clean registry」を求める。`./nagi dev verify` は通るが、`.dev/workstreams/integration-next-phase/state.json`（2026-09-26）と `test-plat-01/state.json`（2026-09-29）は IN_PROGRESS のまま古い。また、登録 32 件のうち state のない 7 件（os-core・platform-apis・first-party-apps・ai-runtime・sdk・developer-tooling・documentation）について、`docs/0.2/M00_MIGRATION_LEDGER.md` 自身が「Resolve them through the relevant owners」と書いている。古い作業の状態と state のない登録をどう閉じるか（本人の判断）を決めて registry を整理し、`./nagi dev verify` をもう一度通す | (a)(c) |
| M00.02 | ある | 文書 | `docs/0.2/M00_MIGRATION_LEDGER.md` が v0.1.0（`712d904b`）と v0.1.1（`fb259400`、`release/0.1`）の版と `SHA256SUMS` の SHA-256、v0.1.1 の再取得の控えの SHA-256 を記録。2027-01-02 に GitHub Releases（gh api の GET）で v0.1.0・v0.1.1 の公開物（各 Release に16件、計32件）と、タグが同じ版を指すこと、`SHA256SUMS` を取り直した SHA-256（`3d5b82e8…`、`25e29191…`）が文書と一致することを確かめた。試験の実行はない（文書と公開物で確かめる項目） | なし（対応表の「immutable reference」には、台帳に記録した commit SHA と `SHA256SUMS` の SHA-256 を当てた。GitHub の Release は `immutable: false` で、タグも動かせるため、Release やタグ自体は不変の参照にならない） | — |
| M00.03 | 一部（推測） | 文書 | `docs/0.2/M00_0_1_REGRESSION_INVENTORY.md` と `M00_MIGRATION_LEDGER.md`。目録の `tests/acceptance/registry.tsv`・`m0_doctor.sh`・`m0_launcher.sh`・`tools/linux-boot/boot_acceptance.py`・`task24_interactive_acceptance.py`・`run_qemu_child.py` は今の main でも v0.1.0 の blob と同じ（2027-01-02 に git で照合）。0.1 の回帰 `M0-DOCTOR`・`M0-LAUNCHER` は [run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)（`4c35407d`）で PASS | 0.1 の受入の条件を弱めた変更がないことを機械的に確かめる試験（目録の blob との照合など）を足す。`release/0.1` は GitHub の branch の API で `protected: false`（台帳は「保護する」と書く）で、保護するかを決める | (a)(c) |
| M00.04 | ある | 文書 | `docs/0.2/M00_WORKSTREAM_CHECKPOINTS.md`（Integration Owner が 2026-12-17 にレーン A〜G の開始を承認）。試験の実行はない（承認の文書で確かめる項目） | なし（古い `state.json` が registry に残る件は M00.01 の残り） | — |

### M01 開発の土台

| 項目 | 判定 | 確かめた場所 | 根拠 | 残りの作業 | 残りの種類 |
| --- | --- | --- | --- | --- | --- |
| M01.01 | ある | Host | `development::tests::registry_and_active_workstream_state_validate_from_repository`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660) ubuntu-host、`4c35407d`）と `./nagi dev verify` の PASS | なし | — |
| M01.02 | ある | Host | `registry_validation_rejects_duplicate_ids_branches_dependencies_and_unsafe_paths`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、`4c35407d`） | なし | — |
| M01.03 | ある | Host | `validator_rejects_unknown_status_and_missing_next_action` と `./nagi dev verify`（25 state files validated）（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、`4c35407d`） | なし | — |
| M01.04 | ある | Host | `tools/nagi-cli/tests/cli.rs` の `dev_status_resume_and_verify_read_the_registered_workstream`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660) ubuntu-host と windows-launcher の [job 164912405591](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405591)、`4c35407d`） | なし | — |
| M01.05 | ある | Host | `development::tests::state_loading_rejects_symlinks_that_escape_the_repository`、`registry_validation_rejects_duplicate_ids_branches_dependencies_and_unsafe_paths`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、`4c35407d`） | なし | — |
| M01.06 | 一部 | Host | #785（2026-12-27 に main へ）で `dev_status_resume_and_verify_read_the_registered_workstream` が、新しく作った空の Git 作業場所に登録表と state だけを commit し、状態・再開・検証が通ること、state を消すと検証と再開が失敗すること、Git から戻すと同じ再開の出力になることを確かめる。[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)（`4c35407d`）で ok | 人が別の clean checkout から、commit した state だけで作業を再開した記録を残す（厳しい方に読み、試験で作った別の作業場所での再現だけでは「ある」にしない） | (a) |

### M02 ビルドの来歴と成果物の指紋

| 項目 | 判定 | 確かめた場所 | 根拠 | 残りの作業 | 残りの種類 |
| --- | --- | --- | --- | --- | --- |
| M02.01 | ある | Host | `development::fingerprint::tests::canonical_inputs_produce_a_deterministic_sha256_digest`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、`4c35407d`） | なし | — |
| M02.02 | ある | Host | `source_revision_change_is_classified`、`feature_target_and_toolchain_changes_have_specific_classes`、`artifact_content_change_is_a_distinct_mismatch`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、`4c35407d`） | なし | — |
| M02.03 | ある | Host | `development::fingerprint::tests::requested_missing_artifact_fails_closed`、`cli.rs` の `fingerprint_binary_and_library_dispatch_fail_closed_for_missing_artifacts`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、`4c35407d`） | なし | — |
| M02.04 | ある | Host | `development::fingerprint::tests::secret_like_environment_values_are_never_emitted`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、`4c35407d`） | なし | — |
| M02.05 | ある | Host | 共有の Nagi CI が登録済みの作業を認識する。[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)（`4c35407d`）の ubuntu-host で `./nagi dev verify` が登録32件・state 25件を PASS、windows-launcher（[job 164912405591](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405591)）で `registered_workstream_validator_reports_verified_state` が ok。採用の経緯は #1665 の文書 | なし（Host の範囲。公開物から入力への追跡は M02.06） | — |
| M02.06 | 一部 | Host | カーネルだけ `release-kernel-provenance.yml` がある（タグでしか動かず、Actions の実行記録なし）。#1337（別の clean checkout で Host の fixture を作り比べる）、#1474（CLI と開発用 PID 1 の再現の条件の文書）、#1671（System image の再現の CI job。`4c35407d` の run 53252357377 では `m29-system-image-reproducibility` は skipped） | カーネル以外（rootfs、アプリ、パッチ、System・Data の image）も含め、0.2 の公開物から正確な入力までたどる仕組みと、その実行記録。まだない 0.2 のリリース（のコミット・タグ・成果物）が前提で、どの版をリリースにするかは本人の判断（M30.02） | (b)(c) |

### M03 ライセンス / SBOM / リリース準拠

| 項目 | 判定 | 確かめた場所 | 根拠 | 残りの作業 | 残りの種類 |
| --- | --- | --- | --- | --- | --- |
| M03.01 | 一部 | Host | リポジトリ全体への `nagi-legal check --root` は、Release source legal candidates の [run 53111074598](https://github.com/Roy-To/NagiOS/actions/runs/53111074598/job/164464928136)（#1657 の PR の run。記録の版は #1657 の head `dc872dac`。#1657 は main へ取り込み済み）で `Structural check errors: 0`、`PASS: no structural inventory or SPDX profile errors`（部品385件、うち不明 378件は REVIEW として表示）。その後 main で `user/nagi-servo-embed-probe/Cargo.toml` が変わったため、今の main での実行記録にはならない。main の Nagi CI の `tools/legal` の試験は fixture を読むもので、リポジトリのメタデータは読んでいない | 今の main で `nagi-legal check --root .` を Actions で実行した記録を残す（main の CI に入れる、または同じ workflow を main で動かす） | (a) |
| M03.02 | ある | Host | `generated_spdx_is_deterministic_except_for_creation_time_and_has_valid_shape`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、`4c35407d`） | なし（対応表の M03 の Linux acceptance work の1文目「deterministic fixtures」に当たり、fixture の試験そのものを求める。2文目の固定のリリースの source からの候補は M03.04・M03.06 の残り） | — |
| M03.03 | 一部 | Host | `offline_fixture_scan_parses_lock_metadata_and_sorts_components`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、`4c35407d`）。リポジトリ全体の走査も [run 53111074598](https://github.com/Roy-To/NagiOS/actions/runs/53111074598/job/164464928136)（`dc872dac`）で完走 | 点検した時点の main で、リポジトリ全体に `nagi-legal check --root .` を Actions で実行した記録を残す（M03.01 と同じ。run 53111074598 は #1657 の PR の run で、その後 main で変わったため、点検した時点の main の記録にはしない。CI の `offline_fixture_scan_parses_lock_metadata_and_sorts_components` は一時的な fixture を走査するだけで、リポジトリは読まない） | (a) |
| M03.04 | 一部 | Host | `tools/provenance-sbom-contract/tests/contracts.rs` の `unknown_license_survives_inventory_sbom_and_roundtrip`（Standalone crate host tests [run 53247555686](https://github.com/Roy-To/NagiOS/actions/runs/53247555686/job/164897046570)、`8b4f7762`。その後 main までこのクレートは変わっていない）。conflicting の側は、`tools/legal/tests/acceptance.rs` の `conflicting_duplicate_identity_is_detected`（`license_status` が `conflict` になり、`CONFLICTING_COMPONENT_IDENTITY` を出す）が [run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)（`4c35407d`）で ok | 対応表の M03 の Linux acceptance work の2文目は、固定のリリースの source から作る SBOM・NOTICE の候補の中で unknown・conflicting が見えるままであることを求める（M03.06 と同じ文）。fixture の試験は通っている。リリースの固定の source から作った候補で、unknown・conflicting が見えることを確かめる。まだない 0.2 のリリース（のコミット・タグ・成果物）が前提で、どの版をリリースにするかは本人の判断（M30.02） | (a)(b)(c) |
| M03.05 | ある | Host | `sbom_and_notice_outputs_exclude_host_paths_credentials_and_upstream_text`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、`4c35407d`） | なし（対応表の M03 の Linux acceptance work の1文目「parser/redaction negatives」に当たり、伏せ字の否定の試験そのものを求める。2文目の固定のリリースの source からの候補は M03.04・M03.06 の残り） | — |
| M03.06 | 一部 | Host | #1543 の `.github/workflows/release-source-legal-candidates.yml` は、版のタグで clean checkout・lock 固定・commit 時刻固定のまま source SPDX・NOTICE 候補・`SHA256SUMS` を2回作って一致を確かめる。PR の経路では [run 53111074598](https://github.com/Roy-To/NagiOS/actions/runs/53111074598/job/164464928136)（`dc872dac`、その後 `tools/legal` と workflow は不変）で2回とも `OK` で一致。タグで動いた記録はない（v0.1.x は除外。0.2 のタグはまだない） | リリースのタグ（または同等の固定版）で動かして候補を保存した記録を残す。候補は source だけなので、カーネル・rootfs・アプリ・モデルの条項を含める。まだない 0.2 のリリース（のコミット・タグ・成果物）が前提で、どの版をリリースにするかは本人の判断（M30.02） | (a)(b)(c) |

### M04 診断 / 観測の土台

| 項目 | 判定 | 確かめた場所 | 根拠 | 残りの作業 | 残りの種類 |
| --- | --- | --- | --- | --- | --- |
| M04.01 | 一部 | Host | `tools/nagi-cli/src/diagnostics.rs` の `event_rendering_redacts_sensitive_fields_and_inline_credentials`、`secret_json_members_cover_normalized_keys_and_complete_values` ほか（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、`4c35407d`） | 対応表の M04 の Linux acceptance work は、障害の注入・伏せ字・上限のある出力先を Linux で示すことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M04.02 | 一部 | Host | `json_lines_sink_propagates_writer_failures_without_panicking`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)）、`crates/nagi-job-scheduler` の `diagnostic_sink_panic_is_best_effort_after_claim`・`diagnostic_sink_panic_during_progress_does_not_fail_provider_outcome`（Nagi Job Scheduler host [run 53252357415](https://github.com/Roy-To/NagiOS/actions/runs/53252357415/job/164912343382)、`4c35407d`） | 対応表の M04 の Linux acceptance work は、障害の注入・伏せ字・上限のある出力先を Linux で示すことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M04.03 | 一部 | Host | 大きさの上限は `json_lines_sink_writes_one_bounded_redacted_record_per_event`・`crash_record_validation_enforces_event_and_recovery_bounds`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)）。頻度の上限は部品ごと: Scheduler の `progress_is_rate_limited_bounded_and_redacted_by_construction`・`progress_rate_limit_uses_elapsed_time_near_the_maximum_timestamp`・`diagnostic_dispatch_queue_is_bounded_while_sink_blocks`（[run 53252357415](https://github.com/Roy-To/NagiOS/actions/runs/53252357415/job/164912343382)、#1379・#1509）、通知の `diagnostics_events_are_rate_limited_to_a_bounded_window`（[run 53247555688](https://github.com/Roy-To/NagiOS/actions/runs/53247555688/job/164897046228)、`8b4f7762`） | 共通の診断経路（`tools/nagi-cli/src/diagnostics.rs`）に頻度の上限を入れ、その試験を足す | (b) |
| M04.04 | 一部 | Host | #1507 の `tools/nagi-cli/tests/host_crash_snapshot.rs` の `host_child_abort_produces_readable_crash_and_health_snapshots`（子の異常終了から crash と health のスナップショットを作って読み戻す。Ubuntu の [run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、`4c35407d`）。`diagnostics/state.json` は PARTIAL | 起動した Minagi の中で crash と health のスナップショットを作り、残す（#1507 自身がゲストでの取得と製品での保存を未了と書く） | (b) |
| M04.05 | 一部 | Host | `development.rs` の `diagnostic_report_hashes_logs_and_records_artifact_metadata`（`source_commit`・`source_worktree_dirty` を記録）、`diagnostics.rs` の `deterministic_report_serialization_preserves_host_and_vm_distinction`（`source_commit` を持つ）（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、`4c35407d`）。診断の報告にビルドの指紋（M02）は入っていない（`development.rs`・`diagnostics.rs` に fingerprint を報告へ入れる処理なし） | 報告に M02 のビルドの指紋を入れ、その試験を足す | (b) |
| M04.06 | 一部 | Host | #1502 の `user/nagi-history/tests/notes_activity_diagnostics.rs` の `notes_activity_readback_requires_a_typed_edit_record`（サービスの記録と診断の記録を、単独でも Activity の後ろに付けても Notes の Activity として読まないことを確かめる。[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、`4c35407d`）。方針は `docs/0.2/DEVELOPMENT_ARCHITECTURE.md` | Notes の decoder だけが対象。Files・Home など他の Activity の書き手と、起動した Minagi での確認がない。正式な起動イメージは M05.05 の実装が要る | (a)(b) |

### M05 システム統合試験の基盤

| 項目 | 判定 | 確かめた場所 | 根拠 | 残りの作業 | 残りの種類 |
| --- | --- | --- | --- | --- | --- |
| M05.01 | 一部 | Host | [run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)（`4c35407d`）の ubuntu-host で `test_task24_*.py`（79件）、`test_run_qemu_child.py` ほかの `tools/linux-boot` の補助試験、`./nagi test --acceptance --host-only --ci`（`PASS=2 FAIL=0`）が通った。同じ job の `nagi_cli` の `diagnostics::tests::deterministic_report_serialization_preserves_host_and_vm_distinction` も ok だが、これは決まった入力から作った報告の JSON が同じになることだけを確かめ、harness の実行そのものが決定的かは確かめない | 1回通ったことは「決定的に動く」ことを示さず、harness の実行の決定性を確かめる試験名がない（旧表が挙げた `tools/linux-boot/test_boot_acceptance.py` は、今もどの Actions の workflow でも動いていない）。同じ入力で harness が同じ結果を出すことを確かめる試験（`test_boot_acceptance.py` など）を Actions で実行する | (a) |
| M05.02 | 一部 | QEMU（開発用）と Host | 毎日の main boot check [run 53218519566](https://github.com/Roy-To/NagiOS/actions/runs/53218519566/job/164803421133)（`0deb13f5`、開発用の PID 1）の `power-cut` が英語・日本語とも `passed: true`。`data-full`・`data-full-start` は #1119 の既知の失敗（`starts with Data full: false`）。Host は `tools/linux-boot/task24_recovery_serials.py` などの失敗注入（`test_task24_*.py`、[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)） | 電源を切る瞬間が書き込みの前か後かは毎回同じにならない（結果に記録される）。サービス単位の失敗注入を共通の基盤にする | (b) |
| M05.03 | 一部 | QEMU（開発用）と Host | `pinned_candidate_receipt.py` が source・workflow source・run_id・attempt・成果物のハッシュを受領記録に書き、照合する。その試験 `test_pinned_candidate_receipt.py`（28件 OK）を、Minagi pinned development candidate [run 53220084270](https://github.com/Roy-To/NagiOS/actions/runs/53220084270/job/164808361226)（`0deb13f5`）が実行し、同じ run が受領記録の開始と完了を書いた（`Wrote pinned candidate completion receipt.`）。版が古い: その後 #1668 で試験ファイルが2行変わった（実装は不変） | 点検した時点の main の `test_pinned_candidate_receipt.py` を Actions で実行した記録を残す（根拠の run は `0deb13f5` で、その後 #1668 で試験ファイルが変わった。M03.01 と同じ扱い） | (a) |
| M05.04 | 一部 | Host | `tools/linux-boot/test_main_image_evidence.py` の `require_guest_check()` の試験（`host_fixture`・`product_acceptance`・不明な scope を拒否）は、旧表の 12/26 の手元実行（H）だけで、Actions の実行記録なし。Actions では [run 53220084270](https://github.com/Roy-To/NagiOS/actions/runs/53220084270/job/164808361226) の `test_pinned_candidate_receipt.py` の `test_failed_outer_run_does_not_credit_unverified_guest_evidence`（`host_fixture` の結果を合格に数えない）が OK。E-4 [run 53227330378](https://github.com/Roy-To/NagiOS/actions/runs/53227330378/job/164831963081)（`b3b0cfbd`）の記録は `scope: development_guest`、`formal_e4_accepted: false` | `test_main_image_evidence.py` を今の main で Actions で実行した記録を残す（#1668 で 205 行変わっている） | (a) |
| M05.05 | 一部 | QEMU（開発用） | `tools/linux-boot` の QEMU の経路（`run_main_image_flow.py`、`run_qemu_child.py` など）。毎日の [run 53218519566](https://github.com/Roy-To/NagiOS/actions/runs/53218519566/job/164803421133)（`0deb13f5`）は PID 1 に開発用の設定（`linux_dev_ws10` など）を付けて作る。Release boot smoke [run 52659374097](https://github.com/Roy-To/NagiOS/actions/runs/52659374097)（`f4ae8056`）は公開済みの v0.1.1 の成果物をそのまま QEMU で起動（0.2 ではない）。`test-plat-01/state.json` は IN_PROGRESS | 0.2 のリリース設定の起動イメージを、製品の契約を変えずに同じ QEMU の経路で動かせることを示す（今の main の起動試験は開発用の設定が要る） | (b) |
| M05.06 | 一部 | 文書 | `ci.yml` は #1569 で、取り消すのを PR の1回目だけにした（main への push では取り消さない）。`release-kernel-provenance.yml`・`release-source-legal-candidates.yml` はタグで動き、取り消しの設定がない。`qemu-pinned-candidate.yml` は `cancel-in-progress: false` で候補の SHA に結び付く。ただし Release kernel provenance は実行記録がなく、0.2 のリリース成果物を作る workflow もない | 0.2 のリリース用の実行を、取り消されない形で固定の source と成果物の記録に結び付け、実際に1回動かす。まだない 0.2 のリリース（のコミット・タグ・成果物）が前提で、どの版をリリースにするかは本人の判断（M30.02） | (a)(b)(c) |

### M06 ローカライズ / 多言語

| 項目 | 判定 | 確かめた場所 | 根拠 | 残りの作業 | 残りの種類 |
| --- | --- | --- | --- | --- | --- |
| M06.01 | 一部 | Host | `crates/nagi-i18n` の `localizer::tests::resolves_first_class_english_and_japanese_messages`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、`4c35407d`） | 対応表の M06 の Linux acceptance work は、実際の英日の画面の簡易試験と、Settings の言語がほかのアプリに伝わることを Linux で確かめることを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M06.02 | 一部 | Host | `english_fallback_is_used_when_a_selected_entry_is_missing`、`missing_key_is_diagnosed_and_never_exposes_the_raw_key`、#1387 の `blank_selected_entry_falls_back_without_trimming_nonblank_text`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、`4c35407d`。Terminal 側は Terminal host tests [run 53247555497](https://github.com/Roy-To/NagiOS/actions/runs/53247555497/job/164897045898)、`8b4f7762`） | 対応表の M06 の Linux acceptance work は、実際の英日の画面の簡易試験と Settings の伝わり方を Linux で求め、fallback・壊れたカタログ・ID の不変も「plus」でそこに並べている。厳しい方に読み、これも実際の画面での確認に含めた。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M06.03 | 一部 | Host | `catalog::tests::rejects_invalid_locale_schema_keys_and_placeholders` ほか（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、`4c35407d`） | 対応表の M06 の Linux acceptance work は、実際の英日の画面の簡易試験と Settings の伝わり方を Linux で求め、fallback・壊れたカタログ・ID の不変も「plus」でそこに並べている。厳しい方に読み、これも実際の画面での確認に含めた。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M06.04 | 一部 | QEMU（開発用）と Host | QEMU（すべて開発用の PID 1）: 毎日の main boot check [run 53218519566](https://github.com/Roy-To/NagiOS/actions/runs/53218519566/job/164803421133)（`0deb13f5`）で `run_main_image_flow.py` と edits・power-cut・fast-typing が英語・日本語とも合格。pinned candidate [run 52761773303](https://github.com/Roy-To/NagiOS/actions/runs/52761773303/job/163305657738)（候補 `0c10b4b4`、FIVE_APP_INPUT・HOME_NOTIFICATION_DISPLAY・PROFILE_SETTINGS）で英語・日本語の Home の通知の字形をキーとポインターの両方で照合して合格。E-4 [run 53227330378](https://github.com/Roy-To/NagiOS/actions/runs/53227330378/job/164831963081)（`b3b0cfbd`）で日本語の質問（`question_locale: ja`）。英日のデスクトップ画面の比較は audit checks [run 51514918140](https://github.com/Roy-To/NagiOS/actions/runs/51514918140)（`7ba7d76b`、版が古い）。Host: `localized_product_screen_renders_japanese_storage_state`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)）、Desktop の `saved_settings_change_the_language_and_theme_but_not_the_focus`（[job 164912405547](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405547)）、`search_renders_notes_and_files_results_in_both_locales_at_bounded_sizes`（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894498)） | 対応表の M06 の Linux acceptance work は、実際の英日の画面の簡易試験と、Settings の言語がほかのアプリに伝わることを Linux で確かめることを求める。Settings で変えた言語が全アプリに伝わることは、起動した Minagi ではまだ確かめていない。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M06.05 | 一部 | Host | `cross_app_internal_ids_remain_locale_neutral`（#1184。Home Search host contracts [run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894498) の first-party-integration、`9961d185`。その後 main まで不変）、`missing_message_diagnostic_preserves_id_across_display_locales`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、`4c35407d`） | 対応表の M06 の Linux acceptance work は、実際の英日の画面の簡易試験と Settings の伝わり方を Linux で求め、fallback・壊れたカタログ・ID の不変も「plus」でそこに並べている。厳しい方に読み、これも実際の画面での確認に含めた。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |

### M07 UI デザインシステム

| 項目 | 判定 | 確かめた場所 | 根拠 | 残りの作業 | 残りの種類 |
| --- | --- | --- | --- | --- | --- |
| M07.01 | 一部 | Host | Desktop の `shell_painter_matches_the_shared_focus_outline_reference`（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894498)、`9961d185`）、Files の `surface_canvas::tests::files_painter_matches_the_shared_focus_outline_reference`・`files_selection_moves_the_same_focus_outline_to_the_selected_row`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、`4c35407d`） | 対応表の M07 の Linux acceptance work は、共通の部品・焦点・アクセシビリティを、実際のシェルとアプリで英日とも確かめることを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M07.02 | 一部 | QEMU（開発用）と Host | QEMU（開発用）: pinned candidate [run 53220084270](https://github.com/Roy-To/NagiOS/actions/runs/53220084270/job/164808361226)（`0deb13f5`、英語のみ）の `home-search-setup` が Tab でデスクトップの Sign out に焦点を移し、焦点枠の画素を確かめる（`home-signout-focused`）。[run 52761773303](https://github.com/Roy-To/NagiOS/actions/runs/52761773303/job/163305657738) でキー入力だけの経路で5アプリを英日とも操作。版が古い: その後 #1668 で `run_main_image_scenarios.py` が少し変わった（焦点の判定は不変）。Host: `nagi-ui` の `focus::tests::focus_cannot_be_assigned_to_disabled_targets`・`modal_focus_scope_contains_tab_traversal_and_restores_the_opener`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)）、Desktop の `focus_border_follows_the_selected_tile`（[job 164912405547](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405547)） | 対応表の M07 の Linux acceptance work は、共通の部品・焦点・アクセシビリティを、実際のシェルとアプリで英日とも確かめることを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M07.03 | 一部 | QEMU（開発用）と Host | Host: Home/Search `search_renders_notes_and_files_results_in_both_locales_at_bounded_sizes`（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894498)）、Calendar `japanese_and_unbroken_text_wrap_inside_the_surface`・`narrow_details_keep_whole_glyphs_out_of_the_right_gutter`（[run 53247555528](https://github.com/Roy-To/NagiOS/actions/runs/53247555528/job/164897045863)）、Notes `key_hints_are_readable_on_a_narrow_surface`・Files `long_resource_rows_keep_distinct_name_endings_and_hit_targets`・Albert `a_cut_japanese_title_stays_inside_its_tab`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)）、Terminal `narrow_terminal_preserves_error_markers_without_drawing_partial_cells`（[run 53247555497](https://github.com/Roy-To/NagiOS/actions/runs/53247555497/job/164897045898)）。Settings の `long_english_status_wraps_inside_the_surface_without_overlapping_rows`・`japanese_long_status_stays_complete_within_the_three_line_area` は実行記録なし。QEMU（開発用）: [run 52761773303](https://github.com/Roy-To/NagiOS/actions/runs/52761773303/job/163305657738) で Home の固定 320×200 の通知2行を英日で照合 | 試験のない画面（Settings の長文、Desktop のログイン・Unlock、Activity など（推測））を狭い幅と長い英日の文で確かめ、Settings の上の2件を Actions で動かす。起動した Minagi で残りの画面が収まることを確かめる | (a)(b) |
| M07.04 | 一部 | Host | Home の `surface::home_tests::each_app_has_a_role_a_name_and_its_reason`、Search の `surface::tests::field_metadata_matches_the_drawn_field`（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894254)、`9961d185`）、`search_components_expose_accessibility_metadata_and_roving_focus`（[job 164897894498](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894498)） | 対応表の M07 の Linux acceptance work は、共通の部品・焦点・アクセシビリティを、実際のシェルとアプリで英日とも確かめることを求める。支援技術に伝わることも確かめる。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M07.05 | 一部 | Host | 共有の `nagi-ui` の焦点枠（#1214）を使う: Calendar `the_focus_outline_follows_only_the_selected_agenda_row`・`the_calendar_does_not_draw_a_focus_color_if_the_agenda_row_has_no_room`（[run 53247555528](https://github.com/Roy-To/NagiOS/actions/runs/53247555528/job/164897045863)、`8b4f7762`）、Notes `a_single_line_editor_draws_only_its_shared_focus_outline_and_caret`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)）、Settings `initial_frame_uses_desktop_assigned_correlation_id`（共有の焦点枠の fixture と全画面を照合。[job 164912405547](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405547)）、Files・Desktop は M07.01。一方 `user/nagi-terminal` と `user/nagi-albert` は `nagi-ui` に依存せず、Albert は `chrome_surface.rs` で自前の焦点の輪を描く | Terminal と Albert が共有の部品を使う形にする（またはその必要がないことを決める）。起動した Minagi の実画面で確かめる | (b)(c) |
### M08 ID・Session・Capability・権限

| 項目 | 判定 | 確かめた場所 | 根拠 | 残りの作業 | 残りの種類 |
| --- | --- | --- | --- | --- | --- |
| M08.01 | 一部 | Host | `crates/nagi-capability` の `manifest_to_grant_check_revoke_flow_and_principal_isolation`（[run 53247555686](https://github.com/Roy-To/NagiOS/actions/runs/53247555686)、8b4f7762、Standalone crate host tests の crates/nagi-capability job）。Identity の `contract::entropy_failure_and_cross_user_profile_use_fail_closed`、`contract::settings_object_is_isolated_between_two_live_profiles_of_one_user`（[run 53122425543](https://github.com/Roy-To/NagiOS/actions/runs/53122425543)、58a14242。版が古い: その後依存の nagi-capability と nagi-job-scheduler が変わり、8b4f7762 の [run 53247555592](https://github.com/Roy-To/NagiOS/actions/runs/53247555592) は nagi-job-scheduler のコンパイル失敗で試験まで進んでいない）。起動した Minagi での2つ目の Profile の読み取り拒否は、`home_search_frames.py` の `capture_profile_search` が定義だけで、どの起動試験からも呼ばれていない | 起動した Minagi で別 Profile の読み取りが失敗することを確かめる起動試験を足して実行する。今の main で Identity Session を実行して通す。正式な起動イメージは M05.05 の実装が要る | (a)(b)（推測: 2つ目の Profile を画面から作る経路の有無は未確認） |
| M08.02 | 一部 | Host | Identity の `service::durable_store_failure_tests::confirmed_expiry_reclaims_its_profile_root`、`contract::durable_expiry_stays_revoked_after_restart`、`contract::issued_identity_and_profile_handle_expire_without_a_fresh_resolve`、`contract::storage_handle_is_profile_and_session_scoped_and_stale_use_is_denied`、`runtime_durable_auth_tests::actual_account_record_authenticates_a_durable_c1_session_and_logout_revokes_it`（[run 53122425543](https://github.com/Roy-To/NagiOS/actions/runs/53122425543)、58a14242、版が古い）。capability の `evaluator::tests::session_grant_is_bound_to_the_named_session_and_expiry_is_enforced`（[run 53247555686](https://github.com/Roy-To/NagiOS/actions/runs/53247555686)、8b4f7762）。PID 1 の `settings_owner::tests::a_lost_session_or_child_never_gets_an_applied_reply`（[run 53247555514](https://github.com/Roy-To/NagiOS/actions/runs/53247555514) の release-desktop job、8b4f7762、job は成功） | 実サービスの要求で期限切れ・無効な Session が拒否されることを起動した Minagi で確かめる。今の main で Identity Session を実行して通す。正式な起動イメージは M05.05 の実装が要る | (a)(b) |
| M08.03 | 一部 | Host | `evaluator::tests::unknown_capabilities_and_unrequested_access_are_denied_by_default`、`evaluator::tests::explicit_deny_takes_precedence_over_a_matching_allow`、`seeded_fault_sequences_match_authoritative_serialized_policy`（[run 53247555686](https://github.com/Roy-To/NagiOS/actions/runs/53247555686)、8b4f7762、capability 47件成功。その後 main でこのクレートは変わっていない） | 対応表の M08 の Linux acceptance work は、実サービスの要求で、アプリをまたいだ権限の強制を Linux で試すことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M08.04 | 一部 | Host | `user/nagi-clipboard` の `tests::attenuation_never_strengthens_rights`、`tests::chained_endpoint_attenuation_retains_only_the_requested_subset`、`user/nagi-posix` の `process::tests::native_spawn_rights_only_attenuate`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377)、4c35407d、ubuntu-host）。いずれも個別の部品の試験 | Linux の共通の権限経路で、委任後に権限を強められないことの試験を足し、起動した Minagi で確かめる | (a)(b) |
| M08.05 | 一部 | Host | `contract::guest_cleanup_only_targets_its_ephemeral_profile`、`contract::restart_retries_guest_cleanup_without_restoring_session_authority`、`contract::pending_guest_cleanup_can_retry_after_the_same_caller_starts_another_session`、`contract::cleaned_guest_profile_id_cannot_be_reassigned_to_a_persistent_owner`（[run 53122425543](https://github.com/Roy-To/NagiOS/actions/runs/53122425543)、58a14242 で成功）。今の main の依存では通った記録がない: 8b4f7762 の [run 53247555592](https://github.com/Roy-To/NagiOS/actions/runs/53247555592) は clippy の段で `nagi-job-scheduler` の `src/model.rs:923` E0063（`pre_execution_authorization_unavailable` の欠落）で失敗。#1683 の修正後は、workflow の path 条件に `crates/nagi-job-scheduler` が無いため再実行されていない | 今の main で Identity Session を実行して同じ試験名が通った記録を残す。対応表の M08 の Linux acceptance work はゲストの片付けも Linux の強制の試験に含めるので、正式な起動イメージ（M05.05 の実装が要る）での確認も要る | (a)(b) |
| M08.06 | 一部 | Host | capability の `tests::principal_supports_ai_and_other_common_actor_kinds`（[run 53247555686](https://github.com/Roy-To/NagiOS/actions/runs/53247555686)、8b4f7762）。ジョブの `stale_authorization_denial_preserves_record_events_and_new_cancel_control`、`current_denial_prevents_the_registered_worker_from_starting`（[run 53252357415](https://github.com/Roy-To/NagiOS/actions/runs/53252357415)、4c35407d）。Identity の `contract::local_ai_reply_requires_the_original_live_desktop_lease`、`service::durable_store_failure_tests::local_ai_queue_inserts_the_exact_lease_and_refuses_starts_after_logout`（[run 53122425543](https://github.com/Roy-To/NagiOS/actions/runs/53122425543)、58a14242、版が古い）。E-4 の [run 53227330378](https://github.com/Roy-To/NagiOS/actions/runs/53227330378)（開発用）のログには権限の上げ下げの観測はない | AI と背景ジョブが自分で権限を上げられないことを起動した Minagi で確かめる。正式な起動イメージは M05.05 の実装が要る | (a)(b) |
| M08.07 | 一部 | Host | Identity の `service::durable_store_failure_tests::interactive_context_binds_effect_and_profile_root_to_same_caller_and_profile`（[run 53122425543](https://github.com/Roy-To/NagiOS/actions/runs/53122425543)、58a14242、版が古い）。`crates/nagi-peer-authenticated-connection` の `tests::proof_matches_only_the_socket_whose_kernel_credentials_were_read` ほか12件（[run 53247555686](https://github.com/Roy-To/NagiOS/actions/runs/53247555686)、8b4f7762）。PID 1 の `profile_volume_notes_owner::c1_session_binding_tests::revalidation_binding_includes_exact_session_and_profile_scope`、`profile_volume_notes_owner::tests::missing_app_session_lease_fails_closed_without_test_fixture_override`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377)、4c35407d、ubuntu-host） | 代表サービスすべてで要求を認証済みの呼び出し元と Session に結びつけ、起動した Minagi で確かめる | (a)(b) |

### M09 OS の中核と公開 ABI

| 項目 | 判定 | 確かめた場所 | 根拠 | 残りの作業 | 残りの種類 |
| --- | --- | --- | --- | --- | --- |
| M09.01 | 一部 | QEMU（開発用） | [run 52659374097](https://github.com/Roy-To/NagiOS/actions/runs/52659374097)（f4ae8056、Minagi release boot smoke）は公開済み v0.1.1 の資産を x64 と arm64 の runner で起動し、初回の所有者登録画面まで（`run_release_boot_smoke.py`）。0.2 の main は [run 53218519566](https://github.com/Roy-To/NagiOS/actions/runs/53218519566)（0deb13f5、main boot check、開発用）で `run_main_image_flow.py` 英日の登録・ログイン・3アプリの保存と再起動後の読戻しが passed。既知の失敗 #1119（data-full、data-full-start）と #1128（fast-typing）あり。0deb13f5 以降 main に109コミット入り、`tools/linux-boot/build_main_image.py` も変わった（版が古い） | 凍結した 0.1 の回帰一式を 0.2 の今の main で、リリース設定で通す。正式な起動イメージは M05.05 の実装が要る | (a)(b) |
| M09.02 | 一部 | Host | `crates/nagi-abi` の `channel_abi_tests::bootstrap_channel_syscall_numbers_and_layout_are_stable`（独自カーネル時代の ABI）と、`tests/test_package_sdk_contract_versions.py` の14件（`test_generated_bindings_use_the_documented_idl_revision`、`test_wire_envelopes_match_their_own_version_rows` など。`docs/0.2/PACKAGE_SDK_CONTRACT_VERSIONS.md` の版表と実装の一致）（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377)、4c35407d、ubuntu-host） | 版表（`docs/0.2/PACKAGE_SDK_CONTRACT_VERSIONS.md`）には IDL の `application@1` とサービスごとの版がすでにある。足りないのは、独自カーネル時代の ABI（`crates/nagi-abi`）から Linux 版の公開 ABI / IDL への移り変わりと 0.1 からの差分を書いて公開すること | (b) |
| M09.03 | 一部 | Host | capability の権限の試験47件（`evaluator::tests::a_grant_allows_only_its_principal_and_covered_scope` など、[run 53247555686](https://github.com/Roy-To/NagiOS/actions/runs/53247555686)、8b4f7762）。clipboard と posix の弱化の試験（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377)、4c35407d） | Linux 上で権限の弱化をリリースを止める試験として走らせる（起動した Minagi での試験と、リリースの必須条件への組込み）。正式な起動イメージは M05.05 の実装が要る | (a)(b) |
| M09.04 | ある | Host | `tests/test_kernel_policy_boundary.py` の `test_detector_rejects_downstream_kernel_policy`、`test_pinned_kernel_boundary_is_clean` の2件（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377)、4c35407d、ubuntu-host の `unittest discover -s tests`）。旧表の手元実行 H と同じ試験名を Actions で確認 | なし（Host のみ） | — |
| M09.05 | 一部 | QEMU（開発用） | [run 53218519566](https://github.com/Roy-To/NagiOS/actions/runs/53218519566)（0deb13f5、main boot check、x86-64 QEMU、PID 1 は開発用の設定付き）で英日の流れ、edits、power-cut が passed。#1119・#1128 の既知の失敗あり。0deb13f5 以降に起動イメージの組立て（`build_main_image.py`）が変わっており版が古い。[run 52659374097](https://github.com/Roy-To/NagiOS/actions/runs/52659374097)（f4ae8056）は v0.1.1 の資産で、0.2 の main の起動ではない | 今の main を x86-64 QEMU でリリース設定で起動した結果を確認する。正式な起動イメージは M05.05 の実装が要る | (a)(b) |

### M10 システムサービスの IPC 契約

| 項目 | 判定 | 確かめた場所 | 根拠 | 残りの作業 | 残りの種類 |
| --- | --- | --- | --- | --- | --- |
| M10.01 | 一部 | Host | `crates/nagi-init-service-call` の `unix_driver::tests::socket_call_uses_the_existing_carrier_for_request_and_response`（[run 53247555686](https://github.com/Roy-To/NagiOS/actions/runs/53247555686)、8b4f7762、50件成功） | 公開された発見と呼び出しを起動した Minagi で確かめる。正式な起動イメージは M05.05 の実装が要る | (a)(b) |
| M10.02 | 一部 | Host | `tests::contract_version_mismatch_is_rejected_independently`（[run 53247555686](https://github.com/Roy-To/NagiOS/actions/runs/53247555686)、8b4f7762、crates/nagi-init-service-call job） | 対応表の M10 の Linux acceptance work は、公開された発見と呼び出し、版・大きさ・形の誤り、取消と失敗の対応づけを Linux で試すことを求める（Host の契約試験は保つ）。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M10.03 | 一部 | Host | `crates/nagi-nipc-v1-stream` の `tests::oversized_declared_payload_is_rejected_before_body_read`（[run 53247555686](https://github.com/Roy-To/NagiOS/actions/runs/53247555686)、8b4f7762）、`tests::typed_action_adapter_rejects_malformed_typed_reply_payload`（同 run、init-service-call job）。fuzz の対象 `nipc_receive` を 120 秒（`-max_len=4096`）回して「Synthetic format regression passed: nipc_receive」（[run 53218482132](https://github.com/Roy-To/NagiOS/actions/runs/53218482132)、0deb13f5、#1672 で追加。その後 `crates/nagi-nipc-v1-stream` と `fuzz/` は変わっていない） | 対応表の M10 の Linux acceptance work は、公開された発見と呼び出し、版・大きさ・形の誤り、取消と失敗の対応づけを Linux で試すことを求める（Host の契約試験は保つ）。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M10.04 | 一部（推測） | Host | `crates/nagi-calendar-search-adapter` の `spoof_and_revoked_publish_are_rejected`（[run 53145155299](https://github.com/Roy-To/NagiOS/actions/runs/53145155299)、1cdbff80、Calendar だけ。その後このクレートは変わっていない）。`crates/nagi-peer-authenticated-connection` の12件（[run 53247555686](https://github.com/Roy-To/NagiOS/actions/runs/53247555686)）。#1300 の `crates/nagi-service-contract/tests/caller_binding.rs` の `reference_transport_delivers_each_clients_authenticated_principal` は実行記録なし（このクレートはどの workflow の matrix にも入っていない） | 共通の IPC で、中身の欄で呼び出し元を偽れないことの直接の試験を足し、Actions で実行した記録を残す | (a)(b) |
| M10.05 | 一部 | Host | `tests::correlation_id_mismatch_is_rejected_independently` ほか取り消しの試験（[run 53247555686](https://github.com/Roy-To/NagiOS/actions/runs/53247555686)、8b4f7762、crates/nagi-init-service-call job） | 対応表の M10 の Linux acceptance work は、公開された発見と呼び出し、版・大きさ・形の誤り、取消と失敗の対応づけを Linux で試すことを求める（Host の契約試験は保つ）。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M10.06 | 一部 | QEMU（開発用）と Host | Host の契約試験は [run 53247555686](https://github.com/Roy-To/NagiOS/actions/runs/53247555686)（8b4f7762）の6 job すべて成功。target は開発用の起動で Identity を通したログインが通る（[run 53218519566](https://github.com/Roy-To/NagiOS/actions/runs/53218519566)、0deb13f5、版が古い。[run 52162854085](https://github.com/Roy-To/NagiOS/actions/runs/52162854085)、493933c6 の完了票で `identity_lifecycle` の ready 8/8）。サービス呼び出しそのものを受入として試す起動試験はない | target のサービス呼び出しを受入の起動試験にし、リリース設定で通す。正式な起動イメージは M05.05 の実装が要る | (a)(b) |

### M11 Settings / 設定サービス

| 項目 | 判定 | 確かめた場所 | 根拠 | 残りの作業 | 残りの種類 |
| --- | --- | --- | --- | --- | --- |
| M11.01 | 一部 | Host | `settings_store::codec::tests::invalid_locale_and_theme_fall_back_independently`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377)、4c35407d、ubuntu-host）。PID 1 の `settings_owner::tests::invalid_replacements_never_reach_storage`、`settings_owner::tests::unsupported_values_are_rejected`（[run 53247555514](https://github.com/Roy-To/NagiOS/actions/runs/53247555514) の release-desktop job、8b4f7762。その後 `user/nagi-init` は変わっていない） | 対応表の M11 の Linux acceptance work は、言語・通知・モデルの利用側を共通の型付きの設定につなぎ、誤った値と原子的な書き込みと復旧をそこで試すことを求める（共通サービスはまだない）。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M11.02 | 一部 | Host | `settings_store::preferences::tests::settings_store_uses_only_the_owner_issued_scope_for_snapshot_io`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377)、4c35407d） | 共通サービスで、許されない範囲への書き込みが失敗する試験 | (b) |
| M11.03 | 一部 | Host | Identity の `contract::settings_object_is_isolated_between_two_live_profiles_of_one_user`（[run 53122425543](https://github.com/Roy-To/NagiOS/actions/runs/53122425543)、58a14242、版が古い）。`tests/settings-config/precedence.rs` の `overrides_follow_the_selected_user_profile_and_app` と #1328 の `crates/nagi-profile-volume-owner` の2 Profile の試験は実行記録なし（どの workflow も実行していない） | 共通サービスでのプロファイル分離を試し、Actions と起動した Minagi で確かめる | (a)(b) |
| M11.04 | 一部 | Host | `settings_store::preferences::tests::truncated_and_single_bit_corruptions_reject_reload_and_block_replacement`、`settings_store::panel::tests::save_failed_preferences_remain_retryable_until_successful_readback`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377)、4c35407d、ubuntu-host） | 対応表の M11 の Linux acceptance work は、言語・通知・モデルの利用側を共通の型付きの設定につなぎ、誤った値と原子的な書き込みと復旧をそこで試すことを求める（共通サービスはまだない）。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M11.05 | 一部 | QEMU（開発用）と Host | Host: PID 1 の `settings_owner::tests::applied_owner_writes_reach_the_profile_subscriber_in_order`、`saved_settings::tests::fresh_home_settings_owner_replaces_the_previous_subscriber_view`（[run 53247555514](https://github.com/Roy-To/NagiOS/actions/runs/53247555514) の release-desktop job、8b4f7762）、`settings_store::preferences::tests::a_missing_confirmed_write_forces_resnapshot_even_when_the_tail_matches`、`saved_settings::tests::home_settings_subscriber_replaces_all_three_values_at_the_same_storage_revision`、`settings_store::preferences::tests::the_profile_watch_publishes_only_authorized_committed_values`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377)、4c35407d、ubuntu-host と task24-release-dev-entry-gate）。QEMU: [run 52761773303](https://github.com/Roy-To/NagiOS/actions/runs/52761773303)（候補 0c10b4b4、PROFILE_SETTINGS、英日・キー／ポインター passed）で Profile Settings の変更が同じ Data の再起動後も開ける。0c10b4b4 以降 Settings の購読側が変わった（#1624 ほか、版が古い）。`crates/nagi-settings-watch-contract` の試験は main の CI で実行記録なし | 起動した Minagi の Session の購読側で3設定の版付き変更が各1回届き、owner の再起動後に新しい snapshot を受け取ることを確かめる。正式な起動イメージは M05.05 の実装が要る | (a)(b) |
| M11.06 | 一部 | QEMU（開発用）と Host | Host: `saved_settings::tests::home_settings_subscriber_replaces_all_three_values_at_the_same_storage_revision`（言語・通知・モデルの3値、[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377) task24-release-dev-entry-gate）、`settings_store::codec::tests::notification_focus_defaults_off_and_preserves_other_choices`（同 run、ubuntu-host）。QEMU: [run 52761773303](https://github.com/Roy-To/NagiOS/actions/runs/52761773303)（候補 0c10b4b4、開発用、版が古い）で `run_main_image_flow.py --profile-settings --home-notification-display` が通知の切替とモデルの選択を保存し、再起動後に Profile Settings を開けた | 今の main で起動した Minagi の Session で3設定を同じ owner から読み書きし、モデル選択を受け取る製品側の経路を作って確かめる | (a)(b) |

### M12 アプリのマニフェスト / パッケージの寿命

| 項目 | 判定 | 確かめた場所 | 根拠 | 残りの作業 | 残りの種類 |
| --- | --- | --- | --- | --- | --- |
| M12.01 | ある | Host | `user/nagi-init-package-provider` の `parses_real_package_bytes_and_rejects_duplicate_or_missing_manifest_fields`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377)、4c35407d、ubuntu-host） | なし | — |
| M12.02 | ある | Host | `tools/nagi-pkg/tests/manifest_diagnostics.rs` の `one_public_manifest_entry_rejects_invalid_id_version_and_capability`（[run 53247818178](https://github.com/Roy-To/NagiOS/actions/runs/53247818178)、9961d185、NDP Developer Platform host checks。その後 `tools/nagi-pkg` は変わっていない）、`tools/nagi-installer/tests/metadata_contract.rs` の `sdk_adapter_preserves_the_manifest_rejection_reason`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377)、4c35407d、ubuntu-host）。旧表の手元実行 H と同じ試験名を Actions で確認 | なし（Host のみ） | — |
| M12.03 | ある | Host | `user/nagi-package` の `tests::rejects_duplicate_single_fields_duplicate_surfaces_and_missing_fields`、`tools/nagi-installer` の `duplicate_capabilities_in_prior_and_target_are_rejected_before_recovery_writes`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377)、4c35407d） | なし | — |
| M12.04 | 一部 | 文書 | 受入の条件の文書 `docs/Nagi_OS_0.2_Linux_Acceptance_Crosswalk.md` の「Accepted 0.2 limitation」で、M12.04 は部分受入で閉じ、XAPP v1 の署名済み投影の外の SDK 項目は 0.2 の製品経路で対象外と決定済み（`docs/0.2/REFERENCE_ENVIRONMENTS_AND_LIMITATIONS.md`）。#1477 の `tests/m21-sdk-host` の Host 試験は main での実行記録なし（M21 external SDK Linux Host は pull_request と workflow_dispatch だけで、最新は #1668 の枝の [run 53244704586](https://github.com/Roy-To/NagiOS/actions/runs/53244704586)、7f1625d6。その後 main で `sdk/rust/src/app_contract/capability.rs` が変わり版が古い） | 0.2 で追加の実装はない（決定済み）。対応表はこの項目を部分受入（closed with partial acceptance）で閉じると決めているので、#1477 の Host 試験を点検した時点の main で Actions で実行しても、判定は「一部」（部分受入）のまま。「ある」にするには、部分受入で閉じる決定を見直すかの本人の判断が要る | (a)(c) |
| M12.05 | 一部 | Host | `user/nagi-package` の `tests::accepts_v01_xapp_without_rewriting_the_signed_bytes`、`tests::rejects_an_unknown_xapp_format_even_when_signed_by_the_fixture_key`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377)、4c35407d）。0.1.1 の XAPP v1 を書き換えずに受け入れ、未知形式を拒む。0.1 形式から 0.2 への移行そのものはない | 0.2 でも XAPP v1 を維持して形式の移行を設けないか（＝黙って分岐しない）を本人が決める。移行するなら実装が要る | (b)(c) |

### M13 App Supervisor と背景ジョブ

| 項目 | 判定 | 確かめた場所 | 根拠 | 残りの作業 | 残りの種類 |
| --- | --- | --- | --- | --- | --- |
| M13.01 | 一部 | QEMU（開発用）と Host | QEMU: [run 52162854085](https://github.com/Roy-To/NagiOS/actions/runs/52162854085)（493933c6、開発用、`release_accepted=false`）の job ログの完了票で `identity_lifecycle` が英日・キー／ポインター・初回と同じ Data の再起動の8件すべて `ready: true`、`terminal: null`。停止とクラッシュの終端は観測していない。その後 `tools/linux-boot/pinned_candidate_receipt.py` が変わり版が古い。Host: `linux_service_lifecycle_log::tests::exact_exit_is_distinguished_from_an_unknown_result`、`linux_service_lifecycle_log::tests::events_keep_the_same_identity_fields`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377)、4c35407d、ubuntu-host） | Linux の監督で停止とクラッシュの終端を同じ実行へ結び付けて起動した Minagi で観測する。正式な起動イメージは M05.05 の実装が要る | (a)(b) |
| M13.02 | 一部 | Host | `linux_service_restart_budget::restart_budget::tests::the_deadline_is_exclusive_and_latches` ほか4件、`user/libnagi` の `service::tests::restart_budget_ends_in_crash_loop`、`service::tests::one_service_crash_loop_does_not_disturb_a_peers_restart_state`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377)、4c35407d）。製品側は `linux_init.rs` で `linux_service_restart_budget` が `#[cfg(test)]` の中だけにあり、実サービスの監督へ接続していない。`main.rs` の登録は `RestartPolicy::Never` のまま | restart budget を実サービスの監督に接続し、クラッシュの繰り返しを止めることを起動した Minagi で試す | (b) |
| M13.03 | 一部 | Host | `cancelling_prerequisite_observes_dependent_failure_policies`、`store::linux_development::tests::reopened_runtime_keeps_cancelled_prerequisite_policies`、`failed_host_worker_follows_dependent_failure_policies`（[run 53252357415](https://github.com/Roy-To/NagiOS/actions/runs/53252357415)、4c35407d、Nagi Job Scheduler host）。`crates/nagi-system-service-launch` の `c3_launch_failure_stops_before_c1_recovery` は実行記録なし（CI は `system_metadata` の試験だけを選ぶ） | サービスの依存失敗をアプリ監督でも明示し、試験を Actions で実行した記録を残す | (a)(b) |
| M13.04 | 一部 | Host | `tests::retries_use_bounded_virtual_backoff_and_stop_at_attempt_limit`、`tests::cancellation_propagates_to_child_work_and_timeout_uses_virtual_time`（[run 53252357415](https://github.com/Roy-To/NagiOS/actions/runs/53252357415)、4c35407d、183件成功。[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377) の ubuntu-host でも成功） | 対応表の M13 の Linux acceptance work は、実際の管理アプリと背景ジョブで、仮想時計での再試行・取消・再起動を試すことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M13.05 | 一部 | Host | `cancelling_paused_job_is_terminal_idempotent_and_blocks_resume`、`cancelling_a_registered_host_worker_reaps_it_before_the_job_settles`、`cancelled_registered_worker_is_settled_only_after_exact_reap`（[run 53252357415](https://github.com/Roy-To/NagiOS/actions/runs/53252357415)、4c35407d） | 対応表の M13 の Linux acceptance work は、実際の管理アプリと背景ジョブで取消と再起動を試すことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M13.06 | 一部 | Host | `queued_start_rechecks_handler_authority_without_invoking_provider`、`resume_requires_current_authorization_before_dispatch`、`store::linux_development::tests::reopened_runtime_checks_current_authority_for_the_persisted_profile`、`queued_registered_host_worker_does_not_start_after_authority_is_denied`（[run 53252357415](https://github.com/Roy-To/NagiOS/actions/runs/53252357415)、4c35407d）。Session の所有は Identity の `contract::registered_worker::queued_worker_keeps_its_registration_session_across_same_profile_relogin`（[run 53122425543](https://github.com/Roy-To/NagiOS/actions/runs/53122425543)、58a14242、版が古い） | 背景ジョブを実 C1 Session に結び付け、起動した Minagi で能力と Session の所有を迂回できないことを確かめる。今の main で Identity Session を通す | (a)(b) |
| M13.07 | 一部（推測） | QEMU（開発用）と Host | QEMU: 開発用の起動で署名済みの一人称アプリを起動して操作（[run 52162854085](https://github.com/Roy-To/NagiOS/actions/runs/52162854085)、493933c6 の完了票の `package_inventory` と `input_observations` の opened/acted/returned）。背景ジョブを target で起動した記録はない。Host: `host_manager_starts_a_background_worker_and_observes_completion`、`registered_host_worker_reaps_its_exact_child_and_does_not_replay_after_reopen`（[run 53252357415](https://github.com/Roy-To/NagiOS/actions/runs/53252357415)、4c35407d） | 参照用の管理アプリと背景ジョブを target で起動する試験を足し、リリース設定で通す | (a)(b) |

### M14 通知サービス

この項目は段階6（条件付き）です。

| 項目 | 判定 | 確かめた場所 | 根拠 | 残りの作業 | 残りの種類 |
| --- | --- | --- | --- | --- | --- |
| M14.01 | ある | Host | `crates/nagi-notification-core` と `tests/notification-core/acceptance.rs`（[run 53247555688](https://github.com/Roy-To/NagiOS/actions/runs/53247555688)、8b4f7762、notification-core の `test result: ok` は lib 15件・`notification-acceptance` 83件、失敗0。その後 main でこのクレートは変わっていない） | なし | — |
| M14.02 | 一部 | QEMU（開発用）と Host | QEMU: [run 52407300282](https://github.com/Roy-To/NagiOS/actions/runs/52407300282)（0ad27496、NOTIFICATION_REBOOT、`scope: development_notification_reboot`、`release_accepted=false`）の完了票で `notification_reboot` が `read_after_reboot: true`、`dismissal_saved: true`、`same_owner: true`（Identity READY の通知を発行し、同じ Data の2回目の起動で既読を読み、同じ owner で却下を保存）。その後通知の起動試験と Home 側が変わり版が古い（#1597、#1628、#1647 ほか）。Host: `notification_service_restores_read_and_dismissed_states_in_a_fresh_instance`（[run 53247555688](https://github.com/Roy-To/NagiOS/actions/runs/53247555688)、8b4f7762） | 今の main で NOTIFICATION_REBOOT を再実行し、照会を含めてリリース設定で確かめる。正式な起動イメージは M05.05 の実装が要る | (a)(b)（推測） |
| M14.03 | 一部 | Host | `profiles_are_isolated_for_query_update_and_action`（[run 53247555688](https://github.com/Roy-To/NagiOS/actions/runs/53247555688)、8b4f7762）。PID 1 の `linux_notification_runtime::tests::desktop_policy_keeps_operations_inside_its_bound_profile`（[run 53247555514](https://github.com/Roy-To/NagiOS/actions/runs/53247555514) の release-desktop job、8b4f7762） | 起動した Minagi で2つの Profile の通知が分かれることを確かめる。正式な起動イメージは M05.05 の実装が要る | (a)(b) |
| M14.04 | 一部 | Host | `sensitive_content_is_redacted_before_storage_query_ui_export_and_diagnostics` と #1083 の復元・移行の拒否（[run 53247555688](https://github.com/Roy-To/NagiOS/actions/runs/53247555688)、8b4f7762） | 起動した Minagi の保存・照会・書き出しの境界で伏せ字を確かめる。正式な起動イメージは M05.05 の実装が要る | (a)(b) |
| M14.05 | 一部 | Host | `action_resolution_revalidates_source_and_permission_without_executing_payload`、#1195 の `m14_05_action_activation_does_not_expose_unreadable_notification_state`（[run 53247555688](https://github.com/Roy-To/NagiOS/actions/runs/53247555688)、8b4f7762。旧表の手元実行 L を Actions で確認）。PID 1 の `linux_notification_runtime::tests::desktop_policy_can_show_a_notice_but_cannot_activate_its_action`（[run 53247555514](https://github.com/Roy-To/NagiOS/actions/runs/53247555514) の release-desktop job） | 起動した Minagi で操作時に今の権限を確かめ直すことを確かめる。正式な起動イメージは M05.05 の実装が要る | (a)(b) |
| M14.06 | 一部 | Host | `quiet_focus_policy_permit_defer_suppress_and_provider_failure_are_explicit`（[run 53247555688](https://github.com/Roy-To/NagiOS/actions/runs/53247555688)）。#1494 の Profile の集中モードと Home の表示の接続は `settings_store::preferences::tests::notification_focus_limits_presentation_without_changing_the_saved_preference`、`settings_store::codec::tests::notification_focus_defaults_off_and_preserves_other_choices`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377)、4c35407d）。pinned candidate の `home_focus_cycle`（集中モードを切り替えて同じ通知を確かめる）は一度も実行されていない | 起動した Minagi で `home_focus_cycle` を実行し、実際の集中モード設定での振る舞いを確かめる。正式な起動イメージは M05.05 の実装が要る | (a)(b) |
| M14.07 | 一部 | QEMU（開発用）と Host | QEMU: [run 52407300282](https://github.com/Roy-To/NagiOS/actions/runs/52407300282)（0ad27496、開発用）で2回の起動にわたり既読が残り、再起動後の却下が保存された（`read_after_reboot`、`dismissal_saved`、`same_owner` が true）。3回目の起動で却下を読み返す `notification_dismissal_reboot`（#1597）は一度も実行されていない。版が古い。Host: `notification_service_restores_read_and_dismissed_states_in_a_fresh_instance`、`reopen_uses_the_last_committed_lifecycle_after_dismiss_write_fails`（[run 53247555688](https://github.com/Roy-To/NagiOS/actions/runs/53247555688)、8b4f7762） | 今の main で NOTIFICATION_REBOOT と `notification_dismissal_reboot` を実行し、リリース設定の通常起動で同じ状態遷移を確かめる。正式な起動イメージは M05.05 の実装が要る | (a)(b) |
| M14.08 | 一部 | QEMU（開発用）と Host | QEMU: [run 52761773303](https://github.com/Roy-To/NagiOS/actions/runs/52761773303)（候補 0c10b4b4、HOME_NOTIFICATION_DISPLAY・PROFILE_SETTINGS・FIVE_APP_INPUT、英日・キー／ポインター passed）と [run 52415548372](https://github.com/Roy-To/NagiOS/actions/runs/52415548372)（3363b5ff、同じ入力）。どちらも開発用で、0c10b4b4 以降に Home の表示（#1539 の字形の切り詰め、#1549 ほか）が変わり版が古い。Host: `home_notification::tests::paints_only_the_desktop_strip_and_clips_to_complete_glyphs`、`home_notification::tests::refresh_clears_a_dismissed_projection_before_expiry`、`linux_release_desktop::tests::cached_home_frame_repaint_erases_revoked_notice_without_changing_child_pixels`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377)、4c35407d、task24-release-dev-entry-gate） | 今の main のリリース設定の起動イメージで Home の通知表示を起動試験で確かめる（正式受入）。正式な起動イメージは M05.05 の実装が要る | (a)(b) |

### M15 更新 / インストール

| 項目 | 判定 | 確かめた場所 | 根拠 | 残りの作業 | 残りの種類 |
| --- | --- | --- | --- | --- | --- |
| M15.01 | ある | Host | `tools/nagi-installer` の試験 64件（lib 31、`hostile_state_keys` 2、`journal_record_contract` 5、`metadata_contract` 26。子プロセス用の1件は ignored）がすべて成功（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d）。項目が求める「24件以上」を超える | なし | — |
| M15.02 | 一部 | QEMU（開発用）と Host | 開発用の起動で、署名済みの SDK 見本を導入済みの Data から監督が起動し、停止後の Data から読んだ導入世代と実行ファイルの SHA-256 が起動時の記録と一致（`run_sdk_sample.py`、scope `development_sdk_sample`、`release_accepted=false`。[run 53247555540](https://github.com/Roy-To/NagiOS/actions/runs/53247555540/job/164897045874)、8b4f7762、main への push）。組込みの Login を参照パッケージとして、初回索引の中断から復旧した後に起動した Login が署名済み在庫と一致（`run_package_bootstrap_interrupt.py`、[run 52429194998](https://github.com/Roy-To/NagiOS/actions/runs/52429194998/job/162184174979)、5dbd2c53。その後 `user/nagi-init-package-provider` が #1529 #1556 #1588 #1657 で変わったため版が古い）。Host は `tests/m21-sdk-host` の「External SDK build, signed package readback, installed native launch ... passed」（[run 53244704586](https://github.com/Roy-To/NagiOS/actions/runs/53244704586/job/164887869617)、7f1625d6） | 正式な（リリース設定の）起動イメージで参照パッケージの導入と起動を確かめる。見本の起動は `nagi_dev_sdk_sample` の開発用の設定でしか入らないので、正式設定で観測する手段が要る（推測） | (a)(b) |
| M15.03 | 一部 | QEMU（開発用）と Host | Host: `interrupted_first_install_recovers_to_empty_then_accepts_retry`、`partial_sdk_update_recovers_without_publishing_an_incomplete_package`、`sdk_update_recovers_after_the_installer_process_exits`、`interruption_after_inventory_switch_restores_previous_version_on_recovery`、`release_index_bootstrap_recovers_staging_without_resetting_used_store`、`interrupted_removal_after_commit_stays_absent_from_reopened_inventory`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d）。開発用の起動: 初回のパッケージ索引を公開する前に止め、同じ Data で復旧と再起動（[run 52421159473](https://github.com/Roy-To/NagiOS/actions/runs/52421159473/job/162157195796)、f12c81cd と [run 52429194998](https://github.com/Roy-To/NagiOS/actions/runs/52429194998/job/162184174979)、5dbd2c53。どちらも版が古い） | 一般アプリ（組込み以外）の導入・更新の中断と復旧を、正式な起動イメージで確かめる。正式な起動イメージは M05.05 の実装が要る | (a)(b) |
| M15.04 | 一部 | QEMU（開発用）と Host | アプリ: `rollback_restores_only_the_interrupted_sdk_update`、`update_preserves_an_occupied_version_destination`、`corrupted_staged_update_preserves_previous_inventory_and_accepts_retry`。System A/B の Host: `test_system_ab_state` の `test_unconfirmed_boot_recovers_a_after_reopen`、`test_system_ab_bundle` の `test_invalid_trial_identity_recovers_confirmed_system_on_same_data`・`test_invalid_trial_bundle_is_discarded_before_launch`（以上 [run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d）。開発用の起動: M15 Linux System A/B development で A → 未確定の B（準備完了を出さない）→ A に戻る → B を再試行 → 確定した B、の5回の起動を同じ合成 Data で通した（`run_system_ab_flow.py`、scope `development_system_ab`、[run 52760105470](https://github.com/Roy-To/NagiOS/actions/runs/52760105470/job/163298429046)、取り込み済み #1578 の head aca8feab。その後 #1583〜#1644 の12本で A/B の試験の仕組みが変わり、main では実行されていないので版が古い。Identity を変える試行の #1629 #1649 は未取り込みで run は失敗）。`crates/nagi-slot-manifest` の `authenticated_slot_images_allow_retry_without_changing_the_confirmed_slot` は feature `sign` が要り、Actions では0件の実行で実行記録なし | 今の main で A/B の開発用の起動を再実行し、正式な起動イメージで System の切替失敗と巻き戻しを確かめる（アプリの巻き戻しとは別に）。`nagi-slot-manifest` の試験を Actions で実行する。正式な起動イメージは M05.05 の実装が要る。点検の後に main に入った #1686 は開発用の A/B の読み戻しの修正で、まだ成功した run がないため判定は変わらない | (a)(b) |
| M15.05 | 一部 | Host | `directory_source_rejects_symlinks`、`corrupt_inventory_and_symlinked_package_sources_fail_closed`、`unsafe_virtual_paths_and_destination_conflicts_are_rejected`、`symlinked_package_parent_cannot_redirect_writes_or_cleanup_outside_root`、`user/nagi-package` の `rejects_traversal_and_unsigned_install_without_developer_mode`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d） | 対応表の M15 の Linux acceptance work は、実際の参照パッケージの導入と起動で安全なパスを確かめることを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M15.06 | 一部 | QEMU（開発用）と Host | アプリ: `sdk_update_retains_app_data_and_keeps_inventory_aligned_with_the_active_package`、`inventory_round_trip_keeps_apps_isolated_and_uninstall_preserves_user_data`、`interrupted_committed_uninstall_finishes_package_cleanup_but_keeps_user_data`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d）。System: 開発用の A/B の起動で、合成 Data の目印ファイルが4回の切替後も同じ SHA-256 で読めた（[run 52760105470](https://github.com/Roy-To/NagiOS/actions/runs/52760105470/job/163298429046)、aca8feab、版が古い） | アプリ更新と System 更新の後に利用者のデータが残ることを、正式な起動イメージで確かめる。正式な起動イメージは M05.05 の実装が要る | (a)(b) |
| M15.07 | 一部 | QEMU（開発用）と Host | Host: `inventory_finishes_a_committed_sdk_update_after_process_exit`、`inventory_reopens_a_committed_sdk_uninstall_without_touching_peer_data`、`install_plan_is_read_only_and_fresh_install_commits_inventory_atomically`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d）。開発用の起動: 停止後の Data から署名済み組込みの在庫を読み戻して一致（PACKAGE_INVENTORY、[run 52162854085](https://github.com/Roy-To/NagiOS/actions/runs/52162854085/job/161299622675)、493933c6、版が古い）。SDK 見本の導入世代を停止後の Data から読み戻して一致（[run 53247555540](https://github.com/Roy-To/NagiOS/actions/runs/53247555540/job/164897045874)、8b4f7762） | 製品の在庫を、通常の導入・更新・削除の後に正式な起動イメージで取得し、保存された状態と照合する。正式な起動イメージは M05.05 の実装が要る | (a)(b) |
| M15.08 | 一部 | QEMU（開発用） | `user/nagi-init-package-provider/examples/installed_package_receipt.rs` の `receipt_reports_the_reopened_generation_and_rejects_missing_authority` は手元の実行（旧表の H）だけで、Actions での実行記録なし（`cargo test` は example の試験を走らせない）。同じ example を道具として使い、開発用の起動後の Data から SDK 見本の導入世代と実行ファイルの SHA-256 を報告させ、作った ELF と一致した（[run 53247555540](https://github.com/Roy-To/NagiOS/actions/runs/53247555540/job/164897045874)、8b4f7762） | `receipt_reports_the_reopened_generation_and_rejects_missing_authority`（別鍵・権限欠損の拒否を含む）を Actions で実行した記録を残す。対応表の M15 の Linux acceptance work は実際の参照パッケージで来歴を確かめることを求めるので、正式な起動イメージ（M05.05 の実装が要る）での確認も要る | (a)(b) |

### M16 モデル実行 / モデル置き場

| 項目 | 判定 | 確かめた場所 | 根拠 | 残りの作業 | 残りの種類 |
| --- | --- | --- | --- | --- | --- |
| M16.01 | 一部 | Host | `user/nagi-model-manager` の `cached_digest_never_substitutes_for_actual_hash`、`does_not_install_manifest_without_an_integrity_digest`、`rejects_artifact_identity_and_integrity_mismatches`、`metadata_without_integrity_is_not_selectable`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d） | 対応表の M16 の Linux acceptance work は、ダイジェストを確かめたモデル置き場と、実際の Granite の target 呼び出しで、時間切れと取消を示すことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M16.02 | 一部 | Host | `capacity_denial_missing_and_corrupt_reopen_are_failure_atomic`、`synthetic_durable_commit_and_new_manager_reopen_rehash_actual_bytes`、`reopened_model_registration_requires_a_new_receipt_for_updated_terms`、`reopen_returns_one_verified_snapshot_and_rejects_revision_drift`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d）。開発用の E-4 はモデルを別の読み取り専用の媒体で渡す経路で、モデル置き場の登録の再起動後の残りは確かめていない | target で、モデルの登録が再起動後も残ることを確かめる。起動イメージにモデル置き場の登録をつなぐ必要がある（推測） | (b) |
| M16.03 | 一部 | QEMU（開発用）と Host | Host: `dropping_the_service_unloads_once_and_unload_is_idempotent`、`policy_denial_and_lease_revoke_during_read_preserve_old_and_stop_fallback`、`two_finite_requests_reuse_one_actual_counted_resident`、`switch_retires_before_loading_and_never_exceeds_one_resident`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d）。開発用の起動: Home から推論の子プロセスを起動し、回答後に回収（`recording.lifecycle` の `worker_pid`、`reap_was_pending: true`。[run 53227330378](https://github.com/Roy-To/NagiOS/actions/runs/53227330378/job/164831963081)、b3b0cfbd）。`model_load_ms` は null で、読み込みの時点は記録されていない | 方針（許可・資源の上限）に沿った読み込みと解放を、正式な起動イメージで確かめる。ローカル AI は `nagi_dev_local_ai` の開発用の設定でしか入らない。点検の後に main に入った #1684 は Model Manager の更新の状態遷移の修正で、target での確認ではないため判定は変わらない | (b) |
| M16.04 | 一部 | QEMU（開発用） | Minagi E-4 development Home inference: 日本語の質問（`question_locale: ja`）に、Granite 4.2 3B（`model_sha256` が `third_party/models.lock` の granite-4.2-3b-Q4_K_M.gguf と一致）で Home の AI が回答。`generated_tokens: 10`、`home.question_unchanged`・`body_changed_after_pending`・`body_stable` が true、`qemu_clean_stop: true`、`accelerator: kvm`（[run 53227330378](https://github.com/Roy-To/NagiOS/actions/runs/53227330378/job/164831963081)、b3b0cfbd、workflow_dispatch）。ただし `scope: development_guest`、`formal_e4_accepted: false`、`human_visual_review_required: true`。機械で確かめたのは「回答欄が待機表示から変わって安定した」ことと生成トークン数だけで、回答の中身が質問に合っているかは確かめていない（画面の画像は artifact にあり、人が見る前提）。`model_load_ms`・`first_token_ms` は null | 人が回答の画面を見て中身を確かめる。リリース設定の起動イメージに、Session に結びついたローカル Granite の呼び出しを入れ、正式な E-4 として受け入れる | (b)(c) |
| M16.05 | 一部 | Host | `cancellation_timeout_and_bounds_are_structured_errors`、`pre_cancelled_request_unloads_without_inference_and_requires_explicit_reselection`、`monotonic_deadline_and_unavailable_clock_never_fake_success`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d） | 対応表の M16 の Linux acceptance work は、ダイジェストを確かめたモデル置き場と、実際の Granite の target 呼び出しで、時間切れと取消を示すことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M16.06 | 一部 | Host | `services/nagi-ai` の `decision_confidence_and_provider_output_never_authorize_actions`、PID 1 の `local_ai_launch_rejects_app_identity_peer_channel_and_supplied_arguments`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d） | target で、モデル実行から特権の操作を直接呼べないことを確かめる起動試験を足す。正式な起動イメージは M05.05 の実装が要る | (a)(b) |
| M16.07 | 一部 | QEMU（開発用）と Host | Host: `construction_and_selection_do_not_open_or_load_a_model`、`exposes_backend_health_and_resource_reporting_and_handles_unavailable_backend`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d）、`home_lexical_search_works_when_the_ai_provider_is_disabled`（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894254)、9961d185）。開発用の起動: モデルの媒体を付けない main の起動で、英語・日本語とも Notes・Calendar・Files の保存と再起動後の読戻しが passed（`run_main_image_flow.py`、[run 53218519566](https://github.com/Roy-To/NagiOS/actions/runs/53218519566/job/164803421133)、0deb13f5） | 正式な起動イメージで、モデル実行がない・解放した状態でも OS が使えることを確かめる。正式な起動イメージは M05.05 の実装が要る | (a)(b) |

### M17 Resource / Document / Object / Action の共通契約

| 項目 | 判定 | 確かめた場所 | 根拠 | 残りの作業 | 残りの種類 |
| --- | --- | --- | --- | --- | --- |
| M17.01 | 一部 | Host | Files: `memory_copy_move_and_rename_preserve_expected_identity`、`files_context_tracks_the_same_resource_across_rename_save_and_replacement`。Search: `existing_stable_object_id_survives_rename_and_file_store_restart`。Notes: `creates_edits_saves_closes_and_reopens_with_stable_identities`。`libnagi` の `renames_a_file_in_a_nested_directory_without_changing_its_identity`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d） | 共通モデルの版付きの安定 ID を、Files と Notes の両方の提供者で固定し、改名・移動・開き直しを往復させる | (b) |
| M17.02 | ある | Host | `crates/nagi-action-ipc` の `intent_round_trips_and_rejects_malformed_payloads`、`intent_rejects_every_invalid_length_and_encoding_shape`、`result_rejects_unknown_status_invalid_counts_and_trailing_bytes`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d）。旧表の根拠は手元の実行 L だったが、今は Actions の実行記録がある | なし（Host のみ） | — |
| M17.03 | ある | Host | `apps/nagi-files/src/action_api.rs` の `unknown_action_risk_requires_confirmation_before_dispatch`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d）。旧表の L から Actions に置き換え | なし（Host のみ） | — |
| M17.04 | ある | Host | `tests/test_public_contract.py` の `test_public_contracts_have_no_first_party_only_apis`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d。`python3 -m unittest discover -s tests`）。旧表の H から Actions に置き換え | なし（Host のみ） | — |
| M17.05 | ある | Host | `tests/first-party-integration/tests/m17_common_model.rs` の `notes_and_files_mutations_share_activity_and_checkpoint_actions`（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894498)、9961d185）。旧表の L から Actions に置き換え | なし（Host のみ） | — |

### M18 Activity / Transaction / Revision / Checkpoint / Wayback

| 項目 | 判定 | 確かめた場所 | 根拠 | 残りの作業 | 残りの種類 |
| --- | --- | --- | --- | --- | --- |
| M18.01 | 一部 | Host | `user/nagi-history` の `delegated_revisions_are_filtered_by_actor_not_requester_or_viewer`、`query_filters_by_time_actor_action_object_workspace_transaction_and_correlation`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d） | 対応表の M18 の Linux acceptance work は、実際の提供者を通して Activity と checkpoint を保存し、復元の回復点・行為者と結果・伏せ字・取り消しのない操作を試すことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M18.02 | 一部 | Host | `crates/nagi-wayback` の `committed_aborted_and_partial_transactions_have_distinct_states`（[run 53247555686](https://github.com/Roy-To/NagiOS/actions/runs/53247555686/job/164897046323)、8b4f7762。その後 crates/nagi-wayback は変わっていない）。`checkpoint_failure_is_visible_and_does_not_fake_checkpoint_success`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d） | 対応表の M18 の Linux acceptance work は、実際の提供者を通して Activity と checkpoint を保存し、復元の回復点・行為者と結果・伏せ字・取り消しのない操作を試すことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M18.03 | 一部 | QEMU（開発用）と Host | Host: `reopening_the_two_slot_archive_reads_the_latest_confirmed_activity`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d）。開発用の起動: `notes-activity-reboot`（NOTES_ACTIVITY_REBOOT_ONLY、英語）が成功。同じ合成 Data の2回の起動で同じ Activity 項目から編集済みの Notes を開く試験（[run 53073503516](https://github.com/Roy-To/NagiOS/actions/runs/53073503516/job/164346263312)、82340aa9。結果の中身は artifact で、job ログには出ていない。その後 user/nagi-history が #1666 #1668 で変わったため版が古い） | 正式な起動イメージで、再起動後も同じ Activity 項目が残り、同じ対象を開けることを確かめる。正式な起動イメージは M05.05 の実装が要る | (a)(b) |
| M18.04 | 一部 | Host | `user/nagi-history` の `redacts_sensitive_metadata_and_never_copies_payload_bytes`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d）、`crates/nagi-wayback` の `sensitive_metadata_cannot_store_raw_values_and_payload_state_is_explicit`（[run 53247555686](https://github.com/Roy-To/NagiOS/actions/runs/53247555686/job/164897046323)、8b4f7762） | 対応表の M18 の Linux acceptance work は、実際の提供者を通して Activity と checkpoint を保存し、復元の回復点・行為者と結果・伏せ字・取り消しのない操作を試すことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M18.05 | 一部 | Host | 製品の Notes の保存先（`user/nagi-notes/src/store/profile_object.rs` の `ProfileNotesObjectStore`）で、保存した版へ戻して開き直す `profile_store_restores_one_revision_and_preserves_the_recovery_point`、`restore_refuses_an_unavailable_source_without_writing`、`restore_returns_unknown_when_the_provider_cannot_confirm_the_write`。Notes の `revision_restore_is_reversible_and_restore_as_copy_gets_new_object_ids`、`restoring_an_earlier_revision_can_be_undone_by_restoring_the_later_one`（以上 [run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d）。Wayback の `checkpoint_record_references_backend_state_and_queries_by_workspace_time_and_object` も同じ run | 対応表の M18 の Linux acceptance work は、実際の提供者を通して Activity と checkpoint を保存し、復元の回復点・行為者と結果・伏せ字・取り消しのない操作を試すことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M18.06 | 一部 | Host | `profile_store_restores_one_revision_and_preserves_the_recovery_point` は、戻す前の最新の版を開き直した後も読めることを確かめる。`a_refused_restore_keeps_the_current_note_and_both_saved_revisions`、`interrupted_in_place_restore_recovers_the_pre_attempt_workspace`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d） | 対応表の M18 の Linux acceptance work は、実際の提供者を通して Activity と checkpoint を保存し、復元の回復点・行為者と結果・伏せ字・取り消しのない操作を試すことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M18.07 | 一部 | Host | 実際の Notes アプリの復元で Activity が残る `notes_restore_keeps_its_activity_and_exact_saved_revision`、`notes_restore_activity_is_searchable_only_in_its_time_window`（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894498)、9961d185）。ただし保存先は Host 用の `HostPreviewStore`。`user/nagi-history` の `mock_restore_success_updates_state_and_records_restore_activity`（模擬）、`incomplete_restore_with_extended_targets_is_rejected_before_append`（#1666）（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d） | 製品の保存先（`ProfileNotesObjectStore` など）での復元が Activity を記録することを確かめる。対応表の M18 の Linux acceptance work は実際の提供者で復元の Activity を記録することを求めるので、正式な起動イメージ（M05.05 の実装が要る）での確認も要る | (a)(b) |
| M18.08 | 一部 | Host | `irreversible_unknown_failed_and_conditional_actions_do_not_offer_unsafe_undo`、Files の `owner_scoped_confirmed_delete_records_irreversible_activity_without_a_checkpoint`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d） | 対応表の M18 の Linux acceptance work は、実際の提供者を通して Activity と checkpoint を保存し、復元の回復点・行為者と結果・伏せ字・取り消しのない操作を試すことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |

### M19 Search / Index / Workspace

| 項目 | 判定 | 確かめた場所 | 根拠 | 残りの作業 | 残りの種類 |
| --- | --- | --- | --- | --- | --- |
| M19.01 | 一部 | QEMU（開発用）と Host | Host: `exact_prefix_substring_and_utf8_title_search_have_stable_order_and_rationale`、`home_title_search_keeps_an_older_exact_japanese_match_within_the_result_limit`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d）、`files_exact_title_precedes_prefixes_and_opens_the_matched_object`（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894498)、9961d185）。開発用の起動: `home-search-setup`（英語のみ、`--home-public-result`）で、Files の検索に既知の名前 `crosscheck-dir`・`crosscheck.txt` を入れ、期待した行が期待した順で描かれた。Home の検索で Notes の題名と Files の行が出て、選ぶと同じ Notes と Files のプレビューが開いた（[run 53220084270](https://github.com/Roy-To/NagiOS/actions/runs/53220084270/job/164808361226)、0deb13f5。Files の2件は停止した Data の写しに試験用に書き足したもの。AI の媒体は付けていない） | 日本語の題名・ファイル名の完全一致と、結果を開く操作を起動で確かめる。正式な起動イメージで確かめる。正式な起動イメージは M05.05 の実装が要る | (a)(b) |
| M19.02 | 一部 | QEMU（開発用）と Host | Host: `notes_search_policy_filters_before_candidate_text_is_returned`、`files_search_respects_the_service_capability_authorizer`、`m26_04_home_search_filters_private_results_before_returning_them`、`denied_notes_never_return_title_tag_or_body_search_text`（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894498)、9961d185）。開発用の起動 `home-search-setup`: 同意の前は試験用の行が出ない、許可を取り消すと残る提供者の行だけになる、サインアウトと再起動の後は新しい許可まで出ない（[run 53220084270](https://github.com/Roy-To/NagiOS/actions/runs/53220084270/job/164808361226)、0deb13f5、英語のみ）。確かめたのは提供者単位の許可で、個々の見えない対象の存在が漏れないことは起動では確かめていない | 見えない対象の存在が、件数・まとまり・エラーからも漏れないことを起動で確かめる。正式な起動イメージで確かめる。正式な起動イメージは M05.05 の実装が要る | (a)(b) |
| M19.03 | 一部 | QEMU（開発用）と Host | Host: `files_rename_trash_and_restore_replace_search_candidates`、`notes_update_and_delete_replace_search_candidates`（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894498)、9961d185）。開発用の起動: `files-search-consent`（[run 52433258966](https://github.com/Roy-To/NagiOS/actions/runs/52433258966/job/162197886116)、cea9d139）と `files-delete-confirmation`（[run 52445004706](https://github.com/Roy-To/NagiOS/actions/runs/52445004706/job/162237043130)、d455567b）が成功。どちらも Files の変更（#1544 #1545 など）より前で版が古い。結果の中身は artifact で、job ログには出ていない | 製品の共有の索引で、Files と Notes の変更・削除が順に反映されることを、今の版の起動で確かめる。正式な起動イメージは M05.05 の実装が要る | (a)(b) |
| M19.04 | 一部 | Host | `user/nagi-history` の `query_filters_by_time_actor_action_object_workspace_transaction_and_correlation`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d）、`notes_restore_activity_is_searchable_only_in_its_time_window`、`activity_and_checkpoint_results_keep_distinct_canonical_identity`（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894498)・[job 164897894254](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894254)、9961d185）。`user/nagi-search` の時間で絞る照会の試験と、観測時刻で絞ると Workspace まで出る不具合の修正は Draft #1681（未取り込み）で、main には入っていない | #1681 #1682 の修正と試験を取り込む。Home 検索などの製品の入口から時間で絞る照会を起動で確かめる | (a)(b) |
| M19.05 | 一部 | Host | `apps/nagi-files` の `workspace_action_adds_a_reference_without_moving_the_file`、`user/nagi-search` の `host_restart_persists_relations_workspace_membership_and_metadata_fields`、`workspace_title_search_grouping_and_modified_order_are_deterministic`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d） | 検索基盤の Workspace として、対象を動かさずに参照できることを target で確かめる。正式な起動イメージは M05.05 の実装が要る | (a)(b) |
| M19.06 | 一部 | Host | `user/nagi-search` の `basic_lexical_search_works_when_the_semantic_provider_is_disabled`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d）、Home の `home_lexical_search_works_when_the_ai_provider_is_disabled`（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894254)、9961d185）。旧表の L から Actions に置き換え | 対応表の M19 の Linux acceptance work は、権限で絞った Linux の提供者と索引で、意味検索を切った場合を試すことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M19.07 | 一部 | QEMU（開発用）と Host | Host: `user/nagi-search/tests/backend_recovery.rs` の `power_loss_after_uncertain_commit_recovers_only_the_last_durable_generation`・`reopening_fences_the_previous_manifest_before_loading_or_selecting_a_slot`、`existing_stable_object_id_survives_rename_and_file_store_restart`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d）。開発用の起動 `home-search-setup`: 再ログイン後の再起動（同じ媒体・同じ Data の写し）で、新しい許可の後に Notes と Files の両方の行が戻った（[run 53220084270](https://github.com/Roy-To/NagiOS/actions/runs/53220084270/job/164808361226)、0deb13f5、英語のみ） | 正式な起動イメージで、同じ Data の再起動後に正規の検索提供者が直前の確定した索引を開き直し、再起動前と同じ名前と型付きの資源 ID を返すことを確かめる。正式な起動イメージは M05.05 の実装が要る | (a)(b) |

### M20 Context / App Session / Surface

| 項目 | 判定 | 確かめた場所 | 根拠 | 残りの作業 | 残りの種類 |
| --- | --- | --- | --- | --- | --- |
| M20.01 | 一部 | Host | Files が選択を `ContextPublisher` 経由で明示的に出す `apps/nagi-files/tests/context_handoff.rs` の `files_selection_requires_owner_mapping_and_a_fresh_context_read_grant`、`files_reopen_keeps_the_logical_session_but_requires_a_new_live_selection`、`files_context_tracks_the_same_resource_across_rename_save_and_replacement`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d）。`crates/nagi-app-context-contract` の試験は PR 用の workflow だけで走り、取り込み済み #1450 の head で `restart_restores_the_logical_session_without_restoring_live_context`・`acquisition_rechecks_permissions_and_discloses_only_requested_fields` が成功（[run 52406962864](https://github.com/Roy-To/NagiOS/actions/runs/52406962864/job/162109236143)、8b8e848f。その後このクレートは main で変わっていない） | 対応表の M20 の Linux acceptance work は、アプリの利用側を通した明示的な公開、許可と取り消し、論理 Session の再起動、アプリのメモリを読まないこと、機器に依らない契約での desktop の面を、実際に動かして確かめることを求める（M20.02・M20.03 と同じ文）。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M20.02 | 一部（推測） | Host | `services/nagi-ai/src/browser_context.rs` の `summarize_uses_public_api_and_keeps_logical_context_and_page_untrusted`、`workspace_context_is_filtered_by_the_trusted_authority`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d） | 中核がほかのアプリのメモリを読まないことを、起動した Minagi で確かめる。正式な起動イメージは M05.05 の実装が要る | (a)(b) |
| M20.03 | 一部 | QEMU（開発用）と Host | Host: `restart_restores_the_logical_session_without_restoring_live_context`（別の Host プロセスで論理 Session を戻し、古い実行からの publish を拒否。[run 52406962864](https://github.com/Roy-To/NagiOS/actions/runs/52406962864/job/162109236143)、8b8e848f、#1450 の head）、`files_reopen_keeps_the_logical_session_but_requires_a_new_live_selection`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d）。開発用の起動: 同じ Data の再起動後に保存済みの Notes を開き、論理 Session ID と持ち主が同じ（`run_notes_logical_reboot.py`、[run 52440280916](https://github.com/Roy-To/NagiOS/actions/runs/52440280916/job/162221371747)、a20b6e39、`release_accepted=false`） | 正式な起動イメージで、新しい実行 ID に切り替わることと、古い実行からの Context の publish を拒否することを確かめる。正式な起動イメージは M05.05 の実装が要る | (a)(b) |
| M20.04 | 一部 | Host | `acquisition_rechecks_permissions_and_discloses_only_requested_fields`（[run 52406962864](https://github.com/Roy-To/NagiOS/actions/runs/52406962864/job/162109236143)、8b8e848f、取り込み済み #1450 の head。その後このクレートは変わっていない）、`files_selection_requires_owner_mapping_and_a_fresh_context_read_grant`、`files_copy_requires_its_own_selection_read_permission`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d） | 対応表の M20 の Linux acceptance work は、アプリの利用側を通した明示的な公開、許可と取り消し、論理 Session の再起動、アプリのメモリを読まないこと、機器に依らない契約での desktop の面を、実際に動かして確かめることを求める（M20.02・M20.03 と同じ文）。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M20.05 | 一部 | Host | `crates/nagi-desktop-surface-contract` の 33件がすべて成功。そのうち `public_surface_contracts_stay_device_neutral_and_accept_generic_input`（小さい面と最大の面で同じ形の電文、汎用の入力）、`desktop_server_and_app_client_exchange_a_committed_frame_on_the_child_stream`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d）。開発用の起動で Desktop から各アプリを使う流れも成功（[run 53218519566](https://github.com/Roy-To/NagiOS/actions/runs/53218519566/job/164803421133)、0deb13f5） | 対応表の M20 の Linux acceptance work は、アプリの利用側を通した明示的な公開、許可と取り消し、論理 Session の再起動、アプリのメモリを読まないこと、機器に依らない契約での desktop の面を、実際に動かして確かめることを求める（M20.02・M20.03 と同じ文）。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |

### M21 SDK / アプリの生態系

この項目は段階6（条件付き）です。`sdk` は別の担当で、#246 は別の PR です。

| 項目 | 判定 | 確かめた場所 | 根拠 | 残りの作業 | 残りの種類 |
| --- | --- | --- | --- | --- | --- |
| M21.01 | 一部 | Host | M21 external SDK Linux Host で、checkout の外に `cargo init` した見本が `sdk/rust` だけを直接の依存にしてビルドでき、「PASS external portable sample validation and independent NAPP/XAPP readback」（[run 53244704586](https://github.com/Roy-To/NagiOS/actions/runs/53244704586/job/164887869617)、取り込み済み #1668 の head 7f1625d6）。`sdk/rust` はリポジトリの `crates/nagi-model` を path で引くため、配布された SDK だけで閉じてはいない | 0.2 で配布する SDK の固定版（リポジトリの外から取れる形）で、外部の見本をビルドする。今の `sdk/rust` は `crates/nagi-model` を path で引くので、リポジトリの外から取れる形にする実装が要る | (a)(b)(c) |
| M21.02 | 一部 | QEMU（開発用）と Host | Host: 署名済みパッケージの読み戻し、導入したネイティブの見本の起動（[run 53244704586](https://github.com/Roy-To/NagiOS/actions/runs/53244704586/job/164887869617)、7f1625d6）。開発用の起動: 署名済みの見本を監督が起動して終了を回収し、停止後の Data の導入世代と実行ファイルの SHA-256 が起動時の記録と作った ELF に一致（M21 external SDK Linux product path、scope `development_sdk_sample`、`release_accepted=false`、[run 53247555540](https://github.com/Roy-To/NagiOS/actions/runs/53247555540/job/164897045874)、8b4f7762、main への push） | 正式な配布候補で、パッケージの検証・導入・監督からの起動を確かめる | (a)(b) |
| M21.03 | 一部 | QEMU（開発用）と Host | Host: 「Host grants ... passed」（未宣言の権限の拒否、一回だけの許可の終了時の失効、次回の起動での同意の取り直し。[run 53244704586](https://github.com/Roy-To/NagiOS/actions/runs/53244704586/job/164887869617)、7f1625d6）。開発用の起動: 起動中の見本で `no_undeclared_grant=true retired=true`（[run 53247555540](https://github.com/Roy-To/NagiOS/actions/runs/53247555540/job/164897045874)、8b4f7762） | 製品の同意画面と IPC を通して、宣言した権限が同意の後にだけ使え、拒否したら操作が実行されないことを確かめる | (b) |
| M21.04 | 一部 | Host | `sdk/rust` の `manifest_contract_rejects_incompatible_sdk_major_version`、`unsupported_intent_and_version_are_rejected`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d） | 対応表の M21 の Linux acceptance work の1文目は Rust SDK と C ABI の両方を保つことを求める（M21.05 と同じ文）。Rust 側の版の試験は通っているが、C ABI の `sdk/c/include/nagi_sdk.h` には版の定数や `application@1` の表記がなく、`test_generated_bindings_use_the_documented_idl_revision` も Rust 側だけを確かめる。`docs/0.2/PACKAGE_SDK_CONTRACT_VERSIONS.md` の版表は C と Rust の bindings が同じ IDL の `application@1` から作られると書く（M29.02 の「ある」はこの文書の版表）が、C の API 自体には利用者が確かめられる版がない。C ABI でも SDK の版を明示し、その試験を足す（`sdk` はこの点検では変えない） | (b) |
| M21.05 | 一部 | Host | `application_v1_fixture_roundtrips_through_generated_bindings`、`external_application_preserves_a_localized_error_inside_the_ipc_frame` ほか2件と「PASS application@1 generated bindings and C/Rust host clients with the shared fixture」（[run 53244704586](https://github.com/Roy-To/NagiOS/actions/runs/53244704586/job/164887869617)、7f1625d6）。`application_v1_fixture_roundtrips_through_generated_bindings` は [run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)（4c35407d）でも成功 | C と Rust の host client が同じ fixture で往復すること（「PASS application@1 generated bindings and C/Rust host clients with the shared fixture」）を、点検した時点の main で Actions で実行した記録を残す。この行は #1668 の枝の run 53244704586 にしか出ず、その後 main で `sdk/rust/src/app_contract/capability.rs` が変わった（M12.04 と同じ扱い）。Rust 側の4件は run 53252357377 で ok だが、対応表の M21 は C ABI も保つことを求めるので、Rust 側だけでは「ある」にしない | (a) |
| M21.06 | 一部 | Host | 「intent opt-in passed」（宣言した intent だけを受け取り、未宣言なら起動の引数に渡さない。[run 53244704586](https://github.com/Roy-To/NagiOS/actions/runs/53244704586/job/164887869617)、7f1625d6）、`declared_intent_and_payload_free_deep_link_validate`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d）。0.2 の署名済み XAPP v1 では intent の宣言が投影されず、製品の intent の配送はない（[0.2 の既知の制限](REFERENCE_ENVIRONMENTS_AND_LIMITATIONS.md) に記載） | Level 0 からより深い統合へ、非公開の API なしで進めることを製品で確かめる。製品の intent の配送を入れるか、既知の制限のまま残すかを決める | (b)(c) |

### M22 一人称アプリの共通枠組み

| 項目 | 判定 | 確かめた場所 | 根拠 | 残りの作業 | 残りの種類 |
| --- | --- | --- | --- | --- | --- |
| M22.01 | 一部 | Host | `tests/first-party-integration` の `notes_feed_search_activity_and_wayback_with_canonical_ids`、`files_search_and_operations_use_real_service_and_share_activity`、`m17_common_model.rs` の `notes_and_files_mutations_share_activity_and_checkpoint_actions` が共通の型で通る（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894498)、9961d185、69件成功）。重複したローカル型が残っていないかの点検はしていない | Files・Notes・Home・Search・Activity・Wayback に、公開契約と重複するローカル型が残っていないかを点検し、残っていれば共通契約に寄せる | (b)（推測） |
| M22.02 | ある | Host | `tests/first-party-integration` の Host 参照試験 69件（lib 48、`m07_app_surface` 10、`m07_focus_outline` 7、`m17_common_model` 1、`m25_m26_host_acceptance` 3）がすべて成功（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894498)、9961d185）。`user/nagi-home-search` 177件＋`tests/product.rs` 51件も同じ run で成功 | なし | — |
| M22.03 | 一部 | QEMU（開発用）と Host | 開発用の起動で、製品の Notes・Files・Home を画面から操作: Home の Activity から保存済みの Notes を開く `notes-activity`（[run 52437058789](https://github.com/Roy-To/NagiOS/actions/runs/52437058789)、45dde13f、英語）、Home の横断検索 `home-search-setup`（[run 53220084270](https://github.com/Roy-To/NagiOS/actions/runs/53220084270)、0deb13f5、英語のみ。Files の対象2件は停止した Data の写しに試験用に書き足したもの）。Host は `activity_target_opens_the_real_notes_resource_after_policy_checks`（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894498)） | 正式な（リリース設定の）起動イメージで、実アダプタ経由の横断検索と Activity・Wayback を確かめる。今の起動イメージの作り方では Home は開発用の設定（`nagi_dev_home_input_acceptance`）を付けたときだけ入る（推測） | (b) |
| M22.04 | 一部 | QEMU（開発用）と Host | Host: `notes_feed_search_activity_and_wayback_with_canonical_ids`、`open_follows_the_file_identity_after_a_rename`、`cross_app_internal_ids_remain_locale_neutral`（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894498)、9961d185）。開発用の起動で `notes-activity` の「Activity target matches the saved edited Notes object」（[run 52437058789](https://github.com/Roy-To/NagiOS/actions/runs/52437058789)、45dde13f。版が古い） | 正式な起動イメージで、Resource・Object・Action・Activity の ID が1往復で一致することを通しで確かめる | (a)(b) |
| M22.05 | 一部 | Host | `user/nagi-package` の `shipped_first_party_manifests_declare_only_explicit_authority`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d）、`agent_files_mutation_fails_closed_without_delegation_provenance`、`host_notes_actions_and_activity_reject_agents_without_delegation_provenance`（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894498)）。Settings の `product_identity_is_fixed_and_manifest_has_no_broad_grants` と Python の `test_files_manifest_grants_only_the_two_search_capabilities` は実行記録なし（後者は pinned candidate の unittest が `-v` なしで名前が出ない） | target で各アプリの実効権限が宣言内に収まり、宣言外の操作を拒否することを確かめる。Settings と Python の試験を名前が残る形で Actions で実行する。正式な起動イメージは M05.05 の実装が要る | (a)(b) |

### M23 Files 0.2

| 項目 | 判定 | 確かめた場所 | 根拠 | 残りの作業 | 残りの種類 |
| --- | --- | --- | --- | --- | --- |
| M23.01 | 一部 | QEMU（開発用）と Host | 開発用の起動: 作成は毎日の main boot check の `run_main_image_flow.py`（files persisted・saved_text が英日で true）、改名・ごみ箱・復元は同じ run の `edits`（item renamed・restored item kept・deleted item in the trash）（[run 53218519566](https://github.com/Roy-To/NagiOS/actions/runs/53218519566)、0deb13f5）。複製と移動は `files-move`（[run 52160927660](https://github.com/Roy-To/NagiOS/actions/runs/52160927660)、3fd0c26c、版が古い）。完全削除は `files-delete-confirmation` で、拒否後と承認後を停止した同じ Data で読み戻し（「M23.02 denial preserves both fixture entries and bytes」「M23.01 confirmation removes only the selected trash entry」）（[run 52445004706](https://github.com/Roy-To/NagiOS/actions/runs/52445004706)、d455567b、版が古い）。Host の `memory_copy_move_and_rename_preserve_expected_identity` ほか（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)） | 正式な起動イメージで、今の main の版で8操作（作成・コピー・移動・改名・複製・ごみ箱・復元・完全削除）をまとめて確かめる。コピーは起動した Minagi ではまだ確かめていない。正式な起動イメージは M05.05 の実装が要る | (a)(b) |
| M23.02 | 一部 | Host | `permanent_delete_requires_a_bound_one_use_confirmation`、`sandbox_permanent_delete_requires_confirmation_and_removes_trash_data`、`ordinary_files_dispatch_cannot_permanently_delete`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d）。参考として開発用の起動の `files-delete-confirmation`（[run 52445004706](https://github.com/Roy-To/NagiOS/actions/runs/52445004706)） | 対応表の M23 の Linux acceptance work は、完全削除を含むすべての操作を、方針・実際の Context・Workspace とともに target で行うことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M23.03 | 一部 | QEMU（開発用）と Host | Host: `memory_copy_move_and_rename_preserve_expected_identity`、`workspace_actions_use_the_same_resource_across_sandbox_rename_and_reopen`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)）。開発用の起動の `files-move` で「M23.03 same-volume move retains the owner inode」（[run 52160927660](https://github.com/Roy-To/NagiOS/actions/runs/52160927660)、3fd0c26c、版が古い） | 起動した Minagi で、移動の前後で型付きの資源 ID が一致することを読み戻す（今の確認は inode まで）。正式な起動イメージは M05.05 の実装が要る | (a)(b)（推測） |
| M23.04 | 一部 | Host | `apps/nagi-files/tests/context_handoff.rs` の `files_selection_requires_owner_mapping_and_a_fresh_context_read_grant`、`files_copy_requires_its_own_selection_read_permission`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d）。旧表の根拠は手元（H）だけだったが、Actions の実行記録を確かめた | 対応表の M23 の Linux acceptance work は、完全削除を含むすべての操作を、方針・実際の Context・Workspace とともに target で行うことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M23.05 | 一部 | Host | `workspace_action_adds_a_reference_without_moving_the_file`（追加と削除の両方で元のファイルが動かない）、`workspace_remove_refusal_is_recorded_and_preserves_the_existing_reference`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d） | 対応表の M23 の Linux acceptance work は、完全削除を含むすべての操作を、方針・実際の Context・Workspace とともに target で行うことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M23.06 | 一部 | QEMU（開発用）と Host | Host: `search_filters_inaccessible_resources_and_keeps_metadata_only_results`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)）、`files_search_respects_the_service_capability_authorizer`（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894498)）。開発用の起動: `files-search-consent`（拒否・許可・同じ起動での再検索・別の起動での再同意）（[run 52433258966](https://github.com/Roy-To/NagiOS/actions/runs/52433258966)、cea9d139、版が古い）。Home 経由では `home-search-setup` が再ログイン後と再起動後に Files の結果が消え、新しい同意で戻ることを確かめた（[run 53220084270](https://github.com/Roy-To/NagiOS/actions/runs/53220084270)、0deb13f5、英語のみ）。`files-search-consent-reboot` は Actions で一度も実行されていない | Files 単体の再起動後の再同意（`FILES_SEARCH_CONSENT_REBOOT`）を Actions で実行する。別プロファイルから資源の存在が漏れないことを起動した Minagi で確かめる。正式な起動イメージで再実行する。正式な起動イメージは M05.05 の実装が要る | (a)(b) |
| M23.07 | 一部 | Host | `activity_and_wayback_hooks_receive_transaction_and_truthful_reversibility`、`agent_mutation_fails_closed_when_activity_is_unavailable`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)）、`files_search_and_operations_use_real_service_and_share_activity`（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894498)） | 起動した Minagi で、アプリとエージェントの変更が Activity に残ることを確かめる。正式な起動イメージは M05.05 の実装が要る | (a)(b)（推測） |
| M23.08 | 一部 | Host | `checkpoint_failure_is_visible_and_does_not_fake_checkpoint_success`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)）、`files_read_authorized_rename_captures_a_real_wayback_snapshot`（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894498)） | 起動した Minagi で、対応する変更の checkpoint と復元が本当のとおりに動くことを確かめる。正式な起動イメージは M05.05 の実装が要る | (a)(b)（推測） |

### M24 Notes 0.2

| 項目 | 判定 | 確かめた場所 | 根拠 | 残りの作業 | 残りの種類 |
| --- | --- | --- | --- | --- | --- |
| M24.01 | 一部 | QEMU（開発用）と Host | Host: `user/nagi-notes/tests/acceptance.rs` の `creates_edits_saves_closes_and_reopens_with_stable_identities`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d）。開発用の起動: 毎日の main boot check の `run_main_image_flow.py` で、英日とも Notes が persisted・saved_text とも true、`edits` で「note title and body edited」（[run 53218519566](https://github.com/Roy-To/NagiOS/actions/runs/53218519566)、0deb13f5）。起動は開発用で、正式な受入ではない | 対応表の M24 の Linux acceptance work は、target での繰り返しと、まとめた Activity を求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M24.02 | 一部 | QEMU（開発用）と Host | Host: `failed_save_keeps_dirty_content_and_retry_persists_it`、`close_failure_keeps_document_open_and_dirty_until_retry_succeeds`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)）。開発用の起動の `data-full` で「note saved with Data full is whole or absent」が英日で true（[run 53218519566](https://github.com/Roy-To/NagiOS/actions/runs/53218519566)、0deb13f5）。同じ run で「starts with Data completely full」は既知の失敗（#1119） | 起動した Minagi で自動保存の障害を起こし、変更が残り成功と表示しないことを確かめる。#1119 を直す | (a)(b) |
| M24.03 | 一部 | QEMU（開発用）と Host | Host: `host_backend_never_overwrites_a_revision_written_by_another_store_instance`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)）。開発用の起動の `edits` で「original note revisions unchanged after edit and reboot」が英日で true（[run 53218519566](https://github.com/Roy-To/NagiOS/actions/runs/53218519566)、0deb13f5、再起動1回）。3回起動の `run_notes_revision_checks.py`（#1675、workflow「Minagi Notes revision checks」）は手元の QEMU だけで、Actions の実行記録なし（workflow の run は0件） | 「Minagi Notes revision checks」を Actions で実行し、記録を残す。正式な起動イメージで再実行する。正式な起動イメージは M05.05 の実装が要る | (a)(b) |
| M24.04 | 一部 | Host | `revision_restore_is_reversible_and_restore_as_copy_gets_new_object_ids`、#1674 の `restoring_an_earlier_revision_can_be_undone_by_restoring_the_later_one`、`an_unknown_earlier_revision_is_refused_and_changes_nothing`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d）。ゲストが書いたデータを使う `guest_written_notes_object_restores_and_returns` は CI では ignored で、実行は #1675 の手元の QEMU だけ | 「Minagi Notes revision checks」を Actions で実行する。起動した Minagi の Notes には前の版を選んで戻す画面がないため、画面から戻すには実装が要る | (a)(b) |
| M24.05 | 一部 | QEMU（開発用）と Host | Host: `notes_search_policy_filters_before_candidate_text_is_returned`、`denied_notes_never_return_title_tag_or_body_search_text`（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894498)）。開発用の起動の `home-search-setup` で、同意前は Notes の行が出ず、同意後に題名と本文が出た（[run 53220084270](https://github.com/Roy-To/NagiOS/actions/runs/53220084270)、0deb13f5、英語のみ） | 日本語の検索と、正式な起動イメージでの確認 | (a)(b) |
| M24.06 | 一部 | Host | `tests/first-party-integration` の `one_notes_edit_batch_is_grouped_in_one_shared_activity_transaction`（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894498)、9961d185）。旧表の根拠は手元（L）だけだったが、Actions の実行記録を確かめた | 対応表の M24 の Linux acceptance work は、target での繰り返しと、まとめた Activity を求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M24.07 | 一部 | Host | `albert_page_and_selection_reference_survives_host_persistence`、`albert_reference_roundtrips_through_public_action_and_fresh_host_view`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d） | 起動した Minagi で、別のアプリからの型付き参照を往復させる（Albert は起動イメージにない） | (b)（推測） |

### M25 Activity と Wayback のアプリ

| 項目 | 判定 | 確かめた場所 | 根拠 | 残りの作業 | 残りの種類 |
| --- | --- | --- | --- | --- | --- |
| M25.01 | 一部 | Host | `user/nagi-history` の `activity_view_distinguishes_the_four_required_actor_kinds`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d）。旧表の根拠は手元（L）だけだったが、Actions の実行記録を確かめた | 対応表の M25 の Linux acceptance work は、実際の Activity から資源と復元への流れで、行為者が見えることを確かめることを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M25.02 | 一部 | Host | `failed_files_operation_is_recorded_as_failure_without_success_wording`（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894498)）、`failed_operations_and_transaction_grouping_are_preserved`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)） | 起動した Minagi のアプリで、失敗と一部失敗が本当のとおりに表示されることを確かめる。正式な起動イメージは M05.05 の実装が要る | (a)(b)（推測） |
| M25.03 | 一部 | QEMU（開発用）と Host | 開発用の起動の `notes-activity`（4項目。Activity から保存済みの編集対象と同じ Notes を開く）（[run 52437058789](https://github.com/Roy-To/NagiOS/actions/runs/52437058789)、45dde13f、英語）、`notes-activity-reboot` で再起動後も同じ Activity 項目から開く（[run 52458412725](https://github.com/Roy-To/NagiOS/actions/runs/52458412725)、a4317351、[run 53073503516](https://github.com/Roy-To/NagiOS/actions/runs/53073503516)、82340aa9）。いずれも版が古い。Host は `activity_target_opens_the_real_notes_resource_after_policy_checks`（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894498)） | 正式な起動イメージで Activity から対象の資源を開く。Activity は Home の中にあり、Home は開発用の設定のときだけ入る（推測） | (b) |
| M25.04 | 一部 | Host | `confirmed_conditional_undo_forwards_each_declared_inverse_exactly_once`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)） | 起動した Minagi のアプリで、戻せる出来事が対応する取り消し・復元に届くことを確かめる | (b)（推測） |
| M25.05 | 一部 | Host | `action_affordances_never_offer_undo_for_failed_or_irreversible_events`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)） | 起動した Minagi のアプリで、戻せない出来事に「元に戻す」が出ないことを確かめる。正式な起動イメージは M05.05 の実装が要る | (a)(b)（推測） |
| M25.06 | 一部 | Host | `notes_restore_keeps_its_activity_and_exact_saved_revision`（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894498)）、`crates/nagi-wayback` の試験（[run 53247555686](https://github.com/Roy-To/NagiOS/actions/runs/53247555686/job/164897046323)、8b4f7762）。#1666 の `incomplete_restore_with_extended_targets_is_rejected_before_append` は点検した時点の main の先頭（`4c35407d`）で成功（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)） | 起動した Minagi で文書を Wayback から復元する（Notes に前の版を選ぶ画面がない） | (b) |
| M25.07 | 一部 | Host | `fully_pinned_store_blocks_recovery_but_still_allows_restore_as_copy`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)）、`notes_restore_as_copy_keeps_reference_targets_and_distinct_history`（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894498)） | 起動した Minagi で複製として復元する | (b)（推測） |
| M25.08 | 一部 | Host | `checkpoint_timeline_preserves_pinned_checkpoint_after_cleanup`、`pinned_checkpoints_survive_bounded_retention`、`checkpoint_timeline_shows_pins_scope_and_time`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)） | 掃除のあとも固定した checkpoint が残ることを起動した Minagi で確かめる。正式な起動イメージは M05.05 の実装が要る | (a)(b)（推測） |
| M25.09 | 一部 | Host | `detail_and_checkpoint_views_fail_closed_on_visibility_policy`、`user/nagi-history/src/activity.rs` の `redacts_sensitive_metadata_and_never_copies_payload_bytes`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)） | 起動した Minagi のアプリの表示で、秘密の中身が出ないことを確かめる。正式な起動イメージは M05.05 の実装が要る | (a)(b)（推測） |

### M26 Home と Search のアプリ

| 項目 | 判定 | 確かめた場所 | 根拠 | 残りの作業 | 残りの種類 |
| --- | --- | --- | --- | --- | --- |
| M26.01 | 一部 | QEMU（開発用）と Host | Host: `registry_is_data_driven_and_has_stable_order`、`package_service_entries_merge_with_first_party_registry_as_unlaunchable_apps`、`home_and_search_list_and_open_only_apps_returned_by_the_owner`、`a_new_owner_surface_cannot_search_for_an_app_removed_between_launches`（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894254)、9961d185）。開発用の起動で、英日・キーボードとポインターの4通りで登録済み Notes を Home から開いた（`HOME_REGISTRY_OPEN`、[run 52430550134](https://github.com/Roy-To/NagiOS/actions/runs/52430550134)、9a680610、版が古い） | 正式な起動イメージで、実の登録簿から複数のアプリが並び、導入・起動可否の変化が反映されることを確かめる | (a)(b) |
| M26.02 | 一部 | Host | `coming_soon_app_is_not_launchable`、`an_installed_package_is_shown_but_never_opened`、`installed_packages_are_listed_and_never_offered_as_launchable`、`an_owner_refusal_keeps_the_app_selected_and_explains_that_it_did_not_open`、`home_and_search_list_and_open_only_apps_returned_by_the_owner`（Desktop owner が拒否すると理由を出し、明示の Enter のあとだけ次の要求を送る。#1471）（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894254)、9961d185） | 対応表の M26 の Linux acceptance work は、Linux の UI で、AI を切った字句検索・古い照会の破棄・アプリの起動の可否を示すことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M26.03 | 一部 | QEMU（開発用）と Host | 開発用の起動の `home-search-setup`（[run 53220084270](https://github.com/Roy-To/NagiOS/actions/runs/53220084270)、0deb13f5、英語のみ）。step の成功は、`--home-public-result` の10項目（同意前は対象なし、Notes と Files の別々の同意、Notes の題名と本文・Files のプレビューとフォルダー初ページを開く、各取消し後は他方だけ、サインアウトと再ログイン後は両方消える、再起動後は新しい同意まで出ない）がすべて true で、`scope: development_guest`・`release_accepted: false` のときだけ。Notes は画面から保存、Files の対象2件は停止した Data の写しに試験用に書き足したもの。同じ中身で [run 53085051586](https://github.com/Roy-To/NagiOS/actions/runs/53085051586)（2a16c779）も成功。Host は `one_query_finds_a_file_and_a_note_and_opens_the_selected_one`（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894498)）。E-4（[run 53227330378](https://github.com/Roy-To/NagiOS/actions/runs/53227330378)、b3b0cfbd）は Home の AI が日本語の質問に答えたもので、検索の確認ではない | 日本語での横断検索（今の `home-search-setup` は英語だけ）。正式な起動イメージで Home を入れて再実行する | (a)(b) |
| M26.04 | 一部 | QEMU（開発用）と Host | Host: `home_drops_workspace_and_continuation_metadata_without_visibility_rights`（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894254)）、`a_revoked_notes_lookup_does_not_hide_the_files_result_on_the_owner_channel`（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894498)）。開発用の起動の `home-search-setup` で、同意前と取消し後に対象の行が出ないことを確かめた（[run 53220084270](https://github.com/Roy-To/NagiOS/actions/runs/53220084270)、0deb13f5、英語のみ） | 正式な起動イメージで、権限のない私的な結果が除かれることを確かめる（別プロファイルの結果も） | (a)(b) |
| M26.05 | 一部 | Host | `a_slow_older_search_does_not_replace_the_newer_rows`、`clearing_search_to_blank_retires_pending_work_without_opening_the_previous_selection`（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894498)、9961d185） | 対応表の M26 の Linux acceptance work は、Linux の UI で、AI を切った字句検索・古い照会の破棄・アプリの起動の可否を示すことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M26.06 | 一部 | Host | `user/nagi-home-search` の `home_lexical_search_works_when_the_ai_provider_is_disabled`（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894254)、9961d185）。旧表の根拠は手元（L）だけだったが、Actions の実行記録を確かめた。E-4（[run 53227330378](https://github.com/Roy-To/NagiOS/actions/runs/53227330378)）は AI を有効にした側の確認で、この項目の根拠ではない | 対応表の M26 の Linux acceptance work は、Linux の UI で、AI を切った字句検索・古い照会の破棄・アプリの起動の可否を示すことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする | (a)(b) |
| M26.07 | 一部 | QEMU（開発用）と Host | Host: `file_and_note_fixtures_return_typed_open_object_actions`、`home_and_search_list_and_open_only_apps_returned_by_the_owner`（型付き `OpenApp`）（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894254)）、`one_query_finds_an_app_and_a_note_and_only_the_app_asks_for_a_launch`（[run 53247818259](https://github.com/Roy-To/NagiOS/actions/runs/53247818259/job/164897894498)）。開発用の起動で、結果の選択から Notes の題名と本文、Files のプレビュー、フォルダー初ページを開いた（[run 53220084270](https://github.com/Roy-To/NagiOS/actions/runs/53220084270)、0deb13f5、英語のみ） | 正式な起動イメージで、結果の操作が型付きの `OpenObject` として届くことを確かめる | (a)(b) |

### M27 Albert / Terminal / 中核体験

| 項目 | 判定 | 確かめた場所 | 根拠 | 残りの作業 | 残りの種類 |
| --- | --- | --- | --- | --- | --- |
| M27.01 | 一部 | Host | Ubuntu Host で Servo が loopback の HTTPS の試験用サーバーのページを描画し、Albert の枠の下の描画を確かめた（workflow「Servo S-1 Linux Host probe」の step「Render a fixture from a loopback-only HTTPS server」「Verify the real Servo frame under the Albert chrome」成功、[run 53161063026](https://github.com/Roy-To/NagiOS/actions/runs/53161063026)、#1664 の枠 f7339671。取込み後に `tools/servo` などは変わっていない）。実サイトでも Nagi の target でもない。#1655・#1664 で開発用の Servo 媒体を PID 1 に繋ぐ部分が入ったが、ゲストでの描画は未実行 | Nagi の target（起動した Minagi）で、代表的な実際の HTTPS サイトを描画する | (b) |
| M27.02 | 一部 | Host | `user/nagi-albert` の `only_the_assistant_receives_the_page_as_untrusted_context`、`a_page_that_changes_while_it_is_read_is_not_shared`、`sign_in_details_in_the_address_are_not_shared`、`only_web_addresses_are_shared`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)、4c35407d） | 実ブラウザーのページと選択を、Linux target の公開 Context 経路で確かめる | (b) |
| M27.03 | 一部 | Host | `bookmarking_a_page_again_after_a_restart_keeps_every_bookmark`、`a_page_that_cannot_be_stored_does_not_spoil_the_saved_session`、`as_many_bookmarks_as_can_be_added_are_saved_with_the_tabs_and_history`、`a_page_without_a_visit_does_not_replace_one_after_a_restart`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)） | Linux target のブラウザーで、実際のセッション・履歴・ブックマークを保存し、再起動で戻す | (b) |
| M27.04 | 一部 | Host | `user/nagi-notes` の `albert_reference_roundtrips_through_public_action_and_fresh_host_view`、`albert_page_and_selection_reference_survives_host_persistence`（[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377/job/164912405660)） | 実 Albert のページと選択を、公開の経路で別の一人称アプリに渡し、Linux target で読み戻す | (b) |
| M27.05 | 一部 | QEMU（開発用）と Host | 開発用の起動の `run_terminal_input.py`: 英日・キーボードとポインターで、Desktop から Terminal を開き `echo`・`mkdir`・`ls`・`exit` を行い、同じ Data の再起動後も作ったフォルダーが見えた（`TERMINAL_INPUT`、[run 52491276717](https://github.com/Roy-To/NagiOS/actions/runs/52491276717)、63da1a59。その後 #1551・#1557・#1657 で `user/nagi-terminal` が変わったので版が古い。Terminal は開発用の設定 `nagi_dev_terminal_input_acceptance` を付けたときだけ起動イメージに入る）。Host: Terminal host tests 93件（`self_restrict.rs` の `child_adds_the_filter_and_tries_the_refused_calls`、`the_filter_refuses_starting_programs_and_memory_files`、`paths_through_files_and_the_root_itself_are_refused` など）（[run 53247555497](https://github.com/Roy-To/NagiOS/actions/runs/53247555497/job/164897045898)、8b4f7762）、PID 1 release-desktop の `terminal_storage_is_attached_only_for_terminal`、`keyboard_can_focus_and_launch_terminal_without_a_pointer`（[run 53247555514](https://github.com/Roy-To/NagiOS/actions/runs/53247555514/job/164897045918)、8b4f7762。同じ run の storage-and-identity は失敗）、Product app executables の Terminal ELF 検査（[run 53252357362](https://github.com/Roy-To/NagiOS/actions/runs/53252357362)、4c35407d） | Terminal を正式な起動イメージに入れ、今の main の版で、起動・終了・作業領域と権限の境界を起動した Minagi で確かめる | (a)(b) |
| M27.06 | ない（推測） | なし | Linux 0.1 にブラウザは含まれない。対応表の案（振る舞いの等価 fixture と 0.1 の platform 回帰）を出した記録は見つからない | 何と比べるかを統合の担当が決め、等価 fixture と回帰の試験を用意する | (b)(c) |
### M28 全体統合 / 安全 / 負荷 / アクセシビリティ

| 項目 | 判定 | 確かめた場所 | 根拠 | 残りの作業 | 残りの種類 |
| --- | --- | --- | --- | --- | --- |
| M28.01 | 一部 | QEMU（開発用） | [run 51906552919](https://github.com/Roy-To/NagiOS/actions/runs/51906552919)（Minagi M28 baseline load probe、main `459c0156`、job 160481853454）の受領票に `scope: development_guest`、4 vCPU / 8 GiB、`fault_target: synthetic initramfs workload`、Notes・Calendar・Files・Settings を開いて `no_guest_oom_seen: true`、保存3件 true。負荷は合成の負荷で、基準の作業一式ではない。その後 #1668 で `run_main_image_baseline.py` などが変わったので版が古い。参考: 実 AI と4アプリの計測 [run 51940528661](https://github.com/Roy-To/NagiOS/actions/runs/51940528661)（#1258 の head `0f8bb9ca`、`scope: test_only_guest`、`no_guest_oom_seen: true`、生成中の最低 MemAvailable 7,861,920 KiB）は、計測の試験ファイルが #1668 で変わったため根拠にしない | 基準の作業一式（Desktop、Home、Files、Notes、Albert 3〜5 タブ、Terminal、Activity、Wayback、Search、通知、背景の仕事、Granite）を、固定のリリース設定のイメージで同時に動かして OOM がないことを記録する。今の main で計測し直す。点検の後に main に入った #1687 は M28 の計測の記録の出し方の修正で、新しい run がないため判定は変わらない | (a)(b) |
| M28.02 | 一部 | QEMU（開発用） | [run 51906552919](https://github.com/Roy-To/NagiOS/actions/runs/51906552919)（`459c0156`、開発用、合成負荷）の `app_first_change_seconds` が Notes 0.284、Calendar 0.593、Files 0.229、Settings 0.282 秒。[run 51514097697](https://github.com/Roy-To/NagiOS/actions/runs/51514097697)（Minagi main long-use check、`7ba7d76b`、CYCLES=30、英日 passed）で開く時間の first five / last five が Notes 0.28→0.39 秒（en）。負荷なしの長時間の試験で Notes を開く時間が伸びる件は #1141 | 基準負荷と、AI・背景の仕事が競合する中での入力から画面変化までの分布を、固定のリリース設定のイメージで測り、DEC-116 と比べる。点検の後に main に入った #1687 は M28 の計測の記録の出し方の修正で、新しい run がないため判定は変わらない | (a)(b) |
| M28.03 | 対象外 | 文書 | 0.2 の対象外（[DEC-133](../product-decisions/DEC-133-audio-0.2-scope.md)）。[run 51906552919](https://github.com/Roy-To/NagiOS/actions/runs/51906552919) の受領票も `audio: unmeasured: baseline QEMU argv has no audio device` | — | — |
| M28.04 | 一部（推測） | QEMU（開発用）と Host | [run 53227330378](https://github.com/Roy-To/NagiOS/actions/runs/53227330378)（Minagi E-4 development Home inference、`b3b0cfbd`、job 164831963081）: `scope: development_guest`、`formal_e4_accepted: false`、`accelerator: kvm`、日本語の質問で `generated_tokens: 10`、Home の `question_unchanged`・`body_changed_after_pending`・`body_stable` が true。生成中も Home の画面が更新されたことまでで、ほかのアプリの応答や資源の占有は測っていない。Host: [run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377)（Nagi CI ubuntu-host、`4c35407d`、job 164912405660）の `installed_selection::tests::runtime_bridge::zero_admission_limits_are_rejected_before_a_service_can_load_a_model` ok。モデルを使う場合と使わない場合の4アプリの比較手順は `files-m28-real-ai.yml` にあるが、#1668 以降の run ではどれも「Measure …」の手順が skipped（例: [run 53244704555](https://github.com/Roy-To/NagiOS/actions/runs/53244704555)） | 同じイメージでモデルの生成中と不使用の時のアプリの応答とメモリ・CPU を比べる計測を今の main で実行する。製品の起動経路での受け入れ制御（admission）を target で確かめる | (a)(b) |
| M28.05 | 一部 | QEMU（開発用） | [run 52464668339](https://github.com/Roy-To/NagiOS/actions/runs/52464668339)（Minagi main long-use check、`1d4bfe4a`、job 162301667163、`CYCLES=1`・`MEASURE_SAME_BOOT=true`）が英日とも `passed: true`。`run_main_image_longrun.py` の `same_boot_part` で、1回の起動中に Desktop の往復を13回して「host QEMU RSS is bounded within one boot」「host QEMU descriptors return to their baseline」を判定し、`passed` はその判定を含む（各値はログに出ず、artifact にある）。[run 51514097697](https://github.com/Roy-To/NagiOS/actions/runs/51514097697)（`7ba7d76b`、30回）で `qemu rss mib at desktop` が 494.0→493.8 MiB（en）。どちらもホスト側の QEMU プロセスの値で、ゲスト内のメモリやハンドルではない。スクリプトは #1668 で変わったので版が古い | ゲスト内のメモリとハンドル（各サービスのプロセス）を1回の長い起動の中で測る。基準負荷で測る。今の main で再実行する。正式な起動イメージは M05.05 の実装が要る | (a)(b) |
| M28.06 | 一部 | Host | [run 53247555686](https://github.com/Roy-To/NagiOS/actions/runs/53247555686)（Standalone crate host tests、`8b4f7762`、job 164897046617 crates/nagi-capability）の `committed_revoke_and_explicit_deny_survive_a_fresh_host_process`、`committed_revoke_and_explicit_deny_survive_failed_checks_and_reload` が ok。`crates/nagi-capability` は `8b4f7762` 以降 main で変わっていない。起動した Minagi での確認はない（安全面の一覧の AUTH-02 も OPEN） | 共通のリリース経路で、拒否・取り消した権限が再起動後も拒否されることを target で確かめる | (a)(b)（推測） |
| M28.07 | 一部 | Host | [run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377)（Nagi CI ubuntu-host、`4c35407d`、job 164912405660）の `service::tests::one_service_crash_loop_does_not_disturb_a_peers_restart_state`、`host_child_abort_produces_readable_crash_and_health_snapshots`（#1507）、`host_service_restart_reaps_a_child_that_exceeds_its_deadline`（#1311）が ok。#1668 の本文では M28.07 の PID 1 の選択はコンパイルとリンクだけで、ゲストでの結果はない | target で1つのサービスをクラッシュさせて再起動し、関係のないサービスの状態が壊れないことを確かめる注入試験 | (a)(b) |
| M28.08 | 一部 | QEMU（開発用）と Host | [run 53218519566](https://github.com/Roy-To/NagiOS/actions/runs/53218519566)（Minagi main boot check、schedule、`0deb13f5`、job 164803421133）: flow の英日で Notes・Calendar・Files が再起動後に Data に残る（`persisted`・`saved_text` true）。edits の英日 passed（「original note revisions unchanged after edit and reboot」など）、power-cut の英日 passed。data-full と data-full-start は英日とも「starts with Data completely full」「starts with Data full」が false で #1119 の既知の失敗（12/26〜1/2 の日次8回すべてで再現）。空きを戻した後は「starts again after space is freed」「earlier note intact after space was freed」が true。[run 51569492948](https://github.com/Roy-To/NagiOS/actions/runs/51569492948)（Minagi main audit checks、`69dbb7c3`）で3回起動後に英日の保存文字が残る。Host: [run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377) の `host_service_restart_reopens_note_content_and_continues_editing` ok。日次の run は #1668（`8b4f7762`）より前の版 | #1119（Data の空きが 0 のときに起動できない）を直す。サービス単体の再起動をまたいだ保存の確認を target で行う。リリース設定のイメージで同じ確認をする | (a)(b) |
| M28.09 | 一部（推測） | QEMU（開発用）と Host | Host: [run 53214121214](https://github.com/Roy-To/NagiOS/actions/runs/53214121214)（Nagi Linux host matrix、#1666 の head `1139b7c3`、取り込み済み、job 164789512156 x86_64 と 164789511792 aarch64）の `h01_create_insert_move_delete_and_read_without_ai` ok（`crates/nagi-writer-core`・`tests/writer-core` はその後変わっていない）。[run 53244704723](https://github.com/Roy-To/NagiOS/actions/runs/53244704723)（M24 embedding、#1668 の head `7f1625d6`、job 164887870131）の `missing_model_is_reported_as_unavailable` ok。QEMU: [run 53218519566](https://github.com/Roy-To/NagiOS/actions/runs/53218519566) の build.json にモデルの媒体がなく（E-4 の run だけが `local-ai-model.raw` を付ける）、その起動で Notes・Calendar・Files・Settings の流れが英日で通った。AI なしを目的にした試験ではない（推測） | モデルの実行環境なしを明示した通し試験を固定のイメージで行い、Home・Search の AI の部分が「使えない」を返し、ほかの中核アプリが使えることを確かめる。正式な起動イメージは M05.05 の実装が要る | (a)(b) |
| M28.10 | 一部 | QEMU（開発用）と Host | [run 52761773303](https://github.com/Roy-To/NagiOS/actions/runs/52761773303)（pinned development candidate、候補 `0c10b4b4`、`FIVE_APP_INPUT`、job 163305657738）で Home を含む5アプリの keyboard と pointer の経路が英日とも `passed: true`。[run 52491276717](https://github.com/Roy-To/NagiOS/actions/runs/52491276717)（候補 `63da1a59`、`TERMINAL_INPUT`）の手順「Verify Terminal input on the development guest」success（`run_terminal_input.py`: keyboard・pointer、初回と同じ Data の再起動、英日。結果の中身はログに出ない）。[run 53220084270](https://github.com/Roy-To/NagiOS/actions/runs/53220084270)（`0deb13f5`）の `home-search-setup` は英語だけのキー操作。Host: [run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377) の `focus::tests::tab_and_reverse_tab_select_open_dialog_scope_order`、`desktop_shell_model::tests::focus_cycles_and_only_key_press_activates` など focus の試験 78 件が ok。どの候補も今の main より前の版 | リリース設定の候補でキー操作とフォーカスの経路を確かめる。Albert など残りの代表アプリも含める | (a)(b)（推測） |
| M28.11 | 一部 | QEMU（開発用） | [run 53218519566](https://github.com/Roy-To/NagiOS/actions/runs/53218519566)（`0deb13f5`、job 164803421133）で `run_main_image_flow.py` の en・ja が passed、edits・power-cut・fast-typing も英日で passed（data-full は #1119）。[run 53227330378](https://github.com/Roy-To/NagiOS/actions/runs/53227330378) で日本語の質問に Home の AI が回答（開発用、回答の中身は人が見る前提）。PID 1 は開発用の設定（`linux_dev_ws10` など、`build_main_image.py`）で、リリース設定のイメージでの英日の試験はない。[run 52659374097](https://github.com/Roy-To/NagiOS/actions/runs/52659374097)（Minagi release boot smoke）は v0.1.1 を初回登録の画面まで起動するだけ | リリース設定の固定イメージで英日の簡易試験を通す | (a)(b)（推測） |
| M28.12 | 一部 | QEMU（開発用） | [run 53218519566](https://github.com/Roy-To/NagiOS/actions/runs/53218519566) のログの build.json に `source: 0deb13f5…` と、kernel・initramfs・system.raw・data-template.raw・init・各 xapp（署名済みパッケージと実行ファイル）の SHA-256 が出る。E-4 の [run 53227330378](https://github.com/Roy-To/NagiOS/actions/runs/53227330378) も `source: b3b0cfbd…` と各媒体のハッシュを出す | 基準負荷での統合結果を、リリースの固定のソースとビルドの指紋（BUILD_PROVENANCE_ARTIFACT_FINGERPRINT）に結びつける。リリースの固定の成果物と正式な起動イメージ（M05.05）が要る。まだない 0.2 のリリース（のコミット・タグ・成果物）が前提で、どの版をリリースにするかは本人の判断（M30.02） | (a)(b)(c) |

### M29 リリースの仕上げ / 文書 / 参照機器

| 項目 | 判定 | 確かめた場所 | 根拠 | 残りの作業 | 残りの種類 |
| --- | --- | --- | --- | --- | --- |
| M29.01 | 一部 | Host | [run 53247555686](https://github.com/Roy-To/NagiOS/actions/runs/53247555686)（Standalone crate host tests、`8b4f7762`、job 164897046570 tools/provenance-sbom-contract、16 passed）の `two_clean_checkouts_rebuild_the_same_host_artifact_and_fingerprint` ok。[run 53215112801](https://github.com/Roy-To/NagiOS/actions/runs/53215112801)（Nagi CI、#1671 の head `85f20fef`、取り込み済み、job 164792712785 m29-system-image-reproducibility）の `test_creation_order_is_normalized_but_mode_changes_remain_visible` OK（試験ファイルはその後変わっていない。main の run ではこの job は変更範囲の判定で skipped）。[run 52841970477](https://github.com/Roy-To/NagiOS/actions/runs/52841970477)（`901a90b2`）と [run 52844171583](https://github.com/Roy-To/NagiOS/actions/runs/52844171583)（`ba2fa32e`）の task24-release-dev-entry-gate がどちらも「Task24 ELF SHA-256: f066e485…」、開発用の印 0 件。今の main の [run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377) では f9f9758a…（版が違うので比較対象ではない） | Linux 製品の固定入力から、未署名の出力一式（PID 1、アプリ、System、Data の型）を別の絶対パスの clean checkout で再現する | (a)(b) |
| M29.02 | ある | 文書 | [Package と SDK の契約版表](PACKAGE_SDK_CONTRACT_VERSIONS.md)（点検した時点の main `4c35407d`）に独立した公開契約18件の版と互換条件を記載 | なし（項目は版の文書があることを求める。対応表の「freeze versioned API/docs」の固定は、リリースのときに行う M30 の作業） | — |
| M29.03 | 一部 | 文書 | [0.2 の参照環境と既知の制限](REFERENCE_ENVIRONMENTS_AND_LIMITATIONS.md) の「Known limits of the development evidence」（#1401、12/31 の `c274e327` で更新） | 根拠の文書自身が冒頭で、M29.03 にはリリース候補での確認が残ると書く（「the checks a release candidate still needs for M29.03 and M29.07」、表の「Release acceptance is still pending」）。リリース候補で既知の制限を確定する。その確認（文書の「the release acceptance run」や、同意と IPC の経路での許可の確認）はリリース設定の起動イメージで行うので、M05.05 の実装が先に要る（M29.07 と同じ）。まだない 0.2 のリリース（のコミット・タグ・成果物）が前提で、どの版をリリースにするかは本人の判断（M30.02） | (a)(b)(c) |
| M29.04 | 一部 | Host | [run 53111074598](https://github.com/Roy-To/NagiOS/actions/runs/53111074598)（Release source legal candidates、#1657 の head `dc872dac`、取り込み済み、job 164464928136）で `tools/legal` の sbom と notice が候補を作り、「PASS: no structural inventory or SPDX profile errors」、SHA256SUMS の確認が OK。同じログに「License expressions unknown, malformed, or conflicting: 378」「Components without located NOTICE reference: 368」。その後 main で Cargo.toml が変わった（`20295048`）ので版が古い。main の push ではこの workflow は動かない（PR とタグだけ） | 固定のリリースのコミットと同梱物で候補を作り直す。今の候補は source だけなので、M03.06 と同じく、カーネル・rootfs・アプリ・モデルの条項を含める実装が要る。未判定のライセンス 378 件と NOTICE の参照のない 368 件を判定する | (a)(b)(c) |
| M29.05 | ない | 文書 | 点検した時点の main（`4c35407d`）の [安全面の一覧](SECURITY_AUTHORITY_DISPOSITIONS.md) の8行（AUTH-01〜03、APP-01、NOTIFY-01、CONTRACT-01、KERNEL-01、RELEASE-01）はすべて OPEN で、冒頭に「OPEN; release-blocking」。[run 53252357377](https://github.com/Roy-To/NagiOS/actions/runs/53252357377) の `test_security_authority_dispositions`（例: `test_reassignment_does_not_clear_an_open_blocker`）は文書の整合を確かめるだけ | 各行の「Release condition」を満たす修正と否定の試験・target の試験を揃える。リリースのコミットで安全の担当者が非公開の報告が残っていないことを記録する | (a)(b)(c) |
| M29.06 | ある | 文書 | [0.2 仕様 §5.1〜5.2](Nagi_OS_0.2_Codex_Implementation_Spec.md#51-physical-hardware-policy) と [DEC-102](../product-decisions/DEC-102-hardware-support-staged-multidevice-linux-drivers.md) が、幅広い実機への対応を 0.2 のリリース条件から外している | なし（選定機器での検証は M29.07。DEC-102 の「未確定事項」は将来の機器の選定と受入で、0.2 のリリース条件に足すものではない） | — |
| M29.07 | 一部 | 文書 | [0.2 の参照環境と既知の制限](REFERENCE_ENVIRONMENTS_AND_LIMITATIONS.md) の「Hardware boundary checks」が計画を書き、「A second configuration and the fixed release evidence are still required」と明記。起動試験の記録は同じ QEMU 構成（q35、4 vCPU、8 GiB）だけ（例: [run 52761773303](https://github.com/Roy-To/NagiOS/actions/runs/52761773303)） | 別の構成か選定した実機で、同じ上位サービスの契約とデータの読み戻しを比べる。正式な起動イメージは M05.05 の実装が要る | (a)(b) |

### M30 Nagi OS 0.2 のリリース

| 項目 | 判定 | 確かめた場所 | 根拠 | 残りの作業 | 残りの種類 |
| --- | --- | --- | --- | --- | --- |
| M30.01 | ない | なし | M00〜M29 の必須ゲートが揃っていない（この表の M28・M29 にも「一部」「ない」が残る） | 必須ゲートの PASS | (a)(b)(c) |
| M30.02 | ない | なし | `gh api repos/Roy-To/NagiOS/releases` は v0.1.1 と v0.1.0（どちらも pre-release）だけ。タグも v0.1.0・v0.1.1・legacy-nagi-kernel-final だけで、0.2 のリリースのコミットはない | リリースのコミットを決めて固定する | (b)(c) |
| M30.03 | ない | なし | 0.2 の QEMU 受入はない。[run 52659374097](https://github.com/Roy-To/NagiOS/actions/runs/52659374097)（Minagi release boot smoke、`f4ae8056`）は v0.1.1 を初回登録の画面まで起動するだけ | リリースの QEMU 受入。まだない 0.2 のリリース（のコミット・タグ・成果物）が前提で、どの版をリリースにするかは本人の判断（M30.02） | (a)(b)(c) |
| M30.04 | 一部 | Host | v0.1.1 のリリースに `SHA256SUMS` と `verification.json` がある（Releases の API、16 ファイル）。[run 52659374097](https://github.com/Roy-To/NagiOS/actions/runs/52659374097)（job 162963556864）で v0.1.1 の kernel.bzImage・initramfs.cpio・system.raw・data-template.raw の `sha256sum --check` が OK。0.2 の成果物はない | 0.2 の成果物で同じハッシュの確認をする。0.2 の成果物を作るにはリリースの実装が要る。まだない 0.2 のリリース（のコミット・タグ・成果物）が前提で、どの版をリリースにするかは本人の判断（M30.02） | (a)(b)(c) |
| M30.05 | ない | なし | 0.2 のリリースがない（clean checkout の部分的な再現は M29.01） | 0.2 のリリースをクリーンな環境で再現する。まだない 0.2 のリリース（のコミット・タグ・成果物）が前提で、どの版をリリースにするかは本人の判断（M30.02） | (a)(b)(c) |
| M30.06 | ない | なし | 0.2 のリリースがない | 0.2 の一人称中核アプリの受入。まだない 0.2 のリリース（のコミット・タグ・成果物）が前提で、どの版をリリースにするかは本人の判断（M30.02） | (a)(b)(c) |
| M30.07 | 一部 | 文書 | #1670（2027-01-02 に main へ取り込み）で README（英日）・ROADMAP・RELEASE_NOTES・ACCESSIBILITY・0.1 のリリースガイドを、公開済みの v0.1.0・v0.1.1 と「0.2 は開発中」に合わせた。0.2 のリリースの文書はまだない。#1670 の本文で `docs/developer-preview/README.md` に旧独自カーネル時代の記述が残ると書かれている | 0.2 のリリースのコミットで、リリースの文書を受入に通った機能に合わせて書く。まだない 0.2 のリリース（のコミット・タグ・成果物）が前提で、どの版をリリースにするかは本人の判断（M30.02） | (b)(c) |
| M30.08 | 一部 | 文書 | `ROADMAP.md` の「0.3 (planned)」と `docs/product-decisions/roadmaps/Nagi_OS_0.3_Architecture_Roadmap_Revised.md`。`README.md`（95行目）と `README.ja.md`（86行目）が、0.3 の予定を 0.2 に含まないと書く（#1670） | リリースのコミットで、0.3 の予定を 0.2 の機能と書いていないかを点検し直す。リリースのコミットはまだなく、どの版をリリースにするかは本人の判断（M30.02 と同じ） | (a)(c) |

## 5. 起動した Minagi（QEMU）で確かめた項目（2027-01-02 に見直し）

起動試験は、`tools/linux-boot/build_main_image.py` が試験用の使い捨ての鍵で起動イメージを作り、QEMU（4 vCPU、8 GiB）で動かします。PID 1 は開発用の設定（`linux_dev_*` などの feature）を付けて作られ、受領記録はどれも `release_accepted=false` か、それに当たる値です。**どの run も開発用で、0.2 の正式な受入の合格ではありません。** カーネルは公開済みの v0.1.1 のものです。

- **毎日の main boot check**（`qemu-main-boot.yml`）。[run 53218519566](https://github.com/Roy-To/NagiOS/actions/runs/53218519566)（`0deb13f5`、1/2）で、`run_main_image_flow.py` の英語・日本語（登録・Notes・Calendar・Files・Sign out・再起動後の読み戻しと、Data に保存された文字の一致）と、`run_main_image_scenarios.py` の edits・power-cut・fast-typing（英日）が通りました。
- **Home の横断検索**（pinned candidate の HOME_SEARCH=search）。[run 53220084270](https://github.com/Roy-To/NagiOS/actions/runs/53220084270)（`0deb13f5`）の `home-search-setup` は、英語だけで次の10点を確かめます（`HOME_PUBLIC_CHECKS`）。止めた Data の写しに Files の試験用の2件を書き足し、Files の検索で両方が出ること。同意の前は Home に何も出ないこと。Notes と Files の同意の画面が別々に出て、取り消すと戻ること。2つの許可の後に Notes の1件と3件すべてが出ること。Notes の題名と本文、Files の下見とフォルダの最初の頁を開けること。片方の許可を取り消すともう片方だけが残ること。Sign out して入り直すと両方が消えること。再起動の後も、新しく許可するまで出ないこと。ログに出るのは「Home development checks finished.」の1行で、この1行は10点すべてが通ったときだけ出ます。Files の2件は画面から作ったものではなく、日本語では実行できません。2つ目の Profile の分離は確かめていません。
- **日本語の質問への Home の AI の回答**（E-4）。[run 53227330378](https://github.com/Roy-To/NagiOS/actions/runs/53227330378)（`b3b0cfbd`）は、日本語の質問に Granite が10トークンで回答し、質問の欄は変わらず、回答の欄が待ちの後に変わって止まったことを確かめました（KVM で実行、モデルは別の読み取り専用の媒体）。回答の中身の正しさは人が画面で確かめる前提（`human_visual_review_required: true`）で、機械では確かめていません。`model_load_ms` と `first_token_ms` は記録されていません。`formal_e4_accepted: false` です。
- **そのほかの開発用の候補の run**（pinned candidate の各入力、M21 の SDK の見本、長時間の試験、合成負荷、System の A/B）。2章の表のとおりで、ほとんどは今の main より版が古いです。
- **Notes の版の起動試験**（`qemu-notes-revision-checks.yml`、#1675）は main に入りましたが、Actions の run はまだありません。

既知の失敗として警告を出すもの（`run_main_image_scenarios.py` の `KNOWN_FAILURES`）:

- data-full・data-full-start: Data の空きが完全に 0 の状態では起動しません（#1119）。12/26〜1/2 の毎日の8回とも英日で再現しています。1/2 の run では、空きを作ると同じ Data で起動し、前のメモと項目が残り、保存もできました（「starts again after space is freed」「earlier note still on Data」が true）。12/24 の版の「空きを戻しても起動しない」は、今のログとは合いません。
- fast-typing: 毎秒約32文字では、保存された文字が打った文字と一致しない回があります（#1128）。毎秒約14文字では一致します。

限界:

- `0deb13f5` の後、#1668 で `run_main_image_flow.py`・`run_main_image_scenarios.py`・`build_main_image.py`・`main_image_evidence.py` と PID 1 の Home の表示が変わりました。点検した時点の main（`4c35407d`）で起動試験を実行した記録はありません。
- 多くの起動試験は結果を artifact にだけ書き、job のログには確認の項目が出ません。この点検では artifact を読めなかったため、job の成否と試験の作りから読んだ行があります（4章の各行に書いています）。
- pinned candidate の入力のうち `FILES_SEARCH_CONSENT_REBOOT`、`HOME_FOCUS_CYCLE`、`NOTIFICATION_DISMISSAL_REBOOT` は、追加されてから一度も実行されていません。

## 6. あと何があれば「ある」になるか

「一部」と「ない」の175項目を、4章の「残りの種類」で3つに分けました。複数の種類が要る項目は、(c) → (b) → (a) の順で先に当たる表に入れ、「種類」の列にすべてを書いています。種類の見立ては、4章の行に「推測」とあるものを含みます。

正式な（リリース設定の）起動イメージでの確認が要る項目は、その起動イメージを作る実装（M05.05）が先に要るので、(b) を付けています。残りの作業が、まだない 0.2 のリリース（のコミット・タグ・公開物・成果物）を前提にする項目は、どの版をリリースにするかが本人の判断（M30.02）なので、(c) を付けています（M02.06、M03.04、M03.06、M05.06、M21.01、M28.12、M29.03、M29.04、M29.05、M30.01、M30.02、M30.03、M30.04、M30.05、M30.06、M30.07、M30.08）。「リリース設定の起動イメージ」や「配布候補」だけを求める項目は、リリースのコミットを前提にしないので (c) を付けていません。

(b) の143項目のうち119項目は種類が (a)(b) で、実装（多くは M05.05 の正式な起動イメージ）ができた後は、起動して確かめることが残ります。この143項目を、機能はあり正式な起動イメージ（M05.05）ができれば確かめられるもの（(i) 1）と、機能や試験が足りないもの（(ii) 142）に分け直しました（「(b) の分け直し」）。

| 分け方 | 項目数 |
| --- | --- |
| (a) 起動して確かめるだけ | 7 |
| (b) 実装が要る（(c) は要らない） | 143 |
| (c) 本人の判断が要る | 25 |
| 合計 | 175 |

### (a) 起動して確かめるだけ

| 項目 | 今の判定 | 種類 | あと何があれば「ある」になるか |
| --- | --- | --- | --- |
| M01.06 | 一部 | (a) | 人が別の clean checkout から、commit した state だけで作業を再開した記録を残す（厳しい方に読み、試験で作った別の作業場所での再現だけでは「ある」にしない） |
| M03.01 | 一部 | (a) | 今の main で `nagi-legal check --root .` を Actions で実行した記録を残す（main の CI に入れる、または同じ workflow を main で動かす） |
| M03.03 | 一部 | (a) | 点検した時点の main で、リポジトリ全体に `nagi-legal check --root .` を Actions で実行した記録を残す（M03.01 と同じ。run 53111074598 は #1657 の PR の run で、その後 main で変わったため、点検した時点の main の記録にはしない。CI の `offline_fixture_scan_parses_lock_metadata_and_sorts_components` は一時的な fixture を走査するだけで、リポジトリは読まない） |
| M05.01 | 一部 | (a) | 1回通ったことは「決定的に動く」ことを示さず、harness の実行の決定性を確かめる試験名がない（旧表が挙げた `tools/linux-boot/test_boot_acceptance.py` は、今もどの Actions の workflow でも動いていない）。同じ入力で harness が同じ結果を出すことを確かめる試験（`test_boot_acceptance.py` など）を Actions で実行する |
| M05.03 | 一部 | (a) | 点検した時点の main の `test_pinned_candidate_receipt.py` を Actions で実行した記録を残す（根拠の run は `0deb13f5` で、その後 #1668 で試験ファイルが変わった。M03.01 と同じ扱い） |
| M05.04 | 一部 | (a) | `test_main_image_evidence.py` を今の main で Actions で実行した記録を残す（#1668 で 205 行変わっている） |
| M21.05 | 一部 | (a) | C と Rust の host client が同じ fixture で往復すること（「PASS application@1 generated bindings and C/Rust host clients with the shared fixture」）を、点検した時点の main で Actions で実行した記録を残す。この行は #1668 の枝の run 53244704586 にしか出ず、その後 main で `sdk/rust/src/app_contract/capability.rs` が変わった（M12.04 と同じ扱い）。Rust 側の4件は run 53252357377 で ok だが、対応表の M21 は C ABI も保つことを求めるので、Rust 側だけでは「ある」にしない |

### (b) 実装が要る

| 項目 | 今の判定 | 種類 | あと何があれば「ある」になるか |
| --- | --- | --- | --- |
| M04.01 | 一部 | (a)(b) | 対応表の M04 の Linux acceptance work は、障害の注入・伏せ字・上限のある出力先を Linux で示すことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M04.02 | 一部 | (a)(b) | 対応表の M04 の Linux acceptance work は、障害の注入・伏せ字・上限のある出力先を Linux で示すことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M04.03 | 一部 | (b) | 共通の診断経路（`tools/nagi-cli/src/diagnostics.rs`）に頻度の上限を入れ、その試験を足す |
| M04.04 | 一部 | (b) | 起動した Minagi の中で crash と health のスナップショットを作り、残す（#1507 自身がゲストでの取得と製品での保存を未了と書く） |
| M04.05 | 一部 | (b) | 報告に M02 のビルドの指紋を入れ、その試験を足す |
| M04.06 | 一部 | (a)(b) | Notes の decoder だけが対象。Files・Home など他の Activity の書き手と、起動した Minagi での確認がない。正式な起動イメージは M05.05 の実装が要る |
| M05.02 | 一部 | (b) | 電源を切る瞬間が書き込みの前か後かは毎回同じにならない（結果に記録される）。サービス単位の失敗注入を共通の基盤にする |
| M05.05 | 一部 | (b) | 0.2 のリリース設定の起動イメージを、製品の契約を変えずに同じ QEMU の経路で動かせることを示す（今の main の起動試験は開発用の設定が要る） |
| M06.01 | 一部 | (a)(b) | 対応表の M06 の Linux acceptance work は、実際の英日の画面の簡易試験と、Settings の言語がほかのアプリに伝わることを Linux で確かめることを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M06.02 | 一部 | (a)(b) | 対応表の M06 の Linux acceptance work は、実際の英日の画面の簡易試験と Settings の伝わり方を Linux で求め、fallback・壊れたカタログ・ID の不変も「plus」でそこに並べている。厳しい方に読み、これも実際の画面での確認に含めた。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M06.03 | 一部 | (a)(b) | 対応表の M06 の Linux acceptance work は、実際の英日の画面の簡易試験と Settings の伝わり方を Linux で求め、fallback・壊れたカタログ・ID の不変も「plus」でそこに並べている。厳しい方に読み、これも実際の画面での確認に含めた。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M06.04 | 一部 | (a)(b) | 対応表の M06 の Linux acceptance work は、実際の英日の画面の簡易試験と、Settings の言語がほかのアプリに伝わることを Linux で確かめることを求める。Settings で変えた言語が全アプリに伝わることは、起動した Minagi ではまだ確かめていない。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M06.05 | 一部 | (a)(b) | 対応表の M06 の Linux acceptance work は、実際の英日の画面の簡易試験と Settings の伝わり方を Linux で求め、fallback・壊れたカタログ・ID の不変も「plus」でそこに並べている。厳しい方に読み、これも実際の画面での確認に含めた。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M07.01 | 一部 | (a)(b) | 対応表の M07 の Linux acceptance work は、共通の部品・焦点・アクセシビリティを、実際のシェルとアプリで英日とも確かめることを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M07.02 | 一部 | (a)(b) | 対応表の M07 の Linux acceptance work は、共通の部品・焦点・アクセシビリティを、実際のシェルとアプリで英日とも確かめることを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M07.03 | 一部 | (a)(b) | 試験のない画面（Settings の長文、Desktop のログイン・Unlock、Activity など（推測））を狭い幅と長い英日の文で確かめ、Settings の上の2件を Actions で動かす。起動した Minagi で残りの画面が収まることを確かめる |
| M07.04 | 一部 | (a)(b) | 対応表の M07 の Linux acceptance work は、共通の部品・焦点・アクセシビリティを、実際のシェルとアプリで英日とも確かめることを求める。支援技術に伝わることも確かめる。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M08.01 | 一部 | (a)(b)（推測: 2つ目の Profile を画面から作る経路の有無は未確認） | 起動した Minagi で別 Profile の読み取りが失敗することを確かめる起動試験を足して実行する。今の main で Identity Session を実行して通す。正式な起動イメージは M05.05 の実装が要る |
| M08.02 | 一部 | (a)(b) | 実サービスの要求で期限切れ・無効な Session が拒否されることを起動した Minagi で確かめる。今の main で Identity Session を実行して通す。正式な起動イメージは M05.05 の実装が要る |
| M08.03 | 一部 | (a)(b) | 対応表の M08 の Linux acceptance work は、実サービスの要求で、アプリをまたいだ権限の強制を Linux で試すことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M08.04 | 一部 | (a)(b) | Linux の共通の権限経路で、委任後に権限を強められないことの試験を足し、起動した Minagi で確かめる |
| M08.05 | 一部 | (a)(b) | 今の main で Identity Session を実行して同じ試験名が通った記録を残す。対応表の M08 の Linux acceptance work はゲストの片付けも Linux の強制の試験に含めるので、正式な起動イメージ（M05.05 の実装が要る）での確認も要る |
| M08.06 | 一部 | (a)(b) | AI と背景ジョブが自分で権限を上げられないことを起動した Minagi で確かめる。正式な起動イメージは M05.05 の実装が要る |
| M08.07 | 一部 | (a)(b) | 代表サービスすべてで要求を認証済みの呼び出し元と Session に結びつけ、起動した Minagi で確かめる |
| M09.01 | 一部 | (a)(b) | 凍結した 0.1 の回帰一式を 0.2 の今の main で、リリース設定で通す。正式な起動イメージは M05.05 の実装が要る |
| M09.02 | 一部 | (b) | 版表（`docs/0.2/PACKAGE_SDK_CONTRACT_VERSIONS.md`）には IDL の `application@1` とサービスごとの版がすでにある。足りないのは、独自カーネル時代の ABI（`crates/nagi-abi`）から Linux 版の公開 ABI / IDL への移り変わりと 0.1 からの差分を書いて公開すること |
| M09.03 | 一部 | (a)(b) | Linux 上で権限の弱化をリリースを止める試験として走らせる（起動した Minagi での試験と、リリースの必須条件への組込み）。正式な起動イメージは M05.05 の実装が要る |
| M09.05 | 一部 | (a)(b) | 今の main を x86-64 QEMU でリリース設定で起動した結果を確認する。正式な起動イメージは M05.05 の実装が要る |
| M10.01 | 一部 | (a)(b) | 公開された発見と呼び出しを起動した Minagi で確かめる。正式な起動イメージは M05.05 の実装が要る |
| M10.02 | 一部 | (a)(b) | 対応表の M10 の Linux acceptance work は、公開された発見と呼び出し、版・大きさ・形の誤り、取消と失敗の対応づけを Linux で試すことを求める（Host の契約試験は保つ）。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M10.03 | 一部 | (a)(b) | 対応表の M10 の Linux acceptance work は、公開された発見と呼び出し、版・大きさ・形の誤り、取消と失敗の対応づけを Linux で試すことを求める（Host の契約試験は保つ）。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M10.04 | 一部（推測） | (a)(b) | 共通の IPC で、中身の欄で呼び出し元を偽れないことの直接の試験を足し、Actions で実行した記録を残す |
| M10.05 | 一部 | (a)(b) | 対応表の M10 の Linux acceptance work は、公開された発見と呼び出し、版・大きさ・形の誤り、取消と失敗の対応づけを Linux で試すことを求める（Host の契約試験は保つ）。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M10.06 | 一部 | (a)(b) | target のサービス呼び出しを受入の起動試験にし、リリース設定で通す。正式な起動イメージは M05.05 の実装が要る |
| M11.01 | 一部 | (a)(b) | 対応表の M11 の Linux acceptance work は、言語・通知・モデルの利用側を共通の型付きの設定につなぎ、誤った値と原子的な書き込みと復旧をそこで試すことを求める（共通サービスはまだない）。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M11.02 | 一部 | (b) | 共通サービスで、許されない範囲への書き込みが失敗する試験 |
| M11.03 | 一部 | (a)(b) | 共通サービスでのプロファイル分離を試し、Actions と起動した Minagi で確かめる |
| M11.04 | 一部 | (a)(b) | 対応表の M11 の Linux acceptance work は、言語・通知・モデルの利用側を共通の型付きの設定につなぎ、誤った値と原子的な書き込みと復旧をそこで試すことを求める（共通サービスはまだない）。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M11.05 | 一部 | (a)(b) | 起動した Minagi の Session の購読側で3設定の版付き変更が各1回届き、owner の再起動後に新しい snapshot を受け取ることを確かめる。正式な起動イメージは M05.05 の実装が要る |
| M11.06 | 一部 | (a)(b) | 今の main で起動した Minagi の Session で3設定を同じ owner から読み書きし、モデル選択を受け取る製品側の経路を作って確かめる |
| M13.01 | 一部 | (a)(b) | Linux の監督で停止とクラッシュの終端を同じ実行へ結び付けて起動した Minagi で観測する。正式な起動イメージは M05.05 の実装が要る |
| M13.02 | 一部 | (b) | restart budget を実サービスの監督に接続し、クラッシュの繰り返しを止めることを起動した Minagi で試す |
| M13.03 | 一部 | (a)(b) | サービスの依存失敗をアプリ監督でも明示し、試験を Actions で実行した記録を残す |
| M13.04 | 一部 | (a)(b) | 対応表の M13 の Linux acceptance work は、実際の管理アプリと背景ジョブで、仮想時計での再試行・取消・再起動を試すことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M13.05 | 一部 | (a)(b) | 対応表の M13 の Linux acceptance work は、実際の管理アプリと背景ジョブで取消と再起動を試すことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M13.06 | 一部 | (a)(b) | 背景ジョブを実 C1 Session に結び付け、起動した Minagi で能力と Session の所有を迂回できないことを確かめる。今の main で Identity Session を通す |
| M13.07 | 一部（推測） | (a)(b) | 参照用の管理アプリと背景ジョブを target で起動する試験を足し、リリース設定で通す |
| M14.02 | 一部 | (a)(b)（推測） | 今の main で NOTIFICATION_REBOOT を再実行し、照会を含めてリリース設定で確かめる。正式な起動イメージは M05.05 の実装が要る |
| M14.03 | 一部 | (a)(b) | 起動した Minagi で2つの Profile の通知が分かれることを確かめる。正式な起動イメージは M05.05 の実装が要る |
| M14.04 | 一部 | (a)(b) | 起動した Minagi の保存・照会・書き出しの境界で伏せ字を確かめる。正式な起動イメージは M05.05 の実装が要る |
| M14.05 | 一部 | (a)(b) | 起動した Minagi で操作時に今の権限を確かめ直すことを確かめる。正式な起動イメージは M05.05 の実装が要る |
| M14.06 | 一部 | (a)(b) | 起動した Minagi で `home_focus_cycle` を実行し、実際の集中モード設定での振る舞いを確かめる。正式な起動イメージは M05.05 の実装が要る |
| M14.07 | 一部 | (a)(b) | 今の main で NOTIFICATION_REBOOT と `notification_dismissal_reboot` を実行し、リリース設定の通常起動で同じ状態遷移を確かめる。正式な起動イメージは M05.05 の実装が要る |
| M14.08 | 一部 | (a)(b) | 今の main のリリース設定の起動イメージで Home の通知表示を起動試験で確かめる（正式受入）。正式な起動イメージは M05.05 の実装が要る |
| M15.02 | 一部 | (a)(b) | 正式な（リリース設定の）起動イメージで参照パッケージの導入と起動を確かめる。見本の起動は `nagi_dev_sdk_sample` の開発用の設定でしか入らないので、正式設定で観測する手段が要る（推測） |
| M15.03 | 一部 | (a)(b) | 一般アプリ（組込み以外）の導入・更新の中断と復旧を、正式な起動イメージで確かめる。正式な起動イメージは M05.05 の実装が要る |
| M15.04 | 一部 | (a)(b) | 今の main で A/B の開発用の起動を再実行し、正式な起動イメージで System の切替失敗と巻き戻しを確かめる（アプリの巻き戻しとは別に）。`nagi-slot-manifest` の試験を Actions で実行する。正式な起動イメージは M05.05 の実装が要る。点検の後に main に入った #1686 は開発用の A/B の読み戻しの修正で、まだ成功した run がないため判定は変わらない |
| M15.05 | 一部 | (a)(b) | 対応表の M15 の Linux acceptance work は、実際の参照パッケージの導入と起動で安全なパスを確かめることを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M15.06 | 一部 | (a)(b) | アプリ更新と System 更新の後に利用者のデータが残ることを、正式な起動イメージで確かめる。正式な起動イメージは M05.05 の実装が要る |
| M15.07 | 一部 | (a)(b) | 製品の在庫を、通常の導入・更新・削除の後に正式な起動イメージで取得し、保存された状態と照合する。正式な起動イメージは M05.05 の実装が要る |
| M15.08 | 一部 | (a)(b) | `receipt_reports_the_reopened_generation_and_rejects_missing_authority`（別鍵・権限欠損の拒否を含む）を Actions で実行した記録を残す。対応表の M15 の Linux acceptance work は実際の参照パッケージで来歴を確かめることを求めるので、正式な起動イメージ（M05.05 の実装が要る）での確認も要る |
| M16.01 | 一部 | (a)(b) | 対応表の M16 の Linux acceptance work は、ダイジェストを確かめたモデル置き場と、実際の Granite の target 呼び出しで、時間切れと取消を示すことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M16.02 | 一部 | (b) | target で、モデルの登録が再起動後も残ることを確かめる。起動イメージにモデル置き場の登録をつなぐ必要がある（推測） |
| M16.03 | 一部 | (b) | 方針（許可・資源の上限）に沿った読み込みと解放を、正式な起動イメージで確かめる。ローカル AI は `nagi_dev_local_ai` の開発用の設定でしか入らない。点検の後に main に入った #1684 は Model Manager の更新の状態遷移の修正で、target での確認ではないため判定は変わらない |
| M16.05 | 一部 | (a)(b) | 対応表の M16 の Linux acceptance work は、ダイジェストを確かめたモデル置き場と、実際の Granite の target 呼び出しで、時間切れと取消を示すことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M16.06 | 一部 | (a)(b) | target で、モデル実行から特権の操作を直接呼べないことを確かめる起動試験を足す。正式な起動イメージは M05.05 の実装が要る |
| M16.07 | 一部 | (a)(b) | 正式な起動イメージで、モデル実行がない・解放した状態でも OS が使えることを確かめる。正式な起動イメージは M05.05 の実装が要る |
| M17.01 | 一部 | (b) | 共通モデルの版付きの安定 ID を、Files と Notes の両方の提供者で固定し、改名・移動・開き直しを往復させる |
| M18.01 | 一部 | (a)(b) | 対応表の M18 の Linux acceptance work は、実際の提供者を通して Activity と checkpoint を保存し、復元の回復点・行為者と結果・伏せ字・取り消しのない操作を試すことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M18.02 | 一部 | (a)(b) | 対応表の M18 の Linux acceptance work は、実際の提供者を通して Activity と checkpoint を保存し、復元の回復点・行為者と結果・伏せ字・取り消しのない操作を試すことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M18.03 | 一部 | (a)(b) | 正式な起動イメージで、再起動後も同じ Activity 項目が残り、同じ対象を開けることを確かめる。正式な起動イメージは M05.05 の実装が要る |
| M18.04 | 一部 | (a)(b) | 対応表の M18 の Linux acceptance work は、実際の提供者を通して Activity と checkpoint を保存し、復元の回復点・行為者と結果・伏せ字・取り消しのない操作を試すことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M18.05 | 一部 | (a)(b) | 対応表の M18 の Linux acceptance work は、実際の提供者を通して Activity と checkpoint を保存し、復元の回復点・行為者と結果・伏せ字・取り消しのない操作を試すことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M18.06 | 一部 | (a)(b) | 対応表の M18 の Linux acceptance work は、実際の提供者を通して Activity と checkpoint を保存し、復元の回復点・行為者と結果・伏せ字・取り消しのない操作を試すことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M18.07 | 一部 | (a)(b) | 製品の保存先（`ProfileNotesObjectStore` など）での復元が Activity を記録することを確かめる。対応表の M18 の Linux acceptance work は実際の提供者で復元の Activity を記録することを求めるので、正式な起動イメージ（M05.05 の実装が要る）での確認も要る |
| M18.08 | 一部 | (a)(b) | 対応表の M18 の Linux acceptance work は、実際の提供者を通して Activity と checkpoint を保存し、復元の回復点・行為者と結果・伏せ字・取り消しのない操作を試すことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M19.01 | 一部 | (a)(b) | 日本語の題名・ファイル名の完全一致と、結果を開く操作を起動で確かめる。正式な起動イメージで確かめる。正式な起動イメージは M05.05 の実装が要る |
| M19.02 | 一部 | (a)(b) | 見えない対象の存在が、件数・まとまり・エラーからも漏れないことを起動で確かめる。正式な起動イメージで確かめる。正式な起動イメージは M05.05 の実装が要る |
| M19.03 | 一部 | (a)(b) | 製品の共有の索引で、Files と Notes の変更・削除が順に反映されることを、今の版の起動で確かめる。正式な起動イメージは M05.05 の実装が要る |
| M19.04 | 一部 | (a)(b) | #1681 #1682 の修正と試験を取り込む。Home 検索などの製品の入口から時間で絞る照会を起動で確かめる |
| M19.05 | 一部 | (a)(b) | 検索基盤の Workspace として、対象を動かさずに参照できることを target で確かめる。正式な起動イメージは M05.05 の実装が要る |
| M19.06 | 一部 | (a)(b) | 対応表の M19 の Linux acceptance work は、権限で絞った Linux の提供者と索引で、意味検索を切った場合を試すことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M19.07 | 一部 | (a)(b) | 正式な起動イメージで、同じ Data の再起動後に正規の検索提供者が直前の確定した索引を開き直し、再起動前と同じ名前と型付きの資源 ID を返すことを確かめる。正式な起動イメージは M05.05 の実装が要る |
| M20.01 | 一部 | (a)(b) | 対応表の M20 の Linux acceptance work は、アプリの利用側を通した明示的な公開、許可と取り消し、論理 Session の再起動、アプリのメモリを読まないこと、機器に依らない契約での desktop の面を、実際に動かして確かめることを求める（M20.02・M20.03 と同じ文）。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M20.02 | 一部（推測） | (a)(b) | 中核がほかのアプリのメモリを読まないことを、起動した Minagi で確かめる。正式な起動イメージは M05.05 の実装が要る |
| M20.03 | 一部 | (a)(b) | 正式な起動イメージで、新しい実行 ID に切り替わることと、古い実行からの Context の publish を拒否することを確かめる。正式な起動イメージは M05.05 の実装が要る |
| M20.04 | 一部 | (a)(b) | 対応表の M20 の Linux acceptance work は、アプリの利用側を通した明示的な公開、許可と取り消し、論理 Session の再起動、アプリのメモリを読まないこと、機器に依らない契約での desktop の面を、実際に動かして確かめることを求める（M20.02・M20.03 と同じ文）。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M20.05 | 一部 | (a)(b) | 対応表の M20 の Linux acceptance work は、アプリの利用側を通した明示的な公開、許可と取り消し、論理 Session の再起動、アプリのメモリを読まないこと、機器に依らない契約での desktop の面を、実際に動かして確かめることを求める（M20.02・M20.03 と同じ文）。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M21.02 | 一部 | (a)(b) | 正式な配布候補で、パッケージの検証・導入・監督からの起動を確かめる |
| M21.03 | 一部 | (b) | 製品の同意画面と IPC を通して、宣言した権限が同意の後にだけ使え、拒否したら操作が実行されないことを確かめる |
| M21.04 | 一部 | (b) | 対応表の M21 の Linux acceptance work の1文目は Rust SDK と C ABI の両方を保つことを求める（M21.05 と同じ文）。Rust 側の版の試験は通っているが、C ABI の `sdk/c/include/nagi_sdk.h` には版の定数や `application@1` の表記がなく、`test_generated_bindings_use_the_documented_idl_revision` も Rust 側だけを確かめる。`docs/0.2/PACKAGE_SDK_CONTRACT_VERSIONS.md` の版表は C と Rust の bindings が同じ IDL の `application@1` から作られると書く（M29.02 の「ある」はこの文書の版表）が、C の API 自体には利用者が確かめられる版がない。C ABI でも SDK の版を明示し、その試験を足す（`sdk` はこの点検では変えない） |
| M22.01 | 一部 | (b)（推測） | Files・Notes・Home・Search・Activity・Wayback に、公開契約と重複するローカル型が残っていないかを点検し、残っていれば共通契約に寄せる |
| M22.03 | 一部 | (b) | 正式な（リリース設定の）起動イメージで、実アダプタ経由の横断検索と Activity・Wayback を確かめる。今の起動イメージの作り方では Home は開発用の設定（`nagi_dev_home_input_acceptance`）を付けたときだけ入る（推測） |
| M22.04 | 一部 | (a)(b) | 正式な起動イメージで、Resource・Object・Action・Activity の ID が1往復で一致することを通しで確かめる |
| M22.05 | 一部 | (a)(b) | target で各アプリの実効権限が宣言内に収まり、宣言外の操作を拒否することを確かめる。Settings と Python の試験を名前が残る形で Actions で実行する。正式な起動イメージは M05.05 の実装が要る |
| M23.01 | 一部 | (a)(b) | 正式な起動イメージで、今の main の版で8操作（作成・コピー・移動・改名・複製・ごみ箱・復元・完全削除）をまとめて確かめる。コピーは起動した Minagi ではまだ確かめていない。正式な起動イメージは M05.05 の実装が要る |
| M23.02 | 一部 | (a)(b) | 対応表の M23 の Linux acceptance work は、完全削除を含むすべての操作を、方針・実際の Context・Workspace とともに target で行うことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M23.03 | 一部 | (a)(b)（推測） | 起動した Minagi で、移動の前後で型付きの資源 ID が一致することを読み戻す（今の確認は inode まで）。正式な起動イメージは M05.05 の実装が要る |
| M23.04 | 一部 | (a)(b) | 対応表の M23 の Linux acceptance work は、完全削除を含むすべての操作を、方針・実際の Context・Workspace とともに target で行うことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M23.05 | 一部 | (a)(b) | 対応表の M23 の Linux acceptance work は、完全削除を含むすべての操作を、方針・実際の Context・Workspace とともに target で行うことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M23.06 | 一部 | (a)(b) | Files 単体の再起動後の再同意（`FILES_SEARCH_CONSENT_REBOOT`）を Actions で実行する。別プロファイルから資源の存在が漏れないことを起動した Minagi で確かめる。正式な起動イメージで再実行する。正式な起動イメージは M05.05 の実装が要る |
| M23.07 | 一部 | (a)(b)（推測） | 起動した Minagi で、アプリとエージェントの変更が Activity に残ることを確かめる。正式な起動イメージは M05.05 の実装が要る |
| M23.08 | 一部 | (a)(b)（推測） | 起動した Minagi で、対応する変更の checkpoint と復元が本当のとおりに動くことを確かめる。正式な起動イメージは M05.05 の実装が要る |
| M24.01 | 一部 | (a)(b) | 対応表の M24 の Linux acceptance work は、target での繰り返しと、まとめた Activity を求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M24.02 | 一部 | (a)(b) | 起動した Minagi で自動保存の障害を起こし、変更が残り成功と表示しないことを確かめる。#1119 を直す |
| M24.03 | 一部 | (a)(b) | 「Minagi Notes revision checks」を Actions で実行し、記録を残す。正式な起動イメージで再実行する。正式な起動イメージは M05.05 の実装が要る |
| M24.04 | 一部 | (a)(b) | 「Minagi Notes revision checks」を Actions で実行する。起動した Minagi の Notes には前の版を選んで戻す画面がないため、画面から戻すには実装が要る |
| M24.05 | 一部 | (a)(b) | 日本語の検索と、正式な起動イメージでの確認 |
| M24.06 | 一部 | (a)(b) | 対応表の M24 の Linux acceptance work は、target での繰り返しと、まとめた Activity を求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M24.07 | 一部 | (b)（推測） | 起動した Minagi で、別のアプリからの型付き参照を往復させる（Albert は起動イメージにない） |
| M25.01 | 一部 | (a)(b) | 対応表の M25 の Linux acceptance work は、実際の Activity から資源と復元への流れで、行為者が見えることを確かめることを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M25.02 | 一部 | (a)(b)（推測） | 起動した Minagi のアプリで、失敗と一部失敗が本当のとおりに表示されることを確かめる。正式な起動イメージは M05.05 の実装が要る |
| M25.03 | 一部 | (b) | 正式な起動イメージで Activity から対象の資源を開く。Activity は Home の中にあり、Home は開発用の設定のときだけ入る（推測） |
| M25.04 | 一部 | (b)（推測） | 起動した Minagi のアプリで、戻せる出来事が対応する取り消し・復元に届くことを確かめる |
| M25.05 | 一部 | (a)(b)（推測） | 起動した Minagi のアプリで、戻せない出来事に「元に戻す」が出ないことを確かめる。正式な起動イメージは M05.05 の実装が要る |
| M25.06 | 一部 | (b) | 起動した Minagi で文書を Wayback から復元する（Notes に前の版を選ぶ画面がない） |
| M25.07 | 一部 | (b)（推測） | 起動した Minagi で複製として復元する |
| M25.08 | 一部 | (a)(b)（推測） | 掃除のあとも固定した checkpoint が残ることを起動した Minagi で確かめる。正式な起動イメージは M05.05 の実装が要る |
| M25.09 | 一部 | (a)(b)（推測） | 起動した Minagi のアプリの表示で、秘密の中身が出ないことを確かめる。正式な起動イメージは M05.05 の実装が要る |
| M26.01 | 一部 | (a)(b) | 正式な起動イメージで、実の登録簿から複数のアプリが並び、導入・起動可否の変化が反映されることを確かめる |
| M26.02 | 一部 | (a)(b) | 対応表の M26 の Linux acceptance work は、Linux の UI で、AI を切った字句検索・古い照会の破棄・アプリの起動の可否を示すことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M26.03 | 一部 | (a)(b) | 日本語での横断検索（今の `home-search-setup` は英語だけ）。正式な起動イメージで Home を入れて再実行する |
| M26.04 | 一部 | (a)(b) | 正式な起動イメージで、権限のない私的な結果が除かれることを確かめる（別プロファイルの結果も） |
| M26.05 | 一部 | (a)(b) | 対応表の M26 の Linux acceptance work は、Linux の UI で、AI を切った字句検索・古い照会の破棄・アプリの起動の可否を示すことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M26.06 | 一部 | (a)(b) | 対応表の M26 の Linux acceptance work は、Linux の UI で、AI を切った字句検索・古い照会の破棄・アプリの起動の可否を示すことを求める。Host の試験は通っている。正式な（リリース設定の）起動イメージ（M05.05 の実装が要る）でこの確認をする |
| M26.07 | 一部 | (a)(b) | 正式な起動イメージで、結果の操作が型付きの `OpenObject` として届くことを確かめる |
| M27.01 | 一部 | (b) | Nagi の target（起動した Minagi）で、代表的な実際の HTTPS サイトを描画する |
| M27.02 | 一部 | (b) | 実ブラウザーのページと選択を、Linux target の公開 Context 経路で確かめる |
| M27.03 | 一部 | (b) | Linux target のブラウザーで、実際のセッション・履歴・ブックマークを保存し、再起動で戻す |
| M27.04 | 一部 | (b) | 実 Albert のページと選択を、公開の経路で別の一人称アプリに渡し、Linux target で読み戻す |
| M27.05 | 一部 | (a)(b) | Terminal を正式な起動イメージに入れ、今の main の版で、起動・終了・作業領域と権限の境界を起動した Minagi で確かめる |
| M28.01 | 一部 | (a)(b) | 基準の作業一式（Desktop、Home、Files、Notes、Albert 3〜5 タブ、Terminal、Activity、Wayback、Search、通知、背景の仕事、Granite）を、固定のリリース設定のイメージで同時に動かして OOM がないことを記録する。今の main で計測し直す。点検の後に main に入った #1687 は M28 の計測の記録の出し方の修正で、新しい run がないため判定は変わらない |
| M28.02 | 一部 | (a)(b) | 基準負荷と、AI・背景の仕事が競合する中での入力から画面変化までの分布を、固定のリリース設定のイメージで測り、DEC-116 と比べる。点検の後に main に入った #1687 は M28 の計測の記録の出し方の修正で、新しい run がないため判定は変わらない |
| M28.04 | 一部（推測） | (a)(b) | 同じイメージでモデルの生成中と不使用の時のアプリの応答とメモリ・CPU を比べる計測を今の main で実行する。製品の起動経路での受け入れ制御（admission）を target で確かめる |
| M28.05 | 一部 | (a)(b) | ゲスト内のメモリとハンドル（各サービスのプロセス）を1回の長い起動の中で測る。基準負荷で測る。今の main で再実行する。正式な起動イメージは M05.05 の実装が要る |
| M28.06 | 一部 | (a)(b)（推測） | 共通のリリース経路で、拒否・取り消した権限が再起動後も拒否されることを target で確かめる |
| M28.07 | 一部 | (a)(b) | target で1つのサービスをクラッシュさせて再起動し、関係のないサービスの状態が壊れないことを確かめる注入試験 |
| M28.08 | 一部 | (a)(b) | #1119（Data の空きが 0 のときに起動できない）を直す。サービス単体の再起動をまたいだ保存の確認を target で行う。リリース設定のイメージで同じ確認をする |
| M28.09 | 一部（推測） | (a)(b) | モデルの実行環境なしを明示した通し試験を固定のイメージで行い、Home・Search の AI の部分が「使えない」を返し、ほかの中核アプリが使えることを確かめる。正式な起動イメージは M05.05 の実装が要る |
| M28.10 | 一部 | (a)(b)（推測） | リリース設定の候補でキー操作とフォーカスの経路を確かめる。Albert など残りの代表アプリも含める |
| M28.11 | 一部 | (a)(b)（推測） | リリース設定の固定イメージで英日の簡易試験を通す |
| M29.01 | 一部 | (a)(b) | Linux 製品の固定入力から、未署名の出力一式（PID 1、アプリ、System、Data の型）を別の絶対パスの clean checkout で再現する |
| M29.07 | 一部 | (a)(b) | 別の構成か選定した実機で、同じ上位サービスの契約とデータの読み戻しを比べる。正式な起動イメージは M05.05 の実装が要る |

### (b) の分け直し（2027-01-02）

(b) の143項目を、(i) 機能はあり、正式な起動イメージ（M05.05）ができれば確かめられる、(ii) 機能や試験が足りない、の2つに分けました。(i) 1・(ii) 142 です。4章の判定（ある・一部・ない）と1章の条件は変えていません。(a)(b)(c) の種類も変えていません。

分け方の決まり:

- (i) にしたのは、次の2つがどちらも言える項目だけです。推測では (i) にせず、迷ったものは (ii) にしました。
  - 対象の機能が、毎日の Minagi main boot check（`.github/workflows/qemu-main-boot.yml`）の起動イメージに入っている。この起動イメージは `tools/linux-boot/build_main_image.py` の `APPS`（Login・Notes・Files・Settings・Calendar）と `PID1_FEATURES` だけで作り、Home・Terminal・通知・ローカル AI・SDK 見本などの追加の開発用の設定を付けない。
  - 項目が求める確認を、その workflow の起動試験（`run_main_image_flow.py` と `run_main_image_scenarios.py`）がすでにしていて、Actions の run で通っている。
- 毎日の起動イメージは `build_main_image.py` が `--release` で作るので、`user/nagi-init/build.rs` が `nagi_release_build` を立てます。`PID1_CFGS` の `linux_dev_ws10`・`linux_dev_notes_performance`・`linux_dev_system_mount` は渡していますが、`user/nagi-init/src` でこれらを使う箇所は `not(nagi_release_build)` などと組になっているか、付けていない `linux_dev_system_verity` と組で、この起動イメージでは効きません。一方、Home・Terminal・通知・ローカル AI・SDK 見本を入れる `nagi_dev_*` の設定と feature は `nagi_release_build` では外されず（`not(nagi_release_build)` と組になる箇所はない）、`#[cfg(nagi_release_build)]` の `RELEASE_SYSTEM_PACKAGES` の中でも、渡したときだけ入ります（下の印の表）。毎日の起動イメージは v0.1.1 のカーネルと使い捨ての鍵で署名した組み立てで、`build_main_image.py` 自身が「not for releases」と書くとおりリリースの成果物ではありません。何が揃えば M05.05 になるかは4章の判断によります。(i) は、M05.05 ができた後に同じ起動試験を流せば確かめられる項目です。同じ起動試験がその起動イメージでもそのまま動くかは、M05.05 ができるまで分かりません。
- 起動試験が開発用の候補（`.github/workflows/qemu-pinned-candidate.yml` の入力）でしか動かず、その候補が Home などの開発用の設定を要るものは (ii) にしました。例えば `FILES_MOVE`・`FILES_SEARCH_CONSENT`・`FILES_DELETE_CONFIRMATION`・`PROFILE_SETTINGS` は `FIVE_APP_INPUT` と組でしか動かず（172〜179行目）、`FIVE_APP_INPUT` は起動イメージに Home を入れる（`--include-home`、308〜309行目）。
- ここで分けたのは (b) の表の項目だけです。(c) の表にも種類に (b) を含む項目（M02.06、M03.04、M03.06、M05.06、M07.05、M12.05、M16.04、M21.01、M21.06、M27.06、M28.12、M29.03、M29.04、M29.05、M30.01、M30.02、M30.03、M30.04、M30.05、M30.06、M30.07 の21項目）がありますが、先に本人の判断が要るので分けていません。

(ii) の「足りないもの」で、同じ理由が多いものは次の印で書きました。根拠は点検した時点の main（`4c35407d`）のコードです。

| 印 | 意味 | 根拠 |
| --- | --- | --- |
| 【H】 | Home（Activity の一覧と横断検索の画面を含む）が正式設定の起動イメージに入らない | `user/nagi-init/src/linux_task24_endpoint_launch.rs` の `RELEASE_SYSTEM_PACKAGES` で、`home.xapp` は `nagi_dev_home_input_acceptance` と feature `linux-home-app` のときだけ入る。`build_main_image.py` も `include_home` のときだけ Home を作る |
| 【T】 | Terminal が正式設定の起動イメージに入らない | 同じ `RELEASE_SYSTEM_PACKAGES` で、`terminal.xapp` は `nagi_dev_terminal_input_acceptance` と feature `linux-terminal-app` のときだけ入る |
| 【N】 | 通知の持ち主が正式設定の起動イメージに入らない | `build_main_image.py` の `PID1_FEATURES` に `linux-notification-owner` がなく、開発用の NOTIFICATION_REBOOT・HOME_NOTIFICATION_DISPLAY のときだけ足す |
| 【AI】 | ローカル AI が正式設定の起動イメージに入らない | `build_main_image.py` で `nagi_dev_local_ai` を付けたときだけ。`linux_init.rs` は `cfg!(all(nagi_dev_local_ai, feature = "linux-home-app"))` で分ける |
| 【S】 | 組込み以外のパッケージを入れて起動する経路が開発用だけ | `RELEASE_SYSTEM_PACKAGES` の `hello-nagi-dev.xapp` は `nagi_dev_sdk_sample` のときだけ。初回索引の中断は feature `linux-dev-package-bootstrap-interruption` |
| 【A】 | Albert がどの起動イメージにも入らない | `build_main_image.py` の `APPS` に Albert がない |
| 【起】 | その確認をする起動試験がない | 4章の根拠に、その確認をする起動試験（開発用も含む）の run がない |

#### (i) 機能はあり、正式な起動イメージ（M05.05）ができれば確かめられる

| 項目 | 今の判定 | 種類 | 残り | 根拠 |
| --- | --- | --- | --- | --- |
| M28.11 | 一部 | (a)(b)（推測） | 正式な起動イメージで、毎日の英日の起動試験を流す | 毎日の Minagi main boot check（run 53218519566）で `run_main_image_flow.py` の en・ja、`edits`・`power-cut`・`fast-typing` が英日とも passed。基本の起動イメージのアプリだけで動く（`data-full` の #1119 は M28.08）。種類の「（推測）」は4章から引き継いだ種類の付け方についてで、(i) の根拠の run はログで確かめた |

#### (ii) 機能や試験が足りない

| 項目 | 今の判定 | 種類 | 足りないもの | 根拠 |
| --- | --- | --- | --- | --- |
| M04.01 | 一部 | (a)(b) | 【起】起動した Minagi で診断の記録に秘密が出ないことを確かめる起動試験 | Host の `event_rendering_redacts_sensitive_fields_and_inline_credentials`（run 53252357377）だけ。ゲストの診断の記録を読む起動試験はない |
| M04.02 | 一部 | (a)(b) | 【起】起動した Minagi で出力先を壊しても作り手が止まらないことを確かめる障害注入の起動試験 | Host の `json_lines_sink_propagates_writer_failures_without_panicking`（run 53252357377）、Scheduler の試験（run 53252357415）だけ |
| M04.03 | 一部 | (b) | 共通の診断経路（`tools/nagi-cli/src/diagnostics.rs`）の頻度の上限と、その試験 | 4章の行のとおり頻度の上限は Scheduler・通知の部品ごとにしかない |
| M04.04 | 一部 | (b) | 起動した Minagi の中で crash と health のスナップショットを作って残す実装と起動試験 | #1507 の `host_child_abort_produces_readable_crash_and_health_snapshots` は Host の子プロセスだけ。`diagnostics/state.json` は PARTIAL |
| M04.05 | 一部 | (b) | 診断の報告に M02 のビルドの指紋を入れる実装と、その試験 | `development.rs`・`diagnostics.rs` に指紋を報告へ入れる処理がない（4章） |
| M04.06 | 一部 | (a)(b) | Files・Home など Notes 以外の Activity の書き手の試験と、起動した Minagi で診断が Activity に混ざらないことを確かめる起動試験 | `notes_activity_readback_requires_a_typed_edit_record`（run 53252357377）は Notes の decoder だけ |
| M05.02 | 一部 | (b) | サービス単位の失敗注入の共通の基盤と、電源断の瞬間を毎回同じにする仕組み | `power-cut`（run 53218519566）は通るが、切る瞬間が書き込みの前か後かは毎回同じにならない（4章） |
| M05.05 | 一部 | (b) | 0.2 のリリース設定の起動イメージを作って同じ QEMU の経路で動かす実装そのもの | 毎日の起動イメージは `--release` で作るので `nagi_release_build` が立つ（`user/nagi-init/build.rs`）。ただし v0.1.1 のカーネルと使い捨ての鍵で署名した開発用の組み立てで、リリースの成果物ではない（`build_main_image.py`）。何が揃えば M05.05 になるかは 4章の判断による |
| M06.01 | 一部 | (a)(b) | 【起】起動した Minagi の画面に選んだ言語の文が出ることを照合する起動試験 | Host の `resolves_first_class_english_and_japanese_messages`（run 53252357377）だけ。毎日の `run_main_image_flow.py` は英日で保存した文を Data から読み戻すが、画面の字形を照合するのは Home の通知（開発用）だけ |
| M06.02 | 一部 | (a)(b) | 【起】起動した Minagi で日本語の項目が欠けたときに英語で出ることを確かめる起動試験 | Host の `english_fallback_is_used_when_a_selected_entry_is_missing`（run 53252357377）だけ |
| M06.03 | 一部 | (a)(b) | 【起】起動イメージに壊れたカタログを入れると拒否されることを確かめる起動試験 | Host の `rejects_invalid_locale_schema_keys_and_placeholders`（run 53252357377）だけ |
| M06.04 | 一部 | (a)(b) | 【起】Settings で言語を変え、ほかのアプリに伝わることを確かめる起動試験 | 英日の起動試験（run 53218519566）はあるが、Settings で言語を変える起動試験はない（4章） |
| M06.05 | 一部 | (a)(b) | 【起】起動した Minagi で言語を変えても内部 ID が同じことを確かめる起動試験 | Host の `cross_app_internal_ids_remain_locale_neutral`（run 53247818259）だけ |
| M07.01 | 一部 | (a)(b) | 【起】起動した Minagi のシェルとアプリで共通の部品の描き方を英日で比べる起動試験 | Host の `shell_painter_matches_the_shared_focus_outline_reference`（run 53247818259）ほかだけ |
| M07.02 | 一部 | (a)(b) | 【H】焦点の起動試験（`FIVE_APP_INPUT`、`home-search-setup`）は Home を入れた開発用の候補でしか動かない。Home なしの焦点の起動試験 | run 52761773303・run 53220084270 はどちらも Home を入れた開発用の候補 |
| M07.03 | 一部 | (a)(b) | 試験のない画面（Settings の長文、ログイン・Unlock、Activity など）の狭い幅と長い英日の文の試験 | Settings の2件は実行記録なし（4章）。起動試験は Home の通知の320×200の照合だけ |
| M07.04 | 一部 | (a)(b) | 【H】【起】代表の部品のアクセシビリティの情報が支援技術に届くことを起動して確かめる試験。Host の根拠は Home と Search の部品 | Host の `each_app_has_a_role_a_name_and_its_reason`・`field_metadata_matches_the_drawn_field`（run 53247818259） |
| M08.01 | 一部 | (a)(b)（推測: 2つ目の Profile を画面から作る経路の有無は未確認） | 【起】起動した Minagi で別の Profile の読み取りが失敗することを確かめる起動試験（2つ目の Profile を画面から作る経路も未確認） | Host の `manifest_to_grant_check_revoke_flow_and_principal_isolation`（run 53247555686）と Identity の試験（run 53122425543、版が古い）だけ |
| M08.02 | 一部 | (a)(b) | 【起】実サービスの要求で期限切れ・無効な Session が拒否されることを確かめる起動試験 | Identity の `contract::durable_expiry_stays_revoked_after_restart` ほか（run 53122425543、版が古い）だけ |
| M08.03 | 一部 | (a)(b) | 【起】アプリをまたいだ権限の拒否を実サービスの要求で確かめる起動試験 | Host の `unknown_capabilities_and_unrequested_access_are_denied_by_default`（run 53247555686）だけ |
| M08.04 | 一部 | (a)(b) | Linux の共通の権限経路での「委任後に強められない」試験と、その起動試験 | `attenuation_never_strengthens_rights` などは clipboard・posix の部品ごと（run 53252357377） |
| M08.05 | 一部 | (a)(b) | 【起】起動した Minagi でゲストの Profile が片付くことを確かめる起動試験 | Identity の `contract::guest_cleanup_only_targets_its_ephemeral_profile` ほか（run 53122425543、版が古い）だけ |
| M08.06 | 一部 | (a)(b) | 【起】起動した Minagi で AI と背景ジョブが権限を上げられないことを確かめる起動試験 | capability・Scheduler・Identity の Host の試験（run 53247555686、run 53252357415）だけ |
| M08.07 | 一部 | (a)(b) | 代表サービスすべてで要求を認証済みの呼び出し元と Session に結びつける実装と、その起動試験 | Identity（run 53122425543、版が古い）・peer 接続（run 53247555686）・Notes の持ち主の `revalidation_binding_includes_exact_session_and_profile_scope`（run 53252357377）の部品ごとの Host の試験だけ |
| M09.01 | 一部 | (a)(b) | 【起】凍結した 0.1 の回帰一式（M00 の目録）を 0.2 の起動イメージに当てる起動試験 | 毎日の `run_main_image_flow.py`（run 53218519566）は 0.2 の流れで、0.1 の回帰一式ではない。v0.1.1 の起動（run 52659374097）は 0.1 の成果物 |
| M09.02 | 一部 | (b) | 独自カーネル時代の ABI から Linux 版の公開 ABI / IDL への移り変わりと、0.1 からの差分の文書 | 版表（`docs/0.2/PACKAGE_SDK_CONTRACT_VERSIONS.md`）に差分の記述がない（4章） |
| M09.03 | 一部 | (a)(b) | 【起】権限の弱化を起動した Minagi で確かめ、リリースの必須条件にする試験 | capability の47件（run 53247555686）と clipboard・posix（run 53252357377）は Host だけ |
| M09.05 | 一部 | (a)(b) | #1119（Data の空きが 0 のとき起動できない）の修正 | 毎日の起動試験（run 53218519566）で `data-full`・`data-full-start` が英日とも既知の失敗 |
| M10.01 | 一部 | (a)(b) | 【起】起動した Minagi でサービスを発見して呼ぶことを確かめる起動試験 | Host の `socket_call_uses_the_existing_carrier_for_request_and_response`（run 53247555686）だけ |
| M10.02 | 一部 | (a)(b) | 【起】起動した Minagi で版の合わない要求が明示的に失敗することを確かめる起動試験 | Host の `contract_version_mismatch_is_rejected_independently`（run 53247555686）だけ |
| M10.03 | 一部 | (a)(b) | 【起】起動した Minagi で壊れた・大きすぎる要求が拒否されることを確かめる起動試験 | Host の `oversized_declared_payload_is_rejected_before_body_read`（run 53247555686）と fuzz（run 53218482132）だけ |
| M10.04 | 一部（推測） | (a)(b) | 共通の IPC で中身の欄で呼び出し元を偽れないことの直接の試験（実行記録のあるもの） | `reference_transport_delivers_each_clients_authenticated_principal` はどの workflow でも動いていない（4章） |
| M10.05 | 一部 | (a)(b) | 【起】起動した Minagi で取消と失敗の結果が要求に結びつくことを確かめる起動試験 | Host の `correlation_id_mismatch_is_rejected_independently`（run 53247555686）だけ |
| M10.06 | 一部 | (a)(b) | 【起】target のサービス呼び出しそのものを受入として確かめる起動試験 | 4章の行のとおり、ログインが通る起動（run 53218519566 ほか）はあるが、サービス呼び出しを受入として試す起動試験はない |
| M11.01 | 一部 | (a)(b) | 言語・通知・モデルの利用側をつなぐ共通の型付きの設定サービス | `invalid_locale_and_theme_fall_back_independently`（run 53252357377）と PID 1 の `invalid_replacements_never_reach_storage`（run 53247555514）は Settings の保存と持ち主の部品だけ。共通サービスはまだない（4章） |
| M11.02 | 一部 | (b) | 共通の設定サービスと、許されない範囲への書き込みが失敗する試験 | `settings_store_uses_only_the_owner_issued_scope_for_snapshot_io`（run 53252357377）は Settings の保存の部品だけ |
| M11.03 | 一部 | (a)(b) | 共通の設定サービスでの Profile の分離の試験（実行記録のあるもの）と起動試験 | `overrides_follow_the_selected_user_profile_and_app`・`crates/nagi-profile-volume-owner` の試験はどの workflow でも動いていない（4章） |
| M11.04 | 一部 | (a)(b) | 共通の設定サービスでの原子的な書き込みと復旧の試験 | `truncated_and_single_bit_corruptions_reject_reload_and_block_replacement`（run 53252357377）は Settings の保存の部品だけ。共通サービスはまだない（4章） |
| M11.05 | 一部 | (a)(b) | 【起】起動した Minagi で3設定の版付きの変更が各1回届き、持ち主の再起動後に新しい snapshot を受け取ることを確かめる起動試験 | `PROFILE_SETTINGS`（run 52761773303、版が古い）は再起動後に開けることまで。`crates/nagi-settings-watch-contract` は実行記録なし |
| M11.06 | 一部 | (a)(b) | モデルの選択を受け取る製品側の経路 | `home_settings_subscriber_replaces_all_three_values_at_the_same_storage_revision`（run 53252357377）は3値の保存まで。`PROFILE_SETTINGS`（run 52761773303）はモデルの選択を保存して開き直すまでで、受け取る側はない（4章） |
| M13.01 | 一部 | (a)(b) | 【起】起動した Minagi で停止とクラッシュの終端を同じ実行に結びつけて観測する起動試験 | run 52162854085（版が古い）は `identity_lifecycle` の ready だけで、終端は観測していない |
| M13.02 | 一部 | (b) | restart budget を実サービスの監督につなぐ実装 | `linux_init.rs` の `linux_service_restart_budget` は `#[cfg(test)]` の中だけで、`main.rs` の登録は `RestartPolicy::Never`（4章） |
| M13.03 | 一部 | (a)(b) | アプリの監督でもサービスの依存失敗を明示する実装と、その試験の実行 | `c3_launch_failure_stops_before_c1_recovery` は実行記録なし（CI は `system_metadata` の試験だけ） |
| M13.04 | 一部 | (a)(b) | 【起】実際の管理アプリと背景ジョブで再試行を確かめる起動試験 | Host の `retries_use_bounded_virtual_backoff_and_stop_at_attempt_limit`（run 53252357415）だけ。背景ジョブを target で動かした記録はない（M13.07） |
| M13.05 | 一部 | (a)(b) | 【起】実際の管理アプリと背景ジョブで取消と再起動を確かめる起動試験 | Host の `cancelling_a_registered_host_worker_reaps_it_before_the_job_settles`（run 53252357415）ほかだけ |
| M13.06 | 一部 | (a)(b) | 背景ジョブを実際の C1 Session に結びつける実装と、その起動試験 | `queued_registered_host_worker_does_not_start_after_authority_is_denied`（run 53252357415）と Identity の `queued_worker_keeps_its_registration_session_across_same_profile_relogin`（run 53122425543、版が古い）は Host だけ |
| M13.07 | 一部（推測） | (a)(b) | 【起】参照用の管理アプリと背景ジョブを target で起動する起動試験 | 開発用の起動（run 52162854085）はアプリだけ。背景ジョブは Host の `host_manager_starts_a_background_worker_and_observes_completion`（run 53252357415）だけ |
| M14.02 | 一部 | (a)(b)（推測） | 【N】通知の持ち主を正式設定の起動イメージに入れる実装と、照会まで確かめる起動試験 | `NOTIFICATION_REBOOT`（run 52407300282）は開発用の `nagi_dev_notification_reboot` 付き |
| M14.03 | 一部 | (a)(b) | 【N】【起】起動した Minagi で2つの Profile の通知が分かれることを確かめる起動試験 | Host の `profiles_are_isolated_for_query_update_and_action`（run 53247555688）だけ |
| M14.04 | 一部 | (a)(b) | 【N】【起】起動した Minagi の保存・照会・書き出しの境界で伏せ字を確かめる起動試験 | Host の `sensitive_content_is_redacted_before_storage_query_ui_export_and_diagnostics`（run 53247555688）だけ |
| M14.05 | 一部 | (a)(b) | 【N】【起】起動した Minagi で通知の操作のときに今の権限を確かめ直すことを確かめる起動試験 | Host の `action_resolution_revalidates_source_and_permission_without_executing_payload`（run 53247555688）だけ |
| M14.06 | 一部 | (a)(b) | 【N】【H】集中モードの起動試験 `home_focus_cycle` の実行（一度も動いていない） | `HOME_FOCUS_CYCLE` は追加されてから一度も実行されていない（5章） |
| M14.07 | 一部 | (a)(b) | 【N】3回目の起動で却下を読み返す `notification_dismissal_reboot` の実行（一度も動いていない） | run 52407300282（版が古い）は2回の起動まで |
| M14.08 | 一部 | (a)(b) | 【N】【H】Home の通知の表示を正式設定の起動イメージに入れる実装 | `HOME_NOTIFICATION_DISPLAY`（run 52761773303）は Home と通知の持ち主を入れた開発用の候補 |
| M15.02 | 一部 | (a)(b) | 【S】正式設定で参照パッケージを導入して起動する経路と、それを観測する手段 | SDK 見本（run 53247555540）は `nagi_dev_sdk_sample` 付き。初回索引の中断（run 52429194998）は開発用の `linux-dev-package-bootstrap-interruption` |
| M15.03 | 一部 | (a)(b) | 【S】【起】組込み以外のアプリの導入・更新の中断と復旧を確かめる起動試験 | 起動での中断の試験（run 52421159473、52429194998）は組込みの初回索引だけ |
| M15.04 | 一部 | (a)(b) | 【起】今の main で System の切り替えの失敗と巻き戻しを確かめる起動試験（今は開発用の `run_system_ab_flow.py` だけ）と、`nagi-slot-manifest` の試験の実行 | run 52760105470（#1578 の head）は `development_system_ab`。`authenticated_slot_images_allow_retry_without_changing_the_confirmed_slot` は feature `sign` が要り、実行記録なし |
| M15.05 | 一部 | (a)(b) | 【S】【起】実際の参照パッケージの導入で危ないパスが拒否されることを確かめる起動試験 | Host の `symlinked_package_parent_cannot_redirect_writes_or_cleanup_outside_root`（run 53252357377）ほかだけ |
| M15.06 | 一部 | (a)(b) | 【S】【起】アプリ更新の後に利用者のデータが残ることを確かめる起動試験 | System の側は開発用の A/B（run 52760105470）だけ。アプリ更新の起動試験はない |
| M15.07 | 一部 | (a)(b) | 【S】【起】通常の導入・更新・削除の後に在庫を読み戻す起動試験 | `PACKAGE_INVENTORY`（run 52162854085）は組込みの在庫だけ |
| M15.08 | 一部 | (a)(b) | 【S】正式設定に入る参照パッケージの来歴を報告する起動試験と、`receipt_reports_the_reopened_generation_and_rejects_missing_authority` の実行 | 来歴の報告（run 53247555540）は開発用の SDK 見本だけ。example の試験は `cargo test` で走らない |
| M16.01 | 一部 | (a)(b) | 【AI】ローカル AI が正式設定に入らない。ダイジェストの合わないモデルを拒むことを確かめる起動試験もない | Host の `rejects_artifact_identity_and_integrity_mismatches`（run 53252357377）だけ。開発用の E-4（run 53227330378）は `nagi_dev_local_ai` 付き |
| M16.02 | 一部 | (b) | 【AI】モデル置き場の登録を起動イメージにつなぐ実装（4章では推測）と、再起動後に登録が残ることの起動試験 | Host の `synthetic_durable_commit_and_new_manager_reopen_rehash_actual_bytes`（run 53252357377）だけ。E-4 はモデルを別の媒体で渡す |
| M16.03 | 一部 | (b) | 【AI】ローカル AI を正式設定の起動イメージに入れる実装と、方針に沿った読み込み・解放の起動試験 | run 53227330378 は `nagi_dev_local_ai` 付きで、`model_load_ms` は null |
| M16.05 | 一部 | (a)(b) | 【AI】【起】実際の Granite の target 呼び出しで時間切れと取消を確かめる起動試験 | Host の `cancellation_timeout_and_bounds_are_structured_errors`（run 53252357377）だけ |
| M16.06 | 一部 | (a)(b) | 【AI】【起】モデル実行から特権の操作を直接呼べないことを確かめる起動試験 | Host の `decision_confidence_and_provider_output_never_authorize_actions`・`local_ai_launch_rejects_app_identity_peer_channel_and_supplied_arguments`（run 53252357377）だけ |
| M16.07 | 一部 | (a)(b) | 【AI】モデルを読み込んで解放した後も OS が使えることを確かめる起動試験（モデルがないときは毎日の起動試験で英日とも通っている） | モデルの媒体なしの `run_main_image_flow.py`（run 53218519566）は通る。解放した後は、ローカル AI が `nagi_dev_local_ai` のときだけ入るので確かめられない |
| M17.01 | 一部 | (b) | 共通モデルの版付きの安定 ID を Files と Notes の両方で固定する実装と、往復の試験 | Files・Search・Notes・libnagi の ID の試験（run 53252357377）は提供者ごとで、共通の版付きの ID ではない（4章） |
| M18.01 | 一部 | (a)(b) | 【H】【起】実際の提供者を通して USER と AGENT の行為を見分けることを確かめる起動試験 | 4章の根拠は Host だけ。Activity を開く画面は Home の中 |
| M18.02 | 一部 | (a)(b) | 【H】【起】実際の提供者を通して失敗・一部失敗を成功と記録しないことを確かめる起動試験 | 4章の根拠は Host だけ |
| M18.03 | 一部 | (a)(b) | 【H】Activity を開く画面（Home）を正式設定の起動イメージに入れる実装 | `notes-activity-reboot`（run 53073503516）は Home を入れた開発用の候補 |
| M18.04 | 一部 | (a)(b) | 【H】【起】実際の提供者を通して秘密の中身が既定で写されないことを確かめる起動試験 | 4章の根拠は Host だけ |
| M18.05 | 一部 | (a)(b) | 【起】実際の提供者を通して checkpoint を作って戻す起動試験 | `profile_store_restores_one_revision_and_preserves_the_recovery_point`（run 53252357377）は製品の保存先だが Host だけ。起動した Notes に前の版を選ぶ画面はない（M24.04） |
| M18.06 | 一部 | (a)(b) | 【起】その場での復元が回復点を残すことを確かめる起動試験 | 4章の根拠は Host だけ |
| M18.07 | 一部 | (a)(b) | 製品の保存先（`ProfileNotesObjectStore`）での復元が Activity を記録することの試験と起動試験 | `notes_restore_keeps_its_activity_and_exact_saved_revision`（run 53247818259）の保存先は Host 用の `HostPreviewStore` |
| M18.08 | 一部 | (a)(b) | 【H】【起】取り消せない操作に「元に戻す」が出ないことを画面で確かめる起動試験 | 4章の根拠は Host だけ |
| M19.01 | 一部 | (a)(b) | 【H】日本語の題名・ファイル名の完全一致の起動試験（`home-search-setup` は英語だけ） | `home-search-setup`（run 53220084270）は英語だけで、Home を入れた開発用の候補 |
| M19.02 | 一部 | (a)(b) | 【H】【起】見えない対象が件数・まとまり・エラーからも漏れないことを確かめる起動試験 | `home-search-setup`（run 53220084270）は提供者単位の許可まで |
| M19.03 | 一部 | (a)(b) | 【H】【起】共有の索引で Files と Notes の変更・削除が順に反映されることを確かめる起動試験 | `files-search-consent`・`files-delete-confirmation`（版が古い）は Files だけ |
| M19.04 | 一部 | (a)(b) | 【H】#1681・#1682 の取り込みと、製品の入口から時間で絞る照会の起動試験 | #1681・#1682 は点検した時点の main（`4c35407d`）に入っていない（4章） |
| M19.05 | 一部 | (a)(b) | 【起】検索の Workspace で対象を動かさずに参照することを target で確かめる起動試験 | Host の `host_restart_persists_relations_workspace_membership_and_metadata_fields`（run 53252357377）ほかだけ |
| M19.06 | 一部 | (a)(b) | 【H】【AI】意味検索を切った場合を起動して確かめる試験 | 4章の根拠は Host だけ |
| M19.07 | 一部 | (a)(b) | 【H】再起動後に確定した索引を開き直し、同じ型付きの資源 ID を返すことを確かめる起動試験 | `home-search-setup`（run 53220084270）は行が戻ることまでで、Home を入れた開発用の候補 |
| M20.01 | 一部 | (a)(b) | 【起】アプリの利用側を通した明示的な公開と許可・取り消しを確かめる起動試験 | `crates/nagi-app-context-contract` の試験は PR 用の workflow だけ（run 52406962864） |
| M20.02 | 一部（推測） | (a)(b) | 【起】中核がほかのアプリのメモリを読まないことを確かめる起動試験 | Host の `summarize_uses_public_api_and_keeps_logical_context_and_page_untrusted`（run 53252357377）だけ |
| M20.03 | 一部 | (a)(b) | 【起】新しい実行 ID への切り替えと、古い実行からの publish の拒否を確かめる起動試験 | `run_notes_logical_reboot.py`（run 52440280916）は論理 Session ID が同じことまで |
| M20.04 | 一部 | (a)(b) | 【起】Context の取得が権限で絞られることを確かめる起動試験 | Host の `acquisition_rechecks_permissions_and_discloses_only_requested_fields`（run 52406962864）ほかだけ |
| M20.05 | 一部 | (a)(b) | 【起】機器に依らない契約で desktop の面を動かすことを確かめる起動試験（今の起動試験は同じ1つの面の大きさだけ） | Host の `public_surface_contracts_stay_device_neutral_and_accept_generic_input`（run 53252357377）。起動は run 53218519566 の同じ構成だけ |
| M21.02 | 一部 | (a)(b) | 【S】正式な配布候補で外部パッケージを検証・導入・起動する経路 | run 53247555540 は `nagi_dev_sdk_sample` 付き |
| M21.03 | 一部 | (b) | 製品の同意画面と IPC を通した許可の経路 | run 53247555540 の `no_undeclared_grant=true` は開発用の見本で、同意画面を通していない |
| M21.04 | 一部 | (b) | C ABI（`sdk/c/include/nagi_sdk.h`）での SDK の版の明示と、その試験 | 4章の行のとおり `nagi_sdk.h` に版の定数がない |
| M22.01 | 一部 | (b)（推測） | 公開契約と重複するローカル型の点検と、残っていれば共通契約に寄せる実装 | 4章の行のとおり点検していない |
| M22.03 | 一部 | (b) | 【H】Home（横断検索・Activity）を正式設定の起動イメージに入れる実装 | `notes-activity`（run 52437058789）・`home-search-setup`（run 53220084270）は Home を入れた開発用の候補 |
| M22.04 | 一部 | (a)(b) | 【H】Resource・Object・Action・Activity の ID の1往復を通しで確かめる起動試験 | `notes-activity`（run 52437058789、版が古い）は Activity から同じ Notes を開くことまで |
| M22.05 | 一部 | (a)(b) | 【起】target で各アプリの実効権限が宣言内に収まることを確かめる起動試験と、Settings・Python の試験の名前が残る実行 | `product_identity_is_fixed_and_manifest_has_no_broad_grants` は実行記録なし（4章） |
| M23.01 | 一部 | (a)(b) | 【起】コピーを確かめる起動試験 | 作成・改名・ごみ箱・復元は毎日の起動試験（run 53218519566）、複製・移動・完全削除は開発用の候補（版が古い）で確かめたが、コピーの起動試験はない |
| M23.02 | 一部 | (a)(b) | 【H】完全削除の確認の起動試験 `files-delete-confirmation` を Home なしで動かせるようにする（今は `FIVE_APP_INPUT` と組でしか動かない） | `qemu-pinned-candidate.yml` の177行目と308〜309行目。run 52445004706（版が古い） |
| M23.03 | 一部 | (a)(b)（推測） | 【起】移動の前後で型付きの資源 ID が一致することを読み戻す起動試験 | `files-move`（run 52160927660）は inode まで |
| M23.04 | 一部 | (a)(b) | 【起】選んだ資源の Context が正しく出ることを確かめる起動試験 | Host の `files_selection_requires_owner_mapping_and_a_fresh_context_read_grant`（run 53252357377）だけ |
| M23.05 | 一部 | (a)(b) | 【起】Workspace の追加・削除でファイルが動かないことを確かめる起動試験 | Host の `workspace_action_adds_a_reference_without_moving_the_file`（run 53252357377）だけ |
| M23.06 | 一部 | (a)(b) | 【起】別の Profile から資源の存在が漏れないことを確かめる起動試験と、`files-search-consent-reboot` の実行 | `FILES_SEARCH_CONSENT_REBOOT` は一度も実行されていない（5章） |
| M23.07 | 一部 | (a)(b)（推測） | 【H】【起】アプリとエージェントの変更が Activity に残ることを確かめる起動試験 | 4章の根拠は Host だけ |
| M23.08 | 一部 | (a)(b)（推測） | 【起】Files の変更の checkpoint と復元を確かめる起動試験 | Host の `files_read_authorized_rename_captures_a_real_wayback_snapshot`（run 53247818259）ほかだけ |
| M24.01 | 一部 | (a)(b) | 毎日の起動試験が使う基本の起動イメージ（Home なし）で、Notes の編集が Activity に残ることを確かめる起動試験。今の `notes-activity` は Home を入れた開発用の候補でしか動かない（まとまった Activity そのものは M24.06） | 対応表の M24 の Linux acceptance work は、target での繰り返しに加えて Activity の確認を求める（4章の残り）。毎日の Minagi main boot check が流すのは `run_main_image_flow.py` の英日と `edits`・`power-cut`・`data-full`・`data-full-start`・`fast-typing` だけで、run 53218519566・53056933272・52864098411・52639364671 のログに Activity の確認は一つもない。保存と読み戻し（英日とも Notes が persisted・saved_text true、`edits` の「note title and body edited」）は run 53218519566 で通っている。Activity から編集したノートを開く `notes-activity`（run 52437058789）は `qemu-pinned-candidate.yml` の `FIVE_APP_INPUT`（Home を入れる）と組でしか動かない |
| M24.02 | 一部 | (a)(b) | #1119（Data の空きが 0 のとき起動できない）の修正と、自動保存の障害で成功と表示しないことを確かめる起動試験 | `data-full`（run 53218519566）の「starts with Data completely full」が英日とも既知の失敗 |
| M24.03 | 一部 | (a)(b) | 「Minagi Notes revision checks」（`qemu-notes-revision-checks.yml`）の Actions での実行。版の順序の確認は毎日の起動試験にない | 毎日の起動試験（run 53218519566）の `edits` は「original note revisions unchanged after edit and reboot」（変わらないこと）だけ。順序の確認（`run_notes_revision_checks.py` の「revisions are not 1..n in order」）は `qemu-notes-revision-checks.yml` にあり、この workflow の run は0件 |
| M24.04 | 一部 | (a)(b) | 起動した Notes で前の版を選んで戻す画面 | `revision_restore_is_reversible_and_restore_as_copy_gets_new_object_ids`（run 53252357377）は Host だけ。`guest_written_notes_object_restores_and_returns` は CI で ignored |
| M24.05 | 一部 | (a)(b) | 【H】日本語の検索の起動試験（`home-search-setup` は英語だけ） | run 53220084270 は英語だけで、Home を入れた開発用の候補 |
| M24.06 | 一部 | (a)(b) | 【H】【起】まとまった Activity を起動して確かめる試験 | Host の `one_notes_edit_batch_is_grouped_in_one_shared_activity_transaction`（run 53247818259）だけ |
| M24.07 | 一部 | (b)（推測） | 【A】Albert を起動イメージに入れる実装と、別のアプリからの型付き参照の往復の起動試験 | `build_main_image.py` の `APPS` に Albert がない |
| M25.01 | 一部 | (a)(b) | 【H】【起】Activity の画面で行為者の種類が見分けられることを確かめる起動試験 | 4章の根拠は Host だけ |
| M25.02 | 一部 | (a)(b)（推測） | 【H】【起】失敗と一部失敗が本当のとおりに表示されることを確かめる起動試験 | 4章の根拠は Host だけ |
| M25.03 | 一部 | (b) | 【H】Activity を開く画面（Home）を正式設定の起動イメージに入れる実装 | `notes-activity`（run 52437058789）は Home を入れた開発用の候補 |
| M25.04 | 一部 | (b)（推測） | 【H】【起】戻せる出来事が取り消し・復元に届くことを確かめる起動試験 | 4章の根拠は Host だけ |
| M25.05 | 一部 | (a)(b)（推測） | 【H】【起】戻せない出来事に「元に戻す」が出ないことを確かめる起動試験 | 4章の根拠は Host だけ |
| M25.06 | 一部 | (b) | Wayback から文書を戻す画面 | `notes_restore_keeps_its_activity_and_exact_saved_revision`（run 53247818259）と `crates/nagi-wayback`（run 53247555686）は Host だけ。起動した Notes に前の版を選ぶ画面はない（M24.04） |
| M25.07 | 一部 | (b)（推測） | 【起】複製として戻すことを確かめる起動試験（戻す画面の有無は未確認） | `notes_restore_as_copy_keeps_reference_targets_and_distinct_history`（run 53247818259）ほか Host だけ |
| M25.08 | 一部 | (a)(b)（推測） | 【起】掃除のあとも固定した checkpoint が残ることを確かめる起動試験 | Host の `checkpoint_timeline_preserves_pinned_checkpoint_after_cleanup`（run 53252357377）ほかだけ |
| M25.09 | 一部 | (a)(b)（推測） | 【H】【起】Activity の表示で秘密の中身が出ないことを確かめる起動試験 | 4章の根拠は Host だけ |
| M26.01 | 一部 | (a)(b) | 【H】Home を正式設定の起動イメージに入れる実装と、導入・起動可否の変化が一覧に出ることの起動試験 | `HOME_REGISTRY_OPEN`（run 52430550134、版が古い）は Home を入れた開発用の候補 |
| M26.02 | 一部 | (a)(b) | 【H】【起】起動できないパッケージを起動できると見せないことを確かめる起動試験 | Host の `package_service_entries_merge_with_first_party_registry_as_unlaunchable_apps`（run 53247818259）だけ |
| M26.03 | 一部 | (a)(b) | 【H】日本語の横断検索の起動試験（`home-search-setup` は英語だけ） | run 53220084270 は英語だけで、Home を入れた開発用の候補 |
| M26.04 | 一部 | (a)(b) | 【H】【起】別の Profile の私的な結果が除かれることを確かめる起動試験 | `home-search-setup`（run 53220084270）は同意の前と取消しの後まで |
| M26.05 | 一部 | (a)(b) | 【H】【起】古い照会が新しい結果を上書きしないことを確かめる起動試験 | 4章の根拠は Host だけ |
| M26.06 | 一部 | (a)(b) | 【H】【起】AI を切った字句検索を起動して確かめる試験 | 4章の根拠は Host だけ |
| M26.07 | 一部 | (a)(b) | 【H】結果の操作が型付きの `OpenObject` として届くことを確かめる起動試験 | `home-search-setup`（run 53220084270）は開く結果まで |
| M27.01 | 一部 | (b) | 【A】Albert を起動イメージに入れる実装と、実際の HTTPS サイトを描く起動試験 | `build_main_image.py` の `APPS` に Albert がない |
| M27.02 | 一部 | (b) | 【A】実ブラウザーのページと選択を公開の Context で渡す経路の起動試験 | 同上 |
| M27.03 | 一部 | (b) | 【A】ブラウザーのセッション・履歴・ブックマークを再起動で戻す起動試験 | 同上 |
| M27.04 | 一部 | (b) | 【A】Albert のページを別の一人称アプリに渡して読み戻す起動試験 | 同上 |
| M27.05 | 一部 | (a)(b) | 【T】Terminal を正式設定の起動イメージに入れる実装 | `RELEASE_SYSTEM_PACKAGES` の `terminal.xapp` は `nagi_dev_terminal_input_acceptance` のときだけ。`TERMINAL_INPUT`（run 52491276717）は開発用の候補 |
| M28.01 | 一部 | (a)(b) | 【H】【T】【A】【AI】基準の作業一式を同時に動かす起動イメージと、その計測 | run 51906552919 は合成の負荷で、基準の作業一式ではない |
| M28.02 | 一部 | (a)(b) | 【H】【AI】AI・背景の仕事が競合する中での入力から画面変化までの計測 | run 51906552919 は合成の負荷。#1141（Notes を開く時間が伸びる）も残る |
| M28.04 | 一部（推測） | (a)(b) | 【AI】モデルの生成中と不使用の時の応答と資源を比べる計測の実行 | `files-m28-real-ai.yml` の「Measure …」の手順は #1668 以降すべて skipped（例: run 53244704555） |
| M28.05 | 一部 | (a)(b) | 【起】ゲスト内のメモリとハンドルを1回の長い起動の中で測る試験 | run 52464668339・51514097697 はホスト側の QEMU のプロセスの値 |
| M28.06 | 一部 | (a)(b)（推測） | 【起】拒否・取り消した権限が再起動後も拒否されることを target で確かめる起動試験 | Host の `committed_revoke_and_explicit_deny_survive_a_fresh_host_process`（run 53247555686）だけ |
| M28.07 | 一部 | (a)(b) | 【起】target で1つのサービスをクラッシュさせて関係のない状態が壊れないことを確かめる注入の起動試験 | Host の `one_service_crash_loop_does_not_disturb_a_peers_restart_state`（run 53252357377）ほかだけ。#1668 の PID 1 の選択はコンパイルとリンクまで |
| M28.08 | 一部 | (a)(b) | #1119（Data の空きが 0 のとき起動できない）の修正と、サービス単体の再起動をまたぐ保存の起動試験 | `data-full`・`data-full-start`（run 53218519566）が英日とも既知の失敗 |
| M28.09 | 一部（推測） | (a)(b) | 【H】【AI】Home を正式設定の起動イメージに入れる実装と、モデルの実行環境なしを明示して Home・Search の AI の部分が「使えない」を返すことを確かめる起動試験 | 毎日の起動（run 53218519566）にモデルの媒体はないが、AI なしを目的にした試験ではなく、Home も入っていない |
| M28.10 | 一部 | (a)(b)（推測） | 【H】【T】【A】Home・Terminal・Albert を正式設定の起動イメージに入れる実装と、代表アプリのキー操作と焦点の経路を確かめる起動試験 | `FIVE_APP_INPUT`（run 52761773303）と `TERMINAL_INPUT`（run 52491276717）は Home・Terminal を入れた開発用の候補で、Albert はどの起動イメージにもない |
| M29.01 | 一部 | (a)(b) | Linux 製品の固定入力から未署名の出力一式を別の clean checkout で作り直す仕組み | `two_clean_checkouts_rebuild_the_same_host_artifact_and_fingerprint`（run 53247555686）は Host の成果物だけ |
| M29.07 | 一部 | (a)(b) | 【起】別の構成か選定した実機での起動試験 | 起動試験の記録は同じ QEMU 構成（q35、4 vCPU、8 GiB）だけ |

### (c) 本人の判断が要る

| 項目 | 今の判定 | 種類 | あと何があれば「ある」になるか |
| --- | --- | --- | --- |
| M00.01 | 一部 | (a)(c) | 対応表の M00 の Linux acceptance work は「clean registry」を求める。`./nagi dev verify` は通るが、`.dev/workstreams/integration-next-phase/state.json`（2026-09-26）と `test-plat-01/state.json`（2026-09-29）は IN_PROGRESS のまま古い。また、登録 32 件のうち state のない 7 件（os-core・platform-apis・first-party-apps・ai-runtime・sdk・developer-tooling・documentation）について、`docs/0.2/M00_MIGRATION_LEDGER.md` 自身が「Resolve them through the relevant owners」と書いている。古い作業の状態と state のない登録をどう閉じるか（本人の判断）を決めて registry を整理し、`./nagi dev verify` をもう一度通す |
| M00.03 | 一部（推測） | (a)(c) | 0.1 の受入の条件を弱めた変更がないことを機械的に確かめる試験（目録の blob との照合など）を足す。`release/0.1` は GitHub の branch の API で `protected: false`（台帳は「保護する」と書く）で、保護するかを決める |
| M02.06 | 一部 | (b)(c) | カーネル以外（rootfs、アプリ、パッチ、System・Data の image）も含め、0.2 の公開物から正確な入力までたどる仕組みと、その実行記録。まだない 0.2 のリリース（のコミット・タグ・成果物）が前提で、どの版をリリースにするかは本人の判断（M30.02） |
| M03.04 | 一部 | (a)(b)(c) | 対応表の M03 の Linux acceptance work の2文目は、固定のリリースの source から作る SBOM・NOTICE の候補の中で unknown・conflicting が見えるままであることを求める（M03.06 と同じ文）。fixture の試験は通っている。リリースの固定の source から作った候補で、unknown・conflicting が見えることを確かめる。まだない 0.2 のリリース（のコミット・タグ・成果物）が前提で、どの版をリリースにするかは本人の判断（M30.02） |
| M03.06 | 一部 | (a)(b)(c) | リリースのタグ（または同等の固定版）で動かして候補を保存した記録を残す。候補は source だけなので、カーネル・rootfs・アプリ・モデルの条項を含める。まだない 0.2 のリリース（のコミット・タグ・成果物）が前提で、どの版をリリースにするかは本人の判断（M30.02） |
| M05.06 | 一部 | (a)(b)(c) | 0.2 のリリース用の実行を、取り消されない形で固定の source と成果物の記録に結び付け、実際に1回動かす。まだない 0.2 のリリース（のコミット・タグ・成果物）が前提で、どの版をリリースにするかは本人の判断（M30.02） |
| M07.05 | 一部 | (b)(c) | Terminal と Albert が共有の部品を使う形にする（またはその必要がないことを決める）。起動した Minagi の実画面で確かめる |
| M12.04 | 一部 | (a)(c) | 0.2 で追加の実装はない（決定済み）。対応表はこの項目を部分受入（closed with partial acceptance）で閉じると決めているので、#1477 の Host 試験を点検した時点の main で Actions で実行しても、判定は「一部」（部分受入）のまま。「ある」にするには、部分受入で閉じる決定を見直すかの本人の判断が要る |
| M12.05 | 一部 | (b)(c) | 0.2 でも XAPP v1 を維持して形式の移行を設けないか（＝黙って分岐しない）を本人が決める。移行するなら実装が要る |
| M16.04 | 一部 | (b)(c) | 人が回答の画面を見て中身を確かめる。リリース設定の起動イメージに、Session に結びついたローカル Granite の呼び出しを入れ、正式な E-4 として受け入れる |
| M21.01 | 一部 | (a)(b)(c) | 0.2 で配布する SDK の固定版（リポジトリの外から取れる形）で、外部の見本をビルドする。今の `sdk/rust` は `crates/nagi-model` を path で引くので、リポジトリの外から取れる形にする実装が要る |
| M21.06 | 一部 | (b)(c) | Level 0 からより深い統合へ、非公開の API なしで進めることを製品で確かめる。製品の intent の配送を入れるか、既知の制限のまま残すかを決める |
| M27.06 | ない（推測） | (b)(c) | 何と比べるかを統合の担当が決め、等価 fixture と回帰の試験を用意する |
| M28.12 | 一部 | (a)(b)(c) | 基準負荷での統合結果を、リリースの固定のソースとビルドの指紋（BUILD_PROVENANCE_ARTIFACT_FINGERPRINT）に結びつける。リリースの固定の成果物と正式な起動イメージ（M05.05）が要る。まだない 0.2 のリリース（のコミット・タグ・成果物）が前提で、どの版をリリースにするかは本人の判断（M30.02） |
| M29.03 | 一部 | (a)(b)(c) | 根拠の文書自身が冒頭で、M29.03 にはリリース候補での確認が残ると書く（「the checks a release candidate still needs for M29.03 and M29.07」、表の「Release acceptance is still pending」）。リリース候補で既知の制限を確定する。その確認（文書の「the release acceptance run」や、同意と IPC の経路での許可の確認）はリリース設定の起動イメージで行うので、M05.05 の実装が先に要る（M29.07 と同じ）。まだない 0.2 のリリース（のコミット・タグ・成果物）が前提で、どの版をリリースにするかは本人の判断（M30.02） |
| M29.04 | 一部 | (a)(b)(c) | 固定のリリースのコミットと同梱物で候補を作り直す。今の候補は source だけなので、M03.06 と同じく、カーネル・rootfs・アプリ・モデルの条項を含める実装が要る。未判定のライセンス 378 件と NOTICE の参照のない 368 件を判定する |
| M29.05 | ない | (a)(b)(c) | 各行の「Release condition」を満たす修正と否定の試験・target の試験を揃える。リリースのコミットで安全の担当者が非公開の報告が残っていないことを記録する |
| M30.01 | ない | (a)(b)(c) | 必須ゲートの PASS |
| M30.02 | ない | (b)(c) | リリースのコミットを決めて固定する |
| M30.03 | ない | (a)(b)(c) | リリースの QEMU 受入。まだない 0.2 のリリース（のコミット・タグ・成果物）が前提で、どの版をリリースにするかは本人の判断（M30.02） |
| M30.04 | 一部 | (a)(b)(c) | 0.2 の成果物で同じハッシュの確認をする。0.2 の成果物を作るにはリリースの実装が要る。まだない 0.2 のリリース（のコミット・タグ・成果物）が前提で、どの版をリリースにするかは本人の判断（M30.02） |
| M30.05 | ない | (a)(b)(c) | 0.2 のリリースをクリーンな環境で再現する。まだない 0.2 のリリース（のコミット・タグ・成果物）が前提で、どの版をリリースにするかは本人の判断（M30.02） |
| M30.06 | ない | (a)(b)(c) | 0.2 の一人称中核アプリの受入。まだない 0.2 のリリース（のコミット・タグ・成果物）が前提で、どの版をリリースにするかは本人の判断（M30.02） |
| M30.07 | 一部 | (b)(c) | 0.2 のリリースのコミットで、リリースの文書を受入に通った機能に合わせて書く。まだない 0.2 のリリース（のコミット・タグ・成果物）が前提で、どの版をリリースにするかは本人の判断（M30.02） |
| M30.08 | 一部 | (a)(c) | リリースのコミットで、0.3 の予定を 0.2 の機能と書いていないかを点検し直す。リリースのコミットはまだなく、どの版をリリースにするかは本人の判断（M30.02 と同じ） |

## 7. この点検の限界

- 試験名と中身の一部から判定しました。試験が項目の条件をすべて満たしているかは、一つずつ深くは読んでいない行があります。自信のない行には「推測」と書きました。
- 「ない」は「今回の探し方では見つからなかった」という意味です。別の名前で実装がある可能性があります。
- Actions の artifact（起動試験の受領票・画面・記録）は読めませんでした。job のログに出た内容だけを根拠にしています。
- 開いている PR（例: 検索の時間の絞り込みの修正 #1681・#1682、Settings のパスワード変更の設計 #1150）の中身は判定に入れていません。
- 対応表自体が REVIEW NOTE / PROVISIONAL です。対応表が変われば判定も変わります。
- この点検では試験を新しく実行していません。すべて既にある Actions の run の記録を読んだものです。
