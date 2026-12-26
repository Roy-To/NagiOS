#!/usr/bin/env python3
"""Measure a pinned Granite model and a Linux musl llama-server on loopback."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import socket
import subprocess
import time
import tomllib
from urllib.error import URLError
from urllib.request import ProxyHandler, Request, build_opener, urlopen

PROMPTS = (
    ("en", "In one sentence, why does ice float on water?"),
    ("ja", "氷が水に浮かぶ理由を、日本語の一文で説明してください。"),
)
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


def completion(url, prompt):
    started = time.monotonic()
    first = None
    timings = None
    with response(url + "/completion", {
        "prompt": prompt, "stream": True, "n_predict": 64, "temperature": 0,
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
        "output_tokens": timings["predicted_n"],
        "output_tokens_per_second": timings["predicted_per_second"],
    }


def machine():
    cpu = next(
        line.split(":", 1)[1].strip()
        for line in Path("/proc/cpuinfo").read_text().splitlines()
        if line.startswith("model name")
    )
    memory = Path("/proc/meminfo").read_text().splitlines()[0].split()
    cpu_limit = Path("/sys/fs/cgroup/cpu.max")
    memory_limit = Path("/sys/fs/cgroup/memory.max")
    return {
        "system": platform.release(), "arch": platform.machine(), "cpu": cpu,
        "available_logical_cpus": len(os.sched_getaffinity(0)),
        "memory_total_kib": int(memory[1]),
        "cgroup_cpu_max": cpu_limit.read_text().strip() if cpu_limit.exists() else None,
        "cgroup_memory_max": memory_limit.read_text().strip() if memory_limit.exists() else None,
    }


def measure(server, model, cache):
    # Reserve a loopback port for selection and release it before server bind.
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        port = listener.getsockname()[1]
    url = f"http://127.0.0.1:{port}"
    args = [
        str(server), "--model", str(model), "--host", "127.0.0.1", "--port", str(port),
        "--n-gpu-layers", "0", "--threads", "2", "--ctx-size", "1024",
        "--parallel", "1", "--no-webui", "--no-warmup",
    ]
    with (cache / "llama-server.log").open("wb") as log:
        started = time.monotonic()
        process = subprocess.Popen(args, stdout=log, stderr=subprocess.STDOUT)
        try:
            wait_ready(url, process)
            ready = time.monotonic()
            results = []
            for language, question in PROMPTS:
                template_request = {"messages": [{"role": "user", "content": question}]}
                with response(url + "/apply-template", template_request) as stream:
                    prompt = json.load(stream)["prompt"]
                metrics = completion(url, prompt)
                metrics.update(language=language, sequence=len(results) + 1)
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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cache", type=Path)
    parser.add_argument("--server", type=Path, required=True)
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
    report.update(measure(server, model_file.resolve(), args.cache))
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
