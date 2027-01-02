# M10.03 NIPC fuzz の実行記録（2027-01-02）

M10.03（壊れた要求や大きすぎる要求は閉じる側に倒れる）の根拠を増やすため、
リポジトリの fuzz 対象 `nipc_receive` を手元（Host）で30分動かした記録です。

**結果：** 4本の並行実行で合計 65,727,174 回入力を与え、試験の失敗（assert、panic）も
AddressSanitizer の報告も、時間切れやメモリの上限超えも出ませんでした。
不具合は見つかっていないので、再現の試験は追加していません。

**この記録で言えないこと：** これは Host での fuzz です。正式な（リリース設定の）
起動イメージでの確認ではありません。受入の点検表（`ACCEPTANCE_AUDIT_20261223.md`）の
M10.03 は「一部」のままで、この文書では点検表を変えていません。

## 1. 何を動かしたか

- 対象：`fuzz/fuzz_targets/nipc_receive.rs`（中身は `fuzz/src/nipc_receive.rs` の `check`）。
  1バイト目で読み込みの区切り方（1〜16バイトずつ。ビット 0x10 が立っていれば、3回に1回 `Interrupted`）を選び、
  残りを NIPC v1 のバイト列として次を確かめます。
  - `nagi_nipc_v1_stream::read_frame` が、一度に読んでも細かく区切って読んでも同じフレームを返す。
  - 受け取ったフレームが `IpcEnvelope::decode` で読め、`write_frame` で同じバイト列に戻る。
  - Desktop の `SurfaceLease` が表示するフレームは、大きさが lease の範囲内で、画素数が合う。
  - 1バイト目を除いた入力が 64 KiB 以下なら、本物の Desktop `SurfaceServer` にソケット対で渡し、
    経路・順番・lease の規則が許すフレームだけを受け取り、最初に拒んだところで
    チャネルを閉じる（その後は `ChannelPoisoned`）。
- 元にした版：main `1324d1891099990e4720619149f2ed0ac8d04b29`。`fuzz/` と
  `crates/nagi-nipc-v1-stream` は変えていません。

## 2. 環境とコマンド

- 機械：クラウドのコンテナ、Linux 6.18 x86_64、4 vCPU、メモリ 15 GiB。
- ツールチェーン：`rust-toolchain.toml` の `nightly-2025-08-01`
  （rustc 1.90.0-nightly adcb3d3b4、LLVM 20.1.8）。`libfuzzer-sys` は `fuzz/Cargo.lock` の 0.4.10。
- `cargo fuzz` は入れていません。下の RUSTFLAGS を渡して `cargo build` で作りました。
  sancov の計装と AddressSanitizer は `cargo fuzz build -O --sanitizer address` と同じですが、
  `-O` では付かない `-Cdebug-assertions -Coverflow-checks` を足し（`cargo fuzz` の `-a` に当たる）、
  `-O` で付く `-Ccodegen-units=1` は付けていません。このため、毎日の workflow
  （ClusterFuzzLite）で作るバイナリとは同じではありません。

```sh
cd fuzz
RUSTFLAGS="-Cpasses=sancov-module -Cllvm-args=-sanitizer-coverage-level=4 \
  -Cllvm-args=-sanitizer-coverage-inline-8bit-counters \
  -Cllvm-args=-sanitizer-coverage-pc-table \
  -Cllvm-args=-sanitizer-coverage-trace-compares --cfg fuzzing \
  -Cllvm-args=-simplifycfg-branch-fold-threshold=0 -Zsanitizer=address \
  -Cdebug-assertions -Coverflow-checks -Cllvm-args=-sanitizer-coverage-stack-depth" \
cargo build --locked --release --target x86_64-unknown-linux-gnu --bin nipc_receive \
  --target-dir <作業用ディレクトリ>
```

実行は2種類を同時に、どちらも 1800 秒で行いました（開始 2027-01-02 10:09:47 UTC、
終了 10:39:49 UTC、実時間で約30分）。

| 実行 | コマンドの要点 | 並行数 |
|---|---|---|
| A | `nipc_receive <corpus-a> -max_len=4096 -timeout=10 -rss_limit_mb=2048 -max_total_time=1800 -jobs=3 -workers=3` | 3 |
| B | `nipc_receive <corpus-b> -max_len=70000 -use_value_profile=1 -timeout=10 -rss_limit_mb=2048 -max_total_time=1800` | 1 |

- A は毎日の workflow（`parser-regressions.yml`）と同じ `-max_len=4096` です。
- B は、`check` がソケットの経路を飛ばす 64 KiB を超える入力も作れるように
  `-max_len=70000` にしました。
- 乱数の種は libFuzzer が選びました（A：1914479106、1914842959、1914532495、B：1908823795）。

## 3. 結果

| 実行 | 入力の回数 | 1秒あたり | 見つかった辺（cov） | 最大メモリ | 異常 |
|---|---:|---:|---:|---:|---|
| A の1本目 | 16,508,442 | 9,166 | 1000 | 407 MB | なし |
| A の2本目 | 16,785,175 | 9,319 | 1000 | 417 MB | なし |
| A の3本目 | 16,948,646 | 9,410 | 1000 | 438 MB | なし |
| B | 15,484,911 | 8,597 | 984 | 304 MB | なし |
| 合計 | 65,727,174 | | | | なし |

- 4本とも `max_total_time` で止まり、終了コードは 0 でした。
  クラッシュ、時間切れ、メモリ超えの入力（artifact）は1つもできていません。
- 最後に、A と B のコーパス全部（計 6,749 件）を `-runs=0` で流し直し、どれも落ちないことを確かめました。
- 一番遅い入力でも1秒未満でした（`slowest_unit_time_sec: 0`）。

### どこまで届いたか

コーパスの中身を、公開されている関数（`read_frame`、`IpcEnvelope::decode`、
`decode_frame_message`、`SurfaceLease`）で読み直して数えました。数えたプログラムは
リポジトリの外の使い捨てのもので、コミットしていません。「サーバーが〜」の2行は、
`check` の中の `expected_server_frames` と同じ規則で計算した数です（実際のサーバーが
これと同じだけ受けることは、fuzz の中の assert が確かめています）。
「大きすぎる宣言」の2行は、読み取りが止まったところのフレームの見出し（`NIPC`、版 1 のもの）が
宣言している長さを数えたものです。

| 項目 | A（2,462 件） | B（4,287 件） |
|---|---:|---:|
| フレームを1つ以上読めた | 2,142 | 3,506 |
| 最後まで読めて終わった | 160 | 629 |
| 途中で切れて終わった（`UnexpectedEof`） | 1,234 | 2,735 |
| 形が壊れていて拒まれた（`InvalidIpcMessage`） | 1,057 | 902 |
| 版が違って拒まれた（`IpcProtocolMismatch`） | 11 | 21 |
| 止まったところで本体が 1 MiB を超えると宣言していた | 95 | 112 |
| 止まったところで型名が 128 バイトを超えると宣言していた | 87 | 94 |
| lease が1つ以上の描画メッセージを受けた | 1,011 | 1,387 |
| サーバーが1つ以上のフレームを受けるはずのもの | 805 | 948 |
| サーバーが画面を表示するところまで行くもの | 180 | 90 |
| 1つの入力から読めたフレームの最大 | 29 | 11 |
| 一番大きい入力 | 4,050 バイト | 65,988 バイト |

- 壊れた形、版の違い、途中で切れた入力、大きすぎる宣言の入力は、どれも拒まれるか
  閉じるかで終わり、試験の約束（同じフレーム、正しい再符号化、表示の大きさ）は崩れませんでした。
- サーバーが受けるフレームの数は、コーパスの中で最大7でした。これは最初の種（`two-frames-split`）と
  同じで、7 より長い正しい並びはコーパスに残っていません（コーパスには、新しい経路を通った入力だけが
  残ります）。長い正しい並びのあとで壊れる場合は、今回の実行では十分に試せていない可能性があります。

## 4. コーパスの扱い

- 最初の種は5つです。3つは `fuzz/src/nipc_receive.rs` の試験の `session()` と同じ作りで、
  1×1、2×2（キー入力つき）、4×3（画素を2つに分けたもの）と1×1 の2枚のフレームを、
  リポジトリの外の使い捨てのプログラムで作りました。残りの2つは同じ試験の種
  （`\x00NIPC\x01\x00\x03\x00` と `\x1fNIPC\x02\x00`）です。
- できたコーパス（A：約 1.7 MB、B：約 3.6 MB）とログは、大きさと公開のログに残さない方針
  （`parser-regressions.yml` の注記）に合わせて、コミットしていません。
  手元の作業用ディレクトリにだけあり、この作業の終わりに消えます。

## 5. 今回の fuzz で試していないもの

`nipc_receive` が通るのは、`read_frame` と Desktop 側の描画の受け口だけです。主なものを挙げます。

NIPC v1 を受け取るが、この fuzz では動いていないもの：

- `nagi_nipc_v1_stream::unix::call` の返事の対応づけと、`ErrorEnvelope::decode`
- `crates/nagi-init-service-call` のサービス呼び出しの送受信
- `user/nagi-init/src/linux_task24_identity_ready.rs` の受け取り
- app 側の描画の受け口 `SurfaceClient::receive_input_event`
  （`crates/nagi-desktop-surface-contract`。Files、`user/nagi-init` の Calendar と Settings が使う）

NIPC v1 ではない別の形式（長さと JSON）で、fuzz の対象がまだないもの：

- `crates/nagi-local-ai-channel` の `wire.rs`（`tools/local-ai-fd-worker` が使う）
- `user/nagi-calendar` の `owner_channel.rs`

これらを fuzz するには新しい対象が要ります。今回は「動かして記録する」作業なので、対象は足していません。

## 6. 受入との関係

- この fuzz が根拠になるのは、Desktop の描画の経路での「版・大きさ・形の誤り」だけです。
  対応表の M10 が求める発見と呼び出し、取消と失敗の対応づけは、この fuzz の対象外です。
- M10.03 の Host での根拠として、既存の試験（`oversized_declared_payload_is_rejected_before_body_read` など）と、
  毎日の workflow の 120 秒に加えて、この 30 分（4本、約 6,570 万回）の記録が使えます。
- 正式な起動イメージ（M05.05）での確認はまだで、M10.03 は「一部」のままです。
