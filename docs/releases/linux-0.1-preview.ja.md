# Minagi 0.1 Developer Preview — 公開範囲B（草案）

> 公開ドキュメントの草案です。正式な受入記録でも、ダウンロード可能な
> イメージが完成したという告知でもありません。配布物名とqcow2のファイル名は
> 未決定です。

## 対象範囲

0.1の公開範囲Bは、Minagiのデスクトップと標準アプリのMinagi Notes、
Minagi Files、Minagi Settings、Minagi Calendarです。MinagiはLinuxカーネル上で
動くNagi独自のユーザーランドで、
汎用Linuxディストリビューションを土台にしません。この範囲の決定は、
アプリの全動作やリリース受入が完了したことを意味しません。
[ロードマップ](../../ROADMAP.md)と
[DEC-123](../product-decisions/DEC-123-kernel-unification-and-linux-0.1.md)を
参照してください。

## 現在の開発イメージを起動する

この草案の基点となるリポジトリには、固定されたリリースqcow2、
`SHA256SUMS`、リリース用ソースタグ、build manifestがありません。以下は
準備済みの**開発イメージ**を起動する手順であり、公開範囲Bの配布物を
インストール・起動する手順ではありません。

`./nagi doctor` が示す依存関係を満たすホストで、`preflight.json` と検証済みの
起動入力を含むTask24実行ディレクトリを用意し、リポジトリのルートで実行します。

```sh
./nagi doctor
python3 tools/linux-boot/make_dev_bundle.py path/to/prepared-task24-run
./nagi run
```

既定のバンドル出力先は `out/linux-dev/` です。`./nagi run` はQEMUの開発イメージを
起動し、バンドル内の書き込み可能なDataイメージを再利用します。ホストQEMUの
要件とOVMFの候補パスは [`nagi.toml`](../../nagi.toml) にあります。プロジェクトの
参照環境はx86-64、q35、UEFI、仮想CPU 4基、RAM 8 GiBです。リリース用の正確な
起動コマンドとfirmwareの梱包方法は、リリースmanifestとともに固定する必要が
あります。ホストのQEMU/OVMF要件は、ゲストイメージにこれらを同梱する意味では
ありません。

リリースイメージ、配布先、checksum、ソースrevision、build manifest、最終起動手順は、
成果物が固定された後に記載します。この草案ではファイル名を決めません。現在の
開発手順は[開発者ガイド](../developer-preview/README.md)を参照してください。

## 署名と製品起動の状況

現在のソースには、Linux版0.1のリリース検証用Ed25519公開鍵が登録されています。
SHA-256指紋は
`6feb76c98097b74988b1cc2f61d6fae31d640a98aef40712dc325ba7b2a65794`です。これは公開鍵の
指紋であり、この文書で署名鍵の素材を公開するものではありません。この鍵の登録だけで
信頼チェーンが完成するわけではありません。具体的な信頼起点の運用、鍵の更新・失効、
rollback防止、起動全体の保証は、[DEC-087](../product-decisions/DEC-087-tiered-system-trust-and-signature-verification.md)
で引き続き暫定扱いです。

現在のリリース検証境界は次のとおりです。

- **Data選択：** Dataファイルシステムの期待UUIDを含む選択レコード全体に、登録済み製品鍵で
  署名します。PID 1は署名を検証し、記録されたUUIDと検出したext4 UUIDが一致することを確認してから、
  選択したDataをマウントします。Developer Preview用のテスト鍵は別物で、製品の信頼起点ではありません。
- **Login：** `org.nagi.login` XAPPは登録済み製品鍵で署名します。リリース用Package検証では
  有効な署名を必須とし、Packageの識別情報と実行体を検査します。署名済みsystem-service用boot catalogと
  Login XAPPは別の入力です。catalogの検証だけではLoginが起動することを証明しません。
- **System：** Systemイメージはdm-verity treeを含む読み取り専用形式で作成します。イメージのhashと
  root digest・saltを含むdm-verity設定を正規化metadataに記録し、そのmetadata全体に製品鍵で署名します。
  PID 1は署名を検証し、dm-verityを有効にしてSystemを読み取り専用でマウントします。UKI署名とUEFI
  Secure Bootは0.1の受入範囲外です。

固定した候補入力について、Data選択、Login Package、System metadataの署名は、それぞれhost検査で
検証されています。ただし、これらは別々の検査で、最終的に一致したリリースイメージの完成を示しません。
開発専用の限定QEMU試験では、正常なSystem fixtureを受け入れ、改ざんfixtureを拒否しましたが、
最終製品の信頼チェーンを検証したものではありません。

現行ソースにはリリース署名検証とSystemマウントのコードがありますが、電源投入からOwner設定または
ログイン、認証済みSession、Desktop、アプリ起動、ログアウトまたは再起動までの全経路を、最終製品
イメージで受け入れた記録はありません。Data、Login、System、initramfsの最終入力を揃えた統合と
ゲスト受入が残っています。この草案は製品の起動成功を主張しません。

## 既知の制限

- 0.1には一定時間後の自動ロック（idle lock）がありません。
- 0.1のアプリ文字入力は英数字に限られ、既存の入力欄が受け付ける空白も
  入力できます。日本語IME入力は利用できず、Wayland系text-input対応と
  合わせて0.2で扱う予定です。
- WS-10の6〜8（セッション取消し、Identity異常停止、復旧読込み）は、開発候補
  9bab2b47のserial試験でPASSしていますが、リリースイメージでは未受入です。
  開発試験のserial結果はリリース受入を示しません。
- 0.1の対象はQEMU x86-64参照環境です。物理PCや他の仮想環境への対応は約束しません。
- アプリ名は選択された範囲を表し、計画された全ワークフローや連携の完成を保証
  しません。各動作を利用する前に、リリース固有の受入記録を確認してください。
- Albert/Servoブラウザー、ローカルAI、音声、意味検索、A/B起動と復旧は0.1の範囲外です。
- Minagiは実験段階のソフトウェアであり、本番環境向けのセキュリティ保証を提供しません。
  [セキュリティポリシー](../../SECURITY.md)を参照してください。
- 最終qcow2と、イメージ固有の依存関係・カーネル・firmwareの通知情報は、この草案には
  ありません。[THIRD_PARTY_NOTICES.md](../../THIRD_PARTY_NOTICES.md)と
  [LICENSE_SCOPE.md](../../LICENSE_SCOPE.md)を参照してください。ソースの公開やこの草案は、
  コンパイル済みイメージの再配布許可を示しません。

## 不具合の報告

再現可能な製品または開発ツールの不具合は、
[GitHub issueフォーム](https://github.com/Roy-To/NagiOS/issues/new/choose)から報告して
ください。ソースrevision、ホスト/QEMU環境、最小の再現手順、個人情報を除いたログを
添えてください。資格情報、token、個人情報、ユーザー名を含むローカルパス、チャットIDは
投稿前に削除してください。

セキュリティ脆弱性の疑いは、**公開issueに投稿しないでください**。
リポジトリの **Security** タブから **Advisories → Report a vulnerability** を選び、
[SECURITY.md](../../SECURITY.md)の手順で非公開に報告してください。

## ライセンス

Minagiソースのライセンスは[LICENSE_SCOPE.md](../../LICENSE_SCOPE.md)に定めた範囲に
限られます。第三者のコンポーネントやアセットには各々の条件が適用されます。
現行の通知ファイルはソース準備の記録であり、完全な部品表やコンパイル済みイメージの
再配布許可を示すものではありません。
