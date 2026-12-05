# Maintainer scripts

Run commands below from the repository root. Source is grouped by responsibility;
published installers and the installed hook entrypoint retain their paths.

| Directory | Responsibility | Examples |
| --- | --- | --- |
| `dev/` | Development environment, local verification and application launch | `bash scripts/dev/setup.sh`, `bash scripts/dev/check.sh`, `bash scripts/dev/run_native.sh --help` |
| `release/` | Native builds, version consistency, wheel packaging and staged-release finalization | `python scripts/release/bump_version.py --check`, `bash scripts/release/build_native_binary.sh` |
| `benchmarks/` | Offline entrypoint latency and numerical parity measurements | `python scripts/benchmarks/entrypoints.py --help`, `python scripts/benchmarks/quant_kernels.py --help` |
| `demos/` | Capture and render terminal demos; separately named illustrative artwork | See [demo workflows](demos/README.md). |

`install.sh` and `install.ps1` remain native-release installers at their published
URLs. `pre-commit` remains the hook target used by existing checkouts.
`container-entrypoint.sh` remains the application image entrypoint, and
`github_migration_preflight.py` checks repository publication prerequisites.
The root installers are separate Python development installers; see the
[repository layout](../docs/development/repository-layout.md).

Build helpers under `release/` determine the repository from their own location;
move their callers and fixtures together. Version checks are read-only, but
setting a version and finalizing a release are mutations and are not smoke tests.
Finalization runs from the repository root, after the existing release gates.

The macOS OCR image generator is test data tooling and lives in
[`tests/fixtures/ocr/`](../tests/fixtures/ocr/README.md).
