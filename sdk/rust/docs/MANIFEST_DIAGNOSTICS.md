# App manifest v1 diagnostics

Run `nagi-pkg manifest validate <manifest.json>` to check one
[SDK manifest](APP_SDK_CONTRACT.md#manifest-v1). The loader checks JSON
structure and the SDK checks field values and relationships. Fix the first
reported error and run the command again. The [JSON Schema](../schemas/app-manifest.schema.json)
describes the file format. Package signing and launch are separate operations.

The CLI prints `invalid manifest: {error}` followed by usage on stderr and
exits with status 2. The tables give the text substituted for `{error}`.
For example, the second resource can produce
`invalid manifest: manifest.resources[1].uri must be an appres:// resource URI`.
`[i]` denotes a zero-based index. For duplicates it points to the later item.

## CLI arguments

Argument errors also exit with status 2 and print usage. They appear directly
on the first line, without the `invalid manifest: ` prefix.

| Message | 修正方法 |
| --- | --- |
| ``manifest requires the `validate` subcommand`` | `manifest` の後に `validate` を指定する |
| `missing manifest path` | JSON ファイルのパスを指定する |
| `too many manifest arguments` | 1 回に 1 ファイルだけ指定する |

## CLI file and JSON errors

The [host loader](../../../tools/nagi-pkg/src/app_manifest.rs) supplies the
operating system error for I/O failures and the parser position for JSON errors.
Object member names must be unique at every nesting level after JSON string
decoding. A duplicate member is reported as invalid JSON through the same parser
position message; the later value does not replace the earlier declaration.

| Message | 修正方法 |
| --- | --- |
| `manifest cannot be opened: {error}` | ファイルの存在と読み取り権限を確認する |
| `manifest cannot be read: {error}` | 通常のファイルを指定し、読み取りエラーを確認する |
| `manifest exceeds the 1048576 byte limit` | ファイル全体を 1 MiB 以下にする |
| `manifest is not valid JSON at line {line}, column {column}` | 指定位置付近の JSON 構文と UTF-8 を確認する |

## CLI field errors

`{path}` includes the root `manifest` and any field names and indices, such
as `manifest.intents[0].version` or `manifest.supportedLocales[1]`.
For unknown fields and invalid extension keys, the CLI prints the key only
if it contains 1–128 ASCII letters, digits, underscores or hyphens.
Otherwise it prints `<key>`.

| Message | 修正方法 |
| --- | --- |
| `{path} is required` | 指定された必須項目を追加する |
| `{path} is not recognized` | 項目名を確認し、独自の項目は `extensions` に移す |
| `{path} must be an object` | JSON オブジェクトを指定する |
| `{path} must be an array` | JSON 配列を指定する |
| `{path} must be a string` | 文字列を指定する。任意項目が不要なら省略する |
| `{path} must be a non-negative integer` | 0 以上の整数を引用符なしで指定する |
| `{path} must be at most 65535` | SDK の major・minor と intent の version を 16 ビット以内にする |
| `{path} must be at most 4294967295` | 状態のバージョンを 32 ビット以内にする |
| `manifest.origin must be first-party or third-party` | 提供元に応じてどちらかを選ぶ |
| `manifest.entrypoint.kind must be native or portable` | 実行形式に合う種類を選ぶ |
| `manifest.extensions.{key} must be namespaced` | `com.example.feature` のように名前空間を付ける |

## SDK diagnostics

`AppIdentity::new_detailed` and `AppManifestContract::validate_detailed` return
[ManifestDiagnostic](../src/app_contract/diagnostic.rs). Its `Display` output
is the message below. The CLI also checks the schema version before narrowing
it to the SDK type. The original `new` and `validate` methods return `AppError`.
`IncompatibleSdk` maps to `APP_INCOMPATIBLE_CONTRACT_VERSION` (2). All other
variants map to `APP_INVALID_MANIFEST` (1). Use these codes for IPC.

### Versions and identity

The current host supports SDK 1.0. `{major}.{minor}` is the requested version.
`AppIdMismatch` only applies to an inconsistent in-memory SDK identity.
The JSON loader derives the numeric `AppId` from `id`.

| Variant | Message | 修正方法 |
| --- | --- | --- |
| `UnsupportedSchema` | `manifest.schemaVersion must be 1` | v1 の形式で記述する |
| `IncompatibleSdk` | `manifest.sdkContractVersion must be compatible with host 1.0 (requested {major}.{minor})` | major が一致し、要求 minor 以上の SDK を使う |
| `InvalidId` | `manifest.id must be a reverse-domain identifier` | `com.example.app` のように指定する |
| `AppIdMismatch` | `manifest.id must match the derived AppId` | `AppIdentity::new` で ID を再計算する |
| `InvalidVersion` | `manifest.version must be a semantic version` | `1.0.0` などの SemVer を使う |
| `MissingPublisher` | `manifest.publisherId is required for first-party apps` | 発行者 ID を追加する |
| `InvalidPublisher` | `manifest.publisherId must be a reverse-domain identifier` | `com.example` のように指定する |

### Locales and display names

| Variant | Message | 修正方法 |
| --- | --- | --- |
| `MissingFallbackLocale` | `manifest.supportedLocales must include en-US` | 既定の `en-US` を追加する |
| `InvalidLocale` | `manifest.supportedLocales[i] must be a valid locale tag` | `ja-JP` などの言語タグを使う |
| `DuplicateLocale` | `manifest.supportedLocales[i] must be unique` | 重複する言語タグを除く |
| `BlankEnglishName` | `manifest.displayName.en-US must not be blank` | 英語の表示名を入力する |
| `BlankJapaneseName` | `manifest.displayName.ja-JP must not be blank` | 日本語の表示名を入力する |
| `MissingJapaneseLocale` | `manifest.supportedLocales must include ja-JP when displayName.ja-JP is present` | 対応言語に `ja-JP` を追加する |
| `MissingJapaneseName` | `manifest.displayName.ja-JP is required when supportedLocales includes ja-JP` | 日本語の表示名を追加する |

### Entrypoint, resources and state

Package paths use nonempty segments of ASCII letters, digits, dots, underscores
or hyphens separated by `/`. Omit leading slashes and segments `.` or `..`.
Resource URIs use `appres://` followed by such a path. A symbol matches
`[a-z0-9][a-z0-9._-]{0,127}` in full.

| Variant | Message | 修正方法 |
| --- | --- | --- |
| `InvalidTarget` | `manifest.entrypoint.target must be a package-relative path` | パッケージ内の実行ファイルを相対指定する |
| `InvalidIcon` | `manifest.icon must be an appres:// resource URI` | `appres://icons/app.svg` の形式にする |
| `DuplicateResource` | `manifest.resources[i].id must be unique` | リソース ID の重複を解消する |
| `InvalidResourceId` | `manifest.resources[i].id must be a valid symbol` | `app.icon` などの記号名を使う |
| `InvalidResourceUri` | `manifest.resources[i].uri must be an appres:// resource URI` | `appres://` に相対パスを続ける |
| `InvalidMediaType` | `manifest.resources[i].mediaType must be a canonical media type` | `image/svg+xml` のように小文字で指定する |
| `InvalidCurrentVersion` | `manifest.stateCompatibility.currentVersion must be at least 1` | 現行版を 1 以上にする |
| `InvalidMinimumVersion` | `manifest.stateCompatibility.minimumReadableVersion must be at least 1` | 読み込める最古の版を 1 以上にする |
| `UnreadableCurrentVersion` | `manifest.stateCompatibility.minimumReadableVersion must not exceed currentVersion` | 読み込める範囲に現行版を含める |

### Intents, capability requests and background services

Each collection has its own ID namespace. Capability IDs contain at least
two dot-separated segments and at most 128 characters in total. Each segment
starts with a lowercase ASCII letter and continues with lowercase ASCII
letters, digits or hyphens.

| Variant | Message | 修正方法 |
| --- | --- | --- |
| `DuplicateIntent` | `manifest.intents[i].id must be unique` | intent ID の重複を解消する |
| `InvalidIntentId` | `manifest.intents[i].id must be a valid symbol` | `app.open` などの記号名を使う |
| `InvalidIntentVersion` | `manifest.intents[i].version must be at least 1` | 1 以上の整数にする |
| `InvalidPayloadType` | `manifest.intents[i].payloadType must have the form symbol@version` | `app.item@1` のように数字の版を付ける |
| `InvalidRouteId` | `manifest.intents[i].routeId must be a valid symbol` | `open-item` などの記号名を使う |
| `DuplicateCapability` | `manifest.requestedCapabilities[i].id must be unique` | 同じ権限への要求を 1 件にまとめる |
| `InvalidCapabilityId` | `manifest.requestedCapabilities[i].id must be a namespaced capability ID` | `storage.read` のように名前空間を付ける |
| `InvalidPurposeKey` | `manifest.requestedCapabilities[i].purposeKey must be a valid symbol` | 用途を示す翻訳キーを記号名にする |
| `DuplicateService` | `manifest.backgroundServices[i].id must be unique` | サービス ID の重複を解消する |
| `InvalidServiceId` | `manifest.backgroundServices[i].id must be a valid symbol` | `app.indexer` などの記号名を使う |
| `InvalidServiceEntrypoint` | `manifest.backgroundServices[i].entrypoint must be a package-relative path` | サービスの実行ファイルを相対指定する |
| `InvalidActivation` | `manifest.backgroundServices[i].activation must be deferred, on-demand or system-event` | 起動条件を列挙された値から選ぶ |
