# Nagi OS 0.1 Developer Preview — 開発者向けガイド

このガイドは、Nagi OS の開発ホスト準備、ゲストの起動、受け入れ確認、
失敗時の診断方法を案内します。Nagi は QEMU 上で動く独立 OS です。
ホストのファイルシステムやブラウザーをゲスト機能の代わりには使いません。

## 先に確認する資料

- [Linux 版 0.1 の既知の制限（案）](known-limitations.md)
- [4 アプリの panic 候補と保護条件](panic-audit.md)
- [リポジトリの作業規約](../../AGENTS.md)
- [実装仕様](../Nagi_OS_0.1_Codex_Implementation_Spec.md)
- [0.2 受入対応表の全体点検](../0.2/ACCEPTANCE_AUDIT_20261223.md)（0.2 の各項目の根拠と残り）
- [実装状態の記録](../implementation_status.md)（作業の記録で、受入の根拠ではありません）
- [言語アーキテクチャ](../architecture/language-architecture.md)
- [サードパーティ通知](../../THIRD_PARTY_NOTICES.md)

公開済みの 0.1 でできることは、各リリースのリリースノートと `acceptance.json`
に書かれた範囲です。0.2 はまだ公開しておらず、受入に合格した 0.2 のマイルストーンは
ありません。0.2 の各項目に `main` でどこまで根拠があるかは、上の全体点検を見てください。
コマンドやライブラリが存在することだけでは、ゲスト統合やマイルストーンの `PASS` を意味しません。

このガイドの「M10」「M18」「M21」「M22」「M23」「M27」「M29」などの番号は、
開発を終えた旧独自カーネル（0.1 の時代）のマイルストーン番号です。
0.2 の M 番号（たとえば 0.2 の M23 は Files）とは一致しません。

## ホストの準備と基本操作

Rust ツールチェーンは [`rust-toolchain.toml`](../../rust-toolchain.toml)、
ホスト依存関係と OVMF の候補は [`nagi.toml`](../../nagi.toml) に記録されています。
初めて準備するホストでは、先に次の「きれいな checkout からの準備」を済ませてください。
準備ができたら、リポジトリのルートで実行します。

### きれいな checkout からの準備（Linux x86-64、Ubuntu 24.04 の例）

2027-01-02 に、道具が何も入っていない Ubuntu 24.04 のコンテナーで、
この節の手順だけで `doctor`、`fetch`、`build`、`lint`、`fmt` とホスト試験
（下の「ホスト試験を CI と同じ範囲で実行する」）まで通ることを確かめました。
ほかの Linux ではパッケージ名を読み替えてください。Windows と macOS では
この節の手順を確かめていません。

1. 基本の道具を入れます。C コンパイラー（`cc`）がないと、`./nagi` 自体の
   ビルドが ``linker `cc` not found`` で止まります。

   ```sh
   sudo apt-get update
   sudo apt-get install -y git curl ca-certificates build-essential
   ```

   パッケージ一覧が空の新しい Ubuntu（コンテナーの既定など）では、先に
   `apt-get update` をしないと `Unable to locate package` で止まります。
   この節は `sudo` が使える普通のホストを前提に書いています。

2. [rustup](https://rustup.rs/) を入れます。Rust 本体は入れなくてかまいません
   （`--default-toolchain none`）。リポジトリで最初に `cargo` を実行したときに、
   `rust-toolchain.toml` の toolchain と `rustfmt`、`clippy` が入ります。
   rustup を入れていない状態の `./nagi` は
   `Cargo was not found; install the toolchain from rust-toolchain.toml` で止まります。

   ```sh
   curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain none
   . "$HOME/.cargo/env"
   ```

   2 行目は今のシェルで `cargo` を使えるようにします。新しいシェルでは、
   rustup がシェルの設定に足した行で自動的に使えるようになります。

3. `doctor` が調べる道具を入れます。Ubuntu 24.04 の `clang` は 18 で、
   `nagi.toml` の下限 19 を満たさないため、`doctor` が
   `reported unsupported or unparseable version` で失敗します。19 の版を入れ、
   先に見つかるようにします。

   ```sh
   sudo apt-get install -y clang-19 lld lld-19 llvm-19 qemu-system-x86 ovmf cmake meson ninja-build python3
   sudo update-alternatives --install /usr/bin/clang clang /usr/bin/clang-19 190
   sudo update-alternatives --install /usr/bin/clang++ clang++ /usr/bin/clang++-19 190
   ```

   これは CI（`.github/workflows/ci.yml` の `ubuntu-host`）と同じ切り替えで、
   新しいシェルでも効きます。`doctor` は `ld.lld` を探すので、`lld-19` だけでなく
   `lld` も入れます（`lld-19` だけでは `ld.lld-19` しか入らず、`LLD: not found` で失敗します）。ホスト全体の `clang` を変えたくない場合は、代わりに
   `export PATH=/usr/lib/llvm-19/bin:$PATH` を使えます。ただしこれは今のシェルにしか
   効かないので、新しいシェルでは `doctor` が clang 18 に戻って失敗します。続けて使うなら
   シェルの設定（`~/.bashrc` など）にも書いてください。CI はほかに `acl`、`lsof`、
   `e2fsprogs`、`openssl` も入れますが、この節の手順では使いませんでした。

4. Cargo の依存を取得します。Cargo の依存でネットワークが要るのはここまでです
   （次の `./nagi fetch` もフォントを取得するのでネットワークが要ります）。
   `./nagi` は `cargo run --offline` で動くため、取得前の `./nagi --help` は
   ``no matching package named `serde_json` found`` で失敗します。
   `tools/legal` は別の lockfile なので別に取得が要り、取得しないと `./nagi test` の
   Legal の試験が ``no matching package named `toml` found`` で失敗します。
   `./nagi fetch` はフォントの取得と smoltcp の固定情報の確認だけで、Cargo の依存は取得しません。

   ```sh
   cargo fetch --locked
   cargo fetch --manifest-path tools/legal/Cargo.toml --locked
   ```

5. このあと、下の POSIX ホストの手順（`./nagi doctor` から）を進めます。
   `./nagi test` は、普通の開発ホストでは下の「ホスト試験を CI と同じ範囲で実行する」
   に書いた理由で失敗します。ホスト試験はそちらの手順で実行してください。

macOS で Homebrew 版 Rust も使っている場合は、リポジトリの
`rust-toolchain.toml` を選ぶ rustup shim が優先されるよう PATH を確認し、
`rustup show active-toolchain` がこのリポジトリの pinned toolchain を示すことを
確認してください。

POSIX ホスト:

```sh
./nagi --help
./nagi doctor
./nagi fetch
./nagi build
./nagi test
./nagi fmt
./nagi lint
```

Windows PowerShell:

```powershell
.\nagi.ps1 --help
.\nagi.ps1 doctor
.\nagi.ps1 fetch
.\nagi.ps1 build
.\nagi.ps1 test
.\nagi.ps1 fmt
.\nagi.ps1 lint
```

`doctor` は開発ホストのツールを調べます。`doctor --allow-missing` は
不足依存の診断用で、通常の `doctor` やビルド／受け入れ確認の成功を
代替しません。`fetch` は `third_party/sources.lock` の smoltcp 固定情報を
確認し、フォントキャッシュを準備します。キャッシュの準備にはネットワーク接続が
必要になる場合があります。

`build`、`test`、`lint` は x86-64 ホストで Cargo workspace 全体を
対象にします。ARM64 など非 x86-64 ホストでは、x86-64 syscall stub に
依存しない明示的な package 集合を対象にします。

Linux 開発イメージの起動には、署名済み initramfs、カーネル、System、
実行用 Data コピーを記録した準備済み Task24 の `preflight.json` が必要です。
バンドルを作成してから、リポジトリのルートで起動します。

```sh
python3 tools/linux-boot/make_dev_bundle.py path/to/prepared-task24-run
./nagi run
```

準備済み Task24 の実行（`tools/linux-boot/task24_run_preflight.py` と署名つきイメージの
ビルドで作るもの）を、きれいな checkout から作る手順は、このガイドにはまだ書いていません。
文書だけで進める場合、開発イメージの起動はここで止まります。開発イメージの起動は
開発用で、正式な受け入れではありません。

既定の出力先は `out/linux-dev/` です。バンドル作成は準備済みの成果物を
コピーし、同名バンドルがある場合は失敗します。System は読み取り専用で、
Data はバンドル内の書き込み可能なコピーを次回も使います。
`python3 tools/linux-boot/run_dev_image.py --print-command` で起動せずに
引数を確認できます。Windows では `python` と `.\nagi.ps1 run` を使用します。

開発イメージの起動構成は QEMU x86-64、q35、TCG、4 vCPU、8 GiB RAM
です。旧独自カーネルの UEFI/OVMF 構成は当時の受け入れ記録に対応します。

## 受け入れ試験の確認

`./nagi --help` で現在のコマンド一覧、`./nagi test --acceptance --list` で
この checkout に登録された試験を確認できます。

```sh
./nagi test --acceptance --list
./nagi test --acceptance --host-only --ci
```

現在登録されているのは M0 のホスト依存関係と launcher の試験です。
`--ci` は対象リビジョンの結果を `out/test-results/` に JSON で記録します。
旧ゲスト受け入れの記録は [`implementation_status.md`](../implementation_status.md)
と各 workstream にあります。0.2 の未確認事項は全体点検を参照してください。

### ホスト試験を CI と同じ範囲で実行する

`./nagi test` は workspace 全体に `cargo test` を実行し、何も除外しません。
このうち [`tools/linux-boot/live_pid1_ci_tests.json`](../../tools/linux-boot/live_pid1_ci_tests.json)
に並んだ `nagi-init` の 36 件は、本物の `clone3`、root が持つ目印、特権つきの mount が要るため、
CI では除外し、別の手順で diskless QEMU の PID 1 として実行しています。
普通の開発ホストではこれらが失敗し、`cargo test` はその crate で止まるので、
あとの crate の試験は実行されません。2027-01-02 に root ではない利用者で
`./nagi test` を実行したところ、`nagi-init` の 35 件が失敗して止まりました。
これは試験の失敗を隠すための除外ではありません。除外した試験は、CI の
「Required Linux PID1 lifecycle tests in diskless QEMU」と、root で確かめる手順で実行されます。

CI の `ubuntu-host` の「Test host-compatible workspace」と同じ範囲は、
リポジトリのルートで次のように実行します（bash）。workspace の外にある
`crates/nagi-system-principal-contract` の試験も、CI と同じく先に実行します。

```bash
(
set -e
cargo test --manifest-path crates/nagi-system-principal-contract/Cargo.toml --locked --offline
mapfile -t guest_only < <(python3 -c 'import json; from pathlib import Path; print(*json.loads(Path("tools/linux-boot/live_pid1_ci_tests.json").read_text()), sep=chr(10))')
test "${#guest_only[@]}" -eq 36
host_args=(--exact)
for test_name in "${guest_only[@]}"; do host_args+=(--skip "$test_name"); done
host_args+=(
  --skip tests::first_owner_registration_saves_locale_before_account_and_reopens_it
  --skip tests::first_owner_registration_locale_failure_prevents_account_publication
  --skip tests::first_owner_publication_failure_retains_the_saved_locale
)
CODEC_CANDIDATE_TMP=$(mktemp -d)
export CODEC_CANDIDATE_TMP
cargo test --workspace --locked --offline --no-fail-fast -- "${host_args[@]}"
)
```

`--skip` で足した 3 件は、CI が root で別に確かめる試験です。`test ... -eq 36` は
CI と同じく除外一覧の件数を確かめ、一覧が変わっていれば止まります。そのときは、
ここに書き写した手順を `ci.yml` に合わせてください。全体を `( )` で囲んでいるのは、
`set -e` で途中で止まっても、貼り付けたシェル自体は閉じないようにするためです。`--offline` と `--no-fail-fast` は
CI にはありませんが、実行する範囲は変えません。

ディレクトリの権限を確かめる試験は、umask が `022` のときの権限を前提にしています。
umask が `000` のシェル（たとえば `docker exec` の既定）では、package store や
Data root の試験が `Unavailable` や `not an owner-controlled directory` で失敗します。
実行前に `umask 022` にしてください。

2027-01-02 の確認（main `48f2555` にこの節を足した checkout、Ubuntu 24.04 のコンテナー、
umask 022）では、この手順で `crates/nagi-system-principal-contract` の 11 件と workspace の
2091 件が通り、失敗は 0 件、無視は 16 件（それぞれ 1 件と 15 件）でした。commit `1324d189`
でも workspace は同じ件数でした。`1324d189` の CI
（[run 53280173448](https://github.com/Roy-To/NagiOS/actions/runs/53280173448)）の
`ubuntu-host` も成功しています。これはホストの試験で、QEMU でのゲストの受け入れではありません。

## SDK サンプル

`samples/hello-nagi` は Rust SDK の小さなサンプルです。CI と同じ手順で
`.napp` と `.xapp` のパッケージ成果物を作れます。

```sh
cargo build --manifest-path samples/hello-nagi/Cargo.toml --offline --locked
cargo run --manifest-path samples/hello-nagi/Cargo.toml --bin hello-nagi-package \
  --offline --locked -- out/artifacts/hello-nagi.napp
cargo run --manifest-path tools/nagi-pkg/Cargo.toml --offline --locked -- \
  build-hello out/artifacts/hello-nagi.napp out/artifacts/hello-nagi.xapp
```

この手順はサンプルのパッケージ成果物を作成します。これだけでは、
任意の外部アプリのインストール、権限付与、実行までを受け入れたことにはなりません。

## 現在の Preview UX と未提供の部分

- 初回起動は QEMU の参照構成を対象とします。準備済みの Linux 開発イメージを
  `run` で起動できます。現在、利用者向けの初回設定ウィザードや物理 PC 用
  インストーラーの Acceptance はありません。
- `user/nagi-init/src/desktop.rs` の M10 desktop は、旧独自カーネルの時代に
  Calculator、Notes、Files、Terminal の固定パネルを描いた受け入れ用サーフェスです。
  Linux 版の製品用 Desktop のランチャーは `user/nagi-init/src/desktop_shell_model.rs`
  にあり、選べるアプリはビルド構成によって変わります。どちらも、完成したアプリランチャー、
  既定アプリ選択、統合 Settings UI の完成を意味しません。
- 言語アーキテクチャは `en-US` と `ja-JP` を同等のユーザー言語として定義します。
  ただし旧独自カーネルの M10 desktop サーフェスは英語の固定ラベルと日本語サンプル文字列を含む
  受け入れ用表示であり、システム言語・地域・入力言語を切り替える完成した Settings
  画面や全画面の翻訳完了は確認されていません。
- Albert の view model には状態を示す localization key がありますが、画面全体の
  アクセシビリティツリーや支援技術との Acceptance はありません。利用可能なキーや
  マウス操作の存在から、アクセシビリティ完成を推定しないでください。
- ブート障害の共通ダイアログ、Recovery Environment の画面、起動時間の測定値は
  まだありません。回復機能は [M27 の記録](../workstreams/NagiOS_M27_AB_Recovery_Workstream.md)
  と実際の acceptance 状態を確認してください。
- このリポジトリには、旧独自カーネルの QEMU ゲスト画面の受け入れ用キャプチャがあります。
  [M10 の固定デスクトップ](../assets/screenshots/nagi-m10-qemu-desktop.png)、
  [M18 の Albert ブラウザー](../assets/screenshots/nagi-m18-qemu-browser.png)、
  [M29 の日本語 Settings](../assets/screenshots/nagi-m29-settings-ja-jp.png)
  がそれです。これらは旧独自カーネルの各受け入れ時点の画面で、Linux 版の 0.1 や
  0.2 の画面ではありません。Linux 版の Albert で実際のサイトを表示した記録はまだありません。
  完成した UX、全画面の翻訳、アクセシビリティ対応を示すものでもありません。

## 未接続プロバイダーを切り分ける

「機能が利用できない」場合は、まずホスト環境の失敗とゲスト側の
プロバイダー未実装を分けてください。この節の M 番号も旧独自カーネルの番号です。

- Model Manager はモデル manifest、取得元 pin、成果物ハッシュ検証、
  provider-neutral runtime 契約を持ちます。旧独自カーネルでは Nagi 内の
  llama.cpp backend、モデル保管／ロードサービス、Granite 推論は未接続でした。
  Linux 版の `main` では、開発用の起動イメージで Home の AI が Granite で回答した
  実行（[53227330378](https://github.com/Roy-To/NagiOS/actions/runs/53227330378)）がありますが、
  リリース設定の起動イメージでの受入はまだありません（0.2 の M16.04）。
- M21 の AI サービスは検証・実行境界と `file.search` adapter を持ちますが、
  production guest service と認証済み caller policy は未接続です。
  `app.launch`、`file.copy`、`file.move`、`system.volume.set` の本番 handler が
  あるとは扱わないでください。
- M22 の archive fixture が成功しても、それは M21 が許可した AI の
  ファイル変更や本番 Undo ではありません。現在の制約は
  [M22 workstream](../workstreams/NagiOS_M22_AI_Safety_Undo_Integration_Workstream.md)
  を参照してください。
- 起動障害時の A/B rollback と Recovery Environment は、
  [M27 workstream](../workstreams/NagiOS_M27_AB_Recovery_Workstream.md) の
  broken-slot QEMU acceptance と Recovery Environment の完了が確認できるまで、
  利用可能な復旧手段として案内しないでください。
- M23 以降の UI、音声、意味検索、モデル routing、A/B recovery の挙動は、
  該当 workstream と実装状態の受け入れ記録を確認するまで利用可能と案内しないでください。

安定した内部診断名・CLI 名は英語です。ユーザー向け UI 文字列の言語と
フォールバック規則は [言語アーキテクチャ](../architecture/language-architecture.md)
に従います。診断ログの文言を UI 翻訳の代わりに使わないでください。

## 失敗時の診断とログ保全

1. コマンド全体、終了コード、ホスト OS/CPU、`rustc --version`、
   `./nagi doctor` の結果を保存します。
2. 端末出力と、CLI が出力先を表示した場合はそのファイルを確認します。
   最初の `FAIL` またはコンパイルエラーの前後を保存します。
3. ホスト試験は試験名と結果を記録します。開発イメージを QEMU で
   起動した場合は、同じ実行のシリアルログと対象の `Nagi ... PASS`
   マーカーの有無を記録します。
4. CI で再現した場合は workflow run URL と commit SHA を添えます。
   ローカルの `out/logs/` は CI に自動添付されるとは限りません。

ログは実行時に CLI が表示した出力先を使います。登録済みの受け入れ試験では
`--verbose` で採取した出力全体を確認できます。

ホスト依存関係は `./nagi doctor`、ローカルの診断結果は
`./nagi diagnostics`、検証結果は `./nagi verify` で確認できます。
JSON を保全する場合は `./nagi diagnostics --json --output diagnostics.json`
のように保存先を指定します。報告書を保存できた場合も、検証の判定は
報告書の結果とコマンドの終了コードで確認します。
ホストだけを確認する場合は `./nagi smoke --host-only` を使います。
開発イメージの実行記録は `./nagi dev status`、検証と診断は
`./nagi dev verify` と `./nagi dev diagnose` で確認できます。
ゲストの挙動は、対象の実行で取得したシリアルログと照合してください。

`./nagi clean` はリポジトリ内の生成物 `target/` と `out/` を削除します。
ログ、QEMU の永続ディスク、生成した package/image が必要な場合は、
`clean` の前に必要なファイルを別の場所へ保存してください。ソース変更や
`third_party/` の取得済みソースを消すコマンドではありません。

## 公開・共有する前に

Developer Preview は実験用です。パスワード、Cookie、AI 会話、文書本文、
秘密鍵、個人情報を public issue やログ抜粋へ含めないでください。
未完成の機能と再現手順を報告する際は、権限やセキュリティを緩めず、
状態表に記録された blocker をそのまま明示してください。
