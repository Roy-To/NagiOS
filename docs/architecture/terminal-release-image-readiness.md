# Terminal を正式な構成の起動イメージに入れる準備（M05.05・M27.05）

**状態:** 調査と計画の案（PROVISIONAL）。製品コードは変えていない。起動も、ビルドもしていない。受入に合格したことを示すものではない。
**作成日:** 2027-01-02
**調べた版:** 最初は main `a5f1a391`。2027-01-03 に main `a002d763`（#1713・#1715・#1728・#1698 を含む）で読み直した。コードを読んで確かめたことだけを「確かめた」と書く。
**範囲:** Terminal だけ。Home と通知は[正式な構成の起動イメージの設計](release-image-composition-0.2.md)が扱う。正式な鍵、署名、配布物は扱わない。
**前の設計:** [Terminal 0.2：起動画面から開くまでの設計](terminal-0.2-launch-design.md)（以下「起動の設計」）、[DEC-130](../product-decisions/DEC-130-terminal-0.2-scope.md)

## 1. 結論

- Terminal の機能は製品コードに入っている。足りない権限はない。
- 正式な構成に入らない理由は、組込みパッケージの一覧の条件と、イメージを作る側の指定である（§2）。
- 先に要るとしていた、組込みアプリを System から読む変更（P-3、#1713）は main に入った。入れる前に残るのは、キーの回数に頼る起動試験の直し（§5）と、組込みパッケージの一覧を変える担当の決定（§7 の R-1）。
- 入れた後に、製品 Linux での確認が残る（§5）。

## 2. 開発用だけになっている所

| 場所 | 今の状態 |
|---|---|
| `user/nagi-init/src/linux_task24_endpoint_launch.rs` の `RELEASE_SYSTEM_PACKAGES` | `terminal.xapp` は `all(nagi_dev_terminal_input_acceptance, feature = "linux-terminal-app")` のときだけ入る。この cfg を使う製品コードはここだけ |
| `tools/linux-boot/build_main_image.py` | `--include-terminal` のときだけ、パッケージ、機能 `linux-terminal-app`、上の cfg を足す |
| `tools/linux-boot/build_task24_acceptance_elf.sh --release` | 機能の一覧に `linux-terminal-app` がない |

デスクトップのタイルと起動の分岐は、機能 `linux-terminal-app` だけで決まる。したがって、機能だけを付けて一覧に入れないと、押しても開かないタイルが出る。**機能と一覧は必ず同じ変更で入れる。**

`nagi_dev_terminal_input_acceptance` は試験用の入力や記録を足さない。一覧の条件から外しても、開発用の抜け道が正式な構成に入ることはない。別の cfg `linux_dev_terminal_session_end`（F12 での取り消しなど）は開発用のままにする。`user/nagi-init/tests/terminal_session_end_contract.rs` と `tools/linux-boot/task24_release_gate.py` が、その混入を断る。

## 3. 権限

| 項目 | 確かめたこと |
|---|---|
| manifest | `org.nagi.terminal.manifest` に `grant=` はない。`test_build_main_image.py` がこれを確かめる |
| UID | 専用の 65528。ほかの製品の UID と重ならない（`settings_calendar_and_terminal_use_unique_nonroot_product_identities`） |
| 保存領域 | Terminal だけに渡る専用の領域（`terminal_storage_is_attached_only_for_terminal`）。保存形式に種類を足すことは DEC-130 の D-9 で決定済み |
| PID 1 との別の通信路 | ない |
| 別のプログラムの起動 | Terminal が最初に自分で `execve`・`execveat`・`memfd_create` を拒否する。できなければ画面を描かずに終わる |

正式な構成のために権限を足す必要はない。

正式な構成の組込みパッケージは、Home（#1715）を含めて今6個。Terminal を足すと7個で、System から受け入れる数の上限（`nagi_package::MAX_SLOTS` = 8）に収まる。

## 4. 監督と起動

| 場面 | 今の動き（確かめたこと） | 足りないもの |
|---|---|---|
| `exit`・Escape で閉じる | PID 1 が回収し、デスクトップに戻る | なし |
| ログアウトで Terminal の領域だけが閉じられない | ほかのアプリは続く。次の起動まで Terminal だけを断る | 断った理由は PID 1 の記録にだけ出る。画面には出ない |
| Terminal が起動できない、異常終了する | 回収してデスクトップに戻る。自動で再起動しない | 画面に何も出ない。全アプリに共通で、M28.07 の範囲。Terminal だけの表示は作らない |
| 今ある Data で、初めて Terminal 入りの System を起動する | PID 1 は `terminal.xapp` を System から読み、Data には書かない（P-3）。パッケージの導入で Data の空きが足りなくなることはない | 製品 Linux での確認 |
| System の中の `terminal.xapp` が壊れている、署名や manifest が合わない | `restore_release_system_packages` がエラーを返し、ログインに進まない。ほかの組込みアプリと同じ | なし。この検査は弱めない |
| A/B の巻き戻しで、Terminal のない System に戻る | 組込みの一覧は System ごとに決まる。Terminal の領域を消す処理はこの経路にない | P-3 の Host の試験（`each_system_runs_its_own_built_in_packages_across_update_and_rollback`）は、両方の System の組込みアプリの種類が同じ場合だけを見る。片方にだけあるアプリの場合を足す |

Data の予備（#1698、main に取り込み済み。[設計](data-start-reserve.md)）との関係: Terminal は PID 1 を通さず、`/data` に直接書く。プロセスの uid は 65528 で、Data のマウントが予約分を使ってよいとする uid（`resuid=65534`）ではない。このため Terminal の保存は予約分を使えない見込みである。**起動しての確認はしていない。**

## 5. 試験

### 5.1 入れる前に直すもの

Terminal のタイルは Settings の後、Home とログアウトの前に入る。Tab でログアウトへ進む試験は、キーを1回多く押す必要がある。機能を既定にすると、次が別のタイルを選ぶ。

- `run_main_image_flow.py` の `sign_out` と `exercise_home`（Settings の次を Home またはログアウトとみなす）
- `run_main_audit_checks.py` の Settings の後のログアウト
- `run_main_image_scenarios.py` と `run_main_image_longrun.py` の、Settings からログアウトへ進む所

Home を入れたイメージでは、Home が Terminal の後に来るので、Home を開く所も1つずれる。

回数を1つ増やすのではなく、イメージに入っているアプリの一覧から回数を求める形に直す。Terminal のない古いイメージでも同じ試験を使えるようにするためである。`test_build_main_image.py` の「開発用の指定があるときだけ入る」という試験は、「いつも入り、grant がない」に置き換える。`test_home_image_uses_the_release_pid1_configuration` は、イメージと正式な構成の機能の一覧が同じことを確かめるので、両方に同時に足さないと失敗する。

### 5.2 入れた後に製品 Linux で確かめるもの

ID は起動の設計 §7 と設計書 §6 のもの。

| 確かめること | ID | 今の根拠 |
|---|---|---|
| 開く、`echo`・`mkdir`・`ls`・`exit`、同じ Data での再起動（英日、キーとポインター） | L-09 | `run_terminal_input.py` が開発用のイメージで合格（run 52491276717、`63da1a59`）。その後 Terminal が変わったので、取り直しが要る |
| Escape で閉じる | L-10 | 場面がない |
| ログアウトし、もう一度サインインしても中身が残る | L-11、T-20a | 場面がない（今あるのは再起動だけ） |
| 専用の UID、見えるファイル、開いている記述子、`/proc` がないこと | L-08、T-04 | Host と Linux Host の試験だけ |
| Terminal を強制終了しても、ほかのアプリが続く | T-12 | 場面がない |
| ほかの組込みアプリの起動試験が、Terminal を足した後も通る | T-18 | 5.1 の直しの後にできる |
| Terminal の領域の「終わり」だけが失敗する | L-15b、T-19 | `a_failed_terminal_logout_refuses_only_terminal_until_restart` など、Linux Host の試験だけ。開発用の入口を持つ別のイメージが要る |

## 6. 入れる順番

1. **済み。** P-3（#1713）。組込みアプリを、検証済みの System から読む。Home（#1715）と通知（#1728）も main に入った。
2. 起動試験を、アプリの一覧から Tab の回数を求める形に直す。2027-01-03 の時点で、`run_main_image_scenarios.py` は #1700・#1727 が、`run_terminal_input.py` は #1567 が変えている（どれも未取り込み）ので、それらの後に行う。`run_main_audit_checks.py` は、Notes の監査の同じ直しを #1707 と #1733 が別々に出していて、同じ4ファイルで競合する。両方の取り込みは待たない。担当が1本にまとめた方が main に入った後に行う。
3. R-1 の担当が決まった後、一覧の条件と機能の指定を、1本の PR で変える。使い捨ての鍵でイメージを組み立て、`terminal.xapp` が入ることを確かめる。
4. §5.2 の場面を足し、起動を受け持つ担当に渡す。

3 で変える所は次のとおり。最初の2つのファイルは #1727 も変えているので、その後に行う。

| ファイル | 変えること |
|---|---|
| `linux_task24_endpoint_launch.rs` | 条件を `feature = "linux-terminal-app"` だけにする |
| `build_main_image.py` | `APPS` に Terminal を、`PID1_FEATURES` に機能を入れる。`--include-terminal` と cfg をなくす |
| `build_task24_acceptance_elf.sh` | release の機能の一覧に `linux-terminal-app` を足す |
| `user/nagi-init/build.rs` | 使わなくなった cfg の宣言を外す |
| `boot-trust-and-system-updates.md` | 組込みパッケージの表に `terminal.xapp` を足す。今の表には Home もまだない |

`.github/workflows/qemu-pinned-candidate.yml` は `--include-terminal` を渡している。引数をなくすと、この workflow の変更も要る。workflow を変えずに済ませるなら、引数を受け取るが何もしない形で残す。

## 7. 決める必要があること

| ID | 決めること | 選択肢 | おすすめ |
|---|---|---|---|
| R-1 | 組込みパッケージの一覧（`RELEASE_SYSTEM_PACKAGES`）に Terminal を足す変更を、だれが行うか | a: この作業の担当 ／ b: 署名とイメージを受け持つ別の担当（起動の設計の P6・Q7 のとおり） | **未決定。** この文書の案は a（下の説明） |
| R-2 | `--include-terminal` の扱い | a: 受け取るが何もしない形で残す ／ b: workflow と一緒になくす | **a**。workflow を変えずに済む |

**R-1 と起動の設計の食い違い。** 起動の設計は、この一覧・`APPS`・`PID1_FEATURES` の変更（P6）の持ち主を「別の担当（署名・イメージ）」とし、Q7 でも a（署名とイメージの担当が行う）をすすめている。R-1 の a はこれと食い違う。a を案とする理由は、機能と一覧を同じ変更で入れないと、押しても開かないタイルが出ることである。ただし b でも、その担当が両方を1本の PR で変えれば同じことができる。

担当が決まるまでは P6 の割当が有効で、a は承認されていない。a に決まったときは、起動の設計の P6 と Q7 も同じ変更で直す。どちらの場合も、正式な鍵と署名はこの作業に含めない。
