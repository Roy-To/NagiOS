"""Host comparison only. Never execute generated code or requested actions."""
import base64
import time
import socket
import subprocess
import zlib
import unicodedata
import importlib
import json
from pathlib import Path
import sys
import tempfile
import tomllib
from urllib.request import urlopen

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools/llama"))
bench = importlib.import_module("measure-granite")
from tasks import cases

MODELS = {
    "granite": tomllib.loads((ROOT / "third_party/models.lock").read_text())["models"]["granite_4_2_3b"],
    "q4": dict(repository="https://huggingface.co/Qwen/Qwen3-4B-GGUF",
                 revision="main", file_name="Qwen3-4B-Q4_K_M.gguf",
                 sha256="7485fe6f11af29433bc51cab58009521f205840f5b4ae3a32fa7f92e8534fdf5"),
    "elyza": dict(repository="https://huggingface.co/elyza/Llama-3-ELYZA-JP-8B-GGUF",
                  revision="main", file_name="Llama-3-ELYZA-JP-8B-q4_k_m.gguf",
                  sha256="91553c45080b11d95be21bb67961c9a5d2ed7556275423efaaad6df54ba9beae"),
}
for key, provider, n, digest in [
    ("q06", "unsloth", "0.6", "ac2d97712095a558e31573f62f466a3f9d93990898b0ec79d7c974c1780d524a"),
    ("q17", "unsloth", "1.7", "b139949c5bd74937ad8ed8c8cf3d9ffb1e99c866c823204dc42c0d91fa181897"),
    ("q8", "Qwen", "8", "d98cdcbd03e17ce47681435b5150e34c1417f50b5c0019dd560e4882c5745785"),
]:
    stem = f"Qwen3-{n}B"
    MODELS[key] = dict(repository=f"https://huggingface.co/{provider}/{stem}-GGUF",
                       revision="main", file_name=stem+"-Q4_K_M.gguf", sha256=digest)


def retrieve(folder, spec):
    if "size_bytes" in spec:
        return bench.fetch_model(folder, spec)
    path = folder / spec["file_name"]
    url = spec["repository"] + "/resolve/" + spec["revision"] + "/" + path.name
    with urlopen(url, timeout=120) as src, path.open("xb") as dest:
        while chunk := src.read(1024 * 1024):
            if dest.tell() + len(chunk) > 5_100_000_000:
                raise ValueError("unexpected size")
            dest.write(chunk)
    if bench.digest(path) != spec["sha256"]:
        raise ValueError("unexpected model digest")
    return path


def ask(url, name, key, question):
    if name.startswith("q"):
        question += "\n/no_think"
    request = {"messages": [{"role": "user", "content": question}]}
    with bench.response(url + "/apply-template", request) as stream:
        prompt = json.load(stream)["prompt"]
    if name == "granite":
        if not prompt.rstrip().endswith(("<think>", "<think></think>")):
            raise ValueError("unexpected Granite template")
        prompt = prompt[:prompt.rindex("<think>")] + "<think></think>"
    limit = {"P": 192, "J": 96, "O": 80, "X": 32}.get(key[0], 48)
    start = time.monotonic()
    fragments = []
    first = None
    final = None
    payload = dict(prompt=prompt, temperature=0, n_predict=limit, seed=1234,
                   stream=True, cache_prompt=False)
    with bench.response(url + "/completion", payload, timeout=600) as stream:
        for line in stream:
            if not line.startswith(b"data:") or line[5:].strip() == b"[DONE]":
                continue
            data = json.loads(line[5:])
            if data.get("content"):
                if first is None:
                    first = time.monotonic() - start
                fragments.append(data["content"])
            if data.get("stop"):
                final = data["timings"]
    if final is None:
        raise ValueError("missing timing")
    answer = "".join(fragments).split("</think>")[-1].strip()
    return dict(id=key, answer=answer, elapsed=round(time.monotonic()-start, 3),
                first=round(first, 3) if first is not None else None,
                inp=final["prompt_n"], out=final["predicted_n"], cap=limit,
                tps=round(final.get("predicted_per_second", 0), 3))


def grade(k, s, expected):
    if expected is None:
        return None  # human review or offline function checks
    if k.startswith("O"):
        try:
            return json.loads(s) == expected
        except (ValueError, RecursionError):
            return False
    value = unicodedata.normalize("NFKC", s).strip().rstrip("。.")
    return value == expected


def probe(url, name):
    # Equal token-length target rather than equal bytes for different tokenizers.
    lines = [f"部品番号{i:04}の状態は通常です。\n" for i in range(800)]
    def query(n):
        return ("記録から特別な管理記号を抜き出してください。\n" + "".join(lines[:n//2])
                + "特別な管理記号はKITE-428です。\n" + "".join(lines[n//2:n])
                + "管理記号だけを答えてください。")
    lo, hi = 1, len(lines)
    while lo < hi:
        m = (lo + hi)//2
        with bench.response(url+"/tokenize", {"content": query(m)}) as r:
            size = len(json.load(r)["tokens"])
        if size < 4250:
            lo = m+1
        else:
            hi = m
    return "X00", query(lo), "KITE-428"


def publish(row):
    raw = json.dumps(row, ensure_ascii=False, separators=(",", ":")).encode()
    print("RESULT130", base64.b64encode(zlib.compress(raw)).decode(), flush=True)


def run(name, server):
    tasks = list(cases())
    assert len(tasks) == len({k for k, _, _ in tasks}) == 130
    print("HOST130", name, json.dumps(bench.machine()))
    with tempfile.TemporaryDirectory() as temp:
        folder = Path(temp)
        for attempt in range(3):
            try:
                model = retrieve(folder, MODELS[name])
                bench.verify_model(model, dict(size_bytes=model.stat().st_size, sha256=MODELS[name]["sha256"]))
                break
            except OSError:
                if attempt == 2:
                    raise
                time.sleep(4)
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        url = f"http://127.0.0.1:{port}"
        args = [str(server), "--model", str(model), "--host", "127.0.0.1", "--port", str(port),
                "--n-gpu-layers", "0", "--threads", "4", "--ctx-size", "6144",
                "--parallel", "1", "--no-webui", "--no-warmup", "--no-repack"]
        errors = []
        with (folder / "server.log").open("xb") as log:
            start = time.monotonic()
            proc = subprocess.Popen(args, stdout=log, stderr=subprocess.STDOUT)
            try:
                bench.wait_ready(url, proc)
                print("READY130", round(time.monotonic()-start, 3))
                def measure(task):
                    k, q, expected = task
                    try:
                        row = ask(url, name, k, q)
                        row["pass"] = grade(k, row["answer"], expected)
                        publish(row)
                    except Exception as exc:
                        print("ERROR130", k, type(exc).__name__)
                        errors.append(k)
                for task in tasks:
                    if task[0].startswith("P"):
                        query = task[1].replace("関数def f(xs):のみ出力し説明・Markdown・importは不要。",
                                                "入力xsに対して次の処理を行う関数を実装してください。"
                                                "名前はf、引数はxsです。関数の本体とreturn文を含む、"
                                                "そのまま動く完全なコードを書いてください。説明・Markdown・importは不要です。")
                        measure((task[0], query, None))
                print("RSS130", bench.memory_status(proc.pid)["VmHWM"])
                print("LONGRSS130", bench.memory_status(proc.pid)["VmHWM"])
            finally:
                if proc.poll() is None:
                    proc.terminate()
                    try:
                        proc.wait(timeout=10)
                    except subprocess.TimeoutExpired:
                        proc.kill()
                        proc.wait()
        if errors:
            raise RuntimeError(errors)


if __name__ == "__main__":
    run(sys.argv[1], Path(sys.argv[2]).resolve(strict=True))
