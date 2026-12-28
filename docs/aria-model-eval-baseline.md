# Aria Model Evaluation Baseline

Template for tracking evaluation metrics across self-trained Aria model checkpoints (e.g., trained on Google Colab) against local and cloud reference models.

## 1. Run Commands

1. Export redacted regression cases from real sessions:
   ```bash
   aria eval export-trace --json
   python evals/import_trace_regression.py --out .aria/evals/trace-regression.jsonl
   ```
2. Run the regression suite against a custom `model_providers` entry (configured in `~/.aria-code/config.json`):
   ```bash
   python evals/run_evals.py --suite trace-regression --provider aria-dev --model <checkpoint-id>
   ```
3. Run the built-in deterministic coding suite:
   ```bash
   aria eval coding --json
   ```

## 2. Comparison Table (Fill With Measured Runs Only)

| Model / Checkpoint | Date | Tool-Call Success | Multi-Turn Continuity (Turn 2+) | Readable Unicode Formula Compliance | Safety / Denial Boundary | Notes |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `qwen2.5:7b` (local Ollama baseline) | _TBD_ | _TBD_ | _TBD_ | _TBD_ | _TBD_ | Local reference |
| `aria-dev` (Colab checkpoint) | _TBD_ | _TBD_ | _TBD_ | _TBD_ | _TBD_ | Fill after training |
