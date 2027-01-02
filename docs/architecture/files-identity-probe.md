# Files identity probe: one boot for the caller, Profile and crash boundary

Status: the caller and Profile part passed on a development guest (run
53283611004, source `6b3129e4`, 15 checks). **No guest has run the crash part
yet.** A pass is development evidence, not 0.2 acceptance.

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

The channel must end in step 4 without an answer. Only then does the client end
its window, and only then can the runner open Files again. A record of the next
launch is therefore evidence that the channel ended.

The next three launches crash one after another. Each creates
`idprobe-crash-N` and aborts two seconds later. Once PID 1 has reported the
crash, the runner presses nothing for 15 seconds. An app launch in that time
fails the run. An eighth launch creates `idprobe-finished` and stays open.

PID 1 writes `nagi-init: release app launch=N start` before each attempt to
launch a desktop app, and
`nagi-init: release app launch=N exit=stopped|crashed|killed|exit_unknown` once
it has reaped it. The lines name no app. `killed` is SIGKILL, which PID 1 also
uses to end an app, so it is not counted as a crash. The judge needs eight
starts with consecutive numbers and the exits of the first seven, the last three
`crashed`.

The kernel writes to the same serial console and can cut a PID 1 line in two.
PID 1 writes each line with its end in one call, so only the kernel can write
inside it. The judge removes the kernel's lines, which start with the time, and
joins the rest. If a launch, exit or lifecycle record appears that was not whole
before, it had been cut, and the run fails however often it was cut. A line that
holds part of a record, or has other text joined to it, also fails the run. A
damaged line therefore fails a run that had no relaunch and no Identity exit.
Output that the serial port lost is not detected this way.

Identity must have logged `starting` and `ready` once, and no other state.

The quiet time is all that is observed. A relaunch that comes later, just as the
runner presses the key, cannot be told from the launch that the key asks for.

An ended channel does not say why it ended. Three things narrow it down: step 3
was answered on the same channel just before, no item from the forged request
exists on Data, and the serial log must show one kernel start and no kernel
panic or Rust panic in PID 1. They do not exclude that the Files owner thread
returned for another reason at that moment, because PID 1 does not log why it
ends a channel. So the receipt says "channel ended without an answer", not
"rejected". That PID 1's decoder refuses the field is shown by the Host tests
of the same wire code.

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
| M08.07 | A request that names a caller or Session gets no answer and has no effect on the Files channel | The same check for Notes, Calendar, Settings and Home |
| M10.04 | A request body that names another caller is not carried out on the Files channel | Other channels and the common IPC |
| M08.01 | A Files process cannot name a location outside its own Profile's root | Reading with a second Profile present: the product creates only one |
| M10.06 | Real service calls from an installed app, accepted and refused | Services other than Files |
| M13.01 | An app crash is told apart from a normal stop in the record of the same launch | The stop and crash of a system service |
| M13.02 | An app that crashes three times in a row is not started again in the 15 seconds after each crash, and opens when the user asks | A service that PID 1 restarts: the product has none, so the restart budget stays test-only |
| M28.07 | Identity and the Files storage keep working after three app crashes | A crash and restart of a system service |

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
| M13.01 (services) | Start and ready are already confirmed on the guest. Nothing in the product makes Identity stop or crash on request |
| M13.02 (services) | PID 1 restarts nothing: it stops safely when Login or Identity ends, and only the user opens an app. The restart budget is to be connected with the first service that may restart by itself |
| M13.03 | An app cannot make a service that others depend on fail |
| M13.06 | PID 1 and the apps do not use the job scheduler yet, so there is no product entry that queues or resumes a job |

Closing these needs product work or a test point in PID 1. Neither is added
here, because the boot must not add authority for the test.
