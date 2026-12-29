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

The development probe runs after normal login. It uses the existing Supervisor
launch and exact C3 reap path under a live C1 Session, a dedicated non-root
identity and a private temporary root without a Data mount or owner channel.
The test-only child acknowledges its SDK application ID over its inherited
channel. PID 1 independently checks that the live record matches, that
`apps.discover` is undeclared, and that the launch is no longer live after
exact reap. Stopped Data readback must match the signed System package, the
installed generation and the built executable.

The first development run covers package install, native launch, an undeclared
permission, and retirement. Declared permission after user consent, product
intent delivery and the reference background worker require separate checks.
