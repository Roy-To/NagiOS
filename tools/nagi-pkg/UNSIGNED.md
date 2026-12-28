# Unsigned third-party XAPP builds

Run the host tool with an SDK v1 manifest, a caller-supplied payload and a new output path.

```sh
nagi-pkg build manifest.json path/to/payload demo.xapp
nagi-pkg info demo.xapp
```

The builder validates the manifest once and packages the supplied bytes without executing them. It does not resolve the manifest target on disk. The caller must supply the correct artifact. The Level 0 library alone does not establish that a launchable artifact exists.

This provisional projection copies the identifier, version and English display name to XAPP v1. A flat target stays unchanged. The Level 0 target `bin/demo` becomes the flat entry `demo`. Other directories are rejected. Keep the SDK JSON alongside the build inputs. XAPP v1 does not preserve locale variants, publisher, origin, entrypoint kind, SDK version or state compatibility. Never infer trust from this output.

## XAPP v1 field limits

The SDK accepts some values that cannot fit in XAPP v1. Before reading the payload, the builder checks the UTF-8 byte length of each projected field.

| SDK field | Maximum bytes |
| --- | ---: |
| `id` | 64 |
| `displayName.en-US` | 64 |
| `version` | 32 |
| `entrypoint.target` after removing an optional `bin/` prefix | 64 |

For example, `XAPP v1 id: 65 bytes, limit 64, excess 1` means the identifier is one byte too long. The builder rejects the input without truncating it or printing its value.

## Scope

Only third-party, single-payload manifests are supported. Resources, icons, services, intents and capability requests are rejected. The XAPP contains no grants or signature. Existing outputs are never overwritten. The complete package must fit in 1 MiB, including the header and manifest. Discard partial output after a write error.

A successful build verifies the container only. Signing, installation, payload validity and runtime acceptance remain separate.
