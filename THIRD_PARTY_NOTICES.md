# Third-Party Notices

Minagi fetches, vendors, or builds against third-party components. This file
is a release-preparation inventory, not a replacement for the license and
notice files distributed by each upstream project. The authoritative Nagi
source pins and patch boundaries are recorded in
[`third_party/sources.lock`](third_party/sources.lock).

The inventory uses these inclusion classifications:

- **A — vendored source:** source is tracked in this repository.
- **B — reproducibly fetched source:** the snapshot tracks an exact revision,
  archive hash, or toolchain plus the Nagi patch boundary; fetched source is
  materialized by the documented bootstrap flow.
- **C — patch or integration boundary:** only Nagi-owned changes or integration
  metadata are tracked here; upstream source is fetched at build time.
- **D — lockfile/transitive dependency:** identified from `Cargo.lock` but not
  separately represented in `third_party/sources.lock`.

These A–D letters describe source-inventory categories. They are not the
confirmed Linux 0.1 publication scope “B” in DEC-123, and do not identify what
is included in a particular image.

The [Apache-2.0 readiness review](docs/oss/apache-2.0-readiness.md), based on
main `379d19e` and reviewed on 2026-10-11, records proposed Nagi-owned license
scope, code/data exceptions, and unresolved source/binary release gates.
Apache-2.0 is a candidate only; this review does not grant a Nagi license.

## Pinned components

This table covers every component, version/revision/toolchain pin, and declared
license expression in `third_party/sources.lock`. A `nagi-cli` unit test checks
that those fields remain represented here; rust-std is intentionally identified
as missing license metadata rather than assigned an unverified value.

| Component | Inclusion | Current source/pin | Declared metadata | Nagi boundary | Notice / redistribution status |
| --- | --- | --- | --- | --- | --- |
| relibc | A + B | `69bb008af1f6d93758631cf0df250500d53a065b` | MIT | `third_party/relibc`, `third_party/relibc/src/nagi.rs` | Upstream license files are tracked; verify the complete notice set for a binary release |
| libc | A + B | `0.2.174`, locked archive hash | MIT OR Apache-2.0 | `third_party/libc`, `third_party/libc/src/unix/nagi.rs` | Vendored license files are tracked; verify the complete notice set for a binary release |
| libc-nagi-servo | B + C | `0.2.189`, locked archive hash | MIT OR Apache-2.0 | `third_party/libc-servo`, `third_party/libc-servo-patches/` | Generated checkout contains both license texts; verify notice preservation for a binary release |
| rust-std (Rust std) | B + C | `nightly-2025-08-01` plus Nagi patch | Upstream redistribution metadata is not complete in the lock | `third_party/rust-std/patches/` | Human review required for patched rust-src redistribution and notices |
| smoltcp | B | `0.12.0`, revision `d2d647090d544b1e7c142571da9d55f7280f664b` | 0BSD | no Nagi patch | Verify upstream notice and binary redistribution obligations |
| Servo | B + C | `b820a9679a784877f91b4acc90c2c6e849f18d3b` | MPL-2.0 in the source lock | `third_party/servo-patches/` | Source is fetched/generated at build time; verify upstream notices and MPL boundary |
| Surfman (`surfman-nagi-mesa-surfaceless`) | B + C | `205778f497327c573929c7b471194390e15f331d` | MIT OR Apache-2.0 OR MPL-2.0 | `third_party/surfman-patches/` | Source is fetched/generated at build time; verify upstream notices |
| mesa-softpipe (Mesa Softpipe) | B + C | `f1f246cfda65eff82fba3be1caf2d23bdeda60cc` | MIT (core/Gallium); component notices required | `third_party/mesa-patches/` | Softpipe/Gallium and copied-header notices require human review before binary redistribution |
| freetype-sys | B + C | `0.23.0`, locked archive hash | MIT | `third_party/freetype-sys-patches/` | Source is fetched/generated at build time; verify bundled source notice |
| mio-servo | B + C | `1.2.3`, locked archive hash | MIT | `third_party/mio-servo-patches/` | Source is fetched/generated at build time; verify upstream notice |
| socket2-servo | B + C | `0.6.5`, locked archive hash | MIT OR Apache-2.0 | `third_party/socket2-servo-patches/` | Source is fetched/generated at build time; verify upstream notice |
| tokio-servo | B + C | `1.53.1`, locked archive hash | MIT | `third_party/tokio-servo-patches/` | Source is fetched/generated at build time; verify upstream notice |
| hyper-util-servo | B + C | `0.1.20`, locked archive hash | MIT | `third_party/hyper-util-servo-patches/` | Source is fetched/generated at build time; verify upstream notice |
| tempfile-nagi | B + C | `3.27.0`, locked archive hash | MIT OR Apache-2.0 | `third_party/tempfile-nagi`, `third_party/tempfile-nagi-patches/` | Generated checkout contains both license texts; verify notice preservation for a binary release |
| mozjs-sys-nagi | B + C | `153.0.0-2`, locked archive hash | MPL-2.0 | `third_party/mozjs-sys-nagi-patches/` | Generated source includes `third_party/mozjs-sys-nagi/mozjs/LICENSE`; review the exact linked-source boundary before redistribution |
| cc-nagi | B + C | `1.4.6`, locked archive hash | MIT OR Apache-2.0 | `third_party/cc-nagi`, `third_party/cc-nagi-patches/` | Generated checkout contains both license texts; verify notice preservation for a binary release |
| inventory-nagi | A + B + C | `0.3.24`, locked archive hash | MIT OR Apache-2.0 | `third_party/inventory-nagi`, `third_party/inventory-nagi-patches/` | Tracked source includes both license texts; verify notice preservation for a binary release |
| llama.cpp-ggml-cpu | B + C | revision `c85b92c69c955961621193cd51da194f3cbcedf3` | MIT | `third_party/llama.cpp`, `third_party/llama-cpp-patches/` | Generated checkout includes the upstream license and component-license directory; review linked components before binary redistribution |
| whisper.cpp-stt | B + C | revision `927cfce34f31707e17f2bff35c349632fb9e2c3a` | MIT | `third_party/whisper.cpp`, `third_party/whisper-cpp-patches/` | Source pin and patches are materialized by `./nagi fetch`; review linked-source notices before binary redistribution |
| llvm-libcxx (LLVM libc++) | B + C | `19.1.7`, release tarball SHA-256 | Apache-2.0 WITH LLVM-exception | no Nagi patch; built by `tools/libcxx/build-nagi-target.sh` | Source is fetched by `./nagi m20-granite-inference`; the static `libc++.a` linked into M20 guest images carries the LLVM exception; preserve `libcxx/LICENSE.TXT` with any binary redistribution |

## External model artifact pins

`third_party/models.lock` pins the Whisper small multilingual artifact at
487,601,967 bytes with SHA-256
`1be3a9b2063867b937e64e2ec7483364a79917e157fa98c5d94b5c1fffea987b` and
records the model repository's MIT declaration at immutable revision
`5359861c739e955e79d9a303bcbc70fb988958b1`. Model
bytes are not fetched by `./nagi fetch`, stored in the source checkout, or
included in a Minagi image by this metadata-only step. The Model Store uses the
opaque artifact ID in the lock; it must verify the size and SHA-256 before a
STT backend can load the bytes. Keep model licensing distinct from the
whisper.cpp source license and review both before redistribution.

The current lock also pins the following external GGUF artifacts. The lock
describes external bytes, not model files committed to this source tree or a
complete statement of what any generated image includes.

| Model artifact | Immutable revision | Declared terms | Review still required |
| --- | --- | --- | --- |
| IBM Granite 4.2 3B Q4_K_M | `c40945d71cd90f249a56985e8155551a9188dc30` | Apache-2.0 | Exact GGUF/base-model provenance, license text and any upstream NOTICE |
| Qwen3 4B Q4_K_M | `bc640142c66e1fdd12af0bd68f40445458f3869b` | Apache-2.0 | Exact weights/tokenizer/conversion provenance and notices |
| Gemma 3 1B IT Q4_K_M | `f9c28bcd85737ffc5aef028638d3341d49869c27` | Gemma Terms of Use | Separate terms, downstream restrictions, prescribed Notice, provenance and optional distribution decision; not Apache-2.0 |

Additional model/data pins are maintained outside `third_party/models.lock`:

- [Embedding manifest](tools/embedding/manifest.toml):
  `intfloat/multilingual-e5-small` at
  `614241f622f53c4eeff9890bdc4f31cfecc418b3`, declared MIT; conversion to
  `.nemb` and tokenizer/base provenance require notice review. The ONNX
  export is reference-only.
- [TTS artifact lock](tools/tts/tts-artifacts.lock):
  tohoku-f01 neutral voice at `8e3306021db135c265f5eda5f062dc489707ddf8`,
  CC-BY-4.0; retain creator attribution, license link and change status.
  naist-jdic-jpreprocess v0.15.0 dictionary declares BSD-3-Clause; preserve
  the complete copied COPYING and component notices in
  [tools/tts/notices](tools/tts/notices/).
- jbonsai/jpreprocess TTS runtime crates declare BSD-3-Clause. The
  [TTS crate inventory](tests/m25-tts/CRATE_LICENSES.md) is metadata evidence
  rather than release clearance.

The [Legal model catalog](docs/legal/model-assets.json) still uses
fixture-only/placeholder records and is not synchronized with these exact
artifact pins. Reconcile it with actual image inclusion before a release
SBOM; do not infer bundled weights or authoritative terms from fixtures.

## Mozc OSS Japanese conversion dictionary

Mozc OSS dictionary data is pinned to upstream tag `2.29.5160.102`,
commit [`f14a3f49cb56adb4386cb264133a01b32929dfb7`](https://github.com/google/mozc/commit/f14a3f49cb56adb4386cb264133a01b32929dfb7).
The [source inventory](third_party/mozc-oss-dictionary.lock) records the archive
hash and each file in the upstream OSS dictionary directory, with its terms
and version reference. The dictionary data is staged for evaluation outside
the tracked tree. This pin does not activate a conversion engine or change
which files the release image includes.

### Mozc upstream BSD-3-Clause license

```text
Copyright 2010-2018, Google Inc.
All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are
met:

  * Redistributions of source code must retain the above copyright
    notice, this list of conditions and the following disclaimer.
  * Redistributions in binary form must reproduce the above
    copyright notice, this list of conditions and the following disclaimer
    in the documentation and/or other materials provided with the
    distribution.
  * Neither the name of Google Inc. nor the names of its
    contributors may be used to endorse or promote products derived from
    this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
"AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

---

Files: src/data/dictionary*

Copyright 2000, 2001, 2002, 2003 Nara Institute of Science
and Technology.  All Rights Reserved.

Use, reproduction, and distribution of this software is permitted.
Any copy of this software, whether in its original form or modified,
must include both the above copyright notice and the following
paragraphs.

Nara Institute of Science and Technology (NAIST),
the copyright holders, disclaims all warranties with regard to this
software, including all implied warranties of merchantability and
fitness, in no event shall NAIST be liable for
any special, indirect or consequential damages or any damages
whatsoever resulting from loss of use, data or profits, whether in an
action of contract, negligence or other tortuous action, arising out
of or in connection with the use or performance of this software.

A large portion of the dictionary entries
originate from ICOT Free Software.  The following conditions for ICOT
Free Software applies to the current dictionary as well.

Each User may also freely distribute the Program, whether in its
original form or modified, to any third party or parties, PROVIDED
that the provisions of Section 3 ("NO WARRANTY") will ALWAYS appear
on, or be attached to, the Program, which is distributed substantially
in the same form as set out herein and that such intended
distribution, if actually made, will neither violate or otherwise
contravene any of the laws and regulations of the countries having
jurisdiction over the User or the intended distribution itself.

NO WARRANTY

The program was produced on an experimental basis in the course of the
research and development conducted during the project and is provided
to users as so produced on an experimental basis.  Accordingly, the
program is provided without any warranty whatsoever, whether express,
implied, statutory or otherwise.  The term "warranty" used herein
includes, but is not limited to, any warranty of the quality,
performance, merchantability and fitness for a particular purpose of
the program and the nonexistence of any infringement or violation of
any right of any third party.

Each user of the program will agree and understand, and be deemed to
have agreed and understood, that there is no warranty whatsoever for
the program and, accordingly, the entire risk arising from or
otherwise connected with the program is assumed by the user.

Therefore, neither ICOT, the copyright holder, or any other
organization that participated in or was otherwise related to the
development of the program and their respective officials, directors,
officers and other employees shall be held liable for any and all
damages, including, without limitation, general, special, incidental
and consequential damages, arising out of or otherwise in connection
with the use or inability to use the program or any product, material
or result produced or otherwise obtained by using the program,
regardless of whether they have been advised of, or otherwise had
knowledge of, the possibility of such damages at any time during the
project or thereafter.  Each user will be deemed to have agreed to the
foregoing by his or her commencement of use of the program.  The term
"use" as used herein includes, but is not limited to, the use,
modification, copying and distribution of the program and the
production of secondary products from the program.

In the case where the program, whether in its original form or
modified, was distributed or delivered to or received by a user from
any person, organization or entity other than ICOT, unless it makes or
grants independently of ICOT any specific warranty to the user in
writing, such person, organization or entity, will also be exempted
from and not be held liable to the user for any such damages as noted
above as far as the program is concerned.

---

Files: src/data/dictionary*

Public Domain Dataです。使用・変更・配布に関しては一切の制限をつけません。
商品などに組み込むことも自由に行なってください。すでにいくつかの辞書には沖縄辞書が採用されています。
勝手ながら、沖縄辞書に寄贈された辞書も in the Public Domain' 扱いとさせていただきます。
```

### IPAdic, ICOT, and Okinawa dictionary terms

From the upstream OSS dictionary README at the pinned commit.

```text
IPAdic is licensed as follows:

Copyright 2000, 2001, 2002, 2003 Nara Institute of Science
and Technology.  All Rights Reserved.

Use, reproduction, and distribution of this software is permitted.
Any copy of this software, whether in its original form or modified,
must include both the above copyright notice and the following
paragraphs.

Nara Institute of Science and Technology (NAIST),
the copyright holders, disclaims all warranties with regard to this
software, including all implied warranties of merchantability and
fitness, in no event shall NAIST be liable for
any special, indirect or consequential damages or any damages
whatsoever resulting from loss of use, data or profits, whether in an
action of contract, negligence or other tortuous action, arising out
of or in connection with the use or performance of this software.

A large portion of the dictionary entries
originate from ICOT Free Software.  The following conditions for ICOT
Free Software applies to the current dictionary as well.

Each User may also freely distribute the Program, whether in its
original form or modified, to any third party or parties, PROVIDED
that the provisions of Section 3 ("NO WARRANTY") will ALWAYS appear
on, or be attached to, the Program, which is distributed substantially
in the same form as set out herein and that such intended
distribution, if actually made, will neither violate or otherwise
contravene any of the laws and regulations of the countries having
jurisdiction over the User or the intended distribution itself.

NO WARRANTY

The program was produced on an experimental basis in the course of the
research and development conducted during the project and is provided
to users as so produced on an experimental basis.  Accordingly, the
program is provided without any warranty whatsoever, whether express,
implied, statutory or otherwise.  The term "warranty" used herein
includes, but is not limited to, any warranty of the quality,
performance, merchantability and fitness for a particular purpose of
the program and the nonexistence of any infringement or violation of
any right of any third party.

Each user of the program will agree and understand, and be deemed to
have agreed and understood, that there is no warranty whatsoever for
the program and, accordingly, the entire risk arising from or
otherwise connected with the program is assumed by the user.

Therefore, neither ICOT, the copyright holder, or any other
organization that participated in or was otherwise related to the
development of the program and their respective officials, directors,
officers and other employees shall be held liable for any and all
damages, including, without limitation, general, special, incidental
and consequential damages, arising out of or otherwise in connection
with the use or inability to use the program or any product, material
or result produced or otherwise obtained by using the program,
regardless of whether they have been advised of, or otherwise had
knowledge of, the possibility of such damages at any time during the
project or thereafter.  Each user will be deemed to have agreed to the
foregoing by his or her commencement of use of the program.  The term
"use" as used herein includes, but is not limited to, the use,
modification, copying and distribution of the program and the
production of secondary products from the program.

In the case where the program, whether in its original form or
modified, was distributed or delivered to or received by a user from
any person, organization or entity other than ICOT, unless it makes or
grants independently of ICOT any specific warranty to the user in
writing, such person, organization or entity, will also be exempted
from and not be held liable to the user for any such damages as noted
above as far as the program is concerned.

-------------------------------------------------------------------------------
Okinawa dictionary is licensed as follows

Public Domain Dataです。使用・変更・配布に関しては一切の制限をつけません。
商品などに組み込むことも自由に行なってください。すでにいくつかの辞書には沖縄辞書が採用されています。
勝手ながら、沖縄辞書に寄贈された辞書も in the Public Domain' 扱いとさせていただきます。
```

## Imported subcomponent license exceptions

A prior revision of this notice described an OpenLibm license inventory under
`third_party/relibc`. That path, including its cited license inventory and test
files, is absent from this tracked snapshot. Treat the earlier details as
historical, not as evidence of current source or scope B image inclusion.
Re-verify the exact upstream source and notice obligations if a later build
includes it; a parent relibc MIT declaration does not override separate
third-party terms.

`freetype-sys`'s MIT wrapper declaration does not cover its bundled
FreeType/libpng source. A hash-verified 0.23.0 archive review found FreeType's
FTL / GPL-2.0-or-later alternatives, PNG Reference Library License v2 for
libpng, and BSL-1.0 for bundled dlg. Review selected files and retain
subcomponent notices. The readiness review proposes the FTL path where
applicable, including FreeType binary attribution; selection and full
distribution review remain open.

## Cargo.lock transitive and native-source review

The following dependencies are present in the locked Cargo graph but are not
separate entries in `third_party/sources.lock`. They remain part of the
binary-distribution review even though they do not block publication of this
source-only snapshot:

| Dependency | Locked version(s) observed | Inclusion | Review status |
| --- | --- | --- | --- |
| aws-lc-rs / aws-lc-sys | `1.18.1` / `0.45.0` | D | Cargo metadata declares `ISC AND (Apache-2.0 OR ISC)` for aws-lc-rs and `ISC AND (Apache-2.0 OR ISC) AND Apache-2.0 AND MIT AND BSD-3-Clause AND (Apache-2.0 OR ISC OR MIT) AND (Apache-2.0 OR ISC OR MIT-0)` for aws-lc-sys; review bundled native source, full notices, and redistribution boundary |
| libz-sys | `1.1.29` | D | Cargo metadata declares MIT OR Apache-2.0; review bundled native source, full notices, and redistribution boundary |
| getrandom | `0.2.17`, `0.3.4`, `0.4.3` | D | Each Cargo metadata entry declares MIT OR Apache-2.0; review platform-specific source and notice requirements |
| ipc-channel / dpi | `0.23.0` / `0.1.2` | D | Cargo metadata declares MIT OR Apache-2.0 for ipc-channel and Apache-2.0 AND MIT for dpi; include both in the complete binary notice review |
| webpki-roots / webpki-root-certs | `1.0.9` / `1.0.9` | D | Both declare CDLA-Permissive-2.0; review root-certificate data notices and provenance in the selected target graph |
| r-efi | `5.3.0`, `6.0.0` | D | Declares MIT OR Apache-2.0 OR LGPL-2.1-or-later; determine the selected target dependency and preserve applicable notices |
| libfuzzer-sys | `0.4.13` | D | Declares (MIT OR Apache-2.0) AND NCSA; appears in the locked workspace graph, including development tooling, and must be checked against the release dependency graph |
| serde_json / url / form_urlencoded | `1.0.157` / `2.5.9` / `1.2.3` | D | Each declares MIT OR Apache-2.0. The URL update requires the form_urlencoded patch. |
| curve25519-dalek | `4.1.4` | D | Declares BSD-3-Clause. The locked Ed25519 verification graph uses this dependency. |
| rustix | `1.1.6` and newer versions already in individual locks | D | The 1.1.6 package declares Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT. |

These entries are intentionally explicit rather than silently treated as
covered by the direct Servo or Mesa entries. The source lock and Cargo.lock
must continue to be reviewed together when the dependency graph changes.

### Cargo metadata declaration audit — 2026-09-30

`python3 tools/audit_cargo_license_metadata.py` runs
`cargo metadata --locked --format-version 1` and reports that all 673 external
packages in the current Cargo graph declare a license expression (41 distinct
expressions). This graph includes dev and target-specific packages and is not a
bill of materials for the Minagi image. The command uses Cargo's locked graph and does not change
`Cargo.lock`; it may contact the configured registry if a package is not cached.
This checks publisher-supplied package metadata only. It does not inspect
license text, validate the declarations, enumerate all bundled native source,
or establish binary redistribution permission.

## Bundled system fonts

`third_party/fonts.lock` pins the fonts compiled into the Servo-enabled Minagi
init image and published read-only under `/system/fonts/` (ADR 0055).
`./nagi fetch` downloads them into the ignored `out/cache/fonts/` cache and
rejects any file whose size or SHA-256 differs from the lock. The OFL license
texts are pinned the same way and shipped beside the fonts in the image.

| Component | Files | Source revision | License |
| --- | --- | --- | --- |
| noto-sans (Noto Sans) | `NotoSans-Regular.ttf`, `NotoSans-Bold.ttf`, `OFL-NotoSans.txt` | `notofonts/notofonts.github.io` `86eb2ddc3a2e97cb9747fd9069ee5d47880e3305` | OFL-1.1 |
| noto-sans-jp (Noto Sans JP) | `NotoSansJP-Regular.otf` (JP region subset), `OFL-NotoSansCJK.txt` | `notofonts/noto-cjk` `f8d157532fbfaeda587e826d4cd5b21a49186f7c` | OFL-1.1 |

The fonts are redistributed unmodified with their license texts, as the SIL
Open Font License 1.1 permits; they are not sold by themselves.

## Project asset provenance

| Asset | Classification | Repository evidence | Follow-up |
| --- | --- | --- | --- |
| `assets/nagi/nagi_logo_formal.svg` | Project-original, maintainer confirmation required | Added by commit `4dfe8ad` as custom NAGI artwork; no upstream URL, external source, or bundled font file is present in the tracked asset | Confirm original-artwork provenance before a binary or branded release |
| `third_party/relibc/openlibm/docs/images/arrow-down.png` | Third-party documentation asset | Tracked with the relibc/openlibm import in commit `6fe1559`; it is not Nagi artwork | Preserve the applicable relibc/openlibm notice or remove the documentation asset before binary redistribution |
| `third_party/relibc/openlibm/docs/images/octocat-small.png` | Third-party documentation asset | Tracked with the relibc/openlibm import in commit `6fe1559`; it is not Nagi artwork | Preserve the applicable relibc/openlibm notice or remove the documentation asset before binary redistribution |

The SVG references common system font family names (`Segoe UI`, `Helvetica
Neue`, and `Arial`) for text rendering; no font files are redistributed by this
repository. The two PNGs above are imported documentation assets, and neither
is used as Nagi branding. Their image-specific permissions, including Octocat reuse
terms, remain unresolved for source as well as binary distributions.

The current snapshot also tracks three real-QEMU captures:
`docs/assets/screenshots/nagi-m10-qemu-desktop.png`,
`nagi-m18-qemu-browser.png`, and `nagi-m29-settings-ja-jp.png` (all in the
same screenshot directory). They are reused by both READMEs with
acceptance-scope captions. Confirm capture ownership and reuse scope, and
review third-party web content visible in the browser image; a screenshot
does not relicense its contents. The six-file tracked image inventory and
the embedded bitmap glyph provenance follow-up are documented in the
[readiness review](docs/oss/apache-2.0-readiness.md).

## Source-only snapshot versus binary distribution

This public-snapshot preparation covers the tracked source tree, its exact
source and patch metadata, and the Nagi-owned integration boundaries. It does
not claim that a compiled Minagi image or installer is ready for redistribution.
Generated Servo, Mesa, Surfman, Rust std, and related sources are fetched at
build time from the pins recorded in `third_party/sources.lock` and are not
silently treated as part of this tracked snapshot.

Before distributing a binary, image, installer, or bundled third-party source,
re-run the complete dependency and asset notice review, include all required
license texts and attribution, and resolve the Rust std, Mesa component,
native-source, and asset follow-ups above.

## Minagi 0.1 Developer Preview for x86-64 QEMU

Package `minagi-0.1-developer-preview-x86_64-712d904b` uses build source
[`712d904b12cf95da424331487779d1fa15979eea`](https://github.com/Roy-To/NagiOS/commit/712d904b12cf95da424331487779d1fa15979eea).
Look under `v0.1.0` on [GitHub Releases](https://github.com/Roy-To/NagiOS/releases)
for the boot files, kernel source, configuration and `SHA256SUMS`.
The source archives GitHub generates from this repository do not contain
the Linux source archive.

### Linux 6.18.65

The x86-64 kernel uses the [upstream source archive](https://cdn.kernel.org/pub/linux/kernel/v6.x/linux-6.18.65.tar.xz)
with no downstream patches. The release specifies the following files
alongside `kernel.json`. For upstream terms, see `COPYING` and
`LICENSES/` in the Linux source. See the [kernel build inputs](tools/linux-boot/kernel-pins/linux-6.18.65/manifest.json)
and [configuration](tools/linux-boot/kernel-pins/linux-6.18.65/x86_64.config)
for the repository records.

| File | Contents | SHA-256 |
| --- | --- | --- |
| `linux-6.18.65.tar.xz` | Unmodified Linux source | `c92606f956f09dc50b5a0e2af9e86763fce27ada1647de97f8d1ac8cfc95801d` |
| `linux-6.18.65.config` | Kernel build configuration | `7f91cc433a619aeb90ad3314f1cd7be5a29c3c6ba7e4dd21022f9e944cc5ef12` |
| `kernel.bzImage` | Bootable kernel | `e060d113779af47b1a03b3ac5a82d3faf654ecee9b36d1bd62233a348cacb55e` |

### Host and guest components

The direct Linux boot command in `BOOT.md` uses host QEMU. The package
includes no QEMU, OVMF or other firmware. The OVMF entries in
[`nagi.toml`](nagi.toml) describe the development environment.

| Area | Evidence | Remaining checks |
| --- | --- | --- |
| Application and native dependencies | [`third_party/sources.lock`](third_party/sources.lock) currently pins smoltcp 0.12.0 with declared `0BSD` metadata and whisper.cpp with declared `MIT` metadata. The broader Cargo lockfile inventory above includes development and target-specific packages and is not an image BOM. | Neither source pin proves that the component is linked into the scope B image. Derive the exact target dependency graph and native inputs from the fixed release build, then verify required license and notice files. |
| Fonts | [`third_party/fonts.lock`](third_party/fonts.lock) describes Noto fonts and OFL-1.1 texts for a Servo-enabled init image. Servo browsing is outside the confirmed 0.1 scope B. | Do not count these fonts as scope B payload unless the final image manifest or extracted image proves their inclusion. If included, preserve the exact font files and OFL texts. |
| Noto-derived embedded glyph data | `user/nagi-init/src/font_japanese_generated.rs` is generated by `tools/fonts/generate_native_bitmap_font.swift` from Noto Sans JP Regular pinned in [`third_party/fonts.lock`](third_party/fonts.lock), revision `f8d157532fbfaeda587e826d4cd5b21a49186f7c`, source SHA-256 `dff723ba59d57d136764a04b9b2d03205544f7cd785a711442d6d2d085ac5073`; the generated table is linked from `user/nagi-init/src/font.rs` for Japanese UI catalogs and Calendar date/time examples. | Source font license: SIL Open Font License 1.1 ([pinned upstream license](https://github.com/notofonts/noto-cjk/blob/f8d157532fbfaeda587e826d4cd5b21a49186f7c/Sans/LICENSE)). This table is generated bitmap data, not the original OTF; verify final release artifact contents and included notices against the build manifest. |
| Other embedded glyph data | `user/nagi-init/src/font.rs` retains the separate `NAGI_FONT_GLYPHS` table; [`LICENSE_SCOPE.md`](LICENSE_SCOPE.md) excludes this file from the new Nagi source grant. | The separate table's provenance and applicable terms remain unresolved; do not infer them from the Noto attribution. |

The existing source-pin and Cargo metadata tables remain useful review inputs,
but they must not be read as a complete scope B binary notice. Before a release,
replace the unknowns above with artifact-backed component names, versions or
revisions, hashes, applicable license texts, and source/attribution locations.
The MPL-2.0 source grant is defined by [`LICENSE_SCOPE.md`](LICENSE_SCOPE.md);
it does not relicense Linux, firmware, or other third-party components. This
notice grants no additional rights and does not certify a complete image for
redistribution.
