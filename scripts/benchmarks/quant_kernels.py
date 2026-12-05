#!/usr/bin/env python3
"""Compare batch pricing contracts and measured call latency. No model or network calls."""
import argparse
import json
import math
from pathlib import Path
import platform
import statistics
import subprocess
import time


def reference(s):
    spot, strike, maturity, rate, vol, dividend = (s[k] for k in ('s', 'k', 't', 'r', 'sigma', 'q'))
    root = math.sqrt(maturity)
    d1 = (math.log(spot / strike) + (rate - dividend + .5 * vol * vol) * maturity) / (vol * root)
    d2 = d1 - vol * root
    cdf = lambda x: .5 * math.erfc(-x / math.sqrt(2))
    pdf = math.exp(-.5 * d1 * d1) / math.sqrt(2 * math.pi)
    eq, er = math.exp(-dividend * maturity), math.exp(-rate * maturity)
    if s['is_call']:
        price = spot * eq * cdf(d1) - strike * er * cdf(d2)
        delta = eq * cdf(d1)
        rho = strike * maturity * er * cdf(d2)
        theta = -spot * vol * eq * pdf / (2 * root) + dividend * spot * eq * cdf(d1) - rate * strike * er * cdf(d2)
    else:
        price = strike * er * cdf(-d2) - spot * eq * cdf(-d1)
        delta = -eq * cdf(-d1)
        rho = -strike * maturity * er * cdf(-d2)
        theta = -spot * vol * eq * pdf / (2 * root) - dividend * spot * eq * cdf(-d1) + rate * strike * er * cdf(-d2)
    vega = spot * eq * root * pdf
    return dict(price=price, delta=delta, gamma=eq * pdf / (spot * vol * root), vega=vega,
                theta=theta, rho=rho, vanna=-eq * pdf * d2 / vol, volga=vega * d1 * d2 / vol)


def measure(fn, samples):
    times = []
    output = None
    for _ in range(samples):
        start = time.perf_counter()
        output = fn()
        times.append((time.perf_counter() - start) * 1000)
    ordered = sorted(times)
    return output, {'median_ms': statistics.median(times), 'p95_ms': ordered[math.ceil(.95 * len(times)) - 1],
                    'first_ms': times[0], 'samples': samples}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--count', type=int, default=10000)
    parser.add_argument('--samples', type=int, default=5)
    args = parser.parse_args()
    if not 1 <= args.count <= 100000 or args.samples < 2:
        parser.error('count must be 1..100000; samples >=2')
    binary = args.binary.resolve(strict=True)
    specs = [dict(s=80.0 + i % 41, k=100.0, t=.25 + (i % 4) * .25, r=.03,
                  sigma=.15 + (i % 5) * .05, q=.01, is_call=bool(i % 2)) for i in range(args.count)]
    payload = json.dumps({'specs': specs})
    def native():
        result = subprocess.run([str(binary), 'price-batch'], input=payload, text=True,
                                capture_output=True, timeout=60, check=True)
        return json.loads(result.stdout)['results']
    native_results, native_timing = measure(native, args.samples)
    python_results, python_timing = measure(lambda: [reference(s) for s in specs], args.samples)
    errors = {key: max(abs(a[key] - b[key]) for a, b in zip(native_results, python_results))
              for key in python_results[0]}
    # Rust's existing normal-CDF approximation differs from Python's erfc.
    passed = len(native_results) == len(specs) and all(v <= 1e-3 for v in errors.values())
    report = {'scope': 'Rust process + JSON input/output versus in-process stdlib Python; not isolated kernel speed',
              'platform': platform.platform(), 'count': args.count, 'numerical_pass': passed,
              'absolute_tolerance': 1e-3, 'max_abs_errors': errors,
              'rust_end_to_end': native_timing, 'python_in_process': python_timing,
              'limitations': ['NumPy comparison, peak memory, other kernels and production workloads not measured']}
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report, indent=2) + '\n')
    print(json.dumps(report, indent=2))
    return 0 if passed else 1


if __name__ == '__main__':
    raise SystemExit(main())
