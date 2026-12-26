# Servo S-1 Linux host probe

This is a standalone Albert feasibility probe for the former Nagi Servo pin.
The scripts build upstream servoshell and open a local fixture using its
software rendering context. The resulting measurements are Linux host evidence.

## Source and toolchain

| Candidate | Revision | Upstream Rust toolchain | Evidence |
| --- | --- | --- | --- |
| Former Nagi pin | `b820a9679a784877f91b4acc90c2c6e849f18d3b` | `1.97.1` | Official commit archive verified against `source.env`; upstream toolchain matches the old Nagi lock |
| Latest tagged release at the 2026-12-26 check | [Servo v0.9.0](https://github.com/servo/servo/releases/tag/v0.9.0) at `d3c09dcb1e33f1106af961a2bb2e9db953b1edf8` | `1.99.1` | GitHub compare reports 1,435 commits ahead. The release's x86-64 Linux asset targets GNU; the musl attempt would need a separate archive pin and fresh build, linkage, display and policy checks |

The [official source repository](https://github.com/servo/servo) identifies
Servo as MPL-2.0. Cargo verifies the lockfile's registry checksums and uses its
pinned dependencies, including [Stylo at `bb8a1c14`](https://github.com/servo/stylo/tree/bb8a1c140b5023087e7a8ab51deab7618c184d53). Record the distribution, native dependency versions,
compiler and sysroot identity separately. The former Nagi Mesa and Servo
patches targeted the old OS and are outside this upstream probe.

## Prepare and build

Use an x86-64 Linux host and an SSD work directory with at least 60 GB free for local work. The approved GitHub-hosted Ubuntu probe uses a 5,000,000 KiB stop floor and records actual runner disk space.
Install the pinned Rust toolchain and the selected target from the official
Rust distribution. Provision Servo's native dependencies from trusted distribution
repositories and record their exact versions. See the [upstream Linux build
requirements](https://book.servo.org/building/linux.html). The musl attempt
requires a separate target sysroot, C/C++ compilers, and its own pkg-config paths.
All native inputs must target musl for the static-link test.

```sh
rustup toolchain install 1.97.1 --profile minimal
rustup target add --toolchain 1.97.1 x86_64-unknown-linux-musl
MUSL_SYSROOT=/path/to/musl-sysroot \
MUSL_CC=/path/to/musl-cc MUSL_CXX=/path/to/musl-cxx \
MUSL_PKG_CONFIG_LIBDIR=/path/to/musl-sysroot/lib/pkgconfig \
  tools/servo/build-linux.sh /path/to/ssd/servo-s1 x86_64-unknown-linux-musl
```

If the musl build stops, preserve the log. The same script accepts
`x86_64-unknown-linux-gnu` for a separate host reference. The scripts keep
build logs and stop on the time or disk limit. Record which configuration
produced each binary, and keep the build output and traces outside Git.

## Measure and interpret

Run on the same x86-64 Linux host with `readelf`, GNU time, `strace`, and a
working Mesa software renderer. Use a fresh report directory for each run.

```sh
tools/servo/measure-linux.sh /path/to/servoshell /path/to/ssd/s1-run-01
```

Review the PNG for the fixture's heading, text and colored background. For a
measurement series, repeat with new report directories and report every run.
The command records stable PNG output plus exit time and peak RSS. First
presented frame latency still requires a timestamp from the render/readback
callback before PNG encoding. A first paint value cannot be derived from the
stable output and exit time.

The Ubuntu job records the requested native package versions and summarizes the
complete selected-call trace by call and outcome. It distinguishes process
creation from threads and preserves unresolved results in separate counts.
Raw trace arguments stay on the runner. A zero count applies only to the
selected calls and this fixture run.

| Check | Evidence to record | Current result |
| --- | --- | --- |
| Static musl executable | Target toolchain, ELF machine, program interpreter and dynamic dependencies | Unmeasured. The musl configuration requests a static CRT; native dependencies still need a compatible sysroot. |
| Single process | Successful local render and traced creation calls. Count only new processes; successful `clone` with `CLONE_THREAD` is a thread | Unmeasured. The optional Servo multiprocess feature is omitted. |
| Current Nagi isolation | Classify the trace against the product filter at the fixed Nagi revision. Check return codes as well as call presence, including `clone3` fallback, `sendmsg`, `sendmmsg` and `io_uring_*` | Unmeasured. A host trace is a feasibility check. Product policy acceptance requires the real filter with its existing namespace and resource limits. |
| CPU rendering and resources | Verified screenshot, executable bytes, separate resource bytes if any, peak RSS and run times; record the host and Mesa version | [Ubuntu GNU run 51883747306](https://github.com/Roy-To/NagiOS/actions/runs/51883747306) recorded a 165,779,240-byte executable with bundled resources, 238,600 KiB peak RSS, and 0.76 s to stable PNG output and exit. Separate resource size and first paint remain unmeasured. |
| Brokered TCP input | Identify whether the pinned Servo connection path can accept an owner-supplied connected stream | At the pin, `components/net/connector.rs` defines a generic TLS wrapper but chooses a concrete `ServoHttpConnector` around Hyper’s connector, which opens the TCP connection itself. A brokered connected-stream adapter would need a Servo connector integration. No compatible public embedder hook or working prototype was demonstrated. |

The active checkout used to prepare these scripts is macOS arm64. A usable
x86-64 Linux host with pinned native dependencies is needed for the build and
measurements.

## Loopback HTTPS fixture

The separate Ubuntu probe runs Servo and a one-page HTTPS server in a fresh
network namespace whose only interface is loopback. The test generates a
short-lived CA and a leaf certificate for 127.0.0.1, uses the test CA through
the Linux trust input, and keeps chain and name validation enabled. Its two
checks are a successful GET of the fixture and byte-identical PNGs from the
local file and HTTPS render. A host test of the fixture server independently
checks trust rejection, verified retrieval and the single allowed path.

Success here is GNU Host evidence. It supplies no evidence of static musl,
brokered product networking or the production isolation policy.
