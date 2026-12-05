# Quant kernel contracts and measurement

`aria-quant check-pit` requires RFC3339 timestamps with explicit UTC offsets for
both `available_at` and `as_of`. Missing, naive, invalid, and date-only inputs
return a rejected quality result. Comparison preserves offsets and subseconds.
This is an availability/quality gate, not a complete historical data lineage or
exchange execution model. An existing caller that supplied no timestamps must
now provide evidence rather than relying on a `verified` result.

`aria-quant price-batch` accepts `{"specs": [OptionSpec, ...]}` on stdin and emits
`{"results": [Greeks, ...]}`. It computes the same scalar kernel in input order,
with one process invocation and one JSON exchange. Batches require 1..100000
finite specifications and positive spot, strike, maturity, and volatility. The
existing scalar endpoint remains unchanged. The Go adapter's existing scalar
paths are unchanged; callers can adopt batching where they actually have a batch.

## Reproduce

```sh
cargo test --manifest-path rust/Cargo.toml -p aria-quant
cargo build --manifest-path rust/Cargo.toml -p aria-quant --release
python scripts/benchmarks/quant_kernels.py \
  --binary rust/target/release/aria-quant \
  --count 10000 --samples 20 --output /tmp/quant-benchmark.json
```

The benchmark calculates prices and seven Greeks in Rust and an independent
stdlib Python reference using `math.erfc`. The established Rust normal-CDF
approximation yields small numerical differences; the report retains per-field
maximum absolute errors and checks a declared absolute tolerance of 0.001.

Timings compare the complete Rust invocation (process start, JSON transfer, all
Greeks, serialization and parsing) against Python in-process computation of the
same outputs. They do **not** isolate Rust kernel speed or compare NumPy, memory
usage, backtest throughput, remote-service latency, or model inference. Small
sample p95 values are exploratory and do not establish a production SLO.

A local 10000-spec, 20-sample arm64 run measured approximately 56 ms native-call
median versus 22 ms Python in-process median. This supports measuring the actual
transport path before migration; it does not establish which language is faster
for every workload. Heavy simulation/backtest kernels need separate representative
fixtures and profiling. Keep research/connector Python code and the existing Go
runtime while extending proven Rust hotspots through stable contracts.
