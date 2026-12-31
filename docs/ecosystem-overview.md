# Aria Ecosystem Overview

One-page map showing how the core CLI, skills, plugins, services, and evaluation repositories fit together.

| Repository | Responsibility | Current Role |
| :--- | :--- | :--- |
| **`artheras/aria-code`** | Native Rust CLI & Harness (`aria-rs/`), TUI, 3D/physical (`aria-physical`), quant (`aria-quant`), Go relay (`services/go/relay`) | Core product runtime & single source of truth |
| **`artheras/skills`** | Reusable agent skills (`3d-modeling`, `spreadsheet-modeling`, `document-studio`, `career-copilot`, etc.) with catalog/lock validation | On-demand workflows & reference templates |
| **`artheras/aria-plugins`** | External plugin integrations & connector rules | Modular third-party/ecosystem extensions |
| **`artheras/arthera-doc-studio`** | Office document inspection & incremental editing (`doc_inspect`, `edit_xlsx`, `edit_pptx`, `edit_docx`) | Dedicated document studio service |
| **`artheras/aria-computer-use`** | Approval-gated browser and desktop automation | Controlled GUI execution service |
| **`artheras/evals`** | Standalone evaluation suites, rubrics, and Colab/CI runners | Cross-model quality benchmarking |

## Maintaining & Sharing Context

Use the zero-dependency bundle exporter to collect current docs, eval suite definitions, and optional experiment reports into a clean folder for **Google Drive / NotebookLM**:

```bash
python3 scripts/dev/export_aria_bundle.py --out .aria/knowledge-bundle
```

Optional reports (never copies `.env`, `.key`, `.pem`, or build artifacts):

```bash
python3 scripts/dev/export_aria_bundle.py \
  --out .aria/knowledge-bundle \
  --report path/to/eval-report.json
```

## Boundaries

- **Single runtime**: `aria-rs/cli` (package `aria-cli`, installed binary `aria`) is the primary CLI and agent runtime.
- **No plaintext secrets**: Provider configs store only environment variable names (`api_key_env`), never literal API keys.
- **Deterministic tools first**: Prefer Rust primitives (`generate_primitive_mesh`, `solve_spatial_constraints`, `inspect_3d_asset`) and post-write validators (`warnings[]`) over asking models to hand-author strict wire/mesh formats.
