# Verify Minagi release downloads

## Checksums and the product signature

From the directory containing the release files, check their bytes against the
published checksum list.

```sh
shasum -a 256 -c SHA256SUMS
shasum -a 256 ed25519.raw
```

Compare the public-key fingerprint with one obtained independently from the
maintainer through a trusted channel before relying on it.
`BOOT.md` describes the boot procedure and `verification.json` lists the signed
material for that release. The product uses Ed25519 and the boot-time verifiers
to authenticate the signed System metadata, Data selection, service catalog,
and packages. The System metadata binds the digest and dm-verity root of
`system.raw`. The kernel and the complete initramfs archive have no standalone
product signatures in v0.1.0 or v0.1.1.

## GitHub build provenance

For each asset that the release notes identify as attested, use an authenticated
GitHub CLI to verify the file you downloaded. Replace `<file>` with its path.

```text
gh attestation verify <file> --repo Roy-To/NagiOS
```

For kernel assets, require the release build workflow and the release tag.
Replace `<release-tag>` with the tag shown on the Release page. Run the same
check for `linux-6.18.65.config`.

```text
gh attestation verify kernel.bzImage --repo Roy-To/NagiOS \
  --signer-workflow Roy-To/NagiOS/.github/workflows/release-kernel-provenance.yml \
  --source-ref refs/tags/<release-tag>
```

This check binds the file digest to a GitHub Actions build. Use the Ed25519
checks for Minagi's signed boot material as well. For v0.1.0 and v0.1.1, use
the checksum and product signature instructions above. The release provenance
workflow starts with a future tag.

## 配布ファイルの検証

配布ファイルのディレクトリで、[上のチェックサム確認](#checksums-and-the-product-signature)
を実行します。`ed25519.raw` の指紋は、信頼できる別経路から入手した
メンテナーの公開鍵指紋と比較してください。`BOOT.md` に起動手順、
`verification.json` にその版の署名対象が記載されています。Minagi は起動時に
Ed25519 で System メタデータ、Data 選択情報、サービスカタログ、パッケージを
検証します。System メタデータは `system.raw` のダイジェストと dm-verity の
ルートを含みます。v0.1.0 と v0.1.1 では、カーネルと initramfs アーカイブ全体に
個別の製品署名はありません。

Release ノートに attestation 対象として記載されたファイルは、
[上の GitHub CLI コマンド](#github-build-provenance)で検証します。
カーネルと config は workflow と配布タグも指定してください。これはファイルの
ダイジェストと Actions ビルドを結ぶ確認です。製品の署名済み起動素材には
Ed25519 の確認も行ってください。v0.1.0 と v0.1.1 はチェックサムと製品署名を
確認してください。来歴証明は今後のタグから適用します。

## Maintainer gate for the first attested release

This gate is pending until the first release that uses the workflow.

1. Create a new version tag on the reviewed release commit containing the
   workflow. Confirm the tag, commit, and successful release job in Actions.
2. Download both artifacts from the same job attempt. Use the two attested
   files as-is and use the matching modules and build records for local
   assembly. Keep the product signing key on the owner's machine. If the
   kernel or modules differ from those used in acceptance, rerun the affected
   release acceptance checks on the final boot inputs.
3. Upload the final package to the new draft Release. Download both kernel
   assets from that draft. Verify each against the workflow and source tag
   above. Add `--source-digest` with the reviewed release commit SHA and
   confirm both file digests match the staged files and the Release API. A missing
   or failed attestation blocks publication.
4. Recheck `SHA256SUMS` and the existing Ed25519 boot-material verification
   for the final package. Record the Actions run and attempt, verified tag
   and commit, and verified asset digests. List the two attested files in the
   Release notes before publication.
