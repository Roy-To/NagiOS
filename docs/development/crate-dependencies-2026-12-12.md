# Cargo 依存 crate のライセンスと最終更新（2026-12-12）

[main の b40b391f](https://github.com/Roy-To/NagiOS/tree/b40b391f6364a228cc636f525345deff0e642a2b)
で追跡していた **51個の Cargo.lock** と **101個の Cargo.toml** を対象とした。
ホスト用ツール、テスト、ビルド時、任意機能、他ターゲットの依存も含む。
製品に同梱される範囲や再配布の可否は判定していない。[Legal の仕様](../legal/README.md)も参照。

| 取得元 | 数え方 | 件数 |
| --- | --- | ---: |
| [crates.io の直接依存](#cratesio-の直接依存) | ローカルパッケージが直接参照する20種類の crate の固定版 | 23 |
| [crates.io の推移依存](#cratesio-の推移依存) | 直接参照がない名前と版の組 | 186 |
| [Git 固定](#git-固定) | 名前・版・リビジョンの組 | 2 |
| [ローカル](#ローカル) | `path` で指定される依存先の manifest | 63 |

## 読み方と再集計方法

1. `git ls-files '*Cargo.lock'` で得た全ファイルの `[[package]]` を取得元、名前、版でまとめた。
   同じ組が複数ある場合は1行にまとめ、「lock 数」にその組を含むファイル数を示した。
   ローカルパッケージの `dependencies` を同じロックファイル内のパッケージと照合した。
   1つでも直接参照がある版を直接依存に分類した。同じ名前でも版ごとに分類は異なる。
2. crates.io の **191種類・209版** は、配布アーカイブの SHA-256 と
   [レジストリのインデックス](https://doc.rust-lang.org/cargo/reference/registry-index.html) の
   `cksum` をロックの `checksum` と照合した。ライセンスは各固定版の配布物の
   `Cargo.toml` にある `package.license` をそのまま記載し、旧式の `/` 表記も保持した。
3. 日付はすべて日本時間。固定版公開日はその版の `pubtime`、
   **最終更新日**は調査時点の全公開版で最も新しい `pubtime` を用いた。
   プレリリースや旧系列への修正も含む。括弧内の版は公開日時順で最も新しいもので、推奨更新先を示すものではない。
   Git・ローカルは対象コミット時点で各ディレクトリに最後に変更を加えたコミットの日付を用いた。
4. **†** は調査時にレジストリで `yanked = true` だった固定版。
   `pin-project-lite` 0.2.17 と `serde`、`serde_core`、`serde_derive` 1.0.229 が該当する。
   既存のロックでは使用できるが、新たな依存解決では通常選択されない。
   棚卸しのための一時的な依存解決は表に含めていない。

## crates.io の直接依存

| crate | 固定版 | license（固定版） | 固定版公開日 | 最終更新日（公開版） | lock 数 |
| --- | --- | --- | --- | --- | ---: |
| [cap-std](https://crates.io/crates/cap-std/4.0.3) | `4.0.3` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | 2026-08-21 | 2026-08-21 (`3.4.6`) | 7 |
| [ed25519-dalek](https://crates.io/crates/ed25519-dalek/2.1.1) | `2.1.1` | `BSD-3-Clause` | 2024-02-07 | 2026-07-07 (`3.0.0`) | 19 |
| [getrandom](https://crates.io/crates/getrandom/0.4.3) | `0.4.3` | `MIT OR Apache-2.0` | 2026-06-18 | 2026-12-07 (`0.4.4`) | 18 |
| [itoa](https://crates.io/crates/itoa/1.0.18) | `1.0.18` | `MIT OR Apache-2.0` | 2026-03-20 | 2026-11-09 (`1.0.19`) | 18 |
| [jbonsai](https://crates.io/crates/jbonsai/0.4.2) | `0.4.2` | `BSD-3-Clause` | 2026-06-21 | 2026-06-21 (`0.4.2`) | 2 |
| [jlabel](https://crates.io/crates/jlabel/0.1.10) | `0.1.10` | `BSD-3-Clause` | 2026-06-16 | 2026-06-16 (`0.1.10`) | 2 |
| [jpreprocess](https://crates.io/crates/jpreprocess/0.15.0) | `0.15.0` | `BSD-3-Clause` | 2026-06-11 | 2026-11-25 (`0.17.0`) | 2 |
| [libc](https://crates.io/crates/libc/0.2.189) | `0.2.189` | `MIT OR Apache-2.0` | 2026-07-22 | 2026-10-17 (`0.2.191`) | 21 |
| [libc](https://crates.io/crates/libc/0.2.191) | `0.2.191` | `MIT OR Apache-2.0` | 2026-10-17 | 2026-10-17 (`0.2.191`) | 7 |
| [libm](https://crates.io/crates/libm/0.2.16) | `0.2.16` | `MIT` | 2026-01-24 | 2026-01-24 (`0.2.16`) | 1 |
| [lindera-dictionary](https://crates.io/crates/lindera-dictionary/3.0.7) | `3.0.7` | `MIT` | 2026-04-24 | 2026-12-12 (`7.4.2`) | 2 |
| [rustix](https://crates.io/crates/rustix/1.1.4) | `1.1.4` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | 2026-02-23 | 2026-10-27 (`1.1.6`) | 9 |
| [rustix](https://crates.io/crates/rustix/1.1.6) | `1.1.6` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | 2026-10-27 | 2026-10-27 (`1.1.6`) | 1 |
| [semver](https://crates.io/crates/semver/1.0.28) | `1.0.28` | `MIT OR Apache-2.0` | 2026-04-04 | 2026-04-04 (`1.0.28`) | 20 |
| [serde](https://crates.io/crates/serde/1.0.229) | `1.0.229` † | `MIT OR Apache-2.0` | 2026-07-19 | 2026-12-09 (`1.0.230`) | 28 |
| [serde_json](https://crates.io/crates/serde_json/1.0.151) | `1.0.151` | `MIT OR Apache-2.0` | 2026-07-20 | 2026-12-07 (`1.0.157`) | 19 |
| [serde_json](https://crates.io/crates/serde_json/1.0.154) | `1.0.154` | `MIT OR Apache-2.0` | 2026-10-12 | 2026-12-07 (`1.0.157`) | 9 |
| [sha2](https://crates.io/crates/sha2/0.10.9) | `0.10.9` | `MIT OR Apache-2.0` | 2025-04-30 | 2026-12-01 (`0.11.3`) | 32 |
| [smoltcp](https://crates.io/crates/smoltcp/0.12.0) | `0.12.0` | `0BSD` | 2024-11-28 | 2026-08-17 (`0.14.0`) | 3 |
| [toml](https://crates.io/crates/toml/0.8.19) | `0.8.19` | `MIT OR Apache-2.0` | 2024-08-01 | 2026-11-25 (`1.2.3+spec-1.1.0`) | 2 |
| [unicode-segmentation](https://crates.io/crates/unicode-segmentation/1.13.3) | `1.13.3` | `MIT OR Apache-2.0` | 2026-06-02 | 2026-12-09 (`1.14.0`) | 3 |
| [url](https://crates.io/crates/url/2.5.8) | `2.5.8` | `MIT OR Apache-2.0` | 2026-01-06 | 2026-11-21 (`2.5.9`) | 3 |
| [zeroize](https://crates.io/crates/zeroize/1.9.0) | `1.9.0` | `Apache-2.0 OR MIT` | 2026-06-13 | 2026-11-17 (`1.9.2`) | 4 |

## crates.io の推移依存

| crate | 固定版 | license（固定版） | 固定版公開日 | 最終更新日（公開版） | lock 数 |
| --- | --- | --- | --- | --- | ---: |
| [aho-corasick](https://crates.io/crates/aho-corasick/1.1.5) | `1.1.5` | `Unlicense OR MIT` | 2026-08-03 | 2026-08-03 (`1.1.5`) | 2 |
| [ambient-authority](https://crates.io/crates/ambient-authority/0.0.2) | `0.0.2` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | 2023-04-07 | 2023-04-07 (`0.0.2`) | 7 |
| [anyhow](https://crates.io/crates/anyhow/1.0.104) | `1.0.104` | `MIT OR Apache-2.0` | 2026-07-19 | 2026-11-23 (`1.0.105`) | 2 |
| [approx](https://crates.io/crates/approx/0.5.1) | `0.5.1` | `Apache-2.0` | 2022-01-23 | 2026-12-02 (`0.7.0`) | 2 |
| [autocfg](https://crates.io/crates/autocfg/1.5.1) | `1.5.1` | `Apache-2.0 OR MIT` | 2026-05-22 | 2026-05-22 (`1.5.1`) | 2 |
| [bincode](https://crates.io/crates/bincode/2.0.1) | `2.0.1` | `MIT` | 2025-03-11 | 2025-12-17 (`3.0.0`) | 2 |
| [bincode_derive](https://crates.io/crates/bincode_derive/2.0.1) | `2.0.1` | `MIT` | 2025-03-11 | 2025-12-17 (`3.0.0`) | 2 |
| [bitflags](https://crates.io/crates/bitflags/1.3.2) | `1.3.2` | `MIT/Apache-2.0` | 2021-08-16 | 2026-09-10 (`2.13.2`) | 5 |
| [bitflags](https://crates.io/crates/bitflags/2.13.2) | `2.13.2` | `MIT OR Apache-2.0` | 2026-09-10 | 2026-09-10 (`2.13.2`) | 10 |
| [block-buffer](https://crates.io/crates/block-buffer/0.10.4) | `0.10.4` | `MIT OR Apache-2.0` | 2023-03-09 | 2026-12-07 (`0.12.2`) | 32 |
| [bumpalo](https://crates.io/crates/bumpalo/3.20.3) | `3.20.3` | `MIT OR Apache-2.0` | 2026-05-22 | 2026-11-14 (`3.20.4`) | 2 |
| [bytecheck](https://crates.io/crates/bytecheck/0.8.3) | `0.8.3` | `MIT` | 2026-08-05 | 2026-08-05 (`0.8.3`) | 2 |
| [bytecheck_derive](https://crates.io/crates/bytecheck_derive/0.8.3) | `0.8.3` | `MIT` | 2026-08-05 | 2026-08-05 (`0.8.3`) | 2 |
| [byteorder](https://crates.io/crates/byteorder/1.5.0) | `1.5.0` | `Unlicense OR MIT` | 2023-10-06 | 2026-12-01 (`1.5.1`) | 5 |
| [bytes](https://crates.io/crates/bytes/1.12.1) | `1.12.1` | `MIT` | 2026-07-08 | 2026-11-18 (`1.12.2`) | 2 |
| [cap-primitives](https://crates.io/crates/cap-primitives/4.0.3) | `4.0.3` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | 2026-08-21 | 2026-08-21 (`3.4.6`) | 7 |
| [cfg-if](https://crates.io/crates/cfg-if/1.0.5) | `1.0.5` | `MIT OR Apache-2.0` | 2026-09-17 | 2026-09-17 (`1.0.5`) | 32 |
| [core_detect](https://crates.io/crates/core_detect/1.0.0) | `1.0.0` | `MIT/Apache-2.0` | 2021-05-10 | 2021-05-10 (`1.0.0`) | 2 |
| [cpufeatures](https://crates.io/crates/cpufeatures/0.2.17) | `0.2.17` | `MIT OR Apache-2.0` | 2025-01-25 | 2026-12-10 (`0.3.2`) | 32 |
| [crypto-common](https://crates.io/crates/crypto-common/0.1.7) | `0.1.7` | `MIT OR Apache-2.0` | 2025-11-12 | 2026-05-20 (`0.2.2`) | 32 |
| [csv](https://crates.io/crates/csv/1.4.0) | `1.4.0` | `Unlicense/MIT` | 2025-10-17 | 2025-10-17 (`1.4.0`) | 2 |
| [csv-core](https://crates.io/crates/csv-core/0.1.13) | `0.1.13` | `Unlicense/MIT` | 2025-10-17 | 2025-10-17 (`0.1.13`) | 2 |
| [curve25519-dalek](https://crates.io/crates/curve25519-dalek/4.1.3) | `4.1.3` | `BSD-3-Clause` | 2024-06-19 | 2026-11-29 (`5.1.0`) | 19 |
| [curve25519-dalek-derive](https://crates.io/crates/curve25519-dalek-derive/0.1.1) | `0.1.1` | `MIT/Apache-2.0` | 2023-11-01 | 2023-11-01 (`0.1.1`) | 19 |
| [daachorse](https://crates.io/crates/daachorse/2.1.1) | `2.1.1` | `MIT OR Apache-2.0` | 2026-04-25 | 2026-10-18 (`5.1.0`) | 2 |
| [darling](https://crates.io/crates/darling/0.20.11) | `0.20.11` | `MIT` | 2025-03-29 | 2026-08-21 (`0.24.1`) | 2 |
| [darling_core](https://crates.io/crates/darling_core/0.20.11) | `0.20.11` | `MIT` | 2025-03-29 | 2026-08-21 (`0.24.1`) | 2 |
| [darling_macro](https://crates.io/crates/darling_macro/0.20.11) | `0.20.11` | `MIT` | 2025-03-29 | 2026-08-21 (`0.24.1`) | 2 |
| [derive_builder](https://crates.io/crates/derive_builder/0.20.2) | `0.20.2` | `MIT OR Apache-2.0` | 2024-10-09 | 2024-10-09 (`0.20.2`) | 2 |
| [derive_builder_core](https://crates.io/crates/derive_builder_core/0.20.2) | `0.20.2` | `MIT OR Apache-2.0` | 2024-10-09 | 2024-10-09 (`0.20.2`) | 2 |
| [derive_builder_macro](https://crates.io/crates/derive_builder_macro/0.20.2) | `0.20.2` | `MIT OR Apache-2.0` | 2024-10-09 | 2024-10-09 (`0.20.2`) | 2 |
| [digest](https://crates.io/crates/digest/0.10.7) | `0.10.7` | `MIT OR Apache-2.0` | 2023-05-20 | 2026-05-03 (`0.11.3`) | 32 |
| [displaydoc](https://crates.io/crates/displaydoc/0.2.7) | `0.2.7` | `MIT OR Apache-2.0` | 2026-07-28 | 2026-07-28 (`0.2.7`) | 3 |
| [ed25519](https://crates.io/crates/ed25519/2.2.3) | `2.2.3` | `Apache-2.0 OR MIT` | 2023-10-16 | 2026-05-04 (`3.0.0`) | 19 |
| [encoding_rs](https://crates.io/crates/encoding_rs/0.8.42) | `0.8.42` | `(Apache-2.0 OR MIT) AND BSD-3-Clause` | 2026-09-24 | 2026-10-30 (`0.8.44`) | 2 |
| [encoding_rs_io](https://crates.io/crates/encoding_rs_io/0.1.8) | `0.1.8` | `MIT OR Apache-2.0` | 2026-08-04 | 2026-08-04 (`0.1.8`) | 2 |
| [equivalent](https://crates.io/crates/equivalent/1.0.2) | `1.0.2` | `Apache-2.0 OR MIT` | 2025-02-15 | 2026-10-14 (`1.0.3`) | 4 |
| [errno](https://crates.io/crates/errno/0.3.14) | `0.3.14` | `MIT OR Apache-2.0` | 2025-09-09 | 2026-11-12 (`0.3.15`) | 8 |
| [errno](https://crates.io/crates/errno/0.3.15) | `0.3.15` | `MIT OR Apache-2.0` | 2026-11-12 | 2026-11-12 (`0.3.15`) | 2 |
| [fastrand](https://crates.io/crates/fastrand/2.5.0) | `2.5.0` | `Apache-2.0 OR MIT` | 2026-07-19 | 2026-07-19 (`2.5.0`) | 2 |
| [fiat-crypto](https://crates.io/crates/fiat-crypto/0.2.9) | `0.2.9` | `MIT OR Apache-2.0 OR BSD-1-Clause` | 2024-05-13 | 2025-06-04 (`0.3.0`) | 19 |
| [fnv](https://crates.io/crates/fnv/1.0.7) | `1.0.7` | `Apache-2.0 / MIT` | 2020-05-15 | 2020-05-15 (`1.0.7`) | 2 |
| [form_urlencoded](https://crates.io/crates/form_urlencoded/1.2.2) | `1.2.2` | `MIT OR Apache-2.0` | 2025-08-21 | 2026-11-21 (`1.2.3`) | 3 |
| [fs-set-times](https://crates.io/crates/fs-set-times/0.20.3) | `0.20.3` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | 2025-03-11 | 2026-12-02 (`0.20.4`) | 7 |
| [futures-core](https://crates.io/crates/futures-core/0.3.34) | `0.3.34` | `MIT OR Apache-2.0` | 2026-08-11 | 2026-08-11 (`0.3.34`) | 1 |
| [futures-task](https://crates.io/crates/futures-task/0.3.34) | `0.3.34` | `MIT OR Apache-2.0` | 2026-08-11 | 2026-08-11 (`0.3.34`) | 1 |
| [futures-util](https://crates.io/crates/futures-util/0.3.34) | `0.3.34` | `MIT OR Apache-2.0` | 2026-08-11 | 2026-08-11 (`0.3.34`) | 1 |
| [generic-array](https://crates.io/crates/generic-array/0.14.7) | `0.14.7` | `MIT` | 2023-03-28 | 2026-08-14 (`1.4.5`) | 32 |
| [glob](https://crates.io/crates/glob/0.3.4) | `0.3.4` | `MIT OR Apache-2.0` | 2026-07-21 | 2026-07-21 (`0.3.4`) | 2 |
| [hash32](https://crates.io/crates/hash32/0.3.1) | `0.3.1` | `MIT OR Apache-2.0` | 2022-08-09 | 2025-05-27 (`1.0.0`) | 3 |
| [hashbrown](https://crates.io/crates/hashbrown/0.17.1) | `0.17.1` | `MIT OR Apache-2.0` | 2026-05-09 | 2026-11-22 (`0.17.2`) | 4 |
| [heapless](https://crates.io/crates/heapless/0.8.0) | `0.8.0` | `MIT OR Apache-2.0` | 2023-11-09 | 2026-11-18 (`0.9.4`) | 3 |
| [heck](https://crates.io/crates/heck/0.5.0) | `0.5.0` | `MIT OR Apache-2.0` | 2024-03-13 | 2024-03-13 (`0.5.0`) | 2 |
| [hermit-abi](https://crates.io/crates/hermit-abi/0.5.3) | `0.5.3` | `MIT OR Apache-2.0` | 2026-08-31 | 2026-08-31 (`0.5.3`) | 2 |
| [icu_collections](https://crates.io/crates/icu_collections/2.3.0) | `2.3.0` | `Unicode-3.0` | 2026-08-14 | 2026-10-22 (`2.4.0`) | 3 |
| [icu_locale_core](https://crates.io/crates/icu_locale_core/2.3.0) | `2.3.0` | `Unicode-3.0` | 2026-08-14 | 2026-10-22 (`2.4.0`) | 3 |
| [icu_normalizer](https://crates.io/crates/icu_normalizer/2.3.0) | `2.3.0` | `Unicode-3.0` | 2026-08-14 | 2026-10-22 (`2.4.0`) | 3 |
| [icu_normalizer_data](https://crates.io/crates/icu_normalizer_data/2.3.0) | `2.3.0` | `Unicode-3.0` | 2026-08-14 | 2026-10-22 (`2.4.0`) | 3 |
| [icu_properties](https://crates.io/crates/icu_properties/2.3.0) | `2.3.0` | `Unicode-3.0` | 2026-08-14 | 2026-10-22 (`2.4.0`) | 3 |
| [icu_properties_data](https://crates.io/crates/icu_properties_data/2.3.0) | `2.3.0` | `Unicode-3.0` | 2026-08-14 | 2026-10-22 (`2.4.0`) | 3 |
| [icu_provider](https://crates.io/crates/icu_provider/2.3.1) | `2.3.1` | `Unicode-3.0` | 2026-08-21 | 2026-10-22 (`2.4.0`) | 3 |
| [ident_case](https://crates.io/crates/ident_case/1.0.1) | `1.0.1` | `MIT/Apache-2.0` | 2019-03-19 | 2019-03-19 (`1.0.1`) | 2 |
| [idna](https://crates.io/crates/idna/1.1.0) | `1.1.0` | `MIT OR Apache-2.0` | 2025-08-21 | 2025-08-21 (`1.1.0`) | 3 |
| [idna_adapter](https://crates.io/crates/idna_adapter/1.2.2) | `1.2.2` | `Apache-2.0 OR MIT` | 2026-04-28 | 2026-04-28 (`1.2.2`) | 3 |
| [indexmap](https://crates.io/crates/indexmap/2.14.2) | `2.14.2` | `Apache-2.0 OR MIT` | 2026-09-05 | 2026-12-12 (`2.15.0`) | 4 |
| [io-extras](https://crates.io/crates/io-extras/0.19.0) | `0.19.0` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | 2025-08-07 | 2026-12-02 (`0.19.1`) | 7 |
| [io-lifetimes](https://crates.io/crates/io-lifetimes/2.0.4) | `2.0.4` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | 2024-12-04 | 2026-12-02 (`3.0.2`) | 7 |
| [io-lifetimes](https://crates.io/crates/io-lifetimes/3.0.1) | `3.0.1` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | 2025-08-07 | 2026-12-02 (`3.0.2`) | 7 |
| [ipnet](https://crates.io/crates/ipnet/2.12.2) | `2.12.2` | `MIT OR Apache-2.0` | 2026-09-06 | 2026-11-29 (`2.12.3`) | 7 |
| [itoa](https://crates.io/crates/itoa/1.0.19) | `1.0.19` | `MIT OR Apache-2.0` | 2026-11-09 | 2026-11-09 (`1.0.19`) | 10 |
| [jlabel-question](https://crates.io/crates/jlabel-question/0.1.10) | `0.1.10` | `BSD-3-Clause` | 2026-06-16 | 2026-06-16 (`0.1.10`) | 2 |
| [jpreprocess-core](https://crates.io/crates/jpreprocess-core/0.15.0) | `0.15.0` | `BSD-3-Clause` | 2026-06-11 | 2026-11-25 (`0.17.0`) | 2 |
| [jpreprocess-dictionary](https://crates.io/crates/jpreprocess-dictionary/0.15.0) | `0.15.0` | `BSD-3-Clause` | 2026-06-11 | 2026-11-25 (`0.17.0`) | 2 |
| [jpreprocess-jpcommon](https://crates.io/crates/jpreprocess-jpcommon/0.15.0) | `0.15.0` | `BSD-3-Clause` | 2026-06-11 | 2026-11-25 (`0.17.0`) | 2 |
| [jpreprocess-njd](https://crates.io/crates/jpreprocess-njd/0.15.0) | `0.15.0` | `BSD-3-Clause` | 2026-06-11 | 2026-11-25 (`0.17.0`) | 2 |
| [jpreprocess-window](https://crates.io/crates/jpreprocess-window/0.15.0) | `0.15.0` | `BSD-3-Clause` | 2026-06-11 | 2026-11-25 (`0.17.0`) | 2 |
| [js-sys](https://crates.io/crates/js-sys/0.3.94) | `0.3.94` | `MIT OR Apache-2.0` | 2026-04-01 | 2026-10-30 (`0.3.107`) | 1 |
| [js-sys](https://crates.io/crates/js-sys/0.3.106) | `0.3.106` | `MIT OR Apache-2.0` | 2026-09-25 | 2026-10-30 (`0.3.107`) | 1 |
| [kanaria](https://crates.io/crates/kanaria/0.2.0) | `0.2.0` | `MIT` | 2020-02-24 | 2020-02-24 (`0.2.0`) | 2 |
| [libc](https://crates.io/crates/libc/0.2.174) | `0.2.174` | `MIT OR Apache-2.0` | 2025-06-18 | 2026-10-17 (`0.2.191`) | 2 |
| [libc](https://crates.io/crates/libc/0.2.190) | `0.2.190` | `MIT OR Apache-2.0` | 2026-10-03 | 2026-10-17 (`0.2.191`) | 6 |
| [lindera](https://crates.io/crates/lindera/3.0.7) | `3.0.7` | `MIT` | 2026-04-24 | 2026-12-12 (`7.4.2`) | 2 |
| [linux-raw-sys](https://crates.io/crates/linux-raw-sys/0.12.1) | `0.12.1` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | 2025-12-23 | 2025-12-23 (`0.12.1`) | 10 |
| [litemap](https://crates.io/crates/litemap/0.8.3) | `0.8.3` | `Unicode-3.0` | 2026-08-14 | 2026-08-14 (`0.8.3`) | 3 |
| [log](https://crates.io/crates/log/0.4.34) | `0.4.34` | `MIT OR Apache-2.0` | 2026-08-22 | 2026-10-31 (`0.4.35`) | 2 |
| [managed](https://crates.io/crates/managed/0.8.0) | `0.8.0` | `0BSD` | 2020-07-04 | 2020-07-04 (`0.8.0`) | 3 |
| [maybe-owned](https://crates.io/crates/maybe-owned/0.3.4) | `0.3.4` | `MIT OR Apache-2.0` | 2020-05-23 | 2020-05-23 (`0.3.4`) | 7 |
| [memchr](https://crates.io/crates/memchr/2.8.3) | `2.8.3` | `Unlicense OR MIT` | 2026-07-08 | 2026-12-06 (`2.8.4`) | 28 |
| [memmap2](https://crates.io/crates/memmap2/0.9.11) | `0.9.11` | `MIT OR Apache-2.0` | 2026-06-23 | 2026-10-22 (`0.9.12`) | 2 |
| [multiversion_no_op](https://crates.io/crates/multiversion_no_op/1.0.0) | `1.0.0` | `Apache-2.0 OR MIT` | 2026-07-30 | 2026-07-30 (`1.0.0`) | 2 |
| [munge](https://crates.io/crates/munge/0.4.7) | `0.4.7` | `MIT` | 2025-09-29 | 2025-09-29 (`0.4.7`) | 2 |
| [munge_macro](https://crates.io/crates/munge_macro/0.4.7) | `0.4.7` | `MIT` | 2025-09-29 | 2025-09-29 (`0.4.7`) | 2 |
| [nom](https://crates.io/crates/nom/8.0.0) | `8.0.0` | `MIT` | 2025-01-27 | 2025-01-27 (`8.0.0`) | 2 |
| [num-traits](https://crates.io/crates/num-traits/0.2.19) | `0.2.19` | `MIT OR Apache-2.0` | 2024-05-04 | 2024-05-04 (`0.2.19`) | 2 |
| [num_cpus](https://crates.io/crates/num_cpus/1.17.0) | `1.17.0` | `MIT OR Apache-2.0` | 2025-05-31 | 2025-05-31 (`1.17.0`) | 2 |
| [once_cell](https://crates.io/crates/once_cell/1.21.4) | `1.21.4` | `MIT OR Apache-2.0` | 2026-03-12 | 2026-03-12 (`1.21.4`) | 9 |
| [percent-encoding](https://crates.io/crates/percent-encoding/2.3.2) | `2.3.2` | `MIT OR Apache-2.0` | 2025-08-21 | 2025-08-21 (`2.3.2`) | 3 |
| [phf](https://crates.io/crates/phf/0.13.1) | `0.13.1` | `MIT` | 2025-08-23 | 2026-06-21 (`0.14.0`) | 2 |
| [phf_generator](https://crates.io/crates/phf_generator/0.13.1) | `0.13.1` | `MIT` | 2025-08-23 | 2026-06-21 (`0.14.0`) | 2 |
| [phf_macros](https://crates.io/crates/phf_macros/0.13.1) | `0.13.1` | `MIT` | 2025-08-23 | 2026-06-21 (`0.14.0`) | 2 |
| [phf_shared](https://crates.io/crates/phf_shared/0.13.1) | `0.13.1` | `MIT` | 2025-08-23 | 2026-06-21 (`0.14.0`) | 2 |
| [pin-project-lite](https://crates.io/crates/pin-project-lite/0.2.17) | `0.2.17` † | `Apache-2.0 OR MIT` | 2026-02-28 | 2026-12-03 (`0.2.19`) | 1 |
| [potential_utf](https://crates.io/crates/potential_utf/0.1.6) | `0.1.6` | `Unicode-3.0` | 2026-08-14 | 2026-08-14 (`0.1.6`) | 3 |
| [proc-macro2](https://crates.io/crates/proc-macro2/1.0.107) | `1.0.107` | `MIT OR Apache-2.0` | 2026-07-19 | 2026-07-19 (`1.0.107`) | 32 |
| [ptr_meta](https://crates.io/crates/ptr_meta/0.3.2) | `0.3.2` | `MIT` | 2026-08-05 | 2026-08-05 (`0.3.2`) | 2 |
| [ptr_meta_derive](https://crates.io/crates/ptr_meta_derive/0.3.2) | `0.3.2` | `MIT` | 2026-08-05 | 2026-08-05 (`0.3.2`) | 2 |
| [quote](https://crates.io/crates/quote/1.0.47) | `1.0.47` | `MIT OR Apache-2.0` | 2026-07-19 | 2026-07-19 (`1.0.47`) | 32 |
| [r-efi](https://crates.io/crates/r-efi/6.0.0) | `6.0.0` | `MIT OR Apache-2.0 OR LGPL-2.1-or-later` | 2026-02-03 | 2026-11-13 (`7.2.0`) | 18 |
| [rancor](https://crates.io/crates/rancor/0.1.3) | `0.1.3` | `MIT` | 2026-08-05 | 2026-08-05 (`0.1.3`) | 2 |
| [regex](https://crates.io/crates/regex/1.13.1) | `1.13.1` | `MIT OR Apache-2.0` | 2026-07-16 | 2026-11-18 (`1.13.2`) | 2 |
| [regex-automata](https://crates.io/crates/regex-automata/0.4.18) | `0.4.18` | `MIT OR Apache-2.0` | 2026-08-04 | 2026-11-18 (`0.4.19`) | 2 |
| [regex-syntax](https://crates.io/crates/regex-syntax/0.8.11) | `0.8.11` | `MIT OR Apache-2.0` | 2026-06-10 | 2026-11-18 (`0.8.12`) | 2 |
| [rend](https://crates.io/crates/rend/0.5.4) | `0.5.4` | `MIT` | 2026-07-03 | 2026-07-03 (`0.5.4`) | 2 |
| [rkyv](https://crates.io/crates/rkyv/0.8.18) | `0.8.18` | `MIT` | 2026-08-05 | 2026-08-05 (`0.8.18`) | 2 |
| [rkyv_derive](https://crates.io/crates/rkyv_derive/0.8.18) | `0.8.18` | `MIT` | 2026-08-05 | 2026-08-05 (`0.8.18`) | 2 |
| [rustc_version](https://crates.io/crates/rustc_version/0.4.1) | `0.4.1` | `MIT OR Apache-2.0` | 2024-08-28 | 2024-08-28 (`0.4.1`) | 19 |
| [rustix-linux-procfs](https://crates.io/crates/rustix-linux-procfs/0.1.1) | `0.1.1` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | 2025-04-22 | 2025-04-22 (`0.1.1`) | 7 |
| [rustversion](https://crates.io/crates/rustversion/1.0.23) | `1.0.23` | `MIT OR Apache-2.0` | 2026-07-07 | 2026-07-07 (`1.0.23`) | 2 |
| [ryu](https://crates.io/crates/ryu/1.0.23) | `1.0.23` | `Apache-2.0 OR BSL-1.0` | 2026-02-09 | 2026-02-09 (`1.0.23`) | 2 |
| [scopeguard](https://crates.io/crates/scopeguard/1.2.0) | `1.2.0` | `MIT OR Apache-2.0` | 2023-07-17 | 2023-07-17 (`1.2.0`) | 2 |
| [serde_core](https://crates.io/crates/serde_core/1.0.229) | `1.0.229` † | `MIT OR Apache-2.0` | 2026-07-19 | 2026-12-09 (`1.0.230`) | 28 |
| [serde_derive](https://crates.io/crates/serde_derive/1.0.229) | `1.0.229` † | `MIT OR Apache-2.0` | 2026-07-19 | 2026-12-09 (`1.0.230`) | 28 |
| [serde_spanned](https://crates.io/crates/serde_spanned/0.6.7) | `0.6.7` | `MIT OR Apache-2.0` | 2024-07-25 | 2026-11-06 (`1.1.3`) | 2 |
| [serde_yaml_ng](https://crates.io/crates/serde_yaml_ng/0.10.0) | `0.10.0` | `MIT` | 2024-05-27 | 2024-05-27 (`0.10.0`) | 2 |
| [signature](https://crates.io/crates/signature/2.2.0) | `2.2.0` | `Apache-2.0 OR MIT` | 2023-11-13 | 2026-05-03 (`3.0.0`) | 19 |
| [simdutf8](https://crates.io/crates/simdutf8/0.1.5) | `0.1.5` | `MIT OR Apache-2.0` | 2024-09-22 | 2024-09-22 (`0.1.5`) | 2 |
| [siphasher](https://crates.io/crates/siphasher/1.0.4) | `1.0.4` | `MIT OR Apache-2.0` | 2026-09-25 | 2026-12-10 (`1.0.5`) | 2 |
| [slab](https://crates.io/crates/slab/0.4.12) | `0.4.12` | `MIT` | 2026-01-31 | 2026-01-31 (`0.4.12`) | 1 |
| [smallvec](https://crates.io/crates/smallvec/1.16.2) | `1.16.2` | `MIT OR Apache-2.0` | 2026-09-25 | 2026-12-11 (`2.0.0-rc.2`) | 3 |
| [stable_deref_trait](https://crates.io/crates/stable_deref_trait/1.2.1) | `1.2.1` | `MIT OR Apache-2.0` | 2025-10-09 | 2025-10-09 (`1.2.1`) | 5 |
| [strsim](https://crates.io/crates/strsim/0.11.1) | `0.11.1` | `MIT` | 2024-04-03 | 2024-04-03 (`0.11.1`) | 2 |
| [strum](https://crates.io/crates/strum/0.28.0) | `0.28.0` | `MIT` | 2026-02-23 | 2026-02-23 (`0.28.0`) | 2 |
| [strum_macros](https://crates.io/crates/strum_macros/0.28.0) | `0.28.0` | `MIT` | 2026-02-23 | 2026-02-23 (`0.28.0`) | 2 |
| [subtle](https://crates.io/crates/subtle/2.6.1) | `2.6.1` | `BSD-3-Clause` | 2024-06-25 | 2024-06-25 (`2.6.1`) | 19 |
| [syn](https://crates.io/crates/syn/2.0.119) | `2.0.119` | `MIT OR Apache-2.0` | 2026-07-15 | 2026-11-09 (`3.0.10`) | 21 |
| [syn](https://crates.io/crates/syn/3.0.6) | `3.0.6` | `MIT OR Apache-2.0` | 2026-09-17 | 2026-11-09 (`3.0.10`) | 18 |
| [syn](https://crates.io/crates/syn/3.0.10) | `3.0.10` | `MIT OR Apache-2.0` | 2026-11-09 | 2026-11-09 (`3.0.10`) | 10 |
| [synstructure](https://crates.io/crates/synstructure/0.14.0) | `0.14.0` | `MIT` | 2026-07-31 | 2026-07-31 (`0.14.0`) | 3 |
| [thiserror](https://crates.io/crates/thiserror/2.0.21) | `2.0.21` | `MIT OR Apache-2.0` | 2026-09-24 | 2026-09-24 (`2.0.21`) | 2 |
| [thiserror-impl](https://crates.io/crates/thiserror-impl/2.0.21) | `2.0.21` | `MIT OR Apache-2.0` | 2026-09-24 | 2026-09-24 (`2.0.21`) | 2 |
| [tinystr](https://crates.io/crates/tinystr/0.8.4) | `0.8.4` | `Unicode-3.0` | 2026-08-14 | 2026-10-22 (`0.8.5`) | 3 |
| [tinyvec](https://crates.io/crates/tinyvec/1.13.3) | `1.13.3` | `Zlib OR Apache-2.0 OR MIT` | 2026-09-14 | 2026-09-14 (`1.13.3`) | 2 |
| [toml_datetime](https://crates.io/crates/toml_datetime/0.6.8) | `0.6.8` | `MIT OR Apache-2.0` | 2024-07-30 | 2026-11-06 (`1.1.3+spec-1.1.0`) | 2 |
| [toml_edit](https://crates.io/crates/toml_edit/0.22.20) | `0.22.20` | `MIT OR Apache-2.0` | 2024-08-01 | 2026-11-25 (`0.25.21+spec-1.1.0`) | 2 |
| [typenum](https://crates.io/crates/typenum/1.20.1) | `1.20.1` | `MIT OR Apache-2.0` | 2026-05-30 | 2026-05-30 (`1.20.1`) | 32 |
| [unicode-blocks](https://crates.io/crates/unicode-blocks/0.1.10) | `0.1.10` | `MIT` | 2026-07-22 | 2026-11-05 (`0.1.11`) | 2 |
| [unicode-ident](https://crates.io/crates/unicode-ident/1.0.26) | `1.0.26` | `(MIT OR Apache-2.0) AND Unicode-3.0` | 2026-09-17 | 2026-10-12 (`1.0.27`) | 18 |
| [unicode-ident](https://crates.io/crates/unicode-ident/1.0.27) | `1.0.27` | `(MIT OR Apache-2.0) AND Unicode-3.0` | 2026-10-12 | 2026-10-12 (`1.0.27`) | 14 |
| [unicode-normalization](https://crates.io/crates/unicode-normalization/0.1.25) | `0.1.25` | `MIT OR Apache-2.0` | 2025-10-31 | 2026-10-17 (`0.1.26`) | 2 |
| [unsafe-libyaml](https://crates.io/crates/unsafe-libyaml/0.2.11) | `0.2.11` | `MIT` | 2024-03-17 | 2024-03-17 (`0.2.11`) | 2 |
| [unty](https://crates.io/crates/unty/0.0.4) | `0.0.4` | `MIT OR Apache-2.0` | 2025-03-07 | 2025-12-17 (`0.0.5`) | 2 |
| [utf8_iter](https://crates.io/crates/utf8_iter/1.0.4) | `1.0.4` | `Apache-2.0 OR MIT` | 2023-12-02 | 2026-10-30 (`1.1.0`) | 3 |
| [uuid](https://crates.io/crates/uuid/1.27.0) | `1.27.0` | `Apache-2.0 OR MIT` | 2026-10-03 | 2026-11-17 (`1.29.3`) | 2 |
| [version_check](https://crates.io/crates/version_check/0.9.5) | `0.9.5` | `MIT/Apache-2.0` | 2024-07-26 | 2024-07-26 (`0.9.5`) | 32 |
| [virtue](https://crates.io/crates/virtue/0.0.18) | `0.0.18` | `MIT` | 2024-11-08 | 2025-12-17 (`0.0.19`) | 2 |
| [wasm-bindgen](https://crates.io/crates/wasm-bindgen/0.2.117) | `0.2.117` | `MIT OR Apache-2.0` | 2026-04-01 | 2026-10-30 (`0.2.130`) | 1 |
| [wasm-bindgen](https://crates.io/crates/wasm-bindgen/0.2.129) | `0.2.129` | `MIT OR Apache-2.0` | 2026-09-25 | 2026-10-30 (`0.2.130`) | 1 |
| [wasm-bindgen-macro](https://crates.io/crates/wasm-bindgen-macro/0.2.117) | `0.2.117` | `MIT OR Apache-2.0` | 2026-04-01 | 2026-10-30 (`0.2.130`) | 1 |
| [wasm-bindgen-macro](https://crates.io/crates/wasm-bindgen-macro/0.2.129) | `0.2.129` | `MIT OR Apache-2.0` | 2026-09-25 | 2026-10-30 (`0.2.130`) | 1 |
| [wasm-bindgen-macro-support](https://crates.io/crates/wasm-bindgen-macro-support/0.2.117) | `0.2.117` | `MIT OR Apache-2.0` | 2026-04-01 | 2026-10-30 (`0.2.130`) | 1 |
| [wasm-bindgen-macro-support](https://crates.io/crates/wasm-bindgen-macro-support/0.2.129) | `0.2.129` | `MIT OR Apache-2.0` | 2026-09-25 | 2026-10-30 (`0.2.130`) | 1 |
| [wasm-bindgen-shared](https://crates.io/crates/wasm-bindgen-shared/0.2.117) | `0.2.117` | `MIT OR Apache-2.0` | 2026-04-01 | 2026-10-30 (`0.2.130`) | 1 |
| [wasm-bindgen-shared](https://crates.io/crates/wasm-bindgen-shared/0.2.129) | `0.2.129` | `MIT OR Apache-2.0` | 2026-09-25 | 2026-10-30 (`0.2.130`) | 1 |
| [windows-link](https://crates.io/crates/windows-link/0.2.1) | `0.2.1` | `MIT OR Apache-2.0` | 2025-10-07 | 2026-12-01 (`0.101.0`) | 10 |
| [windows-sys](https://crates.io/crates/windows-sys/0.52.0) | `0.52.0` | `MIT OR Apache-2.0` | 2023-11-16 | 2026-12-01 (`0.101.0`) | 7 |
| [windows-sys](https://crates.io/crates/windows-sys/0.61.2) | `0.61.2` | `MIT OR Apache-2.0` | 2025-10-07 | 2026-12-01 (`0.101.0`) | 10 |
| [windows-targets](https://crates.io/crates/windows-targets/0.52.6) | `0.52.6` | `MIT OR Apache-2.0` | 2024-07-04 | 2025-10-07 (`0.53.5`) | 7 |
| [windows_aarch64_gnullvm](https://crates.io/crates/windows_aarch64_gnullvm/0.52.6) | `0.52.6` | `MIT OR Apache-2.0` | 2024-07-04 | 2025-10-07 (`0.53.1`) | 7 |
| [windows_aarch64_msvc](https://crates.io/crates/windows_aarch64_msvc/0.52.6) | `0.52.6` | `MIT OR Apache-2.0` | 2024-07-04 | 2025-10-07 (`0.53.1`) | 7 |
| [windows_i686_gnu](https://crates.io/crates/windows_i686_gnu/0.52.6) | `0.52.6` | `MIT OR Apache-2.0` | 2024-07-04 | 2025-10-07 (`0.53.1`) | 7 |
| [windows_i686_gnullvm](https://crates.io/crates/windows_i686_gnullvm/0.52.6) | `0.52.6` | `MIT OR Apache-2.0` | 2024-07-04 | 2025-10-07 (`0.53.1`) | 7 |
| [windows_i686_msvc](https://crates.io/crates/windows_i686_msvc/0.52.6) | `0.52.6` | `MIT OR Apache-2.0` | 2024-07-04 | 2025-10-07 (`0.53.1`) | 7 |
| [windows_x86_64_gnu](https://crates.io/crates/windows_x86_64_gnu/0.52.6) | `0.52.6` | `MIT OR Apache-2.0` | 2024-07-04 | 2025-10-07 (`0.53.1`) | 7 |
| [windows_x86_64_gnullvm](https://crates.io/crates/windows_x86_64_gnullvm/0.52.6) | `0.52.6` | `MIT OR Apache-2.0` | 2024-07-04 | 2025-10-07 (`0.53.1`) | 7 |
| [windows_x86_64_msvc](https://crates.io/crates/windows_x86_64_msvc/0.52.6) | `0.52.6` | `MIT OR Apache-2.0` | 2024-07-04 | 2025-10-07 (`0.53.1`) | 7 |
| [winnow](https://crates.io/crates/winnow/0.6.18) | `0.6.18` | `MIT` | 2024-08-01 | 2026-11-05 (`1.0.5`) | 2 |
| [winx](https://crates.io/crates/winx/0.36.4) | `0.36.4` | `Apache-2.0 WITH LLVM-exception` | 2024-12-04 | 2026-12-02 (`0.36.5`) | 7 |
| [writeable](https://crates.io/crates/writeable/0.6.4) | `0.6.4` | `Unicode-3.0` | 2026-08-14 | 2026-08-14 (`0.6.4`) | 3 |
| [yoke](https://crates.io/crates/yoke/0.8.3) | `0.8.3` | `Unicode-3.0` | 2026-06-04 | 2026-10-22 (`0.8.4`) | 3 |
| [yoke-derive](https://crates.io/crates/yoke-derive/0.8.4) | `0.8.4` | `Unicode-3.0` | 2026-09-30 | 2026-09-30 (`0.8.4`) | 3 |
| [zerofrom](https://crates.io/crates/zerofrom/0.1.8) | `0.1.8` | `Unicode-3.0` | 2026-05-12 | 2026-05-12 (`0.1.8`) | 3 |
| [zerofrom-derive](https://crates.io/crates/zerofrom-derive/0.1.8) | `0.1.8` | `Unicode-3.0` | 2026-09-16 | 2026-09-16 (`0.1.8`) | 3 |
| [zerotrie](https://crates.io/crates/zerotrie/0.2.5) | `0.2.5` | `Unicode-3.0` | 2026-08-14 | 2026-08-14 (`0.2.5`) | 3 |
| [zerovec](https://crates.io/crates/zerovec/0.11.8) | `0.11.8` | `Unicode-3.0` | 2026-08-20 | 2026-10-22 (`0.11.9`) | 3 |
| [zerovec-derive](https://crates.io/crates/zerovec-derive/0.11.6) | `0.11.6` | `Unicode-3.0` | 2026-08-21 | 2026-10-22 (`0.11.7`) | 3 |
| [zmij](https://crates.io/crates/zmij/1.0.23) | `1.0.23` | `MIT` | 2026-07-13 | 2026-07-13 (`1.0.23`) | 28 |

## Git 固定

[Search Core のロック](../../crates/nagi-search-core/Cargo.lock) は両方を
[de3092c6](https://github.com/Roy-To/NagiOS/commit/de3092c6a0125e45ea0b1f5f70c6d62c0c33f7fa)
（2026-10-02）に固定している。両 manifest に license の記載がなく、
[当時の README](https://github.com/Roy-To/NagiOS/blob/de3092c6a0125e45ea0b1f5f70c6d62c0c33f7fa/README.md#L56-L62)
では未確定とされている。[Calendar Search Adapter](../../crates/nagi-calendar-search-adapter/Cargo.toml)
では `[patch]` により同名のローカル依存に置き換わる。

| crate | 固定版 | license | ディレクトリ最終更新日 |
| --- | --- | --- | --- |
| [nagi-model](https://github.com/Roy-To/NagiOS/blob/de3092c6a0125e45ea0b1f5f70c6d62c0c33f7fa/crates/nagi-model/Cargo.toml) | `0.1.0` | 未確定 | [2026-09-29](https://github.com/Roy-To/NagiOS/commit/f7b6a0bd207c10138d95629a0d47d0f85045df09) |
| [nagi-search](https://github.com/Roy-To/NagiOS/blob/de3092c6a0125e45ea0b1f5f70c6d62c0c33f7fa/user/nagi-search/Cargo.toml) | `0.1.0` | 未確定 | [2026-10-01](https://github.com/Roy-To/NagiOS/commit/16c0b375a816c9a82dcc8e6d9cf75573763c6f7a) |

## ローカル

追跡中の manifest の `dependencies`、`dev-dependencies`、`build-dependencies`
（ターゲット別の指定を含む）から `path` を解決した。「参照元」は異なる manifest の数。
`[patch]` 自体は数えず、ロック上で参照がなくても宣言された依存先は含めた。
日付は基準コミットでの `git log -1 --format=%ct -- <パッケージのディレクトリ>` に基づき、
ディレクトリ外から共有しているソースの更新日は含まない。

「記載なし」は manifest に `package.license` がないことを示す。
Nagi オリジナルの対象ソースには [MPL-2.0 の適用範囲と例外](../../LICENSE_SCOPE.md) がある。
個別のライセンスや外部由来のコードもあるため、ディレクトリ名だけでは判断できない。
例えば `nagi-bootstrap` は `MIT OR Apache-2.0` を宣言した
[nagi-cli](../../tools/nagi-cli/Cargo.toml) のソースを共有する。

| 依存先 crate | 版 | license（manifest） | ディレクトリ最終更新日 | 参照元 |
| --- | --- | --- | --- | ---: |
| [e-profile-root-canonical-consumer](../../tools/auth-notes-profile-root-consumer-20261118/Cargo.toml) | `0.1.0` | 記載なし | [2026-11-19](https://github.com/Roy-To/NagiOS/commit/2ce80d93f480bd533dd0af8561bc3ed20aa337b9) | 1 |
| [libnagi](../../user/libnagi/Cargo.toml) | `0.1.0` | 記載なし | [2026-12-08](https://github.com/Roy-To/NagiOS/commit/d7af711745eed6f5c8f8ac623044913c8ab048ee) | 15 |
| [linux-evdev-decoder](../../tools/linux-boot/notes-desktop-dev-20261116/linux-evdev-decoder/Cargo.toml) | `0.1.0` | 記載なし | [2026-11-17](https://github.com/Roy-To/NagiOS/commit/df812f6de4d1c663fb48193309538c0411b17f42) | 3 |
| [linux-evdev-stream](../../tools/linux-boot/notes-desktop-dev-20261116/linux-evdev-stream/Cargo.toml) | `0.1.0` | 記載なし | [2026-11-23](https://github.com/Roy-To/NagiOS/commit/27ad0aa08411a89390e4fb3769c23aeb79efb6b0) | 2 |
| [linux-peer-credentials-supplier](../../user/nagi-init/candidates/linux-broker-stage25/stage25/task39-contract-overlay/Cargo.toml) | `0.1.0` | 記載なし | [2026-11-19](https://github.com/Roy-To/NagiOS/commit/659a0fba87b7a2557fd5491b6aee0597699affed) | 1 |
| [nagi-abi](../../crates/nagi-abi/Cargo.toml) | `0.1.0` | 記載なし | [2026-10-06](https://github.com/Roy-To/NagiOS/commit/a98b67f866345801d6b71599d0a20820375e9739) | 14 |
| [nagi-account-credential](../../crates/nagi-account-credential/Cargo.toml) | `0.1.0` | 記載なし | [2026-11-24](https://github.com/Roy-To/NagiOS/commit/01c96b204ed48a88c90d852f1fbf38caa6460c94) | 5 |
| [nagi-action-ipc](../../crates/nagi-action-ipc/Cargo.toml) | `0.1.0` | 記載なし | [2026-10-03](https://github.com/Roy-To/NagiOS/commit/f5617b89c6f8fffff61efe6e1de6f880c06446a9) | 4 |
| [nagi-ai](../../services/nagi-ai/Cargo.toml) | `0.1.0` | 記載なし | [2026-10-02](https://github.com/Roy-To/NagiOS/commit/dbd8ccc9a66e043641848a009bcbb24a84087386) | 2 |
| [nagi-audio](../../user/nagi-audio/Cargo.toml) | `0.1.0` | 記載なし | [2026-10-03](https://github.com/Roy-To/NagiOS/commit/4517168fea81ab6da0c820363ef528c1388458bc) | 6 |
| [nagi-bootstrap](../../tools/nagi-bootstrap/Cargo.toml) | `0.1.0` | 記載なし | [2026-11-24](https://github.com/Roy-To/NagiOS/commit/7c9a0e15344d3ca533a2141b791d432f43a251ec) | 1 |
| [nagi-c2-accepted-connection-proof-contract](../../crates/nagi-c2-accepted-connection-proof-contract/Cargo.toml) | `0.1.0` | 記載なし | [2026-11-19](https://github.com/Roy-To/NagiOS/commit/659a0fba87b7a2557fd5491b6aee0597699affed) | 2 |
| [nagi-calendar-canvas-adapter](../../crates/nagi-calendar-canvas-adapter/Cargo.toml) | `0.1.0` | 記載なし | [2026-11-24](https://github.com/Roy-To/NagiOS/commit/8fa13c9de29eef5f6aa9ec36553111f056475beb) | 1 |
| [nagi-calendar-core](../../crates/nagi-calendar-core/Cargo.toml) | `0.2.0` | 記載なし | [2026-12-09](https://github.com/Roy-To/NagiOS/commit/461421a9a02c492bba37f8bef59c62b48ebfd887) | 6 |
| [nagi-calendar-input-adapter](../../crates/nagi-calendar-input-adapter/Cargo.toml) | `0.1.0` | 記載なし | [2026-12-09](https://github.com/Roy-To/NagiOS/commit/f0df93a3e285c2f504a7a1a58d3c379337def8e0) | 4 |
| [nagi-calendar-product](../../user/nagi-calendar/Cargo.toml) | `0.1.0` | 記載なし | [2026-12-09](https://github.com/Roy-To/NagiOS/commit/0d24e3d4a596e14681648b375359507a7f6c18a9) | 2 |
| [nagi-capability](../../crates/nagi-capability/Cargo.toml) | `0.2.0` | 記載なし | [2026-10-23](https://github.com/Roy-To/NagiOS/commit/3e58e71d304316db351d0465c2447352ff89ea34) | 4 |
| [nagi-clipboard](../../user/nagi-clipboard/Cargo.toml) | `0.1.0` | 記載なし | [2026-10-05](https://github.com/Roy-To/NagiOS/commit/eda90a5572983ea85c34d669e0cbab65ee26efd3) | 4 |
| [nagi-data-boot-selection](../../crates/nagi-data-boot-selection/Cargo.toml) | `0.1.0` | 記載なし | [2026-11-28](https://github.com/Roy-To/NagiOS/commit/409fd1dedda762a8e82f951307301f8232257236) | 2 |
| [nagi-desktop-surface-contract](../../crates/nagi-desktop-surface-contract/Cargo.toml) | `0.1.0` | 記載なし | [2026-12-02](https://github.com/Roy-To/NagiOS/commit/a3e80eeb6993c05bde8c9067fb539ed5cc373025) | 5 |
| [nagi-dev-service-catalog-consumer](../../user/nagi-init/candidates/linux-broker-stage25/stage25/task25-contract-overlay/Cargo.toml) | `0.1.0` | 記載なし | [2026-11-19](https://github.com/Roy-To/NagiOS/commit/659a0fba87b7a2557fd5491b6aee0597699affed) | 1 |
| [nagi-fat32](../../crates/nagi-fat32/Cargo.toml) | `0.1.0` | 記載なし | [2026-10-09](https://github.com/Roy-To/NagiOS/commit/48426ec40c436bb7ed2f96ae87e4c248be46cbb9) | 1 |
| [nagi-files](../../apps/nagi-files/Cargo.toml) | `0.1.0` | 記載なし | [2026-12-12](https://github.com/Roy-To/NagiOS/commit/06939a06129c9b6c0ebcb8e17e5ff44b5f621389) | 5 |
| [nagi-files-c1-session-consumer](../../tools/nagi-files-c1-session-consumer/Cargo.toml) | `0.1.0` | 記載なし | [2026-12-02](https://github.com/Roy-To/NagiOS/commit/cb34c5e5742c8cdc8e1520ac20ed7ee9df3ce6c9) | 1 |
| [nagi-files-inherited-fd](../../apps/nagi-files/inherited-fd/Cargo.toml) | `0.1.0` | 記載なし | [2026-12-02](https://github.com/Roy-To/NagiOS/commit/cb34c5e5742c8cdc8e1520ac20ed7ee9df3ce6c9) | 1 |
| [nagi-history](../../user/nagi-history/Cargo.toml) | `0.1.0` | 記載なし | [2026-10-05](https://github.com/Roy-To/NagiOS/commit/e6f16ff333adf8e3c7d720ca287b5c1838cd5ebb) | 6 |
| [nagi-home-search](../../user/nagi-home-search/Cargo.toml) | `0.1.0` | 記載なし | [2026-12-02](https://github.com/Roy-To/NagiOS/commit/d4cef9d28b4f8757272c93744eddb7c0857aedd0) | 1 |
| [nagi-i18n](../../crates/nagi-i18n/Cargo.toml) | `0.1.0` | 記載なし | [2026-10-05](https://github.com/Roy-To/NagiOS/commit/e6f16ff333adf8e3c7d720ca287b5c1838cd5ebb) | 2 |
| [nagi-identity-session](../../crates/nagi-identity-session/Cargo.toml) | `0.1.0` | 記載なし | [2026-12-02](https://github.com/Roy-To/NagiOS/commit/a3e80eeb6993c05bde8c9067fb539ed5cc373025) | 7 |
| [nagi-ime](../../user/nagi-ime/Cargo.toml) | `0.1.0` | 記載なし | [2026-10-05](https://github.com/Roy-To/NagiOS/commit/7da6882e03a1b5ce1ca53010e407396105afd9c0) | 2 |
| [nagi-init-package-provider](../../user/nagi-init-package-provider/Cargo.toml) | `0.1.0` | 記載なし | [2026-12-02](https://github.com/Roy-To/NagiOS/commit/8518f6915aab33c29c229066e5ea0a273c895231) | 5 |
| [nagi-init-service-call](../../crates/nagi-init-service-call/Cargo.toml) | `0.1.0` | 記載なし | [2026-11-17](https://github.com/Roy-To/NagiOS/commit/df812f6de4d1c663fb48193309538c0411b17f42) | 2 |
| [nagi-init-spawn-contract](../../crates/nagi-init-spawn-contract/Cargo.toml) | `0.1.0` | 記載なし | [2026-11-26](https://github.com/Roy-To/NagiOS/commit/3dcbd51e4fadaa2ca5d48f42cb0f096901e08e00) | 4 |
| [nagi-legal](../../tools/legal/Cargo.toml) | `0.1.0` | `MIT OR Apache-2.0` | [2026-10-23](https://github.com/Roy-To/NagiOS/commit/15a3472d87de770b6949ffd4c5e888ee96f63f20) | 1 |
| [nagi-linux-account-verifier](../../user/nagi-linux-account-verifier/Cargo.toml) | `0.1.0` | 記載なし | [2026-11-24](https://github.com/Roy-To/NagiOS/commit/01c96b204ed48a88c90d852f1fbf38caa6460c94) | 3 |
| [nagi-linux-notes-desktop-dev](../../tools/linux-boot/notes-desktop-dev-20261116/desktop/Cargo.toml) | `0.1.0` | 記載なし | [2026-11-17](https://github.com/Roy-To/NagiOS/commit/df812f6de4d1c663fb48193309538c0411b17f42) | 1 |
| [nagi-localization](../../user/nagi-localization/Cargo.toml) | `0.1.0` | 記載なし | [2026-12-09](https://github.com/Roy-To/NagiOS/commit/0a4cd8bbe077141dc37a08d4e903589102f65973) | 9 |
| [nagi-m25-relibc-stub](../../tests/m25-whisper/guest-shape/relibc-stub/Cargo.toml) | `0.1.0` | 記載なし | [2026-10-09](https://github.com/Roy-To/NagiOS/commit/3d88763aed3b198a5c7f1a37093dd5923c30dcac) | 1 |
| [nagi-model](../../crates/nagi-model/Cargo.toml) | `0.1.0` | 記載なし | [2026-10-05](https://github.com/Roy-To/NagiOS/commit/e6f16ff333adf8e3c7d720ca287b5c1838cd5ebb) | 32 |
| [nagi-model-manager](../../user/nagi-model-manager/Cargo.toml) | `0.1.0` | 記載なし | [2026-11-17](https://github.com/Roy-To/NagiOS/commit/13464497a08a54311e50383c0d9f5c824b56f6a4) | 8 |
| [nagi-net](../../user/nagi-net/Cargo.toml) | `0.1.0` | 記載なし | [2026-09-29](https://github.com/Roy-To/NagiOS/commit/e83815cf0f6e24a1b38ffd8c1524507debe121e7) | 4 |
| [nagi-nipc-v1-stream](../../crates/nagi-nipc-v1-stream/Cargo.toml) | `0.1.0` | 記載なし | [2026-11-17](https://github.com/Roy-To/NagiOS/commit/df812f6de4d1c663fb48193309538c0411b17f42) | 5 |
| [nagi-notes](../../user/nagi-notes/Cargo.toml) | `0.1.0` | 記載なし | [2026-12-11](https://github.com/Roy-To/NagiOS/commit/0ccf388bc4ff1ceb6b6353e66f210bdb4bc548ba) | 2 |
| [nagi-package](../../user/nagi-package/Cargo.toml) | `0.1.0` | 記載なし | [2026-12-02](https://github.com/Roy-To/NagiOS/commit/d4cef9d28b4f8757272c93744eddb7c0857aedd0) | 15 |
| [nagi-pal](../../user/nagi-pal/Cargo.toml) | `0.1.0` | 記載なし | [2026-11-17](https://github.com/Roy-To/NagiOS/commit/df812f6de4d1c663fb48193309538c0411b17f42) | 3 |
| [nagi-peer-authenticated-connection](../../crates/nagi-peer-authenticated-connection/Cargo.toml) | `0.1.0` | 記載なし | [2026-11-19](https://github.com/Roy-To/NagiOS/commit/659a0fba87b7a2557fd5491b6aee0597699affed) | 3 |
| [nagi-persistence-contract](../../crates/nagi-persistence-contract/Cargo.toml) | `0.1.0` | 記載なし | [2026-11-24](https://github.com/Roy-To/NagiOS/commit/282fca8191374f9941afbbe5e6031c3895417ba5) | 5 |
| [nagi-posix](../../user/nagi-posix/Cargo.toml) | `0.1.0` | 記載なし | [2026-11-17](https://github.com/Roy-To/NagiOS/commit/13464497a08a54311e50383c0d9f5c824b56f6a4) | 3 |
| [nagi-profile-volume-notes-owner](../../crates/nagi-profile-volume-owner/Cargo.toml) | `0.1.0` | 記載なし | [2026-12-09](https://github.com/Roy-To/NagiOS/commit/f44f8994e2d441ff5766a670fa65766c4e84de64) | 5 |
| [nagi-sdk](../../sdk/rust/Cargo.toml) | `0.1.0` | 記載なし | [2026-10-02](https://github.com/Roy-To/NagiOS/commit/ce90ca87b786f954a4ad6e8aaa4d65b97405e3b7) | 15 |
| [nagi-search](../../user/nagi-search/Cargo.toml) | `0.1.0` | 記載なし | [2026-11-06](https://github.com/Roy-To/NagiOS/commit/856c8469f6576b4d9f7ac6ef8d6456cb56bf4029) | 4 |
| [nagi-search-core](../../crates/nagi-search-core/Cargo.toml) | `0.1.0` | 記載なし | [2026-10-02](https://github.com/Roy-To/NagiOS/commit/7c55bd013f45d4cf0259864e61588641c45d6125) | 1 |
| [nagi-search-ipc](../../crates/nagi-search-ipc/Cargo.toml) | `0.1.0` | 記載なし | [2026-10-08](https://github.com/Roy-To/NagiOS/commit/b3ccffc398ecb8048646b564251e612a28a368c4) | 3 |
| [nagi-service-contract](../../crates/nagi-service-contract/Cargo.toml) | `0.1.0` | 記載なし | [2026-11-17](https://github.com/Roy-To/NagiOS/commit/df812f6de4d1c663fb48193309538c0411b17f42) | 5 |
| [nagi-slot-manifest](../../crates/nagi-slot-manifest/Cargo.toml) | `0.1.0` | 記載なし | [2026-10-06](https://github.com/Roy-To/NagiOS/commit/a98b67f866345801d6b71599d0a20820375e9739) | 1 |
| [nagi-system-principal-contract](../../crates/nagi-system-principal-contract/Cargo.toml) | `0.1.0` | 記載なし | [2026-11-24](https://github.com/Roy-To/NagiOS/commit/ea8f62d6c2737e0d185c13848c79723eed6cbdf1) | 4 |
| [nagi-system-service-launch](../../crates/nagi-system-service-launch/Cargo.toml) | `0.1.0` | 記載なし | [2026-12-02](https://github.com/Roy-To/NagiOS/commit/d4cef9d28b4f8757272c93744eddb7c0857aedd0) | 2 |
| [nagi-system-service-recovery-contract](../../crates/nagi-system-service-recovery-contract/Cargo.toml) | `0.1.0` | 記載なし | [2026-11-23](https://github.com/Roy-To/NagiOS/commit/27ad0aa08411a89390e4fb3769c23aeb79efb6b0) | 4 |
| [nagi-task37-receipt-supplier](../../user/nagi-init/candidates/linux-broker-stage25/stage25/task37-contract-overlay/Cargo.toml) | `0.1.0` | 記載なし | [2026-11-19](https://github.com/Roy-To/NagiOS/commit/659a0fba87b7a2557fd5491b6aee0597699affed) | 1 |
| [nagi-ui](../../user/nagi-ui/Cargo.toml) | `0.1.0` | 記載なし | [2026-09-28](https://github.com/Roy-To/NagiOS/commit/92d5f928db8098fd9f72a95bc26254e118258b1e) | 10 |
| [notes-desktop-localization-adapter-candidate](../../tools/linux-boot/notes-desktop-dev-20261116/notes-localization-adapter/Cargo.toml) | `0.1.0` | 記載なし | [2026-11-17](https://github.com/Roy-To/NagiOS/commit/df812f6de4d1c663fb48193309538c0411b17f42) | 1 |
| [notes-event-bridge-candidate](../../tools/linux-boot/notes-desktop-dev-20261116/notes-event-bridge/Cargo.toml) | `0.1.0` | 記載なし | [2026-11-19](https://github.com/Roy-To/NagiOS/commit/2ce80d93f480bd533dd0af8561bc3ed20aa337b9) | 4 |
| [notes-files-codec-candidate](../../tools/linux-boot/notes-desktop-dev-20261116/notes-codec/Cargo.toml) | `0.1.0` | 記載なし | [2026-12-11](https://github.com/Roy-To/NagiOS/commit/0ccf388bc4ff1ceb6b6353e66f210bdb4bc548ba) | 5 |
