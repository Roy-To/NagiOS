"""Record the identity and outcome of one pinned development guest run."""
import argparse
import json
from pathlib import Path
import re

from main_image_evidence import (
    BUNDLE_FILES, INPUT_ROUTES, evidence, input_acceptance_preflight, require_boot_media, require_fixed_guest_identity,
    require_guest_check,
    require_identity_lifecycle_report, require_input_acceptance, require_paired_boot_media,
    require_profile_settings,
)

from package_inventory_observation import SDK_SAMPLE_PACKAGE, require_inventory_readback

ARTIFACTS = {*BUNDLE_FILES, "init"}
OUTCOMES = ("success", "failed")
COMMIT_ID = re.compile("[0-9a-f]{40}")
HOME_SEARCH_SCENARIOS = {"search": "home-search-setup", "control": "home-search-control"}


def read(path):
    return json.loads(path.read_text())


def write(path, value):
    with path.open("x", encoding="utf-8") as stream:
        json.dump(value, stream, indent=2, sort_keys=True)
        stream.write("\n")


def begin(directory, candidate, workflow, run, attempt):
    if any(not COMMIT_ID.fullmatch(sha) for sha in (candidate, workflow)):
        raise ValueError("expected full Git commit IDs")
    if run < 1 or attempt < 1:
        raise ValueError("expected a positive run ID and attempt")
    receipt = {"source": candidate, "workflow_source": workflow,
               "run_id": run, "run_attempt": attempt, "state": "started"}
    write(directory / "started.json", receipt)
    return receipt


def package_digests(observation):
    return {field: observation[field] for field in ("signed_package_sha256", "executable_sha256")}


def complete(directory, run, attempt, outcome, build, flows, pins, *,
             include_home=False, package_inventory=False, bootstrap_recovery=False,
             profile_settings=False, notification_reboot=False, home_notification_display=False,
             home_focus_cycle=False, home_focus_locale=None,
             package_bootstrap_interrupt=False,
             home_registry_open=False, terminal_input=False, sdk_sample=False, home_search=None,
             notification_dismissal_reboot=False, activity_reboot_only=False, pointer_sign_out=False,
             files_identity_probe=False):
    if files_identity_probe and (home_search is not None or any((
            pointer_sign_out, activity_reboot_only, include_home, package_inventory, bootstrap_recovery,
            profile_settings, notification_reboot, home_notification_display, home_focus_cycle,
            home_focus_locale, package_bootstrap_interrupt, home_registry_open, terminal_input, sdk_sample,
            notification_dismissal_reboot,
    ))):
        raise ValueError("Files identity probe requires its dedicated development run")
    if pointer_sign_out and (home_search is not None or any((
            activity_reboot_only, include_home, package_inventory, bootstrap_recovery, profile_settings,
            notification_reboot, home_notification_display, home_focus_cycle, home_focus_locale,
            package_bootstrap_interrupt, home_registry_open, terminal_input, sdk_sample,
            notification_dismissal_reboot,
    ))):
        raise ValueError("pointer Sign out requires its dedicated development run")
    if activity_reboot_only and (home_search is not None or any((
            include_home, package_inventory, bootstrap_recovery, profile_settings, notification_reboot,
            home_notification_display, home_focus_cycle, home_focus_locale, package_bootstrap_interrupt,
            home_registry_open, terminal_input, sdk_sample, notification_dismissal_reboot,
    ))):
        raise ValueError("Notes Activity reboot requires its dedicated development run")
    if home_focus_cycle and not home_notification_display:
        raise ValueError("Home Focus cycle requires Home notification display")
    locales = {"en", "ja"}
    if home_focus_locale is not None:
        if not home_focus_cycle or home_focus_locale not in locales:
            raise ValueError("Home Focus locale requires the Focus cycle and en or ja")
        if package_inventory or bootstrap_recovery:
            raise ValueError("single-locale Home Focus cannot include package inventory or recovery")
        locales = {home_focus_locale}
    if notification_dismissal_reboot and not notification_reboot:
        raise ValueError("dismissal readback requires the notification reboot mode")
    if home_search is not None and (home_search not in HOME_SEARCH_SCENARIOS or any((
            include_home, package_inventory, bootstrap_recovery, profile_settings, notification_reboot,
            home_notification_display, package_bootstrap_interrupt, home_registry_open, terminal_input, sdk_sample,
    ))):
        raise ValueError("Home search requires its dedicated development run")
    if terminal_input and any((include_home, package_inventory, bootstrap_recovery,
                               profile_settings, notification_reboot, home_notification_display,
                               package_bootstrap_interrupt, home_registry_open, sdk_sample)):
        raise ValueError("Terminal input requires its dedicated development fixture")
    if sdk_sample and any((include_home, package_inventory, bootstrap_recovery, profile_settings,
                           notification_reboot, home_notification_display, package_bootstrap_interrupt,
                           home_registry_open)):
        raise ValueError("SDK sample requires its dedicated development run")
    if home_registry_open and (not include_home or profile_settings or notification_reboot):
        raise ValueError("Home registry launch requires the standard five-app input pair")
    if home_notification_display and (not include_home or not profile_settings or notification_reboot):
        raise ValueError("Home notification display requires the Home and Profile Settings input pair")
    if package_bootstrap_interrupt and any((include_home, package_inventory, bootstrap_recovery,
                                            profile_settings, notification_reboot, home_notification_display)):
        raise ValueError("the package bootstrap interruption receipt requires its dedicated base fixture")
    if notification_reboot and (not include_home or package_inventory or bootstrap_recovery or profile_settings):
        raise ValueError("the notification reboot receipt requires its dedicated Home fixture")
    if profile_settings and not include_home:
        raise ValueError("Profile Settings evidence requires the five-app input pair")
    if bootstrap_recovery and not package_inventory:
        raise ValueError("bootstrap recovery requires package inventory readback")
    if outcome not in OUTCOMES:
        raise ValueError("expected a terminal run outcome")
    start = read(directory / "started.json")
    if (not isinstance(start, dict) or start.get("state") != "started"
            or any(not isinstance(start.get(key), str) or not COMMIT_ID.fullmatch(start[key])
                   for key in ("source", "workflow_source"))
            or any(type(start.get(key)) is not int or start[key] < 1
                   for key in ("run_id", "run_attempt"))):
        raise ValueError("invalid start receipt")
    if (start["run_id"], start["run_attempt"]) != (run, attempt):
        raise ValueError("attempt differs from start receipt")
    verified = (
        build.get("source") == start["source"]
        and set(pins) == ARTIFACTS
        and all(re.fullmatch("[0-9a-f]{64}", value) and build.get(name) == value
                for name, value in pins.items())
    )
    success = outcome == "success"
    if success and home_focus_cycle != (build.get("home_focus_witness") is True):
        raise ValueError("receipt mode does not match the pinned Home Focus witness")
    identity = {"source": start["source"], "artifacts": pins}
    if files_identity_probe:
        receipt = {**start, "state": "completed", "outcome": outcome, "scope": "incomplete",
                   "artifacts": pins if verified else {},
                   "guest_flows": {"files-identity-probe": False}, "release_accepted": False}
        if success:
            from run_files_identity_probe import expected_check_names

            result = flows.get("files-identity-probe")
            expected = {"source", "artifacts", "scope", "passed", "release_accepted", "boot_media",
                        "boot_count", "installed_files", "checks"}
            if (not verified or build.get("files_identity_probe") is not True
                    or set(flows) != {"files-identity-probe"} or not isinstance(result, dict)
                    or set(result) != expected or result["scope"] != "development_files_identity_probe"
                    or result["passed"] is not True or result["release_accepted"] is not False
                    or result["boot_media"] != ["system", "data"]
                    or type(result["boot_count"]) is not int or result["boot_count"] != 1):
                raise ValueError("successful run lacks matching one-boot Files identity evidence")
            require_fixed_guest_identity(result, identity)
            checks = result["checks"]
            installed = result["installed_files"]
            expected_installed = {"version", "generation", "signed_package_sha256", "executable_sha256"}
            if (not isinstance(checks, dict) or set(checks) != expected_check_names()
                    or any(value is not True for value in checks.values())
                    or not isinstance(installed, dict) or set(installed) != expected_installed
                    or not isinstance(installed["version"], str) or not installed["version"]
                    or type(installed["generation"]) is not int
                    or not 1 <= installed["generation"] < (1 << 64) - 1
                    or any(not isinstance(installed[key], str)
                           or not re.fullmatch("[0-9a-f]{64}", installed[key])
                           for key in ("signed_package_sha256", "executable_sha256"))):
                raise ValueError("Files identity evidence differs from the fixed installed package")
            packages = build.get("system_packages")
            if (not isinstance(packages, dict)
                    or packages.get("files.xapp") != package_digests(installed)):
                raise ValueError("Files identity evidence differs from the System build record")
            receipt.update(scope=result["scope"], boot_media=result["boot_media"],
                           guest_flows={"files-identity-probe": True},
                           files_identity_probe={"boot_count": 1, "installed_files": installed,
                                                 "checks": checks})
        write(directory / "completed.json", receipt)
        return receipt
    if pointer_sign_out:
        receipt = {**start, "state": "completed", "outcome": outcome, "scope": "incomplete",
                   "artifacts": pins if verified else {}, "guest_flows": dict.fromkeys(("en", "ja"), False),
                   "release_accepted": False}
        if success:
            from run_main_image_scenarios import pointer_sign_out_public_result

            if not verified or set(flows) != locales:
                raise ValueError("successful run lacks matching pointer Sign out evidence")
            reports = {}
            for locale, result in sorted(flows.items()):
                if not isinstance(result, dict):
                    raise ValueError("successful run lacks matching pointer Sign out evidence")
                public = pointer_sign_out_public_result(start["source"], locale, result)
                if public["passed"] is not True or public != result:
                    raise ValueError("successful run lacks matching pointer Sign out evidence")
                reports[locale] = public
            receipt.update(scope="development_pointer_sign_out", guest_flows=dict.fromkeys(reports, True),
                           pointer_sign_out=reports, boot_count=sum(report["boot_count"] for report in reports.values()))
        write(directory / "completed.json", receipt)
        return receipt
    if home_search is not None:
        receipt = {**start, "state": "completed", "outcome": outcome, "scope": "incomplete",
                   "artifacts": pins if verified else {}, "guest_flows": {"home-search": False},
                   "release_accepted": False}
        if success:
            from run_main_image_scenarios import HOME_PUBLIC_CHECKS

            result = flows.get("home-search")
            scenario = HOME_SEARCH_SCENARIOS[home_search]
            expected = {"scope": "development_guest", "scenario": scenario, "locale": "en",
                        "source": start["source"], "passed": True, "release_accepted": False}
            if home_search == "search":
                expected["after_relogin_media"] = ["system", "data"]
            keys = {*expected, "checks", "home_manifest_sha256", "kernel_sha256"}
            if (not verified or set(flows) != {"home-search"} or not isinstance(result, dict)
                    or set(result) != keys or any(result[key] != value for key, value in expected.items())
                    or result["passed"] is not True or result["release_accepted"] is not False
                    or not isinstance(result["checks"], dict)
                    or set(result["checks"]) != set(HOME_PUBLIC_CHECKS[scenario])
                    or any(value is not True for value in result["checks"].values())
                    or not isinstance(result["home_manifest_sha256"], str)
                    or not re.fullmatch("[0-9a-f]{64}", result["home_manifest_sha256"])
                    or result["home_manifest_sha256"] != build.get("home_manifest_sha256")
                    or result["kernel_sha256"] != pins["kernel.bzImage"]):
                raise ValueError("successful run lacks matching Home search evidence")
            receipt.update(scope="development_home_search", guest_flows={"home-search": True}, home_search=result)
        write(directory / "completed.json", receipt)
        return receipt
    if activity_reboot_only:
        result = flows.get("notes-activity")
        receipt = {**start, "state": "completed", "outcome": outcome, "scope": "incomplete",
                   "artifacts": pins if verified else {}, "guest_flows": {"notes-activity": False},
                   "release_accepted": False}
        if success:
            from run_main_image_scenarios import ACTIVITY_PUBLIC_CHECKS, ACTIVITY_REBOOT_CHECKS

            keys = {"scope", "scenario", "locale", "source", "passed", "release_accepted",
                    "checks", "boot_count", "boot_media", "artifacts"}
            if (not verified or set(flows) != {"notes-activity"} or not isinstance(result, dict)
                    or set(result) != keys or result["scope"] != "development_guest"
                    or result["scenario"] != "notes-activity-reboot" or result["locale"] != "en"
                    or result["passed"] is not True or result["release_accepted"] is not False
                    or type(result["boot_count"]) is not int or result["boot_count"] != 2
                    or not isinstance(result["checks"], dict)
                    or set(result["checks"]) != set(ACTIVITY_PUBLIC_CHECKS + ACTIVITY_REBOOT_CHECKS)
                    or any(value is not True for value in result["checks"].values())):
                raise ValueError("successful run lacks matching Notes Activity reboot evidence")
            require_fixed_guest_identity(result, identity)
            require_boot_media(result["boot_media"])
            receipt.update(scope="development_notes_activity_reboot",
                           guest_flows={"notes-activity": True}, notes_activity=result)
        write(directory / "completed.json", receipt)
        return receipt
    if terminal_input:
        scope = "development_terminal_input"
        result = flows.get("terminal")
        receipt = {**start, "state": "completed", "outcome": outcome,
                   "scope": "incomplete", "artifacts": pins if verified else {},
                   "guest_flows": {"terminal": False}, "release_accepted": False}
        if success:
            expected = {"scope", "passed", "release_accepted", "source", "artifacts", "observations"}
            if (not verified or build.get("terminal_input") is not True
                    or set(flows) != {"terminal"} or not isinstance(result, dict)
                    or set(result) != expected or result["scope"] != scope
                    or result["passed"] is not True or result["release_accepted"] is not False):
                raise ValueError("successful run lacks matching Terminal input evidence")
            require_fixed_guest_identity(result, identity)
            observations = result["observations"]
            if not isinstance(observations, dict) or set(observations) != {"en", "ja"}:
                raise ValueError("expected Terminal input evidence in both locales")
            expected_outputs = {
                "initial_boot": "terminal-ready",
                "same_data_reboot": "terminal-reopened",
            }
            for routes in observations.values():
                if not isinstance(routes, dict) or set(routes) != {"keyboard", "pointer"}:
                    raise ValueError("expected both Terminal input routes")
                for observation in routes.values():
                    if (not isinstance(observation, dict)
                            or set(observation) != {
                                "boot_media", "input_and_reopen", "command_output_frames",
                            }
                            or observation["input_and_reopen"] is not True):
                        raise ValueError("expected Terminal input, same-Data reopen, and output frames")
                    require_boot_media(observation["boot_media"])
                    frames = observation["command_output_frames"]
                    if not isinstance(frames, dict) or set(frames) != set(expected_outputs):
                        raise ValueError("expected command output frames for both Terminal boots")
                    for phase, expected_output in expected_outputs.items():
                        frame = frames[phase]
                        if (not isinstance(frame, dict) or set(frame) != {"output", "sha256"}
                                or frame["output"] != expected_output
                                or not isinstance(frame["sha256"], str)
                                or not re.fullmatch("[0-9a-f]{64}", frame["sha256"])):
                            raise ValueError("Terminal command output frame evidence is invalid")
            receipt.update(scope=scope, guest_flows={"terminal": True}, terminal_input=observations)
        write(directory / "completed.json", receipt)
        return receipt
    if sdk_sample:
        result = flows.get("sdk-sample")
        receipt = {**start, "state": "completed", "outcome": outcome, "scope": "incomplete",
                   "artifacts": pins if verified else {},
                   "guest_flows": {"sdk-sample": False}, "release_accepted": False}
        if success:
            expected = {"source", "artifacts", "scope", "passed", "release_accepted", "boot_media", "sample"}
            if (not verified or build.get("sdk_sample") is not True
                    or set(flows) != {"sdk-sample"} or not isinstance(result, dict)
                    or set(result) != expected or result["scope"] != "development_sdk_sample"
                    or result["passed"] is not True or result["release_accepted"] is not False
                    or result["boot_media"] != ["system", "data"]):
                raise ValueError("successful run lacks matching SDK sample evidence")
            require_fixed_guest_identity(result, identity)
            sample = result["sample"]
            expected_sample = {"version", "generation", "signed_package_sha256", "executable_sha256",
                               "no_undeclared_grant", "retired"}
            if (not isinstance(sample, dict) or set(sample) != expected_sample
                    or not isinstance(sample["version"], str) or not sample["version"]
                    or type(sample["generation"]) is not int or sample["generation"] < 1
                    or any(not isinstance(sample[key], str) or not re.fullmatch("[0-9a-f]{64}", sample[key])
                           for key in ("signed_package_sha256", "executable_sha256"))
                    or sample["executable_sha256"] != build.get("sdk_sample_executable_sha256")
                    or sample["no_undeclared_grant"] is not True or sample["retired"] is not True):
                raise ValueError("SDK sample evidence does not match the installed and retired executable")
            if "system_packages" in build:
                packages = build["system_packages"]
                sample_digests = package_digests(sample)
                if not isinstance(packages, dict) or packages.get(f"{SDK_SAMPLE_PACKAGE}.xapp") != sample_digests:
                    raise ValueError("SDK sample evidence differs from its System build record")
            receipt.update(scope=result["scope"], boot_media=result["boot_media"],
                           guest_flows={"sdk-sample": True}, sdk_sample=sample)
        write(directory / "completed.json", receipt)
        return receipt
    if package_bootstrap_interrupt:
        result = flows.get("package-interrupt")
        receipt = {
            "source": start["source"], "workflow_source": start["workflow_source"],
            "run_id": run, "run_attempt": attempt, "state": "completed", "outcome": outcome,
            "scope": "incomplete", "artifacts": pins if verified else {},
            "guest_flows": {"package-interrupt": False}, "release_accepted": False,
        }
        if success:
            flags = {"index_staged_before_cut", "package_bootstrap_recovered",
                     "same_data_inventory_preserved"}
            if build.get("package_login_witness") is True:
                flags.add("login_used_system_package")
            scope = "development_package_bootstrap_interrupt"
            expected = {"scope", "passed", "release_accepted", "source", "artifacts", "boot_media", *flags}
            if (not verified or build.get("package_bootstrap_interrupt") is not True
                    or set(flows) != {"package-interrupt"} or not isinstance(result, dict)
                    or set(result) != expected or result["scope"] != scope
                    or result["passed"] is not True or result["release_accepted"] is not False
                    or any(result[flag] is not True for flag in flags)):
                raise ValueError("successful run lacks matching package bootstrap interruption evidence")
            require_fixed_guest_identity(result, identity)
            media = result["boot_media"]
            if not isinstance(media, dict) or set(media) != {
                "interrupted_boot", "initial_boot", "same_data_reboot",
            }:
                raise ValueError("expected three package bootstrap boot-media observations")
            for devices in media.values():
                if devices != ["system", "data"]:
                    raise ValueError("unexpected package bootstrap boot media")
            receipt.update(scope=scope, guest_flows={"package-interrupt": True}, boot_media=media,
                           package_bootstrap_interrupt={flag: result[flag] for flag in sorted(flags)})
        write(directory / "completed.json", receipt)
        return receipt
    if notification_reboot:
        result = flows.get("notification")
        receipt = {**start, "state": "completed", "outcome": outcome,
                   "scope": "incomplete", "artifacts": pins if verified else {},
                   "guest_flows": {"notification": False}, "release_accepted": False}
        if success:
            flags = {"same_owner", "read_after_reboot", "dismissal_saved"}
            scope = "development_notification_reboot"
            if notification_dismissal_reboot:
                flags.add("dismissed_after_reboot")
                scope = "development_notification_dismissal_reboot"
            expected = {"scope", "passed", "release_accepted", "source", "artifacts", "boot_media", *flags}
            if (not verified or build.get("notification_reboot") is not True
                    or set(flows) != {"notification"} or not isinstance(result, dict)
                    or set(result) != expected or result["scope"] != scope
                    or result["passed"] is not True or result["release_accepted"] is not False
                    or any(result[flag] is not True for flag in flags)):
                raise ValueError("successful run lacks matching notification reboot evidence")
            require_fixed_guest_identity(result, identity)
            media = result["boot_media"]
            if notification_dismissal_reboot:
                if not isinstance(media, dict) or media.get("dismissal_reboot") != ["system", "data"]:
                    raise ValueError("expected System and Data boot media on the dismissal reboot")
                require_boot_media({boot: disks for boot, disks in media.items() if boot != "dismissal_reboot"})
            else:
                require_boot_media(media)
            receipt.update(scope=scope, guest_flows={"notification": True},
                           boot_media=media,
                           notification_reboot={flag: result[flag] for flag in sorted(flags)})
        write(directory / "completed.json", receipt)
        return receipt
    if success and (not verified or set(flows) != locales):
        raise ValueError("successful run lacks matching bundle or guest evidence")

    require_flow = require_input_acceptance if include_home else require_guest_check
    scope = "development_guest_input" if include_home else "development_guest"
    outcomes = dict.fromkeys(flows, False)
    if home_focus_locale is not None:
        outcomes = {home_focus_locale: False}
    if verified:
        for locale, result in flows.items():
            try:
                if locale not in locales or not isinstance(result, dict) or result.get("locale") != locale:
                    raise ValueError(f"guest evidence locale mismatch: {locale}")
                require_flow(result, identity)
                outcomes[locale] = True
            except ValueError:
                if success:
                    raise
    receipt = {**start, "state": "completed", "outcome": outcome,
               "scope": scope if success else "incomplete",
               "artifacts": pins if verified else {}, "guest_flows": outcomes,
               "release_accepted": False}
    if home_focus_locale is not None:
        receipt["home_focus_locale"] = home_focus_locale
        if success:
            receipt["scope"] = "development_home_focus_locale"
    if include_home and success:
        receipt["input_observations"] = {locale: result["criteria"] for locale, result in flows.items()}
        reports = {locale: result.get("boot_media") for locale, result in flows.items()}
        for report in reports.values():
            require_paired_boot_media(report)
        receipt["boot_media"] = reports
        receipt["home_close_inputs"] = {locale: result["home_close_inputs"] for locale, result in flows.items()}
    if success and package_inventory:
        observations = {}
        reference_inventory = None
        for locale, result in flows.items():
            report = result.get("package_inventory")
            if include_home:
                if not isinstance(report, dict) or set(report) != {"keyboard", "pointer"}:
                    raise ValueError("expected package inventory for both input routes")
            readbacks = report.values() if include_home else (report,)
            for readback in readbacks:
                require_inventory_readback(readback, include_home=include_home)
                initial = readback["initial_boot"]
                if reference_inventory is None:
                    reference_inventory = initial
                elif initial != reference_inventory:
                    raise ValueError("package inventory differs across input routes or locales")
            observations[locale] = report
        if "system_packages" in build:
            observed_packages = {
                f"{identifier.removeprefix('org.nagi.')}.xapp": package_digests(entry)
                for identifier, entry in reference_inventory.items()
            }
            if build["system_packages"] != observed_packages:
                raise ValueError("package inventory differs from its System build record")
        receipt["package_inventory"] = observations
        if bootstrap_recovery:
            if any(result.get("package_bootstrap_recovered") is not True for result in flows.values()):
                raise ValueError("expected package bootstrap recovery in both locales")
            receipt["package_bootstrap_recovered"] = True
    if success and any("identity_lifecycle" in result for result in flows.values()):
        observations = {}
        for locale, result in flows.items():
            report = result.get("identity_lifecycle")
            require_identity_lifecycle_report(report, paired=include_home)
            observations[locale] = report
        receipt["identity_lifecycle"] = observations
    if success and profile_settings:
        observations = {}
        for locale, result in flows.items():
            report = result.get("profile_settings")
            require_profile_settings(report, locale, paired=True)
            observations[locale] = report
        receipt["profile_settings"] = observations
    if success and home_notification_display:
        if build.get("home_notification_display") is not True:
            raise ValueError("pinned Home notification display bundle is missing its mode")
        observations = {locale: result.get("home_notification_display")
                        for locale, result in flows.items()}
        if any(not isinstance(report, dict) or set(report) != {"keyboard", "pointer"}
               or any(value is not True for value in report.values()) for report in observations.values()):
            raise ValueError("expected Home notification display for each locale and input route")
        receipt["home_notification_display"] = observations
    if success and home_focus_cycle:
        observations = {}
        for locale, result in flows.items():
            report = result.get("home_focus_cycle")
            if (not isinstance(report, dict) or set(report) != set(INPUT_ROUTES)
                    or any(value is not True for value in report.values())):
                raise ValueError("expected Home Focus cycle for each locale and input route")
            observations[locale] = dict.fromkeys(INPUT_ROUTES, True)
        receipt["home_focus_cycle"] = observations
    if success and home_registry_open:
        observations = {locale: result.get("home_registry_open") for locale, result in flows.items()}
        if any(not isinstance(report, dict) or set(report) != {"keyboard", "pointer"}
               or any(value is not True for value in report.values()) for report in observations.values()):
            raise ValueError("expected registered app launch for each locale and input route")
        receipt["home_registry_open"] = observations
    write(directory / "completed.json", receipt)
    return receipt


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    start = sub.add_parser("begin")
    start.add_argument("directory", type=Path)
    start.add_argument("candidate")
    start.add_argument("workflow")
    finish = sub.add_parser("complete")
    finish.add_argument("directory", type=Path)
    finish.add_argument("--outcome", choices=OUTCOMES, required=True)
    finish.add_argument("--bundle", type=Path, required=True)
    finish.add_argument("--flows", type=Path, required=True)
    finish.add_argument("--include-home", action="store_true")
    finish.add_argument("--package-inventory", action="store_true")
    finish.add_argument("--package-bootstrap-recovery", action="store_true")
    finish.add_argument("--profile-settings", action="store_true")
    finish.add_argument("--notification-reboot", action="store_true")
    finish.add_argument("--notification-dismissal-reboot", action="store_true")
    finish.add_argument("--home-notification-display", action="store_true")
    finish.add_argument("--home-focus-cycle", action="store_true")
    finish.add_argument("--home-focus-locale", choices=("en", "ja"))
    finish.add_argument("--package-bootstrap-interrupt", action="store_true")
    finish.add_argument("--home-registry-open", action="store_true")
    finish.add_argument("--sdk-sample", action="store_true")
    finish.add_argument("--terminal-input", action="store_true")
    finish.add_argument("--home-search", choices=HOME_SEARCH_SCENARIOS)
    finish.add_argument("--activity-reboot-only", action="store_true")
    finish.add_argument("--pointer-sign-out", action="store_true")
    finish.add_argument("--files-identity-probe", action="store_true")
    verify = sub.add_parser("verify")
    verify.add_argument("bundle", type=Path)
    verify.add_argument("candidate")
    verify.add_argument("--home-focus-cycle", action="store_true")
    verify.add_argument("--files-identity-probe", action="store_true")
    for command in (start, finish):
        command.add_argument("run", type=int)
        command.add_argument("attempt", type=int)

    args = parser.parse_args()
    if args.command == "begin":
        begin(args.directory, args.candidate, args.workflow, args.run, args.attempt)
    elif args.command == "verify":
        print(json.dumps(evidence(args.bundle, args.candidate, home_focus_cycle=args.home_focus_cycle,
                                  files_identity_probe=args.files_identity_probe),
                         sort_keys=True))
    else:
        build = {}
        pins = {}
        if args.outcome == "success":
            build = read(args.bundle / "build.json")
            candidate = read(args.directory / "started.json")["source"]
            if args.files_identity_probe:
                pins = evidence(args.bundle, candidate, files_identity_probe=True)["artifacts"]
            else:
                verify_bundle = (input_acceptance_preflight
                                 if args.include_home or args.activity_reboot_only else evidence)
                pins = verify_bundle(args.bundle, candidate, home_focus_cycle=args.home_focus_cycle)["artifacts"]
        flows = {}
        routes = ("en", "ja")
        if args.notification_reboot:
            routes = ("notification",)
        if args.package_bootstrap_interrupt:
            routes = ("package-interrupt",)
        if args.sdk_sample:
            routes = ("sdk-sample",)
        if args.terminal_input:
            routes = ("terminal",)
        if args.home_search:
            routes = ("home-search",)
        if args.activity_reboot_only:
            routes = ("notes-activity",)
        if args.files_identity_probe:
            routes = ("files-identity-probe",)
        for locale in routes:
            public = args.home_search or args.activity_reboot_only or args.pointer_sign_out
            name = "public-result.json" if public else "result.json"
            result = args.flows / locale / name
            try:
                flows[locale] = read(result)
            except FileNotFoundError:
                continue
            except (OSError, ValueError):
                if args.outcome == "success":
                    raise
                flows[locale] = None
        complete(args.directory, args.run, args.attempt, args.outcome,
                 build, flows, pins, include_home=args.include_home,
                 package_inventory=args.package_inventory,
                 bootstrap_recovery=args.package_bootstrap_recovery,
                 profile_settings=args.profile_settings, notification_reboot=args.notification_reboot,
                 notification_dismissal_reboot=args.notification_dismissal_reboot,
                 home_notification_display=args.home_notification_display,
                 home_focus_cycle=args.home_focus_cycle, home_focus_locale=args.home_focus_locale,
                 package_bootstrap_interrupt=args.package_bootstrap_interrupt,
                 home_registry_open=args.home_registry_open, terminal_input=args.terminal_input,
                 sdk_sample=args.sdk_sample, home_search=args.home_search,
                 activity_reboot_only=args.activity_reboot_only, pointer_sign_out=args.pointer_sign_out,
                 files_identity_probe=args.files_identity_probe)
        print("Wrote pinned candidate completion receipt.")


if __name__ == "__main__":
    main()
