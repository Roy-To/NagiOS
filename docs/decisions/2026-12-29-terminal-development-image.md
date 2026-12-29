# Terminal in the development boot image

Status: proposed for boundary review · 2026-12-29

The pinned development-image builder can opt in to Terminal for M27.05 and
M28.10. It uses the existing disposable signing key path, the Linux Terminal
product executable, and the approved application ID `org.nagi.terminal`.
Terminal's development manifest declares no grants. PID 1 uses the same
signed package verification and installed-generation checks as for the other
built-in apps. It supplies Terminal's existing dedicated process root and
surface through their current launch paths.

The builder enables the Terminal launch feature and the development fixture
configuration together. The compiled restoration list admits `terminal.xapp`
only under both settings. The default builder and release package list
continue to use their existing package sets. This mode cannot be combined
with the base-image package bootstrap interruption fixture.

The focused Host test checks the opt-in build recipe, the unchanged default,
and the grant-free manifest. The Ubuntu guest follow-up must open Terminal
from the Desktop by keyboard and pointer, exercise the Terminal surface, confirm that its initial Desktop header returns
after exit, and read back a synthetic directory after a reboot using the same
Data image. The Linux product syncs the new directory and its parent as part
of creation. Other hosts use their usual directory creation behavior. The
runner requires a clean listing before the first stop. Keep
that guest result separate from product acceptance.

See [DEC-130](../product-decisions/DEC-130-terminal-0.2-scope.md) and
[Terminal launch design](../architecture/terminal-0.2-launch-design.md).
