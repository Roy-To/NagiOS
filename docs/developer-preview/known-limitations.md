# Linux 版 0.1 Developer Preview の既知の制限（案）

**日本語を表示できる画面でも、Notes、Calendar、Files の通常の文字入力に日本語 IME は使えません。**
たとえば英数字の `memo1` は Notes のタイトルに入力できますが、日本語 IME を使う `会議` の入力には対応していません。

**公開済みの v0.1.0・v0.1.1 と、開発中の `main` では入力できる文字が違います。**
両リリースのリリースノート（[v0.1.1](https://github.com/Roy-To/NagiOS/releases/tag/v0.1.1)）では、
Notes で入力できるのは半角英小文字と数字だけで、Calendar の件名はそれに空白を加えた文字だけです。
下の「キーボードから入力できる文字」の表は `main` の製品用コードの内容で、
表にあってリリースノートにない文字（Notes の大文字・空白・記号、Calendar の件名の大文字・記号）は、
リリースでは入力できません。`main` の内容は 0.2 のリリースの受入を済ませたものでもありません。

2026-12-12 時点の [main（b40b391f）](https://github.com/Roy-To/NagiOS/tree/b40b391f6364a228cc636f525345deff0e642a2b)
の仕様と Linux 製品用コードからまとめた案です。Notes と Calendar の入力・段落操作は
2026-12-26 の [main（750bace5）](https://github.com/Roy-To/NagiOS/tree/750bace555d8a408fdd1d6732005d757f50783c5)
で再確認しました。配布イメージでの実測、公開可否の判定は含みません。
開発用 Desktop や Host 版のコマンドでできる操作は、下記の製品用画面と異なる場合があります。

## キーボードから入力できる文字

[入力仕様（DEC-109）](../product-decisions/DEC-109-input-system-cross-device-linux-foundation.md)
と [共通のキー対応表](../../user/libnagi/src/keyboard.rs) では、表示言語と入力できる文字を別に扱います。
以下は `main` の製品用コードで新しく打ち込む文字の制限です。公開済みのリリースでの制限は冒頭のとおりです。
保存済みの文字の表示や保持には別の条件があります。

| 画面・欄 | 入力できる文字と上限 | 実装 |
|---|---|---|
| Notes のタイトル・本文 | US 配列に対応する印字可能な ASCII 文字（大文字・小文字、数字、空白、記号）を入力できます。タイトルは 128 バイト、本文の編集欄は 4,096 バイトまでです。Enter は確定に使います。 | [タイトルと本文の入力処理](../../user/nagi-notes/src/product_surface.rs) |
| Calendar の件名 | 英大文字・小文字、数字、半角スペース、US 配列に対応する ASCII 記号を 64 文字まで入力できます。空白だけの件名は保存できません。 | [キー変換](../../user/nagi-calendar/src/product.rs)・[編集フォーム](../../crates/nagi-calendar-input-adapter/src/editor.rs) |
| Calendar の日付・時刻 | 日付は `YYYYMMDD`、時刻は `HHMM` の数字のみです。区切り記号は入力しません。 | [日時の解析](../../crates/nagi-calendar-input-adapter/src/editor.rs) |
| Files のファイル名・フォルダー名 | 英大文字・小文字、数字、空白、一部の記号（`-`、`_`、`.` など）を 255 バイトまで入力できます。`/` や末尾の空白・ピリオドなどは名前として確定できません。 | [キー変換](../../apps/nagi-files/src/key_input.rs)・[名前の検証](../../apps/nagi-files/src/model.rs) |

## 操作と保存

| 対象 | 利用時の制限 | 根拠 |
|---|---|---|
| Desktop | ランチャーでは Tab または上下キーで選び、Enter またはスペースで決定します。アプリを閉じてから次のアプリを開く流れです。選べるアプリはビルド構成に依存します。 | [選択操作](../../user/nagi-init/src/desktop_shell_model.rs)・[起動ループ](../../user/nagi-init/src/linux_release_desktop.rs) |
| Notes | Enter で新規作成を始められるのは、削除済みを除いた一覧が空のときです。既存ノートを選んで Enter を押すとタイトル編集になります。本文編集は最初の段落から始まります。編集中の Tab は現在の段落を保存し、次の段落へ移動します。末尾の段落に内容があれば新しい段落を追加できます。 | [一覧・編集処理](../../user/nagi-notes/src/product_surface.rs) |
| Notes と Files | 保存したノートは Notes 専用領域にあり、Files の一覧には現れません。 | [Files の既知の制限](../../apps/nagi-files/README.md#known-limitations-for-the-linux-01-files-ui) |
| Calendar | 日時を編集できるのは、東京時間（`Asia/Tokyo`）で繰り返しがなく、開始と終了が分単位の予定です。それ以外の予定は編集欄が件名だけになります。 | [CalendarEditor の編集条件](../../crates/nagi-calendar-input-adapter/src/editor.rs) |
| Settings | 単独プロセス版では設定の読み込み・保存、表示言語の反映、パスワード変更の接続が未完了です。読み込みに失敗したときの英語表示は保存済みの選択を示しません。PID 1 内で動く版とは接続先が異なります。 | [製品用の起動処理](../../apps/nagi-settings/src/lib.rs)・[実装範囲](../../apps/nagi-settings/README.md) |
| Files | ファイルの読み取り上限は 1 MiB です。画面用のテキストプレビューは先頭 7 行、各行 100 文字までで、制御文字を除きます。プレビューの続きを表示したり、本文を編集したりする機能はありません。 | [上限](../../apps/nagi-files/src/model.rs)・[読み取り処理](../../apps/nagi-files/src/service.rs)・[画面用プレビュー](../../apps/nagi-files/src/surface_owner_view.rs) |

## 対象環境と機能範囲

- 対象は [QEMU x86-64 参照環境](../../README.ja.md) を中心とする検証済みの構成です。未検証の実機は正式サポートの対象外です。
- [0.1 の公開範囲（DEC-123）](../product-decisions/DEC-123-kernel-unification-and-linux-0.1.md) は基本 Desktop と上記 4 アプリです。
  [段階公開の決定（DEC-103）](../product-decisions/DEC-103-testing-release-evidence-baseline-ai-assisted-staged.md) では、
  Albert、ローカル AI、意味検索、A/B 更新・復旧は後続版の範囲です。
  音声は 0.2 の範囲からも外れています（[DEC-133](../product-decisions/DEC-133-audio-0.2-scope.md)）。
  0.2 は利用者1人で、2人目の利用者を作る機能はありません。外部アプリの導入・更新・削除は 0.3 の予定で、0.2 は最初から入っているアプリだけです（[DEC-134](../product-decisions/DEC-134-0.2-single-user-and-built-in-apps.md)）。
  0.2 の各項目に `main` でどこまで根拠があるかは [0.2 受入対応表の全体点検](../0.2/ACCEPTANCE_AUDIT_20261223.md) を参照してください。
