# DEC-127 — Nagi Design System：ミニマルな共通UIと創作の自由

**状態:** CONFIRMED（ミニマルでフラットなデザイン、共通UIによる開発支援と独自デザインの自由の両立、Desktopの軽量性を重視、統合OSの中核としての端末横断Desktop体験、端末横断ShellのDesktop first設計、独自GUI Toolkitと既存OSSの選択的活用、共通2D描画APIとOSS活用、Vello採用方針、OSSフォント優先と将来10言語の対応目標、Wayland・Smithayの条件付き採用と独立した操作体系）／PROVISIONAL（具体配色・部品・外観・API・技術・提供版）
**最終合意日:** 2026-11-25
**適用候補:** Nagi純正アプリ・公開SDK／共通UI基盤。具体的な提供版は未確定。
**関連:** [DEC-009](DEC-009-nagi-first-home-desktop.md)、[DEC-010](DEC-010-intent-first-adaptive-ui.md)、[DEC-011](DEC-011-task-approval-progress-ui.md)、[DEC-017](DEC-017-third-party-developer-ecosystem.md)、[DEC-071](DEC-071-nagi-native-app-creation-experience.md)、[DEC-097](DEC-097-accessibility-foundation-and-ai-native-long-term-direction.md)、[DEC-108](DEC-108-display-gpu-nagi-shell-oss-graphics.md)、[DEC-109](DEC-109-input-system-cross-device-linux-foundation.md)、[0.2仕様 M07](../Nagi_OS_0.2_Codex_Implementation_Spec.md)、[純正アプリ実装仕様](../NAGI_FIRST_PARTY_SOFTWARE_IMPLEMENTATION_SPEC.md)

## 目的とユーザー体験

初心者でも統一感があり心地よいアプリを作りやすく、専門家は独自の表現を追求できる。純正アプリの共通基盤による実装負担の軽減と、第三者開発者の創作の自由を両立する。

## 確定した仕様（CONFIRMED）

- ユーザーが望むヘルシーな印象、**ミニマルでフラットなデザイン**をNagi純正UIの高水準の方向とする。装飾より可読性と操作の理解しやすさを重視する。
- 共通Design System／UI部品を純正・第三者に利用可能な公開基盤として整備する方向を採用する。統一感のある標準部品の利用を容易にし、第三者アプリに一律の画面構成・外観・共通部品の採用を強制しない。独自UI・拡張部品も正規の公開契約と安全境界に従って利用できる方向を維持する。
- 既存0.2 M07、日英Localization、通常のアクセシビリティの先行整備、AIなしの通常GUI、現在のPermission／Capability／Policy、Public Action優先とユーザーの手動配置保護を維持する。表示上の統一感や意味情報が認可を代替することはない。

## 例外・禁止・安全境界

- 独自UIを採用してもOSの正式な権限承認、認証・システムUIの信頼境界を迂回・偽装してはならない。意味情報・accessibility tree・AI認識が追加の操作権限を与えることはない。
- AIの常設パネルや推論を通常操作の条件にせず、既存の低負荷・日英・入力／フォーカス・アクセシビリティ方針を尊重する。
- 本決定は既存Release／Activation／Acceptance Gate、Workstream ownerや開始条件、特定実装の完成・提供時期を変更しない。

## 未確定・暫定案（PROVISIONAL）

- 白／淡いグレーを基調としたLight、Dark、アクセント色、余白・角丸・文字サイズ・フォント・アイコン・アニメーション・コントラスト、OS設定への追従等の具体design tokenとテーマ。
- Standard／Custom／Independent UIという利用方式の分類、共通Sidebar／Inspector／Data Grid／Tree／Timeline／Editor／Canvas／Command Palette／Dialog／Progress等の部品と拡張・独自描画のAPI。
- 構造化されたUI意味情報、セマンティックな状態・Accessibility、公開ガイド（Nagi Human Interface Guidelines仮称）、人とAI向け資料・サンプル、検証ツール、実際の画面レイアウト。
- 描画backend、具体UI framework、サポート範囲、性能／a11y受入、版・着手順は未確定。コンセプト画像は視覚的検討材料であり確定デザイン・稼働画面ではない。

## Roadmapとの関連

0.2 M07とLocalization等の共通契約を再利用し、後続純正アプリ・公開SDK・Builderによる開発支援へ発展させる。Desktop firstと端末適応方向を維持する。

## 2026-11-25 — Desktopの軽量性を重視

**CONFIRMED（優先方針）:** NagiのDesktop環境は可能な限り軽量にする。外観の洗練も重視し得るが、装飾のために不必要な常駐資源消費や操作遅延を増やさない方向とする。ミニマルでフラットな外観、DEC-020の8GB級での通常操作とローカルAI連携・前景優先、DEC-094の統合資源管理、DEC-108のOSS描画基盤と独自Shell、DEC-116の実測に基づく性能評価を維持する。AIが不在でも通常GUIを操作できること、必要なAccessibility・安全性・ユーザーの手動配置保護を軽量化の名目で損なわない。

**PROVISIONAL（具体策・測定候補）:** 背景ぼかし／半透明／影／常時アニメーション等の既定を抑える、静止画の壁紙、必要時だけ表示・更新するWidget／AIパネル、差分描画とイベント駆動、非表示Surfaceの更新抑制、必要時のモデルload／unload、端末能力に応じた効果の縮小等を比較する。低負荷時／前景アプリ利用時／ローカルLLM併用時のRAM、CPU／GPU、入力から表示までの遅延、フレーム時間、電力・熱、推論速度・品質を計測し、通常UIを優先する。QEMUと物理実機の結果を区別し、既存DEC-116の仮目標を新たな合格値に置換しない。具体効果の採否・描画backend（Wayland／Smithayを含む）・数値予算・性能保証・提供版は未確定。既存Gate／Owner／作業開始条件を変更しない。

## 2026-11-25 — 統合OSの中核としての端末横断Desktop／Convergence

**CONFIRMED（製品方向）:** PC・Tablet・Phone間で可能な限りシームレスな一つのNagi体験を提供し、Desktop／Shellの設計を統合OSの中核として重視する。Samsung DeX・PixelのDesktop mode・Lomiriは利用者が示した体験の参考例であり、同等の機能・互換性・特定Shellやコードの採用決定ではない。DEC-009／010／108／109の共通Home／Desktop・Workspace・入力／表示の端末適応、DEC-065の意味的Handoffを継承する。PC画面の単純縮小や端末ごとに分断された体験ではなく、画面・入力・接続機器・端末能力に合わせて操作UIを適応させる方向とする。ミニマル・フラットな外観と軽量性、AIなしの通常GUI、前景応答優先を維持する。

**PROVISIONAL（体験・設計候補）:** 同一端末の小画面／Tablet／Desktop向けSurfaceと、外部モニター・キーボード・マウス接続時のDesktop相当体験、手動切替・接続時の案内・必要な状態保持、切断時の可視画面への退避、独立表示／拡張／ミラーリング等を比較する。アプリの共通データモデル・Public Action／Continuity契約と表示レイアウトを分離し、画面変更で編集内容・作業の意味的状態を可能な範囲で保持する。別端末への継続（Handoff）と同一端末の表示モード変更を区別する。DEC-014／065／066に従い、現行権限・Revision・Profile・Privacyを再検証し、無断同期・転送・競合上書き・Task再実行は認めない。Home／Desktop遷移、Workspace手動配置保護、既存の新規Workspace自動配置・画面切断時の例外を維持する。具体的なSurface分類・外部表示・UI・切替条件、Compositor／Wayland／Smithay等の汎用基盤の採否、対応機器・性能・実装版は未確定。Desktop first、DEC-102の段階的な機種別実機検証、既存Release／Activation／Acceptance Gate・Owner・着手条件を変更しない。

## 2026-11-25 — 既存Desktop環境を製品基盤として採用しない（明確化）

**CONFIRMED:** Lomiriを完成済みDesktop環境／Shellとしてそのまま採用したり、それをNagiの製品基盤として改造・流用したりする方針ではない。Samsung DeX／Pixel Desktop mode／Lomiriは端末横断の操作体験・設計思想の参考例に限定する。NagiのShell／Home／Desktop／Workspace／ウィンドウ管理・操作体系はNagi主体で独自設計する。これはDEC-043／108の既存方針の再確認である。Wayland／Smithay等の汎用基盤の選択的再利用は別の技術判断であり、採用は引き続きPROVISIONAL。既存Gate・着手条件は変更しない。

## 2026-11-25 — 端末横断ShellのDesktop first設計

**CONFIRMED（基本設計・開発方向）:** PC専用のShellを完成させてからモバイル用に別設計するのではなく、初めから端末横断のNagi独自Shell（Nagi Shellは仮称）を設計し、そのDesktop向け表示から実装する方針を採用する。既存の純正アプリ仕様 §27–30／44のDevice・Surface・Device Capability・Continuity・device-neutral Coreを再利用し、画面の寸法・DPI・向き・入力方式・利用可能な外部画面等に応じた適応とユーザーの手動選択を両立する。Nagi Barを端末横断の共通操作窓口とする方向、Home・アプリ・Workspace・Nagiへの指示・Task状態への到達性を重視する。Workspaceの作業内容・意味的な状態と表示モード／配置を分離し、同一端末の画面・接続変化に対する適応と、別端末へのHandoffを区別する。通常のウィンドウ管理・画面切替・入力・描画はLLM推論に依存させず、自然言語の意図解釈・必要な判断／配置提案等だけを許可されたContext・Public Action経由で連携する。AI不在時の通常GUIと前景応答性を維持する。既存Desktop環境を製品基盤として採用しない。

**PROVISIONAL（具体設計・順序候補）:**

- Shell側のCompact／Touch／Desktop／Presentation等の表示モードは候補。アプリのSurface（desktop／tablet／mobile／external-display／compact-overlay等）とWorkspaceのレイアウト方式（Floating／Tiling／Split／Focus等）を同一の列挙型に固定せず、既存契約との対応・適用単位・命名・組合せ・初期値を検証する。自動適応と手動切替の具体条件は未確定。手動選択と固定配置を尊重し、既存Workspaceの大幅な無断再配置を認めない。外部画面が切断された場合の可視画面への退避・再接続はDEC-010に従う。
- Nagi Barの具体的位置・形状・展開方式、Launcher／Task／Workspaceの導線、モバイルの操作方式、同一端末の外部モニター接続でのDesktop相当表示、端末本体と外部画面の役割分担等は候補。DEC-009のログイン後Home、直接App起動時Desktop遷移、委任Task時の原則Home維持と双方向切替を変更しない。画面変更・復元だけで中断Taskを再実行しない。
- Window Manager／Workspace Manager／Surface Manager／Shell UI／Compositorなどの責務分割は設計候補であり、プロセス構成・API／IPC・Wayland／Smithay等の採否は未確定。LLMは非特権、現行Permission／Capability／Policyと構造化Context・Public Actionを維持する。外部画面・共有時の秘密情報保護、端末間移行はDEC-014／065／066等の既存境界に従う。
- 段階案: (1) 軽量Desktop・基本ウィンドウ管理、(2) 共通Surface／Workspace／Nagi Bar、(3) ローカルLLM連携・目的別配置、(4) Touch／Tablet／Compact、(5) 外部ディスプレイ・端末横断実機検証。共通契約・device-neutral Coreは最初から考慮する。段階は提供順の案であり、独立した許可済み準備・試験を禁止しない。既存Release／Activation／Acceptance Gate、Workstream owner・開始条件、0.1／0.2等の既定範囲は変更しない。具体提供版、対応機器、測定値、実装の成功は未確定・未実証。

## 2026-11-25 — GUI ToolkitのB案：Nagi独自UI基盤と既存OSSの選択的活用

**CONFIRMED（開発方向）:** Nagi独自のGUI Toolkitを育てる方針を採用し、既存の `user/nagi-ui` のbackend-neutralなUI tokens・決定論的な操作／表示契約を出発点とする。共通UIの公開契約・標準部品・Nagiのデザイン・端末適応・拡張性はNagi主体で設計し、GPU／CPU描画、フォント・文字処理、画像・ベクター描画等の汎用処理には適合するOSSの選択的再利用を優先する。特定の外部ToolkitのAPIをNagiの公開契約として固定することや、汎用技術の全面自作を標準方針としない。純正／第三者の共通公開契約、独自UIの自由、Rust SDK・必要なC ABI、通常GUIの非LLM依存、日英Localization・IME・Accessibility、端末横断設計・Desktop first、軽量性と前景優先を維持する。既存の完成済みDesktop環境を基盤にするものではない（DEC-017／081／097／108および0.2 M07）。

**REVIEW NOTE（確認した現状）:** 2026-11-25にmainの `user/nagi-ui/Cargo.toml` と `user/nagi-ui/src/lib.rs` を確認。現状は `no_std`・unsafe禁止・backend-neutralの表示語彙と局所的操作状態のcrateであり、解決済みテキスト・テーマ・文字レイアウト・入力・描画adapterを外部から受け取る設計。Accessibility、Command Palette、Dialog、Focus、Interaction、Layout、Text、Tokensのmoduleを公開している。ただし完成した描画Toolkit・公開SDK・実機性能を証明するものではない。

**PROVISIONAL（技術選定・比較検証候補）:**

- Iced、egui、Slint等の既存Toolkitや、その汎用構成部品（GPU／software描画、文字整形等）を比較する。必要な機能を既存のNagi契約と接続するadapter、GPU／CPU fallback、描画backendの交換可能性、共通UI部品の範囲・独自部品の拡張APIを検討する。特定Toolkitや依存の採用・版・ライセンス適合・再配布・標準搭載は未確定。
- 既存 `nagi-ui` を比較の出発点とし、同等の代表画面・機能と明示した測定条件で、描画・入力応答、1／5／10アプリ等の同時起動時RAM／GPUメモリ、アイドル負荷、日本語IME・文字描画、Focus／Accessibility、画面サイズ・DPI・回転・タッチ、LLM推論共存時の前景応答・推論品質、開発者のサンプル実装負担、ライセンス・依存・保守性を評価する。測定数値・合格基準・試験対象は未確定。host-only／QEMU／物理実機の証拠を区別し、性能を保証しない。
- 独立した比較研究・検証を候補とするが、本決定は新規Workstream登録・着手・依存追加・既存実装の一括置換・特定リリースへの割当てを承認するものではない。既存Owner／path ownership・Release／Activation／Acceptance Gateと開始条件を維持する。Wayland／Smithay等の採否も別判断のまま維持する。

## 2026-11-25 — 共通2D描画APIと既存OSSの活用

**CONFIRMED（製品・開発方針）:** Nagi独自の共通2D描画API（Nagi Graphicsは仮称）を整備する方向を採用し、文字・図形・画像等の汎用描画処理には適合する既存OSSを積極的に活用する。純正アプリ間の重複実装を抑え、Nagi UI Toolkitとの契約、端末適応、軽量性・前景応答性、通常GUIの非LLM依存、独自UIの自由を維持する。GPU・CPUの描画経路を比較・選択できる設計を重視し、特定描画ライブラリのAPIを全アプリへ固定する方針としない。Web描画（Albert／Servo）・PDF解析等の専用エンジンを無理に置換せず、共通化とアプリの隔離・障害耐性を両立する。全アプリを単一の巨大な描画プロセスへ統合する要件ではない。

**PROVISIONAL（具体策・技術候補）:** 差分描画、可視範囲の仮想化、画像／文字キャッシュと予算管理、遅延展開、DPI適応、非表示面の不要な更新抑制、GPU／CPUと推論の資源配分、software fallbackを比較する。tiny-skia、COSMIC Text、Vello CPU／GPU、wgpu等の個別採用、公開API・プロセス構成・依存とライセンス・配布条件・性能目標・提供版は未確定。DEC-020／094／108／116および既存GUI Toolkit方針に従い、前景UI・アクセシビリティ・安全境界を損なわず、host／QEMU／実機の証拠を区別する。既存描画全体の監査・実測は未実施。個別ライブラリ選定・研究着手・実装開始・依存追加は別判断とし、既存Gate／Owner／path ownershipを変更しない。

## 2026-11-25 — Velloの採用方針

**CONFIRMED（技術選定の方向）:** [Vello](https://github.com/linebender/vello) をNagi Graphicsの主要2D描画基盤として採用する方針を確定する。Vello CPUを初期実装の第一候補、Vello GPUを対応端末での高速化候補とし、tiny-skiaを比較・代替候補として残す。Velloの外部APIをNagi Native Appsの必須公開APIとして固定せず、Nagi主体の共通描画契約・adapter境界を維持する。Velloの採用方向については直前の「個別採用未確定」の記述より本追補を優先する。CPU／GPU間の差、端末適応、軽量性、前景優先、AI非依存の通常GUI、アプリ分離と専用エンジンの維持は従前どおり。

**PROVISIONAL（実装・受入）:** Vello CPU／GPUの具体crate・固定版・feature・対応機能・依存／ライセンス確認・Rust toolchain・x86／ARM64・Linux targetでのbuild／動作・描画品質・資源消費・GPU driverとの適合、GPU導入時期、Vello Researchの評価、tiny-skia等への退避条件は未確定。初期CPU経路とGPU経路は同等の代表画面で実測し、GPU推論との共存、前景応答、描画一致性、RAM／VRAM、電力・熱、障害時の回復を検証する。Vello自体は文字整形・IME・全画像formatの処理を一括提供するToolkitとは扱わず、補助ライブラリ（COSMIC Text、image、resvg、wgpu等）の採否は別途判断する。Wayland／Smithay・Compositor構成の採否も別判断とする。採用方針は依存追加・移植済み・実機受入済み・新規Workstream着手・特定Releaseへの割当てを意味せず、既存Gate／Owner／path ownershipを維持する。

## 2026-11-25 — OSSフォント優先と将来の多言語対応

**CONFIRMED（製品方針）:** 標準フォント・文字処理基盤は適切なOSS／オープンライセンスの技術・フォントを優先し、独自フォント開発や特定の外観を優先する方針とはしない。既存の英語・日本語の同格の初期正式対応を維持し、将来の対応目標として中国語、韓国語、ポルトガル語、スペイン語、フランス語、ドイツ語、アラビア語、ロシア語を追加する（計10言語）。全言語の即時提供を要求するものではなく、後からOS／アプリ全体を大幅に書き換えずに追加できるよう、共通UI／Text／Localization／Input／検索等の設計段階から多言語・異なる文字体系を見据える。既存のADR-0015と[言語設計](../architecture/language-architecture.md)、純正アプリ仕様 §43のUTF-8、英語基準の安定した内部識別子と共通Localization、System Language／Region・Locale／Input Language・Keyboard／AI Conversation Languageの独立性を維持する。

**PROVISIONAL（具体設計・技術候補）:**

- ParleyをVelloと連携する文字レイアウトの第一評価候補、COSMIC Textを比較・代替候補とし、Fontique／HarfRust／Skrifa／ICU4X等は選択した実装とその依存を評価する。個別ライブラリの採用は未確定。Noto Sans／Noto Serif／Notoの各文字体系向けフォント・絵文字・等幅フォント等を候補とし、特定フォント・配布条件・固定版・搭載範囲は未決定。ライセンス・再配布・埋め込み条件、字形・アクセシビリティ、RAM／disk容量を確認する。
- 中国語の簡体字／繁体字とCJKの言語別字形・IME、韓国語のハングル入力、ポルトガル語等の地域差、長い翻訳文字列・結合文字／書記素、アラビア語のRTL・双方向テキスト・文脈依存字形・UI方向、ロシア語等のキリル文字、Unicode正規化・改行・検索・照合・locale別日付／数値／通貨等を設計・検証候補とする。言語固有の表記を壊さないこと、ファイル／Resource ID・formula等の内部識別子と表示の分離、複数言語が混在する文書・入力・検索、fallback・欠落glyphの扱いを考慮する。縦書き・ルビ・高度な組版、印刷／PDFの一致性も別途検証する。
- 言語パック・フォント／辞書を必要に応じて追加し、使わない言語のデータを常駐させない方式を候補とする。OS UI翻訳、文字表示／編集、IME／keyboard、検索／地域書式、AI理解／音声・翻訳の対応度は別々に検証し、特定LLMの対応言語をOSの対応保証としない。代表文字体系の早期fixture／擬似locale、RTL・長文・欠落翻訳の試験を候補とする。各言語のlocale、実装範囲、順序、数値、提供Version、翻訳品質・検証条件は未確定。
- DEC-060／109の通常IMEの非LLM依存、前景応答優先、許可された学習と秘密入力保護、DEC-097のAccessibility、DEC-108／127の軽量性・共通描画契約を維持する。既存0.1の日英範囲・Release／Activation／Acceptance Gate、Owner／path ownershipを変更せず、10言語の実装完了・新規Workstream着手・依存追加・特定Releaseの必須要件を意味しない。

## 2026-11-25 — Wayland・SmithayとNagi独自の操作体系

[DEC-108](DEC-108-display-gpu-nagi-shell-oss-graphics.md)／[DEC-109](DEC-109-input-system-cross-device-linux-foundation.md)の後続決定により、Waylandを現在の2D画面通信、SmithayをNagi独自Compositorの主要開発基盤として条件付き採用する方向をCONFIRMEDとする。従前の採否未確定の記述については同決定を優先する。Nagi Shell／Workspace／入力管理・意味的な操作体系・Public ActionはWaylandのSurfaceや座標／入力型に固定しない。VISION-001／DEC-097の正確なポインティングに依存しない将来方向、AIなしの通常GUI、Permission／Policyを維持する。操作解釈層の具体構成、将来の入力／表示backend、protocol拡張、機器、版、受入はPROVISIONAL。既存Gate／Owner・着手条件を変更しない。

## 決定履歴

| 日付 | 内容 |
|---|---|
| 2026-11-25 | 共通UIと独自デザインの自由を両立する提案をユーザーが了承し、ヘルシーな印象、ミニマルでフラットな外観を明示。具体配色・画面・技術・提供版はPROVISIONAL。 |
| 2026-11-25 | Desktopを可能な限り軽量にする優先方針をユーザーが明示。具体的な描画効果・backend・性能予算はPROVISIONAL。 |
| 2026-11-25 | PC／Tablet／Phoneのシームレスな体験と統合OSの中核としてDesktopを重視する方向をユーザーが明示。DeX／Pixel Desktop mode／Lomiriは体験の参照例、具体技術・切替仕様・端末・版はPROVISIONAL。 |
| 2026-11-25 | ユーザーがLomiriのそのままの採用を否定。既存Desktop環境の製品基盤としての採用ではなく体験の参照に限定し、汎用基盤の採否とは区別する旨を明確化。 |
| 2026-11-25 | ユーザーが端末横断Shellを初めから設計しDesktop向け表示から実装する方針、共通Nagi Bar・作業状態と表示の分離・通常UIの非LLM依存を承認。具体モード・UI・技術・段階割当てはPROVISIONAL。 |
| 2026-11-25 | GUI ToolkitのB案をユーザーが承認。既存nagi-uiを出発点に独自UI契約・標準部品を発展させ、汎用処理は適合OSSを再利用する。個別Toolkit・依存・性能・研究着手・版はPROVISIONAL。 |
| 2026-11-25 | 共通2D描画APIと既存OSS活用の方針をユーザーが承認。個別OSSの採否・描画方式・性能・着手・提供版はPROVISIONAL。 |
| 2026-11-25 | ユーザーがVello採用を承認。主要2D描画基盤として選定し、CPU先行・GPU高速化候補・tiny-skia比較／代替を記録。固定版・具体実装・測定・着手・提供版はPROVISIONAL。 |
| 2026-11-25 | ユーザーがOSSフォント優先と、英語・日本語に加え中国語・韓国語・ポルトガル語・スペイン語・フランス語・ドイツ語・アラビア語・ロシア語への将来対応を早期設計で見据える方向を明示。個別フォント・文字処理技術・言語別範囲・提供版はPROVISIONAL。 |
| 2026-11-25 | DEC-108／109のWayland・Smithay条件付き採用と、Nagi独自操作体系の独立性を反映。具体実装・版はPROVISIONAL。 |

## 2026-12-20 — Minagiのブランドと統一操作体験

### CONFIRMED — 第7回の基本方針

従来のデザイン候補のうち、以下の方向を採用する。試作で使う具体値や完成原画は別途評価する。

1. **ブランド** — 静けさ、明快さ、作業と記憶の継続性、必要な場面での知的支援、ユーザーの主体性を軸とする。
2. **色** — 明暗のモノトーンを基調に青緑をアクセントとする。ライト・ダークに対応し、アクセントは変更可能にする。
3. **ロゴ** — Mと波を融合した抽象シンボルを基本案とする。16px、単色・白黒、明暗背景で識別でき、起動時の演出やアプリ・Web・SNSへ展開できる形を目指す。
4. **UI** — フラットで軽量な画面、適度な角丸、細い境界線、控えめな影、明確な操作状態、統一したアイコンを基本にする。半透明とぼかしは抑え、コンパクト・標準・ゆったりの表示密度をアプリごとにも選べるようにする。
5. **文字** — OSSフォントを優先し、日英混植、小さい文字、拡大表示、描画品質、絵文字・特殊文字、多言語の代替フォントを検証する。
6. **動き** — 操作結果や画面の関係を示す短い動きに絞る。待機中は原則静止し、無効化を可能にする。省電力時や描画負荷に応じて軽減する。
7. **音** — 柔らかな楽器音と自然な余韻を基本にする。起動は短い旋律、ログイン・通常操作・終了は原則無音。一般通知は控えめに、Task完了音は希望時、重大警告は判別可能にする。音量・有無は個別設定とし、音声割り込みの既存制限を維持する。
8. **壁紙** — 静かな水面の抽象表現を標準の方向とする。任意で時間帯別の静止画を切り替えられるようにする。
9. **操作** — 純正アプリで基本ショートカット、ファイル選択、設定、検索・置換、共有、印刷、書き出し、履歴・保存状態、権限、エラー、AI依頼・復元の操作を揃える。Windows・Mac版は各OSの慣習を尊重する。第三者アプリは共通部品を選択でき、独自デザインの自由を保つ。
10. **言葉** — OSは確認した事実と次の行動を簡潔に伝え、技術情報は詳細に置く。AIの推測と区別し、Minagiの口調設定で認証や重大警告の意味を変えない。
11. **個人設定** — 色・壁紙・フォント・アイコン・密度・動き・音・キー割当・パネル・ウィンドウ配置を調整可能にし、自然言語での変更、プレビューと復元に対応する。アバターは任意の補助表示。テーマの保存・共有は将来の方向とする。
12. **ブランドメッセージ** — 「あなたと育つ。」を第一候補とする。

### PROVISIONAL

ロゴ原画、壁紙、色コード、書体の採否、寸法、動作時間、音源、ショートカットの具体的な割当、コピーの最終決定・英訳、試作の画面配置や文言、提供版・実装方法・受入条件。既存のHome／Desktop遷移、アクセシビリティ、権限・公開条件を維持する。

| 日付 | 内容 |
|---|---|
| 2026-12-20 | 第7回の12項目を基本方針として採用。完成デザインと実装の承認は含まない。 |
