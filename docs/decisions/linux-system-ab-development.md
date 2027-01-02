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
For the first development stage, retain A's signed built-in XAPPs and
boot Identity tuple (ELF, signed package, signed catalog). Build B's PID 1
and System bundle from its fixed checkout with those inputs. The two
sources must declare the same built-in application manifests. After
verifying each bundle, compare the XAPPs and Identity tuple read from
System and initramfs. The build tool verifies the signed Identity package
against the catalog in both checkouts. A changed built-in manifest
requires a separate package update contract.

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
readiness marker. The first B boot reaches the marker, but confirmation
is deliberately withheld. The runner then observes A, retries B
explicitly and observes confirmed B on the next boot. A guest startup
failure, an unexplained QEMU exit or a timeout stops the run. The
sanitized result records the selected System receipt digest, trial
status and outcome per boot, the common Data filesystem UUID, and the
digest of a host-created synthetic witness read after each subsequent
boot. A whole-disk hash would also capture expected filesystem writes.

The first stage assesses System switching, rollback and Data retention.
Pass and failure receipts record that scope and all three shared Identity
digests. Even a successful run does not complete M15.04 or M15.06.
Profile root, persisted object ID, revision and contents across rollback
still require a separate guest application operation and readback.

## Second-stage design to verify on Host

A real Identity update needs B's signed package and a strictly newer
catalog generation. The Update Service should stage the verified B
inputs under the exact trial selection. C3 should admit B using its
normal new-generation transition and keep the pending recovery scope
separate from A's confirmed scope, within the existing owner. The
confirmed scope remains readable until the boot attempt has published
matching readiness and boot control has durably confirmed B. A fallback
selects the preserved A scope by its confirmed bundle identity. It does
not ask the B scope to accept a lower catalog generation. A retry binds
the pending B inputs to the new attempt, and stale or mismatched readiness
cannot confirm them.

Use the existing durable boot selection as the authority for whether
the boot is confirmed or a trial. For the Identity journal, the boot
path must supply the verified System identity and boot attempt together
with the signed catalog and package. No journal found by scanning Data
can choose the active Identity. Once B's readiness matches that same
System and attempt, boot control may confirm B only after its recovery
journal can be reopened. On restart, selection of a confirmed B must
resolve to that journal. An interruption before the confirmation record
selects A's existing journal, including when B has already recorded its
first successful launch. Keep A's recovery state until the normal
rollback policy allows retirement. Explicit retries get a fresh attempt
and cannot consume an earlier attempt's readiness.

A scoped Host comparison used the existing C3 journal logic with
synthetic catalog generations and real file reopen. On one journal,
admitting generation 3 caused generation 2 to be rejected before the
launch effect. When generation 3 used an isolated trial journal, the
original generation 2 scope reopened and launched through its original
journal. At the same generation, an ELF change or signed-package digest
change still failed before launch. The fixture used a macOS adapter for
platform I/O and boot IDs. It exercised journal behavior without wiring
boot control or accepting signed update media.

The development selector retains B's successful trial attempt in the
same atomic record as its confirmation. Later boots carry that value
for journal lookup and have no active trial attempt. Keep the preceding
A and pending B journals after an uncertain directory sync. Reopen the
selection through its lock before deciding which journal is authoritative.
Existing two-field development records remain readable. Older runner
versions reject the extended record, so do not reopen a new run's state
with the old runner. This record is outside the guest Data filesystem.

For the development integration, use a per-launch initramfs overlay as
the transport from the trusted boot runner to the development PID 1.
Build it while the selection lock is held, from the verified bundle and
the durable selection. The runner must keep the staged bundle immutable
and supply a single descriptor at a fixed path in the overlay. Derive the
guest lookup from the descriptor's System image digest and attempt. The
guest compares the digest to its verified System mount before requesting
the journal from the existing Data owner. The owner uses the verified
Data UUID and retains its existing directory and first-provision checks.
The release kernel has no fw_cfg sysfs interface, and the development
test does not rely on a kernel command line or guest-writable Data for
authority over journal selection. This is a development transport, with
the host boot runner in the trust boundary.

For readiness, distinguish a boot's active trial attempt from the
journal attempt retained across confirmed boots. A trial confirmation
requires the current attempt and a receipt that the same journal opened
again under the verified System and Data scopes. The circuit that
reports ordinary registration or Desktop readiness is sufficient only
for the first stage. On a subsequent boot of confirmed B, an unavailable
journal fails startup under the existing journal policy. An absent
receipt from trial B leaves the durable confirmation pointing at A. A
retry uses a different journal attempt and can never consume readiness
from the previous boot.

C1's durable recovery state must use the same attempt scope as C3. The
development runner stops A without a guest shutdown, so C1's durable
runtime operation can remain active. A new C3 trial journal has no
terminal evidence for that operation. Reusing the shared C1 snapshot
store in that trial therefore blocks a new recovery intent. Keep the
development C1 snapshot store beneath its paired C3 attempt root. The
trial may initialize that store, while confirmed B must reopen an
existing store with a recovery record. Account verification still uses
the signed Data path. This synthetic trial does not migrate product
Identity snapshots between attempts.

The readback that B prints must follow C1 recovery, and recovery appends
its own Live rows to the C3 journal. The check used before recovery
accepts only the launch row, so it rejects every successfully recovered B.
Compare the latest row with the exact receipt that recovery returned
instead: same boot, scope, child, launch, C1 operation, journal operation
and revision. Keep the check before recovery unchanged.

The implementation still needs the guest handoff and fault tests for
interruption immediately before and after confirmation, stale attempt
receipts, a missing or unreadable B journal, and reopening the confirmed
B journal on subsequent boots. Verify these with the existing signed
admission path and actual Linux Data before using this design to satisfy
M15.04 or M15.06.

The development run uses test keys and synthetic Data. Product boot
control, signed distribution, hardware recovery and compatibility
policy for Data migrations remain open under DEC-100.
