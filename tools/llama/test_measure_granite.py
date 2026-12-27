"""Tests for parsing the pinned llama.cpp loader output."""

import contextlib
import hashlib
import importlib.util
import io
import json
import sys
import tempfile
from unittest.mock import patch
from pathlib import Path
import unittest

SPEC = importlib.util.spec_from_file_location(
    "measure_granite", Path(__file__).with_name("measure-granite.py")
)
module = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(module)


def fixture_lock(contents):
    return {
        "file_name": "model.gguf",
        "repository": "fixture/model",
        "revision": "fixture-revision",
        "size_bytes": len(contents),
        "sha256": hashlib.sha256(contents).hexdigest(),
    }


class ModelDownloadTest(unittest.TestCase):
    def test_a_failed_download_leaves_no_partial_and_can_be_retried(self):
        content = b"synthetic model"
        locked = fixture_lock(content)
        with tempfile.TemporaryDirectory() as folder:
            cache = Path(folder)
            other = cache / "keep"
            other.write_bytes(b"existing")
            for received in (content[:-1], content + b"extra", b"x" * len(content)):
                with self.subTest(received=received), patch.object(
                    module, "urlopen", return_value=io.BytesIO(received)
                ):
                    with self.assertRaises(ValueError):
                        module.fetch_model(cache, locked)
                    self.assertEqual(list(cache.iterdir()), [other])
            with patch.object(module, "urlopen", return_value=io.BytesIO(content)):
                self.assertEqual(module.fetch_model(cache, locked).read_bytes(), content)
            self.assertEqual(other.read_bytes(), b"existing")
            self.assertEqual({file.name for file in cache.iterdir()}, {"keep", "model.gguf"})


    def test_a_download_never_overwrites_a_cache_entry_created_during_the_transfer(self):
        contents = b"synthetic model"
        locked = fixture_lock(contents)
        for concurrent in (contents, b"incompatible"):
            with self.subTest(concurrent=concurrent), tempfile.TemporaryDirectory() as folder:
                cache = Path(folder)
                target = cache / locked["file_name"]

                def download(_url, *, timeout):
                    target.write_bytes(concurrent)
                    published.append(target.stat().st_ino)
                    return io.BytesIO(contents)

                published = []

                with patch.object(module, "urlopen", side_effect=download):
                    if concurrent == contents:
                        result = module.fetch_model(cache, locked)
                        self.assertEqual(result, target)
                    else:
                        with self.assertRaisesRegex(ValueError, "model lock"):
                            module.fetch_model(cache, locked)

                self.assertEqual(target.stat().st_ino, published[0])
                self.assertEqual(target.read_bytes(), concurrent)
                self.assertEqual(list(cache.iterdir()), [target])


class MeasurementPreflightTest(unittest.TestCase):
    def test_avx2_server_without_matrix_is_rejected_before_creating_the_cache(self):
        with tempfile.TemporaryDirectory() as folder:
            cache = Path(folder) / "cache"
            args = [
                "measure-granite", str(cache), "--server", "baseline",
                "--avx2-server", "optimized",
            ]
            with (
                patch.object(sys, "argv", args),
                patch.object(module.platform, "system", return_value="Linux"),
                patch.object(module.platform, "machine", return_value="x86_64"),
                patch.object(module, "fetch_model") as fetch,
                contextlib.redirect_stderr(io.StringIO()) as diagnostic,
            ):
                with self.assertRaises(SystemExit) as exit_status:
                    module.main()
            self.assertEqual(exit_status.exception.code, 2)
            self.assertIn("--avx2-server requires --matrix", diagnostic.getvalue())
            self.assertFalse(cache.exists())
            fetch.assert_not_called()


    def test_non_executable_inputs_are_rejected_before_model_download(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            cache = root / "cache"
            baseline = root / "baseline"
            baseline.write_text("synthetic executable")
            baseline.chmod(0o700)
            nonexec = root / "nonexec"
            nonexec.write_text("not executable")
            for case in (
                ["--server", str(nonexec)],
                ["--server", str(root)],
                ["--server", str(root / "missing")],
                ["--server", str(baseline), "--matrix", "--avx2-server", str(nonexec)],
            ):
                with (
                    self.subTest(case=case),
                    patch.object(sys, "argv", ["measure-granite", str(cache), *case]),
                    patch.object(module.platform, "system", return_value="Linux"),
                    patch.object(module.platform, "machine", return_value="x86_64"),
                    patch.object(module, "fetch_model") as fetch,
                    contextlib.redirect_stderr(io.StringIO()) as diagnostic,
                ):
                    with self.assertRaises(SystemExit) as exit_status:
                        module.main()
                    self.assertEqual(exit_status.exception.code, 2)
                    self.assertIn("regular executable", diagnostic.getvalue())
                    self.assertFalse(cache.exists())
                    fetch.assert_not_called()


    def test_matrix_rejects_two_names_for_the_same_binary_before_model_download(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            cache = root / "cache"
            baseline = root / "baseline"
            optimized = root / "avx2"
            for binary in (baseline, optimized):
                binary.write_bytes(b"same synthetic binary")
                binary.chmod(0o700)
            args = [
                "measure-granite", str(cache), "--matrix", "--server", str(baseline),
                "--avx2-server", str(optimized),
            ]
            with (
                patch.object(sys, "argv", args),
                patch.object(module.platform, "system", return_value="Linux"),
                patch.object(module.platform, "machine", return_value="x86_64"),
                patch.object(module, "machine", return_value={"cpu_flags": module.AVX2_FLAGS}),
                patch.object(module, "fetch_model") as fetch,
                contextlib.redirect_stderr(io.StringIO()) as diagnostic,
            ):
                with self.assertRaises(SystemExit) as exit_status:
                    module.main()
            self.assertEqual(exit_status.exception.code, 2)
            self.assertIn("different executables", diagnostic.getvalue())
            self.assertFalse(cache.exists())
            fetch.assert_not_called()


class MeasurementEvidenceTest(unittest.TestCase):
    def test_matrix_does_not_label_inconsistent_loader_metadata_as_one_profile(self):
        configs = {("baseline", threads): (Path("baseline"), ()) for threads in (2, 4)}

        def trial(_server, _model, directory, threads, prompts, _limit, _args):
            tensor_count = 99 if inconsistent and threads == 4 else 97
            (directory / "llama-server.log").write_text(
                f"llama_model_loader: - type q4_K: {tensor_count} tensors\n"
            )
            return {
                "server_ready_seconds": 1,
                "server_peak_rss_kib": 100,
                "requests": [
                    {
                        "prompt": label,
                        "input_tokens": 8,
                        "first_text_seconds": 0.1,
                        "completion_seconds": 0.2,
                        "output_tokens": 2,
                        "output_tokens_per_second": 10,
                    }
                    for label, _ in prompts
                ],
            }

        for inconsistent in (False, True):
            with (
                self.subTest(inconsistent=inconsistent),
                tempfile.TemporaryDirectory() as folder,
                patch.object(module, "measure", side_effect=trial),
            ):
                if inconsistent:
                    with self.assertRaisesRegex(RuntimeError, "inconsistent GGUF loader metadata"):
                        module.measure_matrix(configs, Path("model.gguf"), Path(folder))
                else:
                    report = module.measure_matrix(configs, Path("model.gguf"), Path(folder))
                    self.assertEqual(report["gguf"]["baseline"]["tensor_types"], {"q4_K": 97})
                    self.assertEqual([len(case["trials"]) for case in report["matrix"]], [3, 3])

    def test_matrix_refuses_a_later_occupied_trial_before_starting_any_trial(self):
        with tempfile.TemporaryDirectory() as folder, patch.object(module, "measure") as measure:
            cache = Path(folder)
            later = cache / "avx2-4-3"
            later.mkdir()
            evidence = later / "llama-server.log"
            evidence.write_bytes(b"previous matrix evidence")
            configs = {
                ("baseline", 2): (Path("baseline"), ()),
                ("avx2", 4): (Path("avx2"), ()),
            }
            with self.assertRaises(FileExistsError):
                module.measure_matrix(configs, Path("model.gguf"), cache)
            measure.assert_not_called()
            self.assertEqual(list(cache.iterdir()), [later])
            self.assertEqual(evidence.read_bytes(), b"previous matrix evidence")

    def test_exit_during_health_probe_does_not_count_as_ready(self):
        with (
            patch.object(module.subprocess, "Popen") as spawn,
            patch.object(module, "response", return_value=io.BytesIO(b'{"status":"ok"}')),
        ):
            child = spawn.return_value
            child.returncode = 19
            child.poll.side_effect = (None, 19)
            with self.assertRaisesRegex(RuntimeError, r"exited before ready \(19\)"):
                module.wait_ready("http://unused", child)

    def test_health_response_from_a_live_child_counts_as_ready(self):
        with (
            patch.object(module.subprocess, "Popen") as spawn,
            patch.object(module, "response", return_value=io.BytesIO(b'{"status":"ok"}')),
        ):
            child = spawn.return_value
            child.poll.return_value = None
            module.wait_ready("http://unused", child)

    def test_health_observed_after_the_startup_deadline_is_not_counted(self):
        with (
            patch.object(module.subprocess, "Popen") as spawn,
            patch.object(module.time, "monotonic", side_effect=(0, 179.75, 180.1)),
            patch.object(module, "response", return_value=io.BytesIO(b'{"status":"ok"}')) as health,
        ):
            child = spawn.return_value
            child.returncode = None
            child.poll.return_value = None
            with self.assertRaisesRegex(TimeoutError, "did not become ready"):
                module.wait_ready("http://unused", child)
            health.assert_called_once_with("http://unused/health", timeout=0.25)

    def test_existing_server_log_stops_the_trial_without_overwriting_evidence(self):
        with tempfile.TemporaryDirectory() as folder:
            cache = Path(folder)
            log = cache / "llama-server.log"
            log.write_bytes(b"previous trial evidence")
            with patch.object(module.subprocess, "Popen", side_effect=RuntimeError("unexpected launch")) as spawn:
                with self.assertRaises(FileExistsError):
                    module.measure(Path("server"), Path("model.gguf"), cache)
            spawn.assert_not_called()
            self.assertEqual(log.read_bytes(), b"previous trial evidence")

    def test_a_templated_prompt_must_be_nonempty_text_before_inference(self):
        for payload in ({"prompt": []}, {"prompt": " \t"}, {"other": "value"}, []):
            with (
                self.subTest(payload=payload),
                tempfile.TemporaryDirectory() as folder,
                patch.object(module.subprocess, "Popen") as spawn,
                patch.object(module, "wait_ready"),
                patch.object(module, "memory_status", return_value={"VmHWM": 64}),
                patch.object(
                    module, "response", return_value=io.BytesIO(json.dumps(payload).encode())
                ),
                patch.object(module, "completion") as complete,
            ):
                child = spawn.return_value
                child.poll.return_value = None
                with self.assertRaisesRegex(RuntimeError, "invalid templated prompt"):
                    module.measure(
                        Path("server"), Path("model.gguf"), Path(folder), prompts=(("ja", "質問"),)
                    )
                complete.assert_not_called()
                child.terminate.assert_called_once()
                child.wait.assert_called_once_with(timeout=10)


class CompletionMeasurementTest(unittest.TestCase):
    def consume(self, *events):
        wire = io.BytesIO(b"".join(b"data: " + json.dumps(event).encode() + b"\n" for event in events))
        with patch.object(module, "response", return_value=wire):
            return module.completion("http://unused", "fixture", output_limit=2)

    def complete(self, **metrics):
        timings = {"prompt_n": 3, "predicted_n": 2, "predicted_per_second": 1.5}
        timings.update(metrics)
        return self.consume({"content": "synthetic"}, {"stop": True, "timings": timings})

    def test_completion_has_one_typed_terminal_event_after_text(self):
        text = {"content": "synthetic"}
        timings = {"prompt_n": 3, "predicted_n": 2, "predicted_per_second": 1.5}
        terminal = {"stop": True, "timings": timings}
        for events in (
            (text, {**terminal, "stop": "true"}),
            ({"content": ["not text"]}, terminal),
            (text, terminal, terminal),
            (terminal, text),
        ):
            with self.subTest(events=events):
                with self.assertRaisesRegex(RuntimeError, "invalid completion event"):
                    self.consume(*events)
        self.assertEqual(self.consume(text, terminal)["output_tokens"], 2)

    def test_final_token_counts_must_be_positive_integers_within_the_output_limit(self):
        for values in (
            {"prompt_n": True}, {"prompt_n": 0}, {"predicted_n": True},
            {"predicted_n": 1.5}, {"predicted_n": 3},
        ):
            with self.subTest(values=values):
                with self.assertRaisesRegex(RuntimeError, "invalid completion token counts"):
                    self.complete(**values)
        valid = self.complete()
        self.assertEqual((valid["input_tokens"], valid["output_tokens"]), (3, 2))


    def test_final_rate_must_be_positive_and_finite(self):
        for rate in (True, None, 0, -1, float("nan"), float("inf"), "1.5"):
            with self.subTest(rate=rate):
                with self.assertRaisesRegex(RuntimeError, "invalid completion token rate"):
                    self.complete(predicted_per_second=rate)
        self.assertEqual(self.complete()["output_tokens_per_second"], 1.5)


class MemoryMeasurementTest(unittest.TestCase):
    def test_memory_sample_requires_complete_kernel_kib_fields(self):
        valid = (
            "Name:\tllama-server\nVmHWM:\t100 kB\nVmRSS:\t96 kB\n"
            "RssAnon:\t32 kB\nRssFile:\t64 kB\nRssShmem:\t0 kB\n"
        )
        for status in (
            valid.replace("100 kB", "100 MB"),
            valid.replace("96 kB", "-1 kB"),
            valid.replace("0 kB", "1_0 kB"),
            valid.replace("RssAnon:\t32 kB\n", ""),
            valid + "VmHWM:\t100 kB\n",
        ):
            with self.subTest(status=status), patch.object(Path, "read_text", return_value=status):
                with self.assertRaisesRegex(RuntimeError, "invalid process memory sample"):
                    module.memory_status(42)
        with patch.object(Path, "read_text", return_value=valid):
            self.assertEqual(
                module.memory_status(42),
                {"VmHWM": 100, "VmRSS": 96, "RssAnon": 32, "RssFile": 64, "RssShmem": 0},
            )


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
