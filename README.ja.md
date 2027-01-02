# Minagi

[English](README.md) · [日本語](README.ja.md)

![QEMU 上の Minagi 0.1.1。Minagi Notes で保存済みのメモを開いた画面](assets/readme/minagi-0.1.1-notes.png)

Minagi は、Linux カーネル上で Rust 製の独自ユーザーランドを動かすデスクトップ OS です。
開発には AI の支援を取り入れています。

## QEMU で Minagi 0.1.1 を試す

**[v0.1.1 Developer Preview](https://github.com/Roy-To/NagiOS/releases/tag/v0.1.1)**
の添付ファイル16点（約327 MB）を同じディレクトリにダウンロードします。GitHub CLI を使う場合は、
そのディレクトリで `gh release download v0.1.1 --repo github.com/Roy-To/NagiOS` を
実行すると一括取得できます。`kernel.bzImage` と `initramfs.cpio` から起動し、
System と Data には別々のディスクを使います。

信頼できるホストに `qemu-system-x86_64`、ローカルで使う VNC ビューアー、
`shasum` が使える POSIX シェルを用意してください。参照構成は QEMU 11.1.1 の TCG、
仮想 CPU 4 基、ゲスト RAM 8 GiB です。TCP ポート 5968 を空けてください。
起動前に `shasum -a 256 ed25519.raw` の出力を、メンテナーから信頼できる別経路で
入手した製品公開鍵の指紋と照合します。
製品署名の対象範囲は[配布ファイルの検証ガイド](docs/developer-preview/release-verification.md#配布ファイルの検証)を参照してください。

ダウンロード先で、配布物の [BOOT.md](https://github.com/Roy-To/NagiOS/releases/download/v0.1.1/BOOT.md)
にある次の初回起動コマンドを実行します。ダウンロードしたファイルを照合し、
空の Data ディスクの専用コピーを作ります。System は読み取り専用で接続します。

```sh
(
  set -eu
  umask 077
  shasum -a 256 -c SHA256SUMS
  state=$(mktemp -d ./minagi-state.XXXXXXXX)
  cp data-template.raw "$state/data.raw"
  chmod 600 "$state/data.raw"
  printf '%s\n' "$state"
  exec qemu-system-x86_64 -name minagi-0.1.1 \
    -machine q35 -accel tcg,thread=multi -cpu max -smp 4 -m 8192 \
    -kernel kernel.bzImage -initrd initramfs.cpio -append 'console=ttyS0 rdinit=/init' \
    -drive if=none,file=system.raw,format=raw,readonly=on,id=systemdisk \
    -device virtio-blk-pci,drive=systemdisk \
    -drive "if=none,file=$state/data.raw,format=raw,id=datadisk" \
    -device virtio-blk-pci,drive=datadisk -device VGA,xres=640,yres=480,edid=on \
    -display vnc=127.0.0.1:68,ipv4=on,ipv6=off -nic none \
    -serial "file:$state/serial.log" -monitor none -no-reboot
)
```

VNC ビューアーで `127.0.0.1` の TCP ポート `5968` に接続します。試験用の認証情報で
初回登録し、サインインするとデスクトップが開きます。VNC にはパスワードがないため、
同じホストから接続してください。次回は `state=$(mktemp …)` の行を、初回に表示された
ディレクトリを設定する行（例 `state='./minagi-state.ACTUAL_ID'`）に置き換え、
`cp data-template.raw …` の行は実行しないでください。Data のコピーは同時に
1 台のゲストにだけ接続してください。

対象は x86-64 の QEMU です。日本語 IME、Settings での設定の保存、パスワードの変更には対応していません。
試験範囲と制限の詳細は[リリースノートの既知の制限](https://github.com/Roy-To/NagiOS/releases/tag/v0.1.1)を参照してください。

## 試せること

- Minagi のデスクトップから Notes、Calendar、Files、Settings を開けます。
- メモと予定を保存し、サインアウト後に同じ Data ディスクでサインインして開き直せます。
- 読み取り専用の System ディスクと、書き込み可能な別の Data ディスクで起動できます。

![QEMU 上の Minagi 0.1.1 デスクトップ。Calendar、Notes、Settings、Files が並ぶ](assets/readme/minagi-0.1.1-desktop.png)

## Minagi 0.2 は開発中です

Minagi 0.2 はまだ公開しておらず、リリースの受入に合格した 0.2 のマイルストーンもありません。
`main` ブランチには開発中の 0.2 の作業が入っています。自動の QEMU 試験は、`main` から
試験用の使い捨ての鍵と開発用の設定で作った起動イメージを使うため、その結果はリリースの受入ではありません。
受入項目ごとに `main` と照合し、試験の根拠がある項目と残っている項目を
[0.2 受入対応表の全体点検](docs/0.2/ACCEPTANCE_AUDIT_20261223.md)にまとめています。

0.2 のリリースの範囲には次のものが含まれます。

- Wayland 系の画面表示と日本語の文字入力
- Albert ブラウザーと Terminal アプリ
- Granite モデルを使うローカル AI と、アプリをまたぐ検索
- 新しくした Files と Notes、Activity と Wayback、Home と Search
- OS の更新と一緒に新しくなる、最初から入っているアプリ。中断した更新の復旧と、新しい版の OS への切り替えに失敗したときの戻し

0.2 の利用者は1人で、2人目の利用者を作る機能はありません。
ほかのアプリのインストール・更新・削除は 0.3 の予定です。音声は 0.2 の範囲外です。通知、SDK、Writer・Sheets・Slides のアプリは、
後で要否を決める候補です。アプリをまたいで操作するエージェント、個人の記憶、
自然言語での自動化は 0.3 の予定で、0.2 には含みません。各版の範囲は[ロードマップ](ROADMAP.md)にあります。

## Minagi の開発

[リポジトリの作業規約](AGENTS.md)と、変更を担当する作業レーンに沿って進めます。
変更を取り込む前に自動試験を実行し、変更を書いた担当とは別の AI がレビューします。
方針の決定、公開の判断、署名は人が行います。試験結果は対象のリビジョンと
結び付けて、ホスト試験と QEMU ゲストの受入結果を別々に記録します。

固定ツールチェーン、ホスト準備とビルド（`./nagi fetch` と `./nagi build`）、ホスト試験、
開発イメージの起動は[開発者向けガイド](docs/developer-preview/README.md)を参照してください。
初めて準備するホストでは、ガイドの「きれいな checkout からの準備」から始めてください。
`./nagi` を最初に動かす前に C コンパイラー、rustup、Cargo の依存の取得が要ります。
ホスト試験は、そのままの `./nagi test` ではなく、CI と同じ除外で実行します。

## コントリビューション

再現手順のある不具合報告、範囲を絞った修正、文書の改善を歓迎します。
[コントリビューションガイド](CONTRIBUTING.md)から始めてください。
各コミットには `git commit -s` で
[Developer Certificate of Origin のサインオフ](CONTRIBUTING.md#developer-certificate-of-origin-dco)を付けます。
AI の支援を受けた変更も、提出する本人がサインオフします。

[行動規範](CODE_OF_CONDUCT.md) · [アクセシビリティ](ACCESSIBILITY.md) ·
[セキュリティ報告](SECURITY.md)

## ライセンス

[LICENSE_SCOPE.md](LICENSE_SCOPE.md) に定めた範囲の独自ソースは
[MPL-2.0](LICENSE) で提供します。個別ライセンスのコード、第三者ソフトウェア、
モデルにはそれぞれの規約が適用されます。
[第三者ライセンスと通知](THIRD_PARTY_NOTICES.md)を参照し、イメージなどの成果物を
再配布する場合は、その成果物の権利条件を確認してください。
