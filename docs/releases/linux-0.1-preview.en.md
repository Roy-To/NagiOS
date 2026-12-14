# Minagi 0.1 Developer Preview — scope B (draft)

> Public documentation draft. This is not a release acceptance record or a
> claim that a downloadable image is ready. The release artifact name and
> qcow2 filename remain undecided.

## Scope

The confirmed 0.1 public scope is **B**: the Minagi desktop and first-party
apps Minagi Notes, Minagi Files, Minagi Settings, and Minagi Calendar. Minagi
is a Nagi-owned userland running
on the Linux kernel; it is not based on a general-purpose Linux distribution.
Choosing this scope does not mean every app behavior or release acceptance has
passed. See the [roadmap](../../ROADMAP.md) and
[DEC-123](../product-decisions/DEC-123-kernel-unification-and-linux-0.1.md).

## Booting the current development image

The repository snapshot used for this draft does not contain a fixed release
qcow2, `SHA256SUMS`, release source tag, or release build manifest. The steps
below boot the prepared **development** image; they do not install or boot a
released scope B package.

In addition to the dependencies checked by `./nagi doctor`, bundle creation
requires OpenSSL with Ed25519 support. Replace `path/to/prepared-task24-run`
with a Task24 run directory containing `preflight.json` and a private copy of
`data.raw`. The preflight record must identify the Data UUID and the verified
kernel, initramfs and System image. Run these commands from the repository
root. Skip bundle creation if you are reusing an existing `out/linux-dev/`.

```sh
./nagi doctor
python3 tools/linux-boot/make_dev_bundle.py path/to/prepared-task24-run
./nagi run
```

The bundle is written to `out/linux-dev/` by default. `./nagi run` launches the
QEMU development image and reuses the bundle's writable Data image. The host
QEMU requirement and candidate OVMF paths are listed in
[`nagi.toml`](../../nagi.toml). The project reference machine is x86-64, q35,
UEFI, four vCPUs, and 8 GiB RAM; the exact release boot command and firmware
packaging must be fixed with the release manifest. Host QEMU/OVMF requirements
do not mean those tools are included in the guest image.

The release image, its download location, checksum, source revision, build
manifest, and final boot procedure will be documented when those artifacts are
fixed. No artifact filename is chosen here. For the current development flow,
see the [developer guide](../developer-preview/README.md).

## Signing and product boot status

The source currently registers an Ed25519 public key for Linux 0.1 release
verification. Its SHA-256 fingerprint is
`6feb76c98097b74988b1cc2f61d6fae31d640a98aef40712dc325ba7b2a65794`. This is
only a public-key fingerprint; this document does not publish signing-key
material. Registering this key does not complete the trust chain. The concrete
trust-anchor lifecycle, key rotation and revocation, rollback protection, and
end-to-end boot assurance remain provisional under
[DEC-087](../product-decisions/DEC-087-tiered-system-trust-and-signature-verification.md).

The current release verification boundaries are:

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
- The final qcow2 and its image-specific dependency, kernel, and firmware
  notices are not available in this draft. See
  [`THIRD_PARTY_NOTICES.md`](../../THIRD_PARTY_NOTICES.md) and
  [`LICENSE_SCOPE.md`](../../LICENSE_SCOPE.md); neither source visibility nor
  this draft establishes image redistribution clearance.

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
retain their own terms. The current notice file is a source-preparation record,
not a complete bill of materials or permission to redistribute a compiled
image.
