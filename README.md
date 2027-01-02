# Minagi

[English](README.md) · [日本語](README.ja.md)

![Minagi 0.1.1 in QEMU showing a saved note open in Minagi Notes](assets/readme/minagi-0.1.1-notes.png)

Minagi is a desktop operating system with its own Rust userland on the Linux
kernel. We develop Minagi with AI assistance.

## Try Minagi 0.1.1 in QEMU

Download the 16 attached files (about 327 MB) from the **[v0.1.1 Developer Preview](https://github.com/Roy-To/NagiOS/releases/tag/v0.1.1)**
into the same directory. If you use GitHub CLI, run
`gh release download v0.1.1 --repo github.com/Roy-To/NagiOS` there to fetch all 16.
The guest boots from `kernel.bzImage` and `initramfs.cpio` with separate System
and Data disks.

On a trusted host, you'll need `qemu-system-x86_64`, a local VNC viewer, and
a POSIX shell with `shasum`. The reference setup uses QEMU 11.1.1 with TCG,
4 vCPUs, and 8 GiB of guest RAM. Keep TCP port 5968 free. Before booting, compare the output of
`shasum -a 256 ed25519.raw` with the product public-key fingerprint obtained
from the maintainer through a trusted channel. Check the scope of the product
signatures in the [release verification guide](docs/developer-preview/release-verification.md#checksums-and-the-product-signature).

From the download directory, run this first-boot command from the release's
[BOOT.md](https://github.com/Roy-To/NagiOS/releases/download/v0.1.1/BOOT.md).
It checks the downloads, makes a private copy of the blank Data disk, and
keeps the System disk read-only.

```sh
(
  set -eu
  umask 077
  shasum -a 256 -c SHA256SUMS
  state=$(mktemp -d ./minagi-state.XXXXXXXX)
  cp data-template.raw "$state/data.raw"
  chmod 600 "$state/data.raw"
  printf '%s\n' "$state"
  exec qemu-system-x86_64 -name minagi-0.1.1 \
    -machine q35 -accel tcg,thread=multi -cpu max -smp 4 -m 8192 \
    -kernel kernel.bzImage -initrd initramfs.cpio -append 'console=ttyS0 rdinit=/init' \
    -drive if=none,file=system.raw,format=raw,readonly=on,id=systemdisk \
    -device virtio-blk-pci,drive=systemdisk \
    -drive "if=none,file=$state/data.raw,format=raw,id=datadisk" \
    -device virtio-blk-pci,drive=datadisk -device VGA,xres=640,yres=480,edid=on \
    -display vnc=127.0.0.1:68,ipv4=on,ipv6=off -nic none \
    -serial "file:$state/serial.log" -monitor none -no-reboot
)
```

Connect your VNC viewer to `127.0.0.1` on TCP port `5968`. Register with
disposable credentials and sign in to open the desktop. Keep VNC on the local
host. This endpoint has no password. The command prints the state directory.
For later boots, replace the `state=$(mktemp …)` line with a `state`
assignment to the directory printed on first boot, for example
`state='./minagi-state.ACTUAL_ID'`, and omit the `cp data-template.raw …` line.
Attach each Data copy to only one guest at a time.

This preview targets x86-64 QEMU. Japanese IME input, saving Settings
preferences, and changing the password are unavailable. See the
[release notes and known limitations](https://github.com/Roy-To/NagiOS/releases/tag/v0.1.1)
for the full test scope and limits.

## What you can try

- Open Notes, Calendar, Files, and Settings from the Minagi desktop.
- Save a note and a calendar event, then open them again after signing out and
  back in with the same Data disk.
- Boot with a read-only System disk and a separate writable Data disk.

![Minagi 0.1.1 in QEMU, with Calendar, Notes, Settings and Files on the desktop](assets/readme/minagi-0.1.1-desktop.png)

## Minagi 0.2 is in development

Minagi 0.2 has not been released, and no 0.2 milestone has passed release
acceptance. The `main` branch holds 0.2 work in progress. Automated QEMU tests
boot development images built from `main` with a throwaway test key and
development settings, so their results are not release acceptance. The
[0.2 acceptance audit (Japanese)](docs/0.2/ACCEPTANCE_AUDIT_20261223.md)
checks each acceptance item against `main` and shows which items have test
evidence and which are still open.

The 0.2 release scope includes:

- Wayland-based display and Japanese text input.
- The Albert browser and the Terminal app.
- Local AI with a Granite model, and search across apps.
- Updated Files and Notes, Activity and Wayback, and Home and Search.
- Built-in apps that are updated together with the OS, with recovery from an
  interrupted update and rollback of a failed switch to a new OS version.

Minagi 0.2 has one user, with no way to create a second user. Installing,
updating and removing other apps is planned for 0.3. Voice is outside the 0.2
scope. Notifications, the SDK, and the Writer, Sheets and Slides apps are
candidates that will be decided later. An
agent that acts across apps, personal memory, and natural-language automation
are planned for 0.3 and are not part of 0.2. The [roadmap](ROADMAP.md)
describes the scope of each version.

## Developing Minagi

Work follows the [repository guidelines](AGENTS.md) and the relevant
workstream. Before integrating changes, we run automated tests and use an AI
reviewer independent of the author. People set project policy, decide what
to release, and handle signing. We tie test results to the tested revision
and record host checks and QEMU guest acceptance separately.

For the pinned toolchain, host preparation and build (`./nagi fetch` and `./nagi build`), host
checks, and development-image boot, see the
[developer guide (Japanese)](docs/developer-preview/README.md). On a fresh host,
start with the guide's clean-checkout section: `./nagi` needs a C compiler,
rustup and a filled Cargo cache before its first command, and host tests use the
same exclusions as CI rather than a plain `./nagi test`.

## Contributing

Reproducible bug reports, focused fixes, and documentation improvements are
welcome. Start with the [contribution guide](CONTRIBUTING.md). Every commit
needs a [Developer Certificate of Origin sign-off](CONTRIBUTING.md#developer-certificate-of-origin-dco)
using `git commit -s`. Human contributors sign off on the changes they submit
with AI assistance.

[Code of conduct](CODE_OF_CONDUCT.md) · [Accessibility](ACCESSIBILITY.md) ·
[Security reporting](SECURITY.md)

## Licensing

The maintainer's original source within [LICENSE_SCOPE.md](LICENSE_SCOPE.md)
is available under [MPL-2.0](LICENSE). Separately licensed code, third-party
software, and models retain their own terms. See the
[third-party notices](THIRD_PARTY_NOTICES.md) and check the rights for any
image or other artifact you intend to redistribute.
