"""Keep the NDP workflow's `paths` filters in step with what the NDP checks read.

The NDP workflow runs only when a listed path changes. If a test reads a file
that the filters do not list, a change to that file skips the checks that would
have caught it. This test collects the repository files the NDP checks read and
fails when the filters miss one:

- repo-relative path literals in NDP Python code (`REPO / "a" / "b"` chains and
  plain strings such as "user/nagi-ui/src") that exist in the repository;
- the source files cited as evidence in the NDP-08 tool table;
- the local crates that the Stage 1 validator build (`tools/nagi-pkg`) uses.

It also requires the `pull_request` and `push` filters to be the same list.
"""

import ast
import json
import os
import re
import shutil
import subprocess
import unittest
from pathlib import Path

from .test_tool_table import AUDIT_PATH, tool_references


REPO_ROOT = Path(__file__).resolve().parents[3]
WORKFLOW = ".github/workflows/ndp-developer-platform.yml"
NDP_ROOTS = ("tools/nagi-developer-platform", "tests/developer-platform")
VALIDATOR_CRATE = "tools/nagi-pkg"
EVENTS = ("pull_request", "push")

# A path literal that exists in the repository but is not an input of the NDP
# checks. Each entry needs a reason; keep this empty when possible.
NOT_INPUTS = {}

# `name = { path = "..." }` dependency entries. `[[bin]] path = ...` lines are
# not inline tables, so they do not match.
PATH_DEPENDENCY = re.compile(r'^\s*[A-Za-z0-9_-]+\s*=\s*\{([^}]*)\}', re.MULTILINE)
PATH_VALUE = re.compile(r'\bpath\s*=\s*"([^"]+)"')
OPTIONAL = re.compile(r'\boptional\s*=\s*true\b')


def trigger_paths(text):
    """Return {event: [patterns]} from the workflow's `on:` block.

    A small reader for this file's layout (two-space indents, block lists), so
    the test needs no YAML package.
    """
    result, event, in_paths, in_on = {}, None, False, False
    for raw in text.splitlines():
        line = raw.split(" #", 1)[0].rstrip() if not raw.lstrip().startswith("#") else ""
        if not line:
            continue
        indent = len(line) - len(line.lstrip())
        if indent == 0:
            in_on = line == "on:"
            event, in_paths = None, False
            continue
        if not in_on:
            continue
        if indent == 2:
            event, in_paths = line.strip().rstrip(":"), False
        elif indent == 4:
            in_paths = line.strip() == "paths:"
            if in_paths:
                result.setdefault(event, [])
        elif in_paths and line.strip().startswith("- "):
            result[event].append(line.strip()[2:].strip().strip("'\""))
    return result


def glob_regex(pattern):
    """GitHub filter glob: `**` crosses directories, `*` and `?` do not."""
    out, i = [], 0
    while i < len(pattern):
        if pattern.startswith("**", i):
            out.append(".*")
            i += 2
        elif pattern[i] == "*":
            out.append("[^/]*")
            i += 1
        elif pattern[i] == "?":
            out.append("[^/]")
            i += 1
        else:
            out.append(re.escape(pattern[i]))
            i += 1
    return re.compile("".join(out))


def file_covered(patterns, path):
    return any(glob_regex(p).fullmatch(path) for p in patterns)


def dir_covered(patterns, directory):
    """True when every file under `directory` matches some pattern."""
    for p in patterns:
        if p == "**":
            return True
        if p.endswith("/**"):
            prefix = p[:-3]
            if directory == prefix or directory.startswith(prefix + "/"):
                return True
    return False


def covered(patterns, path):
    target = REPO_ROOT / path
    return dir_covered(patterns, path) if target.is_dir() else file_covered(patterns, path)


def string_chain(node):
    """String parts of a `/` chain such as `REPO / "docs" / name / "x.md"`;
    None marks a part that is not a string constant."""
    if isinstance(node, ast.BinOp) and isinstance(node.op, ast.Div):
        return string_chain(node.left) + string_chain(node.right)
    if isinstance(node, ast.Constant) and isinstance(node.value, str):
        return [node.value]
    return [None]


def literal_candidates(source):
    """Path-like strings in one Python file: whole `/` chains (outermost only)
    split at non-constant parts, and plain constants that contain a slash."""
    tree = ast.parse(source)
    inner = set()
    for node in ast.walk(tree):
        if isinstance(node, ast.BinOp) and isinstance(node.op, ast.Div):
            for child in (node.left, node.right):
                if isinstance(child, ast.BinOp) and isinstance(child.op, ast.Div):
                    inner.add(id(child))
    found = set()
    for node in ast.walk(tree):
        if isinstance(node, ast.BinOp) and isinstance(node.op, ast.Div) and id(node) not in inner:
            run = []
            for part in string_chain(node) + [None]:
                if part is None:
                    if run:
                        found.add("/".join(run))
                    run = []
                else:
                    run.append(part)
        elif isinstance(node, ast.Constant) and isinstance(node.value, str):
            value = node.value
            if "/" in value and not any(c.isspace() for c in value):
                found.add(value)
    return found


def tracked_paths():
    """Files git tracks, or None when git cannot tell (then existence decides).
    Build output such as out/ndp-host is untracked, and it is not a trigger input."""
    git = shutil.which("git")
    if git is None:
        return None
    try:
        done = subprocess.run([git, "-C", str(REPO_ROOT), "ls-files", "-z"], capture_output=True,
                              timeout=60, stdin=subprocess.DEVNULL)
    except (OSError, subprocess.TimeoutExpired):
        return None
    if done.returncode != 0:
        return None
    files = {name.decode("utf-8", "replace") for name in done.stdout.split(b"\0") if name}
    dirs = {"/".join(f.split("/")[:i]) for f in files for i in range(1, f.count("/") + 1)}
    return files | dirs


def repo_path(text, tracked=None):
    """Normalized repo-relative path for an existing, tracked repository entry, else None."""
    text = text.strip().strip("/")
    if not text or text.startswith(".") or any(c in text for c in "*?[]{}<>|:\\"):
        return None
    parts = Path(text).parts
    if ".." in parts:
        return None
    target = REPO_ROOT / text
    try:
        if not target.exists() or not target.resolve().is_relative_to(REPO_ROOT.resolve()):
            return None
    except (OSError, ValueError):
        return None
    relative = Path(text).as_posix()
    if tracked is not None and relative not in tracked:
        return None
    return relative


def literal_inputs():
    """{repo path: [NDP files that name it]} outside the NDP roots."""
    inputs, tracked = {}, tracked_paths()
    for root in NDP_ROOTS:
        for path in sorted((REPO_ROOT / root).rglob("*.py")):
            if path.resolve() == Path(__file__).resolve():
                continue  # this file's strings are examples, not inputs
            names = literal_candidates(path.read_text(encoding="utf-8"))
            for name in names:
                relative = repo_path(name, tracked)
                if relative is None or relative.startswith(NDP_ROOTS) or relative in NOT_INPUTS:
                    continue
                inputs.setdefault(relative, []).append(path.relative_to(REPO_ROOT).as_posix())
    return inputs


def tool_table_inputs():
    document = AUDIT_PATH.read_text(encoding="utf-8")
    return sorted({path for _, path, _ in tool_references(document)})


def validator_crates():
    """Local crates reachable from tools/nagi-pkg through non-optional
    `path` dependencies, as repo-relative directories."""
    seen, todo = set(), [VALIDATOR_CRATE]
    while todo:
        crate = todo.pop()
        if crate in seen:
            continue
        seen.add(crate)
        manifest = (REPO_ROOT / crate / "Cargo.toml").read_text(encoding="utf-8")
        for table in PATH_DEPENDENCY.findall(manifest):
            value = PATH_VALUE.search(table)
            if value is None or OPTIONAL.search(table):
                continue
            target = os.path.normpath(os.path.join(crate, value.group(1)))
            todo.append(Path(target).as_posix())
    return sorted(seen)


def cargo_resolved_crates():
    """Local crates in Cargo's own resolve for tools/nagi-pkg, or None when
    Cargo or the offline crate cache is not available."""
    cargo = shutil.which("cargo")
    if cargo is None:
        return None
    try:
        done = subprocess.run(
            [cargo, "metadata", "--locked", "--offline", "--format-version", "1",
             "--manifest-path", str(REPO_ROOT / VALIDATOR_CRATE / "Cargo.toml")],
            capture_output=True, text=True, timeout=120, stdin=subprocess.DEVNULL)
    except (OSError, subprocess.TimeoutExpired):
        return None
    if done.returncode != 0:
        return None
    root = REPO_ROOT.resolve()
    crates = set()
    for package in json.loads(done.stdout)["packages"]:
        if package.get("source") is None:
            crate = Path(package["manifest_path"]).resolve().parent
            crates.add(crate.relative_to(root).as_posix())
    return sorted(crates)


class WorkflowPathsTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.triggers = trigger_paths((REPO_ROOT / WORKFLOW).read_text(encoding="utf-8"))
        cls.patterns = cls.triggers.get("pull_request", [])

    def assert_all_covered(self, paths, what):
        missing = [p for p in paths if not covered(self.patterns, p)]
        self.assertEqual(missing, [], "%s not in the %s `paths` filters; add them to both "
                                      "pull_request and push" % (what, WORKFLOW))

    def test_both_events_use_the_same_paths(self):
        self.assertEqual(sorted(self.triggers), sorted(EVENTS))
        self.assertTrue(self.patterns, "pull_request has no paths")
        self.assertEqual(self.triggers["push"], self.patterns)

    def test_workflow_and_ndp_roots_are_listed(self):
        self.assert_all_covered([WORKFLOW, *NDP_ROOTS], "the workflow file or NDP roots")

    def test_every_pattern_still_matches_something(self):
        stale = []
        for pattern in self.patterns:
            if pattern.endswith("/**"):
                if not (REPO_ROOT / pattern[:-3]).is_dir():
                    stale.append(pattern)
            elif not (REPO_ROOT / pattern).exists():
                stale.append(pattern)
        self.assertEqual(stale, [], "patterns that match nothing in the repository")

    def test_path_literals_in_ndp_code_are_covered(self):
        inputs = literal_inputs()
        missing = {p: users for p, users in inputs.items() if not covered(self.patterns, p)}
        self.assertEqual(missing, {}, "repository paths named in NDP code (path: files) are not "
                                      "in the %s filters; add them, or list a path that is not "
                                      "an input in NOT_INPUTS with a reason" % WORKFLOW)

    def test_tool_table_evidence_is_covered(self):
        paths = tool_table_inputs()
        self.assertTrue(paths)
        self.assert_all_covered(paths, "NDP-08 tool table evidence")

    def test_validator_crates_are_covered(self):
        crates = validator_crates()
        self.assertIn(VALIDATOR_CRATE, crates)
        self.assert_all_covered(crates, "crates of the Stage 1 validator build")

    def test_static_crate_list_matches_cargo(self):
        resolved = cargo_resolved_crates()
        if resolved is None:
            # CI installs the pinned toolchain and builds nagi-pkg first, so
            # Cargo must answer there; a skip would hide a broken check.
            self.assertNotEqual(os.environ.get("GITHUB_ACTIONS"), "true",
                                "cargo metadata failed in CI")
            self.skipTest("cargo metadata is not available offline here; the static crate "
                          "list was not cross-checked")
        self.assertEqual(validator_crates(), resolved)


class HelperTests(unittest.TestCase):
    def test_glob(self):
        self.assertTrue(file_covered(["sdk/**"], "sdk/rust/Cargo.toml"))
        self.assertTrue(file_covered(["nagi"], "nagi"))
        self.assertFalse(file_covered(["nagi"], "nagi-x"))
        self.assertFalse(file_covered(["tools/nagi-cli/src/**"], "tools/nagi-cli/Cargo.toml"))
        self.assertTrue(file_covered(["docs/*.md"], "docs/a.md"))
        self.assertFalse(file_covered(["docs/*.md"], "docs/x/a.md"))
        self.assertTrue(dir_covered(["user/nagi-ui/**"], "user/nagi-ui/src"))
        self.assertFalse(dir_covered(["user/nagi-ui/src/**"], "user/nagi-ui"))
        self.assertFalse(dir_covered(["user/nagi-ui*"], "user/nagi-ui"))

    def test_literal_candidates(self):
        source = ('A = ROOT / "docs" / "development" / "x.md"\n'
                  'B = ROOT / "user" / name / "src"\n'
                  'C = "user/nagi-ui/src"\n'
                  'D = "not a/path"\n')
        self.assertEqual(literal_candidates(source),
                         {"docs/development/x.md", "user", "src", "user/nagi-ui/src"})

    def test_untracked_paths_are_not_inputs(self):
        tracked = tracked_paths()
        if tracked is None:
            self.skipTest("git is not available")
        self.assertIn("tests/developer-platform", tracked)
        self.assertEqual(repo_path("tests/developer-platform/", tracked), "tests/developer-platform")
        self.assertIsNone(repo_path("tests/developer-platform/tooling/__pycache__", set()))

    def test_trigger_paths_reads_each_event(self):
        text = ("name: x\non:\n  pull_request:\n    branches: [main]\n    paths:\n"
                "      - a/**  # comment\n      # note\n      - 'b'\n  push:\n    paths:\n"
                "      - a/**\njobs:\n  j:\n    paths:\n      - nope\n")
        self.assertEqual(trigger_paths(text), {"pull_request": ["a/**", "b"], "push": ["a/**"]})

    def test_optional_dependencies_are_skipped(self):
        table = PATH_DEPENDENCY.findall('x = { path = "../a", optional = true }\n'
                                        'y = { path = "../b" }\n[[bin]]\npath = "src/c.rs"\n')
        self.assertEqual([PATH_VALUE.search(t).group(1) for t in table
                          if not OPTIONAL.search(t)], ["../b"])


if __name__ == "__main__":
    unittest.main()
