"""Check the package and SDK version table against the checked-in contracts."""

import json
from pathlib import Path
import re
import tomllib
import unittest


ROOT = Path(__file__).resolve().parents[1]
VERSION_TABLE = ROOT / "docs/0.2/PACKAGE_SDK_CONTRACT_VERSIONS.md"
APP_CONTRACT = ROOT / "sdk/rust/src/app_contract/mod.rs"


class ContractVersionTests(unittest.TestCase):
    def documented_version(self, contract: str) -> str:
        rows = [
            row.split("|")[2].strip()
            for row in VERSION_TABLE.read_text(encoding="utf-8").splitlines()
            if row.startswith(f"| [{contract}](")
        ]
        self.assertEqual(len(rows), 1, f"expected one version row for {contract}")
        return rows[0]

    def integer_constant(self, source: Path, name: str) -> int:
        declaration = re.search(
            rf"^\s*(?:pub\s+)?const\s+{re.escape(name)}\s*:\s*\w+\s*=\s*(\d+)\s*;",
            source.read_text(encoding="utf-8"),
            re.MULTILINE,
        )
        self.assertIsNotNone(declaration, f"{source.name} must declare {name}")
        return int(declaration[1])

    def sdk_contract_version(self) -> tuple[int, int]:
        declaration = re.search(
            r"const SDK_CONTRACT_VERSION\s*:\s*ContractVersion\s*=\s*"
            r"ContractVersion\s*\{\s*major:\s*(\d+)\s*,\s*minor:\s*(\d+)\s*,?\s*}",
            APP_CONTRACT.read_text(encoding="utf-8"),
        )
        self.assertIsNotNone(declaration, "missing SDK contract version")
        return int(declaration[1]), int(declaration[2])

    def test_version_table_links_resolve_in_the_checkout(self) -> None:
        contents = VERSION_TABLE.read_text(encoding="utf-8")
        targets = re.findall(r"\[[^]\n]+\]\(([^)\n]+)\)", contents)
        self.assertTrue(targets, "version inventory must link to its sources")
        for target in targets:
            path, _, fragment = target.partition("#")
            with self.subTest(target=target):
                source = VERSION_TABLE.parent / path
                self.assertTrue(source.is_file(), f"missing link target: {target}")
                if fragment:
                    headings = re.findall(
                        r"^#+ (.+)$", source.read_text(encoding="utf-8"), re.MULTILINE
                    )
                    anchors = {heading.lower().replace(" ", "-") for heading in headings}
                    self.assertIn(fragment, anchors, f"missing heading: {target}")

    def test_rust_sdk_crate_and_app_contract_have_independent_versions(self) -> None:
        cargo = tomllib.loads((ROOT / "sdk/rust/Cargo.toml").read_text(encoding="utf-8"))
        crate_version = cargo["package"]["version"]
        self.assertEqual(self.documented_version("Rust SDK crate"), f"`{crate_version}`")

        major, minor = self.sdk_contract_version()
        self.assertEqual(
            self.documented_version("Public app SDK contract"), f"`{major}.{minor}`"
        )

    def test_manifest_schema_matches_the_sdk_and_the_version_table(self) -> None:
        schema_file = ROOT / "sdk/rust/schemas/app-manifest.schema.json"
        schema = json.loads(schema_file.read_text(encoding="utf-8"))
        version = self.integer_constant(APP_CONTRACT, "APP_MANIFEST_SCHEMA_VERSION")
        self.assertEqual(schema["properties"]["schemaVersion"]["const"], version)
        self.assertEqual(
            self.documented_version("Public app manifest JSON schema"), f"`{version}`"
        )

    def test_public_sample_and_fixtures_target_a_supported_manifest_contract(self) -> None:
        schema_version = self.integer_constant(APP_CONTRACT, "APP_MANIFEST_SCHEMA_VERSION")
        sdk_major, sdk_minor = self.sdk_contract_version()
        fixtures = sorted((ROOT / "sdk/rust/fixtures/manifests").glob("*.json"))
        self.assertTrue(fixtures, "expected checked-in SDK manifest fixtures")
        sample_root = ROOT / "samples/hello-nagi"
        samples = (sample_root / "manifest.json", sample_root / "manifest-v1.json")
        for manifest_path in (*samples, *fixtures):
            with self.subTest(manifest=manifest_path.relative_to(ROOT)):
                manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
                self.assertIs(type(manifest["schemaVersion"]), int)
                self.assertEqual(manifest["schemaVersion"], schema_version)
                requested = manifest["sdkContractVersion"]
                self.assertIs(type(requested["major"]), int)
                self.assertIs(type(requested["minor"]), int)
                self.assertEqual(requested["major"], sdk_major)
                self.assertGreaterEqual(requested["minor"], 0)
                self.assertLessEqual(requested["minor"], sdk_minor)

    def test_generated_bindings_use_the_documented_idl_revision(self) -> None:
        idl = (ROOT / "idl/application.nidl").read_text(encoding="utf-8")
        revision = re.search(r"^service\s+application@(\d+)\s*\{", idl, re.MULTILINE)
        self.assertIsNotNone(revision, "missing application service revision")
        generated = ROOT / "sdk/rust/src/generated.rs"
        version = self.integer_constant(generated, "APPLICATION_SERVICE_VERSION")
        self.assertEqual(version, int(revision[1]))
        self.assertEqual(
            self.documented_version("Generated application bindings"), f"`application@{version}`"
        )

    def test_wire_envelopes_match_their_own_version_rows(self) -> None:
        protocols = (
            ("SDK IPC envelope", "sdk/rust/src/app_contract/ipc.rs", "IPC_PROTOCOL_VERSION"),
            ("Typed Action IPC", "crates/nagi-action-ipc/src/lib.rs", "PROTOCOL_VERSION"),
        )
        for contract, source, constant in protocols:
            with self.subTest(contract=contract):
                version = self.integer_constant(ROOT / source, constant)
                self.assertEqual(self.documented_version(contract), f"`{version}`")

    def test_carrier_and_registered_service_use_distinct_version_sources(self) -> None:
        carrier = (ROOT / "crates/nagi-nipc-v1-stream/src/lib.rs").read_text(encoding="utf-8")
        self.assertRegex(carrier, r"if\s+version\s*!=\s*IPC_PROTOCOL_VERSION")
        service = (ROOT / "crates/nagi-service-contract/src/model.rs").read_text(encoding="utf-8")
        self.assertRegex(
            service,
            r"pub fn supports_version\(&self, version: ContractVersion\) -> bool \{"
            r"\s*self\.versions\.contains\(&version\)",
        )
        self.assertEqual(
            self.documented_version("Registered service contract"), "Per-service version"
        )

    def test_xapp_container_format_matches_the_package_reader(self) -> None:
        source = ROOT / "user/nagi-package/src/lib.rs"
        version = self.integer_constant(source, "FORMAT_VERSION")
        self.assertEqual(self.documented_version("XAPP package container"), f"`{version}`")

    def test_portable_sample_has_its_own_napp_payload_revision(self) -> None:
        source = (ROOT / "sdk/rust/src/lib.rs").read_text(encoding="utf-8")
        header = re.search(r'HELLO_EXECUTABLE[^=]*= b"NAPP\\x([0-9a-fA-F]{2})', source)
        self.assertIsNotNone(header, "expected a versioned NAPP sample payload")
        version = int(header[1], 16)
        self.assertEqual(self.documented_version("NAPP sample payload"), f"`{version}`")

        loader = ROOT / "user/nagi-init/src/m16_package.rs"
        entry = re.search(
            r"^fn execute_napp\(.*?^}",
            loader.read_text(encoding="utf-8"),
            re.MULTILINE | re.DOTALL,
        )
        self.assertIsNotNone(entry, "expected M16 NAPP consumer")
        version_check = re.search(r"executable\[4\]\s*!=\s*(\d+)", entry[0])
        self.assertIsNotNone(version_check, "M16 must check the NAPP revision")
        self.assertEqual(int(version_check[1]), version)

    def test_installer_inventory_and_journal_have_independent_version_rows(self) -> None:
        source = ROOT / "tools/nagi-installer/src/state.rs"
        schemas = (
            ("Installer inventory schema", "INVENTORY_SCHEMA_VERSION"),
            ("Installer journal schema", "JOURNAL_SCHEMA_VERSION"),
        )
        for contract, schema in schemas:
            with self.subTest(contract=contract):
                version = self.integer_constant(source, schema)
                self.assertEqual(self.documented_version(contract), f"`{version}`")

    def test_fingerprints_use_a_separate_version_from_installer_records(self) -> None:
        source = ROOT / "tools/nagi-cli/src/development/fingerprint.rs"
        version = self.integer_constant(source, "FINGERPRINT_SCHEMA_VERSION")
        self.assertEqual(self.documented_version("Build fingerprint document"), f"`{version}`")
        self.assertRegex(
            source.read_text(encoding="utf-8"),
            r"if\s+document\.schema_version\s*!=\s*FINGERPRINT_SCHEMA_VERSION",
        )

    def test_release_manifest_and_image_sidecar_have_separate_versions(self) -> None:
        source = (ROOT / "tools/nagi-release/release.py").read_text(encoding="utf-8")
        artifact = re.search(r"^SCHEMA_VERSION\s*=\s*(\d+)$", source, re.MULTILINE)
        sidecar = re.search(r'if fields\["format_version"\] != "(\d+)":', source)
        self.assertIsNotNone(artifact, "expected numbered release manifest schema")
        self.assertIsNotNone(sidecar, "expected numbered image build provenance")
        self.assertEqual(self.documented_version("Release artifact manifest"), f"`{artifact[1]}`")
        self.assertEqual(
            self.documented_version("Release image build provenance"), f"`{sidecar[1]}`"
        )

    def test_slot_manifest_and_update_bundle_have_separate_version_rows(self) -> None:
        contents = (ROOT / "crates/nagi-slot-manifest/src/lib.rs").read_text(encoding="utf-8")
        slot_header = re.search(
            r'const HEADER:\s*&\[u8\]\s*=\s*b"nagi-slot-manifest (\d+)";', contents,
        )
        bundle_magic = re.search(
            r'const BUNDLE_MAGIC:\s*\[u8;\s*8\]\s*=\s*\*b"NAGIUPD(\d+)";', contents,
        )
        self.assertIsNotNone(slot_header, "expected a version in the slot manifest header")
        self.assertIsNotNone(bundle_magic, "expected a version in the update bundle magic")
        self.assertEqual(
            self.documented_version("System slot manifest"), f"`{slot_header[1]}`"
        )
        self.assertEqual(
            self.documented_version("System update bundle"), f"`{bundle_magic[1]}`"
        )

    def test_installed_package_digest_index_has_its_own_version_row(self) -> None:
        source = ROOT / "user/nagi-init-package-provider/src/linux_package_persistence.rs"
        contents = source.read_text(encoding="utf-8")
        filename = re.search(
            r'const INDEX_NAME:\s*&str\s*=\s*"package-digest-index\.v(\d+)";', contents,
        )
        magic = re.search(
            r'const INDEX_MAGIC:\s*&\[u8;\s*8\]\s*=\s*b"NGPKIDX(\d+)";', contents,
        )
        self.assertIsNotNone(filename, "expected a versioned package digest index filename")
        self.assertIsNotNone(magic, "expected a versioned package digest index header")
        self.assertEqual(filename[1], magic[1])
        self.assertEqual(
            self.documented_version("Installed package digest index"), f"`{filename[1]}`"
        )


if __name__ == "__main__":
    unittest.main()
