#!/usr/bin/env python3
"""Round-trip Hello Nagi on the host. Never install or execute the NAPP."""

import json
import os
from pathlib import Path
import struct
import subprocess
import tempfile


ROOT = Path(__file__).resolve().parents[2]
TARGET = ROOT / "out/ndp-host/target"
SAMPLE = ROOT / "samples/hello-nagi"
MAX_PACKAGE_BYTES = 1_048_576


def require(ok, message):
    if not ok:
        raise RuntimeError(message)


def build(directory, binary):
    # Cargo reports the executable location even with a configured target triple.
    result = subprocess.run(
        ["cargo", "build", "--locked", "--offline", "--manifest-path",
         directory / "Cargo.toml", "--bin", binary, "--target-dir", TARGET,
         "--message-format=json-render-diagnostics"],
        cwd=ROOT, stdout=subprocess.PIPE, check=True, timeout=600,
    )
    for line in result.stdout.splitlines():
        event = json.loads(line)
        if (event["reason"] == "compiler-artifact"
                and event["target"]["name"] == binary and event.get("executable")):
            return Path(event["executable"])
    raise RuntimeError(f"Cargo did not report an executable for {binary}")


def check(root, stager, pkg):
    def run(*args, code=0, diagnostic=None):
        result = subprocess.run(args, cwd=root, capture_output=True, timeout=30,
                                stdin=subprocess.DEVNULL)
        require(result.returncode == code,
                f"{Path(args[0]).name} {args[1]} returned {result.returncode}, expected {code}")
        if code:
            require(not result.stdout and result.stderr and b"panicked" not in result.stderr,
                    "invalid failure diagnostic")
            if diagnostic is not None:
                require(diagnostic in result.stderr, "missing expected failure diagnostic")
        else:
            require(not result.stderr, "unexpected stderr on success")
        return result.stdout

    stage = root / "こんにちは Hello sample"
    run(stager, "--stage", stage)
    manifest = stage / "manifest.json"
    payload = stage / "hello.napp"
    original = manifest.read_bytes()
    require(original == (SAMPLE / "manifest.json").read_bytes(), "staged manifest changed")
    app = json.loads(original)
    require(app["entrypoint"] == {"kind": "portable", "target": payload.name},
            "unexpected portable entrypoint")
    data = payload.read_bytes()
    for path in (manifest, payload):
        path.chmod(0o444)
    require(data[:6] == b"NAPP\x01\x01" and len(data) > 8 and
            int.from_bytes(data[6:8], "little") == len(data) - 8, "invalid M16 sample")
    run(pkg, "manifest", "validate", manifest)
    plan = json.loads(run(pkg, "plan", manifest, payload))
    target = root / "unsigned 成果物.xapp"
    legacy = root / "legacy.xapp"
    run(pkg, "build", manifest, payload, target)
    run(pkg, "build-hello", payload, legacy)
    saved = target.read_bytes()
    require(plan["package_bytes"] == len(saved) and plan["payload_bytes"] == len(data)
            and plan["overhead_bytes"] == len(saved) - len(data)
            and plan["remaining_bytes"] + len(saved) == MAX_PACKAGE_BYTES, "incorrect size plan")

    # The legacy sample has its own surfaces and license. Compare the common
    # identity and executable, not the entire files across the two profiles.
    for path in (target, legacy):
        info = json.loads(run(pkg, "info", "--json", path))
        require((info["id"], info["version"], info["entry"], info["payload_bytes"])
                == (app["id"], app["version"], payload.name, len(data)), "identity mismatch")
        require(info["signature_bytes"] == 0 and info["grant_count"] == 0,
                "unexpected signature or grant")
        raw = path.read_bytes()
        require(raw[:4] == b"XAPP" and len(raw) >= 24, "invalid package header")
        meta, size = struct.unpack_from("<HI", raw, 8)
        require(raw[24 + meta:24 + meta + size] == data, "payload mismatch")

    run(pkg, "compare", manifest, payload, target)
    altered = root / "altered.napp"
    altered.write_bytes(data[:-1] + bytes([data[-1] ^ 1]))
    run(pkg, "compare", manifest, altered, target, code=1)
    run(pkg, "build", manifest, altered, target, code=1)
    require(target.read_bytes() == saved and manifest.read_bytes() == original
            and payload.read_bytes() == data, "existing file changed")
    # Build to fresh destinations and check each against the read-only inputs.
    for number in range(3):
        copy = root / f"再生成 {number}.xapp"
        run(pkg, "build", manifest, payload, copy)
        run(pkg, "compare", manifest, payload, copy)
        require(copy.read_bytes() == saved, "repeated build changed package bytes")

    check_rejections(root, run, pkg, data, legacy)
    check_size_boundary(root, run, pkg, manifest, plan["overhead_bytes"])
    if os.name == "posix":
        check_read_only_destination(root, run, pkg, manifest, payload)
    require(target.read_bytes() == saved and manifest.read_bytes() == original
            and payload.read_bytes() == data, "sample inputs or output changed")
    return {"sample": "hello-nagi", "payload_bytes": len(data),
            "unsigned_package_bytes": len(saved), "host_round_trip": "passed",
            "target_acceptance": "not_run"}


def check_rejections(root, run, pkg, data, existing):
    bad = root / "壊れた sample.napp"
    absent = root / "rejected sample.xapp"
    original = existing.read_bytes()
    for malformed, diagnostic in (
        (b"NOPE" + data[4:], b"not a NAPP artifact"),
        (data[:7], b"not a NAPP artifact"),
        (data[:4] + bytes([2]) + data[5:], b"unsupported M16 NAPP"),
        (data[:5] + bytes([2]) + data[6:], b"unsupported M16 NAPP"),
        (data[:6] + bytes(2), b"M16 NAPP body length"),
        (data[:-1], b"M16 NAPP body length"),
        (data + bytes(1), b"M16 NAPP body length"),
    ):
        bad.write_bytes(malformed)
        for command in ("build-hello", "build-signed-hello"):
            run(pkg, command, bad, absent, code=2, diagnostic=diagnostic)
            run(pkg, command, bad, existing, code=2, diagnostic=diagnostic)
        require(not absent.exists() and existing.read_bytes() == original
                and bad.read_bytes() == malformed, "NAPP rejection changed a file")


def check_size_boundary(root, run, pkg, manifest, overhead):
    # Generic build accepts opaque payloads. The actual sample follows the
    # M16 NAPP body limit, so use separate bytes to reach the XAPP limit.
    payload = root / "size boundary"
    output = root / "exact limit.xapp"
    exact = bytes(MAX_PACKAGE_BYTES - overhead)
    payload.write_bytes(exact)
    plan = json.loads(run(pkg, "plan", manifest, payload))
    require(plan["package_bytes"] == MAX_PACKAGE_BYTES and plan["remaining_bytes"] == 0,
            "plan rejected the exact package limit")
    run(pkg, "build", manifest, payload, output)
    info = json.loads(run(pkg, "info", "--json", output))
    require(output.stat().st_size == MAX_PACKAGE_BYTES
            and info["payload_bytes"] == len(exact), "incorrect exact-limit package")
    run(pkg, "compare", manifest, payload, output)

    payload.write_bytes(exact + bytes(1))
    oversized = root / "over limit.xapp"
    run(pkg, "plan", manifest, payload, code=1, diagnostic=b"byte limit")
    run(pkg, "build", manifest, payload, oversized, code=1, diagnostic=b"byte limit")
    require(not oversized.exists(), "oversized build created an output")
    payload.write_bytes(exact)
    run(pkg, "compare", manifest, payload, output)


def check_read_only_destination(root, run, pkg, manifest, payload):
    directory = root / "read only"
    directory.mkdir()
    directory.chmod(0o555)
    try:
        if not os.access(directory, os.W_OK):
            run(pkg, "build", manifest, payload, directory / "blocked.xapp", code=1)
            require(not list(directory.iterdir()), "failed build left destination files")
    finally:
        directory.chmod(0o755)


def main():
    stager = build(SAMPLE, "hello-nagi-package")
    pkg = build(ROOT / "tools/nagi-pkg", "nagi-pkg")
    with tempfile.TemporaryDirectory(prefix="nagi-hello-") as temp:
        report = check(Path(temp), stager, pkg)
    print(json.dumps(report, sort_keys=True))


if __name__ == "__main__":
    main()
