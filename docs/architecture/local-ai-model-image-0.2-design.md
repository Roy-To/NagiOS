# Local AI read-only model image

Status: 4-4 design and synthetic Host prototype. The approved delivery direction
is a separate read-only image. The production descriptor encoding, signer
binding, and installation transaction are review inputs.

## Image and authenticated descriptor

Reuse the Linux System tooling for an ext4 data region and appended dm-verity
tree. The model image has its own image type and descriptor. It contains the
pinned model plus a baseline x86-64 executable and an AVX2 executable. System
and Data remain independent. The model mount is read-only and nodev/nosuid;
only the dedicated launch owner can open an executable for the isolated AI
child. No tool in this change mounts an image or installs executable code.

| Descriptor fields | Consumer checks |
|---|---|
| Image type, schema version, generation, and architecture | Require a recognized type/version and the approved generation and host architecture. |
| System compatibility range and runtime ABI | Compare with the running System and the model protocol before selecting a runtime. |
| Exact data/image length, block geometry, algorithm, salt, root digest, and image digest | Authenticate the complete descriptor under the release-signing policy before use. Check image length and geometry, then read through verity. |
| Model ID, model revision and hash, length, and license/terms reference | Bind them to the selected generation and verify consent under the existing policy. |
| Both executable profiles, paths, hashes, lengths, CPU/OS requirements, and launch ABI | Open regular files beneath the verified mount, check the selected executable and its ABI, and keep the opened handle through launch. Select AVX2 only if its full instruction set and OS state support are available. |

Use the existing release signing implementation and role policy. Bind the image
type and all descriptor fields in one authenticated statement. The installer
must authenticate it against the established trust root before making it
eligible for activation. This prototype accepts only a directly supplied
fixture descriptor digest and never signs or creates a trust anchor.

## Replacement and absence

Stage a new image and its descriptor together under a new generation. Verify
the staged pair before an atomic transition by the existing installation owner.
The same trusted installation transaction records the resume state and selected
generation; a partially installed pair never becomes active. Evaluate rollback
according to release policy, and keep a prior verified generation until active
leases have drained and the update is confirmed. An already running child keeps
its original verified image lease. New launches resolve a single active
generation; they never mix an executable with a model from another generation.

Absence, unsupported version, failed verification, and resource denial make
local AI unavailable. Boot, login, and ordinary app operations remain independent
of the model image. The prototype tests missing image rejection, not OS boot.

## Prototype

`tools/linux-boot/local_ai_model_image_fixture.py` uses existing ext4 and
verity helper code with e2fsprogs. It creates a real ext4 image from three
inert fixtures, emits an unsigned descriptor and prints its digest. The verify
command takes the digest and expected generation, checks the image/tree and
reads all three fixed payloads from the same private image snapshot via
read-only debugfs commands. The optional `select-runtime` command runs those
checks before returning the generation, descriptor digest, selected profile
and the two payload digests. Its supplied CPU flags are synthetic test input.
An incomplete next image yields no selection and leaves the previous fixture
intact. This exercises reopen and selection across fixture generations
without implementing a product installation transaction. The
fixture JSON is intentionally segregated from the production signer and mount
path. Run it in a private development directory with stable inputs.

```sh
pin=$(python3 -B tools/linux-boot/local_ai_model_image_fixture.py create output --generation 1)
python3 -B tools/linux-boot/local_ai_model_image_fixture.py verify output \
  --descriptor-sha256 "$pin" --generation 1
python3 -B tools/linux-boot/tests/test_local_ai_model_image_fixture.py
```

Acceptance before integration requires a fixed signed descriptor and real
product testing of verified boot, image absence, invalid and staged
generations, a running old lease across an update, and the no-model path.
