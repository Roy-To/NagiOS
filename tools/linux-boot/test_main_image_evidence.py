"""Host-only tests for fixed test-bundle evidence."""
import hashlib
import json
import tempfile
import unittest
from pathlib import Path

from build_main_image import newc
from main_image_evidence import BUNDLE_FILES, evidence, require_guest_check


class EvidenceTests(unittest.TestCase):
    def test_hash_must_match_the_bytes_and_the_checkout(self):
        with tempfile.TemporaryDirectory() as tmp:
            bundle = Path(tmp)
            build = {"source": "a" * 40, "init": hashlib.sha256(b"init").hexdigest()}
            for name in BUNDLE_FILES:
                contents = (newc([("init", 0o100755, b"init")], {})
                            if name == "initramfs.cpio" else name.encode())
                (bundle / name).write_bytes(contents)
                build[name] = hashlib.sha256(contents).hexdigest()
            (bundle / "build.json").write_text(json.dumps(build))
            result = evidence(bundle, build["source"])
            self.assertEqual(result["artifacts"]["initramfs.cpio"], build["initramfs.cpio"])
            with self.assertRaises(ValueError):
                evidence(bundle, "c" * 40)
            (bundle / "system.raw").write_bytes(b"modified")
            with self.assertRaises(ValueError):
                evidence(bundle, build["source"])

    def test_host_or_unidentified_results_cannot_qualify_as_guest_checks(self):
        for scope in ("host_fixture", "product_acceptance", None):
            with self.subTest(scope=scope), self.assertRaises(ValueError):
                require_guest_check({"scope": scope, "passed": True}, {})
        with self.assertRaises(ValueError):
            require_guest_check({"scope": "development_guest", "passed": True}, {})

    def test_qualified_bundle_run_stays_a_development_guest_check(self):
        identity = {"source": "a" * 40,
                    "artifacts": {name: "b" * 64 for name in (*BUNDLE_FILES, "init")}}
        result = {**identity, "scope": "development_guest", "passed": True,
                  "criteria": {"data": True}}
        require_guest_check(result, identity)
        with self.assertRaises(ValueError):
            require_guest_check({**result, "criteria": {"data": False}}, identity)
