"""Check conversion of a fixed media readback into an unsigned E-4 preimage."""

import hashlib
import json
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import prepare_development_model_media as prepare
from release_system_image import encode_metadata


class DevelopmentPreimageTests(unittest.TestCase):
    def setUp(self):
        self.geometry = {
            "schema": "nagi-system-verity-unsigned-v1",
            "system": {"data_sha256": "a" * 64, "sha256": "e" * 64, "size_bytes": 16912384},
            "verity": {
                "algorithm": "sha256", "data_block_size": 4096, "format_version": 1,
                "hash_block_size": 4096, "hash_start_block": 4096, "num_data_blocks": 4096,
                "root_digest": "c" * 64, "salt": "d" * 64, "tree_blocks": 33,
            },
        }
        self.geometry_bytes = encode_metadata(self.geometry)
        self.receipt = {
            "scope": "unsigned_development_e4_media_candidate",
            "signed": False,
            "mounted": False,
            "activated": False,
            "image_sha256": "e" * 64,
            "image_size_bytes": 16912384,
            "geometry_metadata_sha256": hashlib.sha256(self.geometry_bytes).hexdigest(),
            "model_lock_key": "granite_fixture",
            "readback": {
                "model.gguf": {"sha256": "a" * 64, "size_bytes": 1200},
                "engine-x86_64": {"sha256": "b" * 64, "size_bytes": 1600},
                "engine-x86_64-avx2": {"sha256": "c" * 64, "size_bytes": 1800},
            },
            "verity": self.geometry["verity"],
        }

    def prepare(self, receipt_pin=None, system="f" * 64, generation=5):
        receipt = encode_metadata(self.receipt)
        return prepare.make_preimage(
            receipt, receipt_pin or hashlib.sha256(receipt).hexdigest(), self.geometry_bytes,
            system, generation, "dev-fixture", "example-license",
        )

    def test_domain_and_canonical_payload_binds_each_profile(self):
        data = self.prepare()
        domain, separator, payload = data.partition(b"\0")
        self.assertEqual(domain, b"nagi-development-model-media-v1")
        self.assertEqual(separator, b"\0")
        record = json.loads(payload)
        self.assertEqual(payload, encode_metadata(record))
        self.assertEqual(record["system_image_sha256"], "f" * 64)
        self.assertEqual(record["image"], self.geometry["system"])
        self.assertEqual(record["generation"], 5)
        self.assertEqual(record["model"]["file"], self.receipt["readback"]["model.gguf"])
        self.assertEqual(record["workers"]["baseline"], self.receipt["readback"]["engine-x86_64"])
        self.assertEqual(record["workers"]["avx2"], self.receipt["readback"]["engine-x86_64-avx2"])

    def test_fails_closed_if_readback_or_geometry_differs(self):
        with self.assertRaisesRegex(ValueError, "receipt SHA-256"):
            self.prepare(receipt_pin="1" * 64)
        self.geometry_bytes += b" "
        with self.assertRaisesRegex(ValueError, "geometry SHA-256"):
            self.prepare()
        self.geometry_bytes = self.geometry_bytes[:-1]
        self.receipt["image_size_bytes"] -= 1
        with self.assertRaisesRegex(ValueError, "does not match"):
            self.prepare()

    def test_rejects_unpinned_boot_identity_and_unexpected_payload(self):
        with self.assertRaisesRegex(ValueError, "System SHA-256"):
            self.prepare(system="unfixed-system")
        with self.assertRaisesRegex(ValueError, "generation"):
            self.prepare(generation=0)
        self.receipt["readback"]["engine-x86_64-avx2"]["size_bytes"] = True
        with self.assertRaisesRegex(ValueError, "readback payload"):
            self.prepare()


if __name__ == "__main__":
    unittest.main()
