#!/usr/bin/env python3
"""Build a Minagi x86-64 boot bundle from this checkout with a throwaway key.

This is for the scheduled main-branch QEMU check, not for releases. It uses the
release PID 1 features and the published v0.1.1 kernel. A fresh Ed25519 key
signs every product-signed input. The key lives in a private temporary
directory, is never printed and is deleted before this script exits. Its
public half replaces release/linux-0.1/public/ed25519.raw only for the build;
the original file is restored afterwards.

Output directory: kernel.bzImage, initramfs.cpio, system.raw,
data-template.raw, build.json (hashes only). The optional E-4 mode also stages
local-ai-model.raw for an explicitly selected development run. The separate
Servo mode stages servo-development.raw and signs its descriptor with a
dedicated throwaway key.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import uuid
from dataclasses import dataclass
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from boot_acceptance import _parse_newc_records  # noqa: E402
from build_dev_service_cpio import _entry  # noqa: E402
from development_local_ai_bundle import IMAGE_NAME, stage as stage_local_ai_media  # noqa: E402
from main_image_evidence import FOCUS_PAINT_MARKER, OPTIONAL_CHILD_REAPED, PACKAGE_LOGIN_WITNESS  # noqa: E402
from prepare_development_servo_media import BOOT_IMAGE as SERVO_IMAGE, stage as stage_servo_media  # noqa: E402
from system_verity_build_inputs import sha256_file  # noqa: E402
from task24_release_gate import (  # noqa: E402
    EXPECTED_MARKERS, check_rustflags, validate_login_markers, validate_marker_counts,
)

TOOLCHAIN = "nightly-2025-08-01"
TARGET = "x86_64-unknown-linux-musl"
PID1_FEATURES = (
    "linux-service-action-bridge,m10-desktop,desktop-login,system-service-readiness,"
    "production-session,linux-files-app,linux-calendar-app,linux-notes-app,linux-settings-surface"
)
PID1_CFGS = (
    "linux_boot_identity_runtime", "linux_boot_owner_registration",
    "linux_task24_owner_co_location", "linux_task24_initial_login_runtime",
    "linux_task24_notes_consumer", "linux_dev_ws10", "linux_dev_notes_performance",
    "linux_dev_system_mount",
)
# (system file, manifest, Cargo manifest, binary, features)
APPS = (
    ("login.xapp", "user/nagi-init/manifests/org.nagi.login.manifest",
     "tools/linux-boot/task24-login/Cargo.toml", "task24-login", None),
    ("notes.xapp", "user/nagi-init/manifests/org.nagi.notes.manifest",
     "user/nagi-notes/Cargo.toml", "nagi-notes-linux-product", "linux-product"),
    ("files.xapp", None, "apps/nagi-files/Cargo.toml", "nagi-files-linux-product", "linux-product"),
    ("settings.xapp", "apps/nagi-settings/manifests/org.nagi.settings.manifest",
     "apps/nagi-settings/Cargo.toml", "nagi-settings", "linux-settings-product"),
    ("calendar.xapp", "user/nagi-init/manifests/org.nagi.calendar.manifest",
     "user/nagi-calendar/Cargo.toml", "nagi-calendar-product", None),
)
HOME_APP = ("home.xapp", "user/nagi-init/manifests/org.nagi.home.manifest",
            "user/nagi-home-search/Cargo.toml", "nagi-home-product", "linux-product-entry")
HOME_SEARCH_MANIFEST = "user/nagi-init/manifests/org.nagi.home.search-dev.manifest"
SDK_SAMPLE_PACKAGE = "hello-nagi-dev.xapp"
SDK_SAMPLE_MANIFEST = "samples/hello-nagi/manifest-linux-dev.manifest"
SDK_SAMPLE_BINARY = "hello-nagi-guest"
# Development only: a client that takes the place of the Files executable and
# sends requests that Files must not get away with. Package ID, manifest and
# PID 1 stay those of the product.
FILES_IDENTITY_PROBE = ("nagi-files-linux-identity-probe", "linux-identity-probe")
FILES_IDENTITY_PROBE_MARKER = b"idprobe-"
TERMINAL_APP = ("terminal.xapp", "user/nagi-init/manifests/org.nagi.terminal.manifest",
                "user/nagi-terminal/Cargo.toml", "nagi-terminal-product", "linux-product-entry")
IDENTITY_EXECUTABLE = "task24-identity-ready.elf"
CATALOG_DOMAIN = b"Nagi Linux boot system service catalog v1\0"
SYSTEM_DOMAIN = b"nagi-system-boot-metadata-v1\0"
SELECTION_DOMAIN = b"nagi-data-selection-v1\0"
KEY_FILE = Path("release/linux-0.1/public/ed25519.raw")
DATA_TEMPLATE_BYTES = 128 * 1024 * 1024
SERVO_KEY_ENV = "NAGI_LINUX_DEVELOPMENT_SERVO_PUBLIC_KEY_HEX"
SERVO_MEDIA_MARKERS = (b"NAGI_DEV_SERVO_MEDIA_VERIFIED", b"NAGI_DEV_SERVO_MEDIA_UNAVAILABLE")


def run(argv, **kwargs) -> subprocess.CompletedProcess:
    return subprocess.run([str(part) for part in argv], check=True, **kwargs)


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


class Signer:
    """Throwaway Ed25519 key. Only signatures and the public key leave it."""

    def __init__(self) -> None:
        self.directory = Path(tempfile.mkdtemp(prefix="minagi-test-key-"))
        self.key = self.directory / "key.pem"
        try:
            run(["openssl", "genpkey", "-algorithm", "ED25519", "-out", self.key],
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            der = run(["openssl", "pkey", "-in", self.key, "-pubout", "-outform", "DER"],
                      capture_output=True).stdout
        except BaseException:
            self.close()
            raise
        self.public = der[-32:]

    def sign(self, message: bytes) -> bytes:
        payload = self.directory / "message"
        payload.write_bytes(message)
        signature = run(["openssl", "pkeyutl", "-sign", "-rawin", "-inkey", self.key,
                         "-in", payload], capture_output=True).stdout
        payload.unlink()
        if len(signature) != 64:
            raise RuntimeError("OpenSSL returned an invalid Ed25519 signature")
        return signature

    def close(self) -> None:
        shutil.rmtree(self.directory, ignore_errors=True)


def cargo_build(repo: Path, manifest: str, binary: str, features, env: dict, extra=()) -> Path:
    command = ["cargo", f"+{TOOLCHAIN}", "build" if not extra else "rustc",
               "--manifest-path", repo / manifest, "--locked", "--release", "--target", TARGET,
               "--bin", binary, "--message-format=json-render-diagnostics"]
    if features:
        command += ["--no-default-features", "--features", features] if extra else ["--features", features]
    if extra:
        command += ["--", *extra]
    result = run(command, cwd=repo, env=env, stdout=subprocess.PIPE, text=True)
    paths = [record["executable"] for record in map(json.loads, result.stdout.splitlines())
             if record.get("reason") == "compiler-artifact" and record.get("executable")
             and record["target"]["name"] == binary]
    if len(paths) != 1:
        raise RuntimeError(f"expected one {binary} executable, got {len(paths)}")
    return Path(paths[0])


def app_packages(include_home: bool, include_terminal: bool = False, *,
                 home_search_acceptance: bool = False):
    home_app = (HOME_APP[0], HOME_SEARCH_MANIFEST, *HOME_APP[2:]) if home_search_acceptance else HOME_APP
    packages = (*APPS, home_app) if include_home else APPS
    return (*packages, TERMINAL_APP) if include_terminal else packages


def build_sdk_sample(repo: Path, work: Path, env: dict) -> Path:
    project = work / "sdk-sample"
    run(["cargo", f"+{TOOLCHAIN}", "init", "--name", SDK_SAMPLE_BINARY,
         "--edition", "2021", "--vcs", "none", project], cwd=work, env=env)
    shutil.copyfile(repo / "tests/m21-sdk-host/fixtures/linux_guest.rs", project / "src/main.rs")
    manifest = project / "Cargo.toml"
    run(["cargo", f"+{TOOLCHAIN}", "add", "--offline", "--manifest-path", manifest,
         "--path", repo / "sdk/rust"], cwd=work, env=env)
    return cargo_build(project, "Cargo.toml", SDK_SAMPLE_BINARY, None, env)


def build_executables(
    repo: Path, work: Path, public_key: Path, *, include_home: bool = False,
    notification_reboot: bool = False, home_notification_display: bool = False,
    home_focus_witness: bool = False,
    package_bootstrap_interrupt: bool = False, include_terminal: bool = False, sdk_sample: bool = False,
    optional_child_failure: bool = False,
    local_ai_media: bool = False, home_search_acceptance: bool = False,
    reuse_builtin_apps: bool = False, reuse_boot_identity: bool = False,
    development_ab_identity: bool = False, servo_public_key: bytes | None = None,
    files_identity_probe: bool = False,
) -> dict[str, Path]:
    if files_identity_probe and (
        include_home or include_terminal or sdk_sample or notification_reboot
        or home_notification_display or package_bootstrap_interrupt or local_ai_media
        or reuse_builtin_apps or reuse_boot_identity or development_ab_identity
        or servo_public_key is not None
    ):
        raise ValueError("the Files identity probe requires a separate base development image")
    if optional_child_failure and not sdk_sample:
        raise ValueError("the optional child failure requires the development SDK sample")
    if servo_public_key is not None:
        if local_ai_media:
            raise ValueError("Servo and E-4 use the same dedicated disk slot")
        if len(servo_public_key) != 32 or servo_public_key == public_key.read_bytes():
            raise ValueError("Servo requires a separate Ed25519 public key")
    if home_search_acceptance and (not include_home or include_terminal or sdk_sample
                                   or notification_reboot or home_notification_display
                                   or package_bootstrap_interrupt or local_ai_media or reuse_builtin_apps
                                   or reuse_boot_identity):
        raise ValueError("use a separate Home Search development image")
    if local_ai_media and (not include_home or include_terminal or sdk_sample
                           or notification_reboot or home_notification_display
                           or package_bootstrap_interrupt):
        raise ValueError("E-4 media requires a separate Home development run")
    if sdk_sample and (include_terminal or package_bootstrap_interrupt
                       or notification_reboot or home_notification_display):
        raise ValueError("the SDK sample requires a separate development run")
    if home_notification_display and (not include_home or notification_reboot):
        raise ValueError("Home notification display needs Home without the reboot probe")
    if home_focus_witness and (not home_notification_display or include_terminal):
        raise ValueError("Focus witness requires the Home notification five-app image")
    if notification_reboot and not include_home:
        raise ValueError("the notification reboot fixture requires the development Home image")
    if package_bootstrap_interrupt and (include_home or include_terminal):
        raise ValueError("the package bootstrap interruption fixture requires the base image")
    sysroot = run(["rustc", f"+{TOOLCHAIN}", "--print", "sysroot"], capture_output=True,
                  text=True).stdout.strip()
    libdir = run(["rustc", f"+{TOOLCHAIN}", "--print", "target-libdir", "--target", TARGET],
                 capture_output=True, text=True).stdout.strip()
    base = {key: value for key, value in os.environ.items() if "RUSTFLAGS" not in key}
    base["CARGO_TARGET_DIR"] = str(work / "target")
    base["CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER"] = (
        f"{sysroot}/lib/rustlib/x86_64-unknown-linux-gnu/bin/rust-lld")
    # Static non-PIE ELFs (ET_EXEC), as PID 1 requires. The no_std Identity and
    # Login use their build.sh flags; std apps keep musl's own crt1.o startup
    # (see issue #1095).
    apps = dict(base, CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-C relocation-model=static",
                CARGO_PROFILE_RELEASE_OPT_LEVEL="z", CARGO_PROFILE_RELEASE_PANIC="abort",
                CARGO_PROFILE_RELEASE_LTO="true", CARGO_PROFILE_RELEASE_STRIP="true",
                CARGO_PROFILE_RELEASE_CODEGEN_UNITS="1")
    services = dict(apps, NAGI_LOGIN_PACKAGE_MANIFEST=str(repo / APPS[0][1]),
                    CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS=(
                        f"-C relocation-model=static -C link-self-contained=no "
                        f"-L native={libdir}/self-contained -l static=c"))
    # The product Identity (org.nagi.identity). tools/linux-boot/task24-identity-ready
    # is the development fixture and identifies as org.nagi.dev.task24-identity.
    built = {}
    if not reuse_boot_identity:
        built[IDENTITY_EXECUTABLE] = cargo_build(
            repo, "services/nagi-identity-ready/Cargo.toml", "nagi-identity-ready", None, services,
        )
    if not reuse_builtin_apps:
        for index, (name, _, manifest, binary, features) in enumerate(
            app_packages(include_home, include_terminal)
        ):
            if name == "files.xapp" and files_identity_probe:
                binary, features = FILES_IDENTITY_PROBE
            built[name] = cargo_build(repo, manifest, binary, features, services if index == 0 else apps)
        if (FILES_IDENTITY_PROBE_MARKER in built["files.xapp"].read_bytes()) != files_identity_probe:
            raise RuntimeError("the Files executable does not match the pinned development mode")
    if sdk_sample:
        built[SDK_SAMPLE_PACKAGE] = build_sdk_sample(repo, work, apps)
    # Same cargo invocation as build_task24_acceptance_elf.sh --release, which
    # requires a clean tree and therefore cannot run with the swapped key.
    pid1 = dict(base, NAGI_LINUX_BOOT_CATALOG_PUBLIC_KEY=str(public_key))
    pid1.pop("NAGI_LINUX_DEV_LOGIN_PACKAGE_SHA256", None)
    pid1.pop(SERVO_KEY_ENV, None)
    check_rustflags(repo, pid1)  # also refuses rustflags in Cargo config files
    cfgs = [arg for cfg in PID1_CFGS for arg in ("--cfg", cfg)]
    features = PID1_FEATURES
    if development_ab_identity:
        cfgs.extend(("--cfg", "nagi_dev_ab_identity"))
    if include_home:
        features += ",linux-home-app"
        cfgs.extend(("--cfg", "nagi_dev_home_input_acceptance"))
    if home_search_acceptance:
        cfgs.extend(("--cfg", "nagi_dev_home_search_acceptance"))
    if local_ai_media:
        cfgs.extend(("--cfg", "nagi_dev_local_ai"))
    if servo_public_key is not None:
        # Cargo's trailing rustc arguments reach only the final crate; the
        # target flags also expose this cfg to the PID 1 build script.
        pid1["CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS"] = "--cfg nagi_dev_servo_media"
        pid1[SERVO_KEY_ENV] = servo_public_key.hex()
    if include_terminal:
        features += ",linux-terminal-app"
        cfgs.extend(("--cfg", "nagi_dev_terminal_input_acceptance"))
    if notification_reboot or home_notification_display:
        features += ",linux-notification-owner"
    if notification_reboot:
        cfgs.extend(("--cfg", "nagi_dev_notification_reboot"))
    if home_focus_witness:
        cfgs.extend(("--cfg", "nagi_dev_home_focus_witness"))
    if sdk_sample:
        cfgs.extend(("--cfg", "nagi_dev_sdk_sample"))
    if optional_child_failure:
        cfgs.extend(("--cfg", "nagi_dev_optional_child_failure"))
    if package_bootstrap_interrupt:
        features += ",linux-dev-package-bootstrap-interruption"
        cfgs.extend(("--cfg", "nagi_dev_package_bootstrap_interrupt"))
    built["init"] = cargo_build(repo, "user/nagi-init/Cargo.toml", "nagi-init", features, pid1, cfgs)
    for name, path in built.items():
        if int.from_bytes(path.read_bytes()[24:32], "little") == 0:
            raise RuntimeError(f"{name} has no entry point (see issue #1095)")
    elf = built["init"].read_bytes()
    has_notification_probe = b"NAGI_DEV_NOTIFICATION_REBOOT phase=" in elf
    if has_notification_probe != notification_reboot:
        raise RuntimeError("PID 1 notification probe does not match the pinned development mode")
    has_home_focus = FOCUS_PAINT_MARKER in elf
    if has_home_focus != home_focus_witness:
        raise RuntimeError("PID 1 Focus witness does not match the pinned development mode")
    has_package_pause = b"NAGI_DEV_PACKAGE_BOOTSTRAP staged_before_publish" in elf
    if has_package_pause != package_bootstrap_interrupt:
        raise RuntimeError("PID 1 package bootstrap pause does not match the pinned development mode")
    if (SDK_SAMPLE_PACKAGE.encode("ascii") in elf) != sdk_sample:
        raise RuntimeError("PID 1 SDK sample installer does not match the pinned development mode")
    if (OPTIONAL_CHILD_REAPED.encode("ascii") in elf) != optional_child_failure:
        raise RuntimeError("PID 1 optional child failure does not match the pinned development mode")
    if (b"NAGI_DEV_LOCAL_AI_MEDIA_UNAVAILABLE" in elf) != local_ai_media:
        raise RuntimeError("PID 1 E-4 media receiver does not match the pinned development mode")
    if any((marker in elf) != (servo_public_key is not None) for marker in SERVO_MEDIA_MARKERS):
        raise RuntimeError("PID 1 Servo media receiver does not match the pinned development mode")
    validate_marker_counts({marker: elf.count(marker.encode()) for marker in EXPECTED_MARKERS}, "release")
    validate_login_markers(elf, "release")
    return built


def package(tool: Path, signer: Signer, public: Path, work: Path, mode: str, *inputs) -> Path:
    region = work / f"{Path(inputs[-1]).name}.region"
    run([tool, mode, *inputs[:-1], region])
    signature = work / f"{region.name}.sig"
    signature.write_bytes(signer.sign(region.read_bytes()))
    run([tool, "attach", region, signature, public, inputs[-1]])
    return Path(inputs[-1])


def newc(files: list[tuple[str, int, bytes]], devices) -> bytes:
    output = bytearray()
    for inode, (name, mode, payload) in enumerate(files, start=1):
        nlink = 2 if mode & 0o170000 == 0o040000 else 1
        _entry(output, name, inode=inode, mode=mode, nlink=nlink, payload=payload,
               rdevmajor=devices.get(name, (0, 0))[0], rdevminor=devices.get(name, (0, 0))[1])
    _entry(output, "TRAILER!!!", inode=0, mode=0, nlink=1)
    return bytes(output)


@dataclass(frozen=True)
class BootIdentityFixture:
    executable: bytes
    signed_package: bytes
    signed_catalog: bytes


@dataclass(frozen=True)
class BuiltinAppFixture:
    package: bytes
    executable_sha256: str


def staged_package_digests(staging, built, shared_apps=None):
    if shared_apps is None:
        shared_apps = {}
    return {
        package.name: {
            "signed_package_sha256": sha256(package.read_bytes()),
            "executable_sha256": (shared_apps[package.name].executable_sha256
                                  if package.name in shared_apps
                                  else sha256(built[package.name].read_bytes())),
        }
        for package in sorted(staging.glob("*.xapp"))
    }


@dataclass(frozen=True)
class DataFixture:
    template: Path
    signed_selection: bytes


def prepare_data_fixture(template: Path, signer: Signer, reuse: DataFixture | None) -> DataFixture:
    if reuse is not None:
        shutil.copyfile(reuse.template, template)
        return DataFixture(template, reuse.signed_selection)
    data_uuid = str(uuid.uuid4())
    with template.open("xb") as stream:
        stream.truncate(DATA_TEMPLATE_BYTES)
    run(["mke2fs", "-q", "-t", "ext4", "-U", data_uuid, template])
    for directory in ("accounts", "snapshots"):
        run(["debugfs", "-w", "-R", f"mkdir {directory}", template], stderr=subprocess.DEVNULL)
        run(["debugfs", "-w", "-R", f"set_inode_field {directory} mode 040700", template],
            stderr=subprocess.DEVNULL)
    selection = (b"nagi-data-selection 1\nmode=identity\nfilesystem-uuid=" + data_uuid.encode()
                 + b"\naccounts=accounts\nsnapshots=snapshots\n")
    return DataFixture(template, selection + signer.sign(SELECTION_DOMAIN + selection))


def build(repo: Path, assets: Path, work: Path, output: Path, *, include_home: bool = False,
          notification_reboot: bool = False, home_notification_display: bool = False,
          home_focus_witness: bool = False,
          package_bootstrap_interrupt: bool = False, include_terminal: bool = False,
          sdk_sample: bool = False, optional_child_failure: bool = False,
          local_ai_media: Path | None = None,
          local_ai_receipt_sha256: str | None = None, home_search_acceptance: bool = False,
          shared_signer: Signer | None = None,
          data_fixture: DataFixture | None = None,
          shared_apps: dict[str, BuiltinAppFixture] | None = None,
          shared_identity: BootIdentityFixture | None = None,
          trial_identity_generation: int | None = None,
          servo_media: Path | None = None, servo_receipt_sha256: str | None = None,
          files_identity_probe: bool = False) -> DataFixture:
    if files_identity_probe and (
        include_home or include_terminal or sdk_sample or notification_reboot
        or home_notification_display or package_bootstrap_interrupt
        or local_ai_media is not None or servo_media is not None
        or shared_signer is not None or data_fixture is not None or shared_apps is not None
        or shared_identity is not None or trial_identity_generation is not None
    ):
        raise ValueError("the Files identity probe requires a separate base development image")
    if (servo_media is None) != (servo_receipt_sha256 is None):
        raise ValueError("Servo media and its receipt SHA-256 must be supplied together")
    if servo_receipt_sha256 is not None and (
        len(servo_receipt_sha256) != 64
        or any(char not in "0123456789abcdef" for char in servo_receipt_sha256)
    ):
        raise ValueError("Servo receipt SHA-256 must be 64 lowercase hexadecimal digits")
    if servo_media is not None and (
        local_ai_media is not None or shared_signer is not None or include_terminal or sdk_sample
        or notification_reboot or home_notification_display or package_bootstrap_interrupt
        or home_search_acceptance or shared_apps is not None or shared_identity is not None
        or data_fixture is not None or trial_identity_generation is not None
    ):
        raise ValueError("Servo media requires a separate development image")

    if trial_identity_generation is not None and (
        shared_signer is None or data_fixture is None or shared_apps is None
        or shared_identity is not None or notification_reboot or home_notification_display
        or include_home or include_terminal or sdk_sample or package_bootstrap_interrupt
        or home_search_acceptance or local_ai_media is not None
    ):
        raise ValueError("an Identity trial requires the base A/B development image with paired Data")
    if home_search_acceptance and (not include_home or include_terminal or sdk_sample
                                   or notification_reboot or home_notification_display
                                   or package_bootstrap_interrupt or local_ai_media is not None
                                   or shared_signer is not None or data_fixture is not None
                                   or shared_apps is not None or shared_identity is not None):
        raise ValueError("use a separate Home Search development image")
    if (local_ai_media is None) != (local_ai_receipt_sha256 is None):
        raise ValueError("E-4 media and its receipt SHA-256 must be supplied together")
    if local_ai_receipt_sha256 is not None and (
        len(local_ai_receipt_sha256) != 64
        or any(char not in "0123456789abcdef" for char in local_ai_receipt_sha256)
    ):
        raise ValueError("E-4 receipt SHA-256 must be 64 lowercase hexadecimal digits")
    if local_ai_media is not None and (not include_home or include_terminal or sdk_sample
                                       or notification_reboot or home_notification_display
                                       or package_bootstrap_interrupt):
        raise ValueError("E-4 media requires a separate Home development run")
    if optional_child_failure and not sdk_sample:
        raise ValueError("the optional child failure requires the development SDK sample")
    if shared_apps is not None and (
            data_fixture is None or include_home or include_terminal or sdk_sample
            or package_bootstrap_interrupt or set(shared_apps) != {name for name, *_ in APPS}):
        raise ValueError("shared built-in packages require the base A/B development image")
    if shared_identity is not None and (shared_apps is None or notification_reboot
                                        or home_notification_display or local_ai_media is not None):
        raise ValueError("shared Identity requires the base A/B development image")
    if data_fixture is not None and shared_signer is None:
        raise ValueError("paired Data requires the same development signer")
    if sdk_sample and (include_terminal or package_bootstrap_interrupt
                       or notification_reboot or home_notification_display):
        raise ValueError("the SDK sample requires a separate development run")
    if home_notification_display and (not include_home or notification_reboot):
        raise ValueError("Home notification display needs Home without the reboot probe")
    if home_focus_witness and (not home_notification_display or include_terminal):
        raise ValueError("Focus witness requires the Home notification five-app image")
    if notification_reboot and not include_home:
        raise ValueError("the notification reboot fixture requires the development Home image")
    home_manifest = HOME_SEARCH_MANIFEST if home_search_acceptance else HOME_APP[1]
    if include_home and not (repo / home_manifest).is_file():
        raise ValueError("the pinned source does not contain the Home development manifest")
    if include_terminal and not (repo / TERMINAL_APP[1]).is_file():
        raise ValueError("the pinned source does not contain the Terminal development manifest")
    key_path = repo / KEY_FILE
    original_key = key_path.read_bytes()
    signer = shared_signer if shared_signer is not None else Signer()
    home_manifest_sha256 = None
    servo_signer = None
    try:
        if servo_media is not None:
            servo_signer = Signer()
        key_path.write_bytes(signer.public)
        public = work / "test-public.raw"
        public.write_bytes(signer.public)
        built = build_executables(repo, work, public, include_home=include_home,
                                  notification_reboot=notification_reboot,
                                  home_notification_display=home_notification_display,
                                  home_focus_witness=home_focus_witness,
                                  package_bootstrap_interrupt=package_bootstrap_interrupt,
                                  include_terminal=include_terminal, sdk_sample=sdk_sample,
                                  optional_child_failure=optional_child_failure,
                                  local_ai_media=local_ai_media is not None,
                                  home_search_acceptance=home_search_acceptance,
                                  reuse_builtin_apps=shared_apps is not None,
                                  reuse_boot_identity=shared_identity is not None,
                                  development_ab_identity=trial_identity_generation is not None,
                                  servo_public_key=servo_signer.public if servo_signer else None,
                                  files_identity_probe=files_identity_probe)
        tool_env = dict(os.environ, CARGO_TARGET_DIR=str(work / "target"))
        run(["cargo", f"+{TOOLCHAIN}", "build", "--locked", "--release", "--manifest-path",
             repo / "tools/linux-boot/main-boot-image/Cargo.toml"], env=tool_env)
        tool = work / "target/release/nagi-main-boot-image"

        staging = work / "system"
        staging.mkdir(mode=0o755)
        if shared_apps is not None:
            for name, app in shared_apps.items():
                (staging / name).write_bytes(app.package)
        else:
            for name, manifest, *_ in app_packages(
                include_home, include_terminal, home_search_acceptance=home_search_acceptance,
            ):
                if name == HOME_APP[0]:
                    manifest_bytes = (repo / manifest).read_bytes()
                    manifest = work / Path(manifest).name
                    manifest.write_bytes(manifest_bytes)
                    home_manifest_sha256 = sha256(manifest_bytes)
                elif manifest is None:  # PID 1 appends the Files entry to the shared manifest.
                    manifest = work / "org.nagi.files.manifest"
                    manifest.write_bytes(
                        (repo / "user/nagi-isolated-app/manifests/org.nagi.files.manifest").read_bytes()
                        + b"entry=files.elf\n"
                    )
                package(tool, signer, public, work, "app-region",
                        repo / manifest if isinstance(manifest, str) else manifest,
                        built[name], staging / name)
        if sdk_sample:
            package(tool, signer, public, work, "app-region", repo / SDK_SAMPLE_MANIFEST,
                    built[SDK_SAMPLE_PACKAGE], staging / SDK_SAMPLE_PACKAGE)
        identity = staging / IDENTITY_EXECUTABLE
        identity_xapp = work / "identity.xapp"
        catalog = work / "catalog.bin"
        if shared_identity is None:
            shutil.copyfile(built[IDENTITY_EXECUTABLE], identity)
            package(tool, signer, public, work, "identity-region", identity, identity_xapp)
            if trial_identity_generation is None:
                run([tool, "catalog-preimage", identity, public, catalog])
            else:
                run([tool, "trial-catalog-preimage", identity, public,
                     str(trial_identity_generation), catalog])
            preimage = catalog.read_bytes()
            catalog.write_bytes(preimage + signer.sign(CATALOG_DOMAIN + preimage))
        else:
            identity.write_bytes(shared_identity.executable)
            identity_xapp.write_bytes(shared_identity.signed_package)
            catalog.write_bytes(shared_identity.signed_catalog)
        identity.chmod(0o755)
        run([tool, "store", catalog, identity_xapp, public, work / "package-store"])

        output.mkdir(mode=0o700)
        size = sum(path.stat().st_size for path in staging.iterdir())
        blocks = max(4096, (size * 2) // 4096 + 1024)
        run([sys.executable, "-B", repo / "tools/linux-boot/release_system_image.py", "create",
             "--verified-staging", staging, "--output", work / "system-out", "--data-blocks", blocks])
        shutil.copyfile(work / "system-out/system.raw", output / "system.raw")
        metadata = (work / "system-out/system-boot-metadata.unsigned.json").read_bytes()
        model_cpio_entries = []
        if local_ai_media is not None and local_ai_receipt_sha256 is not None:
            model_cpio_entries = stage_local_ai_media(
                local_ai_media, local_ai_receipt_sha256, repo / "third_party/models.lock",
                json.loads(metadata)["system"]["sha256"], output, signer.sign,
            )
        servo_cpio_entries = []
        if servo_signer is not None:
            servo_cpio_entries = stage_servo_media(
                servo_media, servo_receipt_sha256, json.loads(metadata)["system"]["sha256"],
                output, servo_signer.sign,
            )
        metadata += signer.sign(SYSTEM_DOMAIN + metadata)

        data = prepare_data_fixture(output / "data-template.raw", signer, data_fixture)
    finally:
        try:
            key_path.write_bytes(original_key)
        finally:
            try:
                if servo_signer is not None:
                    servo_signer.close()
            finally:
                if shared_signer is None:
                    signer.close()

    _, records = _parse_newc_records((assets / "initramfs.cpio").read_bytes(),
                                     retain_payloads=None)
    modules = [(name, fields[1], payload) for name, fields, payload in records
               if name == "lib" or name.startswith("lib/")]
    files = [("dev", 0o40755, b""), ("package-store", 0o40700, b""), ("proc", 0o40555, b""),
             ("run", 0o40755, b""), ("run/nagi", 0o40700, b""), ("sys", 0o40555, b""),
             ("system", 0o40755, b""), ("tmp", 0o41777, b""),
             ("dev/console", 0o20600, b""), ("dev/null", 0o20666, b""), ("dev/ttyS0", 0o20600, b""),
             ("catalog.bin", 0o100600, catalog.read_bytes()),
             ("init", 0o100755, built["init"].read_bytes())]
    files += [(f"package-store/{path.name}", 0o100600, path.read_bytes())
              for path in sorted((work / "package-store").iterdir())]
    files += [("nagi-data-selection.signed", 0o100644, data.signed_selection),
              ("nagi-system-boot-metadata.signed", 0o100644, metadata),
              *model_cpio_entries, *servo_cpio_entries, *modules]
    devices = {"dev/console": (5, 1), "dev/null": (1, 3), "dev/ttyS0": (4, 64)}
    (output / "initramfs.cpio").write_bytes(newc(files, devices))
    shutil.copyfile(assets / "kernel.bzImage", output / "kernel.bzImage")
    record = {name: sha256((output / name).read_bytes())
              for name in ("kernel.bzImage", "initramfs.cpio", "system.raw", "data-template.raw")}
    init_bytes = built["init"].read_bytes()
    record["init"] = sha256(init_bytes)
    record["system_packages"] = staged_package_digests(staging, built, shared_apps)
    if home_manifest_sha256 is not None:
        record["home_manifest_sha256"] = home_manifest_sha256
    record["source"] = run(["git", "rev-parse", "HEAD"], cwd=repo, capture_output=True,
                           text=True).stdout.strip()
    record["signing"] = "throwaway Ed25519 test key, generated and deleted in this run"
    if model_cpio_entries:
        record[IMAGE_NAME] = sha256_file(output / IMAGE_NAME)
        record["local_ai_receipt_sha256"] = local_ai_receipt_sha256
    if servo_cpio_entries:
        record[SERVO_IMAGE] = sha256_file(output / SERVO_IMAGE)
        record["servo_receipt_sha256"] = servo_receipt_sha256
    if sdk_sample:
        record["sdk_sample"] = True
        record["sdk_sample_executable_sha256"] = sha256(built[SDK_SAMPLE_PACKAGE].read_bytes())
    if optional_child_failure:
        record["optional_child_failure"] = True
    if files_identity_probe:
        record["files_identity_probe"] = True
    if include_terminal:
        record["terminal_input"] = True
    if notification_reboot:
        record["notification_reboot"] = True
    if home_notification_display:
        record["home_notification_display"] = True
    if home_focus_witness:
        record["home_focus_witness"] = True
    if package_bootstrap_interrupt:
        record["package_bootstrap_interrupt"] = True
        # A pinned candidate may predate this additional development witness.
        if PACKAGE_LOGIN_WITNESS.encode("ascii") in init_bytes:
            record["package_login_witness"] = True
    (output / "build.json").write_text(json.dumps(record, indent=2) + "\n")
    return data


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("repo", type=Path)
    parser.add_argument("release_assets", type=Path, help="verified v0.1.1 kernel and initramfs")
    parser.add_argument("work", type=Path, help="new scratch directory")
    parser.add_argument("output", type=Path, help="new bundle directory")
    parser.add_argument("--include-home", action="store_true",
                        help="include Home for the pinned five-app development input check")
    parser.add_argument("--include-terminal", action="store_true",
                        help="include Terminal in this disposable-key development image")
    parser.add_argument("--notification-reboot", action="store_true",
                        help="enable the notification receipt probe in the Home development image")
    parser.add_argument("--home-notification-display", action="store_true",
                        help="enable the existing notification owner without the reboot probe")
    parser.add_argument("--home-focus-witness", action="store_true",
                        help="enable the development-only committed Home notification witness")
    parser.add_argument("--package-bootstrap-interrupt", action="store_true",
                        help="pause the fresh package store after syncing its first staging index")
    parser.add_argument("--sdk-sample", action="store_true",
                        help="include the development-only native SDK package")
    parser.add_argument("--optional-child-failure", action="store_true",
                        help="make the development SDK sample exit 29 after acknowledgment")
    parser.add_argument("--files-identity-probe", action="store_true",
                        help="replace the Files executable with the development identity probe")
    parser.add_argument("--home-search-acceptance", action="store_true",
                        help="use the Home manifest that declares resource search for this separate development image")
    parser.add_argument("--local-ai-media", type=Path,
                        help="stage the pinned E-4 media for a separate Home development run")
    parser.add_argument("--local-ai-receipt-sha256",
                        help="fixed SHA-256 of the E-4 media readback receipt")
    parser.add_argument("--servo-media", type=Path,
                        help="stage the pinned Servo media for a separate development image")
    parser.add_argument("--servo-receipt-sha256",
                        help="fixed SHA-256 of the Servo media readback receipt")
    args = parser.parse_args()
    if args.package_bootstrap_interrupt and (args.include_home or args.include_terminal):
        parser.error("--package-bootstrap-interrupt requires the base image")
    if args.notification_reboot and not args.include_home:
        parser.error("--notification-reboot requires --include-home")
    if args.home_notification_display and (not args.include_home or args.notification_reboot):
        parser.error("--home-notification-display requires --include-home without --notification-reboot")
    if args.home_focus_witness and (not args.home_notification_display or args.include_terminal):
        parser.error("--home-focus-witness requires the Home notification five-app image")
    args.work.mkdir(mode=0o700)
    build(args.repo.resolve(), args.release_assets.resolve(), args.work.resolve(), args.output.resolve(),
          include_home=args.include_home, notification_reboot=args.notification_reboot,
          home_notification_display=args.home_notification_display,
          home_focus_witness=args.home_focus_witness,
          package_bootstrap_interrupt=args.package_bootstrap_interrupt,
          include_terminal=args.include_terminal, sdk_sample=args.sdk_sample,
          optional_child_failure=args.optional_child_failure,
          local_ai_media=args.local_ai_media, local_ai_receipt_sha256=args.local_ai_receipt_sha256,
          home_search_acceptance=args.home_search_acceptance,
          servo_media=args.servo_media, servo_receipt_sha256=args.servo_receipt_sha256,
          files_identity_probe=args.files_identity_probe)


if __name__ == "__main__":
    main()
