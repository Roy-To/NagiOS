# Boot Trust and System Updates

This document describes how the Linux edition of Nagi 0.1 (published as
Minagi 0.1 Developer Preview, `v0.1.0`, and Minagi 0.1.1 Developer Preview,
`v0.1.1`) decides what it boots,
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
| `initramfs.cpio` | PID 1 (`nagi-init`) with the signed System metadata, the signed Data selection, the signed service catalog and the package store |
| `system.raw` | Read-only System image with an appended dm-verity tree; it holds the signed first-party packages |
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
In the release build, PID 1 first verifies the system-service boot
catalog, then mounts `/dev`, `/proc` and `/sys`, authenticates and mounts
System, and selects and mounts Data (`run()` in `linux_init.rs`). If the
catalog, System or Data check fails, PID 1 reports the failure, starts no
services and waits. The Identity service, the Login package and the desktop
apps then run as Nagi services and packages in Linux processes
(see [accounts-and-consent.md](accounts-and-consent.md) and
[linux-identity-system-service-launch-contract.md](linux-identity-system-service-launch-contract.md)).

## What PID 1 trusts

All product signatures use one Ed25519 product key. Its public half is
[`release/linux-0.1/public/ed25519.raw`](../../release/linux-0.1/public/ed25519.raw)
and is compiled into PID 1. The private key is not in the repository.
The System metadata, the Data selection and the catalog each use their own
domain separator. A package (XAPP) signature has no separate domain
separator; it covers the package's signed region, which starts with the
`XAPP` header ([`nagi-package`](../../user/nagi-package/src/lib.rs)).

| Input | What is signed | What PID 1 checks | Code |
| --- | --- | --- | --- |
| System | Image digests and dm-verity parameters, including root digest and salt (`nagi-system-boot-metadata-v1`) | The signature; then it activates a read-only dm-verity mapping of `/dev/vda` and mounts it at `/system` with `nosuid`, `nodev` and `noexec` | [`system_metadata.rs`](../../crates/nagi-system-service-launch/src/boot_catalog/system_metadata.rs), [`release_system.rs`](../../user/nagi-init/src/linux_mount_prerequisites/release_system.rs) |
| Data selection | The selection record, including the expected ext4 filesystem UUID (`nagi-data-selection-v1`) | The signature and that the observed ext4 UUID matches; then it mounts Data read/write at `/run/nagi/data` with `nosuid`, `nodev` and `noexec` | [`nagi-data-boot-selection`](../../crates/nagi-data-boot-selection), [`release_data.rs`](../../user/nagi-init/src/linux_mount_prerequisites/release_data.rs) |
| Service catalog | The system-service boot catalog | The signature, before the catalog is used for launch | [`boot_catalog.rs`](../../crates/nagi-system-service-launch/src/boot_catalog.rs), [`linux_boot_package_inputs.rs`](../../user/nagi-init/src/linux_boot_package_inputs.rs) |
| First-party packages | `login.xapp`, `notes.xapp`, `files.xapp`, `settings.xapp` and `calendar.xapp`, read from the System image | The product-key signature, that the embedded manifest equals the manifest compiled into PID 1, that resources and schemas are empty, and the executable format, on every boot. PID 1 runs these packages from System, rereads them for each launch and accepts only the bytes it admitted in this boot; copies an earlier System left on Data are never launched ([decision](../decisions/2027-01-02-built-in-packages-from-system.md)) | [`linux_task24_endpoint_launch.rs`](../../user/nagi-init/src/linux_task24_endpoint_launch.rs) (`restore_release_system_packages`, `verify_release_system_package`); manifests in [`user/nagi-init/manifests`](../../user/nagi-init/manifests) (Login, Notes, Calendar), [`org.nagi.files.manifest`](../../user/nagi-isolated-app/manifests/org.nagi.files.manifest) plus `entry=files.elf`, and [`org.nagi.settings.manifest`](../../apps/nagi-settings/manifests/org.nagi.settings.manifest) |

The release notes name only the Login package; PID 1 checks all five the
same way. The catalog and the packages are separate inputs; verifying the
catalog alone does not prove that Login launches.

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
new version is a new release package. DEC-123 lists moving A/B boot and
recovery to 0.2 or later as a PROVISIONAL proposal. The direction for later versions is a Nagi update service that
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

This section is what DEC-079, DEC-087 and the Foundation Checklist refer to
as the former 0.1 boot trust design.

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
