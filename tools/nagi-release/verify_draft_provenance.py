#!/usr/bin/env python3
"""Verify a Minagi draft Release against reviewed files and source commit."""

import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from release import sha256_file


REPO = "Roy-To/NagiOS"
API = f"repos/{REPO}"
SIGNER = f"{REPO}/.github/workflows/release-kernel-provenance.yml"
ATTESTED = ("kernel.bzImage", "linux-6.18.65.config")
COMMIT_LINE = "Release source commit:"


def gh(*args, stdout=subprocess.PIPE):
    env = {**os.environ, "GH_HOST": "github.com", "GH_PROMPT_DISABLED": "1"}
    return subprocess.run(["gh", *args], env=env, stdout=stdout, check=True).stdout


def api(path):
    return json.loads(gh("api", f"{API}/{path}"))


def list_api(path):
    pages = json.loads(gh("api", f"{API}/{path}?per_page=100", "--paginate", "--slurp"))
    return [item for page in pages for item in page]


def check_release(release, tag, commit):
    if release["tag_name"] != tag or release["draft"] is not True:
        raise ValueError(f"Expected a draft Release for {tag}.")
    claims = [line.strip() for line in (release["body"] or "").splitlines()
              if line.strip().startswith(COMMIT_LINE)]
    if claims != [f"{COMMIT_LINE} `{commit}`"]:
        raise ValueError("Draft notes must record exactly one matching Release source commit.")


def check_tag(tag, commit):
    target = api(f"git/ref/tags/{tag}")["object"]
    if target["type"] == "tag":
        target = api(f"git/tags/{target['sha']}")["object"]
    if target["type"] != "commit" or target["sha"] != commit:
        raise ValueError(f"Tag {tag} does not resolve to the reviewed commit.")


def asset_inventory(release_id):
    assets = list_api(f"releases/{release_id}/assets")
    by_name = {asset["name"]: (asset["id"], asset["state"], asset["size"], asset["digest"])
               for asset in assets}
    if len(by_name) != len(assets):
        raise ValueError("Draft Release has duplicate asset names.")
    return by_name


def verify_draft(tag, commit, staged):
    matches = [release for release in list_api("releases")
               if release["tag_name"] == tag and release["draft"] is True]
    if len(matches) != 1:
        raise ValueError(f"Expected exactly one draft Release for {tag}.")
    release, = matches
    check_release(release, tag, commit)
    check_tag(tag, commit)
    release_id = release["id"]
    assets = asset_inventory(release_id)
    staged_names = {path.name for path in staged.iterdir() if path.is_file() and not path.is_symlink()}
    if not set(ATTESTED) <= staged_names or staged_names != set(assets):
        raise ValueError("Draft asset names must match the staged files and include the kernel and config.")

    for name, (_, state, size, digest) in sorted(assets.items()):
        path = staged / name
        if state != "uploaded" or size != path.stat().st_size or digest != f"sha256:{sha256_file(path)}":
            raise ValueError(f"{name}: Release API state, size or SHA-256 does not match staging.")

    with tempfile.TemporaryDirectory(prefix="nagi-release-verify-") as temp:
        for name, (asset_id, _, size, digest) in sorted(assets.items()):
            downloaded = Path(temp) / name
            with downloaded.open("wb") as output:
                gh("api", f"{API}/releases/assets/{asset_id}",
                   "-H", "Accept: application/octet-stream", stdout=output)
            if downloaded.stat().st_size != size or digest != f"sha256:{sha256_file(downloaded)}":
                raise ValueError(f"{name}: downloaded SHA-256 or size does not match the Release API.")
            if name in ATTESTED:
                gh("attestation", "verify", str(downloaded), "--repo", REPO,
                   "--signer-workflow", SIGNER, "--source-ref", f"refs/tags/{tag}",
                   "--source-digest", commit, stdout=sys.stdout)
            downloaded.unlink()

    check_release(api(f"releases/{release_id}"), tag, commit)
    check_tag(tag, commit)
    if assets != asset_inventory(release_id):
        raise ValueError("Draft assets changed during verification. Run the gate again.")
    return release_id, {name: value[3] for name, value in sorted(assets.items())}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("tag", help="new release tag (vMAJOR.MINOR.PATCH)")
    parser.add_argument("reviewed_sha", help="independently reviewed full commit SHA")
    parser.add_argument("staged_dir", type=Path, help="directory containing the reviewed release assets")
    args = parser.parse_args(argv)
    if (not re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+", args.tag)
            or args.tag in {"v0.1.0", "v0.1.1"}):
        parser.error("expected a new attested release tag (vMAJOR.MINOR.PATCH)")
    if not re.fullmatch(r"[0-9a-f]{40}", args.reviewed_sha):
        parser.error("reviewed_sha must be the full lowercase 40-character commit SHA")
    try:
        release_id, digests = verify_draft(args.tag, args.reviewed_sha, args.staged_dir)
    except subprocess.CalledProcessError as error:
        print(f"Release gate failed: GitHub CLI exited with status {error.returncode}.", file=sys.stderr)
        return 1
    except (OSError, KeyError, TypeError, ValueError) as error:
        print(f"Release gate failed: {error}", file=sys.stderr)
        return 1
    print(f"Verified draft {release_id} for {args.tag} at {args.reviewed_sha}.")
    for name, digest in digests.items():
        print(f"{digest}  {name}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
