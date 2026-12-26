"""Tests for parsing the pinned llama.cpp loader output."""

import importlib.util
import tempfile
from unittest.mock import patch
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

    def test_matrix_threads_come_from_the_cases_run(self):
        sample = {
            "server_ready_seconds": 1,
            "server_peak_rss_kib": 1,
            "requests": [
                dict(prompt=label, input_tokens=1, first_text_seconds=1, completion_seconds=1,
                     output_tokens=1, output_tokens_per_second=1)
                for label in ("short", "long")
            ],
        }

        def measure(_server, _model, trial, _threads, _prompts, _limit, _args):
            (trial / "llama-server.log").write_text("")
            return dict(sample)

        with tempfile.TemporaryDirectory() as folder, patch.object(module, "measure", measure):
            report = module.measure_matrix(
                {("repack", 4): (None, ()), ("no-repack", 4): (None, ())},
                None,
                Path(folder),
            )
        self.assertEqual(report["thread_counts"], [4])
        self.assertEqual([case["threads"] for case in report["matrix"]], [4, 4])


if __name__ == "__main__":
    unittest.main()
