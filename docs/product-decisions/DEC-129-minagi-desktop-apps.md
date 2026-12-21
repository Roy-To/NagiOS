# DEC-129 — Minagi for Windows / Minagi for Mac

**状態:** CONFIRMED（独立アプリ、共通基盤、移行と提供の方向）／PROVISIONAL（初版の範囲、公開順、ライセンス、Linux版の詳細）  
**最終合意日:** 2026-12-20  
**関連:** [DEC-057](DEC-057-growing-personal-agent-os.md)、[DEC-099](DEC-099-installer-first-setup-linux-nagi-gui.md)、[DEC-105](DEC-105-user-environment-backup-and-wayback.md)、[DEC-114](DEC-114-web-use-developer-linux-environment-and-app-compat-message.md)、[DEC-128](DEC-128-nagi-search-adaptive-retrieval.md)

## 目的とユーザー体験

今のPCでMinagiを日常的に使い、本人が望んだときに同じ相棒とMinagi OSへ移行できるようにする。第5回の移行ツールとは別に使える。

## 確定した仕様（CONFIRMED）

1. **形態** — WindowsとmacOSで、ローカルAIと継続的な個人適応を備える独立した実用アプリを提供する。
2. **名称** — Minagi for Windows、Minagi for Macを採用する。OS内のDesktop画面と区別する。
3. **機能** — ローカルモデルの追加・変更・削除、許可されたファイルの自然言語検索、PDF・Office文書・テキストの理解、複数資料の出典付き要約・文書作成、Memory・Persona・Insights・Profile、任意のCloud AI連携を重視する。クリップボード、ファイル整理、画面理解、音声、定期作業、Share、移行診断は後続候補とする。
4. **OS版との違い** — アプリ版も単独で役立つ品質を目指す。Minagi OSは純正アプリ、Workspace、権限、WaybackなどをOS全体で統合する。アプリ版の操作・復元はホストで許可され検証できた範囲に限る。
5. **継続性** — 暗号化したProfileで、名前・話し方・性格、好み、保存した会話と記憶、習慣、Memories、Persona、訂正・忘却状態、モデル設定、対応する自動化手順を引き継ぐ。移行先で認可・アプリ連携・端末固有設定・機器適合性を再確認する。
6. **操作** — 常駐は任意。Windowsのシステムトレイ、Macのメニューバー、ショートカットから簡素な入力欄を開き、長い作業は通常ウィンドウへ展開する。Homeとの一貫性を保ち、アバターは標準非表示とする。
7. **共通化** — Minagi Core（仮称）でモデル実行制御、学習・検索・文書解析、Agent・Task、Profile・Persona、設定形式と共通UI部品の再利用を目指す。GPU、ファイル、権限、通知、ウィンドウ、アプリ操作、導入処理はOS別の連携層で扱う。再利用範囲は既存コードの監査で判断する。
8. **公開時期** — OS 1.0以前の先行公開を検討する。本体開発への影響が大きい場合はアプリの範囲を絞る。
9. **OSS** — OS・共通基盤・アプリ全体のOSS化を基本候補として検討し、共通基盤の独立性を高める。
10. **Linux** — 一般的なLinuxディストリビューションも将来の提供対象に含める方向とする。

## 例外・禁止・安全境界

移行で旧権限や自動実行を復活させない。Profile・Persona・Secretの境界と明示忘却を守る。外部送信は[DEC-002](DEC-002-cloud-ai-data-sharing.md)に従う。ホスト版の動作はOS版の実機受入や既存アプリ互換性の証拠にはならない。

## Roadmapとの関連・未確定事項（PROVISIONAL）

[0.3](roadmaps/Nagi_OS_0.3_Architecture_Roadmap_Revised.md)のProfile継続性と[長期計画](roadmaps/Nagi_OS_0.5-1.0_Master_Roadmap.md)に接続する。0.2で共通化を調査、0.3で記憶関連を共通化し、試作・Preview・Betaへ進む案は暫定。対応機種・OS版、機能別の提供時期、実装技術、公開順、OSS化の最終判断・ライセンス・配布方法、Linuxの対象は未決。既存の実装着手・受入・公開条件を変更しない。

## 決定履歴

| 日付 | 内容 |
|---|---|
| 2026-12-20 | 第5回特別編の10項目を採用。先行公開・OSS化は検討方針として記録。 |
