# Servo embedding probe

This Linux Host test crate is built inside the fixed Servo workspace extracted
by `tools/servo/build-linux.sh`. It is not a member of the NagiOS workspace or
part of the product image. A versioned patch registers it in the temporary
Servo workspace and adds its package entry to the existing lockfile.

The test uses the Servo library with default features disabled, renders a
network-free HTML fixture into an in-memory RGBA image, and checks the image
size and two known pixels. It then delivers a pointer click through the Servo WebView and checks the resulting change to the target pixel. GitHub Ubuntu uses Mesa software rendering under
Xvfb and a network namespace without external connectivity. It verifies a GNU
Host render and input path. Brokered TCP and product isolation are separate work.

The TCP stage uses a test-only patch below Servo's TLS layer. The synthetic
broker creates one connected loopback stream and supplies it once for the
fixture authority. Servo requests the fixture by an unresolvable name and
consumes that stream. Refused or exhausted broker requests never fall back
to Servo's resolver or connect path while the provider is installed.
The callback is synchronous and process-wide for this single-engine probe.
It does not implement the product broker's Session, consent, lease or
descriptor handoff steps. The trusted HTTPS test checks the frame and click.
The certificate rejection cases exercise name mismatch, an unknown CA, and
an expired certificate.

The Ubuntu GNU probe uploads the trusted brokered HTTPS frame as
`servo-trusted-https-fixture-frame`. It contains the 64×32 RGBA PAM captured
before the pointer click and the 320×200 PPM composed by Albert's Host
preview. The runner passes the optional
`NAGI_SERVO_TEST_FRAME` output path only to that trusted HTTPS test
process. The test creates the file after the click and server checks
succeed, and the workflow validates its dimensions, byte length, and
reference pixels. The workflow also compares every source pixel's RGB
channels with the matching page region under Albert's chrome before upload:

```sh
python3 -B tools/servo/fixture_frame.py /path/to/trusted-https.pam \
  --albert-preview /path/to/albert-trusted-https.ppm
```

This artifact records the synthetic page rendered on GNU Host.
