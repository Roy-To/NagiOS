# Minagi 0.1 Developer Preview for x86-64 QEMU

- **Package** `minagi-0.1-developer-preview-x86_64-712d904b`
- **Release** `v0.1.0` on [GitHub Releases](https://github.com/Roy-To/NagiOS/releases)
- **Build source** [`712d904b12cf95da424331487779d1fa15979eea`](https://github.com/Roy-To/NagiOS/commit/712d904b12cf95da424331487779d1fa15979eea)

## Scope

Minagi 0.1 includes the desktop, Notes, Files, Settings and Calendar.
Minagi runs its own userland on the Linux kernel. The sections below describe
which workflows we tested and which features remain unavailable.
See the [roadmap](../../ROADMAP.md) and
[DEC-123](../product-decisions/DEC-123-kernel-unification-and-linux-0.1.md).

## Boot the release package

After publication, download the package and its accompanying files from the
same release. QEMU boots Linux 6.18.65 directly from
`kernel.bzImage` and `initramfs.cpio` with two separate raw disks. There is
no qcow2 image. Supply QEMU on the host. The package includes no QEMU, OVMF
or other firmware. The tested configuration used QEMU 11.1.1, TCG, q35,
four vCPUs and 8 GiB of RAM.

1. In the package directory, run `shasum -a 256 -c SHA256SUMS`. Stop if a
   file is missing or a checksum differs. Compare the SHA-256 fingerprint
   of `ed25519.raw` with a trusted copy obtained independently. The checksum
   list is unsigned. The kernel and initramfs have no standalone product
   signatures. See `verification.json` for the records and packages covered.
2. Follow the **first boot** example in `BOOT.md`. Keep `system.raw` read-only.
   The example copies `data-template.raw` to a private `data.raw` and prints
   its directory. For later boots, replace the directory creation and copy
   steps in the example with an assignment of `state` to that saved directory.
   Keep the existing `data.raw` to retain changes. Never attach it to two guests at once. The signed Data
   selection requires the template's filesystem UUID.
3. Connect a VNC viewer to `127.0.0.1` on port `5968`. **There is no VNC
   password.** Use a trusted private host and disposable test credentials.
   Keep the listener on loopback.

Look in the same GitHub release for the unmodified kernel source
`linux-6.18.65.tar.xz` and build configuration `linux-6.18.65.config`.
See `kernel.json` and the [third-party notices](../../THIRD_PARTY_NOTICES.md)
for the hashes. The [developer guide](../developer-preview/README.md)
covers the separate development bundle used by `./nagi run`.

## Signing and product boot status

### Verify GitHub build provenance

For a release that lists attested files, sign in with `gh auth login` and run
this command on each listed file before booting the image. Replace the filename
with the file you downloaded from GitHub Releases.

```sh
gh attestation verify kernel.bzImage --repo Roy-To/NagiOS
```

For the Linux 6.18.65 kernel files, expect the signer workflow
`.github/workflows/l11-4-kernel-6.18.65-gcc13.yml` and check the reported source
revision against the kernel build identified in the release notes. The workflow
covers `kernel.bzImage`, `linux-6.18.65.config`, `kernel.json`, and the verified
copy of the upstream `linux-6.18.65.tar.xz`. For the tarball, the attestation
records the workflow's copy of the upstream source. Stop if verification fails
for an asset the release lists as attested.

The original `v0.1.0` and `v0.1.1` releases shipped without GitHub attestations.
Use `SHA256SUMS` and the Ed25519 checks below for those releases. Continue to
use the Ed25519 checks for product boot records and packages on later releases.

### Verify the Ed25519 product signatures

The source currently registers an Ed25519 public key for Linux 0.1 release
verification. Its SHA-256 fingerprint is
`6feb76c98097b74988b1cc2f61d6fae31d640a98aef40712dc325ba7b2a65794`. This is
only a public-key fingerprint; this document does not publish signing-key
material. Registering this key does not complete the trust chain. The concrete
trust-anchor lifecycle, key rotation and revocation, rollback protection, and
end-to-end boot assurance remain provisional under
[DEC-087](../product-decisions/DEC-087-tiered-system-trust-and-signature-verification.md).

The release verifies the following inputs.

- **Data selection:** the exact selection record, including the expected Data
  filesystem UUID, is signed with the registered product key. PID 1 verifies
  the signature, checks the record's UUID against the observed ext4 UUID, and
  only then mounts the selected Data filesystem. The Developer Preview test
  key is separate and is not a product trust anchor.
- **Login:** the `org.nagi.login` XAPP is signed with the registered product
  key. The release package verifier requires a valid signature and checks the
  package identity and executable. The signed system-service boot catalog and
  the Login XAPP are separate inputs; verifying the catalog alone does not
  prove that Login launches.
- **System:** the System image is built read-only with a dm-verity tree. Its
  canonical metadata records image hashes and dm-verity parameters, including
  the root digest and salt; that exact metadata is signed with the product
  key. PID 1 verifies the signature, activates dm-verity, and mounts System
  read-only. UKI signing and UEFI Secure Boot are outside the 0.1 acceptance
  scope.

## What we verified in QEMU

See `acceptance.json` for the test results and `timing.json` for the measurements.

Signed release candidate `712d904b` passed all 16 steps of the desktop test.
We registered an owner, signed in, saved a note and a calendar event, then
signed out and back in without rebooting. We reopened both items, opened
Files and Settings, and signed out again to the unlock screen.

In a separate run, we selected Japanese during setup. The desktop and
Settings showed the corrected glyphs from [PR #762](https://github.com/Roy-To/NagiOS/pull/762).
The characters フ, ウ and ワ appeared upright. We saw no clipping in the
labels on those two screens. This check covered only the characters shown.
Neither run tested saving preferences.

### Login time

The 0.1 timing results come from signed candidate `42974b91`, before the
Japanese glyph correction. We did not repeat the measurements on `712d904b`.
With 8 GiB of RAM and four vCPUs, we measured five cold boots and five
reboots, each reboot using the same data as its paired cold boot.
Timing started just before sending Enter at login and ended when
we received the first complete desktop frame. We then checked that an arrow
key moved the selection, outside the timed interval.

All ten runs met the [five-second target](../product-decisions/DEC-116-performance-targets-and-minimum-requirements.md).
The median was **1.646 seconds**, including the fifth cold boot, an outlier
at 2.095 seconds. For the **0.1 release** we did not measure the time from
power-on to the login screen, from a key press to a display update, or the
launch time of each app. We plan to measure all three in 0.1.1.

## Known limitations

- Automatic idle lock is not implemented in 0.1.
- **Text input.** Notes titles and bodies accept lowercase ASCII letters and
  digits. Calendar event titles also accept spaces. Date and time fields take
  digits only. File names can also include uppercase letters, spaces, hyphens,
  underscores and periods, but cannot end in a space or period. Japanese IME
  input is unavailable in 0.1. We plan to add it in 0.2 alongside Wayland-style
  text input.
- **Settings.** You can select the display language during initial setup.
  Settings cannot save or reload language or theme changes in 0.1. The message
  “Reload settings before saving.” may appear, but reloading cannot enable saving.
  Password changes are also unavailable in Settings.
- **Signing out.** In one test on `42974b91`, we could not confirm a return
  to the unlock screen after signing back in, closing Settings and signing
  out a second time. The issue did not recur in the next test of that
  candidate, in three diagnostic runs or in the acceptance test on `712d904b`.
  The cause is unknown. We plan to investigate in 0.1.1.
  The SHA-256 prefixes are `b7f14e09` for the serial log and `bdf42938` for
  the first diagnostic report.
- The 9bab2b47 development run has serial PASS records for WS-10 steps 6–8
  (session revocation, Identity abnormal stop, and recovery read), but these
  cases have not been accepted on the release image. Development-run serial
  results do not establish release acceptance.
- The 0.1 target is the QEMU x86-64 reference machine. Physical-PC support and
  compatibility with other virtual machines are not claimed.
- The app names define the selected scope, not a promise that every planned
  workflow or integration is complete. Check the release-specific acceptance
  record before relying on a behavior.
- Albert/Servo browsing, local AI, voice, semantic search, and A/B boot and
  recovery are outside this 0.1 scope.
- Minagi is experimental software and does not provide production security
  guarantees. Read the [security policy](../../SECURITY.md).

## Reporting a problem

For a reproducible product or tooling issue, use the
[GitHub issue form](https://github.com/Roy-To/NagiOS/issues/new/choose). Include
the source revision, host/QEMU setup, the smallest reproduction, and sanitized
logs. Remove credentials, tokens, personal information, user-name-containing
local paths, and chat identifiers before posting.

For a suspected security vulnerability, do **not** open a public issue. Use
GitHub's private vulnerability reporting from the repository's **Security**
tab, under **Advisories → Report a vulnerability**, as described in
[`SECURITY.md`](../../SECURITY.md).

## Licensing

The Minagi source license applies only to the source scope in
[`LICENSE_SCOPE.md`](../../LICENSE_SCOPE.md). Third-party components and assets
retain their own terms. The [notices](../../THIRD_PARTY_NOTICES.md) identify
selected components. They do not provide a complete bill of materials or
permission to redistribute a compiled image.
