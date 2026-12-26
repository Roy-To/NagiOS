"""Check that Nagi product policy is not carried by a modified kernel."""

from __future__ import annotations

from copy import deepcopy
import json
from pathlib import Path
import re
import unittest


ROOT = Path(__file__).resolve().parents[1]
PIN = ROOT / "tools/linux-boot/kernel-pins/linux-6.18.65"
KCONFIG_LINE = re.compile(r"^(CONFIG_[A-Za-z0-9_]+)=(.*)$")
KCONFIG_VALUE = re.compile(r'^(?:[ymn]|-?[0-9]+|0x[0-9A-Fa-f]+|"[^"]*")$')


def config_entries(source: str, label: str, findings: list[str]) -> dict[str, str]:
    entries: dict[str, str] = {}
    for number, raw_line in enumerate(source.splitlines(), start=1):
        line = raw_line.strip()
        if not line or line.startswith("#"):
            continue
        match = KCONFIG_LINE.fullmatch(line)
        if match is None or not KCONFIG_VALUE.fullmatch(match.group(2)):
            findings.append(f"{label}:{number}: unexpected Kconfig line")
            continue
        key, value = match.groups()
        if key in entries:
            findings.append(f"{label}:{number}: duplicate {key}")
            continue
        if key.startswith("CONFIG_NAGI_"):
            findings.append(f"{label}:{number}: Nagi-specific Kconfig {key}")
        entries[key] = value[1:-1] if value.startswith('"') else value
    return entries


def kernel_policy_findings(
    manifest: dict,
    fragment: str,
    full_config: str,
    build_script: str,
    patch_files: list[str],
) -> list[str]:
    findings: list[str] = []
    downstream_patches = manifest.get("source", {}).get("downstream_patches")
    if downstream_patches != []:
        findings.append("downstream patches must be empty")
    if patch_files:
        findings.append("kernel pin contains patch file: " + ", ".join(patch_files))
    for command in ("patch -p", "git apply", "quilt import"):
        if command in build_script:
            findings.append(f"kernel build contains patch command: {command}")

    fragment_entries = config_entries(fragment, "fragment", findings)
    checked_full_config = config_entries(full_config, "full config", findings)
    if not fragment_entries:
        findings.append("fragment must enable or set at least one upstream option")
    for key, value in fragment_entries.items():
        actual = checked_full_config.get(key)
        if actual != value:
            findings.append(
                f"full config disagrees with fragment for {key}: {actual!r} != {value!r}"
            )

    required = manifest.get("configuration", {}).get("required_symbols")
    if not isinstance(required, dict) or not required:
        findings.append("manifest must list required upstream config symbols")
    else:
        for key, value in required.items():
            actual = checked_full_config.get(key)
            if actual != value:
                findings.append(
                    f"manifest requires {key}={value}, full config has {actual!r}"
                )
    return findings


class KernelPolicyBoundaryTests(unittest.TestCase):
    def test_detector_rejects_downstream_kernel_policy(self) -> None:
        manifest = {
            "source": {"downstream_patches": []},
            "configuration": {"required_symbols": {"CONFIG_SECURITY": "y"}},
        }
        fragment = "CONFIG_SECURITY=y\n"
        full_config = "CONFIG_SECURITY=y\n"
        build_script = "make -C \"$source_root\" bzImage\n"

        mutations = (
            (
                {
                    **manifest,
                    "source": {
                        "downstream_patches": ["0001-files-policy.patch"]
                    },
                },
                fragment,
                full_config,
                build_script,
                [],
                "downstream patches",
            ),
            (
                manifest,
                fragment,
                full_config,
                build_script,
                ["0001.patch"],
                "patch file",
            ),
            (
                manifest,
                fragment,
                full_config,
                "patch -p1 < policy.diff\n",
                [],
                "patch command",
            ),
            (
                manifest,
                "CONFIG_SECURITY=y\nCONFIG_NAGI_FILES_POLICY=y\n",
                full_config,
                build_script,
                [],
                "Nagi-specific Kconfig",
            ),
            (manifest, fragment, "CONFIG_SECURITY=n\n", build_script, [], "full config"),
        )

        for (
            changed_manifest,
            changed_fragment,
            changed_full,
            changed_build,
            patches,
            expected,
        ) in mutations:
            with self.subTest(expected=expected):
                findings = kernel_policy_findings(
                    deepcopy(changed_manifest),
                    changed_fragment,
                    changed_full,
                    changed_build,
                    patches,
                )
                self.assertTrue(any(expected in finding for finding in findings), findings)

    def test_pinned_kernel_boundary_is_clean(self) -> None:
        manifest = json.loads((PIN / "manifest.json").read_text(encoding="utf-8"))
        fragment = (PIN / "nagi-x86_64.config.fragment").read_text(encoding="utf-8")
        full_config = (PIN / "x86_64.config").read_text(encoding="utf-8")
        build_script = (PIN / "build-gcc13-artifact.sh").read_text(encoding="utf-8")
        patch_files = [
            str(path.relative_to(ROOT))
            for path in sorted(PIN.rglob("*"))
            if path.is_file() and path.suffix in {".patch", ".diff"}
        ]

        findings = kernel_policy_findings(
            manifest, fragment, full_config, build_script, patch_files
        )

        self.assertEqual(findings, [], "\n".join(findings))


if __name__ == "__main__":
    unittest.main()
