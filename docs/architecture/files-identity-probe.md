# Files identity probe: one boot for the caller and Profile boundary

Status: the image mode, client, runner and Host tests exist. **No guest has run
them yet.** A pass is development evidence, not 0.2 acceptance.

## What it does

`build_main_image.py --files-identity-probe` builds the base development image
with a throwaway key and replaces one executable: the Files ELF. The package
ID, manifest, grants, sandbox, launcher and PID 1 are those of the same source
without the mode. Nothing gains a permission, and PID 1 has no test code for it.

The client (`apps/nagi-files/dev/identity_probe.rs`) uses the owner channel that
PID 1 gives every Files process. In each of four launches it:

1. creates a folder (the accepted control);
2. sends nine requests that must be refused: three listings outside the Files
   root, two creations outside it, a move out of it, a rename with another
   object ID, a permanent delete of an unknown item, and a Home selection that
   was not handed over;
3. renames the folder with its real ID. The new name holds which of the nine
   were refused;
4. sends the accepted create again with one more field that names the caller:
   `app_id`, `user`, `profile` or `session`, one per launch.

PID 1 must close the channel in step 4. Only then does the client end its
window, and only then can the runner open Files again. A record of the next
launch is therefore evidence that the channel was closed. A fifth launch
creates `idprobe-finished`.

`run_files_identity_probe.py` boots once, stops QEMU, and judges the names on
the stopped Data image. The receipt has the source commit, bundle digests, the
installed Files package and one result per check. Other runners refuse this
bundle.

```text
python3 tools/linux-boot/build_main_image.py REPO RELEASE_ASSETS WORK BUNDLE --files-identity-probe
python3 tools/linux-boot/run_files_identity_probe.py BUNDLE RECEIPT.json --source COMMIT \
  --public-key WORK/test-public.raw --receipt-tool INSTALLED_PACKAGE_RECEIPT
```

`INSTALLED_PACKAGE_RECEIPT` is the same example binary that the SDK sample
check uses.

## What a pass shows

| Item | Shown by this boot | Still open |
|---|---|---|
| M08.07 | The Files service takes the caller and Session from the channel PID 1 opened, not from the request | The same check for Notes, Calendar, Settings and Home |
| M10.04 | A request body cannot name another caller on the Files channel | Other channels and the common IPC |
| M08.01 | A Files process cannot name a location outside its own Profile's root | Reading with a second Profile present: the product creates only one |
| M10.06 | Real service calls from an installed app, accepted and refused | Services other than Files |

The client reports the refusals itself. The judge checks the outcomes that Data
can show independently: no folder from a forged or outside request exists.

## Left out of this boot, with the reason

| Item | Reason |
|---|---|
| M08.02 | An app is ended with its Session, so no client is left to send a request with the expired one. Needs a test point inside PID 1 |
| M08.04 | Apps have no operation that passes a right on. There is no product request to send |
| M08.06 | The base image starts no AI or background job that holds a caller identity |
| M10.01 | Apps get fixed channels at launch. There is no public discovery call for them to use |
| M11.02, M11.03 | The Settings request names no scope or Profile, and the Files client has no Settings channel. A Settings client would be a separate probe of the saved content |
| M13.01 | Start and ready are already confirmed on the guest. Nothing in the product makes Identity stop or crash on request |
| M13.02 | Only tests use the Linux restart budget; product supervision is not connected to it. Needs the implementation first |
| M13.03 | An app cannot make a service that others depend on fail |
| M13.06 | PID 1 and the apps do not use the job scheduler yet, so there is no product entry that queues or resumes a job |

Closing these needs product work or a test point in PID 1. Neither is added
here, because the boot must not add authority for the test.
