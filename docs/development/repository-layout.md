# Repository layout

Aria separates implementation, reusable services, deployment, documentation,
examples and evaluation tasks. Directory names should identify ownership rather
than the date or migration batch that created a file.

```text
aria-code/
├── aria-rs/                     # Cargo workspace: cli, core, protocol, session,
│                             # graph, physical and quant
├── services/go/                       # Runtime compatibility and independent programs
│   ├── runtime/
│   ├── buildtools/
│   ├── projectreview/        # Service source and canonical Dockerfile
│   └── relay/
├── src/aria_code/            # Python package and compatibility integrations
├── services/                 # Independently runnable bots and computer use
├── npm/                      # npm launcher and platform package support
├── Casks/                    # Homebrew cask convention
├── deploy/                   # Compose, relay Dockerfile, Caddy and candidate CI
├── scripts/
│   ├── dev/                  # Setup, verification and local application launch
│   ├── release/              # Versioning, native builds and wheel packaging
│   ├── benchmarks/           # Offline measurements and numerical parity
│   └── demos/                # Real terminal capture and explicit prototypes
├── tests/                    # Python contracts and executable regressions
├── evals/                    # Shared evaluation suites and fixtures
├── examples/                 # Runnable example projects and their inputs
├── contracts/                # Cross-language service contracts
├── config/                   # Committed configuration examples
└── docs/
    ├── runtime/              # Current implementation contracts
    ├── migrations/           # Replacement plans and command inventory
    ├── development/          # Contributor navigation and conventions
    ├── architecture/         # Service boundaries and integration designs
    ├── operations/           # Operating and maintaining the project
    ├── design/               # Dated proposals
    ├── archive/              # Historical plans, audits and snapshots
    └── assets/               # Published documentation images and demos
```

The root retains project metadata and recognized entrypoints: README files,
LICENSE/NOTICE/contributor/security policies, `pyproject.toml`, requirements and
tool configuration, public installers/bootstrap, the application Dockerfile and
the configured production `cloudbuild.yaml`. A file is not redundant merely
because an installer or compatibility route also exists in another language.
Root `install.sh`/`install.ps1` install the Python development environment;
`scripts/install.sh`/`scripts/install.ps1` install native releases. Preserve these
different behaviors and published URLs.

`docs/repo-map.md` describes the product's symbol-navigation feature. It is not
the contributor directory map and is intentionally kept separate from this file.
Published HTML pages, CNAME, sitemap and assets retain their existing locations.

## Placement rules

- Use the [script index](../../scripts/README.md) for maintainer commands. Keep
  test-input generators with their fixtures and preserve published installer URLs.
- Add Rust execution contracts to the appropriate existing crate under `aria-rs/`;
  CLI-specific IO stays in the host. Keep Go compatibility modules under `services/go/`.
- Put a separately runnable service beside its own package/module manifest.
  Colocate its Dockerfile when that service owns the image; document its build
  context explicitly.
- Put deploy compositions and reverse-proxy configuration in `deploy/`. Keep
  externally configured entrypoints stable until their callers are migrated.
- Keep reusable wire contracts in `contracts/` or the existing Rust protocol
  crate. Put test-only samples under `tests/` or `evals/fixtures/`.
- Put runtime implementation documents in `docs/runtime/`, current cutover plans
  in `docs/migrations/`, and superseded audits in `docs/archive/` with a historical
  notice. Add a link from the appropriate index instead of another root file.
- Root `.aria/` is local task/eval/execution data and is ignored. Intentional
  `.aria` fixtures inside examples/evals remain tracked. Do not commit local
  credentials, generated reports or unbounded execution logs.
- A move includes Markdown references, installer/build paths, workflow filters,
  container contexts and regression checks. A different filename alone does not
  establish that old implementation code can be deleted.

The upstream [Codex repository](https://github.com/openai/codex) separates its
Rust workspace, CLI packaging, docs, scripts and tools. The public
[Claude Code repository](https://github.com/anthropics/claude-code) groups examples,
plugins and scripts. These are organizational references; Aria retains its own
service and compatibility boundaries.
