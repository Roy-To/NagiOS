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

For each attested asset, use an authenticated GitHub CLI. Obtain the full
40-character commit SHA from the reviewed release record. Compare it with the
`Release source commit` recorded in the official Release notes. Supply both the
release tag and that SHA on every verification. Run the command for both
`kernel.bzImage` and `linux-6.18.65.config`.

```text
gh attestation verify <file> --repo Roy-To/NagiOS --hostname github.com \
  --signer-workflow Roy-To/NagiOS/.github/workflows/release-kernel-provenance.yml \
  --source-ref refs/tags/<release-tag> \
  --source-digest <reviewed-full-commit-sha>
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
カーネルと config の検証には毎回、workflow、配布タグ、審査済みの完全な40桁の
コミット SHA を指定します。審査記録の SHA と Release ノートの
`Release source commit` を照合してください。製品の署名済み起動素材には
Ed25519 の確認も行ってください。v0.1.0 と v0.1.1 はチェックサムと製品署名を
確認してください。来歴証明は今後のタグから適用します。

## Maintainer gate for every attested release

1. Confirm that the active GitHub tag ruleset restricts updates and deletions
   for `v*`. Record the reviewed full commit SHA before creating the new tag
   on the reviewed release commit containing the workflow.
2. Confirm the tag, commit, and successful build and attest jobs in Actions.
   Use the exact kernel and config from the build job and the matching modules
   and build records for assembly on the owner's machine. If the kernel
   or modules differ from those used in acceptance, rerun the affected release
   acceptance checks on the final boot inputs.
3. Check `SHA256SUMS` and the existing Ed25519 boot-material verification.
   Upload the resulting files to a draft Release. Put this line in the draft
   notes, replacing the placeholder with the independently reviewed SHA.

   ```text
   Release source commit: `<reviewed-full-commit-sha>`
   ```

4. Record the build run and attempt in the release record. At publication,
   run the following as the authorized maintainer with Python 3 and an
   authenticated GitHub CLI that can read the draft. Set `RELEASE_TAG` to the
   new release tag, `REVIEWED_SHA` to the independently reviewed full commit
   SHA, and `STAGED_DIR` to the directory of reviewed assets. Read the numeric
   `RELEASE_ID` from the matching draft. For example, run
   `gh release view "$RELEASE_TAG" --repo github.com/Roy-To/NagiOS --json databaseId,tagName,isDraft`
   and confirm the tag and draft status. Keep the draft
   and its attachments fixed while the command runs.

   ```sh
   python3 tools/nagi-release/verify_draft_provenance.py \
     "$RELEASE_ID" "$RELEASE_TAG" "$REVIEWED_SHA" "$STAGED_DIR" &&
     gh api --hostname github.com --method PATCH \
       "repos/Roy-To/NagiOS/releases/$RELEASE_ID" \
       -f "tag_name=$RELEASE_TAG" -F draft=false
   ```

   The check compares every draft asset's downloaded bytes and Release API
   SHA-256 with the reviewed staged file. For the kernel and config it also
   verifies the attestation's workflow, tag, and full source SHA. A missing
   proof or any mismatch stops the publication command. Save the successful
   verifier output with the release record. After any edit to the draft or
   its attachments, run the entire check again before publishing.
