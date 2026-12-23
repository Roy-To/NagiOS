# Boot Trust and System Updates

This document describes how the Linux edition of Nagi 0.1 (published as
Minagi 0.1 Developer Preview, `v0.1.0` and `v0.1.1`) decides what it boots,
which inputs it trusts, and where system updates stand. Nagi runs a
Nagi-owned userland on the Linux kernel
([DEC-042](../product-decisions/DEC-042-linux-kernel-transition.md),
[DEC-043](../product-decisions/DEC-043-nagi-userland-independent-os.md),
[DEC-123](../product-decisions/DEC-123-kernel-unification-and-linux-0.1.md)).
The overall trust chain remains PROVISIONAL under
[DEC-087](../product-decisions/DEC-087-tiered-system-trust-and-signature-verification.md).

The former own-kernel design (UEFI loader, `SLOT.MAN`, in-guest A/B
installer) is kept only as a record; see
[Own-kernel record](#own-kernel-record).

## Release inputs

QEMU boots Linux directly from two files, with two separate raw disks:

| File | Role |
| --- | --- |
| `kernel.bzImage` | Linux 6.18.65, built from the pinned upstream source and configuration ([`tools/linux-boot/kernel-pins`](../../tools/linux-boot/kernel-pins), [DEC-077](../product-decisions/DEC-077-linux-kernel-lts-stable-policy.md)) |
| `initramfs.cpio` | PID 1 (`nagi-init`) with the signed System metadata, the signed service catalog and the package store |
| `system.raw` | Read-only System image with an appended dm-verity tree |
| `data.raw` | Private read/write Data disk, copied from `data-template.raw` before the first boot |

There is no qcow2 image, bootloader or firmware in the package. The
reference host is QEMU x86-64 (q35, four vCPUs, 8 GiB). The release ships
the unmodified kernel source tarball and configuration next to the boot
files, and `BOOT.md` in the package gives the exact command line. See the
[0.1 release notes](../releases/linux-0.1-preview.en.md) and
[release verification](../developer-preview/release-verification.md).

## Startup

The kernel starts `nagi-init` as PID 1
([`user/nagi-init/src/linux_init.rs`](../../user/nagi-init/src/linux_init.rs)).
Before system services start, PID 1 mounts the early pseudo filesystems,
authenticates and mounts System, selects and mounts Data, and verifies the
system-service boot catalog. The Identity service, the Login package and
the desktop apps then run as Nagi services and packages in Linux processes
(see [accounts-and-consent.md](accounts-and-consent.md) and
[linux-identity-system-service-launch-contract.md](linux-identity-system-service-launch-contract.md)).

## What PID 1 trusts

All product signatures use one Ed25519 product key. Its public half is
[`release/linux-0.1/public/ed25519.raw`](../../release/linux-0.1/public/ed25519.raw)
and is compiled into PID 1. The private key is kept by the maintainer
outside the repository. Each signed input uses its own domain separator.

| Input | What is signed | What PID 1 checks | Code |
| --- | --- | --- | --- |
| System | Image digests and dm-verity parameters, including root digest and salt (`nagi-system-boot-metadata-v1`) | The signature; then it activates a read-only dm-verity mapping of `/dev/vda` and mounts it at `/system` with `nosuid`, `nodev` and `noexec` | [`system_metadata.rs`](../../crates/nagi-system-service-launch/src/boot_catalog/system_metadata.rs), [`release_system.rs`](../../user/nagi-init/src/linux_mount_prerequisites/release_system.rs) |
| Data selection | The selection record, including the expected ext4 filesystem UUID (`nagi-data-selection-v1`) | The signature and that the observed ext4 UUID matches; then it mounts Data read/write at `/run/nagi/data` with `nosuid`, `nodev` and `noexec` | [`nagi-data-boot-selection`](../../crates/nagi-data-boot-selection), [`release_data.rs`](../../user/nagi-init/src/linux_mount_prerequisites/release_data.rs) |
| Service catalog | The system-service boot catalog | The signature, before the catalog is used for launch | [`boot_catalog.rs`](../../crates/nagi-system-service-launch/src/boot_catalog.rs), [`linux_boot_package_inputs.rs`](../../user/nagi-init/src/linux_boot_package_inputs.rs) |
| Login package | The `org.nagi.login` XAPP | A valid signature, the package identity and its executable | [`org.nagi.login.manifest`](../../user/nagi-init/manifests/org.nagi.login.manifest) |

The catalog and the Login package are separate inputs. Verifying the
catalog alone does not prove that Login launches. When the Data selection,
candidate matching or mount fails, PID 1 keeps services stopped
(`release_data.rs`).

These are **not** signed in 0.1:

- the kernel image and the initramfs archive as a whole;
- the `SHA256SUMS` list.

UKI signing, UEFI Secure Boot, key rotation and revocation, and rollback
protection are outside the 0.1 acceptance scope and remain PROVISIONAL
under DEC-087. GitHub build provenance for the kernel and its
configuration applies from a release tag after `v0.1.1`.

The published RFC 8032 test key is development material only. It still
signs development Data selections and the legacy slot-manifest reference,
and it is not a product trust anchor.

## System updates

0.1 has no in-place system update, no A/B slots and no recovery boot. A
new version is a new release package; DEC-123 places A/B boot and recovery
after 0.1. The direction for later versions is a Nagi update service that
uses Linux update, boot and storage mechanisms for A/B switching and
recovery
([DEC-100](../product-decisions/DEC-100-system-update-linux-nagi-coordinated-ab.md),
[DEC-079](../product-decisions/DEC-079-system-image-readonly-ab-data-separation.md)).
Its components, signing and UI are PROVISIONAL.

## Acceptance

Release acceptance is measured on the release package in QEMU only. The
records are `acceptance.json` and `timing.json` in the package. Results
from the development image or from host tests are not release acceptance.

## Open work

- A trust chain that also covers the kernel and initramfs, such as a
  signed UKI and Secure Boot on supported hardware.
- Key rotation, revocation and a tamper-resistant rollback counter.
- System updates with A/B slots and recovery (DEC-100).
- Network delivery of updates and an update UI with user consent.

## Own-kernel record

Before DEC-123, Nagi 0.1 targeted its own kernel. That design used a UEFI
loader, three FAT32 slots (System A, System B, Recovery) each holding
`KERNEL.ELF`, `INIT.ELF` and an Ed25519-signed `SLOT.MAN`, a boot-control
journal in UEFI variables, and an in-guest installer reached through
`SYS_UPDATE_SLOT_CLAIM` and `SYS_UPDATE_SLOT_STAGE`. Its acceptance
commands were `./nagi m27`, `./nagi m30-update` and `./nagi m30`.

That code is frozen and its results are not Linux acceptance evidence.
The design remains recorded in
[ADR-0011](../decisions/ADR-0011-m27-boot-readiness.md),
[ADR-0012](../decisions/ADR-0012-m27-recovery-boot-selection.md),
[ADR-0013](../decisions/ADR-0013-m30-reference-disk-layout.md),
[ADR 0061](../decisions/0061-authenticated-slot-manifests.md) and
[ADR 0062](../decisions/0062-in-guest-system-update-installer.md).
