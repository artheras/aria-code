#!/usr/bin/env python3
"""Offline acceptance for an explicitly declared daily close-to-close backtest."""

import argparse
import csv
import hashlib
import io
import json
import sys
from decimal import Decimal, DecimalException, localcontext
from pathlib import Path

SCHEMA = "aria.backtest-audit.v1"
SAMPLE = Path(__file__).resolve().parents[2] / "evals/fixtures/backtest_lookahead/prices.csv"
MAX_BYTES = 4 * 1024 * 1024
MAX_ROWS = 20000
ZERO = Decimal(0)
ONE = Decimal(1)
CONTRACT = {
    "kind": "single-asset daily close-to-close; long or flat",
    "timing": "Position for day t earns close[t-1] to close[t]. Its latest observed close must be at most t-1.",
    "cost": "One-way fee on every change of position, applied in the return period. No forced terminal liquidation.",
    "limits": "Trusts the provided lineage; does not inspect strategy code or certify exchange fills, market data availability, or live performance.",
}


class EvidenceError(ValueError):
    pass


def digest(data):
    return hashlib.sha256(data).hexdigest()


def digest_obj(value):
    return digest(json.dumps(value, sort_keys=True, separators=(",", ":")).encode())


def read_input(path):
    with path.open("rb") as source:
        data = source.read(MAX_BYTES + 1)
    if not data or len(data) > MAX_BYTES:
        raise EvidenceError("Input is empty or exceeds 4 MiB.")
    return data


def csv_rows(data, fields):
    reader = csv.DictReader(io.StringIO(data.decode("utf-8-sig"), newline=""), strict=True)
    if reader.fieldnames != fields:
        raise EvidenceError("Expected CSV headers: " + ",".join(fields))
    rows = []
    for row in reader:
        if len(rows) == MAX_ROWS:
            raise EvidenceError("Too many input rows.")
        if None in row or any(value is None for value in row.values()):
            raise EvidenceError(f"Invalid CSV row at line {reader.line_num}.")
        rows.append(row)
    return rows


def parse_decimal(text):
    if len(text) > 32:
        raise EvidenceError("Numeric input is too long.")
    value = Decimal(text)
    if not value.is_finite() or abs(value) > Decimal("1000000000"):
        raise EvidenceError("Numeric input must be finite and in range.")
    return value


def prices_from(data):
    rows = csv_rows(data, ["day", "close"])
    if len(rows) < 2:
        raise EvidenceError("Need at least two prices.")
    result = []
    for day, row in enumerate(rows):
        if row["day"] != str(day):
            raise EvidenceError("Price days must be contiguous integers starting at 0.")
        close = parse_decimal(row["close"])
        if close < Decimal("0.000001"):
            raise EvidenceError(f"Close must be at least 0.000001 at day {day}.")
        result.append(close)
    return result


def positions_from(data, count):
    rows = csv_rows(data, ["day", "position", "latest_close_day"])
    if len(rows) != count - 1:
        raise EvidenceError("Position CSV must cover every return period exactly once.")
    result = []
    for day, row in enumerate(rows, 1):
        if row["day"] != str(day) or row["position"] not in {"0", "1"}:
            raise EvidenceError(f"Expected day {day} with position 0 or 1.")
        stamp = row["latest_close_day"]
        if stamp and stamp != "none" and (len(stamp) > 6 or not stamp.isascii() or not stamp.isdecimal()):
            raise EvidenceError(f"Invalid close lineage for day {day}.")
        latest = -1 if stamp == "none" else int(stamp) if stamp else None
        if latest is not None and latest >= count:
            raise EvidenceError(f"Lineage references a missing close on day {day}.")
        result.append((int(row["position"]), latest))
    return result


class CloseReadTrace:
    """Record actual reads through this built-in strategy's only price input."""

    def __init__(self, closes):
        self._closes = closes
        self.latest = None

    def close(self, index):
        if not 0 <= index < len(self._closes):
            raise EvidenceError("Strategy requested a close outside the price series.")
        self.latest = index if self.latest is None else max(self.latest, index)
        return self._closes[index]

    def stamp(self):
        return "none" if self.latest is None else str(self.latest)


def crossover(lookup, end):
    if end < 29:
        return 0
    window = [lookup(index) for index in range(end - 29, end + 1)]
    return int(sum(window[-5:]) * 30 > sum(window) * 5)


def sample_positions(closes, mode):
    """Execute a built-in crossover with traced close reads before replay."""
    records = ["day,position,latest_close_day"]
    for day in range(1, len(closes)):
        reads = CloseReadTrace(closes)
        position = crossover(reads.close, day if mode == "lookahead" else day - 1)
        latest = "" if mode == "missing" and day == 40 else reads.stamp()
        records.append(f"{day},{position},{latest}")
    return ("\n".join(records) + "\n").encode()


def replay(closes, positions, fee_bps):
    gross = net = ONE
    changes = 0
    previous = 0
    for day, (position, _) in enumerate(positions, 1):
        change = abs(position - previous)
        changes += change
        gain = position * (closes[day] / closes[day - 1] - ONE)
        gross *= ONE + gain
        if fee_bps is not None:
            net *= (ONE - fee_bps * change / Decimal(10000)) * (ONE + gain)
        previous = position
    return {
        "gross_return": format(gross - ONE, ".12f"),
        "net_return": format(net - ONE, ".12f") if fee_bps is not None else None,
        "position_changes": changes,
    }


def audit(price_bytes, position_bytes, fee_text, lineage_mode="declared-csv"):
    with localcontext() as ctx:
        ctx.prec = 34
        closes = prices_from(price_bytes)
        positions = positions_from(position_bytes, len(closes))
        fee = None if fee_text is None else parse_decimal(fee_text)
        if fee is not None and not ZERO <= fee <= Decimal(1000):
            raise EvidenceError("One-way fee must be between 0 and 1000 basis points.")
        missing, future = [], []
        for day, (_, latest) in enumerate(positions, 1):
            if latest is None:
                missing.append(day)
            elif latest >= day:
                future.append({"period_day": day, "latest_close_day": latest, "cutoff_day": day - 1})
        timing = "failed" if future else "unverifiable" if missing else "passed"
        status = "failed" if future else "unverifiable" if missing or fee is None else "passed"
        inputs = {
            "lineage_mode": lineage_mode,
            "prices_sha256": digest(price_bytes),
            "positions_sha256": digest(position_bytes),
            "auditor_sha256": digest(Path(__file__).read_bytes()),
            "fee_bps": str(fee.normalize()) if fee is not None and fee else "0" if fee == ZERO else None,
        }
        return {
            "schema": SCHEMA,
            "status": status,
            "contract": CONTRACT,
            "inputs": inputs,
            "replay_id": digest_obj({"schema": SCHEMA, **inputs}),
            "checks": {
                "point_in_time": {
                    "status": timing, "future_count": len(future), "missing_count": len(missing),
                    "no_close_reads_count": sum(latest == -1 for _, latest in positions),
                    "future_examples": future[:5], "missing_examples": missing[:5],
                },
                "transaction_cost": {
                    "status": "passed" if fee is not None else "unverifiable",
                    "explicit_zero_fee": fee is not None and fee == ZERO,
                    "claim": "Declared cost model was applied; real costs were not independently verified.",
                },
            },
            "metrics": replay(closes, positions, fee),
            "metrics_usable_for_comparison": status == "passed",
        }


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--example", choices=["causal", "lookahead", "missing"])
    parser.add_argument("--prices", type=Path)
    parser.add_argument("--strategy", choices=["sma-5-30"], help="Run and trace a built-in strategy on a local prices CSV.")
    parser.add_argument("--positions", type=Path)
    parser.add_argument("--fee-bps", help="Declared one-way trading cost. Supply 0 explicitly for a cost-free control.")
    parser.add_argument("--output", type=Path, help="New report file; otherwise emit JSON to stdout.")
    args = parser.parse_args(argv)
    if args.example is not None and (args.prices is not None or args.positions is not None or args.strategy is not None):
        parser.error("Use --example without other input options.")
    if args.example is None and (args.prices is None or (args.positions is None) == (args.strategy is None)):
        parser.error("Use --prices with exactly one of --positions or --strategy.")
    result = None
    try:
        a = read_input(SAMPLE if args.example else args.prices)
        if args.example or args.strategy:
            with localcontext() as ctx:
                ctx.prec = 34
                b = sample_positions(prices_from(a), args.example or "causal")
            lineage_mode = f"built-in-sma-5-30:{args.example or 'causal'}"
        else:
            b = read_input(args.positions)
            lineage_mode = "declared-csv"
        result = audit(a, b, args.fee_bps, lineage_mode)
    except (EvidenceError, DecimalException, OSError, UnicodeError, csv.Error) as err:
        reason = str(err) if isinstance(err, EvidenceError) else type(err).__name__
        result = {"schema": SCHEMA, "status": "unverifiable", "reason": reason}
    report = json.dumps(result, indent=2, sort_keys=True) + "\n"
    if args.output is None:
        sys.stdout.write(report)
    else:
        try:
            with args.output.open("x", encoding="utf-8", newline="\n") as dest:
                dest.write(report)
        except OSError as err:
            print(f"Could not write a new report: {err.strerror}", file=sys.stderr)
            return 2
    return {"passed": 0, "failed": 1, "unverifiable": 2}[result["status"]]


if __name__ == "__main__":
    sys.exit(main())
