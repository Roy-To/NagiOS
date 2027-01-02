#!/usr/bin/env python3
"""Reserve one M28 real-AI measurement pair for a PR head commit."""

from __future__ import annotations

import json
import os
import re
import sys
from urllib.error import HTTPError, URLError
from urllib.parse import urlencode
from urllib.request import Request, urlopen


_SHA256 = re.compile(r"\A[0-9a-f]{40}\Z")


def status_context(pull_request: int) -> str:
    if not isinstance(pull_request, int) or isinstance(pull_request, bool) or pull_request < 1:
        raise ValueError("pull request number must be a positive integer")
    return f"nagi/m28-measurement-start/pr-{pull_request}"


def has_claim(statuses: object, context: str) -> bool:
    return isinstance(statuses, list) and any(
        isinstance(status, dict) and status.get("context") == context
        for status in statuses
    )


def request_json(api_url: str, token: str, method: str, path: str,
                 payload: dict[str, object] | None = None) -> object:
    body = None if payload is None else json.dumps(payload, separators=(",", ":")).encode("utf-8")
    request = Request(
        f"{api_url.rstrip('/')}/{path.lstrip('/')}",
        data=body,
        method=method,
        headers={
            "Accept": "application/vnd.github+json",
            "Authorization": f"Bearer {token}",
            "X-GitHub-Api-Version": "2022-11-28",
            "Content-Type": "application/json",
        },
    )
    try:
        with urlopen(request, timeout=20) as response:
            return json.load(response)
    except (HTTPError, URLError, TimeoutError) as error:
        raise RuntimeError(f"GitHub status API {method} failed: {type(error).__name__}") from None


def claim_once(api_url: str, repository: str, sha: str, pull_request: int,
               token: str, run_url: str) -> bool:
    if not _SHA256.fullmatch(sha):
        raise ValueError("source must be a full lowercase commit SHA")
    if not re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", repository):
        raise ValueError("repository must be owner/name")
    owner, name = repository.split("/", 1)
    if owner in {".", ".."} or name in {".", ".."}:
        raise ValueError("repository must be owner/name")
    context = status_context(pull_request)
    list_endpoint = f"repos/{repository}/commits/{sha}/statuses"
    create_endpoint = f"repos/{repository}/statuses/{sha}"

    page = 1
    while True:
        query = urlencode({"per_page": 100, "page": page})
        statuses = request_json(api_url, token, "GET", f"{list_endpoint}?{query}")
        if not isinstance(statuses, list):
            raise RuntimeError("GitHub status API returned an invalid response")
        if has_claim(statuses, context):
            return False
        if len(statuses) < 100:
            break
        page += 1

    request_json(api_url, token, "POST", create_endpoint, {
        "state": "pending",
        "context": context,
        "description": "The approved M28 measurement pair has been claimed for this PR head",
        "target_url": run_url,
    })
    return True


def finish_once(api_url: str, repository: str, sha: str, pull_request: int,
                token: str, workflow_outcome: str) -> None:
    if not _SHA256.fullmatch(sha):
        raise ValueError("source must be a full lowercase commit SHA")
    if not re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", repository):
        raise ValueError("repository must be owner/name")
    owner, name = repository.split("/", 1)
    if owner in {".", ".."} or name in {".", ".."}:
        raise ValueError("repository must be owner/name")
    state = "success" if workflow_outcome == "success" else "error"
    request_json(api_url, token, "POST", f"repos/{repository}/statuses/{sha}", {
        "state": state,
        "context": status_context(pull_request),
        "description": "The approved M28 measurement pair completed" if state == "success"
                       else "The approved M28 measurement pair did not complete successfully",
    })


def main(argv: list[str]) -> int:
    if len(argv) != 2 or argv[1] not in {"claim", "finish"}:
        print("usage: m28_measurement_claim.py claim|finish", file=sys.stderr)
        return 2
    try:
        api_url = os.environ["GITHUB_API_URL"]
        repository = os.environ["GITHUB_REPOSITORY"]
        sha = os.environ["M28_EXPECTED_SOURCE"]
        pull_request = int(os.environ["M28_PULL_REQUEST"])
        token = os.environ["GITHUB_TOKEN"]
        if argv[1] == "claim":
            claimed = claim_once(api_url, repository, sha, pull_request, token,
                                 os.environ["M28_RUN_URL"])
            if not claimed:
                raise RuntimeError("measurement already claimed for this PR head; no QEMU started")
            with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
                output.write("claimed=true\n")
            print("measurement pair claimed for this PR head")
        else:
            finish_once(api_url, repository, sha, pull_request, token,
                        os.environ.get("M28_WORKFLOW_OUTCOME", "unknown"))
            print("measurement claim finalized")
    except (KeyError, ValueError, RuntimeError) as error:
        print(str(error), file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
