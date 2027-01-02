# Documentation

Start with the [repository layout](development/repository-layout.md) when changing
the code, or the [architecture](architecture.md) when learning how Aria runs.

| Area | Contents |
| --- | --- |
| User guides | Feature guides in this directory ([Developer demo](developer-demo.md), [Model Providers](model-providers.md), [3D Modeling](3d-modeling.md), [Plugin Repository Spec](plugin-repository-spec.md), [Aria Model Eval Baseline](aria-model-eval-baseline.md)); the published HTML site and `assets/` retain their existing URLs. |
| [Runtime](runtime/README.md) | Current Rust core, protocol, persistence and cancellation contracts. |
| [Migrations](migrations/README.md) | Current replacement boundaries, command inventory and caller cutover gates. |
| `architecture/` | Service boundaries and integration designs. |
| `operations/` | Repository ownership and operational procedures. |
| `design/` | Dated design proposals. |
| [Archive](archive/README.md) | Earlier audits, plans and architecture snapshots; historical evidence, not current implementation status. |

Deployment commands and container paths live in [deploy/README.md](../deploy/README.md).
Runnable projects live in [examples/](../examples/README.md); reusable evaluation
tasks live in `evals/`. Keep generated tool/eval output out of tracked documentation.
