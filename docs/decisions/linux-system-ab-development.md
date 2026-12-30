# Linux System A/B development path

Status: proposed for M15.04 and M15.06

[DEC-100](../product-decisions/DEC-100-system-update-linux-nagi-coordinated-ab.md)
assigns verification, staging, health confirmation and rollback to the Nagi
Update Service. [The current Linux boot path](../architecture/boot-trust-and-system-updates.md)
already authenticates System metadata and the separate Data selection, with
one read-only System image and one writable Data image. Keep that guest
interface for both slots.

## Development decision

Use two separate System bundles on the Linux host and the same Data disk
for every boot. The development runner acts as boot control. It selects
the whole bundle for a slot, including the kernel and initramfs associated
with that slot's signed System metadata. Use a local, per-test trust
anchor and a fixed candidate receipt. Build both slot bundles with the
same per-test trust anchor and the same signed Data selection. The
standalone development builder normally generates a fresh key and Data
UUID on each invocation, so two independent builds are insufficient for
this fixture. The host verifies the candidate's identity, metadata and
image before copying it, and verifies the staged copy before recording a
trial. The guest still uses the existing signed System and Data inputs
for its normal mount checks. The existing Linux bootstrap reopens the
installed package inventory from Data and requires byte-identical
copies of the built-in XAPPs on System. Build and verify slot A first.
For B, retain the signed XAPPs read from A's verified System and build B's
own PID 1 and Identity service from its fixed checkout. The two sources
must declare the same built-in application manifests. The preflight
compares the XAPPs directly after verifying both System images. A changed
built-in manifest requires a separate package update contract.

The confirmed bundle stays read-only. The runner stages a candidate under
a new private directory, flushes its files and directory, and then uses
an atomic replacement and directory sync to record a pending trial. A
single runner holds the update state lock. On reopen it trusts the
durable selection record, never an unreferenced staging directory.
Before starting a trial, it durably records the attempt against that
candidate. Only the readiness receipt from that boot, tied to the
candidate and attempt, can promote it. A failed, interrupted, or
unconfirmed trial selects the previously confirmed bundle at the next
boot. Another attempt requires an explicit apply operation. Boot
selection and Data writes stay independent.

## Evidence

Host checks cover rejection before staging, interruption before the
pending record is durable, stale health evidence, and reopen after a
failed trial. The five-boot runner reaches the existing Linux registration or Desktop
readiness marker. The first B boot remains unconfirmed whether readiness
is deliberately withheld or the guest reports a startup failure. The runner
then observes A, retries B explicitly and observes confirmed B on the
next boot. An unexplained QEMU exit or a timeout stops the run. The
sanitized result records the selected System receipt digest, trial
status and outcome per boot, the common Data filesystem UUID, and the
digest of a host-created synthetic witness read after each subsequent
boot. A whole-disk hash would also capture expected filesystem writes.

Profile root, persisted object ID, revision and contents across rollback
still require a separate guest application operation and readback.

The development run uses test keys and synthetic Data. Product boot
control, signed distribution, hardware recovery and compatibility
policy for Data migrations remain open under DEC-100.
