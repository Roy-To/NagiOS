# Product Login signing preimage

This host tool prepares the canonical `org.nagi.login` package signing region
from the product manifest and x86-64 Login ELF. It validates the exact
`Nagi Login` 0.1.0 manifest, `login.elf` entry, empty grant/surface set and ELF
magic before using `nagi-package::build_xapp`.

Run it with the fixed lane Cargo target directory:

```sh
cargo run --offline --locked --release \
  --manifest-path tools/linux-boot/task24-login/package-preparer/Cargo.toml -- \
  user/nagi-init/manifests/org.nagi.login.manifest \
  path/to/login.elf \
  path/to/login.xapp.signed-region.bin
```

The output contains only the exact XAPP signed region. The builder reserves a
64-byte signature field while constructing the package, verifies that the
placeholder is not a valid signature, then writes only the bytes preceding
that field. The result is not an installable `.xapp`. An owner must sign those
exact bytes with the approved product Login key and append the 64-byte
signature before the existing release verifier can accept the package. This
tool does not access signing keys and must not use the Developer Preview key.
