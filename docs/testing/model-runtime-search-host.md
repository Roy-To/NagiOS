# Model Runtime と Search の Host 試験で直接呼び出していない公開関数

2026-12-12 の [main（b40b391f）](https://github.com/Roy-To/NagiOS/tree/b40b391f6364a228cc636f525345deff0e642a2b) で
**29 件**を抽出した。優先した 3 件の試験で、状態を読み出す 2 関数も直接検証した。残りは **24 件**。

| 対象 | 公開関数 | 追加前に直接呼び出しなし | 今回の試験で直接検証 | 残り |
|---|---:|---:|---:|---:|
| [Model Runtime](../workstreams/model-runtime.md)（`nagi-model-manager`） | 135 | 25 | 4 | 21 |
| [Search](../../user/nagi-search/src/lib.rs)（`nagi-search`） | 49 | 4 | 1 | 3 |
| 合計 | 184 | 29 | 5 | 24 |

## 優先した 3 件

解放の失敗による資源の再利用、削除済みの提供元への要求、無効な更新による保存データの破損を重く見た。
単純な値の読み出しや、既存の試験が間接的に失敗時の挙動を確認しているものは優先度を下げた。

| 順位 | 関数と定義位置 | 追加した Host 試験で確認すること |
|---|---|---|
| 1 | [InstalledModelService::unload](../../user/nagi-model-manager/src/installed_service.rs#L208) | [解放失敗と再試行](../../user/nagi-model-manager/src/installed_selection.rs#L1867)。失敗したセッションは隔離し、再試行で一度だけ解放する。解放後も再選択を拒否する。[InstalledModelService::resource_report](../../user/nagi-model-manager/src/installed_service.rs#L121)で残数も検証する。 |
| 2 | [ProviderAvailabilityRegistry::remove](../../user/nagi-model-manager/src/routing.rs#L78) | [登録の削除と経路選択](../../user/nagi-model-manager/src/routing.rs#L609)。二度目の削除は失敗し、手動指定では状態不明を返す。自動選択は削除した提供元を候補から外す。[ProviderAvailabilityRegistry::health](../../user/nagi-model-manager/src/routing.rs#L90)で他の提供元の状態も検証する。 |
| 3 | [MetadataRecord::validate](../../user/nagi-search/src/model.rs#L120) | [UTF-8 の境界と保存内容の維持](../../user/nagi-search/src/tests.rs#L238)。多バイト文字を含む`location` を上限の 4,096 バイトまで受理し、1 バイト超過で `LocationTooLong` を返す。更新拒否直後と再オープン後の両方で元のレコードが残る。 |

## 直接呼び出しがない残りの関数

### Model Runtime（21 件）

[ソース](../../user/nagi-model-manager/src/) からの相対位置。複数の名前と行番号は同じ順に並べた。

| 型 | 関数 | ファイル・行 | 確認したい点・既存の間接経路 |
|---|---|---|---|
| `AuthenticatedModelStoreSnapshot` | `manifest`, `chunk_count`, `sealed_table_bytes` | `authenticated_snapshot.rs` 238, 241, 244 | 検証した記述と、端数を含むチャンク数・表サイズの対応 |
| `Fat32ArtifactReader` | `into_inner` | `fat32.rs` 119 | 返却した読み取り元の状態 |
| `InstalledSelectionCandidate` | `receipt`, `reader` | `installed_selection.rs` 23, 29 | 候補の作成時に渡した値との対応 |
| `CapabilityId`, `RoleId`, `FormatId` | 各 `as_str` | `manifest.rs` 46, 48, 51 | 識別子の文字列表現 |
| `ModalityId` | `new`, `as_str` | `manifest.rs` 47 | 不正な識別子の拒否と正常値の往復 |
| `ResourceClassId` | `new` | `manifest.rs` 53 | 不正な識別子の拒否 |
| `ModelManifest` | `has_role` | `manifest.rs` 369 | モデル選択のロール照合から間接的に呼ばれる |
| `VerifiedInstallCandidate` | `store_identity`, `manifest`, `artifact_revision` | `receipts.rs` 104, 107, 110 | 検証済みの保存先、記述、リビジョンの組み合わせ |
| `ReceiptManager` | `store`, `reopen_verified_artifact` | `receipts.rs` 217, 484 | 後者は `reopen_receipts` 経由の試験あり。返すスナップショットはその経路で破棄される |
| `RoleDefaultPolicy` | `default_model_for` | `registry.rs` 190 | `use_role_policy` から間接的に呼ばれる |
| `LazyModelService` | `model_id` | `service.rs` 91 | サービスが保持するモデルとの対応 |
| `StructuredOutputSchema` | `document` | `structured.rs` 54 | 解析に成功したスキーマの内容 |

### Search（3 件）

| 関数 | 定義位置 | 確認したい点・既存の間接経路 |
|---|---|---|
| `Workspace::validate` | [model.rs 244](../../user/nagi-search/src/model.rs#L244) | 登録・変換から間接的に呼ばれる。セッション数とオブジェクト数の上限・超過 |
| `HostFileBackend::path` | [host.rs 44](../../user/nagi-search/src/host.rs#L44) | 作成時に指定したパスとの一致 |
| `GuestSnapshotBackend::into_file_store` | [guest.rs 93](../../user/nagi-search/src/guest.rs#L93) | Host の試験用ストアに書き込んだ後の所有権と内容 |

別ワークスペースの [Search Core](../../crates/nagi-search-core/Cargo.toml) は上の集計から分けた。
[専用の Host 試験](../../tests/search-core/acceptance.rs) と公開関数 22 件をソース上で照合すると、
[SearchCore::persist_ledger](../../crates/nagi-search-core/src/index.rs#L295) のみ直接呼び出しがない。
書き込み失敗からの再試行は `upsert` 経由で既存の試験がある。

## 数え方と再確認

- Linux x86-64、リポジトリ指定の Rust nightly で、`cargo rustdoc` の JSON に載る公開自由関数と型固有の公開関数を列挙した。`pub const fn` と `string_id!` 生成分を含む。trait のメソッド、テスト用 API、他のクレートからの再公開は除いた。
- 各パッケージ内の単体試験・試験補助コードと `tests/` の統合試験を対象に、`cargo rustc` の `-Zunpretty=thir-flat` で型解決後の参照先を照合した。同名の別型は区別した。`private-installed-acceptance-diagnostics` 有効時の `set_private_stage_observer` の試験も含めた。
- 実装内部からの間接呼び出しや他パッケージでの利用は直接試験に数えない。たとえば `MetadataRecord::validate` は追加前から登録時に呼ばれていた。これは静的な呼び出しの調査で、実行時の網羅率や全分岐の検証状況は示さない。

追加した 3 件だけをリポジトリのルートで実行する。

```sh
cargo test --locked --offline -p nagi-model-manager --lib -- --exact \
  installed_selection::tests::runtime_bridge::explicit_unload_retries_cleanup_without_lifting_quarantine \
  routing::tests::removing_a_provider_invalidates_its_manual_route_and_preserves_alternatives
cargo test --locked --offline -p nagi-search --lib -- --exact \
  tests::metadata_location_limit_counts_utf8_bytes_and_preserves_the_last_valid_record
```

`--offline` は依存パッケージの取得済み環境向け。上から 2 件、1 件の実行を確認する。
実モデルの推論、ゲスト起動、配布物の受け入れは対象外。
