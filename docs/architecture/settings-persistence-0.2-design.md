# Settings の保存と再起動後の復元 0.2 設計書（言語・テーマ、パスワード変更）

**状態:** 調査と設計の案。利用者の決定ではない。「推測」と書いた部分は確かめていない。この文書は実装でも受入結果でもない。
**対象:** 製品版の起動イメージで、Settings で選んだ言語とテーマが保存されず、再起動後に残らない件
**作成日:** 2026-12-24（同日、独立レビューの指摘を反映）
**製品コードの変更:** なし（この文書だけを追加する）。`user/nagi-init`、Session、保存形式、署名のコードは変えない。変更が要る場所は、ファイル名と関数名で示すだけにする。

## 0. この文書の位置づけと根拠

起動試験（`tools/linux-boot/run_main_image_flow.py` の `second_boot`）では、Settings を「この版では保存できない既知の制限」として合否に入れず、画面を記録するだけにしている。この文書は、その原因を、どこまでつながっていて何が足りないかに分けて書き、言語とテーマを保存・反映・再起動後に復元するまでの設計と、パスワード変更の扱いを、別々に示す。

書き方の約束:

- **確かめた**: その場所のコードを読んで確かめたこと、またはこの文書を書くときに試験を動かして確かめたこと。どちらで確かめたかを書く。
- **推測**: コードから組み立てたが、起動イメージで動かしていないこと。
- 0.2 の受入に合格したとは書かない。

主な根拠:

| 根拠 | 読み取った内容 |
|---|---|
| `tools/linux-boot/build_main_image.py` の `PID1_FEATURES`・`PID1_CFGS`・`APPS` | 起動イメージの PID 1 は機能 `linux-settings-surface` 付きで作る。cfg `linux_task24_settings` は付けない。Settings は `apps/nagi-settings` の `nagi-settings`（機能 `linux-settings-product`）を `settings.xapp` として入れる |
| `user/nagi-init/build.rs` | release プロファイルでは cfg `nagi_release_build` が付く |
| `apps/nagi-settings/README.md` | 別プロセスの Settings には C1 の保存と同じ Session への呼び出し口がまだないので、読み書きと言語の写しを断り、パスワード変更が求められたら終了する。C1 が呼び出し口を出すまで製品の保存にはつながない |
| `docs/decisions/0066-owner-password-change.md` | パスワード変更の決まり（現在のパスワードの確認、ログイン画面と同じ失敗回数の制限、新しい salt、入れ替えの保存） |
| `docs/Nagi_OS_0.2_Linux_Acceptance_Crosswalk.md` の 0.2-M11 | M11（共通の設定サービス）の受入項目。この文書が扱うのは Settings アプリの保存で、M11 の共通サービスそのものではない |
| `docs/0.2/ACCEPTANCE_AUDIT_20261223.md` の M11 | M11.06（言語・通知・モデルが共通サービスを使う）は「ない」 |

## 1. 今どこまでつながっているか

### 1.1 起動イメージで動く経路

確かめた（コードを読んで）: 起動イメージの PID 1 には `linux_task24_settings` が付かないので、ログイン後のデスクトップは `user/nagi-init/src/linux_release_desktop.rs` の `run` と `launch` の経路になる。この経路では、アプリを1つずつ子プロセスとして起動し、そのアプリが閉じるまで `launch` の中で画面と入力を受け渡す。Settings では、Escape を PID 1 の側で受け取り（`escape_closes_application`）、アプリを閉じる。Files・Notes・Calendar では、この関数は false を返し、Escape はアプリに渡す。

確かめた（コードを読んで）: 開発用の経路（`user/nagi-init/src/linux_task24_endpoint_launch.rs` の `desktop_shell::SettingsRuntime` を組み立てる部分、`user/nagi-init/src/linux_task24_desktop_shell/settings.rs` の `DesktopSettings`）は、Settings を PID 1 の中で動かし、保存・読み込み・言語の写し・パスワード変更をすべてつないでいる。ただし cfg `linux_task24_settings` の下にあるので、起動イメージには入らない。

### 1.2 層ごとの状態（起動イメージの経路）

| 層 | 今の状態 | 場所（ファイル・関数） |
|---|---|---|
| 画面 | ある。言語（English／日本語）、テーマ（Light／Dark）、パスワード設定の行を描き、キーとポインターで選べる | `apps/nagi-settings/src/product_surface.rs` の `ProductSettings::handle_input`・`draw_product_settings` |
| 設定の値 | ある。`Preferences { locale, theme }` | `user/nagi-init/src/settings_store/preferences.rs` の `Preferences` |
| 画面と値の間 | ある。行を選ぶと `SettingsAction::Save(preferences)` が出て、`SettingsSession::update` が保存を試みる | `user/nagi-init/src/settings_store/runtime.rs` の `SettingsSession::update`・`save` |
| 保存の呼び出し口（アプリ側） | **ない**。`UnavailableSettingsProvider` が `reload` と `save` の両方で `PreferencesError::Unavailable` を返す | `apps/nagi-settings/src/lib.rs` の `UnavailableSettingsProvider`・`run_product` |
| 保存の通り道（アプリと PID 1 の間） | **ない**。Settings を起動するとき、PID 1 は Settings 用の Data の領域（`request_profile_app_process_root` の `ProfileAppProcessRootKind::Settings`）をプロセスに渡すが、保存を受け持つ PID 1 側の窓口（owner channel）は作らない。`expects_owner_channel` は Notes と Calendar だけが true | `user/nagi-init/src/linux_release_desktop.rs` の `launch` |
| 保存先（PID 1 側） | ある。C1 の Settings 用スナップショット（`ProfileSnapshotKind::Settings`）を出す関数は、起動イメージの cfg でも入る | `user/nagi-init/src/linux_initial_login_c2.rs` の `request_profile_snapshot`、`user/nagi-init/src/profile_volume_notes_owner.rs` の `issue_snapshot_for_attached_session`、`crates/nagi-profile-volume-owner/src/lib.rs` の `open_settings` |
| 保存形式 | ある。`NAGI-SETTINGS` の見出しと版、スキーマ 1、言語とテーマ、知らない項目は残す。条件付きの置き換え（revision の一致）で書く | `user/nagi-init/src/settings_store/codec.rs` の `decode`・`encode_replacement`、`preferences.rs` の `ObservedPreferences::save` |
| 読み込み | **つながっていない**。アプリを開くたびに `reload` が `Unavailable` になり、状態が `SettingsStatus::ReloadRequired` になる | `runtime.rs` の `SettingsSession::open_with_unavailable_locale` |
| デスクトップへの反映 | **ない**。`ShellModel::new(locale)` でテーマは Light に固定。`ShellModel::apply_preferences` は `linux_task24_settings` かつ release でないときだけ入る | `user/nagi-init/src/desktop_shell_model.rs` の `ShellModel::new`・`apply_preferences` |
| 後から開くアプリの言語 | ログインしたときの言語に固定。`run` が受け取った `locale` を、そのまま各アプリの `--locale` に渡す | `linux_release_desktop.rs` の `run`・`launch`、`user/nagi-init/src/linux_init.rs` の `app_receives_system_locale_argument` |
| 起動前（ログイン画面）の言語 | 登録したときに選んだ言語だけ。保存した言語を写す関数 `mirror_settings_locale` は `linux_task24_settings` の下なので起動イメージに入らない。さらに、起動のときに一度だけ読んだ言語を、同じ起動の中でログアウトしたあとの Unlock 画面と次のデスクトップにも使う（`user/nagi-init/src/linux_task24_endpoint_launch.rs` の `run_release_login` で、`recovered.system_locale()` を最初に読み、ログアウト後も同じ値で `LinuxOwnerUnlock::new` を作り直す） | `user/nagi-linux-account-verifier/src/lib.rs` の `load_system_locale`・`store_system_locale`・`publish_first_owner_with_locale`、`user/nagi-init/src/linux_initial_login_c2.rs` の `mirror_settings_locale`、`user/nagi-init/src/linux_c1_boot_recovery.rs` の `mirror_settings_locale`・`pre_login_locale` |
| パスワード変更 | **ない**。行を選ぶと `run_with_settings_runtime` がエラーを返し、`main` が終了コード 78 で終わる。PID 1 側の `change_owner_password` は `linux_task24_settings` の下 | `apps/nagi-settings/src/lib.rs` の `run_with_settings_runtime`、`apps/nagi-settings/src/main.rs`、`linux_initial_login_c2.rs` の `change_owner_password` |

確かめた（試験を動かして）: `cargo test --manifest-path apps/nagi-settings/Cargo.toml --lib` のうち、`c1_owner_absence_keeps_settings_read_write_and_secure_action_fail_closed` と `canonical_product_locale_is_displayed_when_owner_read_is_unavailable` が通った（ホストの Linux、2026-12-24、`main` 7450616）。この2つは、今の製品版が「読み込みも書き込みもしない」「パスワード変更の要求で呼び出し口を使わない」ことを確かめる試験である。

推測: `open_with_unavailable_locale` は開いた直後に `ReloadRequired` にするので、起動試験の画面では、Dark を選ぶ前から `settings.preferences.reload-required` の文言（日本語「設定再確認」、英語「Reload settings before saving.」）が出ていて、選んでもテーマが変わらないと考えられる。画面の PNG と照らしてはいない。

### 1.3 足りない接続

| 番号 | 足りないもの | 影響 |
|---|---|---|
| G-1 | Settings アプリと PID 1 の間の、保存用の窓口（Calendar の owner channel と同じ形） | 保存も読み込みもできない |
| G-2 | Settings アプリが、その窓口を使う `PreferencesPersistence` の実装 | 同上 |
| G-3 | 保存した言語を、起動前の言語の写し（`store_system_locale`）に書く経路を、起動イメージでも使えるようにすること | 再起動後のログイン画面が、保存した言語にならない |
| G-4 | デスクトップが、ログインしたときと Settings を閉じたときに保存済みの値を読み、`ShellModel` に反映すること | デスクトップのテーマと言語が変わらない |
| G-5 | 後から開くアプリへ、新しい言語を渡すこと | Settings で言語を変えても、次に開く Notes などが古い言語のまま |
| G-6 | パスワード変更の、安全な入力の経路 | 選ぶと Settings が終了する |
| G-7 | 同じ起動の中でログアウトしたあと、起動前の言語の写しを読み直すこと | ログアウト後の Unlock 画面が、保存した言語にならない |

保存形式（`codec.rs`）と保存先（C1 の Settings 用スナップショット）はすでにあるので、言語とテーマについては**保存形式を変える必要はない**。

## 2. 言語とテーマの設計

### 2.1 方針

1. 保存は、Calendar と同じく「アプリは PID 1 の窓口に頼み、PID 1 が C1 のスナップショットに書く」形にする。アプリには、パスも、オブジェクトの ID も、Session も渡さない。
2. 保存形式は今の `NAGI-SETTINGS` スキーマ 1 のまま使う。
3. PID 1 は、書く前に中身を `codec::decode` で確かめ、正しくない中身は書かない。
4. 起動前の言語の写しは、アプリが言った言語ではなく、**保存済みのスナップショットの言語**を PID 1 が読んで書く。保存していない言語が写されることをなくすためである。
5. デスクトップへの反映は、Settings を閉じたとき（Settings の worker が止まり、子プロセスを片付けたあと）に、PID 1 が保存済みの値を読み直して行う。今の製品版のデスクトップは、アプリを1つずつ開いて閉じるまで待つので、この時点で反映すれば足りる（1.1 で確かめた）。
6. 失敗しても、デスクトップは止めない。前の値のまま使い続け、Settings の画面に理由を出す。

### 2.2 保存用の窓口（新しい通信の形）

Calendar の `user/nagi-calendar/src/owner_channel.rs`（`CalendarOwnerRequest`・`CalendarOwnerReply`・`read_request`・`dispatch_request`・`write_reply`）を手本にする。4 バイトの長さと JSON の1往復で、1回の呼び出しに1つの要求だけを送り、書き込みを送り直さない。

要求（案）:

| 要求 | 中身 | 返事 |
|---|---|---|
| `Read` | なし | `Snapshot { revision, bytes }`、まだないときは `Snapshot: なし`、読めないときは `ReadUnavailable` |
| `Replace` | `expected_revision`（なし＝初めての保存）、`bytes` | `Applied { revision }`・`Conflict { current_revision }`・`Rejected`（中身が正しくない）・`NotApplied`・`OutcomeUnknown` |
| `MirrorStoredLocale` | なし | `Mirrored { locale }`・`MirrorFailed` |

- 初めての保存も `Replace`（期待値なし）にまとめる。Calendar は `CreateInitial` と `AlreadyInitialized` で初めての書き込みを一度だけに絞っているが、Settings には一度きりの初期化が要らないからである。初めての保存の結果が分からず、次に読んだときにまだない（`Missing`）と分かれば、もう一度初めから保存してよい。
- 窓口にはオブジェクト ID、プロファイル、パス、Session の指定を載せない（Calendar と同じ）。どのスナップショットかは、PID 1 が起動のときに結び付ける。
- 1回の中身の上限は、`codec.rs` の見出し 32 バイトと中身 4096 バイトの合計にする。
- `Applied` は、PID 1 が書いたあとに Session と子プロセスがまだ生きていると確かめられたときだけ返す（`user/nagi-init/src/linux_release_calendar_owner.rs` の `serve` と同じ考え）。

置き場所（案）: 新しい小さいクレート `crates/nagi-settings-owner-channel` にする。Settings アプリと PID 1 の両方が使う。理由は、`apps/nagi-settings` が `#[path]` で `user/nagi-init` のファイルを取り込んでいるため、通信の形をどちらか一方に置くと依存が入り組むからである（推測。依存の向きは実装のときに確かめる）。

### 2.3 PID 1 側の受け持ち

新しいファイル（案）`user/nagi-init/src/linux_release_settings_owner.rs` に、Calendar の `linux_release_calendar_owner.rs` と同じ形の worker を置く。

- `start(snapshot: AuthorizedProfileSnapshot, session, channel, child)` で、1つの Settings の子プロセスだけに仕える。
- `Read` は `AuthorizedProfileSnapshot::with_storage` で読む。
- `Replace` は、まず `codec::decode` で中身を確かめ、見出しの revision が「今の revision ＋1」（まだないときは 1）になっているかを確かめてから、`compare_and_replace` で書く。正しくなければ書かずに `Rejected` を返す。
- `MirrorStoredLocale` は、スナップショットを読み直して言語を取り出し、`store_system_locale` に書く。書いた言語を返す。
- 片付け: 子プロセスが終わるか、Session が取り消されると、worker は止まる（Calendar と同じ `OwnerWorker`）。Escape は保存の途中でも Settings を閉じるので、worker は、受けかけた `Replace` を書き終えるか、結果不明と決めてから止まる。2.5 の読み直しは、そのあとに行う。ログアウトのときの片付けは、今の子プロセスの片付けに含まれる（推測。Calendar と同じ流れになることを実装のときに試験で確かめる）。

`launch` での組み立て（`user/nagi-init/src/linux_release_desktop.rs`）:

1. `AppId::Settings` のとき、今の `request_profile_app_process_root(Settings)` に加えて、`authority.request_profile_snapshot(login_lease, storage, ProfileSnapshotKind::Settings)` を取る（Calendar の `calendar_snapshot` と同じ）。
2. `ProcessFilesystemPolicy` に、Settings 用の owner channel 付きの種類を足す（`user/nagi-init/src/linux_init.rs` の `ProcessFilesystemPolicy`、`brokered_calendar_with_owner_channel` と同じ形の関数、子プロセスに FD 4 を渡す部分）。
3. `expects_owner_channel` で、Settings も true にする。
4. `linux_release_settings_owner::start` を呼ぶ。

ここで変えるのは `user/nagi-init` と、Session に結び付いた保存の受け渡しである。この文書を書く作業の決まりでは変えない範囲なので、実装の担当は 7 章の K-1 で決めてもらう。

### 2.4 Settings アプリ側

`apps/nagi-settings/src/lib.rs` の `run_product` を次のように変える（案）。

- FD 4 に、つながった AF_UNIX のストリームがあれば、窓口ごしに `Read`・`Replace` を送る `SnapshotStorage` の実装を作り、それを包む `SettingsSnapshotScope`（`preferences.rs` の `pub(crate)` の trait）の実装 `OwnerChannelSettingsScope` を作る。`open` は、既存の `SettingsStore::new(OwnerChannelSettingsScope)` を返す。こうすると、保存の手順（前に読んだ revision を期待値にして `encode_replacement` の結果を書く、`ObservedPreferences`）は既存の部品をそのまま使い、書き直さない。窓口にはオブジェクト ID を載せないので、アプリ側の `SnapshotStorage` には固定の値を渡し、その値は使わない。どのオブジェクトかは PID 1 が決める。
- `mirror_locale` は `MirrorStoredLocale` を送り、返ってきた言語が画面の言語と同じなら成功にする。違えば失敗にして、今の `SettingsStatus::LocaleSyncFailed` を出す。`SettingsSession::save` は保存に成功するたびに `mirror_locale` を呼ぶので、保存の直後の写しはこれで行える。写しに失敗したあとの写し直しは、アプリではなく PID 1 が受け持つ（2.6）。
- FD 4 がなければ、今と同じ `UnavailableSettingsProvider` のままにする（窓口がない古い PID 1 と組み合わせても、黙って書かない）。

`settings_store` の各ファイル（`runtime.rs`、`preferences.rs`、`codec.rs`、`panel.rs`）は `user/nagi-init` にあるので、この変更では**取り込んで使うだけで、中身は変えない**。`SettingsSession` と `SettingsStore` は今のまま使える（`open` が返すものを差し替えるだけで、保存・読み込み・失敗表示・言語の写しの順番は今の試験 `saves_locale_and_dark_theme_through_the_owner_store_and_reopens_them` などで確かめられている）。

### 2.5 デスクトップへの反映

- ログインしたとき: `linux_release_desktop::run` の最初に、Settings のスナップショットを一度取り、`SettingsStore::reload` で読み、`ShellModel` に反映する。読めない、またはまだないときは、今の値（ログイン時の言語と Light）のままにする。
- Settings を閉じたとき: Settings の worker が止まり（2.3）、`launch` が Settings の子プロセスを片付けたあとに、同じように読み直して反映する。反映した言語を、以後の `launch` に渡す `locale` にする（G-5）。
- 変える場所: `user/nagi-init/src/desktop_shell_model.rs` の `ShellModel::apply_preferences` の cfg を、release の `linux-settings-surface` でも入るようにする。`ShellModel` の `settings` フィールドも同じ cfg（`all(linux_task24_settings, not(nagi_release_build))`）の下にあり、`apply_preferences` が true にしているので、このフィールドを製品版でも持つか、製品版では `apply_preferences` が触らないようにするかを合わせて決める。`linux_release_desktop.rs` の `run` で `locale` を変えられる値にする。
- Notes・Calendar・Files は今テーマを受け取らない（`--locale` だけ）。他のアプリのテーマは、この設計の範囲に入れない（7 章の K-4）。
- ログイン画面のテーマは、起動前の写しがないので Light のまま（7 章の K-4）。

### 2.6 起動前の言語（ログイン画面）への写し

- 写しは 2.3 の `MirrorStoredLocale` で PID 1 が行う。中で使う関数は、今の `linux_initial_login_c2.rs` の `mirror_settings_locale` と同じ（`with_ready_session` の中で `store_system_locale` を呼ぶ）。
- そのために、`mirror_settings_locale`（`linux_initial_login_c2.rs` と `linux_c1_boot_recovery.rs`）の cfg を、起動イメージの cfg でも入るようにする。
- 写しに失敗しても保存は取り消さない。保存が正本で、写しはログイン画面のためのものだからである（今の `SettingsSession::save` の考えと同じ）。
- 写し直しは PID 1 が行う。2.5 の読み直し（ログインしたときと、Settings を閉じたとき）で、PID 1 は保存済みの言語と `load_system_locale` の値を比べ、違えば `store_system_locale` で写す。今の `SettingsSession` は、開くときに保存済みの言語と `pre_login_locale`（製品版では `--locale`）を比べて写し直すが、2.5 で反映した言語を以後の `--locale` にすると、写しに失敗していても2つの値が同じになり、写し直さない。そのため、写しの値そのものと比べる PID 1 の側に、写し直しを置く。
- 同じ起動の中でログアウトしたとき: `linux_task24_endpoint_launch.rs` の `run_release_login` で、ログアウトのあと `LinuxOwnerUnlock::new` を作り直す前に、`recovered.system_locale()`（`linux_c1_boot_recovery.rs` の `pre_login_locale` → `load_system_locale`）を読み直し、その言語で Unlock 画面を作り、次のログインの `linux_release_desktop::run` にも渡す（G-7）。

### 2.7 画面に出す理由

今の `SettingsStatus` と文言の鍵（`apps/nagi-settings/src/product_surface.rs` の `status_key`）をそのまま使う。

| 状態 | いつ | 画面 |
|---|---|---|
| `SaveFailed` | `NotApplied`・`Rejected`・窓口が読めない | 保存できなかったこと（`settings.preferences.save-failed`） |
| `ReloadRequired` | `Conflict`・`OutcomeUnknown`・読み込み失敗 | 読み直しが必要なこと（`settings.preferences.reload-required`） |
| `LocaleSyncFailed` | 保存はできたが写しに失敗 | 言語の写しに失敗したこと（`settings.preferences.locale-sync-failed`） |

推測: Data の空きがないときは `NotApplied` か `OutcomeUnknown` になる。どちらになるかは C1 の書き込み（`compare_and_replace`）の返し方による。Data の空きがなくなると起動しなくなる件（Issue #1119）が直るまでは、起動試験でこの場合を確かめられない。

### 2.8 保存形式

変えない。`codec.rs` の `NAGI-SETTINGS` スキーマ 1 を使う。知らない項目を残す仕組み（`encode_replacement` の `unknown`）もそのまま使うので、後で項目を足しても今の値は消えない。

### 2.9 変える場所の一覧

| 場所 | 変えること | 作業の決まりの範囲 |
|---|---|---|
| 新しいクレート `crates/nagi-settings-owner-channel` | 2.2 の通信の形と試験 | 範囲外ではない |
| `apps/nagi-settings/src/lib.rs` の `run_product`、新しい `OwnerChannelSettingsProvider` | 2.4 | 範囲外ではない（`#[path]` で取り込んだ `user/nagi-init` のファイルは変えない） |
| 新しい `user/nagi-init/src/linux_release_settings_owner.rs` | 2.3 の worker | `user/nagi-init` |
| `user/nagi-init/src/linux_release_desktop.rs` の `launch`・`run` | 2.3 の組み立て、2.5 の反映 | `user/nagi-init`、Session に結び付いた受け渡し |
| `user/nagi-init/src/linux_init.rs` の `ProcessFilesystemPolicy` と、FD 4 を渡す部分 | 2.3 | `user/nagi-init` |
| `user/nagi-init/src/desktop_shell_model.rs` の `ShellModel::apply_preferences` と `settings` フィールドの cfg | 2.5 | `user/nagi-init` |
| `user/nagi-init/src/linux_initial_login_c2.rs`・`linux_c1_boot_recovery.rs` の `mirror_settings_locale` の cfg | 2.6 | `user/nagi-init`、Session |
| `user/nagi-init/src/linux_task24_endpoint_launch.rs` の `run_release_login`（ログアウト後の言語の読み直し） | 2.6 | `user/nagi-init`、Session |
| `user/nagi-init/src/linux_release_desktop.rs` の `run`・`launch`（保存済みの言語と写しを比べて写し直す） | 2.6 | `user/nagi-init`、Session |
| `tools/linux-boot/run_main_image_flow.py` の `first_boot`・`second_boot` | 4 章の起動試験 | 試験の手順（ワークフローを変えるかは K-3） |

署名のコード、Settings のマニフェスト（`apps/nagi-settings/manifests/org.nagi.settings.manifest`）、保存形式は変えない。Calendar のマニフェストにも権限の項目はなく、owner channel にマニフェストの権限は要らない（確かめた、コードを読んで）。

## 3. パスワード変更

言語とテーマとは分けて扱う。パスワードは秘密なので、通り道と画面の作り方が違うからである。

### 3.1 今の状態

確かめた（コードを読んで）:

- 製品版の Settings では、「パスワード設定」の行を選ぶと `ProductSettingsAction::PasswordChangeRequested` が出て、`run_with_settings_runtime` がエラーを返し、`main` が終了コード 78 で終わる。画面に理由は出ない。
- アプリと PID 1 の間の画面の通り道（`crates/nagi-desktop-surface-contract`）には、秘密の文字を入れるための入力の種類がない（`run_with_settings_runtime` の注記）。
- PID 1 側には、ADR 0066 の決まりどおりの変更処理（`linux_initial_login_c2.rs` の `change_owner_password`）と入力画面（`user/nagi-init/src/settings_store/password.rs` の `PasswordPanel`）があるが、どちらも `linux_task24_settings` の下で、起動イメージには入らない。

### 3.2 案の比較

| 案 | 中身 | よい点 | よくない点 |
|---|---|---|---|
| P-1 | Settings は「パスワードを変えたい」と窓口で頼むだけにする。PID 1 が、ログイン画面と同じく自分で入力画面（`PasswordPanel`）を出し、`change_owner_password` を呼ぶ。Settings には結果の種類だけを返す | アプリのプロセスがパスワードを一度も見ない。ADR 0066 の決まりと既存の処理をそのまま使える | PID 1 がアプリの画面の上に自分の画面を出す切り替えが要る。`user/nagi-init` と Session の変更になる |
| P-2 | 画面の通り道に文字入力を足し、Settings が入力を受けて、窓口で PID 1 に送る | 画面は Settings の中で完結する | アプリのプロセスがパスワードを持つ。通り道（`nagi-desktop-surface-contract`）と、秘密を運ぶ窓口の両方を新しく作る。境界が弱くなる |
| P-3 | パスワード変更だけの、別の署名済みシステムアプリを作る | 境界ははっきりする | パッケージ・起動・署名の対象が1つ増え、作業が一番大きい |

### 3.3 おすすめ

P-1。アプリのプロセスに秘密を渡さずに済み、すでにある処理を使えるからである。

それまでの間の小さい手直し（案）: Settings が終了しないようにし、「この版ではここから変えられない」ことを画面に出す（`apps/nagi-settings/src/lib.rs` の `run_with_settings_runtime` の `PasswordChangeRequested` の扱い、文言は `user/nagi-localization`）。これは `apps/nagi-settings` の中だけの変更である。文言を足す場所が `user/nagi-localization` でよいかは K-5。

### 3.4 変える場所（P-1）

- 窓口に要求 `RequestPasswordChange` を足す（2.2 のクレート）。返事は結果の種類（`PasswordResult` の Changed・WrongCurrent・Wait・Same・Invalid・Unavailable・OutcomeUnknown）だけで、秘密は載せない。
- PID 1 側: `linux_release_desktop.rs` の `launch` の画面の受け渡しの中で、要求を受けたら `PasswordPanel` を PID 1 の画面として出し、終わったら Settings の画面に戻す。`linux_initial_login_c2.rs` の `change_owner_password` の cfg を起動イメージでも入るようにする。
- この部分は `user/nagi-init` と Session と、認証の記録の書き換えに触れる。設計の細部（画面の切り替え、Escape の扱い、失敗回数の制限の共有、PID 1 の入力画面をアプリが描いた似た画面と見分ける手がかり）は、別の設計書に分けることをすすめる（K-2）。アプリは同じ見た目の画面を描けるので、見分ける手がかりがないと、偽の画面にパスワードを入れてしまうおそれがある。

## 4. 確かめる試験の項目

### 4.1 ホストの試験

| 番号 | 確かめること | 置き場所（案） |
|---|---|---|
| H-1 | 窓口の要求と返事を符号にして戻すと同じになる。知らない項目、上限を超える中身、長さの合わない枠は断る | `crates/nagi-settings-owner-channel` |
| H-2 | `Replace` で、正しくない中身（見出しの壊れ、版の違い、revision が「今＋1」でない）を書かずに `Rejected` を返す | 同上と PID 1 側の worker |
| H-3 | revision が合わないと `Conflict`、書いた結果が分からないと `OutcomeUnknown` になり、Session か子プロセスを失ったあとに `Applied` を返さない | PID 1 側の worker |
| H-4 | `MirrorStoredLocale` は、アプリが言った言語ではなく保存済みの言語を写す | PID 1 側の worker |
| H-4b | 写しに失敗したあと、Settings を閉じたとき、またはもう一度ログインしたときに、PID 1 が保存済みの言語と写しの違いに気づいて写し直す | `user/nagi-init` |
| H-4c | 保存の途中で Escape で閉じても、worker が書き込みの結果（書けた、または結果不明）を決めてから止まり、そのあとの読み直しが保存済みの値を返す | `user/nagi-init` |
| H-5 | Settings アプリが、窓口ごしに日本語と Dark を保存し、開き直すと戻る（今の `saves_locale_and_dark_theme_through_the_owner_store_and_reopens_them` を、socketpair ごしにして `SettingsStore` を使ったもの） | `apps/nagi-settings` |
| H-6 | FD 4 がないときは、今と同じく読み書きせず `ReloadRequired` になる（今の `c1_owner_absence_keeps_settings_read_write_and_secure_action_fail_closed` を残す） | `apps/nagi-settings` |
| H-7 | デスクトップが、保存済みの値を `ShellModel` に反映し、読めないときは前の値のまま動く | `user/nagi-init` |
| H-8 | パスワード設定を選んでも Settings が終了せず、理由が画面に出る（3.3 の手直し） | `apps/nagi-settings` |

### 4.2 起動試験（QEMU）

| 番号 | 手順 | 合格の条件 |
|---|---|---|
| B-1 | 1回目の起動で登録し、Settings で日本語と Dark を選んで閉じる | デスクトップがすぐ日本語と Dark になる。次に開く Notes も日本語 |
| B-2 | 同じ Data で再起動する | ログイン画面が日本語。ログイン後のデスクトップが日本語と Dark。Settings を開くと日本語と Dark が選ばれていて、`settings.preferences.reload-required` の文言（日本語「設定再確認」、英語「Reload settings before saving.」）が出ない |
| B-3 | B-2 のあと、Data の中の Settings のスナップショットを読む（#1121 の、保存した文字を Data から読む確認と同じやり方） | 見出しが `NAGI-SETTINGS` で、言語が `ja-JP`、テーマが dark |
| B-4 | 英語と Light に戻して再起動する | ログイン画面とデスクトップが英語と Light に戻る |
| B-5 | 同じ起動の中で、Settings で言語を変えてからログアウトし、もう一度ログインする | ログアウト後の Unlock 画面が新しい言語になっている。ログイン後のデスクトップと Settings にも値が残っている |
| B-5b | Settings で保存した直後に Escape で閉じる | デスクトップが保存済みの値を反映する。再起動後も同じ値 |
| B-6 | Data の空きがない状態で保存する（#1119 が直ってから） | 画面に「保存できなかった」が出て、デスクトップは前の値のまま。空きを戻すと保存できる |
| B-7 | パスワード設定を選ぶ | Settings が終了しない（3.3 の手直しのあと）。P-1 のあとは、変更して再起動すると新しいパスワードで入れ、古いパスワードでは入れない。現在のパスワードを間違えると、ログイン画面と同じ失敗回数に数えられる |

B-1〜B-5 が通ったら、`run_main_image_flow.py` の `second_boot` の「保存できない既知の制限」の扱いをやめ、Settings を合否に入れる。ワークフローを変える時期は K-3。

## 5. 小さい PR への分け方

各 PR はおよそ 600 行までにする。行数は推測。

| 順 | PR | 中身 | 行数の目安 | `user/nagi-init` などに触れるか |
|---|---|---|---|---|
| 1 | この文書 | 調査と設計 | 約 300 | 触れない |
| 2 | 窓口の形 | `crates/nagi-settings-owner-channel` と H-1 | 300 | 触れない |
| 3 | Settings アプリの窓口対応 | `OwnerChannelSettingsProvider`、FD 4 の受け取り、H-5・H-6 | 300 | 触れない（取り込んでいるファイルは変えない） |
| 4 | パスワード行の手直し | 終了しないで理由を出す、H-8 | 100 | 触れない |
| 5 | PID 1 側の窓口 | `linux_release_settings_owner.rs`、`ProcessFilesystemPolicy`、`launch` の組み立て、H-2〜H-4・H-4c | 500 | 触れる（`user/nagi-init`、Session に結び付いた受け渡し） |
| 6 | デスクトップへの反映と起動前の言語 | `ShellModel::apply_preferences` の cfg、`run` の `locale`、`mirror_settings_locale` の cfg、PID 1 の写し直し、`run_release_login` のログアウト後の読み直し、H-4b・H-7 | 350 | 触れる（`user/nagi-init`、Session） |
| 7 | 起動試験 | B-1〜B-5 を `run_main_image_flow.py` に入れる | 200 | 試験の手順。ワークフローも変えるなら K-3 |
| 8 以降 | パスワード変更 P-1 | 別の設計書と実装 | — | 触れる |

PR 2〜4 は、PID 1 の変更（PR 5）より先に入れてよい。PID 1 が FD 4 を渡さないうちは、Settings は今と同じく読み書きしないからである。

## 6. 推測と、まだ確かめていないこと

- 起動試験の画面で「読み直しが必要」と出ていることは、画面の PNG で確かめていない（1.2）。
- Settings のプロセスに渡している Data の領域（`ProfileAppProcessRootKind::Settings`）と、C1 のスナップショット（`ProfileSnapshotKind::Settings`）は、どちらも `AppStorageKind::Settings` の同じ領域を指す。両方を同じ起動で取ることは Calendar で行っているので問題ないと考えるが、Settings で試してはいない。
- 窓口の形を新しいクレートに置くことの依存の向き（2.2）。
- ログアウトとセッションの取り消しのときに、Settings の worker が Calendar と同じく止まること（2.3）。
- Data の空きがないときの返事の種類（2.7）。
- PR の行数（5 章）。

## 7. 決めてほしいこと

| 番号 | 決めること | 選択肢 | おすすめ |
|---|---|---|---|
| K-1 | PID 1 側（5 章の PR 5・6）を、誰がいつ作るか。`user/nagi-init` と Session に触れる | (a) この作業の決まりに、2.9 の表の場所だけの例外を認める (b) `user/nagi-init` の担当（別の担当）が作る (c) 今は作らない | (b)。Terminal の保存領域の片付け（D-10）と同じ扱いで、PR 2〜4 は先に進められる |
| K-2 | パスワード変更の作り方 | P-1・P-2・P-3（3.2） | P-1。細部（入力画面の見分け方を含む）は別の設計書に分ける |
| K-3 | 起動試験で Settings を合否に入れる時期 | (a) PR 5・6 が入ったらすぐ (b) 12/26 以降のワークフロー変更とまとめる | (b)。ワークフローを変えない期間の約束に合わせる |
| K-4 | テーマをどこまで効かせるか | (a) デスクトップと Settings だけ (b) Notes・Calendar・Files にも渡す (c) ログイン画面にも写す | (a)。他のアプリはテーマを受け取る仕組みがまだなく、別の件にする |
| K-5 | パスワード行の手直し（3.3）の文言を足す場所 | (a) `user/nagi-localization` に足す (b) Settings アプリの中に置く | (a)。英語と日本語を同じ扱いにする決まり（`docs/architecture/language-architecture.md`）に合わせる。ただし `user/nagi-localization` への移し替えは利用者の確認が要るという前の約束があるので、足してよいかを確かめたい |
