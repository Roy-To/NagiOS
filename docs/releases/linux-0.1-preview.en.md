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

On a host with the dependencies reported by `./nagi doctor`, prepare a Task24
run directory containing its `preflight.json` and the verified boot inputs,
then run these commands from the repository root:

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

Host checks have verified candidate-specific Data-selection, Login-package,
and System-metadata signatures for their respective fixed inputs. These are
separate checks and do not establish one complete, matched release image. A
bounded development-only QEMU check accepted a clean System fixture and rejected
a tampered one; it did not validate the final product trust chain.

The current source contains release verification and System-mount code, but no
final release image has passed the complete power-on, owner registration or
login, authenticated session, Desktop, app launch, and logout or restart flow.
The matching Data, Login, System, and initramfs inputs still need final
integration and guest acceptance. No final product boot is claimed here.

## Known limitations

- Automatic idle lock is not implemented in 0.1.
- 0.1 app text entry is limited to English letters and numbers; existing fields
  may also accept spaces. Japanese IME input is not available and is planned
  alongside Wayland-style text-input support in 0.2.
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
