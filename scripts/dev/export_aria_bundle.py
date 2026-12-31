#!/usr/bin/env python3
"""Export a clean, secret-free Aria knowledge bundle for Google Drive / NotebookLM.

Usage:
    python3 scripts/dev/export_aria_bundle.py --out .aria/knowledge-bundle
"""

from __future__ import annotations

import argparse
import pathlib
import shutil
import time

REPO_ROOT = pathlib.Path(__file__).resolve().parents[2]

INCLUDE_FILES = [
    "README.md",
    "README_CN.md",
    "ARIA.md",
    "CHANGELOG.md",
    "docs/README.md",
    "docs/3d-modeling.md",
    "docs/model-providers.md",
    "docs/plugin-repository-spec.md",
    "docs/aria-model-eval-baseline.md",
    "docs/aria-code-safety.md",
    "docs/ecosystem-overview.md",
    "docs/development/repository-layout.md",
]

INCLUDE_DIRS = [
    "evals/suites",
]

BLOCKED_NAMES = {".env", ".env.local", "id_rsa", "credentials.json"}
BLOCKED_SUFFIXES = {".pem", ".key", ".p12", ".pfx", ".pyc"}


def _is_safe(path: pathlib.Path) -> bool:
    if path.name in BLOCKED_NAMES or path.suffix.lower() in BLOCKED_SUFFIXES:
        return False
    return True


def export_bundle(out_dir: pathlib.Path, extra_reports: list[pathlib.Path] | None = None) -> list[str]:
    if out_dir.exists():
        shutil.rmtree(out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)

    exported: list[str] = []

    for rel in INCLUDE_FILES:
        src = REPO_ROOT / rel
        if src.is_file() and _is_safe(src):
            dst = out_dir / rel
            dst.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(src, dst)
            exported.append(rel)

    for rel_dir in INCLUDE_DIRS:
        src_dir = REPO_ROOT / rel_dir
        if not src_dir.is_dir():
            continue
        for src in sorted(src_dir.rglob("*")):
            if src.is_file() and _is_safe(src):
                rel = src.relative_to(REPO_ROOT).as_posix()
                dst = out_dir / rel
                dst.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(src, dst)
                exported.append(rel)

    for report in extra_reports or []:
        if report.is_file() and _is_safe(report):
            rel = f"reports/{report.name}"
            dst = out_dir / rel
            dst.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(report, dst)
            exported.append(rel)

    manifest_lines = [
        "# Aria Knowledge Bundle",
        "",
        f"- Generated: `{time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime())}`",
        f"- Source repo: `artheras/aria-code`",
        f"- Files: `{len(exported)}`",
        "",
        "Safe to upload to Google Drive or import into NotebookLM (no `.env`, keys, or build artifacts).",
        "",
        "## Included Files",
        "",
    ]
    manifest_lines.extend(f"- `{item}`" for item in exported)
    (out_dir / "MANIFEST.md").write_text("\n".join(manifest_lines) + "\n", encoding="utf-8")
    return exported


def main() -> int:
    parser = argparse.ArgumentParser(description="Export Aria docs and eval suites for Drive / NotebookLM.")
    parser.add_argument(
        "--out",
        default=str(REPO_ROOT / ".aria" / "knowledge-bundle"),
        help="Destination directory (default: .aria/knowledge-bundle)",
    )
    parser.add_argument(
        "--report",
        action="append",
        default=[],
        help="Optional eval/experiment JSON or Markdown report to include under reports/",
    )
    args = parser.parse_args()
    reports = [pathlib.Path(p) for p in args.report]
    exported = export_bundle(pathlib.Path(args.out), reports)
    print(f"Exported {len(exported)} files to {args.out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
