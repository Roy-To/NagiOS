"""Exercise the E-4 bundle boundary without keys, models, or guest execution."""

import hashlib
import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import development_local_ai_bundle as bundle
from release_system_image import encode_metadata


class DevelopmentBundleTests(unittest.TestCase):
    def test_descriptor_binds_the_copied_image_and_running_system(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            geometry = root / "geometry"
            geometry.mkdir()
            data = bytes(16912384)
            image = {"sha256": hashlib.sha256(data).hexdigest(), "size_bytes": len(data)}
            (geometry / "system.raw").write_bytes(data)
            verity = {
                "algorithm": "sha256", "data_block_size": 4096, "format_version": 1,
                "hash_block_size": 4096, "hash_start_block": 4096, "num_data_blocks": 4096,
                "root_digest": "c" * 64, "salt": "d" * 64, "tree_blocks": 33,
            }
            metadata = encode_metadata({
                "schema": "nagi-system-verity-unsigned-v1",
                "system": dict(image, data_sha256="a" * 64),
                "verity": verity,
            })
            (geometry / "system-boot-metadata.unsigned.json").write_bytes(metadata)
            model = {"sha256": "a" * 64, "size_bytes": 1200}
            receipt = encode_metadata({
                "scope": "unsigned_development_e4_media_candidate",
                "signed": False, "mounted": False, "activated": False,
                "image_sha256": image["sha256"], "image_size_bytes": len(data),
                "geometry_metadata_sha256": hashlib.sha256(metadata).hexdigest(),
                "model_lock_key": "granite_4_2_3b",
                "readback": {
                    "model.gguf": model,
                    "engine-x86_64": {"sha256": "b" * 64, "size_bytes": 1600},
                    "engine-x86_64-avx2": {"sha256": "c" * 64, "size_bytes": 1800},
                },
                "verity": verity,
            })
            (root / "readback.json").write_bytes(receipt)
            lock = root / "models.lock"
            lock.write_text(
                '[models.granite_4_2_3b]\nrevision = "fixture"\nlicense_reference = "fixture"\n'
                f'sha256 = "{model["sha256"]}"\nsize_bytes = 1200\n'
            )
            system = "f" * 64
            signed = []

            def sign(preimage):
                signed.append(preimage)
                return b"s" * 64

            output = root / "output"
            output.mkdir()
            pin = hashlib.sha256(receipt).hexdigest()
            with self.assertRaisesRegex(ValueError, "receipt SHA-256"):
                bundle.stage(root, "1" * 64, lock, system, output, sign)
            self.assertEqual(list(output.iterdir()), [])
            self.assertEqual(signed, [])
            mount, descriptor = bundle.stage(root, pin, lock, system, output, sign)
            self.assertEqual(mount, (bundle.CPIO_MOUNT, 0o40755, b""))
            self.assertEqual(descriptor[:2], (bundle.CPIO_DESCRIPTOR, 0o100644))
            payload, signature = descriptor[2][:-64], descriptor[2][-64:]
            self.assertEqual(signed, [bundle.DOMAIN + payload])
            self.assertEqual(signature, b"s" * 64)
            record = json.loads(payload)
            self.assertEqual(record["system_image_sha256"], system)
            self.assertEqual(record["image"]["sha256"], image["sha256"])
            self.assertEqual(record["model"]["file"], model)
            self.assertEqual(hashlib.sha256((output / bundle.IMAGE_NAME).read_bytes()).hexdigest(),
                             image["sha256"])

    def test_stage_publishes_only_the_exact_digest_and_keeps_old_output(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / "input"
            destination = root / bundle.IMAGE_NAME
            source.write_bytes(b"media test")
            pin = hashlib.sha256(source.read_bytes()).hexdigest()
            with self.assertRaisesRegex(ValueError, "SHA-256 differs"):
                bundle.stage_verified_image(source, destination, 10, "f" * 64)
            self.assertFalse(destination.exists())
            self.assertEqual(sorted(root.iterdir()), [source])
            bundle.stage_verified_image(source, destination, 10, pin)
            self.assertEqual(destination.read_bytes(), source.read_bytes())
            self.assertEqual(destination.stat().st_mode & 0o777, 0o444)
            with self.assertRaises(FileExistsError):
                bundle.stage_verified_image(source, destination, 10, pin)
            self.assertEqual(destination.read_bytes(), b"media test")

    def test_stage_rejects_symlinks_and_wrong_size(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / "input"
            source.write_bytes(b"media test")
            link = root / "link"
            link.symlink_to(source)
            output = root / bundle.IMAGE_NAME
            with self.assertRaises(OSError):
                bundle.stage_verified_image(link, output, 10, "f" * 64)
            with self.assertRaisesRegex(ValueError, "pinned size"):
                bundle.stage_verified_image(source, output, 9, "f" * 64)
            self.assertFalse(output.exists())


if __name__ == "__main__":
    unittest.main()
