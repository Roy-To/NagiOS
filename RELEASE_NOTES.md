# Minagi release notes

Each release on [GitHub Releases](https://github.com/Roy-To/NagiOS/releases)
has its own notes in English and Japanese, attached as `RELEASE-NOTES.en.md`
and `RELEASE-NOTES.ja.md`. Those notes and the release's `acceptance.json`
describe what that release was tested to do. A command, package or library in
the source tree does not mean that a feature works in a release.

## Published releases

| Release | Published | Type | Notes |
| --- | --- | --- | --- |
| [v0.1.1](https://github.com/Roy-To/NagiOS/releases/tag/v0.1.1) | 2026-12-16 | Developer Preview (pre-release) | Fixes reopening Notes data saved at the maximum size, adds sign-out diagnostics, and measures startup and response times in QEMU. |
| [v0.1.0](https://github.com/Roy-To/NagiOS/releases/tag/v0.1.0) | 2026-12-14 | Developer Preview (pre-release) | First Linux preview: the desktop with Notes, Files, Settings and Calendar. |

Both releases target x86-64 QEMU. QEMU boots `kernel.bzImage` and
`initramfs.cpio` directly, with a read-only System disk and a separate Data
disk. There is no qcow2 image, and the package includes no QEMU or firmware.
The [0.1 guide in English](docs/releases/linux-0.1-preview.en.md) and
[in Japanese](docs/releases/linux-0.1-preview.ja.md) describe the package,
and the [release verification guide](docs/developer-preview/release-verification.md)
describes the checksum and signature checks.

## Minagi 0.2

Minagi 0.2 has not been released. See the [roadmap](ROADMAP.md) for its scope
and the [0.2 acceptance audit (Japanese)](docs/0.2/ACCEPTANCE_AUDIT_20261223.md)
for which acceptance items have evidence on `main`.

## Licensing

The Minagi source license applies only to the source scope in
[LICENSE_SCOPE.md](LICENSE_SCOPE.md). Third-party components and assets keep
their own terms. See the [third-party notices](THIRD_PARTY_NOTICES.md) and the
[scope review](docs/oss/mpl-2.0-scope-review.md), and check the rights for any
image or other artifact you intend to redistribute.
