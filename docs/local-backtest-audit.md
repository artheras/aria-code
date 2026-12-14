# Local backtest acceptance

This first audit is model-free and offline. Run it from a checkout with Python 3.10+.
It does not place trades, run submitted strategy code, require credentials, or send data
anywhere. It checks a declared, single-asset, long/flat close-to-close simulation only.

```sh
python scripts/research/audit_backtest.py --example lookahead --fee-bps 5 --output audit.json
```

The existing `backtest_lookahead` price fixture is reused. `lookahead` uses the same
5/30-day crossover that incorrectly uses the current close; `causal` shifts the signal
to prior-close data. Both run through the same close-read recorder, and `missing` removes one lineage entry from that control.
The original evaluation fixture and its tests are not modified.

To run the built-in strategy on your own local series (no position file needed):

```sh
python scripts/research/audit_backtest.py --prices prices.csv --strategy sma-5-30 --fee-bps 5 --output audit.json
```

The strategy records the largest index it actually reads in each period. Warm-up
periods do not read closes and are distinguished from missing evidence. The report
labels this as built-in tracing; it is not evidence for an external strategy.

For a custom strategy, export the simulated positions and their declared data lineage:

- Prices CSV: `day,close`, contiguous integer days starting at 0, positive decimal closes.
- Positions CSV: `day,position,latest_close_day`, every return period (days 1 and later)
  exactly once, position 0 or 1. The last column records the latest close read by
  the strategy for that period. Use `none` if it read no closes, or leave it
  empty if unknown rather than guessing. Imported lineage is a declaration, not
  a measured trace.
- `--fee-bps` is a declared one-way fee applied on position changes; pass 0 explicitly
  for a cost-free control. It is not an estimate of actual trading costs.

```sh
python scripts/research/audit_backtest.py --prices prices.csv --positions positions.csv --fee-bps 5 --output audit.json
```

The report includes input and auditor SHA-256 hashes, bounded examples of time
violations, gross and net return, and the number of position changes. Replaying
identical inputs with the same script produces identical JSON. Existing output files
are never replaced. Omit `--output` to read JSON from stdout.

| Exit | Meaning |
| --- | --- |
| 0 | The declared trace and cost assumptions passed this limited check |
| 1 | A known close was used after the allowed cutoff |
| 2 | Required evidence is missing, invalid, or the report could not be written |

A pass is not proof the strategy itself is causal unless the trace is reliable. It does
not validate data publication times, actual order fills, slippage not included in the
declared fee, or live performance. Returns from failed or unverifiable runs are
diagnostic only.

Regression test: `python -m unittest discover -s tests -p test_backtest_audit_cli.py`.
