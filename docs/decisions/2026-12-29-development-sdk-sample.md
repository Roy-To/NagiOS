# Native SDK sample in the Linux development image

Status: Proposed for the development acceptance path (M21.02 and M21.03).

Build Hello Nagi as a native Linux executable in a separate Cargo project with
only the public Rust SDK as a dependency. The development image builder adds
the executable only in its explicit SDK sample mode. It uses the existing
throwaway image key and XAPP packaging process. The normal image builder and
release package list omit the sample.

PID 1 reuses the existing signed package restore and persistent inventory
path. The development entry declares no capability grants. It uses the
existing native XAPP fields without changing the signed or stored format. The
installer compares the package with the compiled development manifest before
committing the verified generation.

Verify the SDK-only build, presence in the opt-in image, absence from the
normal image, and the signed generation read back from the same Data. The
launch receipt must later bind that generation to a supervised child under
the authenticated Session. Confirm effective authority against the existing
session and capability checks. The child output alone only establishes that
the executable ran. Intent delivery and the reference background worker are
separate acceptance checks.
