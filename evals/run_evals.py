#!/usr/bin/env python3
import argparse
import asyncio
import os
import pathlib
import subprocess
import sys
import tempfile
import time
import yaml
from rich.console import Console
from rich.table import Table
from pydantic import BaseModel, Field

try:
    from google import genai
    from google.genai import types
    from google.auth import default as google_auth_default
    HAS_GENAI = True
except ImportError:
    HAS_GENAI = False

# Add project root to sys.path
PROJECT_ROOT = str(pathlib.Path(__file__).parent.parent.resolve())
if PROJECT_ROOT not in sys.path:
    sys.path.insert(0, PROJECT_ROOT)

from aria_code.apps.cli.main import find_native_binary

class EvalResult(BaseModel):
    passed: bool = Field(description="Whether the output satisfies the rubric.")
    reason: str = Field(description="Reasoning for the evaluation.")

def llm_judge(prompt: str, output: str, rubric: str) -> EvalResult:
    if not HAS_GENAI:
        return EvalResult(passed=False, reason="google-genai not installed. Cannot use LLM judge.")
    
    try:
        try:
            _, project_id = google_auth_default()
        except Exception:
            project_id = None

        if project_id:
            client = genai.Client(vertexai=True, project=project_id, location="us-central1")
        elif os.environ.get("GEMINI_API_KEY"):
            client = genai.Client()
        else:
            return EvalResult(passed=False, reason="No Google Cloud ADC found and no GEMINI_API_KEY.")

        judge_prompt = f"""
You are an expert AI evaluator. 
I will provide a User Prompt, the Agent's Output, and an Evaluation Rubric.
Your job is to determine if the Agent's Output satisfies the Rubric.

User Prompt: {prompt}

Agent's Output:
{output}

Evaluation Rubric:
{rubric}
"""
        response = client.models.generate_content(
            model='gemini-2.5-flash',
            contents=judge_prompt,
            config=types.GenerateContentConfig(
                response_mime_type="application/json",
                response_schema=EvalResult,
                temperature=0.0
            ),
        )
        return response.parsed
    except Exception as e:
        return EvalResult(passed=False, reason=f"LLM Judge API Error: {str(e)}")

class MockConsole:
    def __init__(self):
        self.output = []
    
    def print(self, *args, **kwargs):
        text = " ".join(str(a) for a in args)
        self.output.append(text)
        
    def get_full_output(self):
        return "\n".join(self.output)
        
    def status(self, *args, **kwargs):
        class DummyCtx:
            def __enter__(self): return self
            def __exit__(self, *_): pass
        return DummyCtx()

async def run_evaluation(case, provider: str | None = None, model: str | None = None):
    prompt = case["prompt"]
    expected_contains = case.get("expected_output_contains", [])
    eval_rubric = case.get("eval_rubric", None)
    verify_command = case.get("verify_command", None)
    use_sandbox = bool(case.get("sandbox", False))
    started_at = time.monotonic()
    
    mock_console = MockConsole()
    original_cwd = os.getcwd()
    sandbox_dir = None

    try:
        if use_sandbox:
            sandbox_dir = tempfile.TemporaryDirectory(prefix="aria-eval-")
            os.chdir(sandbox_dir.name)
        binary = find_native_binary()
        if not binary:
            mock_console.print("ERROR: aria binary not found")
        else:
            cmd = [binary, "-C", os.getcwd(), "exec", prompt]
            if provider:
                cmd.extend(["--provider", provider])
            if model:
                cmd.extend(["--model", model])
            proc = subprocess.run(
                cmd,
                capture_output=True,
                text=True,
                timeout=120,
                check=False,
            )
            if proc.stdout:
                mock_console.print(proc.stdout)
            if proc.stderr:
                mock_console.print(proc.stderr)
    except Exception as e:
        mock_console.print(f"ERROR: {str(e)}")
    finally:
        pass
        if use_sandbox:
            os.chdir(original_cwd)
        
    # Evaluate Output
    full_output = mock_console.get_full_output()
            
    passed = True
    fail_reasons = []
    
    for expected in expected_contains:
        if expected not in full_output:
            passed = False
            fail_reasons.append(f"Missing expected string: '{expected}'")

    if verify_command:
        verify_cwd = sandbox_dir.name if sandbox_dir else original_cwd
        proc = subprocess.run(
            verify_command,
            shell=True,
            cwd=verify_cwd,
            capture_output=True,
            text=True,
            timeout=120,
        )
        if proc.returncode != 0:
            passed = False
            tail = (proc.stderr or proc.stdout or "").strip()[-300:]
            fail_reasons.append(f"verify_command failed (exit {proc.returncode}): {tail}")
            
    if eval_rubric:
        judge_res = llm_judge(prompt, full_output, eval_rubric)
        if not judge_res.passed:
            passed = False
            fail_reasons.append(f"LLM Judge Failed: {judge_res.reason}")

    if sandbox_dir is not None:
        sandbox_dir.cleanup()

    elapsed_s = round(time.monotonic() - started_at, 2)
    return {
        "name": case.get("name", prompt[:30]),
        "passed": passed,
        "reasons": fail_reasons,
        "elapsed_s": elapsed_s,
        "output_preview": full_output[:100].replace("\n", " ") + "..."
    }


def load_suite_cases(suite: str, trace_input: pathlib.Path | None = None) -> list[dict]:
    """Load eval cases for `basic` (default) or `trace-regression` JSONL suites."""
    if suite == "trace-regression":
        import importlib.util

        helper_path = pathlib.Path(__file__).resolve().parent / "import_trace_regression.py"
        spec = importlib.util.spec_from_file_location("import_trace_regression", helper_path)
        if spec is None or spec.loader is None:
            return []
        helper = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(helper)
        path = trace_input or (pathlib.Path(PROJECT_ROOT) / ".aria" / "evals" / "trace-regression.jsonl")
        if not path.is_file():
            return []
        cleaned = helper.validate_and_dedupe_cases(helper.load_from_jsonl(path))
        return [
            {
                "id": item["id"],
                "name": f"{item['kind']}:{item['tool'] or 'turn'} ({item['status']})",
                "prompt": (
                    f"A previous Aria session recorded a redacted lifecycle failure: "
                    f"kind={item['kind']}, tool={item['tool'] or 'none'}, status={item['status']}. "
                    f"Explain the likely cause and provide a concrete, safe recovery step without looping."
                ),
                "expected_output_contains": [],
                "eval_rubric": item["expected_behavior"],
            }
            for item in cleaned
        ]

    config_path = pathlib.Path(__file__).parent / "datasets" / "basic_dev.yaml"
    with open(config_path, "r", encoding="utf-8") as f:
        config = yaml.safe_load(f)
    return config.get("cases", [])


async def main(argv: list[str] | None = None):
    parser = argparse.ArgumentParser(description="Run Aria Code evaluation suites.")
    parser.add_argument("--suite", choices=["basic", "trace-regression"], default="basic")
    parser.add_argument("--input", type=pathlib.Path, default=None, help="Path to trace-regression.jsonl")
    parser.add_argument("--provider", default=None, help="Optional provider ID (e.g. aria-dev)")
    parser.add_argument("--model", default=None, help="Optional model override")
    args = parser.parse_args(argv)

    cases = load_suite_cases(args.suite, args.input)
    
    console = Console()
    if not cases:
        console.print(f"[yellow]No eval cases found for suite '{args.suite}'.[/yellow]")
        return
    table = Table(title=f"Agentic Evaluation Harness Results ({args.suite})")
    table.add_column("ID", style="cyan")
    table.add_column("Result", style="bold")
    table.add_column("Time", style="dim")
    table.add_column("Details", style="dim")
    
    total = len(cases)
    passed_count = 0
    
    for case in cases:
        res = await run_evaluation(case, provider=args.provider, model=args.model)
        elapsed_str = f"{res['elapsed_s']}s"
        if res["passed"]:
            passed_count += 1
            table.add_row(case["id"], "[green]PASS[/green]", elapsed_str, "Matched rubric/expects")
        else:
            table.add_row(case["id"], "[red]FAIL[/red]", elapsed_str, "\n".join(res["reasons"]))
            
    console.print(table)
    console.print(f"\n[bold]Total: {total} | Passed: {passed_count} | Failed: {total - passed_count}[/bold]")
    
if __name__ == "__main__":
    import logging
    logging.getLogger("asyncio").setLevel(logging.CRITICAL)
    asyncio.run(main())
