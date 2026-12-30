# Albert S-4の通信同意と子プロセスの回収

状態: 提案（M27.01。製品への配線は未実装）

[DEC-084](../product-decisions/DEC-084-nagi-permission-linux-sandbox-enforcement.md)、
[DEC-085](../product-decisions/DEC-085-linux-transport-nagi-service-broker.md)、
[DEC-093](../product-decisions/DEC-093-network-service-linux-nagi-policy-offline.md)、
[ADR 0051](0051-user-consent-for-manifest-grants.md)、
[S-3の通信サービス](../architecture/albert-network-service-lifecycle-s3.md)に従う。

## 同意から接続まで

- Network Serviceの仲介役は、既存の認証済み接続から実際の呼出元を取得し、C1の
  live Session、Profile、Albertの登録済み起動実体、署名済みmanifestの宣言を照合する。
  接続要求から受け取るのは正規化対象の宛先とポート。アプリが申告する利用者や
  Sessionを同意の根拠にしない。
- 同意画面は信頼されたOSの経路で開き、確認する宛先とポートを利用者に示す。
  許可は当該Session、起動実体、正規化済み宛先とポートに結び付ける。
  未同意、拒否、照合不能は、名前解決と接続の前に拒否する。
  同意はSession内に限り、再ログインや再起動では新たに求める。
- 仲介役は[S-3のIPv4宛先制限](../architecture/albert-network-foundation-s3.md)を、
  数値IPとDNS応答のすべてに適用する。照合済みIPと要求ポートへの接続を開始し、
  同じ宛先につながったTCPストリームだけを当該子へ渡す。
  接続前と引渡し前に、同意、Session、起動実体、leaseの現行性を再確認する。
  接続待ち中も同意とleaseを更新できる。別宛先への転送には新たな同意が要る。
  TLSの名前と証明書はAlbertが検証する。

## 取消しと回収

取消し、Sign out、Session失効を処理する所有側が、先に該当する同意と保留中の
接続を失効させる。失効と最終引渡しの順序は同じ所有側で確定する。失効が先なら、
接続が完了していてもストリームを破棄する。引渡しが先なら、監督が正確な子
プロセスを停止・回収して、子に渡した接続を閉じる。引渡し先は監督が所有する
起動実体に限定し、他の起動実体へのストリーム再委譲を許さない。停止要求の成功だけで
回収済みとせず、回収を確認するまで該当する起動枠から新たに接続を渡さない。

S-4は既存の隔離を保ち、Albertからの直接通信を閉じた状態で仲介を使う。
権限名の追加が必要と判明した場合は、その追加を別の判断に戻す。

## 確認

[nagi-network-broker-contract](../../crates/nagi-network-broker-contract/tests/contract.rs)の
Host試験は、同意が欠けた場合と別Sessionでは名前解決へ進まず、取消し後は接続を開始できず、
接続待ち中の取消しでは取得済みストリームが破棄されることを合成入力で確認する。

製品受入では、OSの認証済み同意画面、Sessionと宛先の結合、既存接続を閉じる子の正確な回収、
直接通信の拒否、許可済み実HTTPS描画を起動したLinuxでそれぞれ確認する。
