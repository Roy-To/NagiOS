# Servo embedding probe

This Linux Host test crate is built inside the fixed Servo workspace extracted
by `tools/servo/build-linux.sh`. It is not a member of the NagiOS workspace or
part of the product image. A versioned patch registers it in the temporary
Servo workspace and adds its package entry to the existing lockfile.

The test uses the Servo library with default features disabled, renders a
network-free HTML fixture into an in-memory RGBA image, and checks the image
size and two known pixels. GitHub Ubuntu uses Mesa software rendering under
Xvfb and a network namespace without external connectivity. It verifies a GNU
Host render only. Input, brokered TCP and product isolation are separate work.
