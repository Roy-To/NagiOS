# DEC-130 — Terminal 0.2 の範囲と権限の境界

**状態:** CONFIRMED（0.2 必須、組み込みコマンドのみ、利用者ファイルに触れない、入力履歴を保存しない、NIPC v1 の画面経路から始める、日本語入力の扱い、表示名、設計書のその他の案の採用）／PROVISIONAL（保存領域のための保存形式の追加、0.2 より後の版の範囲、Wayland へ移す時期、既存アプリへの `execve` 拒否の拡大、クリップボード）
**最終合意日:** 2026-12-23
**適用候補:** Nagi OS 0.2（0.2-M27 の受入項目 `M27.05`）
**関連:** [Terminal 0.2 設計書](../architecture/terminal-0.2-design.md)、[0.2 仕様](../0.2/Nagi_OS_0.2_Codex_Implementation_Spec.md) §27・M27・§34.6、[受入対応表](../Nagi_OS_0.2_Linux_Acceptance_Crosswalk.md) M27、[DEC-017](DEC-017-third-party-developer-ecosystem.md)、[DEC-084](DEC-084-nagi-permission-linux-sandbox-enforcement.md)、[DEC-108](DEC-108-display-gpu-nagi-shell-oss-graphics.md)、[DEC-113](DEC-113-untrusted-content-and-prompt-injection.md)、[DEC-114](DEC-114-web-use-developer-linux-environment-and-app-compat-message.md)、[DEC-121](DEC-121-idle-lock-and-session-lifetime.md)

## 目的とユーザー体験

0.2 の純正 Terminal を、ほかの純正アプリと同じ権限の境界の内側で動く、組み込みコマンドだけの対話シェルとして提供する。利用者はキーボードで基本的なファイル操作と自分の状態の確認ができる。Terminal であることを理由に、権限は増えない。

詳しい設計は [Terminal 0.2 設計書](../architecture/terminal-0.2-design.md) にある。本 DEC は、その設計書の「決定事項」D-1〜D-8 を製品決定として記録する。

## 確定した仕様（CONFIRMED）

利用者の決定（2026-12-23）。設計書の Draft PR #1068 を確認したうえでの決定である。

1. **0.2 の必須に入れる（D-1）:** Terminal は 0.2 の必須範囲に入る。
2. **組み込みコマンドだけ（D-2）:** 0.2 の Terminal は、Terminal に組み込まれたコマンドだけを実行する。外部プログラムの起動・パイプ・AI は入れない。
3. **利用者ファイルに触れない（D-3）:** 利用者の Documents など、Terminal 専用の保存領域の外にある利用者ファイルには触れない。Files の仲介を通したアクセスも行わない。
4. **入力履歴を保存しない（D-4）:** 入力履歴は Terminal が開いている間だけメモリに持ち、保存しない。
5. **画面は NIPC v1 の経路から始める（D-5）:** 0.1 Linux 版と同じ画面経路（NIPC v1）で始める。
6. **日本語入力（D-6）:** 共通の入力経路ができてから対応する。それまでは英数字だけを受け付ける。
7. **表示名（D-7）:** 利用者に見せる表示名は「Terminal」とする。
8. **設計書のその他の案を採用（D-8）:** アプリ ID `org.nagi.terminal`、扱う受入項目（`TERM-001`・`TERM-008`・`TERM-009`・`TERM-016`）、コマンド表、削除系コマンドは `y` の入力で実行すること、スクロールバックの上限（2,000 行または 1 MiB の小さいほう）、受入試験、実装の分け方など、設計書のそのほかの案をそのまま採用する。採用したのは設計上の案であり、設計書で「推測」と書いた前提は、確かめるまで事実として扱わない。

## 例外・禁止・安全境界

- Terminal のために、既存のアプリの隔離（名前空間、専用 UID、`PR_SET_NO_NEW_PRIVS`、Landlock、seccomp など）を緩める例外を作らない。
- Terminal から管理者（Owner）操作や権限昇格の経路を作らない。
- 本 DEC は、DEC-114 の開発者モードの隔離 Linux 環境の範囲・技術・版を決めない。
- 本 DEC は実装・受入の結果ではない。`M27.05` の PASS は、設計書 §6 の受入試験を製品イメージで通したときに限る。

## 未確定・暫定案（PROVISIONAL）

設計書 §8.2 のとおり。主なものは次のとおり。

- 0.2 より後の版で、システム全体を読む診断コマンド・外部プログラム・自然言語や AI の入口をどう入れるか。
- Terminal 専用の保存領域のために Data ボリュームの保存形式（Profile 上の領域）を足してよいか。足さない場合、Terminal が開いている間だけの一時領域にするか（設計書 §2.3 と U-16。利用者の判断待ち）。
- Terminal でクリップボード（貼り付け）を受け付けるか（設計書 U-17。0.2 の設計では受け付けない）。
- 起動後の `execve`／`execveat` 拒否を、既存のアプリにも広げるか。
- Terminal の画面経路を Wayland 経路へ移す時期。
- 0.2 で扱わない `TERM-*` の 14 項目を、どの版で扱うか。

## Roadmapとの関連

- 0.2: 組み込みコマンドだけの Terminal（本 DEC）。
- 0.3 以降: 外部プログラム、自然言語・AI の入口、複数セッションなどの候補（未決定）。

## 決定履歴

| 日付 | 内容 |
|---|---|
| 2026-12-23 | 初版。利用者が D-1〜D-8 を決定 |
