#!/usr/bin/env python3
"""Round-trip Hello Nagi on the host. Never install or execute the NAPP."""

import json
from pathlib import Path
import struct
import subprocess
import tempfile


ROOT = Path(__file__).resolve().parents[2]
TARGET = ROOT / "out/ndp-host/target"
SAMPLE = ROOT / "samples/hello-nagi"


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
    def run(*args, code=0):
        result = subprocess.run(args, cwd=root, capture_output=True, timeout=30,
                                stdin=subprocess.DEVNULL)
        require(result.returncode == code,
                f"{Path(args[0]).name} {args[1]} returned {result.returncode}, expected {code}")
        if code:
            require(not result.stdout and result.stderr, "invalid failure diagnostic")
        return result.stdout

    stage = root / "hello sample"
    run(stager, "--stage", stage)
    manifest = stage / "manifest.json"
    payload = stage / "hello.napp"
    original = manifest.read_bytes()
    require(original == (SAMPLE / "manifest.json").read_bytes(), "staged manifest changed")
    app = json.loads(original)
    require(app["entrypoint"] == {"kind": "portable", "target": payload.name},
            "unexpected portable entrypoint")
    data = payload.read_bytes()
    require(data[:6] == b"NAPP\x01\x01" and len(data) > 8 and
            int.from_bytes(data[6:8], "little") == len(data) - 8, "invalid M16 sample")
    run(pkg, "manifest", "validate", manifest)
    plan = json.loads(run(pkg, "plan", manifest, payload))
    target = root / "unsigned.xapp"
    legacy = root / "legacy.xapp"
    run(pkg, "build", manifest, payload, target)
    run(pkg, "build-hello", payload, legacy)
    saved = target.read_bytes()
    require(plan["package_bytes"] == len(saved) and plan["payload_bytes"] == len(data)
            and plan["overhead_bytes"] == len(saved) - len(data)
            and plan["remaining_bytes"] + len(saved) == 1_048_576, "incorrect size plan")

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
    return {"sample": "hello-nagi", "payload_bytes": len(data),
            "unsigned_package_bytes": len(saved), "host_round_trip": "passed",
            "target_acceptance": "not_run"}


def main():
    stager = build(SAMPLE, "hello-nagi-package")
    pkg = build(ROOT / "tools/nagi-pkg", "nagi-pkg")
    with tempfile.TemporaryDirectory(prefix="nagi-hello-") as temp:
        report = check(Path(temp), stager, pkg)
    print(json.dumps(report, sort_keys=True))


if __name__ == "__main__":
    main()
