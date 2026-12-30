# 第三者アプリの成果物形式 — 候補と制約

2026-12-30、main `13df4f53` のsourceで確認。[#1422](https://github.com/Roy-To/NagiOS/issues/1422) のB向けの整理。
採用案は**PROVISIONAL**で、SDK・Package側の決定ではない。

## 結論

第三者アプリの雛形は、**静的リンクしたx86-64 LinuxのELF（`ET_EXEC`）を1つ**渡す。
Manifestの `entrypoint.kind` は `native`、`target` は `bin/<package_name>`。
雛形generatorの `linux-static-executable` 構成が、このELFをbuildする設定を生成する。

## 候補

| 候補 | 公開SDKだけで作れるか | 受け取る側の現状 | 判断 |
| --- | --- | --- | --- |
| 静的ELF（`ET_EXEC`、Rust、`x86_64-unknown-linux-musl`） | 作れる。M21の外部見本と同じ形 | PID 1がpackageの実行物として受け付ける唯一の形式。開発用imageでは、署名した見本1つの導入と起動の試験がある | **採用案** |
| 静的ELF（C SDK） | 未確認。C SDKは表示用の構造体を満たす関数だけで、起動部分とlibcの指定がない | 形式の条件は同じ | 見送り。C用の雛形が必要になったら再検討 |
| static PIE（`ET_DYN`） | 作れる（このtargetの既定） | 開発用smokeの経路だけが受け付け、packageの実行物としては拒否 | 不採用。`relocation-model=static` で避ける |
| 動的リンクのELF | 作れる | `PT_INTERP`・`PT_DYNAMIC` があると拒否 | 不採用 |
| `NAPP` v1（`portable`） | 作れるが、SDKに符号化関数はない | 1つの文字列を表示する命令だけ。解釈するのは0.1のM16受入loaderで、Linuxの起動経路は `NAPP` を解釈しない | 不採用。Hello Nagiの見本用 |
| script、WebAssemblyなど | — | 実行する仕組みがない | 対象外 |

## 採用案の制約

### ELF（起動側の検査）

出典は `user/nagi-init/src/linux_init.rs` の `validate_static_x86_64_elf`。

- ELF64、little-endian、x86-64、`ET_EXEC`
- `PT_INTERP` と `PT_DYNAMIC` がない
- entryが、実行可能な `PT_LOAD` のfile内の範囲にある
- program headerと各segmentがfile内に収まる

`validation/payload.py` は、同じ条件をhostで先に調べる。起動側の検査の代わりではないので、
起動側が変わったら合わせて直す。

### package（XAPP v1と `nagi-pkg build`）

- header・Manifest・実行物の合計で1 MiBまで。雛形のreleaseは大きさを優先した設定にする。
  identityを確認して終わるだけの雛形で、実行物は375,224 byte（上限の約36%。macOS hostでbuild）
- 実行物は1つ。entryは `bin/` を除いた平らな名前
- UTF-8で `id`・英語の表示名・entryは各64 byte、`version` は32 byteまで。雛形の入力上限（IDは255文字など）より短く、超えると `nagi-pkg` が拒否する
- resources、icon、intents、services、権限要求があるManifestは拒否
- 日本語の表示名、SDK版、state版はXAPPに入らない。元の `manifest.json` を一緒に保管する
- 出力は未署名

詳細は [UNSIGNED.md](../../../tools/nagi-pkg/UNSIGNED.md)。

### buildする環境

- `rust-toolchain.toml` のtoolchainに、`x86_64-unknown-linux-musl` の標準libraryを追加しておく
- linkerはtoolchain付属の `rust-lld`。Cのcross compilerは要らない
- Cのsourceを含むcrateへの依存は未確認

## Package側・SDK側とすり合わせたい点

1. 第三者アプリの成果物を、上の静的ELF1つに決めてよいか。
2. 起動時にアプリが受け取るもの（引数、環境変数、開いているfile descriptor、終了codeの扱い）が
   公開SDKの契約にない。M21の見本が使うFD 3は試験用で、雛形は使っていない。
3. 1 MiBの上限を、UI toolkitを含むアプリでも維持するか。
4. 日本語の表示名など、XAPP v1に入らない項目を製品でどう渡すか。

## 未検証

署名、導入、Minagi上の起動は行っていない（Stage 3は `not_run`）。
hostでELFの形式とpackageの読み戻しに成功しても、起動できることは示さない。
