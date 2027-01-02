# Architecture

Nagi runs a Nagi-owned userland on the Linux kernel
([DEC-042](../product-decisions/DEC-042-linux-kernel-transition.md),
[DEC-043](../product-decisions/DEC-043-nagi-userland-independent-os.md)).
The former own kernel is frozen and is no longer developed
([DEC-123](../product-decisions/DEC-123-kernel-unification-and-linux-0.1.md)).
An existing Linux distribution is not the product base.

PID 1 is `nagi-init`
([`user/nagi-init`](../../user/nagi-init)). Linux provides processes,
memory, scheduling, device drivers and filesystems. Nagi owns the boot
trust checks, the Identity and Session services, permission and sandbox
policy, the service transport, the desktop and the first-party apps, all in
user space ([DEC-083](../product-decisions/DEC-083-nagi-identity-linux-credentials-binding.md),
[DEC-084](../product-decisions/DEC-084-nagi-permission-linux-sandbox-enforcement.md),
[DEC-085](../product-decisions/DEC-085-linux-transport-nagi-service-broker.md)).
Files, windows, packages and AI are Nagi user-space services, not kernel
features. AI stays unprivileged and goes through typed Public Actions and
deterministic policy.

The 0.1 baseline specification is
`docs/Nagi_OS_0.1_Codex_Implementation_Spec.md`. It was written for the own
kernel. Where it differs from the Linux direction, the decisions above
apply. How the older specifications map onto Linux is summarized in the
[kernel transition alignment](../product-decisions/KERNEL-TRANSITION-ALIGNMENT-2026-11-13.md)
and the [0.2 Linux migration addendum](../Nagi_OS_0.2_Linux_Migration_Addendum.md).

The post-M13 unified device/application model is summarized in
`docs/architecture/unified-device-application-model.md` and decided by
`docs/decisions/0014-unified-device-application-model.md`. A desktop Window is
a Presentation Surface primitive; it is not the universal application root.

The common language rules are defined in
`docs/architecture/language-architecture.md` and decided by
`docs/decisions/0015-language-architecture.md`. English is the canonical
internal language; `en-US` and `ja-JP` are equal first-class Nagi 0.1 user
languages.

The shared first-party UI tokens, components, interaction contracts, and
renderer integration boundary are defined in
[`ui-design-system.md`](ui-design-system.md).

The common AI provider rules are defined in
[`decision-and-generative-ai-architecture.md`](decision-and-generative-ai-architecture.md)
and decided by
[`ADR-0018`](../decisions/0018-decision-and-generative-model-architecture.md).
Nagi
routes by typed capability and role across deterministic, decision, and
generative lanes; specialized Decision Providers remain optional. The 0.1
baseline names a local `llama.cpp` / GGUF path as the Generative LLM
runtime, but the Linux 0.1 release includes no local AI
([DEC-123](../product-decisions/DEC-123-kernel-unification-and-linux-0.1.md),
[0.1 release notes](../releases/linux-0.1-preview.en.md)).

The user-space Model Manager and local Store metadata contracts are documented
in [`model-runtime-and-store-contract.md`](model-runtime-and-store-contract.md).

How the Linux release boots, which signed inputs PID 1 verifies before
starting services, and where system updates stand are described in
[`boot-trust-and-system-updates.md`](boot-trust-and-system-updates.md).

Which features the release PID 1 includes, and what the others still need, is
recorded in
[`release-image-composition-0.2.md`](release-image-composition-0.2.md) (Japanese).

The owner account, sign-in, and the OS-owned consent dialog that turns an
application's signed grant requests into user decisions are described in
[`accounts-and-consent.md`](accounts-and-consent.md).

How PID 1 receives and launches the Identity system service is described
in
[`linux-identity-system-service-launch-contract.md`](linux-identity-system-service-launch-contract.md).
