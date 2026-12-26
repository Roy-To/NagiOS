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
    partial = target.with_suffix(".gguf.part")
    with urlopen(url, timeout=90) as source, partial.open("wb") as destination:
        remaining = model["size_bytes"]
        while chunk := source.read(1024 * 1024):
            remaining -= len(chunk)
            if remaining < 0:
                raise ValueError("Granite download exceeds the model lock size")
            destination.write(chunk)
    verify_model(partial, model)
    partial.replace(target)
    return target


def response(url, payload=None, timeout=120):
    if payload is None:
        return OPENER.open(url, timeout=timeout)
    data = json.dumps(payload).encode("utf-8")
    request = Request(url, data, {"Content-Type": "application/json"})
    return OPENER.open(request, timeout=timeout)


def wait_ready(url, process):
    deadline = time.monotonic() + 180
    while time.monotonic() < deadline:
        if process.poll() is not None:
            raise RuntimeError(f"llama-server exited before ready ({process.returncode})")
        try:
            with response(url + "/health", timeout=1) as stream:
                if json.load(stream).get("status") == "ok":
                    return
        except (URLError, TimeoutError):
            pass
        time.sleep(0.05)
    raise TimeoutError("llama-server did not become ready")


def completion(url, prompt, output_limit=64):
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
            if first is None and message.get("content"):
                first = time.monotonic() - started
            if message.get("stop"):
                timings = message.get("timings")
    if first is None or not timings or timings.get("predicted_n", 0) < 1:
        raise RuntimeError("completion did not contain text and final token measurements")
    return {
        "first_text_seconds": round(first, 4),
        "completion_seconds": round(time.monotonic() - started, 4),
        "input_tokens": timings["prompt_n"],
        "output_tokens": timings["predicted_n"],
        "output_tokens_per_second": timings["predicted_per_second"],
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


def measure(server, model, cache, threads=2, prompts=PROMPTS, output_limit=64):
    # Reserve a loopback port for selection and release it before server bind.
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        port = listener.getsockname()[1]
    url = f"http://127.0.0.1:{port}"
    args = [
        str(server), "--model", str(model), "--host", "127.0.0.1", "--port", str(port),
        "--n-gpu-layers", "0", "--threads", str(threads), "--ctx-size", "1024",
        "--parallel", "1", "--no-webui", "--no-warmup",
    ]
    with (cache / "llama-server.log").open("wb") as log:
        started = time.monotonic()
        process = subprocess.Popen(args, stdout=log, stderr=subprocess.STDOUT)
        try:
            wait_ready(url, process)
            ready = time.monotonic()
            results = []
            for label, question in prompts:
                template_request = {"messages": [{"role": "user", "content": question}]}
                with response(url + "/apply-template", template_request) as stream:
                    prompt = json.load(stream)["prompt"]
                metrics = completion(url, prompt, output_limit)
                metrics.update(prompt=label, sequence=len(results) + 1)
                results.append(metrics)
            status = Path(f"/proc/{process.pid}/status").read_text().splitlines()
            peak = next(int(line.split()[1]) for line in status if line.startswith("VmHWM:"))
            return {
                "server_ready_seconds": round(ready - started, 4),
                "server_peak_rss_kib": peak,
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
    if not formats or not types or not versions or not tensors:
        raise ValueError("missing GGUF format or quantization metadata in loader log")
    return {
        "format": formats[0], "file_type": types[0], "quantization_version": int(versions[0]),
        "tensor_types": {name: int(count) for name, count in tensors},
    }


def measure_matrix(servers, model, cache):
    cases = {(profile, threads): [] for profile in servers for threads in (2, 4)}
    metadata = {}
    for repeat in range(3):
        # Alternate case order and prompt order on the same runner.
        order = list(cases)
        if repeat % 2:
            order.reverse()
        for profile, threads in order:
            prompts = LENGTH_PROMPTS if repeat % 2 == 0 else LENGTH_PROMPTS[::-1]
            trial = cache / f"{profile}-{threads}-{repeat + 1}"
            trial.mkdir(exist_ok=True)
            result = measure(servers[profile], model, trial, threads, prompts, 16)
            cases[profile, threads].append(result)
            if profile not in metadata:
                log = (trial / "llama-server.log").read_text(errors="replace")
                metadata[profile] = gguf_metadata(log)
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
    return {"gguf": metadata, "matrix": matrix, "output_limit": 16}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cache", type=Path)
    parser.add_argument("--server", type=Path, required=True)
    parser.add_argument("--matrix", action="store_true", help="compare thread counts and prompt sizes")
    parser.add_argument("--avx2-server", type=Path, help="include verified AVX2 executable in the matrix")
    parser.add_argument("--model", type=Path, help="use a local model that matches the lock")
    args = parser.parse_args()
    if platform.system() != "Linux" or platform.machine() != "x86_64":
        parser.error("measurements require an x86_64 Linux host")
    lock_path = Path(__file__).resolve().parents[2] / "third_party/models.lock"
    with lock_path.open("rb") as lock:
        model = tomllib.load(lock)["models"]["granite_4_2_3b"]
    args.cache.mkdir(parents=True, exist_ok=True)
    model_file = args.model or fetch_model(args.cache, model)
    verify_model(model_file, model)
    server = args.server.resolve(strict=True)
    report = {
        "machine": machine(), "threads": 2, "context_tokens": 1024,
        "server_bytes": server.stat().st_size, "server_sha256": digest(server),
        "model_revision": model["revision"], "model_sha256": model["sha256"],
    }
    if args.avx2_server and not args.matrix:
        parser.error("--avx2-server requires --matrix")
    if args.matrix:
        servers = {"baseline": server}
        if args.avx2_server:
            required = {"avx", "avx2", "bmi2", "f16c", "fma", "sse4_2"}
            if not required.issubset(report["machine"]["cpu_flags"]):
                parser.error("runner lacks required AVX2 profile flags")
            servers["avx2"] = args.avx2_server.resolve(strict=True)
        report["executables"] = {profile: {"bytes": path.stat().st_size, "sha256": digest(path)}
                                 for profile, path in servers.items()}
        report.update(measure_matrix(servers, model_file.resolve(), args.cache))
    else:
        result = measure(server, model_file.resolve(), args.cache)
        for request in result["requests"]:
            request["language"] = request.pop("prompt")
        report.update(result)
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
