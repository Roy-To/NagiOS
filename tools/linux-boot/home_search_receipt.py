"""Validate the pinned Home resource-search development run and its control."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import stat
import struct
import subprocess
import sys

from home_search_destinations import (
    FIXTURE_DESTINATIONS, files_first_page_visible, files_preview_visible, notes_document_visible,
)
from home_search_fixture import require_profile_note_witnesses
from home_search_frames import (
    PROFILE_SEARCHES, SEARCH_STATES, fixture_row_targets, isolation_search_visible, search_state_visible,
)
from main_image_evidence import DIGEST, input_acceptance_preflight, require_fixed_guest_identity

SCOPE = "development_home_search"
MODES = ("search", "control")
XAPP_V1_HEADER = struct.Struct("<4sHHHIHHHHH")
MAX_CAPTURE_BYTES = 4 * 1024 * 1024
EXPECTED = {
    "search": {
        **SEARCH_STATES,
        "opened": {"file_preview": True, "folder_first_page": True, "note": True},
        "revoked_home_retired": {"files": True, "notes": True},
        "standalone_files_opened": True,
        "profiles": {"a_own": True, "b_own": True, "a_sees_b": False, "b_sees_a": False},
    },
    "control": {
        "app_search_and_open": True,
        "files": 0,
        "notes": 0,
        "resource_open": False,
        "consent_dialogs": {"files": False, "notes": False},
    },
}


def matches_observations(actual, expected):
    if type(actual) is not type(expected):
        return False
    if isinstance(expected, dict):
        return set(actual) == set(expected) and all(
            matches_observations(actual[key], value) for key, value in expected.items()
        )
    return actual == expected


def complete(reports, identities, manifests):
    """Project the fixed result fields after checking both development flows."""
    report_keys = {"source", "artifacts", "scope", "mode", "locale", "boot_media",
                   "home_manifest_sha256", "passed", "release_accepted", "observations"}
    for mode in MODES:
        report = reports[mode]
        if (not isinstance(report, dict) or set(report) != report_keys
                or report["scope"] != SCOPE or report["mode"] != mode
                or report["locale"] not in ("en", "ja")
                or report["boot_media"] != ["system", "data"]
                or report["passed"] is not True or report["release_accepted"] is not False
                or not DIGEST.fullmatch(manifests[mode])
                or report["home_manifest_sha256"] != manifests[mode]):
            raise ValueError(f"invalid {mode} Home search report")
        require_fixed_guest_identity(report, identities[mode])
        if not matches_observations(report["observations"], EXPECTED[mode]):
            raise ValueError(f"incomplete {mode} Home search observations")

    kernel = identities["search"]["artifacts"]["kernel.bzImage"]
    if identities["control"]["artifacts"]["kernel.bzImage"] != kernel:
        raise ValueError("expected the same kernel in both Home search images")

    system = {mode: identities[mode]["artifacts"]["system.raw"] for mode in MODES}
    init = {mode: identities[mode]["artifacts"]["init"] for mode in MODES}
    candidate, control = (reports[mode] for mode in MODES)
    if (candidate["source"] != control["source"] or candidate["locale"] != control["locale"]
            or system["search"] == system["control"] or init["search"] == init["control"]
            or manifests["search"] == manifests["control"]):
        raise ValueError("expected distinct Home manifests, PID 1 builds and System images")

    return {"scope": SCOPE, "source": candidate["source"], "locale": candidate["locale"],
            "release_accepted": False, "kernel_sha256": kernel,
            "system_sha256": system, "init_sha256": init,
            "home_manifest_sha256": manifests,
            "observations": {mode: reports[mode]["observations"] for mode in MODES}}


def complete_pinned_pair(receipts, source, workflow_source, expected_runs):
    """Compare the public completion receipts from two separate pinned runs."""
    from pinned_candidate_receipt import ARTIFACTS, COMMIT_ID, HOME_SEARCH_SCENARIOS
    from run_main_image_scenarios import HOME_PUBLIC_CHECKS

    if not all(COMMIT_ID.fullmatch(commit) for commit in (source, workflow_source)):
        raise ValueError("expected full candidate and workflow commits")
    common = {"source": source, "workflow_source": workflow_source, "state": "completed",
              "outcome": "success", "scope": SCOPE, "guest_flows": {"home-search": True},
              "release_accepted": False}
    receipt_keys = {*common, "run_id", "run_attempt", "artifacts", "home_search"}
    runs, kernels, manifests, systems, init = {}, {}, {}, {}, {}
    for mode, scenario in HOME_SEARCH_SCENARIOS.items():
        receipt = receipts.get(mode)
        if (not isinstance(receipt, dict) or set(receipt) != receipt_keys
                or not matches_observations({key: receipt[key] for key in common}, common)
                or any(type(receipt[key]) is not int or receipt[key] < 1
                       for key in ("run_id", "run_attempt"))):
            raise ValueError(f"invalid pinned {mode} completion receipt")
        if (receipt["run_id"], receipt["run_attempt"]) != expected_runs[mode]:
            raise ValueError(f"{mode} Home run identity differs from the selected run and attempt")
        artifacts = receipt["artifacts"]
        if (not isinstance(artifacts, dict) or set(artifacts) != ARTIFACTS
                or any(not isinstance(value, str) or not DIGEST.fullmatch(value)
                       for value in artifacts.values())):
            raise ValueError(f"invalid pinned {mode} artifact digests")
        result = receipt["home_search"]
        expected = {"scope": "development_guest", "scenario": scenario, "locale": "en",
                    "source": source, "passed": True, "release_accepted": False,
                    "checks": dict.fromkeys(HOME_PUBLIC_CHECKS[scenario], True),
                    "kernel_sha256": artifacts["kernel.bzImage"]}
        if mode == "search":
            expected["after_relogin_media"] = ["system", "data"]
        if (not isinstance(result, dict) or set(result) != {*expected, "home_manifest_sha256"}
                or not matches_observations({key: result[key] for key in expected}, expected)
                or not isinstance(result["home_manifest_sha256"], str)
                or not DIGEST.fullmatch(result["home_manifest_sha256"])):
            raise ValueError(f"invalid pinned {mode} Home observations")
        runs[mode] = {key: receipt[key] for key in ("run_id", "run_attempt")}
        kernels[mode] = artifacts["kernel.bzImage"]
        manifests[mode] = result["home_manifest_sha256"]
        systems[mode] = artifacts["system.raw"]
        init[mode] = artifacts["init"]
    if runs["search"]["run_id"] == runs["control"]["run_id"]:
        raise ValueError("expected two separate pinned runs")
    if kernels["search"] != kernels["control"]:
        raise ValueError("expected the same kernel in both Home search images")
    if any(digests["search"] == digests["control"] for digests in (manifests, systems, init)):
        raise ValueError("expected distinct Home manifests, PID 1 builds and System images")
    return {"scope": SCOPE, "source": source, "workflow_source": workflow_source, "locale": "en",
            "release_accepted": False, "runs": runs, "kernel_sha256": kernels["search"],
            "home_manifest_sha256": manifests, "system_sha256": systems, "init_sha256": init}


def pinned_pair_main(argv):
    parser = argparse.ArgumentParser(description="Compare two pinned public Home completion receipts.")
    parser.add_argument("--source", required=True)
    parser.add_argument("--workflow-source", required=True)
    parser.add_argument("--search-completed", type=Path, required=True)
    parser.add_argument("--control-completed", type=Path, required=True)
    parser.add_argument("--search-run", type=int, nargs=2, metavar=("RUN_ID", "ATTEMPT"), required=True)
    parser.add_argument("--control-run", type=int, nargs=2, metavar=("RUN_ID", "ATTEMPT"), required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args(argv)
    receipts = {"search": read_json(args.search_completed), "control": read_json(args.control_completed)}
    expected_runs = {"search": tuple(args.search_run), "control": tuple(args.control_run)}
    result = complete_pinned_pair(receipts, args.source, args.workflow_source, expected_runs)
    with args.output.open("x", encoding="utf-8") as stream:
        json.dump(result, stream, indent=2, sort_keys=True)
        stream.write("\n")


def unique_json_fields(pairs):
    values = {}
    for key, value in pairs:
        if key in values:
            raise ValueError("duplicate Home search JSON field")
        values[key] = value
    return values


def read_json(path):
    with path.open(encoding="utf-8") as stream:
        return json.load(stream, object_pairs_hook=unique_json_fields)


def require_system_home_manifest(bundle, expected, mode):
    # Check the manifest bytes stored at the v1 header's manifest offset.
    # PID 1 verifies the package signature when restoring System packages.
    package = subprocess.run(
        ["debugfs", "-R", "cat /home.xapp", str(bundle / "system.raw")],
        check=True, capture_output=True, timeout=20,
    ).stdout
    if len(package) >= XAPP_V1_HEADER.size:
        magic, version, flags, manifest_size, executable, resources, schemas, license_size, signature, _ = (
            XAPP_V1_HEADER.unpack_from(package)
        )
        start = XAPP_V1_HEADER.size
        end = start + manifest_size
        if (magic == b"XAPP" and version == 1 and flags == 1 and signature == 64
                and executable > 0
                and end + executable + resources + schemas + license_size + signature == len(package)
                and package[start:end] == expected):
            return
    raise ValueError(f"{mode} System Home package manifest differs from the expected signed XAPP input")


def require_bundle_home_manifest(bundle, mode):
    """Require the build record and packaged Home to match the fixed manifest."""
    manifest_dir = Path(__file__).resolve().parents[2] / "user/nagi-init/manifests"
    manifest_files = {"search": "org.nagi.home.search-dev.manifest",
                      "control": "org.nagi.home.manifest"}
    expected = (manifest_dir / manifest_files[mode]).read_bytes()
    digest = hashlib.sha256(expected).hexdigest()
    record = read_json(bundle / "build.json")
    if not isinstance(record, dict) or record.get("home_manifest_sha256") != digest:
        raise ValueError(f"{mode} build does not identify its Home manifest")
    require_system_home_manifest(bundle, expected, mode)
    return digest


def read_capture(path: Path, label: str) -> tuple[bytes, tuple[int, int]]:
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NONBLOCK), "rb") as stream:
        file = os.fstat(stream.fileno())
        if not stat.S_ISREG(file.st_mode):
            raise ValueError(f"expected a regular {label} capture")
        frame = stream.read(MAX_CAPTURE_BYTES + 1)
    if len(frame) > MAX_CAPTURE_BYTES:
        raise ValueError(f"{label} capture exceeds the size limit")
    return frame, (file.st_dev, file.st_ino)


def read_separate_capture(path, label, opened):
    frame, identity = read_capture(path, label)
    if identity in opened:
        raise ValueError(f"expected a separate file for the {label} capture")
    opened.add(identity)
    return frame


def verify_captures(args, locale, opened):
    captures = (
        ("notes_reference", args.notes_reference, "Notes", notes_document_visible, "document"),
        ("notes_from_home", args.notes_from_home, "Notes", notes_document_visible, "document"),
        ("files_preview", args.files_preview, "Files preview", files_preview_visible, "destination"),
        ("files_first_page", args.files_first_page, "Files first page", files_first_page_visible, "destination"),
    )
    digests = {}
    for name, path, label, matches, expected in captures:
        frame = read_separate_capture(path, label, opened)
        if not matches(frame, locale):
            raise ValueError(f"{label} capture does not show the fixed {expected}")
        digests[name] = hashlib.sha256(frame).hexdigest()
    return digests


def verify_search_state_captures(directory, reported, locale, opened):
    """Check result screens after the run has independently observed owner responses."""
    if not isinstance(reported, dict) or set(reported) != set(SEARCH_STATES):
        raise ValueError("expected Home Search state digests for all seven phases")
    digests = {}
    for phase in SEARCH_STATES:
        frame = read_separate_capture(directory / f"{phase}.ppm", f"{phase} search state", opened)
        if not search_state_visible(frame, locale, phase):
            raise ValueError(f"{phase} capture does not show the expected Home Search result state")
        digest = hashlib.sha256(frame).hexdigest()
        if digest != reported[phase]:
            raise ValueError(f"{phase} search state capture digest differs from the run report")
        digests[phase] = digest
    return digests


def verify_profile_search_captures(directory, reported, locale, opened):
    if not isinstance(reported, dict) or set(reported) != set(PROFILE_SEARCHES):
        raise ValueError("expected Home Search digests for all four profile searches")
    digests = {}
    for phase, (current, queried) in PROFILE_SEARCHES.items():
        frame = read_separate_capture(directory / f"{phase}.ppm", f"{phase} profile search", opened)
        if not isolation_search_visible(frame, locale, current, queried):
            raise ValueError(f"{phase} capture does not show the expected profile search results")
        digest = hashlib.sha256(frame).hexdigest()
        if digest != reported[phase]:
            raise ValueError(f"{phase} profile search capture digest differs from the run report")
        digests[phase] = digest
    return digests


def verify_stopped_profile_data(image: Path, reported) -> str:
    if (not isinstance(reported, dict) or set(reported) != {"sha256", "profile_a", "profile_b"}
            or not all(isinstance(value, str) for value in reported.values())
            or not DIGEST.fullmatch(reported["sha256"])):
        raise ValueError("invalid stopped Profile Data evidence")

    with os.fdopen(os.open(image, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW), "rb") as stream:
        original = os.fstat(stream.fileno())
        if not stat.S_ISREG(original.st_mode):
            raise ValueError("expected a regular stopped Profile Data image")
        digest = hashlib.file_digest(stream, "sha256").hexdigest()
        if digest != reported["sha256"]:
            raise ValueError("stopped Profile Data digest differs from the run report")
        require_profile_note_witnesses(image, reported["profile_a"], reported["profile_b"])
        observed = image.lstat()
        if (not os.path.samestat(original, observed)
                or (original.st_size, original.st_mtime_ns, original.st_ctime_ns)
                != (observed.st_size, observed.st_mtime_ns, observed.st_ctime_ns)):
            raise ValueError("stopped Profile Data changed during readback")
    return digest


def verify_pre_click_captures(paths, reported, locale, opened):
    if not isinstance(reported, dict) or set(reported) != set(FIXTURE_DESTINATIONS):
        raise ValueError("expected Home Search pre-click digests for all three targets")
    digests = {}
    for role, (title, _) in FIXTURE_DESTINATIONS.items():
        frame = read_separate_capture(paths[role], f"{role} pre-click", opened)
        digest = hashlib.sha256(frame).hexdigest()
        if digest != reported[role]:
            raise ValueError(f"{role} pre-click capture digest differs from the run report")
        targets = fixture_row_targets(frame, locale, 2, 1)
        if targets is None or title not in targets:
            raise ValueError(f"{role} pre-click capture does not show all fixed Home Search results")
        digests[role] = digest
    return digests


def verify_destination_digests(reported, captures):
    expected = {
        "file_preview": captures["files_preview"],
        "folder_first_page": captures["files_first_page"],
        "note": captures["notes_from_home"],
    }
    if not isinstance(reported, dict) or set(reported) != set(expected):
        raise ValueError("expected Home Search destination digests for all three targets")
    for role, digest in expected.items():
        if reported[role] != digest:
            raise ValueError(f"{role} destination capture digest differs from the run report")
    return expected


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", required=True)
    for mode in MODES:
        parser.add_argument(f"--{mode}-bundle", type=Path, required=True)
        parser.add_argument(f"--{mode}-report", type=Path, required=True)
    parser.add_argument("--notes-reference", type=Path, required=True,
                        help="private Notes capture after ordinary reopen")
    parser.add_argument("--notes-from-home", type=Path, required=True,
                        help="private Notes capture after selecting the Home result")
    parser.add_argument("--files-preview", type=Path, required=True,
                        help="private Files capture after selecting the file result")
    parser.add_argument("--files-first-page", type=Path, required=True,
                        help="private Files capture after selecting the folder result")
    for role in FIXTURE_DESTINATIONS:
        parser.add_argument(f"--before-{role.replace('_', '-')}", type=Path,
                            help="private Home Search capture immediately before selecting this result")
    parser.add_argument("--search-state-captures", type=Path,
                        help="directory of private phase-named Home Search PPMs")
    parser.add_argument("--profile-search-captures", type=Path,
                        help="directory of private Home Search Profile isolation PPMs")
    parser.add_argument("--stopped-profile-data", type=Path,
                        help="private stopped search Data image for the two Profile Notes readbacks")
    parser.add_argument("--require-full-captures", action="store_true",
                        help="require click, consent-state and Profile isolation evidence")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    pre_click_paths = {role: getattr(args, f"before_{role}") for role in FIXTURE_DESTINATIONS}
    if args.require_full_captures and (
        not all(pre_click_paths.values())
        or args.search_state_captures is None
        or args.profile_search_captures is None
    ):
        parser.error("full capture evidence requires all three pre-click captures, "
                     "search-state captures and Profile search captures")

    if args.stopped_profile_data is not None and args.profile_search_captures is None:
        parser.error("stopped Profile Data requires Profile search captures")

    manifests = {}
    identities = {}
    reports = {}
    for mode in MODES:
        bundle = getattr(args, f"{mode}_bundle")
        identities[mode] = input_acceptance_preflight(bundle, args.source)
        manifests[mode] = require_bundle_home_manifest(bundle, mode)
        reports[mode] = read_json(getattr(args, f"{mode}_report"))
    with_pointer = (
        "pre_click_sha256" in reports["search"]
        or "destination_sha256" in reports["search"]
        or any(pre_click_paths.values())
    )
    if with_pointer and not all(pre_click_paths.values()):
        raise ValueError("expected a Home Search pre-click capture for each of the three targets")
    reported_pre_click = reports["search"].pop("pre_click_sha256", None)
    reported_destinations = reports["search"].pop("destination_sha256", None)
    if "search_state_sha256" in reports["search"] and args.search_state_captures is None:
        raise ValueError("expected a directory of Home Search state captures")
    reported_search_states = reports["search"].pop("search_state_sha256", None)
    if "profile_search_sha256" in reports["search"] and args.profile_search_captures is None:
        raise ValueError("expected a directory of Home Search Profile captures")
    reported_profile_searches = reports["search"].pop("profile_search_sha256", None)
    if "stopped_profile_data" in reports["search"] and args.stopped_profile_data is None:
        raise ValueError("expected the stopped Profile Data image from the run report")
    reported_profile_data = reports["search"].pop("stopped_profile_data", None)
    receipt = complete(reports, identities, manifests)
    opened = set()
    receipt["capture_sha256"] = verify_captures(args, receipt["locale"], opened)
    if with_pointer:
        receipt["pre_click_sha256"] = verify_pre_click_captures(
            pre_click_paths, reported_pre_click, receipt["locale"], opened,
        )
        receipt["destination_sha256"] = verify_destination_digests(
            reported_destinations, receipt["capture_sha256"],
        )
    if args.search_state_captures is not None:
        receipt["search_state_sha256"] = verify_search_state_captures(
            args.search_state_captures, reported_search_states, receipt["locale"], opened,
        )
    if args.profile_search_captures is not None:
        receipt["profile_search_sha256"] = verify_profile_search_captures(
            args.profile_search_captures, reported_profile_searches, receipt["locale"], opened,
        )
    if args.stopped_profile_data is not None:
        receipt["stopped_profile_data_sha256"] = verify_stopped_profile_data(
            args.stopped_profile_data, reported_profile_data,
        )
    receipt["notes_display_match"] = True
    receipt["files_display_match"] = {"preview": True, "first_page": True}
    with args.output.open("x", encoding="utf-8") as stream:
        json.dump(receipt, stream, indent=2, sort_keys=True)
        stream.write("\n")


if __name__ == "__main__":
    if sys.argv[1:2] == ["--pinned-pair"]:
        pinned_pair_main(sys.argv[2:])
    else:
        main()
