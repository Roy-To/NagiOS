# Minagi 0.2 reference environments and known limitations

This document records the development evidence and the checks a release
candidate still needs for M29.03 and M29.07. See the
[0.2 acceptance audit](ACCEPTANCE_AUDIT_20261223.md)
and the [contract version inventory](PACKAGE_SDK_CONTRACT_VERSIONS.md).

## Reference environments

| Environment | Configuration and evidence |
| --- | --- |
| 0.2 virtual reference target | [0.2 specification §5](../Nagi_OS_0.2_Codex_Implementation_Spec.md#5-official-02-execution-target) defines QEMU x86-64, q35, UEFI/OVMF, four virtual CPUs, 8 GB reference memory, and VirtIO devices with keyboard and pointer input. |
| Development guest run | [Run 52124873114](https://github.com/Roy-To/NagiOS/actions/runs/52124873114), attempt 1, source `d219909f830bf3f0800a712d0411df219bc4b46a`, used the [pinned candidate workflow](../../.github/workflows/qemu-pinned-candidate.yml) and [development guest runner](../../tools/linux-boot/run_main_image_flow.py). Its direct kernel boot uses q35/TCG, four virtual CPUs, 8 GiB, separate VirtIO System and Data disks, VGA, and networking disabled. The run passed 60 checks for opening, operating, and leaving Home, Notes, Files, Calendar, and Settings with English and Japanese display and keyboard and pointer input. The receipt records `release_accepted=false`. |
| 0.1.1 release smoke | [Run 50929675836](https://github.com/Roy-To/NagiOS/actions/runs/50929675836) booted the pinned x86-64 Minagi 0.1.1 release to first-owner registration under TCG on both x64 and arm64 hosts. The guest architecture was x86-64 in both jobs. Native ARM64 guest support and the 0.2 cross-configuration checks remain open. |
| First physical reference | [DEC-102](../product-decisions/DEC-102-hardware-support-staged-multidevice-linux-drivers.md) calls for one x86-64 UEFI mini-PC. The exact model, firmware, storage, GPU/display, Ethernet, USB/input, and audio configuration require selection and target evidence. |
| Other devices | The hardware plan places generic ARM64 on QEMU `aarch64/virt` ahead of a board-specific port. Physical hardware support requires a recorded model, exact image and configuration, and results for the advertised capabilities. |

The guest result covers the devices and operations the run exercised. UEFI
installation, audio, networking, GPU acceleration, suspend, and physical device
support each require their own evidence when claimed.

## Known limits of the development evidence

| Area | Scope and remaining evidence |
| --- | --- |
| Audio | Audio features and the M28.03 continuity measurement are outside the 0.2 scope ([DEC-133](../product-decisions/DEC-133-audio-0.2-scope.md)). |
| Users | Minagi 0.2 has one user and no way to create a second user ([DEC-134](../product-decisions/DEC-134-0.2-single-user-and-built-in-apps.md)). Data isolation between different users is checked only in development boots, not in the release boot image. Host tests continue alongside as development checks. |
| External apps | Installing, updating and removing external apps moves to 0.3 ([DEC-134](../product-decisions/DEC-134-0.2-single-user-and-built-in-apps.md)). The 0.2 product has only built-in apps, which are updated together with the OS. M21.02 and M21.03 are outside the 0.2 scope, and the SDK tests continue as development checks. |
| External SDK apps | The [pinned Linux development run](https://github.com/Roy-To/NagiOS/actions/runs/52789269248) tied the signed sample and installed generation to the supervised child launch and checked undeclared-grant rejection and child retirement. The [Ubuntu Host run](https://github.com/Roy-To/NagiOS/actions/runs/52797226231) verified fresh one-time consent across launches and a new request after dismissal. These remain development checks: the 0.2 product has no path to install external apps, so showing a declared grant through the product consent and IPC path is outside the 0.2 scope ([DEC-134](../product-decisions/DEC-134-0.2-single-user-and-built-in-apps.md)). Product intent delivery is unsupported in 0.2 because XAPP v1 carries no intent declarations. |
| SDK manifest fields | Signed XAPP v1 carries the application ID, one display name, version, entry point, surface declarations, and grants. SDK fields outside that projection are unsupported in the 0.2 product path. These include localized display names, SDK and schema versions, icons, resources, intents, background service declarations, state compatibility, and capability metadata beyond the grant identifiers. The SDK and Host tools can still validate the full SDK manifest. |
| Service lifecycle | The reference gate needs start, readiness, stop, and crash observations for an identified Linux service, plus proof that repeated crashes exhaust the configured restart budget. The [host lifecycle tests](../../tools/linux-boot/test_service_lifecycle_log.py) check the logging and budget contracts. |
| Notifications and jobs | The [development notification reboot](https://github.com/Roy-To/NagiOS/actions/runs/52407300282) exercised publish, query, mark read, and dismissal. The same owner read back the read state after reboot, then dismissed the notification and saved that state. The [Home notification run](https://github.com/Roy-To/NagiOS/actions/runs/52415548372) checked English and Japanese display with keyboard and pointer input. Release acceptance is still pending. The background runtime still needs a managed app and a registered worker to run through the supervisor under the same live session. |
| Updates and recovery | The package installer has host evidence for interrupted install, update, and inventory recovery. The [development Login run](https://github.com/Roy-To/NagiOS/actions/runs/52429194998) matched the signed installed Login generation and executable to inventory after recovery and a same-Data reboot. The authorized System A/B transition, which also updates the built-in apps, still needs target evidence. External app updates are outside the 0.2 scope ([DEC-134](../product-decisions/DEC-134-0.2-single-user-and-built-in-apps.md)). |
| Built-in apps | The development guest run covers the listed applications and input paths. Cross-app object references, service restart and recovery, and restrictions inside individual apps are tracked separately in the acceptance audit. English and Japanese display are distinct from Japanese IME input. |
| Release verification | The release gate requires a fixed candidate and artifact fingerprints, the [security disposition evidence](SECURITY_AUTHORITY_DISPOSITIONS.md), and the release acceptance run. |

## Hardware boundary checks

- Record the immutable source, image digests, firmware or boot mode, virtual
  device set or physical model, and enabled drivers with every acceptance run.
  Carry the guest results forward only when the fixed candidate and exercised
  capability set justify doing so.
- For comparable keyboard/pointer and storage operations, compare the same
  typed application IDs, actions, session binding, and owner-scoped readback
  across reference configurations. Device details belong in the platform
  adapters and diagnostics; higher services consume the declared device or
  surface capabilities described in the
  [unified device model](../architecture/unified-device-application-model.md).
- When a device or feature is unavailable, check that its operation returns a
  defined unavailable result and that unrelated app, session, and data behavior
  stays usable. Pair this with the
  [public SDK boundary check](../../tests/test_public_contract.py).
  A second configuration and the fixed release evidence are still required
  for the cross-configuration result.
