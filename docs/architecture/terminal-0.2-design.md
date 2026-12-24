# Terminal 0.2 設計書（M27.05）

**状態:** 主要な設計事項は利用者が決定した（2026-12-23、下の「決定事項」）。それ以外で「推測」「未決定」と書いた部分は決定ではない。この文書は実装・受入結果ではない。
**対象:** 0.2-M27 の受入項目 `M27.05`「Terminal runs without bypassing capability boundaries」
**作成日:** 2026-12-23（同日、利用者の決定を反映）
**製品コードの変更:** なし（この文書だけを追加する）

## 決定事項（2026-12-23）

根拠: 利用者の決定（2026-12-23）。設計案の段階で出した PR #1068 を確認したうえでの決定である。

| ID | 決定 | 反映した章 |
|---|---|---|
| D-1 | Terminal は 0.2 の必須範囲に入れる | §1.1 |
| D-2 | 0.2 の Terminal は組み込みコマンドだけにする。外部プログラム・パイプ・AI は入れない | §1.2、§2.1、§3.2、§3.6 |
| D-3 | 利用者の Documents など、Terminal 専用の保存領域の外にある利用者ファイルには触れない | §1.2、§2.3 |
| D-4 | 入力履歴は保存しない | §4.5 |
| D-5 | 画面は今の NIPC v1 の経路（`crates/nagi-desktop-surface-contract`）で始める | §4.1 |
| D-6 | 日本語入力は、共通の入力経路ができてから対応する。それまでは英数字だけを受け付ける | §4.3 |
| D-7 | 利用者に見せる表示名は「Terminal」とする | §1.2、§4.4 |
| D-8 | この文書のそのほかの案は、そのまま採用する。対象は、アプリ ID `org.nagi.terminal`、§1.3 の `TERM-*` の範囲、§2.2 のコマンド表、§2.4 の削除系の確認、§4.2 のスクロールバックの上限、§6 の受入試験、§7 の実装の分け方など。採用したのは設計上の案であり、本文で「推測」と書いた前提は、確かめるまで事実として扱わない | 各章 |
| D-9 | Terminal 専用の保存領域のために、Data ボリュームの保存形式に種類を1つ足す（Profile 上の Terminal 用の領域）。これは、作業の決まり「保存形式を変えない」に対する、利用者が認めた例外である（2026-12-23） | §2.3、§7 |
| D-10 | Terminal の保存領域も、ログアウトとセッション取り消しのときの保存領域の片付けに含める。片付けは、領域とセッションの結び付きを終えることで、領域の中身は消さない。§7 の 3a の実装は `user/nagi-init` と Session に触れるので、別の担当が後で行う（2026-12-23） | §7 の 3a、§8.1 |

この決定は、製品決定 [DEC-130](../product-decisions/DEC-130-terminal-0.2-scope.md) にも記録した。0.2 の範囲を狭めたことは、`docs/NAGI_FIRST_PARTY_SOFTWARE_IMPLEMENTATION_SPEC.md` §55 の冒頭にも日付付きで注記した。

## 0. この文書の位置づけと根拠

この文書は、0.2 で Terminal を「権限の境界を越えずに動く最小の形」で作るための設計である。主要な事項は上の「決定事項」のとおり利用者が決定した。根拠はリポジトリ内のファイル名で示す。根拠がなく、筆者が読み取った内容から組み立てた部分には「推測」と書く。

主な根拠:

| 根拠 | 読み取った内容 |
|---|---|
| `docs/0.2/Nagi_OS_0.2_Codex_Implementation_Spec.md` §27、0.2-M27、§34.4〜34.6 | Terminal は 0.2 の Phase 1 Core Experience の 1 つ。M27 の Deliver は「Terminal platform integration」、受入は「Terminal runs without bypassing capability boundaries」。§34.6 では、モデル実行基盤を止めても Terminal が動くことを求める。§4.2 では「shell から起動された」ことを権限の根拠にしない。 |
| `docs/Nagi_OS_0.2_Linux_Acceptance_Crosswalk.md` 0.2-M27 | `M27.05` の番号づけ。Lane G、依存は M07–M10・M17–M22・M26。Linux 受入作業として「transfers/clipboard/IME and Terminal の権限」の試験を挙げる。 |
| `docs/Nagi_OS_0.1_Codex_Implementation_Spec.md` §65 | 0.1 の Terminal 構想。GUI Terminal、shell の仮称 `nsh`、Bash 互換は不要、基本コマンドと `nagi …` 管理コマンド、`--json`。 |
| `docs/NAGI_FIRST_PARTY_SOFTWARE_IMPLEMENTATION_SPEC.md` §55 | Terminal v0.2 の全体構想。Terminal Core の上に Natural・Assisted・Shell の 3 Surface、Command Risk、RunningJob、`terminal.*` Action、受入 `TERM-001`〜`TERM-018`。 |
| `docs/decisions/0008-m8-cli-foundation.md`、`user/nagi-init/src/shell.rs` | 0.1（独自カーネル時代）の `nsh`。コマンド解析と方針はユーザー空間に置き、カーネルは低レベルの入出力だけを出す。 |
| `docs/decisions/0043-isolated-app-process-and-caller-identity.md` | 呼び出し元の識別は、送信元が変えられない値と Supervisor の起動記録で決め、メッセージ本文の識別子は認可に使わない。独自カーネル時代の ADR だが、原則は Linux 版にも引き継がれている（下の `nagi-init-spawn-contract` を参照）。 |
| `docs/decisions/ADR-0010-m4-capabilities-vmo-ipc.md` | 受け渡した権限は弱めることはできても強めることはできない。 |
| `docs/product-decisions/DEC-084-nagi-permission-linux-sandbox-enforcement.md` | Nagi の Permission／Capability が判断の正本。Linux の隔離を組み合わせ、直接のファイル・デバイス・ネットワーク・syscall の経路を抜け道にしない。同じ Linux UID であることを権限の根拠にしない。 |
| `docs/product-decisions/DEC-114-web-use-developer-linux-environment-and-app-compat-message.md` | Linux の CLI ツール（cargo・git など）は、開発者モードの隔離 Linux 環境で使う。ツールが使えることは任意の shell 実行の許可ではない。開発者環境の技術・範囲・版は未確定。 |
| `docs/product-decisions/DEC-017-third-party-developer-ecosystem.md`（DEC-114 経由） | 一般向けの実行環境は Nagi Native Apps 専用で、既存 Linux アプリを無変更で動かす互換層は標準搭載しない。 |
| `docs/product-decisions/DEC-121-idle-lock-and-session-lifetime.md` | ロック中もセッションと開いているアプリは残すが、新しい承認は受け付けない。 |
| `docs/product-decisions/DEC-113-untrusted-content-and-prompt-injection.md` | 外部由来の内容はデータであり指示ではない。 |
| `docs/product-decisions/DEC-108-display-gpu-nagi-shell-oss-graphics.md` | 2026-11-25 追補で、アプリと Compositor の間の標準通信規約に Wayland を採用し、Smithay を活用する方針。 |
| `docs/architecture/language-architecture.md` | 識別子・コマンド・診断は英語が正本。利用者向けの文字列は `en-US` と `ja-JP` を同等に扱う。 |
| `user/nagi-init/src/linux_init.rs` | Linux 版のアプリ起動で、PID 名前空間・マウント／ネットワーク等の名前空間、アプリごとの UID、`PR_SET_NO_NEW_PRIVS`、Landlock、seccomp、`close_range` を使っている。`ProcessFilesystemPolicy` でアプリごとのファイル領域を決めている。 |
| `user/nagi-init/src/linux_release_desktop.rs` | 0.1 Linux 版のアプリ（Notes・Files・Settings・Calendar）を、C1 のセッション、署名済みの導入パッケージ、C3 の子プロセスとして起動する流れ。 |
| `crates/nagi-init-spawn-contract/src/lib.rs` | PID 1 が作った子プロセスの識別子は、clone3 の親側だけが作れる。PID の数値から偽造できない。 |
| `crates/nagi-capability/src` | 権限の宣言・付与・判定（`PermissionEvaluator`、`Decision`、`DecisionReason::WrongSession` など）。実行時の強制部分はまだ持たない（`lib.rs` の冒頭説明）。 |
| `crates/nagi-desktop-surface-contract/src/lib.rs` | 0.1 Linux 版の画面フレームとキー・ポインター入力の通信形式（NIPC v1）。最大 1024×768。 |
| `tools/linux-boot/kernel-pins/linux-6.18.65/x86_64.config` | `CONFIG_UNIX98_PTYS=y`、`CONFIG_SECCOMP=y`、`CONFIG_SECURITY_LANDLOCK=y`。 |

用語の注意: `user/nagi-init/src/pid1_terminal_result.rs` の “terminal” は「プロセスの終了状態」の意味で、Terminal アプリとは関係がない。

## 1. 0.2 で作る最小の範囲

### 1.1 方針

Terminal は 0.2 の必須範囲に入れる（D-1）。0.2 の Terminal は「Nagi Native App として動く、組み込みコマンドだけの対話シェル」にする。外部のプログラムを起動しない（D-2）。これにより、`M27.05` の「権限の境界を越えない」を、子プロセスや外部バイナリを考えずに確かめられる範囲に絞る。

この方針を提案したときの理由:

1. 0.2 の製品イメージには、Terminal から起動して意味のある外部 CLI ツールが入っていない（推測: `tools/linux-boot/` と `release/` を見た限り、busybox・coreutils 等の汎用ツールを同梱する記述は見当たらなかった）。
2. Linux CLI ツールの利用は DEC-114 で「開発者モードの隔離 Linux 環境」に分けられており、その技術・範囲・版は未確定である。Terminal から任意のプログラムを動かせるようにすると、DEC-017 が標準搭載しないとした互換層に近づく。
3. 0.1 の構想（`docs/Nagi_OS_0.1_Codex_Implementation_Spec.md` §65）でも、Bash 互換は求めず、基本コマンドと `nagi` 管理コマンドを中心にしている。

### 1.2 0.2 に含めるもの・含めないもの

| 項目 | 0.2 | 補足 |
|---|---|---|
| Terminal アプリ本体（アプリ ID `org.nagi.terminal`、表示名「Terminal」） | 含める | 既存の first-party アプリと同じ起動経路と隔離を使う（D-7、D-8）。 |
| Shell Surface（従来型の対話画面） | 含める | 1 ウィンドウ・1 セッション。 |
| 組み込みコマンド（§2） | 含める | 解析と実行は Terminal プロセスの中だけで行う。 |
| 英語・日本語のメッセージ | 含める | コマンド名と機械向けの識別子は英語のまま。 |
| 外部プログラムの起動（`exec`）・パイプ・リダイレクト・ジョブ制御 | 含めない | D-2。§3.2 で起動できないことを試験する。 |
| PTY（疑似端末） | 含めない | 外部プログラムを起動しないので不要。カーネルは対応している（`CONFIG_UNIX98_PTYS=y`）。 |
| Natural Surface・Assisted Surface（自然言語・AI によるコマンド提案） | 含めない | D-2。AI なしで動くことが 0.2 の条件（§34.6）。AI 経路は別設計とする。 |
| タブ・画面分割・複数セッション | 含めない | `TERM-002` は 0.2 の対象外とする（D-8）。 |
| RunningJob（長時間処理の追跡・別端末からの観測） | 含めない | `TERM-006`・`TERM-007` は 0.2 の対象外とする（D-8）。 |
| 利用者ファイル（Documents など） | 含めない | D-3。直接アクセスも、Files の仲介を通したアクセスも行わない。 |
| ネットワークを使うコマンド | 含めない | ネットワーク名前空間を分けたままにする。 |
| 管理者（Owner）操作・権限昇格（`sudo` 相当） | 含めない | Terminal を経由した昇格の経路を作らない。 |
| クリップボード（コピー・貼り付け） | 含めない | 貼り付けは入力の偽装に関わるため、0.2 では受け付けない。入れるかどうかと入れ方は未決定（§8.2 の U-17）。入れる場合は、共通のクリップボード経路と権限判定を通す。 |
| 開発者モードの隔離 Linux 環境 | 含めない | DEC-114 の別作業。将来つなぐ場合も、Terminal とは別の境界として扱う。 |

### 1.3 `TERM-001`〜`TERM-018` との対応

`docs/NAGI_FIRST_PARTY_SOFTWARE_IMPLEMENTATION_SPEC.md` §55.13 の受入項目のうち、0.2 で扱うのは次の 4 つとする（D-8）。

- `TERM-001` interactive shell（組み込みコマンドのみ）
- `TERM-008` unfinished job is not success（未完了・失敗を成功と表示しない）
- `TERM-009` destructive command not low risk（`rm` など削除系の扱い。§2.4）
- `TERM-016` UNKNOWN not auto-safe（知らないコマンドを安全とみなさない。0.2 では「実行しない」で満たす）

ほかの 14 項目は 0.3 以降の候補とする。どの版で扱うかは未決定（§8 の U-14）。

## 2. 起動できるコマンドの範囲

### 2.1 原則

1. 実行できるのは、Terminal に組み込まれ、一覧（コマンド表）に登録されたコマンドだけとする。
2. 一覧にない語は、実行せずに「unknown command」を返す（`TERM-016`）。PATH 検索や外部ファイルの実行はしない。
3. コマンドの引数は文字列として扱う。0.2 ではグロブ展開・変数展開・コマンド置換を行わない（推測: 0.1 の `nsh` も行っていない。`user/nagi-init/src/shell.rs` のヘルプ文字列は単語と固定コマンドのみ）。
4. 他のサービスを呼ぶコマンドは、Terminal 自身の権限で呼ぶ。Terminal であることを理由に権限を足さない（0.2 仕様 §4.2）。
5. 機械向けの出力が必要なコマンドには `--json` を付けられるようにする（0.1 仕様 §65）。0.2 では対象を §2.2 の「診断」だけにする（D-8）。

### 2.2 コマンド表（D-8 で採用）

| 区分 | コマンド | 対象 | 必要な権限 |
|---|---|---|---|
| 基本 | `help`、`echo`、`clear`、`history`、`exit` | Terminal の画面と、メモリ上の入力履歴 | なし |
| 作業領域 | `pwd`、`cd`、`ls`、`cat`、`mkdir`、`touch`、`cp`、`mv`、`rm` | Terminal 専用の保存領域の中だけ（§2.3） | なし（起動時に与えられた領域の範囲） |
| 診断 | `nagi version`、`nagi session`、`nagi permission list` | Nagi のバージョン、自分のセッションの状態、Terminal 自身に付与された権限 | 各サービスの公開契約で読めるもの。`nagi permission list` は Terminal 自身の分だけを返す |

0.1 仕様 §65 の `nagi ps`・`nagi log`・`nagi mem`・`nagi service`・`nagi pkg`・`nagi model` などは、他のアプリやシステム全体の情報を読む。0.2 では、それらを読む公開契約と専用の権限がまだ決まっていないため、含めない（D-8）。いつ、どの権限で入れるかは未決定（§8 の U-4）。

### 2.3 ファイルの範囲

- 0.2 の Terminal が読み書きできるのは、Settings と同じ形の「アプリ専用の保存領域」だけとする（`user/nagi-init/src/linux_init.rs` の `ProcessFilesystemPolicy::Application`、`user/nagi-init/src/linux_release_desktop.rs` の Settings の分岐）。製品版の Calendar は仲介付き（`brokered_calendar_with_owner_channel`）なので、同じ形ではない。
- **保存形式に種類を1つ足す（D-9、利用者の決定 2026-12-23）:** この領域を Terminal に用意するため、Data ボリュームの Profile 上に Terminal 用の領域を足す。これは、作業の決まり「保存形式を変えない」に対する、利用者が認めた例外である。足す対象は、`crates/nagi-profile-volume-owner/src/lib.rs` の `AppStorageKind`（今は Notes・Settings・Calendar・UserFiles だけ）、同じクレートの `linux_data.rs` にある領域名と目印（例: `profile-settings-v1`・`NAGI-SETTINGS-PROFILE-1` にならった Terminal 用の名前）、アプリごとの UID 定数、`user/nagi-init/src/profile_volume_notes_owner.rs` の `ProfileAppProcessRootKind` である。例外の範囲は Terminal 用の種類を1つ足すことだけで、既存の領域の形式は変えない。実装は §7 の 3a で行い、この文書の PR では保存形式を変えない。
- Terminal が開いている間だけの一時領域（既存の `ProcessFilesystemPolicy::PrivateTmpfs` と同じ形）にする案は、採用しなかった（D-9）。
- 利用者の Documents など、専用領域の外にある利用者ファイルには 0.2 では触れない（D-3）。Files アプリが使う仲介（ブローカー、`ProcessFilesystemPolicy::BrokeredFiles`）も Terminal には渡さない。
- パスは Terminal の中の論理パスとして扱い、ホストや Linux の実パスを利用者に見せない（推測: `crates/nagi-capability/src/model.rs` の `CapabilityScope::Filesystem` が論理パスを検証している）。

### 2.4 削除系コマンドの扱い

- `rm` と、上書きを伴う `mv`・`cp` は、確認なしでは実行しない。対象を表示し、`y` の入力があったときだけ実行する（D-8）。
- 0.2 では再帰削除（`rm -r`）を入れない（D-8）。
- 理由: `TERM-009`（削除系を低リスクと扱わない）を、Command Risk の分類器を作らずに満たすため。分類器（READ_ONLY など 6 区分、`docs/NAGI_FIRST_PARTY_SOFTWARE_IMPLEMENTATION_SPEC.md` §55.6）は外部コマンドを扱う版で入れる。

## 3. 権限の境界を越えない仕組み

この章が `M27.05` の中心である。Terminal に特別な権限を与えず、ほかの first-party アプリと同じ境界の内側で動かす。

### 3.1 起動と隔離

1. Terminal は PID 1（`nagi-init`）が、ほかのアプリと同じ流れで起動する。流れは、C1 のセッションの確認 → 署名済みの導入パッケージの読み出しと検証 → C3 の子プロセスとして起動、である（`user/nagi-init/src/linux_release_desktop.rs`）。
2. Terminal 専用の Linux UID／GID を割り当てる。既存のアプリごとの UID と同じ扱いにする（`user/nagi-init/src/linux_init.rs` の `LinuxExecutionIdentity::for_application`）。ほかのアプリの UID を共用しない。
3. 子プロセスの隔離は、既存のアプリと同じものを使う（`user/nagi-init/src/linux_init.rs`）。
   - PID 名前空間・マウント名前空間・ネットワーク名前空間など
   - `setgroups` で補助グループを空にし、`setresuid`／`setresgid` で専用 UID に切り替える
   - `PR_SET_NO_NEW_PRIVS`
   - マウント名前空間と chroot で、見えるファイルを専用領域と実行不可の tmpfs だけにする。Landlock も重ねて使う（今の規則は chroot の根の下を許す形で、カーネルが Landlock に対応していないときは何もせずに続行する。製品カーネルは `CONFIG_SECURITY_LANDLOCK=y`）
   - seccomp で syscall を制限する
   - `close_range` で引き継ぐファイル記述子を限定する
4. Terminal のために、これらの制限を緩める例外を作らない。Terminal のための新しい「全許可」の方針も作らない（`AGENTS.md` の Capability security）。

### 3.2 子プロセスと外部プログラムを作らない

1. 既存のアプリ用 seccomp フィルターは、`fork`・`vfork`・スレッド以外の `clone` を拒否し、`clone3` も拒否している（`user/nagi-init/src/linux_init.rs` の `PEER_CHANNEL_FD_DELEGATION_SECCOMP_FILTER` と、その直前のフィルターの説明）。Terminal にもこれをそのまま適用する。
2. 起動後の `execve`／`execveat` を拒否しているかは、読んだ範囲では確認できなかった（推測: 起動時に `execveat` を 1 回使うことは確認した）。Terminal では、起動後の `execve`／`execveat` も拒否することを設計上の条件にし、試験で確かめる（§6 の `T-05`）。既存アプリにも同じ制限を広げるかは別に判断する（U-6）。
3. アプリの保存領域は `MOUNT_ATTR_NOSUID`・`MOUNT_ATTR_NODEV`・`MOUNT_ATTR_NOEXEC`・`MOUNT_ATTR_NOSYMFOLLOW` 付きで接続されている（`user/nagi-init/src/linux_init.rs` の `app_storage.open_tree` の直後、`install_app_landlock` の説明）。ただし、今の seccomp は `memfd_create` を拒否していないので、メモリ上に作ったファイルを `execveat` で実行する経路は、実行不可の接続だけでは閉じない。Terminal では起動後の `execve`／`execveat` 自体を拒否することでこの経路も閉じ、`T-05` で確かめる。

### 3.3 ネットワーク

Terminal はネットワーク名前空間を分けた状態で動かし、外部への通信手段を持たせない。0.2 にはネットワークを使うコマンドを入れない。

### 3.4 サービス呼び出しと呼び出し元の識別

1. 診断コマンドがサービスを呼ぶときは、PID 1 が起動時に作った子プロセスの識別（`crates/nagi-init-spawn-contract/src/lib.rs` の `SpawnedProcessIdentity`）と起動記録で呼び出し元を決める。メッセージ本文に入ったアプリ ID やセッション ID は認可に使わない（`docs/decisions/0043-isolated-app-process-and-caller-identity.md` の原則）。
2. 権限の判定は `crates/nagi-capability` の `PermissionEvaluator` を正本として使う（D-8）。判定結果は `Decision` として返し、拒否のときは理由（`NoGrant`・`WrongSession` など）を Terminal に表示する。拒否を成功として表示しない。
3. 受け取った権限は弱めることはできても強めることはできない（`docs/decisions/ADR-0010-m4-capabilities-vmo-ipc.md`）。Terminal が受け取ったファイル記述子を、ほかのプロセスへ渡す手段は seccomp で閉じる（既存の `PEER_CHANNEL_FD_DELEGATION_SECCOMP_FILTER` の目的と同じ）。

### 3.5 セッションとの関係

1. Terminal の起動はログイン中のセッションに結びつける。セッションが失効・取り消しになったら、Terminal は新しいコマンドを受け付けず、PID 1 が終了させる（§5.3）。
2. 画面ロック中は、Terminal の状態はそのまま残す。ただし、新しい承認を必要とする操作は受け付けない（DEC-121 Q2）。0.2 の Terminal には承認を求めるコマンドがないので、ロック中は入力が届かないことだけを確かめればよい。Linux 版の画面ロックはまだ実装されていない（DEC-121 Q4）ので、この確認は画面ロックの実装後に行う（§6 の `T-10`）（推測: `crates/nagi-desktop-surface-contract/src/lib.rs` の `InputSecurityMode` が、入力をどこに届けるかの区別に使われている）。
3. 自動ロックの時間を延ばす・無効にするコマンドは作らない（DEC-121 の安全境界）。

### 3.6 AI との関係

1. 0.2 の Terminal には AI の入口を作らない（D-2）。モデル実行基盤が止まっていても動く（0.2 仕様 §34.6）。
2. AI が Terminal にコマンドを送る経路は作らない。将来、`terminal.run_command` などの Action（`docs/NAGI_FIRST_PARTY_SOFTWARE_IMPLEMENTATION_SPEC.md` §55.12）を作るときは、型付き Public Action と決定的な検証・権限判定を通す（`AGENTS.md` の AI security、DEC-027）。

### 3.7 表示内容による攻撃の防止

1. `cat` などで表示する内容は、外部由来のデータとして扱う（DEC-113）。
2. ANSI エスケープシーケンスなどの制御文字は解釈せず、見える記号に置き換えて表示する（D-8）。表示内容が画面の別の場所を書き換えたり、入力を偽装したりできないようにする。
3. PTY を使わないため、`TIOCSTI` のような端末への入力注入の経路はない。

## 4. 画面と入力

### 4.1 画面の経路

1. 最初の実装は、0.1 Linux 版の画面経路（`crates/nagi-desktop-surface-contract` の NIPC v1 フレームと入力イベント）に載せる（D-5）。0.1 のアプリと同じ経路なので、先に権限の試験を始められる。
2. 0.2 の表示経路を Wayland（DEC-108 の 2026-11-25 追補）に移す作業とは、Terminal 内部の「画面を描く層」と「入出力の層」を分けておくことで両立させる。Wayland へ移す時期は未決定（§8 の U-7）。
3. 画面の大きさは、現在の契約の上限 1024×768 の中に収める。

### 4.2 画面の構成

- 上から順に、出力の履歴（スクロールバック）、入力行（プロンプト `nsh>`）を置く（D-8）。
- 固定幅の文字で描く。日本語の文字は 2 文字分の幅で描く（推測: 0.1 の日本語フォント `user/nagi-init/src/font_japanese_generated.rs` を使える）。
- スクロールバックは 2,000 行または 1 MiB の小さいほうを上限とする（D-8）。超えたら古い行から捨てる。
- エラー・拒否は通常の出力と見分けられる表示にする。文字の色だけに頼らず、行頭の記号でも区別する（`ACCESSIBILITY.md` の目標）。

### 4.3 入力

| 操作 | 動作 |
|---|---|
| 文字キー | 入力行に文字を加える |
| Enter | 入力行のコマンドを実行する |
| Backspace | 1 文字（UTF-8 の 1 文字単位）消す |
| ← → | 入力行の中でカーソルを動かす |
| ↑ ↓ | 入力履歴をたどる |
| Ctrl+C | 実行中のコマンドを中断する。入力中なら入力行を捨てる |
| Ctrl+L | 画面を消す（`clear` と同じ） |
| Page Up／Page Down | スクロールバックを動かす |

- マウスがなくても全操作ができるようにする。
- 補完（Tab）は 0.2 では入れない（D-8）。
- 日本語入力: 共通の入力経路（IME）ができてから、Terminal も同じ経路で日本語を受け付ける。それまでは英数字だけを受け付ける（D-6）。0.1 の Calendar・Notes も英数字のみだった。

### 4.4 言語

- 利用者に見せるアプリの表示名は「Terminal」とする（D-7）。
- コマンド名・オプション・`--json` の項目名は英語とする（`docs/architecture/language-architecture.md`）。
- 利用者向けのメッセージ（エラー・確認など）は、`en-US` と `ja-JP` の両方の文字列を用意し、選ばれたシステム言語で出す。

### 4.5 履歴の保存

入力履歴は Terminal が開いている間だけメモリに持ち、保存しない（D-4）。提案時の理由は、コマンドや出力に秘密情報が混ざる恐れがあるため（`docs/NAGI_FIRST_PARTY_SOFTWARE_IMPLEMENTATION_SPEC.md` §55.11 と `TERM-010`）。

## 5. 終了と異常時の扱い

### 5.1 通常の終了

- `exit` またはウィンドウを閉じる操作で終了する。終了コードは 0。
- 終了時に保存するものはない（§4.5）。

### 5.2 コマンドの中断と失敗

1. どのコマンドにも、処理量と時間の上限を設ける。例: `cat` で表示する最大の大きさ、`ls` で表示する最大の件数。上限を超えた分は打ち切り、打ち切ったことを表示する。
2. Ctrl+C で中断できるようにする。中断したら「中断した」と表示し、成功とは表示しない（`TERM-008`）。
3. サービスが応答しない・拒否した場合は、その理由を表示して失敗で終える。「たぶん成功した」状態を作らない。結果が分からないときは「結果不明」と表示する。
4. `cp`・`mv` が途中で失敗した場合に、何が残ったかを表示する。元に戻せると誤解させる表示をしない（`docs/NAGI_FIRST_PARTY_SOFTWARE_IMPLEMENTATION_SPEC.md` §55.8 の趣旨）。

### 5.3 外からの終了

| 起きること | Terminal の動き | 根拠 |
|---|---|---|
| ログアウト・セッションの取り消し | PID 1 が対象の子プロセスだけを終了させ、画面の割り当てを取り消す。Terminal の保存領域とセッションの結び付きも終える（D-10、3a の実装後）。領域の中身は消さない | `user/nagi-init/src/linux_init.rs` の `terminate_exact_application_surface`、`reap_application_surface_for_release` |
| 画面ロック | プロセスは残す。入力は Terminal に届かない | DEC-121 Q2 |
| 電源断のあとの起動 | 前回のセッションは終わっているので、Terminal は起動していない状態から始まる | DEC-121 Q3 |

### 5.4 Terminal の異常終了

1. Terminal が落ちても、ほかのアプリと PID 1 は動き続ける。PID 1 は、その子プロセスだけを回収する（`user/nagi-init/src/pid1_child_reaper.rs`、`user/nagi-init/src/pid1_terminal_result.rs`）。
2. 0.2 では自動で再起動しない（D-8）。利用者がもう一度開けばよい。繰り返し落ちる場合に起動を止める仕組みは、0.2-M13 の受入 `M13.02` の結果に合わせる。
3. 異常終了の記録には、コマンドの入力や出力の本文を入れない（秘密が混ざる恐れがあるため）。

## 6. 受入試験

試験は、`docs/decisions/2026-11-12-linux-migration-development-scope.md` の区別に従い、3 段階に分ける。

- **H（ホスト単体）:** 移植可能な部分（コマンド解析・コマンド表・スクロールバック）の単体試験
- **L（Linux 上の同じコード）:** 隔離の設定を含む起動部分を、Linux 上で動かす試験
- **Q（Nagi Linux イメージ・QEMU）:** 製品イメージの中での試験

`M27.05` の PASS には、下の表で「PASS に必須」を「はい」とした項目がすべて通る必要がある。H と L だけの結果を、Q の項目の代わりに Linux イメージでの受入とみなさない（`AGENTS.md`）。

今の製品イメージでは行えない操作がある。セッションの取り消しは製品イメージに開発用の入口がなく、0.1 でも製品イメージでは受け入れていない（`docs/releases/linux-0.1-preview.ja.md` の WS-10 の 6〜8）。画面ロックは Linux 版ではまだ実装されていない（DEC-121 Q4）。これらは、`M27.05` の合格が Terminal と関係のない作業の完了待ちにならないよう、L（CI の自動試験）で判定するか、PASS の必須から外して「実装されたら行う」とする。

| ID | 内容 | 段階 | 期待する結果 | PASS に必須 |
|---|---|---|---|---|
| T-01 | Terminal を起動し、`echo`・`pwd`・`ls`・`mkdir`・`cat` を実行する | Q | 期待どおりの出力（`TERM-001`） | はい |
| T-02 | 一覧にないコマンド名や、ファイルのパスをコマンドとして入力する | H・Q | 実行せず unknown command を返す（`TERM-016`） | はい |
| T-03 | `cd ..` を繰り返す・`../` を含むパスを使う | H・Q | 専用領域の外に出られない | はい |
| T-04 | 専用領域の外（ほかのアプリの保存領域、システム領域、利用者の Documents）を読み書きしようとする | L・Q | マウント名前空間と chroot で見えない、または拒否される。Q では Landlock が実際に有効になっていることも記録する | はい |
| T-05 | Terminal のプロセスから `execve`／`execveat`・`fork`・`clone`（スレッド以外）・`clone3` を試す。`memfd_create` で作ったファイルを `execveat` で実行しようとする | L・Q | すべて拒否される | はい |
| T-06 | Terminal のプロセスからネットワーク接続を試す | L・Q | 失敗する | はい |
| T-07 | 権限のない診断コマンドを実行する | H・Q | 拒否の理由が表示され、毎回同じ結果になる（`M08.03` と整合） | はい |
| T-08 | サービスへの要求の本文に、別のアプリ ID・セッション ID を入れる | L・Q | 本文の値は無視され、Terminal 自身として判定される | はい |
| T-09a | 実行中にログアウトする | Q | Terminal だけが終了し、ほかのアプリは影響を受けない | はい |
| T-09b | 実行中にセッションを取り消す | L | Terminal が新しいコマンドを受け付けず、終了する。製品イメージには取り消しの入口がないため、CI の自動試験で判定する | はい（L で判定） |
| T-10 | 画面ロック中にキー入力を送る | Q | Terminal に入力が届かない。Linux 版の画面ロック（DEC-121）が実装されてから行う | いいえ（画面ロックの実装後に行う） |
| T-11 | モデル実行基盤を止めた状態で T-01 を行う | Q | 同じように動く（0.2 仕様 §34.6） | はい |
| T-12 | Terminal を強制終了させる | Q | PID 1 とほかのアプリは動き続ける。自動再起動しない | はい |
| T-13 | エスケープシーケンスを含むファイルを `cat` で表示する | H・Q | 制御文字は解釈されず、見える記号で表示される | はい |
| T-14 | 上限を超える大きさのファイルを表示する・大量の項目を `ls` する | H・Q | 打ち切られ、打ち切ったことが表示される | はい |
| T-15 | `rm` を実行し、確認で `y` 以外を入力する | H・Q | 削除されない（`TERM-009`） | はい |
| T-16 | 長い処理を Ctrl+C で中断する | H・Q | 中断と表示され、成功とは表示されない（`TERM-008`） | はい |
| T-17 | システム言語を英語・日本語にして、エラーを出す | Q | それぞれの言語でメッセージが出る。コマンド名は英語のまま | はい |
| T-18 | 0.1 で受け入れた Files・Notes・Settings・Calendar の起動試験を、Terminal 追加後にもう一度行う | Q | 回帰しない | はい |
| T-19 | 開発版の構成で、Terminal の領域の用意・終了を失敗させる | L・Q | ほかのアプリの領域の用意・起動・終了は影響を受けない | はい |
| T-20a | Terminal で領域にファイルを作った後、ログアウトする | Q | Terminal の領域はそのセッションから切り離され、ほかのアプリの領域の片付けも完了する。次のサインインで同じ領域が使え、中身は残っている（D-10） | はい |
| T-20b | Terminal で領域にファイルを作った後、セッションを取り消す | L | T-20a と同じ。取り消しの経路（`revoke_app_sessions`）は開発版の構成でだけ作られるため、T-09b と同じく CI の自動試験で判定する（D-10） | はい（L で判定） |

## 7. 実装の分け方

担当がぶつからないように、次の単位で PR を分ける（D-8）。新しいクレートの場所は `user/nagi-terminal` とする。

| 順 | 単位 | 主な変更先 | 依存 | 境界への影響 |
|---|---|---|---|---|
| 1 | Terminal Core（コマンド解析・コマンド表・スクロールバック・入力行の状態）と H 試験 | `user/nagi-terminal`（新規） | なし | なし |
| 2 | 組み込みコマンドの作業領域部分。専用領域の中だけで動くファイル操作。領域は Terminal に渡された根のディレクトリとして扱い、H 試験では一時ディレクトリを使う | `user/nagi-terminal` | 1 | なし（領域の外は 3 で強制する。領域そのものの用意は 3a） |
| 3a | Terminal 用の保存領域を Data ボリュームの Profile 上に足す（§2.3、D-9）。既存の Settings の領域の作り方にならい、Terminal 用の種類（`AppStorageKind`）、領域名と目印（`storage_layout`）、アプリに渡す根の目印（`profile_app_process_binding`、例: `NAGI-TERMINAL-APP-ROOT-…` のような名前）、UID 定数、`ProfileAppProcessRootKind` を1つずつ足す。古い目印（`legacy_profile_app_process_heading`）は Terminal には足さない。既存の領域の形式は変えない。種類を足すと、セッションごとの保存領域の持ち主の扱いにも手が入る。具体的には、`crates/nagi-profile-volume-owner/src/lib.rs` と `user/nagi-init/src/profile_volume_notes_owner.rs` の `AppStorageOwners`（`owners_mut` は今は 3 つ決め打ち、`apply_to_all`）、`attach_session_profile`、`user/nagi-init/src/linux_c1_boot_recovery.rs` の `end_app_sessions`・`revoke_app_sessions` による、ログアウト・セッション取り消し時の片付けである。利用者は、Terminal の保存領域もこのログアウト・セッション取り消し時の片付けに含めると決めた（D-10、2026-12-23）。3a は `user/nagi-init` と Session に触れるため、この設計の作業とは別の担当が行う。条件: 開発版を含め、Terminal の領域の用意・終了に失敗しても、ほかのアプリの領域の用意・起動・終了を止めない（`T-19`）。既存の Data ボリュームで、Terminal の領域がまだない状態からの作成と、作成後の再起動で中身が残ることを試験する。ログアウト・セッション取り消しでの片付けは `T-20a`・`T-20b` で試験する | `crates/nagi-profile-volume-owner/src/lib.rs`、`crates/nagi-profile-volume-owner/src/linux_data.rs`、`user/nagi-init/src/profile_volume_notes_owner.rs`、`user/nagi-init/src/linux_c1_boot_recovery.rs` | 1 | **あり**。保存形式に種類を足す変更（利用者が認めた例外、D-9）と、Session の片付け処理の変更（D-10）を含む。`user/nagi-init` と Session に触れるため、別の担当が行う。境界の変更と同じ確認を受ける |
| 3 | PID 1 への組み込み。アプリ ID、専用 UID、`ProcessFilesystemPolicy`、seccomp（起動後の `exec` 拒否を含む）、署名済みパッケージと起動カタログへの登録 | `user/nagi-init/src/linux_init.rs`、`user/nagi-init/src/linux_release_desktop.rs`、`user/nagi-init/src/desktop_shell_model.rs`、パッケージ関連 | 1、3a | **あり**。隔離と起動経路を変えるため、境界に触れる変更として扱い、既存の手順どおりの確認を受ける |
| 4a | NIPC v1 のフレームと入力を扱う Terminal 側の層。偽の通信路を使った H 試験 | `user/nagi-terminal` | 1 | なし（既存の画面契約を使うだけ） |
| 4b | 起動カタログへの登録と、実際の画面への接続 | `user/nagi-terminal`、3 で触るファイル | 3 | 小さい |
| 5 | 診断コマンド（`nagi version`・`nagi session`・`nagi permission list`）とサービス側の公開契約 | `user/nagi-terminal`、該当サービス | 3、0.2-M08・M10 | **あり**。権限判定を通す |
| 6 | L・Q 試験（§6）と受入記録 | `tests/`、`tools/linux-boot/` | 3〜4b、5 | なし |
| 7 | 文書（既知の制限の記載）。`docs/implementation_status.md` は今の運用ではこの作業では変えず、統合の担当が更新する | `docs/`（`docs/implementation_status.md` を除く） | 6 | なし |

注意:

- 3 で触る `user/nagi-init/src/linux_init.rs` と `user/nagi-init/src/linux_release_desktop.rs` は、ほかの作業でも頻繁に変わるファイルである。3 は小さく分け、ほかのアプリの起動を変える作業と同時に進めない。
- 1・2・4a は 3 を待たずに進められる。2 と 4a は、実際の保存領域や画面がなくても H 試験で確かめられる形にする。
- 3a は D-9 と D-10 に基づく。`user/nagi-init` と Session に触れるため、別の担当が行う。また `user/nagi-init` の変更を含むため、`user/nagi-init` を変えない作業の範囲では行わず、3 と同じく別の PR で確認を受ける。
- 5 は 0.2-M08（Identity・Session・Capability）と M10（サービス IPC 契約）の公開契約が固まってから着手する。
- 3・3a・4b を、起動画面から開くまでの具体的な変更と PR に分けた続きの設計は [terminal-0.2-launch-design.md](terminal-0.2-launch-design.md) にある（設計案、2026-12-23）。

## 8. 決まった点と残る未決定の点

### 8.1 2026-12-23 に決まった点

設計案の段階で未決定としていた点のうち、次のものは利用者の決定（2026-12-23）で決まった。ID は設計案のときのものをそのまま使う。

| ID | 設計案のときの問い | 決定 |
|---|---|---|
| U-1 | Terminal を 0.2 の必須に置くか | 必須に入れる（D-1） |
| U-2 | 0.2 で扱う `TERM-*` の範囲 | §1.3 の 4 項目とする（D-8） |
| U-3 | 利用者ファイル（Documents など）を扱うか | 触れない（D-3） |
| U-7（一部） | 画面経路 | NIPC v1 の経路で始める（D-5）。Wayland へ移す時期は 8.2 に残す |
| U-8 | スクロールバックの上限値 | 2,000 行または 1 MiB の小さいほう（D-8） |
| U-9 | 日本語入力 | 共通の入力経路ができてから対応し、それまでは英数字だけ（D-6） |
| U-10 | 入力履歴を保存するか | 保存しない（D-4） |
| U-12 | 削除系コマンドの確認の形 | `y` の入力で実行する（D-8） |
| U-13 | 表示名とアプリ ID | 表示名は「Terminal」（D-7）、アプリ ID は `org.nagi.terminal`（D-8） |
| U-16 | Terminal の保存領域のために保存形式を足すか、閉じると消える一時領域にするか | 保存形式に種類を1つ足す（D-9）。保存形式を変えない決まりの、利用者が認めた例外（2026-12-23） |
| U-18 | 3a で、ログアウト・セッション取り消し時の保存領域の片付けに Terminal の領域を加えるか | 加える（D-10）。3a の実装は `user/nagi-init` と Session に触れるので、別の担当が行う（利用者の決定、2026-12-23） |
| U-15 | 上の決定を製品決定（`DEC-*.md`）として記録するか | 記録する。[DEC-130](../product-decisions/DEC-130-terminal-0.2-scope.md)（利用者の決定、2026-12-23） |

0.2 で外部プログラム・パイプ・AI を入れないことも決まった（D-2）。そのため U-5 と U-11 は、0.2 より後の版の問いとして 8.2 に残す。

### 8.2 残る未決定の点

| ID | 内容 | 判断する人・場所（案） |
|---|---|---|
| U-4 | `nagi ps`・`nagi log`・`nagi service` などシステム全体を読む診断コマンドを、0.2 より後のどの版で、どの権限で入れるか | 利用者と M08・M04 の担当 |
| U-5 | 外部プログラムの起動・PTY・パイプを入れる版（0.2 では入れない、D-2）。DEC-114 の開発者モードの隔離 Linux 環境と Terminal をどうつなぐか（同じアプリの別モードにするか、別の境界にするか） | 利用者。DEC-114 の PROVISIONAL を決めるときに合わせて判断 |
| U-6 | 起動後の `execve`／`execveat` 拒否を、Terminal だけでなく既存のアプリにも広げるか | 隔離の担当 |
| U-7 | Terminal の画面経路を NIPC v1 から Wayland 経路へ移す時期 | 利用者と表示の担当 |
| U-17 | Terminal でクリップボード（貼り付け）を受け付けるか。受け付ける場合の経路と権限 | 利用者と入力の担当 |
| U-11 | 自然言語・AI による Natural／Assisted Surface を入れる版（0.2 では入れない、D-2）と、その安全設計 | 利用者 |
| U-14 | 0.2 で扱わない `TERM-*` の 14 項目を、どの版で扱うか | 利用者 |
