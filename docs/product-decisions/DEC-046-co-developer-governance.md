# DEC-046 — Nagi OS共同開発者の役割と担当領域の自律性

**状態:** CONFIRMED（全体方針と担当領域の役割、双方の暫定判断と並行作業、NDP-01〜12の担当、NDP-10の開始条件、NDPの統合・登録・UI対応先・Stage 2範囲・レビュー手順、PT-01の担当）／PROVISIONAL（repo外アプリのSDK参照方式）／未決定（GitHub権限・運用設定）
**最終合意日:** 2026-12-28
**適用対象:** Nagi OSの人間による共同開発体制
**関連:** [DEC-044 — Linux移行開発の開始承認](DEC-044-linux-migration-development-authorization.md)、[製品決定の運用規則](OPERATING_RULES.md)、[共同開発者の担当案（PROVISIONAL）](../development/CO_DEVELOPER_ALLOCATION_PROPOSAL.md)、[0.3 Architecture Roadmap §16・§34](roadmaps/Nagi_OS_0.3_Architecture_Roadmap_Revised.md)、[0.4+ Multi-Agent Organization Roadmap](roadmaps/Nagi_OS_0.4+_Multi-Agent_Organization_Roadmap.md)

## 目的

創設者と共同開発者が、製品全体の責任と担当領域の自律性を保ちながらNagi OSを共同開発できるようにする。

## 確定した仕様

- **創設者:** Nagi OSの製品全体の方向性と最終判断を担う。
- **共同開発者:** 割り当てられた担当領域について、設計と実装を主体的・自由に進める。担当領域内の日常的な設計・実装判断は、都度の創設者承認を前提にしない。
- 製品全体の方向性や担当領域をまたぐ判断は創設者の最終判断に従う。関連領域への影響がある設計は、統合前に関係者間で調整する。
- 自律的な設計・実装は、既存の仕様、セキュリティ境界、workstreamの所有・接続条件、レビュー・統合手順、テスト・受入条件、および該当release Gateの範囲内で行う。

## 判断待ちで開発を止めない運用（2026-12-28、CONFIRMED）

- 開発速度を最優先に、依頼では目的、最低限の到達条件、守るべき境界を示す。共同開発者は担当内で機能の詳細、UI・UX、技術選定、設計、実装順、試験方法を決め、独自の改善や機能追加も都度の承認なしに進めてよい。双方が新しい製品構想を提案できる。
- 相手の判断が未定でも、創設者と共同開発者はそれぞれ自分の担当内で合理的な暫定案を置いて進める。共有部分は接続条件を仮定して独立部分を実装・検証する。暫定案を先に置いても相手の裁量は失われない。
- 案が異なるときは、決めた順に優先せず、統合前に目的・実測結果・安全性・互換性を比べて調整する。製品全体の方針、版の完成条件、安全・権限の原則、領域をまたぐ判断は創設者が最終決定する。
- レビューや判断を待つ間も別の作業を進める。重大な安全性・互換性の問題や既存の承認条件に関わる場合は該当部分だけ保留する。暫定判断で他の担当範囲や権限を広げたり、既存の統合・受入条件を変更したりしない。
- 仕様検討では、確定事項（CONFIRMED）、暫定案（PROVISIONAL）、共同開発者の裁量に委ねる詳細、将来検討する事項を区別する。担当者への委任が確定しても、個別の暫定案まで確定した扱いにはしない。

## 個別担当（2026-11-15 追加）

- **CONFIRMED:** Nagi Developer PlatformのNDP-01〜12（[担当案](../development/CO_DEVELOPER_ALLOCATION_PROPOSAL.md)第7節のPT-02〜06実行タスク12件）を、共同開発者（Core Developer）の担当範囲とする。PT-01は含まない（2026-12-27にPT-01も担当に追加。下記「NDPの統合と接続」）。
- **CONFIRMED:** 初回はNDP-10を先行する。作業場所・編集path・branch・PR base・host-only checkpointは[開始記録](../development/co-developer-starter-kit/START_AUTHORIZATION.md)のとおり。NDP-01は同記録の照合で完了。
- 担当範囲内のtask着手・設計・実装・作業順は、上記の自律性に従い、taskごとの創設者承認を前提にしない。PT-01・SDK・Package・UI等の既存ownerとの接続、共有path・registry、release Gateの扱いは変えない。
- 未指定: Integration Owner、workstream登録担当、push先、NDP-10以外の編集path・branch。
  - 2026-12-22追記: 下記「NDPの統合と接続（2026-12-22 追加）」で、統合・登録・接続先を確定した。

## NDPの統合と接続（2026-12-22 追加）

創設者がPR #246への回答で示した内容。

- **CONFIRMED:** mainへの統合と受入は創設者側が行う。workstreamの登録は共同開発者が行う。#105の再提出は不要。
- **CONFIRMED:** mainに入れる前のレビューは創設者が行う。DeepSeekによるレビューは待たず、今の独立レビューを続ける。
- **CONFIRMED:** UIの対応先はmainの `user/nagi-ui/src` を正とする。部品の対応表とsnapshotの更新、`status` の持ち方は共同開発者が決める。
- **CONFIRMED:** NDP-09のStage 2は、generatorが出した雛形と `samples/hello-nagi` のbuild・testまで広げてよい。外部の実アプリのbuildと、任意のコマンドの実行は対象外のまま。Stage 3（Nagi上でのinstallと起動）は、本体側の受入が済んで創設者が連絡するまで `not_run` とする。
- **CONFIRMED:** PT-01の正規入力は、#91（mergeせずに閉じた）の `tools/nagi-cli/src/porting.rs`（head `b60508b6`）が出すschema v1のreportを出発点とする。
- **PROVISIONAL:** 公開版SDKはまだない。repo内は今のpath参照のまま、repo外のアプリはこのrepositoryのGit参照を完全なcommit SHAで固定する。実際にbuildできるかは、repo外での雛形buildで確かめる。
- **CONFIRMED（2026-12-27）:** 創設者はPT-01の担当も共同開発者に依頼し、共同開発者が受けた。PT-01は共同開発者の担当範囲に入る。
- `tools/nagi-pkg` と `sdk/` は創設者側でも変更中のため、変更が必要なときは先にPRで知らせる。認証、Session、保存、署名、`user/nagi-init` は対象外。担当範囲の中の設計と進め方は、都度の確認なしで決めてよい。

## 例外・禁止・安全境界

- 本決定は、個別のworkstreamやファイルの担当、実装開始、GitHubアカウント権限、branch保護・merge権限、開発環境、clone/worktree、試験資源を新たに割り当てたり許可したりしない。
- DEC-044のLinux移行開発承認と、そこに定める個別の作業場所・担当・接続・資源・検証条件はそのまま適用する。本決定だけでLinux移行作業を新規に開始・割当しない。
- 既存のセキュリティ、コードレビュー、統合、受入、公開・配布条件と各release Gateは変更しない。共同開発者の役割を理由にこれらを迂回しない。
- Nagi OS内の0.3 Team Profileや0.4+ Multi-Agent機能を変更・有効化する決定ではない。ロードマップの順序、Activation Gate、製品機能の実装範囲も変更しない。
- 知的財産、ライセンス、収益、貢献者表記、離任時の取り扱いは本決定の対象外であり、必要な場合は別途合意する。

## 未決定事項

- 共同開発者の具体的な担当領域、workstream owner、integration owner、着手時期（NDPの統合・登録は2026-12-22に確定）。PT-02〜PT-06の案は別文書にPROVISIONALとして記録しており、個別担当・path・開始許可は未確定。
  - 2026-11-15追記: NDP-01〜12の担当とNDP-10の開始条件は確定（上記「個別担当」）。integration owner、workstream owner登録、NDP-10以外のpath・branchは未決定。
- GitHubの対象repositoryと個別アカウント権限、branch／PR／review運用、利用する開発環境・検証資源。
- 必要に応じた成果物・ライセンス等の取り決め。

## Roadmapとの関連

0.3のTeam Profileは製品内のプロフィール・共有データ境界、0.4+はNagiのAgent組織機能を扱う。これらは人間の共同開発体制とは別の対象であり、本DECによってロードマップや各Gateは変更されない。

## 決定履歴

| 日付 | 内容 |
|---|---|
| 2026-11-15 | ユーザーが確定した創設者の全体方針・最終判断と、共同開発者の担当領域における自律的な設計・実装を記録。既存権限・Gateは維持。 |
| 2026-11-15 | PT-02〜PT-06の具体的な担当案への参照を追加。割当・workstream owner・path・着手・GitHub権限はPROVISIONAL／未決定のまま。 |
| 2026-11-15 | 創設者がNDP-01の開始案を確認・承認し、NDP-01〜12を共同開発者の担当範囲として確定。初回はNDP-10。Integration Owner・登録担当・push先・GitHub権限は未決定のまま。 |
| 2026-12-22 | 創設者がPR #246で確認事項に回答。統合・受入は創設者側、workstream登録は共同開発者、UI対応先、Stage 2の範囲、PT-01の正規入力、レビュー手順を確定。repo外のSDK参照はPROVISIONAL、PT-01の担当は提案中。 |
| 2026-12-27 | 共同開発者がPT-01の担当を受け、CONFIRMEDに変更。 |
| 2026-12-28 | 担当内の独自機能追加、双方の暫定判断、統合前の調整、判断待ち中の並行作業を確定。 |

## 関連決定の参照注記（2026-11-21）

- [DEC-120](DEC-120-development-codename-and-dco.md) — 貢献はDCOで受け付け、貢献者が各コミットに `Signed-off-by:` を付けて提出する権利を表明する。著作権は貢献者に残る。
