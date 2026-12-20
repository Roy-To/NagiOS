# DEC-021 — 0.5〜1.0ロードマップ境界と段階案

> **2026-11-15 公開移管:** [DEC-050](DEC-050-public-specification-repository.md)により、この文書は非公開リポジトリから公開リポジトリ `Roy-To/NagiOS` へ移した。本文中の「Privateに保存する」「Publicへ転載しない」「非公開の開発範囲」などの記述は移管前のもので、DEC-050が優先する。

**状態:** CONFIRMED（既存の1.0一般公開品質・開発者／配布基盤目標、DEC-074のAI組み込みOS優先／階層Agent後順位、PX-11品質重視の純正アプリB＋将来Cと11/12の1.0実用化方針、PX-13のCloud AI橋渡し優先／高度IDE後順位、PX-14の移植・検証体験B＋将来保守／配布C、PX-15の正式対応範囲で日常作業を安全・安定に完結する実用OS B＋将来総合OS Cという高水準方向）／PROVISIONAL（1.0のアプリ別優先・最小機能候補、必須／任意／後続、対応端末・代表作業、具体的SDK／Provider／Package／配布、品質・性能数値・Release判定手順／日程・版別詳細）

**最終確認日:** 2026-11-25（PX-15の製品構成・評価方向と、11/12の純正アプリ最低機能B案を追加）／従前 2026-11-17（PX-11／PX-13／PX-14／PX-15を統合。既存1.0目標・Gate・版別案を維持）
**適用候補:** Nagi OS 0.5〜1.0  
**関連:** [DEC-007](DEC-007-roadmap-alignment.md)、[DEC-009](DEC-009-nagi-first-home-desktop.md)、[DEC-010](DEC-010-intent-first-adaptive-ui.md)、[DEC-011](DEC-011-task-approval-progress-ui.md)、[DEC-012](DEC-012-workspace-naming-organization.md)、[DEC-013](DEC-013-lightweight-memory-engine-benchmark.md)、[DEC-014](DEC-014-workspace-state-checkpoints.md)、[DEC-015](DEC-015-builder-role-review.md)、[DEC-016](DEC-016-builder-autonomy-risk-based-completion.md)、[DEC-017](DEC-017-third-party-developer-ecosystem.md)、[DEC-018](DEC-018-builder-isolated-edit-conditional-apply.md)、[DEC-019](DEC-019-builder-work-data-cleanup.md)、[DEC-020](DEC-020-ai-os-interaction-path.md)、[DEC-074](DEC-074-human-led-agent-organization.md)、[改訂0.3 Roadmap](roadmaps/Nagi_OS_0.3_Architecture_Roadmap_Revised.md)、[0.4+ Roadmap](roadmaps/Nagi_OS_0.4+_Multi-Agent_Organization_Roadmap.md)、[0.5〜1.0 Master Roadmap](roadmaps/Nagi_OS_0.5-1.0_Master_Roadmap.md)

## 目的と位置付け

0.4以降についてユーザーが承認した製品の方向を、0.5〜1.0の計画案へ接続する。引き継ぐ製品境界、改訂0.3 Roadmapが示す1.0の高水準目標、DEC-017が示す1.0の開発者・配布目標、版ごとの提案、未決定事項を区別する。

本DECとMaster Roadmapは、実装仕様、Release commitment、Release activation、Workstream開始許可ではない。既存の0.1 / 0.2 / 0.3 / 0.4のGate、Acceptance、Workstream ownerを変更しない。各後続版も、適用される前版のTarget Runtime acceptanceと個別のactivation判断を経る。

## 2026-11-25 製品ロードマップの再編

**CONFIRMED（高水準方針）** — 2026-11-25の明示承認を記録。0.4以降は、OSの基本品質と安全性、Personal AI、純正アプリ、アプリ横断の統合体験、公開SDKと開発者環境を並行して育てる。AIが無効でも通常GUIで日常の作業を進められることを重視する。[DEC-074](DEC-074-human-led-agent-organization.md)のAI組み込み体験と、階層型Agent Organizationを後順位の長期構想とする判断を引き継ぐ。

**CONFIRMED（計画と着手の境界）** — 公開順序と、既に許可された開発作業の開始順序を分ける。後続版の候補でも、既存承認に収まり、担当・作業範囲・依存契約が確認できれば準備を先行できる。[DEC-111](DEC-111-implementation-readiness-triage.md)に従い、着手に必要な判断は該当工程で扱う。新規Workstream、担当割当、実装・統合・有効化・公開の権限は、それぞれ既存の承認手順に従う。

**維持する条件** — [DEC-123](DEC-123-kernel-unification-and-linux-0.1.md)と0.2仕様の公開・M00・Workstream別チェックポイント、0.2のSDK基礎（M12／M21）、0.3 Personal Agentの既存受入とProfile Backup／Restore、[DEC-013](DEC-013-lightweight-memory-engine-benchmark.md)／[DEC-020](DEC-020-ai-os-interaction-path.md)の先行性能評価、0.4 Entry Gateと初期の単一Nagiによる `builder` Roleを維持する。既存の1.0一般公開品質と公開開発者環境・配布基盤の目標も引き継ぐ。

**PROVISIONAL（版別重点・横断レーン）** — [Master Roadmapの版別重点案](roadmaps/Nagi_OS_0.5-1.0_Master_Roadmap.md#版別の重点案)に0.1〜1.0の名称・重点、横断レーン、独立したHost準備候補を記す。候補の個別採否、提供版、0.8の有無、受入数値・日程は未確定。後掲の暫定表は旧案の履歴で、Phase D–Fの0.5〜0.7への配置や旧0.8の組織・複数端末の想定と今回の重点案が競合する場合は、新しい案を今後の検討に用いる。Phase D–F自体は後順位の候補として保持する。

**REVIEW NOTE（別件の記録状況）** — 純正アプリの追加8＋5領域の個別採用と、自社運営サーバーに関する制約は、別件としてWorkへの反映依頼が言及されている。対応する独立の公開台帳記録・PRは確認できていない。既存のPX-11、[DEC-061](DEC-061-first-party-pdf-reader-editor.md)・[DEC-062](DEC-062-first-party-utilities.md)と、[PX-15 PR #254](https://github.com/Roy-To/NagiOS/pull/254)の1.0で後続に回せる範囲は、それぞれの記載範囲で参照する。個別採用や製品全体のサーバー方針は、別件の記録を照合して扱う。

## 確認済みの製品方針と境界

### 2026-11-16 確認：当面のAI組み込みOS体験を優先

[DEC-074](DEC-074-human-led-agent-organization.md)の後続確認により、当面はAIがOS標準機能として自然に働くAI組み込み体験型OSの確立を優先する。階層型Agent Organizationは非優先の長期ビジョンとして保持する。以下のPhase・版別配置は候補のままであり、組織の拡大を短期の優先項目や1.0の必須要件へ昇格させない。具体的な提供版、階層数、実装順序はPROVISIONAL。既存0.3／0.4 Gateと初期の単一Nagiによるbuilder Role方式は変更しない。

### 2026-11-17 — PX-13アプリ制作環境の後期優先とCloud AI橋渡し

[DEC-071](DEC-071-nagi-native-app-creation-experience.md)にPX-13のB（対話しながら設計・修正・試用する共同制作）＋将来C（許可されたMemory等を踏まえ後日継続改良する高度共同制作）の**高水準製品方向**を記録した。一方、すでに一般のCloud開発AI／既存IDEで自然言語による開発が可能なことを踏まえ、**Nagi単体で完結する高度な統合開発環境の早期完成は優先しない**。ローカルLLMがNagi公開SDK／API・移植診断の情報をCloud AI／既存IDE・人間へ安全に橋渡しし、他OSアプリをNagi Nativeへ移植する支援を、当面の開発者体験の優先方向とする（[DEC-045](DEC-045-nagi-porting-toolkit.md)、[DEC-017](DEC-017-third-party-developer-ecosystem.md)）。

**CONFIRMED（順序の高水準方針）:** OS基本動作・日常AI体験を優先し、高度な統合アプリ制作環境は**1.0計画の最終盤を見据える低優先の長期項目**とする。**1.0での具体的な完成・搭載を約束せず、1.0正式公開の新しいGate／必須条件にしない**。一方で、DEC-017の**1.0までの公開SDK／開発者環境・アプリ配布基盤という既存CONFIRMEDの高水準目標は維持**し、PT-01のhost-only診断等の既存許可済み準備を止めない。

**安全・未決:** Cloud AIによるコード／Context生成・交換はDEC-002のProvider／Purpose・Resource・機密分類等の事前許可と現行Policyに従い、ローカルLLMがCloud送信の権限を持つわけではない。外部AI利用の既定設定、Connector／技術・具体の対象モデル、開発支援の段階・性能／対応OS範囲、実装者と提供版・時期はPROVISIONAL。既存の0.1〜0.4 Gate・Workstream／Action Scope・試用／正式導入の別承認を維持する。

### 2026-11-17 — PX-14「開発・移植・配布」体験の品質重視B＋将来C

[DEC-017](DEC-017-third-party-developer-ecosystem.md)に、PX-14の**B案：既存IDE／公開SDKと、許可されたCloud AIの任意の橋渡し・移植診断・Build／Test／Package／Target受入を一連の分かりやすい開発者体験としてつなぐ**ことを高水準CONFIRMEDで記録した。将来**C案：SDK・依存互換性の影響評価、継続保守、更新Package／配布準備をより広く支援する環境**へ発展する。Storeを唯一の配布経路とせず、開発・移植の自動成功を約束しない。

**既存CONFIRMEDを維持:** Nagi Native Apps専用、Rust SDK中心・必要境界の安定C ABI、Level 0〜3、Windows／Linux重点・将来Android／Apple系後順位、PT-01〜06の非AI検証とCloud AI／Local LLMの任意選択。PX-13で高度統合型の初心者向け専用制作環境を後順位とした方針に矛盾させず、**1.0までの公開開発者環境・アプリ配布基盤という独立した高水準目標は維持**する。HostとTargetの合否を別にし、Cloud送信とPackage署名・導入・公開の別許可を緩めない。

**PROVISIONAL／OPEN:** 初期重点言語ごとの対応範囲・Framework・GUI部品／SDK ABI・CLI、Cloud Provider・Bridge実装、Package／署名／審査／Store等の配布具体方式、実測性能・品質・Acceptance・特定Version／納期。0.5〜1.0 Master Roadmapの版別計画はPROVISIONALのままで、0.2 M12／M21と0.3／0.4 Gate・Workstream開始条件を変更しない。

**2026-11-25追記:** [DEC-017の2026-11-25追加合意](DEC-017-third-party-developer-ecosystem.md#2026-11-25-追加合意--公開sdk統合支援外部配布) で初期Rust／C／C++重点、開発者向け資料と統合支援、専用配布サーバーを前提にしない正規Package配布・初期カタログ型Storeの方向を確定。1.0の公開開発者環境・配布基盤という目標を維持し、個別機能の必須範囲・提供版・判定基準は引き続きPROVISIONAL。

### 2026-11-05 確定：初期`builder`実行方式C

初期0.4ではNagi一体が`builder` Roleへ切り替えて開発Taskを実行する（DEC-015）。Task・作業領域・Permission scope・証拠を区別し、旧「Nagi＋Builder独立二体」を初回必須とする案は採用しない。将来は独立専門Agentにも同じRoleを割り当て可能にする。以下の旧二体構成・配置未確定と記載した箇所は、この確定を優先して読む。既存Release Gateは変更しない。

### ReleaseとAgent Team

- **0.3から0.4への境界:** 0.3 Personal AgentのAcceptance後に、0.4を別途有効化する。0.4+ Roadmapは後続のTeam構想と各Phaseの案を示すが、将来Phaseの版割当てや実装開始を確定しない。
- **初回0.4確定方式（DEC-015／DEC-024）:** Nagi一体が`builder` Roleを切り替えて、分離されたTask・作業領域・権限Scopeで開発作業を実行する方式C。別の専門Agentは将来の候補とし、旧二体必須案は置き換える。Research / Review / Verifierも後続Phaseの候補。
- **Nagiが実行する`builder` Roleの作業動作要件（DEC-016）:** 承認されたTask / Workspace / Resource / Action scope内で調査、修正、Build / Test、必要な再修正を行える。Git commit / pushは既定権限に含めない。通常の検証済み作業はNagiが完了判定でき、重要変更、検証失敗・不能、Scope外などはユーザー確認へ回す。risk threshold等の実装詳細は未確定。
- **隔離編集（DEC-018）:** Nagiの`builder` Roleは原本を保護した隔離領域で作業する。Nagiは差分、検証証拠、承認Scope、現在のPermission、対象Resourceの現行revision / 競合状態、原本内容の復旧可能な保護を確認する。通常・Scope内・検証済み・非競合で保護に成功した変更だけを、実行時に再認可されるPublic Action経由で条件付き反映できる。不確実・高リスク・失敗・競合・保護失敗等はユーザー確認へ回す。Git commit / push / production反映は別許可。
- **作業データ整理（DEC-019）:** Task専用の一時データは、安全な反映・検証の後、必要な差分、証拠、Activity、復旧情報が保持されたことを確認した場合に限り整理できる。失敗、部分成功、確認待ち、停止・中断、状態不明、共有中または保護対象のデータは保持する。所有者、使用中か、参照関係、Permission、保持Policyが不明なら整理を保留する。保持期間・容量上限は未確定。
- **Nagiをユーザー窓口とする:** Agentが増えても、対話、承認、進捗、成果報告の一貫した窓口はNagiとする。RoleやModelは権限を与えない。成果はAgentの成功申告だけでなく、再現可能な証拠に照らして判断する。
- **DEC-074 — 人間が管理する階層型AI組織:** 長期的には、ユーザー1人が唯一の人間Managerとなり、複数の統括AIと各統括AI配下の専門Worker Agentが協働する組織を目指す。必要な規模・階層は利用可能な端末資源に応じて将来拡張できる方向を確認する。Nagiを一貫したユーザー窓口とする既存決定および初期0.4の単一Nagi builder Role方式を維持する。NagiとSupervisorの関係、組織構造・実行方式・適用版は未確定であり、本DECは版割当、独立Agent、並列実行、Permissionの変更を決めない。

### 既存製品体験（DEC-009〜014）

- Nagi Homeを標準の対話画面とし、Nagi Desktopで通常のGUIを利用できる。両者やWorkspaceを切り替えても状態を保ち、「前回の続き」や復元だけで中断Taskを再開・再実行しない（DEC-009）。
- Intent-first UIを保つ。新Workspaceには目的に合う複数画面配置を用意できるが、既存Workspace、固定ウィンドウ、手動配置を勝手に大きく変えない（DEC-010）。
- 承認は会話カードと展開確認の組合せを基本とし、重大操作には明示的な画面確認を要する。Risk thresholdと進捗UIの詳細は未確定（DEC-011）。
- Workspaceの命名・順序をユーザーが制御する。Nagiは理由付きの候補と代替候補を示せるが、復元対象はユーザーが選ぶ。古さや利用頻度によるWorkspaceの自動削除、Taskの自動再開を行わない（DEC-012）。
- Workspace状態は重要な変更時と定期補助で保存する。名前付きcheckpoint、通常autosave、復元前保護状態を区別し、許可されたmetadataでWorkspace横断検索と復元previewを行う。既定の復元先は新Workspace。元Workspaceへ戻す場合は先にその状態を保護し、Workspaceごとの直近保護状態と、期間未確定の複数世代を保つ。Workspace本体、名前付きcheckpoint、直近保護状態は自動削除しない。ユーザーが復元先を選び、Permission / Privacyと手動配置を尊重する。ファイル本文の無断検索・巻戻しやTask再実行は行わない（DEC-014）。保存間隔、世代数、期間、容量、UI、実装Versionは未確定。

### Memory、開発者環境、AIとOSの境界

- **Hardware-Adaptive Memory Engine（DEC-013）:** 正式runtime実装は既存の0.3 Implementation Specificationとactivation gate内に置く。0.1 host-only benchmark準備や0.2 Forward CompatibilityはTarget Runtime acceptanceではない。ユーザー所有のmodel-independent Canonical Memoryを維持し、hardware依存の検索index、cache、Context adapter等の派生物だけを再生成できるようにする。端末間の移行でMemoryの再学習を要求しない。profile名、方式、切替条件、閾値、実測性能は未確定であり、0.3実装を0.5へ移さない。
- **開発者環境・配布（DEC-017）:** 0.1 host-side準備、0.2の既存Platform Foundation、0.3のPublic Action統合という各既存仕様・Gateを維持し、公開開発者環境とアプリ配布基盤を1.0の製品目標とする。AI codingに適した開発体験は方針として確認済み。portableなRust / C / C++アプリの移植可能性を理解し、再利用しやすくすることも製品目標だが、個々のアプリが変更なく動く保証ではない。機械可読API定義の具体形式、CLI、sandbox、verification、toolchain、署名、Storeカタログの運用、公開範囲、Acceptanceは未確定。Storeは唯一の配布経路ではない。
- **AIとOSの操作経路（DEC-020）:** 標準では小さく構造化された初期Contextから始め、必要に応じてResource参照を通じて詳細を段階取得する。取得のたびにPermission / Policy、情報分類・由来、owner、scope、Resource / revisionを再検証し、不明・競合・不一致なら取得しない。参照やLLMからの追加要求は権限を広げない。全ファイル・全ログ・raw screen dump・全Memoryの一括投入を標準にしない一方、DEC-002の許可済みCloud共有（非機密Memoryを含む）と、Scope内で広いContextを必要とする明示承認済みTaskを維持する。契約上公開されたEventを受け、状態変更には型付きPublic Action / Service APIと既存IPC / Providerを用いる。Event-drivenを既定とし、決定論的な仕事は通常Serviceで扱い、LLMは推論が必要な箇所で使う。Event検出だけでLLM推論、通知・画面割込み、Action実行を許可しない。人間向けGUIを維持し、スクリーンショット認識と座標クリックをNagi native操作の基本経路にしない。資源効率は測定する設計目標であり、削減効果や性能は実証・保証されていない。Context / Event schema、budget、取得条件、購読・集約、scheduler、legacy-app fallback、数値評価、Release割当ては未確定。

これらの製品方針は将来Versionを自動的に割り当てず、別のAction権限やRelease gateを与えない。

### 2026-11-17 — PX-11：品質重視の純正アプリ構成B＋将来の総合純正環境C

**CONFIRMED — B案を基本とする高水準の標準搭載方針:** Nagi OSを導入した利用者が、**日常の主要な作業をNagiの純正アプリと通常のGUIで無理なく最後まで進められることを優先**する。OS基本体験を支えるアプリに加えて、文書・表計算・プレゼン、PDFの基本操作、日常の軽量ユーティリティ等の実用性を重視し、外部Provider連携や未成熟な機能を含むものは**標準搭載・任意導入・後続提供の区分を品質と成熟度に照らして個別に判断**する。搭載アプリ数や高度機能の網羅よりも、対応すると表明する日常の代表作業が安全・安定して完結することを優先する。**これは1.0の個別アプリ必須リストを確定するものではない。**

**CONFIRMED — 将来C案の発展方向:** Bの実用性と品質を守りながら、Mail、Calendar、Automations、Studio、People、Devices、Store、Models等も含む既存の純正ソフトウェア構想を土台に、より広い仕事・日常操作が純正環境で完結する**総合的な純正ソフトウェア環境**へ段階的に発展させる。PDFの高度編集やメディア管理の充実などは既存DECの段階的拡張・検討方針に従い、**将来Cを1.0に全面搭載する要件や提供保証とはしない**。

**既存CONFIRMEDを維持:**
- [純正ソフトウェア実装仕様](../NAGI_FIRST_PARTY_SOFTWARE_IMPLEMENTATION_SPEC.md)のPhase 1（Home／Albert／Files／Notes／Terminal／Activity／Wayback／Search）、Phase 2（Writer／Sheets／Slides／Mail／Calendar／Automations）、Phase 3（Studio／People／Devices／Store／Models）と、PC／Desktop first、公開Resource／Action API、同じPermission／Capability／Policy契約を維持する。各Phaseは既存の実装整理であり、すべてを1.0に標準搭載すると確約した分類ではない。
- [DEC-061](DEC-061-first-party-pdf-reader-editor.md)の純正PDF Reader／Editor採用、AIに依存しない閲覧・検索・ページ操作・注釈・印刷・フォーム入力を先行し、高度編集・OCR・墨消し・署名関連を段階的に扱う既存方針を維持する。高度機能・Acrobat完全互換を1.0必須にしない。
- [DEC-062](DEC-062-first-party-utilities.md)の4分野（画像ビューア／簡易編集、スクリーンショット／文書スキャン、ZIP等の圧縮／解凍、動画／音楽再生）すべての純正採用を維持する。独立したアプリ数／統合形態やOCRの採用を本決定で確定しない。
- [DEC-063](DEC-063-phone-contacts-messaging.md)の電話／連絡先／SMS等の将来採用とDevice Capability・現行認可の境界も保持する。採用済み機能を今回の判断で撤回したり、全機器・1.0への通話／SMS搭載保証へ拡張したりしない。
- **基本操作はAI非必須**とし、AIが無効・不在・利用不能でも対応済みのGUI／キーボード／マウス操作が機能する。純正だから秘密APIや追加Permissionを得ることはない。Offlineと現在のTask Scope、Resource／Revision、PrivacyとCloud AI別許可、結果不明・部分失敗の表示を含む共通境界を守る。
- [DEC-017](DEC-017-third-party-developer-ecosystem.md)と本DECの「**1.0までに公開開発者環境とアプリ配布基盤を整える**」という確定高水準目標を維持する。ただしStoreアプリを唯一の配布手段・1.0の個別必須アプリとみなさず、既存一般公開品質目標とRelease／Activation／Acceptance／Workstream Gateを変更しない。

**PROVISIONAL／OPEN — 今回確定しない範囲:**
- 各アプリ／機能の**1.0必須／任意／後続**の確定リスト、標準同梱／選択導入／後続提供の具体的な区分と順序、最小機能・必要な代表作業フロー。
- 対応する文書・PDF・画像・圧縮・音声／動画形式とCodec、品質・互換性・セキュリティ／アクセシビリティ受入・性能の具体的な測定値・合格基準。
- 個別アプリの名称・統合／分離・パッケージ／搭載・配布形態、対応端末・機器・技術・依存OSS／ライセンス、対象Version・スケジュール・実装順序とTarget RuntimeでのAcceptance証拠。
- 特にMail・Calendar・Automations・Phase 3各機能、PDF高度編集、ユーティリティ詳細を1.0の必須要件へ昇格する判断。これは別途のPX-15・実装仕様とRelease判断で決定する。

### 2026-11-25 純正アプリの最低機能 B案（11/12）

**CONFIRMED（1.0の製品方針）** — ユーザーの明示承認により、PX-11／PX-15の品質優先Bを具体化する。日常・業務に必要な純正アプリを実用化し、正式対応範囲で代表的な作業を安全・安定に完結・継続できることを重視する。追加アプリも可能な限り並行して整備し、幅広い純正環境Cへ段階的に発展させる。追加アプリの遅れだけで1.0の公開を無期限に延期しない。並行作業は既存の着手承認・担当・依存契約の範囲で進める。

**CONFIRMED（基本操作と連携）** — 基本GUIはAIが無効・不在でもキーボードやマウス等で利用でき、ローカル作業はオフラインで続けられる設計を優先する。Web閲覧やメール送受信などの外部サービス操作は、接続・現行の認可と対応Providerに従う。純正と第三者は同じ正規公開Resource／Action APIとPermission／Capability／Policyを使う（[DEC-017](DEC-017-third-party-developer-ecosystem.md)）。機能数よりアプリ間連携、安定性、前景操作の応答性を優先する。

**PROVISIONAL（1.0計画用の優先候補と最小機能案）** — 以下は作業の入口から結果までを検討するための候補。各項目の必須Gate、同梱／任意導入／後続、独立アプリ化、機能深度、対応形式・Provider・機器、技術、性能値、受入、提供版と順序は個別判断に委ねる。既存の採用方針・公開契約と、各候補の1.0への割当てを区別する。

#### OS基本操作の優先候補

| 候補 | 最小機能案（PROVISIONAL） |
|---|---|
| Home | アプリ起動、開いている作業・最近の項目への移動、Project／Workspaceへの入口。 |
| Files | フォルダー移動、ファイル表示・検索・作成・名前変更・コピー・移動・削除、対応するゴミ箱からの復元。 |
| Search | 権限のあるファイル・アプリ・作業項目を名称や対応する内容から横断検索し、結果を開く。 |
| Settings | システム・表示・入力・ネットワークの基本設定、アプリ権限とプライバシー設定。 |
| Terminal | 通常のシェル操作、コマンド実行と入出力、終了状態の確認。 |
| Activity | 操作・変更の履歴、対象・結果の確認、対応する復元への入口。 |
| Input | キーボード・ポインター入力、英語・日本語の切替とIMEによる入力・変換。OS共通の入力基盤として検討。 |

#### 日常・業務の優先候補

| 候補 | 最小機能案（PROVISIONAL） |
|---|---|
| Albert | Web閲覧、タブ・履歴・ブックマーク、ダウンロード、参照したページの出典付き共有。 |
| Writer | 文書の作成・編集・保存、基本書式・スタイル・表・画像、印刷とPDF出力。 |
| Sheets | 表の作成・編集・保存、基本数式・集計、並べ替え・フィルター、グラフと表データの入出力。 |
| Slides | スライドの作成・編集・保存、基本テーマ・レイアウト、テキスト・画像・表／グラフ、発表とPDF出力。 |
| Notes | ノートの作成・編集・保存・検索、リンクや出典、Projectに関連するメモの整理。 |
| Calendar | 日・週・月の表示、予定の作成・編集・削除、繰り返し、通知。 |
| Mail | 対応アカウントで受信・閲覧・検索、下書き・返信・添付と認可済みの送信。オフライン時は取得済みメールや下書きを扱い、送信状態を表示する。 |
| PDF | 表示・検索・ページ操作・注釈・印刷・フォーム入力。[DEC-061](DEC-061-first-party-pdf-reader-editor.md)に沿って基本機能を先行する。 |

Writer／Sheets／Slidesの標準保存形式とOffice形式の入出力方針は[DEC-126](DEC-126-office-native-format-and-interchange.md)に従う。既に決めたNative形式を標準とする方針とOffice形式の交換方針を引き継ぎ、個々の形式への1.0での対応深度・忠実度は個別に判断する。

#### Nagi独自の機能・管理画面の優先候補

| 候補 | 最小機能案（PROVISIONAL） |
|---|---|
| Project | 関連ファイル・資料・作業をひとまとめにし、元資料への参照をたどる。 |
| Workspace | 作業状態を保存・検索し、利用者が選んで再開する。 |
| Wayback | 対応する変更履歴を確認し、復元可能な範囲で状態を戻す。 |
| Memory | 許可された学習、記憶の検索・訂正・忘却。 |
| Persona | 利用文脈の確認と切替、Secretの利用。 |
| Secret | 学習・記録に関する既存のSecret境界に沿った状態表示と切替。 |
| Insights | Nagiの学習内容や提案の根拠の確認。 |
| Backup | 差分保存、復元、Profile移行。 |
| Automations | トリガー・条件・許可済みの操作を設定し、実行結果を確認する。 |
| Smart Paste | 出典・分類を保持し、文書・表・スライド等の間で意味のあるデータを渡す。 |
| Models | AIモデルの管理・選択・交換。 |
| Task Center | AI作業の進捗・承認・停止・結果の確認。 |

HomeやSettingsに統合する形も候補とする。Refreshは[DEC-013](DEC-013-lightweight-memory-engine-benchmark.md)に従う条件付き構想として扱う。長期利用時の容量・応答性・品質への効果や安全性の検証を経て採否を判断する。

#### 可能な限り並行して整備する追加候補

| 候補 | 最小機能案（PROVISIONAL） |
|---|---|
| Canvas | 図形・テキスト・画像の配置と簡単な図の作成・保存。 |
| Forms | 入力フォームの作成、回答の収集・一覧化。 |
| Database | レコードの登録・編集・検索、テーブルや簡単なビュー。 |
| Translate | テキストの翻訳、入力と結果の確認・コピー。 |
| Text | プレーンテキストの作成・編集・検索・保存。 |
| Calculator | 四則演算と計算結果のコピー。 |
| Clock | 時計・タイマー・アラーム・ストップウォッチ。 |
| Dictionary | 語句検索と語義の表示。 |
| Reminders | 項目・期限の登録、通知、完了管理。 |
| Preview | 対応ファイルを開いて内容を素早く確認する。 |
| Recorder | 音声の録音・停止、保存・再生。 |
| Passwords | 認証情報の保護された保存・検索・管理。 |
| Photos | 画像の閲覧・整理、回転・トリミング等の簡易編集。 |
| Player | 対応する音声・動画の再生、一時停止・シーク。 |
| Capture | スクリーンショット、対応機器での文書スキャンと保存。 |
| Archive | 対応アーカイブの内容確認、圧縮・解凍。 |
| People | 連絡先の登録・編集・検索、許可されたMail／Calendarとの参照連携。 |
| Devices | 対応端末の一覧・接続状態・信頼設定の確認と管理。 |
| Store | アプリの検索・詳細確認と配布元への案内。初期カタログ型と正規Package検証は[DEC-017](DEC-017-third-party-developer-ecosystem.md)に従う。 |

Photos／Player／Capture／Archiveは[DEC-062](DEC-062-first-party-utilities.md)の4分野の採用方針を継承する。Peopleの連絡先は[DEC-063](DEC-063-phone-contacts-messaging.md)の共通モデルに沿って検討する。

#### 後続に回せる領域

PX-15に沿い、電話・SMS、本格的なモバイル対応、自社運営のクラウドストレージ／地図サービス、高度な画像・動画編集、階層型Agent組織、高度なAI統合IDEは後続候補とする。電話・SMS等の既存採用方針とDevice Capability・現行認可はDEC-063に従う。個別の採否、時期、提供範囲は各DECで扱う。

#### アプリ間連携の作業例（PROVISIONAL）

Albertで調べた資料と出典をNotesで整理し、Sheetsで集計・可視化して、Writerの報告書とSlidesの発表資料に参照付きで反映する。Project／Workspaceは資料・出典・変更履歴・作業状態の関連を保ち、後日の再開を支える。元データが変わったときは更新候補を示し、反映は[DEC-025](DEC-025-cross-app-data-reference-and-updates.md)に従って現在のPermission・Revision・既存Task Scopeを確認する。

[純正ソフトウェア実装仕様](../NAGI_FIRST_PARTY_SOFTWARE_IMPLEMENTATION_SPEC.md)のPhase 1〜3と、[0.2仕様 §27](../Nagi_OS_0.2_Codex_Implementation_Spec.md#27-first-party-software-target-for-02)の対象区分を適用する。[DEC-123](DEC-123-kernel-unification-and-linux-0.1.md)を含む既存0.1／0.2／0.3／0.4のRelease／Activation／Acceptance Gate、実装着手・統合の権限、担当・Workstreamの範囲は従来どおりとする。

### 2026-11-17 — PX-15：日常の主要作業を完結できる実用OS Bと将来の総合OS C

**CONFIRMED — 1.0の高水準到達方針はB案を基本とする。** Nagi OS 1.0は、**正式にサポートすると明示したPC／Target環境および機能の範囲**で、利用者が代表的な日常作業を**OS基本操作・利用可能な純正／第三者アプリ・Nagiの許可されたAI支援と通常GUIを通じて、開始から結果確認まで安全・安定して完了し、後日も継続利用できる実用OS**として、一般公開にふさわしい品質を備えることを目指す。対応すると宣言した作業においてAIが必須でない操作は、Model・Agent・ネットワークが不在／不調でも通常GUI・キーボード等で続けられる。これは**完成判定の製品方向**であって、具体的な個別機能や数値を確定した新Release Gateではない。

1.0の品質は**搭載機能数よりも、宣言した対応範囲の実際の完遂・安全性・安定性・復旧可能性と検証証拠**を重視する。1.0仕様化で扱う**評価領域の高水準方向**には、インストール／起動／ログイン／基本操作／更新・復旧、AIに許可されたTaskと進捗・承認・停止／結果表示、Profile／MemoryとWorkspace継続、Permission／Privacyとオフライン時の通常操作、対応する代表的アプリ作業、開発者向け公開SDK／正規Package検証・配布基盤、対応Target上の再現試験と応答性・Resource消費の測定を含めて考える。これらは**個別シナリオ・合格数値・必須機能一覧・公開判定手順を採用済みとする列挙ではない**。最終的な1.0仕様と正式Release判断では、利用可能な機器、対応／非対応の範囲、確認済みの事実、既知の制限と不確実性を明示する。

**CONFIRMED — 将来C案の高水準発展方向:** 1.0の実用性・品質を維持しながら、正式対応するハードウェア／周辺機器、純正・第三者アプリ、利用形態・機器間連携、開発・移植環境等の範囲を**一般利用者に向けて段階的に広げる総合OS**へ発展させる。これは1.0で全端末・全アプリ・全機能、階層型Agent組織、初心者向け完全統合IDE、全既存アプリの無変更実行を必須とする判断ではない。既存の将来採用済み機能を取り消したり、個々の1.0対象から排除する決定でもない。

**維持する既存のCONFIRMED／安全境界:**

- [改訂0.3 Roadmap](roadmaps/Nagi_OS_0.3_Architecture_Roadmap_Revised.md)と本DECが掲げる**一般公開可能な品質・安定性・Security・互換性・Developer experience**の1.0目標、および[DEC-017](DEC-017-third-party-developer-ecosystem.md)の**1.0公開開発者環境・アプリ配布基盤**という別の高水準目標を維持する。Storeを唯一の配布経路とはせず、SDK／移植支援や全アプリ同梱の詳細は別決定のままとする。
- [DEC-074](DEC-074-human-led-agent-organization.md)の**AIがOSの標準体験として自然に働くことを優先**し、階層型Supervisor／Worker組織は非優先の長期ビジョンという境界を維持する。初期0.4の単一Nagi `builder` Role等を変更しない。
- 既存DEC-009〜014、[DEC-020](DEC-020-ai-os-interaction-path.md)、[DEC-097](DEC-097-accessibility-foundation-and-ai-native-long-term-direction.md)の通常GUI・AI不在時操作、正規Public ActionとOS Permission／Policy、Profile／Memory所有・分類、Workspace状態保存／ユーザー選択による復元・Taskの無断再開禁止、通常a11y基盤の先行方針を維持する。Cloud送信は別認可、失敗・部分結果・不明を成功と偽らない。
- **正式対応Targetでの客観的なAcceptanceとHost-only試験は分離**する。ビルド・文書・QEMU／host試験だけで、未確認のLinux／実機や周辺機器を正式対応・1.0 PASSと主張しない。既存の0.1〜0.4と各後続版のRelease／Activation／Acceptance Gate、Workstream／Owner・依存条件、Resourceの安全・署名・Backup／Recovery規則を一切緩めたり追加解除したりしない。
- 既存PXとFoundationの製品決定は独立の正本DECを持つ。本PX-15を**PX-01〜14の全詳細確定・将来機能一括完成という新しい開発停止条件**にしない。

**PROVISIONAL／OPEN — 今回確定しない1.0の具体範囲:** 正式対応PC・機器・CPU／RAM等のHardware profile、周辺機器・言語／Locale・ネットワーク・Offlineの対応範囲、代表的な作業シナリオと操作ごとの受入、純正アプリの1.0必須／任意／後続の個別リスト・最小機能・対応形式、対応第三者アプリ／SDK機能、性能・品質・Security・a11yの定量的な測定閾値と許容不具合、試験母集団／実機試験マトリクス、配布・Support policy、公開判定責任／手順・公開日程。これらは測定と別途の1.0 Implementation／Release Decisionで定める。既存Master Roadmapの候補一覧・版別マップやレビュー提案を自動で必須条件へ昇格させない。

### 2026-11-25 — PX-15追加合意：1.0の製品構成と完成度評価

**CONFIRMED（計画方向）:** 1.0は、一般利用者が日常的に使える実用OSと、第三者開発者が参加できる開かれたプラットフォームを目指す。以下の6領域を重視する。

1. OSとしての完成度（導入、起動、通常GUI、更新、安定性、対応周辺機器）
2. 成長するPersonal AI（Memory、Persona、Secret、AI Task、効果検証を条件とするRefresh構想）
3. 純正アプリによる日常・業務の実用性
4. Nagi固有の統合体験（Smart Paste、Project、Workspace等）
5. 安全性・信頼性（Permission、Wayback、Backup、暗号化、Privacy、復旧）
6. 開かれた開発者環境（公開SDK、Porting Toolkit、builderによる基本支援、正規アプリ導入・配布）

純正アプリを可能な限り1.0までに充実させるが、個別の追加アプリの遅れだけでOS全体の公開を無期限に遅らせない。宣言する対応範囲の実用性、安全性、安定性、復旧・継続と実機での証拠を優先する。

**PROVISIONAL（合意した計画方向を具体化する優先候補。固定Release Gateではない）:** アプリ別の優先・最小機能候補は[同日の11/12追記](#2026-11-25-純正アプリの最低機能-b案1112)を参照する。

| 区分 | 候補 |
|---|---|
| OS基本・必須候補 | Files、Search、Settings、Terminal、Activity、Input |
| 日常・業務・必須候補 | Albert、Writer、Sheets、Slides、Notes、Calendar、Mail、PDF |
| Nagi独自機能・必須候補 | Project、Workspace、Wayback、Memory、Persona（Secret境界を含む）、Backup、Refresh、Automations、Smart Paste |
| 1.0搭載目標 | Canvas、Forms、Translate、Text、Database、Calculator、Clock、Dictionary、Reminders、Preview、Recorder、Passwords |
| メディア・1.0搭載目標 | Photos、Player、Capture、Archive |
| 開発者環境 | 公開SDK、正規Package導入・配布基盤、Porting Toolkit、builder基本支援 |

名称・独立アプリ化・個別最小機能・互換形式・搭載区分の最終確定は各DECと実装証拠に従う。Refreshは効果測定と安全性を条件とする構想であり、この表で無条件の実装・必須化を確定しない。Persona／Secret、Backup、Smart Paste、Memory／Refresh、PX-14の追加合意については並行する個別DEC更新（PR #249〜253等）と統合時に整合を確認する。

**CONFIRMED（後続に回せる範囲）:** 電話・SMS、スマートフォン／タブレットへの本格展開、自社運営サーバーを必要とするクラウドストレージ／地図サービス、オンラインNagiアカウント・インターネット経由の同期、大規模な階層型Agent、高度統合開発環境、Python・Java等の追加言語への公式対応は1.0の必須条件としない。追加言語の具体的なSDK、runtime、対応時期はPROVISIONAL。DEC-017のRust／C／C++重点と公開API、第三者によるbindingを妨げない方向を維持する。ユーザー管理の機器、LAN、別途許可した外部Providerの既存方針は変更しない。将来の対応を排除するものではない。

**PROVISIONAL（代表E2E評価シナリオ）:**

- Albert・Notes・Writer・Smart PasteによるWeb調査から報告書作成、出典保持。
- Sheets・Slidesによる集計から資料作成、元データの変更検知・更新提案。
- 正規Public Actionによる日常Task、承認・取消・失敗／結果不明時の扱い。
- 長期Memory・Persona・Secret・Refresh候補の評価。長期使用時の容量・応答性、意図しない記憶の露出防止、忘却・保護の維持を確認。
- Wayback・Activityによる対応範囲の誤操作復元。外部作用は別境界。
- Backup／Profile移行による復旧、現行Permission・忘却状態・Secret制限の維持。
- オフラインでの通常アプリ操作と利用可能なローカルAIのfallback。
- 公開SDKを用いた第三者アプリの開発・検証・Package導入。
- OS更新失敗時のSystem Recovery。

実機対応の判断はDEC-102／103、性能の仮目標と測定方法の決定はDEC-116に従う。既存のx86-64 UEFI PC・RAM 8GB・ストレージ64GB（推奨RAM 16GB）の案、ThinkPad X13 Yoga Gen1クラスの性能基準端末、QEMU 8GB／4vCPUの先行測定、既存の性能仮目標値を変更しない。Raspberry Pi等の正式対応は機種別実機検証後に判断する。仮目標を性能保証や達成済みの実績としない。

0.1 Linux Developer Preview、0.2 Platform Foundation、0.3 Personal Agent、0.4〜0.8のエコシステム拡充候補、0.9の安定化、1.0一般公開は計画上の概略。個別版の割当て、0.8の有無、最終合格値、対応機器、公開日程は未確定。DEC-123を含む既存Release／Activation／Acceptance Gate、Workstream owner、実装開始権限、Permission／Privacy、署名・検証を変更しない。


## 暫定の0.5〜1.0版別案

**履歴（2026-11-25）** — 旧版別案を以下に保存する。現行の検討には[2026-11-25再編](#2026-11-25-製品ロードマップの再編)を用いる。

以下のVersion配置、順序、各版のscopeと0.8の設置は **PROVISIONAL**。改訂0.3 Roadmapがすでに示す「1.0の一般公開可能な品質・安定性・セキュリティ・互換性・開発者体験」という高水準目標を既存のRoadmap基準として保つ。DEC-017で確認済みの公開開発者環境・アプリ配布基盤の目標も維持する。測定可能な品質基準・具体的な実現範囲・Acceptanceは未確定とする。0.4+ Roadmapが示すPhase D–F等を計画上の候補として配置する。

| Version | 暫定案 | 依存・状態 |
|---|---|---|
| **0.5** | Phase Dを置く候補。Research / Review / Verifyを追加し、Worker成果を決定論的証拠と照合する構造化Reportを扱う。成功の自己申告だけではAcceptanceせず、競合時に新しいUser dataを上書きしない。DEC-018の隔離編集・現行Permission / Resource revision確認・原本保護・条件付きPublic Action適用と、DEC-019の完了後整理・必要な差分／証拠／Activity／復旧情報の保持、未完了・不明な作業データの保持を明示的に継承する。Offline workflow、有限Retry、Stop、Provider再起動、対応範囲のWaybackも検証候補とする。 | 0.4 Target Runtime acceptance後の別activationが必要。割当てはPROVISIONAL。 |
| **0.6** | Resource-aware schedulingとAI event pathを評価する。端末能力・現在負荷に応じた処理経路、決定論的Serviceと推論の分担、必要Contextの段階取得、event購読・集約の候補を検討する。並列実行は逐次を基準とし、budget、隔離、取消、前景応答性を満たす範囲に限る。Latency、CPU、RAM、Storage、Power、Token、成果品質を測定し、効率向上を仮定しない。hardware依存index / Context adapterは再生成し、Canonical Memoryは保持する。 | 0.5のWorkflow証拠を受けて判断。profile、scheduler、event contract、fallback、数値目標はOPEN。 |
| **0.7** | Phase F候補。まずlocal single-userのTeam / Organization内で所有、Membership、共有、Retention、Export、Deletion、Audit、OffboardingのPolicyを定義する。DEC-014のWorkspace履歴、横断metadata検索、復元preview、直近保護状態と複数世代、ユーザー選択を実装候補として扱う。Multi-user / Multi-deviceはlocal single-user invariantsがPASSした後に別Gateで判断する。 | 版割当はPROVISIONAL。保管・保持・検索・UIの詳細とMulti-user activationは未確定。 |
| **0.8** | 必要性とユーザー承認があればMulti-user / Multi-device拡張の独立Gateを設ける。承認されない場合はlocal single-userの信頼性を強化する。 | 任意の候補。版の有無、scope、data sharing / syncはOPEN。 |
| **0.9** | 承認済み範囲を統合し、Security、Reliability、Migration、Compatibility、Target Runtime evidenceを整える。重大な新機能を追加するより、受入可能な品質証拠を揃える候補とする。 | 版割当・exit criteria・対応範囲はPROVISIONAL / OPEN。 |
| **1.0** | Security、Stability、Compatibility、Data Integrity、Diagnosability、Developer Experienceの品質基準を定め、公開開発者環境とアプリ配布基盤を目指す。AI-coding向け体験とportable Rust / C / C++アプリの移行支援を製品目標として引き継ぐ。 | 改訂0.3 Roadmapがすでに示す一般公開可能な品質等の高水準目標をRoadmap基準として保ち、DEC-017でCONFIRMEDの公開開発者環境・アプリ配布基盤の目標を引き継ぐ。測定可能な品質基準、具体的な対応対象、API / CLI / catalog / sandbox / verification、公開範囲、Acceptance、日程、Storeカタログの運用・1.0での提供範囲はPROVISIONAL / OPEN。Organization規模・Multi-deviceを必須とはしない。 |

版別計画は実装証拠とユーザーの個別判断で変更する。先行Gateや安全境界が未達の場合は、機能を延期・分割し、承認やPermissionを弱めて帳尻を合わせない。

## 未確定事項

- Version番号、PhaseとVersionの対応、各Versionのscope、feature sequencing。
- 0.8を独立Versionとして設けるか、Multi-user / Multi-device / Remote Agent / Syncを1.0以前に扱うか。
- Team / OrganizationのOwner、Admin、Member、Guest、Membership変更、Recovery、Governance、Offboarding。
- 共有可能なdata、用途、Consent、Retention、Export、Deletion、Audit、Backup。
- Agent / Role packageの第三者導入、署名、審査、失効。
- DEC-013の具体的な検索・Memory profile、DB、index、Embedding、hardware signal、切替条件、migration性能、閾値。
- DEC-014の保存間隔、保持期間・容量、保護世代の数、検索index、画面表示、実装Version。
- DEC-016 / DEC-018のRisk taxonomy、必須検証、確認閾値、保護方式、resource budget。
- DEC-020のContext / Event schema、公開イベント、購読権限、優先順位・集約、推論scheduler、legacy-app fallback、metrics baselineと性能目標。
- 対応Model、voice provider、hardware profile、parallelism、fairness、numerical budget。
- DEC-074の組織構造：Supervisor数・役割・階層、各階層のAgent identity / Session、Nagiの位置付け、Manager向けの指示・監督UI、および性能に応じた構成変更の条件。
- Task Log、Activity、Memory、ArtifactのRetention / Redaction / Promotion、API / schema versioning、migration guarantee、互換性support期間。
- Rust / C / C++ migration優先対象、toolchain、diagnostic、公開API mapping、アプリごとの互換性。
- 1.0のpublic launch日程、developer / distributionの詳細、Storeカタログの運用・1.0での提供範囲、公開範囲、Acceptance、support policy。

## 例外・禁止・安全境界

- 本DECは0.1 M30、0.2 M21と各既存契約、0.3 Implementation Specification / activation gate、0.4 Entry Gate / Integration Owner checkpointを変更しない。Host-only PASSをTarget Runtime PASSへ読み替えない。
- 本DECやMaster RoadmapをRelease activation、実装開始、公開許可と解釈しない。0.5〜1.0の版別案は確定Release commitmentではない。
- DEC-013の正式Memory Engine実装を0.5以降へ延期しない。MemoryのHardware-Adaptive profile・performanceを測定前に保証しない。
- Agent、Role、Model、event detection、決定論的実行は、それだけでPermission / Capabilityを付与しない。Public Action / Service APIと現行Policyの境界を維持する。
- 個人Memory、Task artifact、Agent / Team / Organization dataを暗黙に共有しない。
- Private decision / roadmapをPublic repository、Public PR、Issue、CI logへ転載しない。

## 関連文書との位置付け

- [DEC-007](DEC-007-roadmap-alignment.md)はREVIEW NOTEのままとし、ユーザー決定を上書きしない。
- [改訂0.3 Roadmap](roadmaps/Nagi_OS_0.3_Architecture_Roadmap_Revised.md)は0.3のArchitecture intentと既存Gateに加え、1.0の一般公開可能な品質・安定性・セキュリティ・互換性・開発者体験という高水準目標を示す。[DEC-013](DEC-013-lightweight-memory-engine-benchmark.md)は0.3 Hardware-Adaptive Memory Engineの方針・評価境界を規定する。
- [0.4+ Roadmap](roadmaps/Nagi_OS_0.4+_Multi-Agent_Organization_Roadmap.md)は0.4+ Team構想とPhase A–FのVision proposalであり、初回0.4の確定境界は[DEC-015](DEC-015-builder-role-review.md)、[DEC-016](DEC-016-builder-autonomy-risk-based-completion.md)、[DEC-018](DEC-018-builder-isolated-edit-conditional-apply.md)、[DEC-019](DEC-019-builder-work-data-cleanup.md)を参照する。
- [DEC-009](DEC-009-nagi-first-home-desktop.md)はHome / DesktopとTask再開の境界、[DEC-010](DEC-010-intent-first-adaptive-ui.md)はIntent-first UIと配置保護、[DEC-011](DEC-011-task-approval-progress-ui.md)は承認と進捗、[DEC-012](DEC-012-workspace-naming-organization.md)はWorkspace管理とユーザー選択による復元を定める。[DEC-014](DEC-014-workspace-state-checkpoints.md)は保存履歴・保護・検索・復元の詳細境界を保持する。
- [DEC-017](DEC-017-third-party-developer-ecosystem.md)の1.0開発者環境・配布基盤は製品目標として確定している。移植支援・AI-codingの方向も引き継ぐが、具体策・対応範囲・Acceptanceは未確定。
- [DEC-020](DEC-020-ai-os-interaction-path.md)の構造化Context / Event、typed Public Action、event-driven / deterministic-first、GUI継続の方針を保持する。性能向上は設計目標であり測定結果ではない。
- [Master Roadmap](roadmaps/Nagi_OS_0.5-1.0_Master_Roadmap.md)の版別範囲は提案であり、実装仕様と別途activationで確定する。

## 決定履歴

| 日付 | 内容 |
|---|---|
| 2026-11-25 | 0.4以降のOS・AI・純正アプリ・統合体験・開発者環境の並行成長と、公開順序と許可済み作業の着手順序を分ける方針をCONFIRMED。版別重点と横断レーンはPROVISIONAL。旧Phase D–F案を履歴・後順位候補に残し、既存Gate・受入・担当・承認を維持。 |
| 2026-11-04 | DEC-017〜020を含む最新のProduct Decisionsと、0.3改訂・0.4+ Roadmapに整合する0.5〜1.0の方向案を記録。DEC-017で明示済みの1.0開発者環境・配布基盤目標を区別し、版別範囲・順序、Multi-user / Multi-device、Organization scope、数値・実装詳細は未確定として記録。 |
| 2026-11-16 | DEC-074の人間が管理する階層型AI組織を長期方向として追加。既存の0.4方式とユーザー窓口を保持し、組織構造・技術・版割当は未確定のままとした。 |
| 2026-11-16 | 後続確認：当面のAI組み込み体験型OSを優先し、階層型AI組織は非優先の長期ビジョンと明記。既存Gate・builder Roleと暫定の版別案を維持。 |
| 2026-11-17 | PX-11で「日常作業が確実に完結する品質重視の純正アプリ構成B」を基本、「将来の総合的な純正アプリ環境C」へ発展する高水準方針を追加CONFIRMED。Phase 1〜3、PDF Reader／Editor、ユーティリティ4分野、AI非必須操作、1.0の公開開発者環境／配布基盤目標を維持。個別1.0搭載リスト・機能・形式・性能・技術・配布・版はPROVISIONAL。 |
| 2026-11-17 | PX-13のB＋将来C共同制作は長期方向として採用し、ローカル完結型の高度統合制作環境を当面は低優先、1.0計画の最終盤を目安とする製品方向に整理。Cloud AIとローカルLLM／Nagi SDK・Porting Toolkitの安全な橋渡しを先に重視する。ただし1.0の特定版／搭載必須はPROVISIONAL、既存の公開開発者環境・配布基盤の1.0目標とRelease／Activation Gateは維持。 |
| 2026-11-17 | PX-14の既存IDE／公開SDK・Porting Toolkit／任意Cloud AIをつなぐ開発者体験B＋将来の互換性・更新／配布支援Cを高水準CONFIRMED。1.0公開開発者環境・配布基盤目標、PX-13独立高度IDEの後順位、非AI検証とCloud・署名／導入／共有の別承認、Release Gateを維持。初期言語・SDK／CLI・Provider・Package／署名／配布技術・性能・版はPROVISIONAL。 |
| 2026-11-17 | PX-15として1.0は正式対応範囲で日常の代表作業を安全・安定して完結し継続利用できる実用OS Bを高水準完成基準とし、将来は幅広い総合OS Cへ発展する方向をCONFIRMED。既存1.0一般公開品質・開発者／配布基盤、AI組み込み体験優先／階層Agent後順位、通常GUI・Permission／Privacy・Target Acceptance／Gateを維持。代表作業・アプリ必須範囲・対応端末・性能／品質の合格値・公開判定手順・日程はPROVISIONAL。 |


- 2026-11-25: PX-15の6領域、1.0の実用性・純正アプリ拡充と公開開発者環境、後続可能範囲を確認。個別の優先候補・代表E2Eシナリオ・版割当て・性能値はPROVISIONAL。既存Gateは維持。
- 2026-11-25: 11/12純正アプリ最低機能B案を確認。日常・業務の実用性と追加アプリの並行拡充、AI非必須の基本GUI、公開API・Permission・オフライン・連携・安定性・応答性の優先をCONFIRMED。優先・最小機能候補と個別の受入・版はPROVISIONAL。

## 2026-12-20 — Minagi OS 1.0のメインPC利用基準

### CONFIRMED

従来の実用OS Bの方向を以下の10項目で具体化する。以前の候補のうち、以下で必須とした範囲と評価方針を確定する。

1. **対象** — 家庭、学生・研究者、事務・企画・管理、個人開発、日常のAI活用やローカル処理を重視する人を中心にする。専門映像制作、大規模CAD、最新ゲーム、企業独自環境の全面対応は後続可能とする。
2. **OS基本機能** — 正式対応実機で起動・終了・再起動・スリープと翌日の復帰、ログイン・ロック・ユーザー切替、解像度・倍率・複数画面、入力・ショートカット、Wi-Fi・有線LAN・Bluetooth、ファイル操作・検索・圧縮展開・ゴミ箱、USB機器・外付けSSD、音声・マイク・カメラ・会議、対応プリンター・PDF出力、OSとアプリの更新・復旧、容量管理、バックアップ・選択復元、拡大・キーボード操作を検証する。
3. **日本語** — 英語と日本語の同格対応を維持し、IMEのかな漢字変換、ローマ字・かな入力、予測・再変換、辞書と専門用語の学習、全半角、JIS・US配列、フォント、禁則・折返し、ファイル名、PDF検索、縦書き閲覧を重点検証する。Shift_JIS・CP932・UTF-8、CSVの区切り・改行・先頭ゼロの保持を扱う。
4. **Office往復** — [DEC-126](DEC-126-office-native-format-and-interchange.md)の標準保存形式を維持し、一般的なDOCX・XLSX・PPTXの閲覧・編集・保存、一般的な数式・関数、グラフ・表・画像、PDF出力、CSV入出力を必須とする。コメント・変更履歴・ピボットテーブルは重点対応、VBA実行・高度な外部データ連携は後続可能。Officeで作成しMinagiで編集・保存後、Officeで再度開き、内容・数式・配置・印刷結果を比較する。欠落の恐れは保存前に警告する。
5. **Web** — Albertで検索、メール、クラウド、業務、AI、開発、動画、SNS、買い物、会議、地図を代表サービスで実操作する。ログイン・多要素認証・転送・貼付け・日本語入力・カメラ・マイク・画面共有・PDF・セッション維持を用途別に確認する。DRMを含め対応範囲と未対応を明示する。
6. **性能** — 8GB級の基本作業と軽量AIの併用を重視し、[DEC-116](DEC-116-performance-targets-and-minimum-requirements.md)の仮目標を実測で見直す。
7. **統合体験** — Personal Agent、Memory、意味検索、Workspace、Wayback、Smart Paste、Project、Automation、Persona、Profile移行の10機能を重点整備する。
8. **総合試験** — [DEC-103](DEC-103-testing-release-evidence-baseline-ai-assisted-staged.md)の利用者別シナリオで、他OSに頼らず一日の作業と翌日の再開を完結できるか確認する。
9. **安定性** — 30日間のメインPC利用を重要な判断材料とし、ベータ期間中に90日試験を並行する。
10. **公開判断** — [DEC-103](DEC-103-testing-release-evidence-baseline-ai-assisted-staged.md)の重大問題と後続可能な制限を区別する。[DEC-017](DEC-017-third-party-developer-ecosystem.md)の公開SDK・配布基盤で第三者がアプリを作成・配布し、導入・更新できることも検証する。

**PROVISIONAL** 対象機種・周辺機器、個別サービス・互換機能の範囲、試験データと合格値、全アプリの最終搭載一覧、実装順・公開日。

| 日付 | 内容 |
|---|---|
| 2026-12-20 | 第6回「Minagi OS 1.0のメインPC利用基準」の方針を採用。実装・試験合格の記録ではない。 |
