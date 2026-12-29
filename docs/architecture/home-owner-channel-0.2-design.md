# Home 専用の通信路の契約案（0.2）

状態：**方向は決定。契約は未確定。** 5章の H-1〜H-5 は 2026-12-25 に決まった（H-2 は本人の承認）。名前・数字・JSON の形は、境界のレビューと最終確認が済むまで製品で使わない。基準は main `7efeaabfc1` と、2026-12-25 に取り込まれた #1166（Home の実行ファイルと画面、merge `74153e23d7`）。

## 1. 目的と範囲

Home の製品の実行ファイル（#1166）は、アプリの一覧を受け取る道も、選んだアプリを伝える道も持たない。この文書は、PID 1 が Home だけに渡す通信路を1本決める。

方向として決まっていること（2026-12-24・25）:

- 通信路は PID 1 が Home を起動するときに渡す。Calendar と、Draft #1158 の Settings と同じ形にする。
- `search@1` は変えず、別の契約を版 1 で作る。
- 一覧の問い合わせ、「開く」、検索を同じ通信路に入れる。
- Home は AppId を1つ送って終わる。PID 1 は Home を回収してから、今の `launch` でそのアプリを起動する。
- 入口は、今のデスクトップのタイル1つ。
- Files の候補は PID 1 の中、Notes の候補は権限を絞った子プロセスで作る。本文の抜粋は返さない。

この文書で扱わないもの：Notes の候補を作る子プロセスの中身、結果の文書を開く操作、日本語の入力、Home の起動・パッケージ・UID の実装。

## 2. 今のコードで確かめたこと

| ID | 確かめたこと | 場所 |
|---|---|---|
| F-1 | アプリの子プロセスは、画面を fd 3、持ち主との通信路を fd 4 で受け取る | `user/nagi-init/src/linux_init.rs` の `APP_OWNER_CHANNEL_FD`、`user/nagi-calendar/src/product.rs` の `take_inherited_owner_fd4` |
| F-2 | Settings の通信路の型は、4バイトの長さ（ビッグエンディアン）と JSON。1通 32 KiB まで。知らない欄と足りない欄は拒否する。版の欄はない | `crates/nagi-settings-owner-channel/src/lib.rs` |
| F-3 | 導入済みの一覧は、`PackageSecurityProvider::list_installed` で取れる。最大 8 件（`MAX_SLOTS`）。ID と名前は各 64 バイトまで | `user/nagi-init-package-provider/src/package_trust.rs`、`user/nagi-package/src/lib.rs` |
| F-4 | 導入済みの一覧には `org.nagi.login` も入る。製品版が導入するのは login・notes・files・settings・calendar の5つ | `user/nagi-init/src/linux_task24_endpoint_launch.rs` の `RELEASE_SYSTEM_PACKAGES` |
| F-5 | 製品版の `launch` は `AppId` ごとの決め打ちの表で起動先を選ぶ。導入済みでも、表にないアプリは起動できない | `user/nagi-init/src/linux_release_desktop.rs` の `launch` |
| F-6 | デスクトップが同時に動かすアプリは1つ。`launch` は、子の回収が済むまで戻らない | 同じファイルの `run`・`launch` |
| F-7 | Home の一覧は、`apps.launch` の能力がないと「開けない」と表示する。検索の能力の名前は `search.query`・`files.search` で、Files の manifest が宣言している。`apps.launch` を宣言する manifest はない | `user/nagi-home-search/src/registry.rs`、`user/nagi-isolated-app/manifests/org.nagi.files.manifest` |

## 3. 契約の案（版 1）

### 3.1 枠

F-2 と同じ枠を使う。1通の上限は 64 KiB（長さの4バイトを含む）。違反（長さ 0、上限超え、JSON の誤り、知らない欄、足りない欄、`version` が 1 以外）を受け取った側は、返事をせずに通信路を閉じる。

- 要求は Home からだけ送る。PID 1 は、要求1つに返事を1つ返す。
- 要求には `version` と `request_id`（1 以上で、送るたびに増える）を必ず入れる。返事は同じ `request_id` を持つ。
- Home は、返事を待っている間は次の要求を送らない。例外は `search` を待っているときだけで、どの要求でも送れる（3.4 の取消）。この例外以外で重ねて送るのは違反とする。
- 利用者・プロファイル・Session・パスを表す欄は持たない。PID 1 が、通信路を渡した子と Session に結び付けて決める。

### 3.2 アプリの一覧

```json
{"version":1,"request_id":1,"operation":"list_apps"}
{"version":1,"request_id":1,"result":"apps","apps":[{"id":"org.nagi.notes","name":"Notes"}]}
{"version":1,"request_id":1,"result":"apps_unavailable"}
```

- 返すのは、導入済みで、しかも今の PID 1 が起動できるアプリだけ（F-3 と F-5 の両方にあるもの）。`org.nagi.login` と `org.nagi.home` は返さない。
- `name` は manifest の名前から作る表示用の文字列。manifest は 64 バイト以内で NUL・CR・LF がないことしか確かめないので、PID 1 が、UTF-8 でない・空白だけ・制御文字を含む名前を `id` に置き換える。ほかの文字は変えない。
- Home は、知っている ID なら共有の文言の表の名前を使い、知らない ID なら `name` を使う。
- 一覧を読めないときは `apps_unavailable` を返す。空の一覧で代用しない。
- 一覧は 8 件まで（F-3）。`id` は 1〜64 バイトで、manifest と同じ文字（小文字の英字、数字、`.`、`-`、`_`）だけ。`name` は 1〜64 バイトで、空白だけ・制御文字を含むものは不可。同じ `id` は2回入れない。これを破る返事を受け取った Home は、3.1 の違反と同じく通信路を閉じる。

### 3.3 開く

```json
{"version":1,"request_id":2,"operation":"open_app","id":"org.nagi.notes"}
{"version":1,"request_id":2,"result":"open_accepted"}
{"version":1,"request_id":2,"result":"open_refused"}
```

1. PID 1 は `id` を、3.2 と同じ条件で**その場で**もう一度確かめる。前に返した一覧にあったことを根拠にしない。
2. 条件を満たせば1件だけ覚えて `open_accepted` を返す。以後の要求は受けずに通信路を閉じる。`id` の形が 3.2 の決まりに合わない要求は、`open_refused` ではなく 3.1 の違反として閉じる。形が正しく、条件を満たさない `id` には `open_refused` を返す。
3. Home は `open_accepted` を受けたら、終了コード 0 で終わる。PID 1 が待つのは 2 秒まで（H-5。推測の初期値で、起動試験で測って決め直す）。
4. PID 1 は Home の回収と画面の消去を確かめ、Session がまだ有効なら、覚えた1件を今の `launch` で起動する。起動の検査は省かない。
5. 開いたアプリを閉じると、デスクトップに戻る。

次のときは、覚えた1件を捨ててデスクトップに戻る：Home が終了コード 0 以外で終わった、時間内に終わらなかった、Session が終わった、画面を消せなかった。

`open_refused` のとき、Home は開いたままで、開けなかったことを画面に出す。理由は PID 1 の記録にだけ残す。

承認の取消が先なら応答係は `open_accepted` を書かない。伝達開始が先なら、通常の承認期限を過ぎても、書き込み期限と短い結果記録の余裕までは待つ。Session・ログインの失効、入力の失敗、子の状態が不明の場合は、待たずに選択を捨てる。最終期限で選択を捨てた場合、書き終えて結果を記録する前に応答係が停止していたときは、Home に返事が届いても起動しない場合が残る。[起動側の順序と期限](home-launch-0.2-design.md#22-順番)

### 3.4 検索（2番目に実装する）

```json
{"version":1,"request_id":3,"operation":"search","text":"plan","targets":["files"]}
{"version":1,"request_id":3,"result":"found","items":[{"object_id":"…","kind":"file","title":"plan.txt","title_cut":false,"location":"Documents","location_cut":false,"modified_unix_seconds":0,"app_id":"org.nagi.files"}],"unavailable":[]}
{"version":1,"request_id":3,"result":"superseded"}
```

| 項目 | 上限・決まり |
|---|---|
| `text` | 1〜256 バイトの UTF-8 |
| `targets` | 版 1 では `files`・`notes` だけ。空、重複、ほかの名前は違反。版 1 の PID 1 は、`notes` の候補をまだ作れない間も `notes` を受け取り、`unavailable` に入れて返す。対象の名前を増やすときは版を上げる |
| `items` | 対象ごとに 40 件まで。題名と場所は各 256 バイトまで。文字の途中では切らず、切ったら `*_cut` を `true` にする |
| `object_id` | 1〜64 バイトの、`id`（3.2）と同じ文字だけの文字列。Home は中身を解釈しない（S-1） |
| `kind` | `file`・`folder`・`note` のどれか。`file` と `folder` は対象 `files`、`note` は対象 `notes` の結果（S-2） |
| `app_id` | `file`／`folder` は `org.nagi.files`、`note` は `org.nagi.notes`。送受信とも、対象と所有アプリが食い違う応答を拒否する |
| `modified_unix_seconds` | 0 以上の整数。わからないときは `null` にする。欄は省かない（S-3） |
| 応答の全体 | 64 KiB に入らないときは、順位の低い結果から除く |
| 見えないもの | 黙って除く。件数も出さない |
| `unavailable` | 候補を返せなかった対象の名前だけ。まだ作れない、読めなかった、許可がない、のどれも同じ表し方にし、理由は出さない |
| 時間 | 対象ごとに 2 秒（推測。起動試験で測って決め直す） |
| 取消 | 下の決まりに従う |

取消の決まり:

1. PID 1 は、検索の実行中も通信路を読み続ける。読む処理と検索の実行を分ける。
2. 返事をまだ返していない `search` があるときに次の要求を受けたら、前の `search` を止め、`superseded` を1回だけ返す。次の要求の返事は、その後に返す。
3. 前の `search` の返事を先に返していたら、`superseded` は返さない。どの要求も、返事はちょうど1つになる。
4. 同時に実行する検索は1件。前の検索が止まるまで次を始めない。待たせる要求は最後の1件だけで、その前に待っていた `search` にも `superseded` を返す。`search` 以外の要求が待っている間に、さらに要求が来たら違反とする。
5. Home は、最後に送った番号と違う返事を捨てる。

版の組み合わせ：Home と PID 1 は同じ署名済みのシステムに入るので、版は常にそろえて出す。版が違えば 3.1 のとおり閉じ、Home は一覧も検索も「読み込めませんでした」と出す。版の交渉はしない。

検索結果を開く要求は版3の `open_search_object` を使う。

```json
{"version":3,"request_id":4,"operation":"open_search_object","target":"files","object_id":"example-id"}
```

対象の持ち主は `target` から決まり、呼び出し側が別のアプリを指定する欄はない。所有者は同じ通信路で最後に表示した検索結果と現在の認可を照合してから開く。提供者から結果を受け取れない間は `open_refused` を返す。IDの内部表現は引き続き各所有者が決める。


## 4. 権限と安全

- 通信路を渡す相手は、署名を確かめた `org.nagi.home` だけ。ほかのアプリの起動では作らない。
- 要求のたびに、PID 1 は同じ子・同じ Session がまだ有効なことを確かめる。無効なら返事をせずに閉じる。
- 一覧には `apps.discover`、「開く」には `apps.launch` を求める。どちらも、manifest の宣言と PID 1 の固定の表の両方にあるときだけ認め、固定の表に載せるのは `org.nagi.home` だけにする（H-2）。許可がないときの返事は、案として、一覧には `apps_unavailable`、「開く」には `open_refused` とし、理由は PID 1 の記録にだけ残す。
- 検索は、対象ごとの許可（`search.query` と `files.search`／`notes.search`）が、manifest の宣言と PID 1 の固定の表の両方にあるときだけ行う。
- PID 1 は、Home から来た名前や文章を起動の引数・パス・記録に使わない。`id` は固定の表との照合だけに使う。検索の文章は記録しない。
- Home が大量の要求を送っても、PID 1 が実行するのは1件ずつ、待たせるのは最後の1件だけにする（3.4）。返事の書き込みは時間を限り、超えたら閉じる。デスクトップのほかの処理を待たせない。

## 5. 決めたこと（2026-12-25）

| ID | 結論 |
|---|---|
| H-1 | **a に決定**。毎回 `version` を入れる |
| H-2 | **a に決定**（本人の承認）。`apps.discover`（アプリの一覧）と `apps.launch`（選んだアプリを開く）を platform capability として新設し、Home にだけ与える。manifest の宣言と PID 1 の固定の表の両方で強制する。PID 1 と manifest の実装は6章の順3・順4 で、境界のレビューと最終確認の後に取り込む |
| H-3 | **a に決定**。閉じたらデスクトップに戻る |
| H-4 | **a に決定**。起動時に1回読み、「開く」のときだけ `launch` のスレッドで読み直す |
| H-5 | **初期値は 2 秒**。推測の値で、測った根拠はない。起動試験で測って決め直す |

検索の契約（3.4）について、同じ日に次の3点も決めた。

| ID | 結論 | 選ばなかった案 |
|---|---|---|
| S-1 | **a に決定**。`object_id` は 1〜64 バイトの、`id` と同じ文字だけの文字列。Home は中身を解釈しない | b：今の `ObjectId`（64 ビットの数）を 16 桁の 16 進で書く |
| S-2 | **a に決定**。`kind` は `file`・`folder`・`note` | b：`file`・`note` だけで、フォルダーも `file` |
| S-3 | **a に決定**。更新日時がわからないときは `modified_unix_seconds` を `null` にする | b：欄を省く |

Home が返事を待つ時間の上限はまだ決めていない。順3 の設計で、PID 1 側の期限と一緒に案を出す。

H-1〜H-5 で検討した選択肢と理由は次のとおり。

| ID | 決めること | 選択肢 | おすすめとした案 |
|---|---|---|---|
| H-1 | 版の欄 | a：毎回 `version` を入れる ／ b：Settings と同じく入れない | **a**。検索を後から足すので、違う版の組み合わせを最初の1通で断れる |
| H-2 | 一覧と「開く」の許可 | a：検索と同じく、manifest の宣言（`apps.discover`・`apps.launch`）と PID 1 の固定の表の両方を求める ／ b：署名済みの Home なら求めない | **a**。検索と同じ決まりにそろう。2つの名前は Home の画面の中ではもう使っている（F-7）が、表示を決めるだけで、OS は強制していない。新しくなるのは、manifest の宣言と PID 1 による強制である。0.2 仕様 10章の分類では platform capability（10.2）に置く案とする。利用者のデータを読む許可ではなく、起動の役割に加わる許可だからである。固定の表に載るのは Home だけで、ほかのアプリには与えない |
| H-3 | 開いたアプリを閉じた後 | a：デスクトップに戻る ／ b：Home に戻る | **a**。Home が動かなくても操作を続けられる |
| H-4 | 一覧を読む時 | a：Home の起動時に1回読み、問い合わせにはその写しで答える。「開く」のときだけ読み直す ／ b：問い合わせのたびに読む | **a**。通信路の処理は別のスレッドで、導入済みの一覧の持ち主は `launch` のスレッドが借りている。0.2 では Home を開いている間に導入や削除は起きない |
| H-5 | Home が終わるのを待つ時間 | `open_accepted` の後の上限 | **2 秒**（推測。起動試験で測って決め直す）。超えたら今の回収の処理で終わらせ、覚えた1件は捨てる |

H-4 の a では、「開く」の確認を `launch` のスレッドで行う必要がある。まだ取り込まれていない Draft #1158 が、Settings の言語の写しのために、そのスレッドに頼んで返事を待つ形を作っているので、同じ形を使える。

## 6. 実装の順番（案）

| 順 | 内容 | 主な変更先 | 境界 |
|---|---|---|---|
| 1 | 枠と版 1 の型、検査、上限。一覧と「開く」だけ | 新しい `crates/nagi-home-owner-channel` | 契約の新設 |
| 2 | Home 側で一覧を読み、「開く」を送る | `user/nagi-home-search` | なし（1 の契約に従う） |
| 3 | PID 1 側の応答、覚えた1件の起動、タイル、UID | `user/nagi-init` | **あり** |
| 4 | manifest、導入の一覧、イメージ | `RELEASE_SYSTEM_PACKAGES`、`tools/linux-boot/build_main_image.py` | **あり**（署名済みの一覧） |
| 5 | 検索（3.4）と Files の候補 | 1 と `user/nagi-init` | **あり** |

導入できるのは 8 件まで（F-3）。今の5つに Terminal と Home を足すと7件になり、残りは1件になる。

## 7. 受入試験

| ID | 確かめること | 段階 |
|---|---|---|
| T-1 | 長さ 0、上限超え、途中で切れた枠、知らない欄、足りない欄、違う版、増えていない `request_id` を断る。上限ちょうどは通る | Host |
| T-2 | 一覧に login と home が出ない。導入済みでも起動できないアプリと、起動できても導入されていないアプリが出ない | Host |
| T-3 | 一覧を読めないとき、Home は「読み込めませんでした」と出す。空の一覧と見分けられる | Host |
| T-4 | 一覧を返した後に導入済みでなくなったアプリの「開く」を断る | Host |
| T-5 | 「開く」を2回送っても、起動するのは1つだけ | Linux |
| T-6 | Home が異常終了・時間切れ・Session の終了になったとき、覚えたアプリを起動しない | Linux |
| T-7 | 許可のない対象は、結果にも件数にも出ない。記録に検索の文章が残らない | Linux |
| T-8 | Home のタイルから Notes を開いて閉じ、デスクトップに戻る。英語と日本語 | 製品 Linux（QEMU） |
| T-9 | ほかのアプリの起動では、Home の通信路が作られない | Linux |
| T-10 | 検索の実行中に次の `search` を続けて2つ送る。前の2つに `superseded` が1回ずつ、最後の1つに結果が返る。先に返事を終えた検索には `superseded` が返らない。検索中の「開く」も同じ順で返る | Host |
| T-11 | `notes` に対応していない版 1 の PID 1 が、`files` の結果と、`notes` を入れた `unavailable` を返す。知らない対象の名前と違う版では、返事なしで閉じる | Host |
| T-12 | UTF-8 でない・空白だけ・制御文字を含む manifest の名前が `id` に置き換わり、ほかのアプリは一覧に残る | Host |
| T-13 | 返事を待つ間に、許されていない要求を重ねて送ると閉じる | Host |
| T-14 | `apps.discover`・`apps.launch` を、宣言だけ・固定の表だけ・どちらもなしにした Home と、宣言だけしたほかのアプリは、一覧も「開く」も使えない | Host・Linux |
