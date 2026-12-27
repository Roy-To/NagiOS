#!/usr/bin/env bash
set -euo pipefail

readonly kernel_version="6.18.65"
readonly cc="x86_64-linux-gnu-gcc"
readonly cxx="x86_64-linux-gnu-g++"
readonly repo_root="$(git rev-parse --show-toplevel)"
readonly pin_dir="$repo_root/tools/linux-boot/kernel-pins/linux-$kernel_version"
readonly pin_manifest="$pin_dir/manifest.json"
readonly fragment="$pin_dir/nagi-x86_64.config.fragment"
readonly previous_config="$pin_dir/x86_64.config"
readonly artifact_root="${1:?usage: build-gcc13-artifact.sh ARTIFACT_DIR [BUILD_DIR]}"
readonly run_id="${GITHUB_RUN_ID:-local}"
readonly run_attempt="${GITHUB_RUN_ATTEMPT:-1}"
readonly build_dir="${2:-${RUNNER_TEMP:-${TMPDIR:-/tmp}}/l11-4-linux-$kernel_version-gcc13-$run_id-$run_attempt}"
readonly modules_install_root="$build_dir/modules-installed"

python3 - "$artifact_root" "$build_dir" <<'PY'
import pathlib
import sys

artifact_root, build_root = (pathlib.Path(value).resolve() for value in sys.argv[1:])
if artifact_root == build_root or artifact_root in build_root.parents or build_root in artifact_root.parents:
    raise SystemExit("artifact and build directories must not overlap")
PY

export ARCH=x86
export CC="$cc"
export HOSTCC="$cc"
export HOSTCXX="$cxx"
export CROSS_COMPILE=x86_64-linux-gnu-
export LC_ALL=C
export TZ=UTC
export KBUILD_BUILD_USER=nagi
export KBUILD_BUILD_HOST=github-actions-ubuntu-24.04
export KBUILD_BUILD_VERSION=1

build_phase="initialization"

fail_receipt() {
  local status=$?
  trap - EXIT
  if ((status != 0)); then
    python3 - "$artifact_root/build-status.json" "$status" "$build_phase" <<'PY'
import json
import pathlib
import sys

path, status, phase = sys.argv[1:]
pathlib.Path(path).write_text(
    json.dumps(
        {"schema_version": 1, "status": "failed", "exit_code": int(status), "phase": phase},
        indent=2,
        sort_keys=True,
    ) + "\n",
    encoding="utf-8",
)
PY
  fi
  if [[ -d "$artifact_root" ]]; then
    python3 - "$artifact_root" <<'PY'
import os
import pathlib
import sys

root = pathlib.Path(sys.argv[1])
removed = 0
for current, directories, files in os.walk(root, topdown=True, followlinks=False):
    for name in list(directories):
        path = pathlib.Path(current) / name
        if path.is_symlink():
            path.unlink()
            directories.remove(name)
            removed += 1
    for name in files:
        path = pathlib.Path(current) / name
        if path.is_symlink():
            path.unlink()
            removed += 1
print(f"removed_artifact_stage_symlinks={removed}")
PY
    (
      cd "$artifact_root"
      find . -type f ! -name SHA256SUMS -print0 \
        | sort -z \
        | xargs -0 sha256sum > SHA256SUMS
    )
  fi
  exit "$status"
}

if [[ -L "$artifact_root" ]]; then
  echo "artifact directory must not be a symlink" >&2
  exit 2
fi
if [[ -e "$artifact_root" ]]; then
  if [[ -n "$(find "$artifact_root" -mindepth 1 -print -quit)" ]]; then
    echo "artifact directory must be empty before this build" >&2
    exit 2
  fi
else
  mkdir -p "$artifact_root"
fi
mkdir -p "$artifact_root/logs" "$artifact_root/config" "$artifact_root/boot" "$artifact_root/modules"
trap fail_receipt EXIT

run_logged() {
  local log_file="$1"
  shift
  "$@" 2>&1 | tee "$log_file"
}

sha256_file() {
  sha256sum "$1" | awk '{print $1}'
}

build_phase="read-source-pin"
mapfile -t pin_values < <(python3 - "$pin_manifest" <<'PY'
import json
import re
import sys

manifest = json.load(open(sys.argv[1], encoding="utf-8"))
version = manifest.get("selection", {}).get("version")
source = manifest.get("source", {})
configuration = manifest.get("configuration", {})
if version != "6.18.65" or source.get("version") != version:
    raise SystemExit("source pin does not identify Linux 6.18.65")
expected_url = "https://cdn.kernel.org/pub/linux/kernel/v6.x/linux-6.18.65.tar.xz"
if source.get("url") != expected_url or source.get("archive") != "linux-6.18.65.tar.xz":
    raise SystemExit("source pin URL or archive name changed")
for label, value in (
    ("source sha256", source.get("sha256")),
    ("base defconfig sha256", configuration.get("base_defconfig_sha256")),
    ("fragment sha256", configuration.get("fragment_sha256")),
    ("previous config sha256", configuration.get("full_config_sha256")),
):
    if not isinstance(value, str) or not re.fullmatch(r"[0-9a-f]{64}", value):
        raise SystemExit(f"invalid {label} in source pin")
source_size = source.get("size_bytes")
release_date = manifest.get("selection", {}).get("upstream_release_date")
if not isinstance(source_size, int) or source_size <= 0:
    raise SystemExit("invalid source archive size in source pin")
if not isinstance(release_date, str) or not re.fullmatch(r"20\d\d-\d\d-\d\d", release_date):
    raise SystemExit("invalid upstream release date in source pin")
print(source["url"])
print(source["sha256"])
print(source_size)
print(configuration["base_defconfig_sha256"])
print(configuration["fragment_sha256"])
print(configuration["full_config_sha256"])
print(release_date)
PY
)
if ((${#pin_values[@]} != 7)); then
  echo "could not read the fixed source inputs" >&2
  exit 2
fi
readonly source_url="${pin_values[0]}"
readonly source_sha256="${pin_values[1]}"
readonly source_size_bytes="${pin_values[2]}"
readonly base_defconfig_sha256="${pin_values[3]}"
readonly fragment_sha256="${pin_values[4]}"
readonly previous_config_sha256="${pin_values[5]}"
readonly source_release_date="${pin_values[6]}"
readonly build_dependencies=(
  bc binutils bison build-essential cpio curl dwarves flex gcc-13 g++-13 kmod
  libelf-dev libncurses-dev libssl-dev perl python3 rsync xz-utils
)

[[ "$(sha256_file "$fragment")" == "$fragment_sha256" ]]
[[ "$(sha256_file "$previous_config")" == "$previous_config_sha256" ]]
cp "$pin_manifest" "$artifact_root/config/previous-pin-manifest.json"
cp "$fragment" "$artifact_root/config/nagi-x86_64.config.fragment"
printf 'previous_x86_64_config_sha256=%s\n' "$previous_config_sha256" \
  > "$artifact_root/config/previous-config-sha256.txt"

build_phase="install-toolchain-and-dependencies"
run_logged "$artifact_root/logs/host-dependencies.log" sudo apt-get update
run_logged "$artifact_root/logs/host-dependencies-install.log" sudo apt-get install --no-install-recommends -y \
  bc binutils bison build-essential cpio curl dwarves flex gcc-13 g++-13 kmod libelf-dev \
  libncurses-dev libssl-dev perl python3 rsync xz-utils
{
  printf 'package\tversion\n'
  for package in "${build_dependencies[@]}"; do
    printf '%s\t%s\n' "$package" "$(dpkg-query -W -f='${Version}' "$package")"
  done
} | tee "$artifact_root/logs/build-dependencies.tsv"

build_phase="verify-toolchain"
if ! command -v "$cc" >/dev/null || ! command -v "$cxx" >/dev/null; then
  echo "GCC 13 x86_64 compiler commands are unavailable" >&2
  exit 1
fi
cc_version="$("$cc" -dumpfullversion -dumpversion)"
cc_version_text="$("$cc" --version | sed -n '1p')"
if [[ "$cc_version" != "13.3.0" ]]; then
  echo "expected GCC 13.3.0; found $cc_version" >&2
  exit 1
fi
if [[ "$(uname -m)" != "x86_64" ]]; then
  echo "expected an x86_64 runner; found $(uname -m)" >&2
  exit 1
fi
{
  printf 'runner_os=%s\n' "${ImageOS:-unknown}"
  printf 'runner_image_version=%s\n' "${ImageVersion:-unknown}"
  printf 'architecture=%s\n' "$(uname -m)"
  printf 'cc_command=%s\n' "$cc"
  printf 'cc_path=%s\n' "$(command -v "$cc")"
  printf 'cc_version=%s\n' "$cc_version"
  printf 'cc_version_text=%s\n' "$cc_version_text"
  printf 'gcc_package=%s\n' "$(dpkg-query -W -f='${Version}' gcc-13)"
  printf 'g++_package=%s\n' "$(dpkg-query -W -f='${Version}' g++-13)"
  printf 'make_version=%s\n' "$(make --version | sed -n '1p')"
  printf 'binutils_version=%s\n' "$(x86_64-linux-gnu-ld --version | sed -n '1p')"
  printf 'source_commit=%s\n' "${GITHUB_SHA:-local}"
  printf 'workflow_run_id=%s\n' "$run_id"
  printf 'workflow_run_attempt=%s\n' "$run_attempt"
} | tee "$artifact_root/logs/runner-toolchain.txt"

build_phase="download-and-verify-source"
if [[ -e "$build_dir" || -L "$build_dir" ]]; then
  echo "build directory already exists; use a new output directory" >&2
  exit 2
fi
mkdir -p "$build_dir"
readonly source_archive="$build_dir/linux-$kernel_version.tar.xz"
run_logged "$artifact_root/logs/source-download.log" curl --fail --location --retry 3 \
  --retry-connrefused --proto '=https' --tlsv1.2 --output "$source_archive" "$source_url"
if [[ "$(stat -c '%s' "$source_archive")" != "$source_size_bytes" ]]; then
  echo "source archive size does not match the fixed manifest" >&2
  exit 1
fi
printf '%s  %s\n' "$source_sha256" "$source_archive" | sha256sum --check \
  | tee "$artifact_root/logs/source-checksum.log"
run_logged "$artifact_root/logs/source-extract.log" tar --extract --xz --file "$source_archive" \
  --directory "$build_dir" --no-same-owner
readonly source_root="$build_dir/linux-$kernel_version"
if [[ ! -f "$source_root/Makefile" ]]; then
  echo "fixed source archive did not produce the expected source root" >&2
  exit 1
fi
[[ "$(sha256_file "$source_root/arch/x86/configs/x86_64_defconfig")" == "$base_defconfig_sha256" ]]

build_phase="generate-gcc13-config"
export SOURCE_DATE_EPOCH="$(date -u -d "${source_release_date}T00:00:00Z" +%s)"
export KBUILD_BUILD_TIMESTAMP="$(date -u -d "@$SOURCE_DATE_EPOCH" '+%a %b %e %T UTC %Y')"
run_logged "$artifact_root/logs/config-x86_64-defconfig.log" make -C "$source_root" x86_64_defconfig
# merge_config.sh otherwise writes to .config in the workflow's repository-root cwd.
run_logged "$artifact_root/logs/config-merge-fragment.log" env KCONFIG_CONFIG="$source_root/.config" \
  "$source_root/scripts/kconfig/merge_config.sh" \
  -m "$source_root/.config" "$fragment"
run_logged "$artifact_root/logs/config-olddefconfig.log" make -C "$source_root" olddefconfig
kernel_release="$(make -s -C "$source_root" kernelrelease)"
if [[ "$kernel_release" != "$kernel_version" ]]; then
  echo "expected kernelrelease $kernel_version; found $kernel_release" >&2
  exit 1
fi
generated_config="$source_root/.config"
generated_config_sha256="$(sha256_file "$generated_config")"
# Preserve the effective config even when a validation below rejects it.
cp -p "$generated_config" "$artifact_root/config/x86_64.config"
if ! grep -Fxq 'CONFIG_CC_IS_GCC=y' "$generated_config"; then
  echo "generated config does not identify GCC" >&2
  exit 1
fi
if ! grep -Fxq 'CONFIG_GCC_VERSION=130300' "$generated_config"; then
  echo "generated config does not identify GCC 13.3.0" >&2
  exit 1
fi
if ! grep -Fxq "CONFIG_CC_VERSION_TEXT=\"$cc_version_text\"" "$generated_config"; then
  echo "CONFIG_CC_VERSION_TEXT does not match the selected GCC" >&2
  exit 1
fi
python3 - "$fragment" "$generated_config" "$pin_manifest" <<'PY'
import json
import re
import sys

def parse(path):
    values = {}
    for line in open(path, encoding="utf-8"):
        line = line.rstrip("\n")
        match = re.fullmatch(r"(CONFIG_[A-Z0-9_]+)=(.*)", line)
        if match:
            values[match.group(1)] = match.group(2)
            continue
        match = re.fullmatch(r"# (CONFIG_[A-Z0-9_]+) is not set", line)
        if match:
            values[match.group(1)] = "n"
    return values

fragment, generated = map(parse, sys.argv[1:3])
manifest = json.load(open(sys.argv[3], encoding="utf-8"))
mismatches = {
    key: {"requested": value, "generated": generated.get(key, "<missing>")}
    for key, value in fragment.items()
    if generated.get(key) != value
}
if mismatches:
    for key, difference in sorted(mismatches.items()):
        print(f"{key}: requested {difference['requested']}, got {difference['generated']}", file=sys.stderr)
    raise SystemExit("GCC config does not preserve every requested fragment setting")
required_intent = {
    "CONFIG_DRM": "y",
    "CONFIG_DRM_VIRTIO_GPU_KMS": "y",
    "CONFIG_FB": "y",
    "CONFIG_DRM_VIRTIO_GPU": "y",
    "CONFIG_VIRTIO": "y",
    "CONFIG_VIRTIO_PCI": "y",
    "CONFIG_VIRTIO_BLK": "y",
    "CONFIG_EXT4_FS": "y",
    "CONFIG_DM_VERITY": "y",
    "CONFIG_USER_NS": "y",
}
required_intent.update(manifest["configuration"].get("required_symbols", {}))
missing = {}
for key, value in required_intent.items():
    expected = value
    if not re.fullmatch(r"(?:y|m|n|-?\d+|0x[0-9A-Fa-f]+)", expected) and not expected.startswith('"'):
        expected = json.dumps(expected)
    if generated.get(key) != expected:
        missing[key] = {"required": expected, "generated": generated.get(key, "<missing>")}
if missing:
    for key, difference in sorted(missing.items()):
        print(f"{key}: required {difference['required']}, got {difference['generated']}", file=sys.stderr)
    raise SystemExit("GCC config does not preserve all pinned and display/storage intent symbols")
print(f"validated_fragment_entries={len(fragment)}")
print(f"validated_required_symbols={len(required_intent)}")
PY
python3 - "$previous_config" "$generated_config" "$artifact_root/config/previous-config-diff.tsv" \
  "$artifact_root/config/previous-enabled-options-changed.tsv" <<'PY'
import re
import sys

def parse(path):
    values = {}
    for line in open(path, encoding="utf-8"):
        line = line.rstrip("\n")
        match = re.fullmatch(r"(CONFIG_[A-Z0-9_]+)=(.*)", line)
        if match:
            values[match.group(1)] = match.group(2)
            continue
        match = re.fullmatch(r"# (CONFIG_[A-Z0-9_]+) is not set", line)
        if match:
            values[match.group(1)] = "n"
    return values

old, new = map(parse, sys.argv[1:3])
diff_path, enabled_path = sys.argv[3:]
changes = [(key, old.get(key, "<absent>"), new.get(key, "<absent>"))
           for key in sorted(old.keys() | new.keys()) if old.get(key) != new.get(key)]
with open(diff_path, "w", encoding="utf-8", newline="\n") as stream:
    stream.write("symbol\tprevious_clang_config\tgcc13_config\n")
    for row in changes:
        stream.write("\t".join(row) + "\n")
with open(enabled_path, "w", encoding="utf-8", newline="\n") as stream:
    stream.write("symbol\tprevious_value\tgcc13_value\n")
    for key, before, after in changes:
        if before in ("y", "m") and after != before:
            stream.write(f"{key}\t{before}\t{after}\n")
print(f"previous_config_changed_symbols={len(changes)}")
print(f"previous_enabled_symbols_changed={sum(1 for _, before, after in changes if before in ('y', 'm') and after != before)}")
PY
printf '%s  %s\n' "$generated_config_sha256" "$artifact_root/config/x86_64.config" \
  | tee "$artifact_root/logs/generated-config-sha256.txt"

build_phase="build-bzimage-and-modules"
readonly jobs="$(nproc)"
run_logged "$artifact_root/logs/kernel-build.log" make -C "$source_root" -j"$jobs" bzImage modules

build_phase="install-modules"
run_logged "$artifact_root/logs/modules-install.log" make -C "$source_root" \
  INSTALL_MOD_PATH="$modules_install_root" modules_install

build_phase="validate-and-package-output"
readonly installed_module_root="$modules_install_root/lib/modules/$kernel_release"
readonly module_root="$artifact_root/modules/lib/modules/$kernel_release"
if [[ ! -s "$source_root/arch/x86/boot/bzImage" ]]; then
  echo "bzImage output is missing or empty" >&2
  exit 1
fi
if [[ ! -d "$installed_module_root" || ! -s "$installed_module_root/modules.dep" ]]; then
  echo "installed kernel modules tree or modules.dep is missing" >&2
  exit 1
fi
module_count="$(find "$installed_module_root" -type f \( -name '*.ko' -o -name '*.ko.*' \) | wc -l | tr -d ' ')"
if ((module_count == 0)); then
  echo "no loadable kernel modules were installed" >&2
  exit 1
fi
module_regular_file_count="$(find "$installed_module_root" -type f | wc -l | tr -d ' ')"
module_symlink_count="$(find "$installed_module_root" -type l | wc -l | tr -d ' ')"
mkdir -p "$module_root"
while IFS= read -r -d '' source_file; do
  relative_path="${source_file#"$installed_module_root"/}"
  destination_path="$module_root/$relative_path"
  mkdir -p "$(dirname "$destination_path")"
  cp -p "$source_file" "$destination_path"
done < <(find "$installed_module_root" -type f -print0)
module_staged_file_count="$(find "$module_root" -type f | wc -l | tr -d ' ')"
if [[ "$module_staged_file_count" != "$module_regular_file_count" ]]; then
  echo "regular module files were lost while assembling the artifact stage" >&2
  exit 1
fi
{
  printf 'regular_files_staged=%s\n' "$module_staged_file_count"
  printf 'symlinks_excluded=%s\n' "$module_symlink_count"
} | tee "$artifact_root/logs/modules-staging.txt"
install -m 0644 "$source_root/arch/x86/boot/bzImage" "$artifact_root/boot/bzImage"
install -m 0644 "$source_root/System.map" "$artifact_root/boot/System.map"
install -m 0644 "$generated_config" "$artifact_root/boot/config-$kernel_release"

python3 - "$pin_manifest" "$artifact_root" "$source_sha256" "$source_size_bytes" \
  "$source_release_date" "$generated_config_sha256" "$kernel_release" "$module_count" "$jobs" \
  "$cc" "$cc_version" "$cc_version_text" "$(dpkg-query -W -f='${Version}' gcc-13)" \
  "${ImageVersion:-unknown}" "${GITHUB_SHA:-local}" "$run_id" "$run_attempt" \
  "$(make --version | sed -n '1p')" "$(x86_64-linux-gnu-ld --version | sed -n '1p')" <<'PY'
import hashlib
import json
import pathlib
import sys
from datetime import datetime, timezone

(pin_manifest_path, artifact_root, source_sha, source_size, release_date, config_sha, kernel_release,
 module_count, jobs, cc_command, cc_version, cc_text, gcc_package, runner_image,
 source_commit, run_id, run_attempt, make_version, binutils_version) = sys.argv[1:]
pin = json.loads(pathlib.Path(pin_manifest_path).read_text(encoding="utf-8"))
artifact_root = pathlib.Path(artifact_root)
sha256 = lambda path: hashlib.sha256(path.read_bytes()).hexdigest()
dependency_versions = {}
for line in (artifact_root / "logs/build-dependencies.tsv").read_text(encoding="utf-8").splitlines()[1:]:
    package, version = line.split("\t", 1)
    dependency_versions[package] = version
module_staging = {}
for line in (artifact_root / "logs/modules-staging.txt").read_text(encoding="utf-8").splitlines():
    key, value = line.split("=", 1)
    module_staging[key] = int(value)
toolchain = {
    "runner": "ubuntu-24.04",
    "runner_image_version": runner_image,
    "architecture": "x86_64",
    "compiler_command": cc_command,
    "compiler_version": cc_version,
    "compiler_version_text": cc_text,
    "gcc13_package_version": gcc_package,
    "make_version": make_version,
    "binutils_version": binutils_version,
    "build_dependency_package_versions": dependency_versions,
    "build_jobs": int(jobs),
}
toolchain_manifest = {
    "schema_version": 1,
    "toolchain": toolchain,
    "source_commit": source_commit,
    "workflow_run_id": run_id,
    "workflow_run_attempt": int(run_attempt) if run_attempt.isdigit() else run_attempt,
}
toolchain_path = artifact_root / "toolchain-manifest.json"
toolchain_path.write_text(json.dumps(toolchain_manifest, indent=2, sort_keys=True) + "\n", encoding="utf-8")
source_date_epoch = int(datetime.strptime(release_date, "%Y-%m-%d").replace(tzinfo=timezone.utc).timestamp())
receipt = {
    "schema_version": 1,
    "status": "success",
    "kernel": {"version": kernel_release, "architecture": "x86_64", "kbuild_arch": "x86"},
    "source": {
        "archive": pin["source"]["archive"],
        "url": pin["source"]["url"],
        "upstream_release_date": release_date,
        "size_bytes": int(source_size),
        "sha256": source_sha,
    },
    "configuration": {
        "generation": pin["configuration"]["generation"],
        "base_defconfig_sha256": pin["configuration"]["base_defconfig_sha256"],
        "fragment": pin["configuration"]["fragment"],
        "fragment_sha256": pin["configuration"]["fragment_sha256"],
        "previous_clang_config_sha256": pin["configuration"]["full_config_sha256"],
        "gcc13_config_sha256": config_sha,
        "diff_from_previous": "config/previous-config-diff.tsv",
        "changed_previous_enabled_symbols": "config/previous-enabled-options-changed.tsv",
    },
    "toolchain": toolchain,
    "build": {
        "targets": ["bzImage", "modules", "modules_install"],
        "kernelrelease": kernel_release,
        "module_count": int(module_count),
        "module_regular_file_count": module_staging["regular_files_staged"],
        "module_symlink_count_excluded": module_staging["symlinks_excluded"],
        "bzimage_sha256": sha256(artifact_root / "boot/bzImage"),
        "system_map_sha256": sha256(artifact_root / "boot/System.map"),
        "installed_modules_dir": f"modules/lib/modules/{kernel_release}",
        "source_commit": source_commit,
        "workflow_run_id": run_id,
        "workflow_run_attempt": int(run_attempt) if run_attempt.isdigit() else run_attempt,
        "source_date_epoch": source_date_epoch,
        "toolchain_manifest": "toolchain-manifest.json",
        "build_dependency_versions": "logs/build-dependencies.tsv",
    },
}
(artifact_root / "build-receipt.json").write_text(
    json.dumps(receipt, indent=2, sort_keys=True) + "\n", encoding="utf-8"
)
(artifact_root / "build-status.json").write_text(
    json.dumps({"schema_version": 1, "status": "success"}, indent=2, sort_keys=True) + "\n",
    encoding="utf-8",
)
PY

build_phase="finalize-checksums"
if [[ -n "$(find "$artifact_root" -type l -print -quit)" ]]; then
  echo "artifact stage contains a symlink; upload is refused" >&2
  exit 1
fi
payload_file_count="$(find "$artifact_root" -type f ! -name SHA256SUMS | wc -l | tr -d ' ')"
(
  cd "$artifact_root"
  find . -type f ! -name SHA256SUMS -print0 \
    | sort -z \
    | xargs -0 sha256sum > SHA256SUMS
  checksum_file_count="$(wc -l < SHA256SUMS | tr -d ' ')"
  if [[ "$checksum_file_count" != "$payload_file_count" ]]; then
    echo "checksum inventory does not match the regular-file upload payload" >&2
    exit 1
  fi
  sha256sum --check SHA256SUMS
)
trap - EXIT
echo "Linux $kernel_version GCC 13 artifact generated at $artifact_root"
