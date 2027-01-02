# Examples

These examples are lightweight entrypoints for testing Aria Code workflows after
installing from source or npm.

## Developer trial

[`developer-trial/`](developer-trial/) holds a tiny `hello.py` workspace and a
dated sample receipt. Follow [docs/developer-demo.md](../docs/developer-demo.md)
to verify the receipt and run `aria-code review --base main --fail-on P1`.

## CLI

```bash
aria /doctor
aria "分析苹果股票和走势"
aria "/ta AAPL"
aria "/backtest momentum AAPL --period 1y"
```

## SDK Direction

The SDK/runtime migration should make workflows callable without importing
`aria_cli.py` directly:

```python
from packages.aria_sdk import AriaClient

client = AriaClient()
result = client.run("分析苹果股票和走势")
print(result.text)
```

The exact SDK surface is still evolving. Keep examples small and update them
when the stable client API changes.
