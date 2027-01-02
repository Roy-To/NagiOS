# M29.01 unsigned build output projection

This is a development-only reproducibility check for the standard Linux base
image built by `tools/linux-boot/build_main_image.py`. Each build still creates
and deletes its own throwaway Ed25519 key. The test fixes the Data filesystem
UUID, e2fsprogs clock, and ext4 hash seed through explicit test arguments;
ordinary builds keep their random UUID and current default clock and ext4
defaults.

The compared `nagi-main-image-unsigned-projection-v1` contains:

- the exact SHA-256 of the pinned `kernel.bzImage`;
- the unsigned XAPP signing preimage, manifest, and executable hashes for the
  built-in apps and Identity executable;
- each key-independent initramfs entry's parsed newc header fields (including
  mtime, device numbers, and name size) and payload SHA-256;
- the unsigned Data-selection preimage hash; and
- the exact `data-template.raw` SHA-256, with its test UUID, e2fsprogs time,
  and ext4 hash seed recorded as fixed inputs.

The projection excludes signed XAPP payloads and the resulting `package-store`
entries, the catalog (which contains the per-run public key), signed system
boot metadata, and the full `system.raw` image (which contains signed XAPPs).
It replaces each exact 32-byte public-key occurrence in the PID 1 initramfs
entry with zero bytes, and excludes the signed Data-selection signature and
`build.json` hashes that depend on these values. This keeps the output
comparison independent of the throwaway keys while still checking the
unsigned package payloads and manifests that are packed into System.

CI creates two complete base-image bundles from the same checkout and pinned
v0.1.1 assets, using separate scratch/output directories and a shared Cargo
target directory. This checks repeated assembly with a shared Cargo target; it
does not establish reproducibility across independent clean targets. Earlier
failed runs showed different local LTO-generated symbol rows after the exact
public-key bytes were zeroed in the projection.
The M29-only PID 1 compile now uses one fixed 32-byte placeholder in both the
build-script input and product-key input. After linking, the builder copies
the ELF out of Cargo's target directory and replaces every exact placeholder
occurrence with that run's fresh public key before packaging. It requires at
least one occurrence and verifies the replacement count. Ordinary builds
continue compiling the real fresh key directly. The two fresh-key runs must
produce identical projections. The signed `system.raw` files must differ,
confirming that the comparison did not hold or reuse a signing key.
The existing M29 ext4 fixture separately checks deterministic normalization
from equivalent staged files. These checks do not claim byte-for-byte
reproducibility of `system.raw` or of the whole signed bundle, and they are not
Linux guest or release acceptance.
