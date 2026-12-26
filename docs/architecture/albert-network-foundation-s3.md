# Albert S-3 ネットワーク基盤案

0.2 の設計案。初期範囲は有線 IPv4 で、外部接続がなくても起動とローカル作業を続ける。[DEC-093](../product-decisions/DEC-093-network-service-linux-nagi-policy-offline.md) の Nagi Network Service を製品の窓口とし、[DEC-101](../product-decisions/DEC-101-device-connectivity-nagi-protocol-linux-research.md) に従って NetworkManager を優先評価する。Wi-Fi、IPv6 接続、プロキシ、VPN、LAN 接続許可は別に設計する。

## 構成案

| 項目 | 初期案 |
| --- | --- |
| アドレス取得 | 製品が選んだ有線インターフェースだけを NetworkManager の管理対象とし、DHCPv4 でアドレス、経路、DNS を得る。Network Service がリンクと lease 世代を管理する。切断・失効・更新失敗時は旧 lease の経路を使わせず、取得の結果を待たずに Desktop を開く。NetworkManager の依存・常駐メモリ・起動時間・配布条件を測る。採用できない場合は既存の小型 DHCP クライアントと比較する。 |
| 名前引き | Network Service が現 lease の設定を使い、仲介役だけが解決を依頼する。キャッシュは TTL と lease 世代に従い、経路・DNS の変更で破棄する。アプリには DNS や生ソケットへの権限を与えない。 |
| 状態表示 | Desktop に「未接続」「接続中」「接続済み」「接続失敗」を通知する。接続済みは有効なアドレスと経路を得た状態。DNS、宛先拒否、接続期限、TLS の失敗はアプリの個別結果とする。接続復帰で未承認の送信・同期は実行しない。 |
| Albert への接続 | S-4 の仲介役が既存の認証済み接続から呼出元と live Session を確認し、署名済み宣言と当該宛先への同意を再検証する。名前解決した同じ IP と要求ポートにだけ接続し、接続した TCP ストリームだけを渡す。別の名前への転送は新規要求として扱う。TLS の名前と証明書の検査は Albert 側の責務。Session 失効と同意取消しは既存の子停止・回収で渡した接続を閉じる。 |

#1179 §3 の宛先制限は、数値 IP 直接指定にも DNS の全応答にも適用する。ループバック、リンクローカル、プライベート、マルチキャスト、未指定、ブロードキャスト、予約範囲と、自機・選択リンク上の宛先は初期版では拒否する。IPv4 に正規化できる表記も同じ規則に通す。許可済みの IP を選んだ後は名前を引き直さない。名前解決と宛先分類の結果を、使用した lease 世代に結び付ける。接続開始直前と接続済み FD の引渡し直前はともに、同じ lease 世代と現在の利用者同意・live Session を再確認する。接続開始・引渡しの承認は lease 更新と同じ管理側で順序を確定し、接続待ちの間は更新を止めない。世代が違う場合は新規接続を始めず、すでに取得した FD は閉じて引き渡さない。宛先分類・同意・Session の確認ができない場合も同様とする。記録は結果種別と件数に限る。

## 有線 DHCPv4 の候補比較

Ubuntu AMD64 の固定パッケージから実行ファイルのバイト数と依存宣言を抽出した。いずれも評価用で、配布候補の Nagi バイナリとは別のビルド。

| 項目 | NetworkManager 1.46.0-1ubuntu2.8 | BusyBox 1:1.36.1-6ubuntu3.1 の udhcpc |
| --- | --- | --- |
| 実行ファイル | `/usr/sbin/NetworkManager` 3,407,256 B | `/usr/bin/busybox` 846,608 B。全 applet を含む。udhcpc 単独ビルドは未計測。 |
| 主な依存 | GLib、libnm、libudev、D-Bus システムバス、Netplan、polkit。固定パッケージの Depends を参照。 | 固定パッケージの Depends は libc6。取得したアドレス・経路・DNS の反映と通知には Nagi 側の連携が必要。 |
| 常駐メモリ | 未測定。マネージャーと当該構成が必要とする常駐プロセスを測る。 | 未測定。更新を維持するクライアントと Nagi 側の連携プロセスを測る。 |
| ライセンスの宣言 | パッケージの既定は GPL-2.0-or-later。ライブラリ等には別条件あり。 | パッケージは GPL-2.0-only。配布前に最終構成の条件を照合する。 |

同じ Linux Host、選択した有線リンク、DHCPv4 設定で、取得直後と安定時、更新後の各段階を比較する。各構成の常駐プロセスの `/proc/PID/smaps_rollup` から RSS と PSS を採取し、合計 PSS とプロセスごとの RSS を記録する。共有基盤は共通条件と増分を分ける。未取得・期限切れ・再取得の結果と計測時の固定版も記録し、採用判断に渡す。

照合したパッケージ SHA-256 は NetworkManager が `81aea426855ef11e234e365fa0b6e4e168b6ea3ecfe9582ed704dc736a0192a2`、BusyBox が `1b4d228ff9e4f07bd40d2532034296fd7cc176e0d53b8443b2060c9f261b7912`。[Ubuntu NetworkManager](https://packages.ubuntu.com/noble-updates/amd64/network-manager/download)、[Ubuntu BusyBox](https://packages.ubuntu.com/noble/amd64/busybox/download)

## 確認条件

- 合成リンクで DHCP 成功・無応答・期限切れ・更新・抜線を再現し、オフラインで起動と Notes 保存が進むこと、旧経路で新規接続しないことを確認する。
- 合成 DNS の公開／禁止アドレス、混在応答、名前の転送先、TTL と lease 更新を試す。禁止アドレスへの接続が発生せず、実際の接続先は検査済みの IP と一致することを確認する。 解決後・接続開始前の世代変更では接続呼出しが0件、接続待ちの世代変更では取得した FD の閉鎖と引渡し0件を、独立した対照で確認する。
- 未登録・拒否・許可・取消し・ログアウトを別々に試す。同意の状態を見てから接続し、取消し後の古い Session で接続できず、既存の接続は子回収で閉じることを確認する。状態表示は DNS／TLS 失敗を全体のリンク断と混同しない。
- Linux Host で模擬接続先と状態遷移を確かめた後、別承認で製品隔離下の直接通信拒否と有線 DHCP を確認する。

Claude 確認事項は、NetworkManager の評価結果と初期採用、DHCP から得た DNS を使う条件、宛先拒否範囲、S-4 の接続・失効契約。公開 API、権限名、製品実装はこの案で確定しない。
