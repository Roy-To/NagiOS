"""Verify source and content identity for development QEMU bundle results."""
import hashlib
import json
import re
import subprocess

from boot_acceptance import _init_from_newc

BUNDLE_FILES = ("kernel.bzImage", "initramfs.cpio", "system.raw", "data-template.raw")
PACKAGE_LOGIN_WITNESS = "NAGI_DEV_PACKAGE_BOOTSTRAP_LOGIN"
SECOND_PROFILE_READY = "NAGI_DEV_SECOND_PROFILE_READY"
FOCUS_PAINT_MARKER = b"NAGI_DEV_HOME_FOCUS_PAINT id_sha256="
OPTIONAL_CHILD_REAPED = "nagi-init: development optional child exact reap exit=29"
INPUT_ACCEPTANCE_APPS = ("calendar", "files", "home", "notes", "settings")
INPUT_ACCEPTANCE_PACKAGES = tuple(f"{app}.xapp" for app in INPUT_ACCEPTANCE_APPS)
REQUIRED_CRITERIA = frozenset(
    f"{stage}_{app}" for stage in ("reopened", "stored")
    for app in ("notes", "calendar", "files")
)
SOURCE = re.compile(r"[0-9a-f]{40}|[0-9a-f]{64}")
DIGEST = re.compile(r"[0-9a-f]{64}")
IDENTITY_LIFECYCLE = re.compile(
    r"nagi-init: service-lifecycle service=nagi\.identity "
    r"catalog_generation=([1-9][0-9]{0,19}) launch_generation=([1-9][0-9]{0,19}) "
    r"event=(starting|ready|stopped|crashed|exit_unknown)"
)
IDENTITY_TERMINAL_EVENTS = ("stopped", "crashed", "exit_unknown")
IDENTITY_LIFECYCLE_BOOTS = ("initial_boot", "same_data_reboot")
INPUT_ROUTES = ("keyboard", "pointer")


def require_profile_settings(report, locale, *, paired):
    """Check the public fields of the development Profile Settings readback."""
    expected = {
        "language": {"en": "en-US", "ja": "ja-JP"}[locale],
        "notifications": True,
        "model": "standard",
        "theme": "dark",
        "same_data_reboot": True,
    }
    if paired:
        if not isinstance(report, dict) or set(report) != set(INPUT_ROUTES):
            raise ValueError("expected Profile Settings readback for both input routes")
        readbacks = report.values()
    else:
        readbacks = (report,)
    for readback in readbacks:
        if (not isinstance(readback, dict) or set(readback) != set(expected) | {"revision"}
                or type(readback["revision"]) is not int or readback["revision"] < 1
                or any(type(readback[key]) is not type(value) or readback[key] != value
                       for key, value in expected.items())):
            raise ValueError("invalid Profile Settings readback after same-Data reboot")


def identity_lifecycle(serial):
    """Summarize one boot's fixed Identity service launch without copying serial text."""
    observations = [
        match.groups() for line in serial.splitlines(keepends=True)
        if line.endswith("\n") and (match := IDENTITY_LIFECYCLE.fullmatch(line.rstrip("\r\n")))
    ]
    if not observations:
        return None
    catalog, launch, event = observations[0]
    if event != "starting" or any(pair[:2] != (catalog, launch) for pair in observations):
        return None
    events = [item[2] for item in observations[1:]]
    ready = events[:1] == ["ready"]
    remaining = events[1:] if ready else events
    if len(remaining) > 1 or (remaining and remaining[0] not in IDENTITY_TERMINAL_EVENTS):
        return None
    return {"ready": ready, "terminal": remaining[0] if remaining else None}


def require_identity_lifecycle_report(report, *, paired):
    """Allow only the fixed lifecycle fields from the pinned guest flow."""
    routes = INPUT_ROUTES if paired else None
    by_route = report if routes is not None else {"single": report}
    if not isinstance(by_route, dict) or set(by_route) != set(routes or ("single",)):
        raise ValueError("unexpected Identity lifecycle routes")
    for boots in by_route.values():
        if not isinstance(boots, dict) or set(boots) != set(IDENTITY_LIFECYCLE_BOOTS):
            raise ValueError("unexpected Identity lifecycle boots")
        for entry in boots.values():
            if entry is not None and (
                not isinstance(entry, dict) or set(entry) != {"ready", "terminal"}
                or type(entry["ready"]) is not bool
                or entry["terminal"] not in (*IDENTITY_TERMINAL_EVENTS, None)
            ):
                raise ValueError("unexpected Identity lifecycle observation")


def evidence(bundle, expected_source, *, home_focus_cycle=False, files_identity_probe=False,
             second_profile=False):
    build = json.loads((bundle / "build.json").read_text())
    if not isinstance(build, dict):
        raise ValueError("bundle manifest must be a JSON object")
    if not SOURCE.fullmatch(expected_source) or build.get("source") != expected_source:
        raise ValueError("bundle source does not match the expected checkout")
    probe_mode = build.get("files_identity_probe", False)
    if type(probe_mode) is not bool:
        raise ValueError("the bundle's Files identity probe mode must be true or false")
    if probe_mode != files_identity_probe:
        raise ValueError("only the Files identity probe runner can use its bundle")
    second_profile_mode = build.get("second_profile", False)
    if type(second_profile_mode) is not bool:
        raise ValueError("the bundle's second Profile mode must be true or false")
    if second_profile_mode != second_profile:
        raise ValueError("the saved-work scenario and the second Profile image need each other")
    artifacts = {}
    for name in BUNDLE_FILES:
        if name != "initramfs.cpio":
            with (bundle / name).open("rb") as stream:
                artifacts[name] = hashlib.file_digest(stream, "sha256").hexdigest()
    archive = (bundle / "initramfs.cpio").read_bytes()
    artifacts["initramfs.cpio"] = hashlib.sha256(archive).hexdigest()
    init = _init_from_newc(archive)
    artifacts["init"] = hashlib.sha256(init).hexdigest()
    if (SECOND_PROFILE_READY.encode("ascii") in init) != second_profile:
        raise ValueError("bundle second Profile entry does not match the pinned init")
    has_login_witness = PACKAGE_LOGIN_WITNESS.encode("ascii") in init
    if (has_login_witness != (build.get("package_login_witness") is True)
            or (has_login_witness and build.get("package_bootstrap_interrupt") is not True)):
        raise ValueError("bundle Login witness does not match the package bootstrap mode")
    has_focus_witness = FOCUS_PAINT_MARKER in init
    if has_focus_witness != (build.get("home_focus_witness") is True):
        raise ValueError("bundle Home Focus witness does not match the pinned init")
    if has_focus_witness and (build.get("home_notification_display") is not True
                              or build.get("terminal_input") is True
                              or build.get("notification_reboot") is True):
        raise ValueError("bundle Home Focus witness requires the Home notification five-app mode")
    if has_focus_witness != home_focus_cycle:
        raise ValueError("Home Focus cycle and development witness must be enabled together")
    optional_child_failure = OPTIONAL_CHILD_REAPED.encode("ascii") in init
    if optional_child_failure != (build.get("optional_child_failure") is True):
        raise ValueError("bundle optional child receipt does not match the development mode")
    for name, actual in artifacts.items():
        if build.get(name) != actual:
            raise ValueError(f"bundle digest mismatch: {name}")
    result = {"source": expected_source, "artifacts": artifacts}
    if optional_child_failure:
        result["optional_child_failure"] = True
    return result


def system_app_packages(bundle):
    """Return nonempty regular package filenames from the fixed System image."""
    listing = subprocess.run(
        ["debugfs", "-R", "ls -p /", str(bundle / "system.raw")],
        check=True, capture_output=True, text=True, timeout=20,
    )
    # debugfs -p uses slash-delimited inode/mode/uid/gid/name/size records.
    regular_file = re.compile(r"/\d+/10[0-7]{4}/\d+/\d+/([^/]+)/[1-9]\d*/")
    return {
        entry.group(1)
        for line in listing.stdout.splitlines()
        if (entry := regular_file.fullmatch(line))
    }


def input_acceptance_preflight(bundle, expected_source, *, home_focus_cycle=False):
    """Check the fixed bundle contains the five app files before any guest boot."""
    identity = evidence(bundle, expected_source, home_focus_cycle=home_focus_cycle)
    present = system_app_packages(bundle)
    missing = [name for name in INPUT_ACCEPTANCE_PACKAGES if name not in present]
    if missing:
        raise ValueError("System image needs nonempty application files: " + ", ".join(missing))
    return {**identity, "scope": "input_acceptance_preflight",
            "packages": list(INPUT_ACCEPTANCE_PACKAGES)}


def require_fixed_guest_identity(result, identity):
    source = identity.get("source")
    artifacts = identity.get("artifacts", {})
    if (not isinstance(source, str) or not SOURCE.fullmatch(source)
            or set(artifacts) != {*BUNDLE_FILES, "init"}
            or any(not isinstance(item, str) or not DIGEST.fullmatch(item)
                   for item in artifacts.values())
            or result.get("source") != source or result.get("artifacts") != artifacts):
        raise ValueError("guest evidence does not match fixed source and artifacts")


def require_guest_check(result, identity):
    if (result.get("scope") != "development_guest"
            or result.get("passed") is not True):
        raise ValueError("expected a successful development guest check")
    require_fixed_guest_identity(result, identity)
    criteria = result.get("criteria")
    if (not isinstance(criteria, dict) or set(criteria) != REQUIRED_CRITERIA
            or any(value is not True for value in criteria.values())):
        raise ValueError("guest criteria were not all observed")
    exit_codes = result.get("boot_exit_codes")
    if exit_codes != [0, 0] or any(type(code) is not int for code in exit_codes):
        raise ValueError("expected two clean QEMU exits")


def require_input_acceptance(result, identity):
    if (not isinstance(result, dict) or result.get("scope") != "development_guest_input"
            or result.get("passed") is not True):
        raise ValueError("expected a successful development guest input check")
    require_fixed_guest_identity(result, identity)
    if result.get("home_close_inputs") != {"keyboard": "escape", "pointer": "escape"}:
        raise ValueError("expected Home close via Escape in both input routes")
    if "boot_media" in result:
        require_paired_boot_media(result["boot_media"])
    criteria = result.get("criteria")
    if not isinstance(criteria, dict) or set(criteria) != set(INPUT_ACCEPTANCE_APPS):
        raise ValueError("expected input evidence for all five applications")
    for app, routes in criteria.items():
        if not isinstance(routes, dict) or set(routes) != {"keyboard", "pointer"}:
            raise ValueError(f"{app}: expected keyboard and pointer evidence")
        for device, steps in routes.items():
            require_app_input_steps(app, device, steps)


def require_boot_media(report):
    """Validate the normalized disks from the initial boot and same-Data reboot."""
    if report != {"initial_boot": ["system", "data"],
                  "same_data_reboot": ["system", "data"]}:
        raise ValueError("expected System and Data boot media in both boots")


def require_paired_boot_media(report):
    if not isinstance(report, dict) or set(report) != {"keyboard", "pointer"}:
        raise ValueError("expected boot media evidence for both input routes")
    for route in ("keyboard", "pointer"):
        require_boot_media(report[route])


def require_app_input_steps(app, device, steps):
    if (not isinstance(steps, dict) or set(steps) != {"opened", "acted", "returned"}
            or any(value is not True for value in steps.values())):
        raise ValueError(f"{app} {device}: opening, action and return must pass")


if __name__ == "__main__":
    import argparse
    from pathlib import Path

    parser = argparse.ArgumentParser(description="Verify the five-app input acceptance bundle.")
    parser.add_argument("bundle", type=Path)
    parser.add_argument("--source", required=True, help="full commit ID used to build the bundle")
    parser.add_argument("--receipt", type=Path, help="also verify a development guest input receipt")
    args = parser.parse_args()
    try:
        report = input_acceptance_preflight(args.bundle, args.source)
        if args.receipt is not None:
            require_input_acceptance(json.loads(args.receipt.read_text()), report)
            report["guest_input_receipt_verified"] = True
        print(json.dumps(report, indent=2))
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        parser.exit(1, f"{error}\n")
