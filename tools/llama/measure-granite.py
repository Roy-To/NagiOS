#!/usr/bin/env python3
"""Measure a pinned Granite model and a Linux musl llama-server on loopback."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import socket
from statistics import median
import subprocess
import tempfile
import time
import tomllib
from urllib.error import URLError
from urllib.request import ProxyHandler, Request, build_opener, urlopen

PROMPTS = (
    ("en", "In one sentence, why does ice float on water?"),
    ("ja", "氷が水に浮かぶ理由を、日本語の一文で説明してください。"),
)
LENGTH_PROMPTS = (
    ("short", PROMPTS[0][1]),
    ("long",
     ("Ice and water are forms of the same substance. "
      "Temperature changes the behavior of molecules. ") * 20 + PROMPTS[0][1]),
)
CPU_FLAGS = frozenset(("avx", "avx2", "bmi2", "f16c", "fma", "sse4_2",
                       "avx512f", "avx512bw", "avx512cd", "avx512dq", "avx512vl"))
AVX2_FLAGS = {"avx", "avx2", "bmi2", "f16c", "fma", "sse4_2"}
OPENER = build_opener(ProxyHandler({}))


def digest(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def verify_model(path, model):
    if path.stat().st_size != model["size_bytes"] or digest(path) != model["sha256"]:
        raise ValueError("Granite file does not match the model lock")


def fetch_model(cache, model):
    target = cache / model["file_name"]
    if target.exists():
        return target

    url = f'{model["repository"]}/resolve/{model["revision"]}/{model["file_name"]}'
    with tempfile.TemporaryDirectory(dir=cache, prefix=".granite-download-") as staging:
        partial = Path(staging) / target.name
        with urlopen(url, timeout=90) as source, partial.open("xb") as destination:
            remaining = model["size_bytes"]
            while chunk := source.read(1024 * 1024):
                remaining -= len(chunk)
                if remaining < 0:
                    raise ValueError("Granite download exceeds the model lock size")
                destination.write(chunk)
        verify_model(partial, model)
        try:
            os.link(partial, target)
        except FileExistsError:
            verify_model(target, model)
    return target


def response(url, payload=None, timeout=120):
    if payload is None:
        return OPENER.open(url, timeout=timeout)
    data = json.dumps(payload).encode("utf-8")
    request = Request(url, data, {"Content-Type": "application/json"})
    return OPENER.open(request, timeout=timeout)


def wait_ready(url, process):
    deadline = time.monotonic() + 180
    while (remaining := deadline - time.monotonic()) > 0:
        if process.poll() is not None:
            break
        try:
            with response(url + "/health", timeout=min(1, remaining)) as stream:
                if json.load(stream).get("status") == "ok":
                    if process.poll() is None and time.monotonic() < deadline:
                        return
                    break
        except (URLError, TimeoutError):
            pass
        time.sleep(0.05)
    if process.returncode is not None:
        raise RuntimeError(f"llama-server exited before ready ({process.returncode})")
    raise TimeoutError("llama-server did not become ready")


def completion(url, prompt, output_limit=64, capture=False):
    fragments = []
    started = time.monotonic()
    first = None
    timings = None
    with response(url + "/completion", {
        "prompt": prompt, "stream": True, "n_predict": output_limit, "temperature": 0,
        "cache_prompt": False, "seed": 1234,
    }) as stream:
        for line in stream:
            if not line.startswith(b"data:"):
                continue
            payload = line[5:].strip()
            if payload == b"[DONE]":
                break
            message = json.loads(payload)
            if timings is not None or not isinstance(message, dict):
                raise RuntimeError("invalid completion event")
            content = message.get("content", "")
            stop = message.get("stop", False)
            if not isinstance(content, str) or type(stop) is not bool:
                raise RuntimeError("invalid completion event")
            if capture:
                fragments.append(content)
            if first is None and content:
                first = time.monotonic() - started
            if stop:
                timings = message.get("timings")
                if first is None or not isinstance(timings, dict):
                    raise RuntimeError("invalid completion event")
    if timings is None:
        raise RuntimeError("completion did not contain text and final token measurements")
    input_tokens = timings.get("prompt_n")
    output_tokens = timings.get("predicted_n")
    if (type(input_tokens) is not int or input_tokens < 1
            or type(output_tokens) is not int or not 1 <= output_tokens <= output_limit):
        raise RuntimeError("invalid completion token counts")
    rate = timings.get("predicted_per_second")
    if type(rate) not in (int, float) or not 0 < rate < float("inf"):
        raise RuntimeError("invalid completion token rate")
    return {
        **({"answer": "".join(fragments)} if capture else {}),
        "first_text_seconds": round(first, 4),
        "completion_seconds": round(time.monotonic() - started, 4),
        "input_tokens": input_tokens,
        "output_tokens": output_tokens,
        "output_tokens_per_second": rate,
    }


def machine():
    cpuinfo = Path("/proc/cpuinfo").read_text().splitlines()
    cpu = next(
        line.split(":", 1)[1].strip()
        for line in cpuinfo
        if line.startswith("model name")
    )
    flag_sets = [set(line.split(":", 1)[1].split()) for line in cpuinfo
                 if line.split(":", 1)[0].strip() == "flags"]
    flags = set.intersection(*flag_sets) if flag_sets else set()
    memory = Path("/proc/meminfo").read_text().splitlines()[0].split()
    cpu_limit = Path("/sys/fs/cgroup/cpu.max")
    memory_limit = Path("/sys/fs/cgroup/memory.max")
    return {
        "system": platform.release(), "arch": platform.machine(), "cpu": cpu,
        "available_logical_cpus": len(os.sched_getaffinity(0)),
        "memory_total_kib": int(memory[1]),
        "cpu_flags": sorted(flags & CPU_FLAGS),
        "cgroup_cpu_max": cpu_limit.read_text().strip() if cpu_limit.exists() else None,
        "cgroup_memory_max": memory_limit.read_text().strip() if memory_limit.exists() else None,
    }


def memory_status(pid):
    requested = {"VmHWM", "VmRSS", "RssAnon", "RssFile", "RssShmem"}
    result = {}
    for line in Path(f"/proc/{pid}/status").read_text().splitlines():
        key, _, values = line.partition(":")
        if key in requested:
            match = re.fullmatch(r"([0-9]+)\s+kB", values.strip())
            if match is None or key in result:
                raise RuntimeError(f"invalid process memory sample for {key}")
            result[key] = int(match[1])
    if requested != result.keys():
        raise RuntimeError("invalid process memory sample: missing RSS fields")
    return result


def weight_buffers(log):
    return {
        name: float(size)
        for name, size in re.findall(r"^.*:\s+(\S+) model buffer size =\s+(\d+\.\d+) MiB$", log, re.MULTILINE)
    }


def measure(server, model, cache, threads=2, prompts=PROMPTS, output_limit=64, engine_args=(), capture=False):
    # Reserve a loopback port for selection and release it before server bind.
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        port = listener.getsockname()[1]
    url = f"http://127.0.0.1:{port}"
    args = [
        str(server), "--model", str(model), "--host", "127.0.0.1", "--port", str(port),
        "--n-gpu-layers", "0", "--threads", str(threads), "--ctx-size", "1024",
        "--parallel", "1", "--no-webui", "--no-warmup", "--log-verbosity", "4", *engine_args,
    ]
    with (cache / "llama-server.log").open("xb") as log:
        started = time.monotonic()
        process = subprocess.Popen(args, stdout=log, stderr=subprocess.STDOUT)
        try:
            wait_ready(url, process)
            ready = time.monotonic()
            ready_memory = memory_status(process.pid)
            results = []
            for label, question in prompts:
                template_request = {"messages": [{"role": "user", "content": question}]}
                with response(url + "/apply-template", template_request) as stream:
                    template = json.load(stream)
                prompt = template.get("prompt") if isinstance(template, dict) else None
                if not isinstance(prompt, str) or not prompt.strip():
                    raise RuntimeError("invalid templated prompt from llama-server")
                if capture:
                    # IBM Granite 4.2 documented non-thinking generation prefix.
                    if not prompt.rstrip().endswith(("<think>", "<think></think>")):
                        raise RuntimeError("unexpected Granite assistant prefix")
                    prompt = prompt[:prompt.rindex("<think>")] + "<think></think>"
                metrics = (completion(url, prompt, output_limit, capture=True) if capture
                           else completion(url, prompt, output_limit))
                metrics.update(prompt=label, sequence=len(results) + 1)
                results.append(metrics)
            end_memory = memory_status(process.pid)
            return {
                "server_ready_seconds": round(ready - started, 4),
                "server_peak_rss_kib": end_memory["VmHWM"],
                "ready_memory_kib": ready_memory,
                "end_memory_kib": end_memory,
                "requests": results,
            }
        finally:
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()


def summarize(samples):
    return {"median": median(samples), "min": min(samples), "max": max(samples)}


def gguf_metadata(log):
    formats = re.findall(r"^.*: file format = (.+)$", log, re.MULTILINE)
    types = re.findall(r"^.*: file type\s+= (.+)$", log, re.MULTILINE)
    versions = re.findall(r"^.*general\.quantization_version\s+[^=]+ = (\d+)$", log, re.MULTILINE)
    tensors = re.findall(r"^.*: - type\s+(\w+):\s+(\d+) tensors$", log, re.MULTILINE)
    return {
        "format": formats[0] if formats else None,
        "file_type": types[0] if types else None,
        "quantization_version": int(versions[0]) if versions else None,
        "tensor_types": {name: int(count) for name, count in tensors},
    }


def measure_matrix(configs, model, cache):
    cases = {key: [] for key in configs}
    metadata = {}
    directories = {
        (profile, threads, repeat): cache / f"{profile}-{threads}-{repeat + 1}"
        for profile, threads in configs
        for repeat in range(3)
    }
    for directory in directories.values():
        log = directory / "llama-server.log"
        if os.path.lexists(log):
            raise FileExistsError(f"measurement log already exists: {log}")
    for repeat in range(3):
        # Alternate case order and prompt order on the same runner.
        order = list(cases)
        if repeat % 2:
            order.reverse()
        for profile, threads in order:
            prompts = LENGTH_PROMPTS if repeat % 2 == 0 else LENGTH_PROMPTS[::-1]
            trial = directories[profile, threads, repeat]
            trial.mkdir(exist_ok=True)
            server, engine_args = configs[profile, threads]
            result = measure(server, model, trial, threads, prompts, 16, engine_args)
            log = (trial / "llama-server.log").read_text(errors="replace")
            result["weight_buffers_mib"] = weight_buffers(log)
            current_metadata = gguf_metadata(log)
            if metadata.setdefault(profile, current_metadata) != current_metadata:
                raise RuntimeError(f"inconsistent GGUF loader metadata for {profile}")
            cases[profile, threads].append(result)
    matrix = []
    for (profile, threads), trials in cases.items():
        line = {
            "profile": profile, "threads": threads, "trials": trials,
            "server_ready_seconds": summarize([trial["server_ready_seconds"] for trial in trials]),
            "peak_rss_kib": summarize([trial["server_peak_rss_kib"] for trial in trials]),
        }
        for label, _ in LENGTH_PROMPTS:
            matches = [request for trial in trials for request in trial["requests"]
                       if request["prompt"] == label]
            line[label] = {key: summarize([request[key] for request in matches])
                           for key in ("input_tokens", "first_text_seconds", "completion_seconds",
                                       "output_tokens", "output_tokens_per_second")}
        matrix.append(line)
    return {
        "gguf": metadata,
        "matrix": matrix,
        "thread_counts": sorted({threads for _, threads in configs}),
        "output_limit": 16,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cache", type=Path)
    parser.add_argument("--server", type=Path, required=True)
    comparison = parser.add_mutually_exclusive_group()
    comparison.add_argument("--matrix", action="store_true", help="compare thread counts and prompt sizes")
    comparison.add_argument("--compare-repack", action="store_true",
                            help="compare weight repacking on the same AVX2 executable")
    parser.add_argument("--avx2-server", type=Path, help="include verified AVX2 executable in the matrix")
    parser.add_argument("--model", type=Path, help="use a local model that matches the lock")
    args = parser.parse_args()
    if args.avx2_server and not args.matrix:
        parser.error("--avx2-server requires --matrix")
    if platform.system() != "Linux" or platform.machine() != "x86_64":
        parser.error("measurements require an x86_64 Linux host")

    def executable(path, argument):
        try:
            resolved = path.resolve(strict=True)
            if resolved.is_file() and os.access(resolved, os.X_OK):
                return resolved
        except (OSError, RuntimeError):
            pass
        parser.error(f"{argument} must name a regular executable")

    server = executable(args.server, "--server")
    avx2_server = executable(args.avx2_server, "--avx2-server") if args.avx2_server else None
    machine_info = machine()
    if (args.compare_repack or avx2_server is not None) and not AVX2_FLAGS.issubset(
        machine_info["cpu_flags"]
    ):
        parser.error("runner lacks required AVX2 profile flags")
    servers = {"baseline": server}
    if avx2_server is not None:
        servers["avx2"] = avx2_server
    executables = {
        profile: {"bytes": path.stat().st_size, "sha256": digest(path)}
        for profile, path in servers.items()
    }
    baseline = executables["baseline"]
    if avx2_server is not None and executables["avx2"]["sha256"] == baseline["sha256"]:
        parser.error("the baseline and AVX2 profiles require different executables")

    lock_path = Path(__file__).resolve().parents[2] / "third_party/models.lock"
    with lock_path.open("rb") as lock:
        model = tomllib.load(lock)["models"]["granite_4_2_3b"]
    args.cache.mkdir(parents=True, exist_ok=True)
    model_file = args.model or fetch_model(args.cache, model)
    verify_model(model_file, model)
    report = {
        "machine": machine_info, "context_tokens": 1024,
        "server_bytes": baseline["bytes"], "server_sha256": baseline["sha256"],
        "model_revision": model["revision"], "model_sha256": model["sha256"],
    }
    if args.compare_repack:
        configs = {(mode, 4): (server, (flag,)) for mode, flag in (
            ("repack", "--repack"), ("no-repack", "--no-repack"))}
        report.update(measure_matrix(configs, model_file.resolve(), args.cache))
    elif args.matrix:
        report["executables"] = executables
        configs = {(profile, threads): (binary, ()) for profile, binary in servers.items()
                   for threads in (2, 4)}
        report.update(measure_matrix(configs, model_file.resolve(), args.cache))
    else:
        report["threads"] = 2
        result = measure(server, model_file.resolve(), args.cache, threads=report["threads"])
        for request in result["requests"]:
            request["language"] = request.pop("prompt")
        report.update(result)
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
