# Terminal 0.2：起動画面から開くまでの設計（M27.05 の続き）

**状態:** 設計案。この文書の「おすすめ」は決定ではない。決める必要があることは §8 にまとめた。
**対象:** [Terminal 0.2 設計書](terminal-0.2-design.md)（以下「設計書」）§7 の単位 3・3a・4b を、起動画面から Terminal を開くまでの具体的な変更に分ける
**作成日:** 2026-12-23
**製品コードの変更:** なし（この文書を足し、設計書 §7 から参照するだけ）

この文書は実装でも受入結果でもない。`M27.05` や 0.2 の受入に合格したことを示すものではない。

## 0. この文書の位置づけ

設計書は、Terminal を「ほかの純正アプリと同じ境界の内側で動く、組み込みコマンドだけの対話シェル」にすると決めた（D-1〜D-10、[DEC-130](../product-decisions/DEC-130-terminal-0.2-scope.md)）。Terminal 本体（設計書 §7 の単位 1・2・4a）は main に入り、製品の静的な実行ファイル `nagi-terminal-product` として作れる（`user/nagi-terminal/README.md`）。

残っているのは、起動画面（デスクトップ）から Terminal を開き、専用の保存領域を渡し、権限を絞り、ログアウトで終わらせる部分である。この文書は、その部分で何を変えるか、どの PR に分けるか、どれが別の担当の範囲かを書く。

守る決まり:

- `user/nagi-init`、Session、保存形式、署名のコードは、この作業では変えない。変更が要る場所は、ファイル名と関数名で示すだけにする。
- 「確かめた」は、2026-12-23 の main（`7450616`）のコードを読んで確かめたことを指す。「推測」は確かめていないことを指す。

## 1. 今の状態（確かめたこと）

### 1.1 Terminal 本体

| ID | 確かめたこと | 場所 |
|---|---|---|
| F-1 | Terminal の製品の実行ファイルは、`--locale en-US` か `--locale ja-JP` の引数と、記述子 3 の画面の通信路だけを受け取る。保存領域はまだ受け取らず、作業領域のコマンド（`ls` など）は使えないまま動く | `user/nagi-terminal/src/bin/product.rs` の `main`・`launch_locale`、`user/nagi-terminal/src/product.rs` の `run_surface` |
| F-2 | 作業領域のコマンドは、渡された根のディレクトリの中だけで動く `DirWorkspace` を使う。`Terminal::with_workspace` で渡すと使えるようになる | `user/nagi-terminal/src/workspace.rs` の `DirWorkspace::new`、`user/nagi-terminal/src/terminal.rs` の `Terminal::with_workspace` |
| F-3 | `exit` で終わると終了コードを返し、画面の通信路が閉じられたときは 0 で終わる | `user/nagi-terminal/src/product.rs` の `exit_code` |
| F-4 | Terminal は Escape キーを使わない | `user/nagi-terminal/src/keys.rs` の冒頭の説明 |

### 1.2 起動画面（デスクトップ）と起動の流れ

| ID | 確かめたこと | 場所 |
|---|---|---|
| F-5 | デスクトップのアプリの一覧は `AppId`（Notes・Calendar・Files・Settings）で決まっている。Terminal はない。タイルの位置は定数の四角で、機能の組み合わせで配置が変わる（`SETTINGS_TILE`・`NOTES_TILE` は Calendar があるかどうかで2通り）。Tab と ↑↓ で選ぶ順番も固定の配列である | `user/nagi-init/src/desktop_shell_model.rs` の `AppId`、`NOTES_TILE` などの定数、`ShellModel::on_key`、`ShellModel::render` |
| F-6 | タイルの名前は共通の文言の表（`desktop.notes.title` など）から読む | 同じく `ShellModel::render`、`user/nagi-localization/locales/en-US.lang`・`ja-JP.lang` |
| F-7 | アプリは一度に1つだけ開く。`launch` はアプリが終わるまで戻らず、終わるとデスクトップを描き直す | `user/nagi-init/src/linux_release_desktop.rs` の `run`・`launch` |
| F-8 | `launch` は、アプリ ID を文字列に変え、署名済みの導入パッケージを読み出して確かめ、アプリごとの `ProcessFilesystemPolicy` を選んで子プロセスを起動する。一覧にないアプリは `Unavailable` で断る | 同じく `launch`（`read_installed_system_service_package`・`capture_for_system_service`・`spawn_with_supervisor`） |
| F-9 | Settings は、セッションに結び付いた専用の保存領域を受け取り、`ProcessFilesystemPolicy::Application` で起動する。この領域はアプリ ID と領域の種類が両方合うときだけ渡される | 同じく `launch` の `AppId::Settings` の分岐、`user/nagi-init/src/profile_volume_notes_owner.rs` の `AuthorizedProfileAppProcessRoot::into_process_storage` |
| F-10 | `Application` で渡した領域は、子プロセスの中では `/data` に見える。PID 1 は領域を `/tmp/data` に接続してから `/tmp` に移って chroot する。接続は `nosuid`・`nodev`・`noexec`・`nosymfollow` 付きである | `user/nagi-init/src/linux_init.rs` の `bind_app_storage_mount_into_service_root`、`SERVICE_ROOT_PATH`、`prepare_app_storage_mount` |
| F-11 | 今の製品アプリで `/data` を直接読み書きするものはない（`/data` が出てくるのは `linux_init.rs` の試験用の目印だけ）。Settings の製品版も保存領域を使っていない。Terminal は `/data` を直接使う最初の製品アプリになる | `apps/nagi-settings/src/lib.rs` の `run_product`（`UnavailableSettingsProvider`） |
| F-12 | アプリごとの Linux UID は、アプリ ID ごとに決め打ちである。Notes・Files・Settings・Calendar（と開発用の Notes）以外は `None` になり、起動できない | `user/nagi-init/src/linux_init.rs` の `LinuxExecutionIdentity::for_application` |
| F-13 | アプリが PID 1 と別の通信路（Notes・Calendar の記述子 4）を持つかどうかは、アプリごとに決め打ちで確かめている。Terminal のようにその通信路を持たないアプリは「持たない」と確かめられる | `user/nagi-init/src/linux_release_desktop.rs` の `launch` の `expects_owner_channel` |
| F-14 | Escape キーは、Files・Notes・Calendar 以外のアプリでは PID 1 がアプリを閉じる操作として扱う。今のままなら Terminal も Escape で閉じる | 同じく `escape_closes_application` |

### 1.3 ログアウトとセッションの取り消し

| ID | 確かめたこと | 場所 |
|---|---|---|
| F-15 | ログアウトは、デスクトップでログアウトのボタンを選んだときだけ起きる（`ShellAction::Logout`）。アプリを開いている間は、アプリを閉じてからでないとログアウトできない | `user/nagi-init/src/desktop_shell_model.rs` の `ShellModel::on_key`、`user/nagi-init/src/linux_release_desktop.rs` の `run` |
| F-16 | アプリを開いている間にログインが無効になる、セッションが生きていない、子プロセスが生きていない、のどれかになると、アプリの表示の繰り返しを抜け、子プロセスを回収する | `user/nagi-init/src/linux_release_desktop.rs` の `launch` の `while login_live() && reaper.c1_session_is_live().is_ok() && …`、`retire_app` |
| F-17 | 製品版のログアウトでは、デスクトップから戻った後に `end_session_for_release_unlock` が全部の保存領域の持ち主に「終わり」を伝える。全部に伝えてから、どれか1つでも失敗していれば失敗を返す。失敗すると、ロック解除の画面に戻らず、PID 1 は画面を消した後、`wait_in_pid1` で待ち続ける。利用者には説明の出ない、何も描かれていない画面のままになる。読んだ範囲では、電源を切り直すほかに、次のサインインやアプリの起動に戻る方法は見当たらなかった | `user/nagi-init/src/linux_task24_endpoint_launch.rs`（`ReleaseSessionEnd::UserLogout` の後の分岐と、その後の `super::wait_in_pid1`）、`user/nagi-init/src/linux_init.rs` の `wait_in_pid1`、`user/nagi-init/src/profile_volume_notes_owner.rs` の `AppStorageOwners::end_session_for_release_unlock`、`crates/nagi-profile-volume-owner/src/lib.rs` の `AppStorageOwners::apply_to_all` |
| F-18 | 開発版の構成のログアウト・セッション取り消しも、同じ持ち主の一覧に `end`・`revoke` を伝える | `user/nagi-init/src/linux_c1_boot_recovery.rs` の `end_app_sessions`・`revoke_app_sessions` |
| F-19 | 保存領域の持ち主の一覧（`AppStorageOwners`）は Notes・Settings・Calendar・UserFiles の4つで、Terminal はない。`apply_to_all` はこの4つに順に伝える。`owners_mut` は3つを返す決め打ちである | `crates/nagi-profile-volume-owner/src/lib.rs` の `AppStorageOwners`・`owners_mut`・`apply_to_all` |

### 1.4 権限の制限（seccomp）

| ID | 確かめたこと | 場所 |
|---|---|---|
| F-20 | アプリ用の seccomp は、名前空間を作る `unshare`・`setns`・`clone`、`clone3`、スレッド以外の `clone`、`fork`、`vfork`、`sendmsg`、`sendmmsg`、`io_uring` の3つ、`pidfd_getfd` を拒否している | `user/nagi-init/src/linux_init.rs` の `SERVICE_NAMESPACE_SECCOMP_FILTER`・`PEER_CHANNEL_FD_DELEGATION_SECCOMP_FILTER` |
| F-21 | `execve`・`execveat`・`memfd_create` は、どちらのフィルターにも入っていない。`seccomp` の呼び出し自体も拒否していないので、アプリが自分でフィルターを足すことはできる（`PR_SET_NO_NEW_PRIVS` は設定済み） | 同じ2つのフィルター、`NR_EXECVEAT`・`NR_MEMFD_CREATE`・`NR_SECCOMP` の定数 |

### 1.5 パッケージとイメージ

| ID | 確かめたこと | 場所 |
|---|---|---|
| F-22 | 製品版が導入するパッケージの一覧は、5つ（login・notes・files・settings・calendar）の決め打ちの配列で、マニフェストをコードに埋め込んでいる | `user/nagi-init/src/linux_task24_endpoint_launch.rs` の `RELEASE_SYSTEM_PACKAGES` |
| F-23 | 試験用のイメージを作るスクリプトは、作るアプリの一覧と PID 1 の機能の一覧を決め打ちで持ち、使い捨ての鍵で署名する | `tools/linux-boot/build_main_image.py` の `APPS`・`PID1_FEATURES`・`Signer` |
| F-24 | Terminal のマニフェスト（`org.nagi.terminal.manifest`）はまだない | `user/nagi-init/manifests/`、`apps/nagi-settings/manifests/` |
| F-25 | 設計書 §7 の 3a（Terminal 用の保存領域）は、まだ入っていない。`AppStorageKind` は4種類、`ProfileAppProcessRootKind` は Settings と Calendar の2種類だけである | `crates/nagi-profile-volume-owner/src/lib.rs` の `AppStorageKind`、`user/nagi-init/src/profile_volume_notes_owner.rs` の `ProfileAppProcessRootKind` |

### 1.6 試験の構成と、保存領域の「終わり」の失敗

| ID | 確かめたこと | 場所 |
|---|---|---|
| F-26 | 開発版の構成のデスクトップは、アプリを別のプロセスとして起動しない。Notes・Calendar・Files は PID 1 の中の画面（`notes_console`・`calendar_console`・`files_console`）として動く。Terminal の製品の実行ファイルを隔離したプロセスで起動するのは、製品版の `launch`（F-8）だけで、P4 もそちらしか変えない | `user/nagi-init/src/linux_task24_desktop_shell.rs` の `run`・`AppExit`、`user/nagi-init/src/linux_task24_endpoint_launch.rs` の開発版の起動の処理 |
| F-27 | 開発版のセッション取り消しの入口は、カーネルの起動引数 `nagi.dev_ws10=revoke-session` で選び、Notes の画面を開いている間にだけ `revoke_app_sessions` を呼ぶ。開発版のログアウトは `end_app_sessions` を通り、失敗すると `wait_for_unconfirmed_notes_session_end` で止まる。どれも `not(nagi_release_build)` のときだけ作られる | `user/nagi-init/src/linux_task24_endpoint_launch.rs` の `ws10_mode`・`Ws10Mode::RevokeSession` の分岐 |
| F-28 | 起動試験に使う main のイメージは `--release` で作るので `nagi_release_build` になり、F-27 の入口は入らない。製品版の構成には、アプリを開いている間にセッションを終わらせる入口も、保存領域の「終わり」を失敗させる入口もない | `tools/linux-boot/build_main_image.py` の `cargo_build`、`user/nagi-init/build.rs` |
| F-29 | 保存領域の持ち主の `end` は、先に状態を `Ended` に変え、持っていた結び付きを手放してから `terminate` を呼ぶ。`terminate` が失敗するのは、中の `Mutex` が壊れた（poisoned）ときだけである。つまり「終わり」に失敗しても、持ち主は前のセッションに結び付いたままにはならない。さらに、製品版のログアウトが成功の流れに進むと、`AppStorageOwners::pending()` で全部の持ち主を作り直す | `crates/nagi-profile-volume-owner/src/lib.rs` の `ProfileVolumeAppOwner::end`・`terminate`、`user/nagi-init/src/profile_volume_notes_owner.rs` の `AppStorageOwners::end_session_for_release_unlock` |

### 1.7 推測（確かめていないこと）

| ID | 推測 | 確かめる方法 |
|---|---|---|
| G-1 | 子プロセスの中に `/proc` は接続されていない | Q の試験（§7 の `L-08`）で、Terminal のプロセスから `/proc` が見えないことを記録する |
| G-2 | 起動に使ったパッケージの memfd は、起動時に閉じられ、Terminal の中には残らない | 同じく `L-08` で、開いている記述子を記録する |
| G-3 | UID 65528 はまだどこにも使われていない（65529〜65533 は使われている） | 3a の担当が全体を検索して決める |
| G-4 | デスクトップの描画は 320×200 で、タイルを1つ足す空きがある（Calendar がある配置では例えば 216, 104） | `desktop_shell_model.rs` の担当が、Calendar がある配置と無い配置の両方で空きを確かめて決める（試験では `320 * 200` の画素で描いている） |
| G-6 | F-17 のように何も描かれていない画面で止まった後、電源を切り直すと、次の起動では普通にサインインできる | §7 の `L-15b` で確かめる |
| G-7 | 製品版の `launch` の表示の繰り返し（F-16）を、偽のセッションと偽の子プロセスで動かす L の試験を作れる。今そういう試験があるかは確かめていない | P4 の担当が確かめる（§8 の Q8） |

## 2. 起動画面から開く流れ

利用者から見た流れは、ほかのアプリと同じにする。

1. デスクトップで Tab か ↑↓ で「Terminal」のタイルを選び、Enter か Space を押す。
2. PID 1 が、署名済みの Terminal のパッケージを読み出して確かめる。
3. PID 1 が、セッションに結び付いた Terminal 専用の保存領域を用意する（3a の後）。
4. PID 1 が、Terminal 専用の UID と既存のアプリと同じ隔離で、Terminal を起動する。領域は Terminal の中で `/data` に見える。
5. Terminal は最初に自分で追加の制限を掛けてから（§4.3）、`/data` を作業領域として開き、画面を描く。
6. `exit` か Escape で閉じると、PID 1 が Terminal を回収し、デスクトップに戻る。

PID 1 側で変える場所（別の担当、§6 の P4・P5）:

| 変える場所 | 変えること |
|---|---|
| `user/nagi-init/src/desktop_shell_model.rs` の `AppId` | `Terminal` を足す。新しい機能フラグ（例: `linux-terminal-app`）が有効なときだけ足す |
| 同じく `ShellModel::on_key` の順番の配列、`ShellModel::render`、タイルの定数 | Terminal のタイルと選ぶ順番を足す。順番は Settings の後、ログアウトの前にする |
| `user/nagi-localization/locales/*.lang` | タイルの名前の文言を足す（§8 の Q5） |
| `user/nagi-init/src/linux_release_desktop.rs` の `launch` | `AppId::Terminal => "org.nagi.terminal"` と、保存領域を `ProcessFilesystemPolicy::Application` で渡す分岐を足す（Settings の分岐と同じ形）。PID 1 との別の通信路は持たないので、`expects_owner_channel` は `false` のままでよい |
| 同じく `escape_closes_application` | 変えない（Escape で閉じる。§8 の Q4） |
| `user/nagi-init/src/linux_init.rs` の `LinuxExecutionIdentity::for_application` | `org.nagi.terminal` に Terminal 専用の UID を割り当てる |

## 3. 専用の保存領域の受け渡し

### 3.1 PID 1 側（3a、別の担当）

設計書 §7 の 3a のとおり。この文書で足すのは、F-17〜F-19 から分かった次の点である。

| 変える場所 | 変えること |
|---|---|
| `crates/nagi-profile-volume-owner/src/lib.rs` の `AppStorageKind` | `Terminal` を足す |
| 同じく `AppStorageOwners`（構造体・`pending`・`owners_mut`・`apply_to_all`） | `terminal` の持ち主を足す。`apply_to_all` が Terminal にも「終わり」「取り消し」を伝えるようにする。これでログアウトとセッション取り消しの片付けに入る（D-10）。`owners_mut` の要素の数が変わるので、`attach_session_profile` など、それを使う側も合わせる |
| 同じクレートの `linux_data.rs` の `storage_layout` | Terminal 用の領域名と目印を足す（設計書 §2.3） |
| 同じクレートの UID 定数 | `TERMINAL_APP_UID`・`TERMINAL_APP_GID` を足す（G-3） |
| `user/nagi-init/src/profile_volume_notes_owner.rs` の `ProfileAppProcessRootKind` | `Terminal` を足す |
| 同じく `AppStorageOwners::issue_profile_app_process_root_for_attached_session` | `Terminal` を `AppStorageKind::Terminal` と `self.inner.terminal()` に結び付ける |
| 同じく `AuthorizedProfileAppProcessRoot::into_process_storage` | `Terminal` のときは、アプリ ID `org.nagi.terminal` と領域の種類 `Terminal` が両方合うときだけ渡す。持ち主の種類（`AuthorizedAppStorageOwner`）にも Terminal を足す |
| `user/nagi-init/src/linux_c1_boot_recovery.rs` の `end_app_sessions`・`revoke_app_sessions` | 変えなくてよい見込み（`owners.end()`・`owners.revoke()` を呼ぶだけなので、`apply_to_all` に足せば Terminal も含まれる）。推測なので、3a の試験（`L-05`・`L-06`）で確かめる |

### 3.2 Terminal 側（P1、`user/nagi-terminal` だけ）

| 変える場所 | 変えること |
|---|---|
| `user/nagi-terminal/src/product.rs` の `run_surface` | 起動時に `/data` を確かめ、ディレクトリなら `Terminal::with_workspace(locale, Box::new(DirWorkspace::new(PathBuf::from("/data"))))` で始める。`/data` が無い、ディレクトリでない、リンクである、のどれかなら、作業領域なしで始め、画面に理由を出す（§8 の Q2） |
| 同じく `exit_code` の説明 | 「Desktop が画面を閉じたら 0（例: ログアウト時）」を、F-15・F-16 に合わせて「セッションの取り消しなどで PID 1 が画面を閉じたら 0」に直す |
| `user/nagi-terminal/locales/` | 「保存領域を開けませんでした」の文言を英語と日本語で足す |
| `user/nagi-terminal/README.md` | 「作業領域はまだ無い」の記述を、`/data` を使う形に直す |

- 画面にも記録にも `/data` などの実パスは出さない（設計書 §2.3）。作業領域の中の論理パス（`/` から始まるもの）だけを見せる。
- `/data` の場所を引数で渡す形にはしない。PID 1 の起動の引数は今は `--locale` だけで、ほかのアプリと同じ決め方（chroot 後の `/data`）にそろえる。

## 4. 権限

### 4.1 UID と隔離

- Terminal 専用の UID・GID を使う（§2 の表、§3.1 の表）。ほかのアプリの UID は使わない。
- 隔離（名前空間、chroot、Landlock、seccomp、`close_range`）は、ほかのアプリと同じものをそのまま使う。Terminal のために緩める例外は作らない（設計書 §3.1）。
- Files の仲介も、Notes・Calendar のような PID 1 との別の通信路も、Terminal には渡さない（設計書 §2.3）。

### 4.2 起動後に別のプログラムを動かさない

設計書 §3.2 は、Terminal では起動後の `execve`・`execveat` を拒否することを条件にした。F-21 のとおり、今のアプリ用の seccomp にはこの拒否がない。`memfd_create` も拒否していないので、メモリ上にファイルを作って `execveat` で動かす経路も、設定の上では閉じていない（保存領域と tmpfs は `noexec`）。

閉じ方の案は3つある（§8 の Q1）。

| 案 | 内容 | 変える場所 | 長所 | 短所 |
|---|---|---|---|---|
| A | Terminal が起動直後、画面の通信路から何かを読む前に、自分で seccomp のフィルターを足し、`execve`・`execveat`・`memfd_create` を拒否する | `user/nagi-terminal/src/bin/product.rs` の `main`（新しい関数を1つ） | `user/nagi-init` を変えずにすぐできる。一度足したフィルターは外せず、カーネルが強制する | フィルターを足す前に乗っ取られた場合は効かない（ただし、その前に読む外部の入力はない）。unsafe を許す関数が1つ増え、`tests/unsafe_guard.rs` を直す |
| B | PID 1 が Terminal 用に、`memfd_create` を拒否するフィルターを足す | `user/nagi-init/src/linux_init.rs` のフィルターの定義 | 境界を PID 1 側で決められ、既存のアプリにも広げやすい（設計書 U-6） | `user/nagi-init` の変更で、別の担当が行う。`execve` の呼び出し自体は拒否しないので、設計書 §3.2 の条件をそのまま満たすには、実行できるファイルが1つもないことを試験で示す必要がある。Landlock の実行の権利で閉じる形は取れない。`landlock_filesystem_rights` は、起動に使う封をした memfd を実行するために、実行の権利をわざと扱っていない（memfd はパスの規則で許せないため）。B を選ぶなら、起動の `execveat` が引き続き通ることを確かめる項目も要る |
| C | A と B の両方 | 両方 | 二重に閉じる | 作業が一番多い |

おすすめは **A を先に入れ、B は設計書の U-6（既存のアプリにも広げるか）と一緒に判断する** ことである。A だけで `T-05` の条件（`execve`・`execveat` の拒否）を満たせ、別の担当を待たずに進められる。

### 4.3 フィルターを足す順番（案 A のとき）

1. `main` の最初で、スレッドを作る前にフィルターを足す。
2. 足せなかったら、画面を描かずに終了コード 1 で終わる（制限なしで動き続けない）。
3. その後で記述子 3 を受け取り、`/data` を開き、画面を描く。

## 5. ログアウトとセッション取り消しのときの終了

| 起きること | 今のコードでの動き（確かめたこと） | Terminal で必要なこと |
|---|---|---|
| `exit` を打つ・Escape を押す | 子プロセスが終わり、PID 1 が回収してデスクトップに戻る（F-3、F-7、F-14） | 追加はない |
| ログアウト | アプリを開いたままではログアウトできない。Terminal を閉じてデスクトップに戻ってからログアウトする（F-15） | 追加はない。設計書 §6 の `T-09a`「実行中にログアウトする」は、今の画面ではできない操作なので、「Terminal を開いてから閉じ、ログアウトする」（§7 の `L-11`）に読み替える。開いている間にセッションが終わったら Terminal が止まることは、`L-14` で確かめる（§8 の Q3） |
| ログアウト後の保存領域 | 全部の持ち主に「終わり」を伝える（F-17〜F-19） | 3a で `apply_to_all` に Terminal を足す。領域の中身は消さない（D-10） |
| 開いている間のセッションの取り消し | 表示の繰り返しを抜け、子プロセスを回収する（F-16） | 追加はない。保存領域の取り消しは 3a で `apply_to_all` に足すことで入る。`L-14` で確かめる |
| Terminal の領域の「終わり」だけが失敗する | ほかの持ち主には伝え終えるが、全体は失敗になる。ロック解除の画面に戻らず、説明の出ない、何も描かれていない画面のまま止まり、電源を切り直すまで次のサインインもほかのアプリの起動もできない（F-17） | このままでは、設計書 3a の条件「Terminal の領域の用意・終了に失敗しても、ほかのアプリの領域の用意・起動・終了を止めない」（`T-19`）と食い違う。Terminal の失敗をほかと分けて扱う案をおすすめする（§8 の Q6）。`L-15a`・`L-15b` で確かめる |

## 6. PR の分け方

1本は 600 行までを目安にする。「別の担当」は、`user/nagi-init`・Session・保存形式・署名に触れるため、この作業では行わない PR である。

| 順 | PR | 主な変更先 | 依存 | 担当 | 境界への影響 | 目安の行数 |
|---|---|---|---|---|---|---|
| P1 | 保存領域の受け取り。起動時に `/data` を作業領域として開き、開けないときは画面に理由を出す。H 試験 | `user/nagi-terminal/src/product.rs`、`locales/`、`README.md`、`tests/product.rs` | なし | Terminal の作業（この作業の後に頼めば始められる） | なし（PID 1 が渡す領域を使うだけ） | 150 |
| P2 | 起動直後に自分で seccomp のフィルターを足す（案 A）。L 試験（`execve`・`execveat`・`memfd_create` が拒否される） | `user/nagi-terminal/src/bin/product.rs`、新しい `src/self_restrict.rs`、`tests/unsafe_guard.rs` | なし | Terminal の作業 | 制限を足すだけで、緩めない | 200 |
| P3 | 3a。Terminal 用の保存領域の種類、持ち主、UID、片付けへの追加（§3.1）。Q6 で決めた、Terminal の「終わり」の失敗の扱い | `crates/nagi-profile-volume-owner/src/lib.rs`・`linux_data.rs`、`user/nagi-init/src/profile_volume_notes_owner.rs`（Q6 で b を選んだときは `AppStorageOwners::end_session_for_release_unlock` も） | なし | **別の担当**（保存形式と Session） | **あり**（D-9・D-10） | 400 |
| P4 | PID 1 の起動の分岐。`AppId::Terminal`（機能フラグ付き）、`launch` の分岐、UID の割り当て | `user/nagi-init/src/desktop_shell_model.rs` の `AppId`、`user/nagi-init/src/linux_release_desktop.rs` の `launch`、`user/nagi-init/src/linux_init.rs` の `LinuxExecutionIdentity::for_application`、`user/nagi-init/Cargo.toml` の機能 | P3 | **別の担当**（`user/nagi-init`） | **あり** | 250 |
| P4b | 試験用の入口。§8 の Q8 で決めた形で、Terminal を開いている間にセッションを終わらせる入口と、Terminal の領域の「終わり」だけを失敗させる入口を、試験用の構成だけに足す（製品として出すイメージには入れない） | `user/nagi-init/src/linux_release_desktop.rs` の `launch`（表示の繰り返し）、`user/nagi-init/src/profile_volume_notes_owner.rs` の `AppStorageOwners::end_session_for_release_unlock`、`user/nagi-init/build.rs` の構成の決まり | P4、P3 | **別の担当**（`user/nagi-init`） | **あり**（試験用の構成だけ。製品の構成に入らないことを試験で確かめる） | 200 |
| P5 | デスクトップのタイルと選ぶ順番、タイルの名前の文言 | `user/nagi-init/src/desktop_shell_model.rs` の `ShellModel::on_key`・`render`・タイルの定数とその試験（Calendar がある配置と無い配置の両方）、`user/nagi-localization/locales/*.lang` | P4 | **別の担当**（`user/nagi-init`。文言の表は §8 の Q5） | 小さい | 150 |
| P6 | パッケージとイメージ。マニフェスト、製品版の導入一覧、試験用イメージの一覧と PID 1 の機能 | 新しいマニフェスト `org.nagi.terminal.manifest`（置き場所は P6 の担当が決める。今は `user/nagi-init/manifests/`・`apps/nagi-settings/manifests/`・`user/nagi-isolated-app/manifests/` に分かれている）、`user/nagi-init/src/linux_task24_endpoint_launch.rs` の `RELEASE_SYSTEM_PACKAGES`、`tools/linux-boot/build_main_image.py` の `APPS`・`PID1_FEATURES` | P4、P5 | **別の担当**（署名・イメージ。12/26 より後） | **あり**（署名済みパッケージの一覧） | 100 |
| P7 | Q 試験（§7）を起動試験に足す。Q-試験用のイメージを作る構成（P4b の構成の印を足したもの）も、ここで分けて作る | 起動試験のスクリプト（`tools/linux-boot/`、`build_main_image.py` の `PID1_CFGS` とは別の一覧）。ワークフローを変えるなら 12/26 より後 | P6、P4b | 起動試験の作業 | なし | 300 |

P4b の入口（2026-12-25）。構成の印 `linux_dev_terminal_session_end` を付けた製品版の PID 1 にだけ入る。印はどのイメージの作り方にも書かれておらず、`user/nagi-init/tests/terminal_session_end_contract.rs` がそれを確かめる。P7 で試験用イメージの作り方を足すときは、この試験に、その1つのファイルだけを例外として書く。入口はカーネルの起動引数で選び、引数がなければ何もしない。知らない値と二重の指定は、デスクトップを開かずに止まる。

| 起動引数 | すること | PID 1 の記録 |
|---|---|---|
| `nagi.dev_terminal_session_end=revoke-while-open` | Terminal を開いている間に F12 を押すと、サインイン中のセッションを取り消す。F12 は Terminal に届かない。取り消しに気づいて片付けるのは、製品と同じコード | `NAGI_DEV_TERMINAL_SESSION_REVOKED` |
| `nagi.dev_terminal_session_end=fail-storage-end` | ログアウトのとき、Terminal の領域の持ち主だけを、「終わり」に失敗した後と同じ状態（F-29 の `Ended`。結び付きは手放す）にする | `NAGI_DEV_TERMINAL_STORAGE_END_FAILED` |

取り消しの後、PID 1 は今の作りではロック解除の画面に戻らず、ログインの処理を終える。L-14 の「次のサインイン」は、起動し直した後に確かめる。

進め方:

- P1 と P2 は、ほかの PR を待たずに進められる。`user/nagi-terminal` の中だけで閉じる。
- P3〜P6 は別の担当が行う。この文書の §2・§3.1 の表を、その担当への依頼の材料に使う。
- P4 と P5 は同じファイル（`desktop_shell_model.rs`）に触れる。別の担当が1本にまとめてもよいが、合わせて 400 行を超えるなら分ける。
- `user/nagi-init/src/linux_release_desktop.rs` と `linux_init.rs` はほかの作業でもよく変わる（設計書 §7 の注意）。P4 は小さく保ち、ほかのアプリの起動を変える作業と同時に進めない。

## 7. 確かめる試験の項目

段階の H・L・Q は設計書 §6 と同じ意味である。H と L の結果を、Q の代わりに Linux イメージでの受入とみなさない。

どの構成で、どこから動かすか（F-26〜F-28 のため、「開発版の構成のデスクトップ」では Terminal を開けない）:

| 書き方 | 構成 | 動かし方 |
|---|---|---|
| H | ホスト | `user/nagi-terminal` や `user/nagi-init` の `cargo test` |
| L-単体 | Linux 上の同じコード | `crates/nagi-profile-volume-owner` と `user/nagi-init/src/profile_volume_notes_owner.rs` の試験（今ある `app_storage_fixture` などの形）。持ち主の失敗は試験の中で起こす |
| Q-製品 | 製品版の構成のイメージ（`tools/linux-boot/build_main_image.py`） | QEMU でデスクトップのタイルから開く |
| Q-試験用 | 製品版の構成に P4b の入口だけを足したイメージ | QEMU で、カーネルの起動引数などで入口を選ぶ（§8 の Q8） |

| ID | 内容 | 段階 | 期待する結果 | 対応する設計書の試験 | PR |
|---|---|---|---|---|---|
| L-01 | `/data` のある一時ディレクトリで製品の入口を動かし、`ls`・`mkdir`・`cat` を打つ | H | 作業領域のコマンドが動き、実パスが出ない | T-01、T-03 | P1 |
| L-02 | `/data` が無い・ファイルである・リンクである状態で起動する | H | 作業領域なしで始まり、画面に理由が出る。`ls` などは「使えない」と返し、成功と表示しない | なし | P1 |
| L-03 | 自分でフィルターを足した後に `execve`・`execveat`・`memfd_create` を呼ぶ | L | すべて拒否される | T-05 | P2 |
| L-04 | フィルターを足せない状態を作って起動する | L | 画面を描かずに終了コード 1 で終わる | T-05 | P2 |
| L-05 | Terminal の持ち主を含めて「終わり」を伝え、作り直した後にもう一度領域を渡す（L-単体）。Q-製品では L-11 で確かめる | L・Q | 領域は前のセッションから切り離され、次のセッションで同じ中身が使える | T-20a | P3 |
| L-06 | Terminal の持ち主を含めて「取り消し」を伝える（L-単体、`AppStorageOwners::revoke`）。開いている Terminal を含めた流れは L-14 で確かめる | L | Terminal の領域も取り消され、中身は消えない | T-20b | P3 |
| L-07 | Terminal の領域の用意だけを失敗させる（L-単体、`issue_profile_app_process_root_for_attached_session`）。続けてほかのアプリの領域を渡す | L | ほかのアプリの領域の用意は影響を受けない。Q-製品では、Terminal が開けないときもほかのアプリが開けることを、L-08 の後にほかのタイルを開いて確かめる | T-19 | P3、P4 |
| L-08 | イメージでデスクトップの Terminal のタイルを選んで開き、プロセスの UID、見えるファイル、開いている記述子、`/proc` の有無を記録する | Q | 専用の UID で動く。`/data` と tmpfs 以外が見えない。記述子は 0〜3 だけ（G-1・G-2 を確かめる） | T-04 | P6、P7 |
| L-09 | イメージで Terminal を開き、ファイルを作って `exit` する。もう一度開く | Q | デスクトップに戻り、次に開いたときもファイルが残っている | T-01、T-20a | P7 |
| L-10 | イメージで Terminal を開いて Escape を押す | Q | Terminal が閉じ、デスクトップに戻る | T-12 の一部 | P7 |
| L-11 | イメージで Terminal を開いて閉じ、ログアウトしてもう一度サインインし、Terminal で前に作ったファイルを見る | Q | ファイルが残っている。ほかのアプリの起動試験も通る | T-09a（§5 の読み替え）、T-18、T-20a | P7 |
| L-12 | タイルを Tab と ↑↓ でたどる | H | Settings の後、ログアウトの前に Terminal が選ばれる。フラグが無いときは Terminal が出ない | なし | P5 |
| L-13 | システム言語を英語・日本語にしてデスクトップを描く | H・Q | タイルの名前がどちらでも「Terminal」と出る（D-7） | T-17 | P5 |
| L-14 | Q-試験用のイメージで、Terminal をタイルから開いてファイルを作った後、P4b の入口で Terminal を開いたままセッションを終わらせる。Q8 で L の形を選んだときは、製品版の `launch` の表示の繰り返しを、偽のセッションを途中で無効にして動かす | Q（または L） | Terminal は新しいコマンドを受け付けずに終わり、PID 1 が Terminal の子プロセスだけを回収する。Terminal の領域の取り消しまで済み、ほかのアプリの領域の取り消しも済む。次のサインインで同じ中身が使える | T-09a（開いている間にセッションが終わる場面）、T-09b、T-20b | P3、P4、P4b |
| L-15a | L-単体で、Terminal の持ち主の「終わり」だけを失敗させ、`end_session_for_release_unlock` を呼ぶ | L | ほかの持ち主には「終わり」を伝え終わる。Q6 で b を選んだときは、ほかの持ち主は作り直され、Terminal の持ち主は「断る」状態のままになり、Terminal の領域を求めると断られる | T-19 | P3 |
| L-15b | Q-試験用のイメージで、P4b の入口で Terminal の領域の「終わり」だけを失敗させてログアウトする | Q | Q6 で決めたとおりになる（b なら、ロック解除の画面に戻り、次のサインインとほかのアプリの起動ができ、Terminal は開かず、デスクトップに戻る。理由は PID 1 の記録に残る。a なら、何も描かれていない画面で止まることを記録し、電源を切り直した後にサインインできることを確かめる） | T-19 | P3、P4b |

## 8. 決めてほしいこと

| ID | 決めること | 選択肢 | おすすめ |
|---|---|---|---|
| Q1 | 起動後の `execve`・`execveat` をどう閉じるか（§4.2） | A: Terminal が自分でフィルターを足す ／ B: PID 1 が Terminal 用の制限を足す ／ C: 両方 | **A**。`user/nagi-init` を待たずに `T-05` を満たせる。B は既存のアプリにも広げるかどうか（設計書 U-6）と一緒に決める |
| Q2 | `/data` が開けないときの Terminal の動き（§3.2） | a: 起動をやめる（終了コード 1、利用者には何も出ずデスクトップに戻る） ／ b: 作業領域なしで始め、画面に理由を出す | **b**。何が起きたかを画面で分かるようにするため。作業領域のコマンドは「使えない」と返し、成功と表示しない |
| Q3 | Terminal を開いたままログアウトできるようにするか（§5） | a: 今のまま、閉じてからログアウトする ／ b: Terminal から抜けずにログアウトできる操作を足す | **a**。ほかのアプリと同じで、PID 1 の変更が要らない。設計書の `T-09a` は「閉じてからログアウトする」（`L-11`）に読み替える。開いている間にセッションが終わったら Terminal が止まることは、開いたままのログアウトの代わりに、セッションの取り消し（`L-14`）で確かめる |
| Q4 | Escape で Terminal を閉じるか（F-14） | a: 今のまま、PID 1 が閉じる ／ b: Files などと同じく PID 1 は閉じず、`exit` だけで閉じる | **a**。Terminal は Escape を使わず、入力履歴も保存しないので、閉じて失うものは画面の表示だけ。`exit` と両方使える |
| Q5 | タイルの名前の文言をどこに置くか（§2） | a: 共通の文言の表 `user/nagi-localization` に `desktop.terminal.title` を足す（両言語とも「Terminal」） ／ b: デスクトップのコードに「Terminal」を直接書く | **a**。ほかのタイルと同じ形にそろうため。共通の文言の表に触れるので、表を変えてよいかの確認が要る |
| Q6 | Terminal の領域の「終わり」だけが失敗したときにどうするか（§5、F-17） | a: 今の決まりのまま止める。利用者には説明の出ない、何も描かれていない画面が出たままになり、電源を切り直すまで次のサインインもほかのアプリの起動もできない。この案を選ぶと、設計書 3a の条件（`T-19`、ほかのアプリの終了を止めない）の文を直す必要がある ／ b: Terminal の失敗だけを分けて扱う。ほかの領域の「終わり」が済んでいればロック解除の画面に戻る。今のコードのままでは、失敗した持ち主も作り直されて次のセッションに渡せてしまう（F-29）ので、PID 1 側に「その起動の間は Terminal の領域の受け渡しを断る」状態を足す。`AppStorageOwners::end_session_for_release_unlock` は Terminal の失敗を覚えて Terminal の持ち主だけ作り直さず、`issue_profile_app_process_root_for_attached_session` はその状態の間 Terminal を断り、`launch` は Terminal を開こうとしたときに理由を出す。ほかの領域の失敗は今までどおり止める ／ c: 止めるが、画面に理由と「電源を切り直してください」を出す | **b**。結び付きが残った Terminal の領域を次のセッションに渡さないので安全のための止め方は保てる。そのうえで、3a の条件どおりほかのアプリを止めず、#1119 のような「説明なしで止まったまま」を作らない。安全は「断る状態」を足すことで保ち、失敗の後に残る状態には頼らない。変更は P3（別の担当）で、`L-15a`・`L-15b` で確かめる。**決定（2026-12-24）:** b。ただし 0.2 では、Terminal を開こうとしたときの理由は画面に出さず、PID 1 の記録だけに残す |
| Q7 | P6（パッケージ・イメージ・署名済みの一覧）をいつ、誰が行うか | a: 12/26 より後に、署名とイメージの担当が行う ／ b: P4・P5 と同じ担当がまとめて行う | **a**。署名とワークフローは 12/26 まで変えない決まりがあるため |
| Q8 | Terminal を開いている間にセッションが終わる場面（L-14）と、領域の「終わり」の失敗（L-15b）を、どこで確かめるか（F-26〜F-28） | a: 製品版の構成に、試験用の構成でだけ作られる入口を足したイメージ（Q-試験用）で確かめる ／ b: 製品版の `launch` を偽のセッションで動かす L の試験だけで確かめる ／ c: 開発版のデスクトップに Terminal を隔離プロセスで開く道と、アプリを開いている間の取り消しの入口を足す | **a**。利用者が使う起動の流れそのもので確かめられる。入口は新しい構成の印（例: `linux_dev_terminal_session_end`）でだけ作り、製品として出すイメージに入らないことを試験で確かめる。b は G-7 が正しければ早く回せるので、a の前の段として足してもよい。c は開発版の起動の流れに隔離プロセスの道を新しく作る大きい変更になる |
