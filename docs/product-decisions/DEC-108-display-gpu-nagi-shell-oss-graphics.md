# DEC-108 — Display / GPU：Nagi独自ShellとOSS描画基盤の組合せ

**状態:** CONFIRMED（Foundation #19のB改良案：Nagi独自Shell／画面体験・端末横断の共通契約と、Linux／OSSの描画・GPU基盤の選択的活用、Wayland・Smithayの条件付き採用、独立した操作体系）／PROVISIONAL（具体protocol・依存・その他基盤の採否、Compositor／Renderer詳細、機器対応、性能・版・受入）\
**最終合意日:** 2026-11-25\
**適用候補:** Nagi OS Foundation #19。特定Releaseへの割当ては未決定\
**関連:** [Foundation Checklist #19](NAGI_OS_FOUNDATION_CHECKLIST.md#f19)、[DEC-009](DEC-009-nagi-first-home-desktop.md)、[DEC-010](DEC-010-intent-first-adaptive-ui.md)、[DEC-043](DEC-043-nagi-userland-independent-os.md)、[DEC-017](DEC-017-third-party-developer-ecosystem.md)、[純正ソフトウェア仕様 §27–30](../NAGI_FIRST_PARTY_SOFTWARE_IMPLEMENTATION_SPEC.md)、[Roadmaps](roadmaps/README.md)

## 目的とユーザー体験

Nagi Home／Desktop、Workspace、ウィンドウ管理、AIと通常GUIの協調、PC・タブレット・モバイル間の端末適応をNagi独自のOS体験として設計する。一方、画面合成、GPU・ディスプレイ制御など汎用的でハードウェアに近い層では、Linuxと適切なOSS技術の再利用を優先し、描画基盤を全面的に新規自作する負担を避ける。

## 確定した製品方針（CONFIRMED：B改良案）

1. **OS体験の上位層はNagi独自設計。** Nagi Home、Nagi Desktop、Workspace、ウィンドウ管理方針、端末に応じたUI・レイアウトの適応をNagiのShell／Platformの責務として構築する。OS体験を既存Linuxデスクトップ環境の外観変更だけで実現する方針にはしない。
2. **描画・GPU・ディスプレイの基盤はLinux／OSSを積極的に活用。** Linuxの既存GPU／Displayドライバーと、必要な描画・画面合成関連OSSコンポーネントを評価・再利用する。独自性のためだけに低レイヤーの全描画エンジンを自作する方式Aは標準方針にしない。
3. **PC・タブレット・モバイルの共通契約を保持。** 同じNagiのWorkspace／表示状態・画面管理契約を端末横断で維持しつつ、画面サイズ、入力方法、端末の能力と利用状況に応じてUIを適応させる。PC画面の単純縮小は標準としない。
4. **端末別の描画backend差を吸収できる設計。** ハードウェア・ドライバーの条件に応じて適切なbackendや最適化を選択できる構造とし、同一のGPU機能・同一のwindow配置・同一の性能を全端末へ強制しない。
5. **既存の確定UX・安全境界を維持。** DEC-009のHome／Desktop切替、複数ディスプレイのWorkspace切替・指定画面保持、DEC-010の新規Workspace配置／固定ウィンドウ保護／画面切断時の可視画面への退避、AI非必須の通常GUI操作、非特権AIとPermission／Policyを継承する。描画基盤の採用によって認可されたPublic Action経路を迂回しない。

## 例外・禁止・安全境界

- **具体的技術は未採用。** Wayland、Smithay、Mesa、DRM／KMS、特定Compositor、Renderer、Toolkit、GPU driver等は現時点では候補・検討対象であり、個別採用決定ではない。Linux／OSS活用は既存ディストリビューションの完成済みデスクトップ環境を製品基盤に採用することを意味しない（DEC-043）。
- **描画可能性と対応保証を区別。** 実機GPUの利用、動画／画面合成の性能、タッチ対応、複数画面の正常切替、Raspberry Pi／PineTab2／スマートフォン対応は、targetで個別に確認する。既存の旧guest成果をLinux版PASSに読み替えない。
- **UI管理とAI Actionを区別。** ウィンドウ状態の観測・配置や描画契約が、アプリ本文や他ユーザーデータへのアクセス、外部送信、AI Task開始・再実行を許可するものではない。
- 既存のDesktop first、各Release／Activation／Acceptance Gate、担当・実装開始条件を変更しない。この製品判断だけでLinux版実装や実機受入を完了扱いしない。

## 未確定事項（PROVISIONAL／OPEN）

- Wayland系の採否、Smithay等の候補評価、Compositorの自作部分／再利用範囲、描画API、buffer／surface／input・focusとの契約。
- DRM／KMS、Mesa、GPU driver／renderer、software fallback、hardware overlay、GPU隔離とAI推論等の描画・compute資源優先制御の具体構成。
- PC・Tablet・MobileのSurface契約、画面回転・DPI・マルチ画面、タッチ・ペン、画面の抜差し、異常時復元の詳細。
- 対応ハードウェア・firmware／driver、消費電力・描画遅延・フレームレートの測定と達成値、QA／securityの受入条件。
- 適用Version、実装順序、担当、Linux targetと実機試験結果。

## Roadmapとの関連

Foundation #19の方針は、Linuxカーネル＋Nagi専用ユーザーランド（DEC-043）とNagi独自Home／Desktop・Intent-first適応UI（DEC-009／010）を接続する。PC／Desktop firstを維持し、Tablet／Mobileへの製品目標と共通設計を前提にする。ただし対応端末・提供Versionや1.0の必須条件は増やさない。

## 2026-11-25 — Vello採用方針（DEC-127）

[DEC-127](DEC-127-nagi-design-system.md)により、Nagi独自の共通2D描画APIの主要描画基盤としてVelloを採用する方向をCONFIRMEDとする。Velloについては本追補が従前の個別技術未採用の記述に優先する。初期はCPU版を第一候補とし、GPU版は検証に応じた高速化候補。具体版・依存・ライセンス・実装・性能・機器対応・提供版はPROVISIONAL。Wayland／Smithay、Compositor、Mesa／DRM／KMS等の採否は別判断であり、既存Gate／Owner／着手条件を変更しない。

## 2026-11-25 — Wayland・Smithayの条件付き採用と独立した操作体系

**CONFIRMED（採用方針・設計原則）:** 現在の2D画面表示・通常入力のためのアプリ／Compositor間の標準通信規約にWaylandを採用し、Nagi独自Compositorの主要開発基盤としてSmithayを活用する。NagiのHome／Desktop／Shell、Workspace・Window管理、端末適応、独自UI、Nagi Input ServiceとAI-nativeな操作体系はNagi主体で設計する。完成済みDesktop環境を製品基盤にするものではない。Velloの共通2D描画基盤としての採用方針を維持する。

採用条件として、Nagiの意図・操作対象の解釈、意味的な作業状態、認可されたPublic Actionの契約を、Wayland／Smithayの入力型・Surface・2D座標に固定しない。入力機器・入力信号・表示backendと、操作対象の識別・意図解釈・実行を分離する。座標を人間の意図と同一視せず、将来の新たな入力方法を必ずマウス座標・クリックへ変換する構造を標準としない。正確なポインティングに依存しない操作体系を目指すVISION-001／DEC-097、DEC-109の通常入力、DEC-020の構造化Context／Event・型付きPublic Action・非特権AI、DEC-027の限定GUI fallbackを維持する。通常GUI・キーボード・マウス・タッチ・IME・アクセシビリティはAIなしでも利用可能とする方向を保持し、AIによる解釈やセンサー入力を認可・承認の根拠にしない。

本追補はWayland／Smithayの採否について従前の「未採用／別判断」記述に優先する。Vello以外の具体的Renderer・Mesa／DRM／KMS等は従前どおり別判断。

**PROVISIONAL（具体設計・受入）:** Wayland protocol／extensionの範囲と固定版、Smithayの版・feature・adapter、Compositor／Input Service／操作解釈層（Intent Engineは仮称）のプロセス／IPC境界、意味的なUI／Object／Resource識別、入力の正規化・振分け、曖昧さの解決・候補提示・訂正、CPU／GPU buffer共有、focus／seat、秘密入力・画面共有・センサーのPermission／Privacy、障害時の復旧、前景応答・資源消費、XWaylandの扱い、対象機器・提供版は未確定。視線・音声・ジェスチャー・空間入力や立体表示等は長期研究例であり、具体採用・機器対応を保証しない。Waylandの2D契約で表現できない将来の表示／入力は、別backendや必要な独自規約を追加し得る設計を検討する。特定の新規規約の開発・採用・搭載時期は未決定。既存Linux 0.1／Release／Activation／Acceptance GateとOwner／path ownershipを変更しない。採用方針は依存追加・既存描画の置換・実装着手・実機検証済みを意味しない。

## 決定履歴

| 日付 | 内容 |
|---|---|
| 2026-11-16 | ユーザーがAndroidの「独自OS体験の上位層＋ハードウェア寄り技術の再利用」との比較を確認し、Foundation #19の「B改良案：Nagi独自Shell＋OSS描画基盤」を明示採用。PC／タブレット／モバイル共通契約と端末適応を維持。Wayland／Smithay等の具体採用、対応実機・性能・実装版は未決定。 |
| 2026-11-25 | DEC-127で共通2D描画のVello採用方針を確定。その他の描画・合成基盤の採否と実装・受入は未確定。 |
| 2026-11-25 | ユーザーがWayland・Smithayの条件付き採用と、次世代操作を妨げない独立した意味的操作体系を承認。実装・具体規約・センサー・性能・版はPROVISIONAL。 |
| 2026-11-29 | Linux 0.1 Desktop／アプリ間は型付きNIPC frame-copy、Wayland／Smithayのsurface経路は0.2とする決定を追記。 |

## 2026-11-29 — Linux 0.1 Desktop surface transport

**CONFIRMED（Versionごとの表示経路）:** Linux版0.1のDesktopとアプリ間の表示surfaceは、型付きNIPC v1によるサイズ制限付きframe copyを使う。Wayland／Smithayのsurface表示経路はLinux版0.2に置き、同版ではper-surface buffer方式を使う。この決定は、2026-11-25追補のWayland／Smithayを「現在の2D表示規約」とした適用Versionを0.2へ移すもので、Nagi独自Shell、共通2D描画APIとしてのVello、意味的な操作体系の方針は変更しない。

0.1の通常入力はフォーカス中のsurfaceに型付きNIPCで届ける。C1 Session、C3 process generation、surface generationはDesktop側のowner bindingに結び付け、失効時は直ちに拒否する。秘密入力・パスワードは既存のC1経路に留め、アプリsurfaceへ送らない。入力の詳細は[DEC-109](DEC-109-input-system-cross-device-linux-foundation.md)に記録する。

この方針は実装完了・Release／Activation／Acceptanceの合格を意味しない。wire payload、上限、runtime caller、C1/C3 owner接続、実機・guest受入はそれぞれ実装契約と既存Gateで検証する。
