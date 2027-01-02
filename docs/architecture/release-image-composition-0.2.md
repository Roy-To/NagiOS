# 正式な構成の起動イメージに入れる機能（0.2、M05.05）

状態：**Home と通知は実装済み（起動は未確認）。手元の AI は未着手。Terminal は OP2 の担当。** 基準は main `a5f1a39119`。コードを読んで確かめた。起動して確かめたことはない。

macOS Host で、使い捨ての鍵に差し替えたソースの写しから正式な構成の PID 1 を組み立て、中身を調べた。Home の manifest が入り、`home.resources.search` と CI が調べる開発用の目印は入っていなかった。製品の鍵と違う鍵のまま作ると、PID 1 は入力を拒むだけのものになり、アプリの表ごと消える。**この確認をするときは、先に `login.xapp` が中にあることを確かめる。**

「正式な構成」は、`tools/linux-boot/build_task24_acceptance_elf.sh --release` が作る PID 1 の構成（`nagi_release_build`、`nagi_dev_*` なし）を指す。`build_main_image.py` は、同じ構成の PID 1 とアプリを、**使い捨ての鍵**で起動できるイメージにまとめる。正式な鍵、署名、公開、配布物はここでは扱わない。

## 1. 今、開発用の切り替えがないと入らないもの

| 機能 | 入れるための切り替え | 開発用だけになっている理由 | 正式な構成に足りないもの |
|---|---|---|---|
| Home | `linux-home-app` と `nagi_dev_home_input_acceptance` | プログラムは前者だけで入る。後者は、PID 1 のパッケージの表に Home を載せるかどうかだけを決めていた。画面の入力試験のために足した切り替えが残ったもの | 表の条件から開発用の切り替えを外すこと。**この変更で行う** |
| Home からのファイル名・メモの検索 | 上に加えて `nagi_dev_home_search_acceptance` | `home.resources.search` を宣言した manifest が開発用のものしかない | **判断が要る。** 正式な Home の manifest にこの許可を足すか。足しても、利用者の同意がなければ検索できない（ADR 0076 の 3） |
| 通知（保存と Home での表示） | `linux-notification-owner` | 名前のとおりの機能で、開発用の切り替えは要らない。正式な機能の一覧に載っていないだけ。`nagi_dev_notification_reboot` は試験用の読み戻しで、製品の動きには関係しない | 一覧に足すこと（**実装済み**）。起動での確認。根拠の文書（`2026-12-28-notification-and-background-job-runtime.md`、`2026-12-28-m14-home-notifications-m11-settings-sources.md`）は「proposed」のまま |
| Terminal | `linux-terminal-app` と `nagi_dev_terminal_input_acceptance` | Home と同じ形 | OP2 の担当。ここでは扱わない |
| 手元の AI（Home の Ask） | `nagi_dev_local_ai` | モデルの置き場所と、それを読む仕組みが開発用の媒体を前提にしている | 正式なモデルの媒体、監督、資源の上限。いちばん大きい |

次のものは試験のための抜け道なので、正式な構成には**入れない**：`nagi_dev_sdk_sample`、`nagi_dev_ab_identity`、`nagi_dev_notification_reboot`、`nagi_dev_home_focus_witness`、`nagi_dev_optional_child_failure`、`nagi_dev_package_bootstrap_interrupt`、`nagi_dev_servo_media`。

## 2. 機能ごとの権限・監督・試験

### Home

- **権限**：承認済みの `org.nagi.home.manifest` のまま。`apps.discover` と `apps.launch` だけ（ADR 0076）。足さない。
- **パッケージ**：ほかの組込みアプリと同じ表に載せる。署名、manifest、SHA-256 の確かめ方は変えない。
- **監督**：PID 1 が、ほかのアプリと同じ経路で1つずつ起動し、終わりを待って片付ける。Home が失敗しても、デスクトップに戻る。
- **Ask**：手元の AI が入っていないので、質問の入口（Q の案内とキー）は出ない。入口は、PID 1 が開発用の引数を付けて Home を起動したときだけ出る。
- **検索**：許可を宣言していないので、ファイル名とメモの検索は出ない。アプリの検索はできる。
- **試験**：`test_home_image_uses_the_release_pid1_configuration` が、`--include-home` の PID 1 と正式な構成の機能の一覧が同じで、`nagi_dev_*` を1つも渡していないことを確かめる。起動は、既にある `--include-home` の5アプリの通しで確かめられる。

### 通知

- **権限**：アプリに新しい許可は要らない。出すのは PID 1 自身の「ログインの準備ができた」という知らせだけで、Home のプログラムには渡さず、デスクトップが Home の画面の中に描く。
- **初期値**：Home での表示は、利用者が設定で入れるまで出ない。
- **失敗したとき**：持ち主を作れない、または書けないときも、ログインとデスクトップは続く（記録だけ残す）。
- **保存**：起動してログインするたびに、Data の通知の保存場所（1人に1つ）を1件足した内容で書き直す。1人 256 件、128 KiB（4 KiB のブロックで 32 個）まで。いっぱいになると古いものから消える。書くのは PID 1 自身なので、アプリの保存の上限（#1698）には入らない。#1698 が起動1回に見込む 256 ブロックには、この分を数えていない。上限の 32 個を足して収まるかは、起動での確認のときに測る。
- **試験**：`test_home_image_uses_the_release_pid1_configuration` が、通知を含む機能の一覧が正式な構成と同じであることを確かめる。発行・既読・却下と再起動の確認は開発用の読み戻しを使っている。正式な構成では Home での表示を画面で確かめる。

## 3. 順番

1. **Home**。通知を見せる場所でもあるので先に入れる。**組込みアプリを System から読む変更（#1713）の後に取り込む。** 先に取り込むと、今ある Data に Home のパッケージを書き込むことになり、空きが足りないと起動が止まりうる。
2. **通知**。正式な機能の一覧に `linux-notification-owner` を足す。Home の後に取り込む。
3. **Home からの検索**。manifest の判断の後。
4. **手元の AI**。別の設計が要る。

Terminal は OP2 が並行して進める。

## 4. 残っていること

- 毎日の起動確認（`qemu-main-boot.yml`）は、Home なしのイメージを作る。**Home を入れたイメージを標準にするには、workflow と、4アプリを前提にした通しの試験の変更が要る**。それまでは `--include-home` で選ぶ。
- この変更より前の版のソースを、新しい `build_main_image.py --include-home` で作ると、PID 1 の表に Home が載らない。Home を開く所で失敗し、合格にはならない。古い版は、その版の道具で作る。
- `build_main_image.py` が渡す `linux_dev_*` の名前の設定は、正式な構成のスクリプトも渡している。`nagi_release_build` のときは働かず、CI の `task24-release-dev-entry-gate` が、開発用の目印がプログラムに残っていないことを確かめている。
