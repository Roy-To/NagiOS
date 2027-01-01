#!/usr/bin/env python3
"""Validate SDK-owned manifest examples and representative rejected documents."""

import copy
import json
from pathlib import Path

from jsonschema import Draft202012Validator


ROOT = Path(__file__).resolve().parents[3]
SCHEMA_PATH = ROOT / "sdk/rust/schemas/app-manifest.schema.json"
FIXTURES = ROOT / "sdk/rust/fixtures/manifests"
HELLO = ROOT / "samples/hello-nagi/manifest.json"


def main() -> None:
    schema = json.loads(SCHEMA_PATH.read_text(encoding="utf-8"))
    Draft202012Validator.check_schema(schema)
    validator = Draft202012Validator(schema)
    fixtures = sorted(FIXTURES.glob("*.json"))
    if len(fixtures) < 3:
        raise SystemExit("FAIL expected at least three manifest fixtures")
    documents = {}
    for path in [*fixtures, HELLO]:
        document = json.loads(path.read_text(encoding="utf-8"))
        documents[path] = document
        errors = list(validator.iter_errors(document))
        if errors:
            details = "; ".join(error.message for error in errors)
            raise SystemExit(f"FAIL {path.name}: {details}")
    # Use a fixture with intents, services, capabilities and both display names.
    example = documents[FIXTURES / "notes.json"]
    optional_services = copy.deepcopy(example)
    optional_services.pop("backgroundServices", None)
    if list(validator.iter_errors(optional_services)):
        raise SystemExit("FAIL schema requires optional background service metadata")

    repeated_hyphens = copy.deepcopy(example)
    repeated_hyphens["id"] = "com.nagi.sdk--fixture.activity"
    repeated_hyphens["publisherId"] = "com.nagi--sdk"
    if not validator.is_valid(repeated_hyphens):
        raise SystemExit("FAIL schema rejects internal hyphens accepted by the SDK identity contract")

    maximum_route = copy.deepcopy(example)
    maximum_route["intents"][0]["routeId"] = "a" * 128
    if not validator.is_valid(maximum_route):
        raise SystemExit("FAIL schema rejects a 128-byte route ID accepted by the SDK")

    maximum_payload_type = copy.deepcopy(example)
    maximum_payload_type["intents"][0]["payloadType"] = "a" * 125 + "@10"
    if not validator.is_valid(maximum_payload_type):
        raise SystemExit("FAIL schema rejects a 128-byte payload type accepted by the SDK")

    for field in ("routeId", "payloadType"):
        line_ending = copy.deepcopy(example)
        line_ending["intents"][0][field] += "\n"
        errors = list(validator.iter_errors(line_ending))
        if not errors or any(tuple(error.path) != ("intents", 0, field) for error in errors):
            raise SystemExit(f"FAIL schema did not reject a final LF in intents[0].{field}")

    line_endings = ("\n", "\r", "\r\n", "\u0085", "\u2028", "\u2029")
    for version in ("1.2.3", "1.2.3-rc.1+build.07"):
        version_document = copy.deepcopy(example)
        version_document["version"] = version
        if not validator.is_valid(version_document):
            raise SystemExit(f"FAIL schema rejects valid version {version!r}")
        for line_ending in line_endings:
            version_document["version"] = version + line_ending
            errors = list(validator.iter_errors(version_document))
            if not errors or any(tuple(error.path) != ("version",) for error in errors):
                raise SystemExit(
                    f"FAIL schema did not reject a line ending at version: {version + line_ending!r}"
                )

    maximum = 2**64 - 1
    # Compare each core component with the SDK's inclusive range. Large
    # numeric prerelease and build identifiers retain their SemVer meaning.
    boundaries = (0, 10**19 - 1, 10**19, maximum - 1, maximum, maximum + 1, 10**20)
    for index in range(3):
        for number in boundaries:
            parts = ["1", "2", "3"]
            parts[index] = str(number)
            version = ".".join(parts) + f"-{maximum + 1}+build.{maximum + 1}"
            document = dict(example, version=version)
            errors = list(validator.iter_errors(document))
            if (not errors) != (number <= maximum) or any(
                tuple(error.path) != ("version",) for error in errors
            ):
                raise SystemExit(f"FAIL schema disagrees with the SDK version range: {version}")

    for uri in (
        "appres://icon.svg",
        "appres://.icon.svg",
        "appres://icons/..draft.svg",
    ):
        icon_document = copy.deepcopy(example)
        icon_document["icon"] = uri
        if not validator.is_valid(icon_document):
            raise SystemExit(f"FAIL schema rejected a valid icon resource name in {uri}")

        resource_document = copy.deepcopy(example)
        resource_document["resources"] = [{"id": "notes.icon", "uri": uri}]
        if not validator.is_valid(resource_document):
            raise SystemExit(
                f"FAIL schema rejected a valid resource URI in resources[0]: {uri}"
            )
        for line_ending in line_endings:
            invalid_icon = copy.deepcopy(icon_document)
            invalid_icon["icon"] = uri + line_ending
            errors = list(validator.iter_errors(invalid_icon))
            if not errors or any(tuple(error.path) != ("icon",) for error in errors):
                raise SystemExit(
                    f"FAIL schema did not reject an icon line ending: {uri + line_ending!r}"
                )

            invalid_resource = copy.deepcopy(resource_document)
            invalid_resource["resources"][0]["uri"] = uri + line_ending
            errors = list(validator.iter_errors(invalid_resource))
            if not errors or any(
                tuple(error.path) != ("resources", 0, "uri") for error in errors
            ):
                raise SystemExit(
                    "FAIL schema did not reject a resources[0].uri line ending: "
                    f"{uri + line_ending!r}"
                )

    invalid_documents = []
    for app_id in ("com.-nagi.app", "com.nagi-.app", "com..app", "com.nagi.app\n"):
        invalid_id = copy.deepcopy(example)
        invalid_id["id"] = app_id
        invalid_documents.append(invalid_id)
    unsafe_entrypoint = copy.deepcopy(example)
    unsafe_entrypoint["entrypoint"]["target"] = "../outside.napp"
    invalid_documents.append(unsafe_entrypoint)
    out_of_range_sdk = copy.deepcopy(example)
    out_of_range_sdk["sdkContractVersion"]["major"] = 65536
    invalid_documents.append(out_of_range_sdk)
    unnamespaced_extension = copy.deepcopy(example)
    unnamespaced_extension["extensions"] = {"vendor": True}
    invalid_documents.append(unnamespaced_extension)
    malformed_locale = copy.deepcopy(example)
    malformed_locale["supportedLocales"] = ["en-US", "JA-jp"]
    invalid_documents.append(malformed_locale)
    malformed_version = copy.deepcopy(example)
    malformed_version["version"] = "1.0.0-01"
    invalid_documents.append(malformed_version)
    malformed_route = copy.deepcopy(example)
    malformed_route["intents"][0]["routeId"] = "notes..open"
    invalid_documents.append(malformed_route)
    oversized_payload_type = copy.deepcopy(example)
    oversized_payload_type["intents"][0]["payloadType"] = "a" * 126 + "@10"
    invalid_documents.append(oversized_payload_type)
    missing_japanese_name = copy.deepcopy(example)
    del missing_japanese_name["displayName"]["ja-JP"]
    invalid_documents.append(missing_japanese_name)
    unsafe_resource = copy.deepcopy(example)
    unsafe_resource["icon"] = "appres://icons/../private.svg"
    invalid_documents.append(unsafe_resource)
    for uri in (
        "appres://.",
        "appres://..",
        "appres://./icon.svg",
        "appres://../icon.svg",
        "appres://icons/a b.svg",
        "appres://icons/a\u0000b.svg",
        "appres://icons/日本語.svg",
        "appres://icons//notes.svg",
    ):
        invalid_resource = copy.deepcopy(example)
        invalid_resource["icon"] = uri
        invalid_documents.append(invalid_resource)
    for target in ("bin/a b.napp", "bin/日本語.napp", "bin//notes.napp"):
        invalid_entrypoint = copy.deepcopy(example)
        invalid_entrypoint["entrypoint"]["target"] = target
        invalid_documents.append(invalid_entrypoint)
    for capability_id in (
        "files",
        "1files.read",
        "files.read_only",
        "files..read",
        "files.-read",
        "Files.read",
    ):
        invalid_capability = copy.deepcopy(example)
        invalid_capability["requestedCapabilities"][0]["id"] = capability_id
        invalid_documents.append(invalid_capability)
    if any(not list(validator.iter_errors(document)) for document in invalid_documents):
        raise SystemExit("FAIL schema accepted a malformed manifest")
    semantic_state = copy.deepcopy(example)
    semantic_state["stateCompatibility"]["minimumReadableVersion"] = (
        semantic_state["stateCompatibility"]["currentVersion"] + 1
    )
    if list(validator.iter_errors(semantic_state)):
        raise SystemExit("FAIL structural schema unexpectedly handles a relational state rule")
    semantic_duplicate = copy.deepcopy(example)
    semantic_duplicate["intents"].append(copy.deepcopy(semantic_duplicate["intents"][0]))
    if list(validator.iter_errors(semantic_duplicate)):
        raise SystemExit("FAIL structural schema unexpectedly handles semantic ID uniqueness")
    print(
        f"PASS Draft 2020-12 schema: {len(fixtures)} valid fixture(s) and Hello Nagi, "
        "optional services accepted, "
        f"{len(invalid_documents)} malformed document(s) rejected; "
        "duplicate-ID and state-version rules delegated to semantic validation"
    )


if __name__ == "__main__":
    main()
