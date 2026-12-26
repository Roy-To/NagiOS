"""Tests for parsing the pinned llama.cpp loader output."""

import importlib.util
from pathlib import Path
import unittest

SPEC = importlib.util.spec_from_file_location(
    "measure_granite", Path(__file__).with_name("measure-granite.py")
)
module = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(module)


class LoaderMetadataTest(unittest.TestCase):
    def test_reads_fixed_width_loader_counts(self):
        log = (
            "llama_model_loader: - kv   0:               general.quantization_version u32              = 2\n"
            "llama_model_loader: - type  f32:   82 tensors\n"
            "llama_model_loader: - type q4_K:   97 tensors\n"
            "print_info: file format = GGUF V3 (latest)\n"
            "print_info: file type   = Q4_K - Medium\n"
        )
        self.assertEqual(module.gguf_metadata(log), {
            "format": "GGUF V3 (latest)",
            "file_type": "Q4_K - Medium",
            "quantization_version": 2,
            "tensor_types": {"f32": 82, "q4_K": 97},
        })

    def test_missing_metadata_does_not_discard_the_measurements(self):
        self.assertEqual(
            module.gguf_metadata("print_info: file format = GGUF V3 (latest)\n"),
            {
                "format": "GGUF V3 (latest)",
                "file_type": None,
                "quantization_version": None,
                "tensor_types": {},
            },
        )

    def test_weight_buffers_distinguish_mapping_from_repack(self):
        log = (
            "load_tensors:   CPU_Mapped model buffer size =  740.25 MiB\n"
            "load_tensors:   CPU_REPACK model buffer size = 1392.00 MiB\n"
            "llama_context:         CPU compute buffer size =    8.00 MiB\n"
        )
        self.assertEqual(module.weight_buffers(log), {
            "CPU_Mapped": 740.25,
            "CPU_REPACK": 1392.00,
        })


if __name__ == "__main__":
    unittest.main()
