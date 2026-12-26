"""Read resident memory from the exact process used in a DHCP probe."""
import argparse
import json
from pathlib import Path


def memory(path):
    values = {}
    for line in path.read_text().splitlines():
        fields = line.split()
        if fields and fields[0] in ("Rss:", "Pss:") and len(fields) == 3 and fields[2] == "kB":
            values[fields[0][:-1].lower() + "_kib"] = int(fields[1])
    if set(values) != {"rss_kib", "pss_kib"}:
        raise ValueError("RSS and PSS are required")
    return values


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("client", type=int)
    parser.add_argument("lease_ms", type=int)
    parser.add_argument("--bus", type=int)
    args = parser.parse_args()
    result = {
        "lease_ms": args.lease_ms,
        "client": memory(Path(f"/proc/{args.client}/smaps_rollup")),
    }
    if args.bus is not None:
        result["private_bus"] = memory(Path(f"/proc/{args.bus}/smaps_rollup"))
    result["total_pss_kib"] = sum(row["pss_kib"] for key, row in result.items()
                                 if key != "lease_ms")
    print(json.dumps(result, sort_keys=True))
