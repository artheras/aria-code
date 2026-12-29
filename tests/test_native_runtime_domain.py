"""File backtest contract through aria-quant and the aria-runtime alias.

Checked-in Python-engine fixtures run without the external oracle.
"""
from __future__ import annotations

import dataclasses
import datetime as dt
import json
import math
import os
from pathlib import Path
import random
import shutil
import subprocess

import pytest

def cases():
    def series(values, opens=None, missing=()):
        return [dict(date=(dt.date(2026, 1, 1) + dt.timedelta(days=i)).isoformat(),
                     open=opens[i] if opens else close, high=close, low=close,
                     close=close, volume=1000)
                for i, close in enumerate(values) if i not in missing]

    common = dict(starting_cash=10000.0, commission=0.0, slippage=0.0)
    yield "next-open-gap", dict(common, data={"AAA": series([10, 20], [10, 20])}, strategy="buy_hold")
    yield "exact-profit", dict(common, data={"AAA": series([10, 12, 12], [10, 10, 12])}, strategy="buy_hold")
    yield "fees-slippage", dict(common, commission=0.01, slippage=0.01, data={"AAA": series([10, 12, 12], [10, 10, 12])}, strategy="buy_hold")
    yield "sma-sell", dict(common, data={"AAA": series([10, 10, 10, 12, 14, 16, 10, 8, 7, 6])}, strategy="sma_cross", fast=2, slow=3)
    yield "missing-days", dict(common, data={"ZZZ": series([10, 12, 11, 9, 10], missing=(2,)), "AAA": series([20, 21, 18, 20, 22], missing=(1,))}, strategy="buy_hold")
    yield "empty", dict(common, data={}, strategy="buy_hold")
    yield "one-bar", dict(common, data={"AAA": series([10])}, strategy="buy_hold")
    yield "empty-series", dict(common, data={"ZZZ": [], "AAA": series([10, 11, 12])}, strategy="buy_hold")
    rng = random.Random(731)
    for i in range(40):
        data = {}
        for symbol in ("ZZZ", "AAA", "MID")[:1 + i % 3]:
            closes, opens = [], []
            last = rng.uniform(50, 150)
            for _ in range(35):
                opens.append(round(last * rng.uniform(0.98, 1.02), 4))
                last = round(last * rng.uniform(0.97, 1.03), 4)
                closes.append(last)
            data[symbol] = series(closes, opens, missing=(8, 19) if symbol == "AAA" else ())
        yield f"deterministic-{i}", dict(common, data=data, commission=0.0005, slippage=0.0005,
                                         strategy="sma_cross" if i % 2 else "buy_hold", fast=3, slow=8)


def expected(request):
    module = pytest.importorskip("arthera_finance.backtest_engine")
    Bar, BacktestEngine, get_strategy = module.Bar, module.BacktestEngine, module.get_strategy
    data = {s: [Bar(**b) for b in bars] for s, bars in request["data"].items()}
    engine = BacktestEngine(**{k: request[k] for k in ("starting_cash", "commission", "slippage", "periods_per_year") if k in request})
    parameters = {k: request[k] for k in ("fast", "slow", "weight") if k in request and (k == "weight" or request["strategy"] == "sma_cross")}
    return dataclasses.asdict(engine.run(data, get_strategy(request["strategy"], **parameters)))


def same_result(got, want, path="result"):
    if isinstance(want, dict):
        assert isinstance(got, dict) and got.keys() == want.keys(), path
        for key in want:
            same_result(got[key], want[key], f"{path}.{key}")
    elif isinstance(want, list):
        assert isinstance(got, list) and len(got) == len(want), path
        for index, (actual, reference) in enumerate(zip(got, want)):
            same_result(actual, reference, f"{path}[{index}]")
    elif isinstance(want, (int, float)):
        assert math.isclose(got, want, rel_tol=1e-12, abs_tol=1e-8), (path, got, want)
    else:
        assert got == want, path


def run_file(command, source):
    return subprocess.run([*command, "--input", str(source)], capture_output=True, text=True, encoding="utf-8",
                          timeout=10)


def command_for(kind):
    key, command = ("ARIA_QUANT_BINARY", "strategy-backtest-file") if kind == "rust" else (
        "ARIA_GO_RUNTIME_BINARY", "backtest")
    binary = os.environ.get(key)
    if not binary:
        pytest.skip(f"Build and configure {key} first")
    return [binary, command]


FIXTURE_FILE = Path(__file__).resolve().parents[1] / "aria-rs/quant/tests/fixtures/strategy-backtest.json"
FIXTURES = json.loads(FIXTURE_FILE.read_text(encoding="utf-8"))


@pytest.mark.parametrize("f", FIXTURES, ids=[f["name"] for f in FIXTURES])
@pytest.mark.parametrize("kind", ["rust", "legacy-alias"])
def test_file_backtest_matches_checked_in_business_results(tmp_path, f, kind):
    command = command_for(kind)
    source = tmp_path / "bars.json"
    source.write_text(json.dumps(f["input"]), encoding="utf-8")
    process = run_file(command, source)
    assert process.returncode == 0 and not process.stderr, (f["name"], process.stderr)
    same_result(json.loads(process.stdout), f["expected"])


@pytest.mark.parametrize("kind", ["rust", "legacy-alias"])
def test_file_backtest_order_and_error_contract(tmp_path, kind):
    command = command_for(kind)
    source = tmp_path / "行情 bars.json"
    source.write_text('{"strategy":"buy_hold","data":{"ZZZ":[],"AAA":[]}}', encoding="utf-8")
    success = run_file(command, source)
    assert success.returncode == 0 and not success.stderr
    assert json.loads(success.stdout)["symbols"] == ["ZZZ", "AAA"]

    def error(result, fragment):
        assert result.returncode == 2 and not result.stdout, (result.returncode, result.stdout, result.stderr)
        assert fragment in json.loads(result.stderr)["error"]

    for invalid, fragment in [
        ('{"data":{"AAA":[],"AAA":[]}}', "duplicate symbol"),
        ('{"data":[]}', "object of symbol/bar arrays"),
        ('{"data":{"AAA":null}}', "invalid backtest input"),
        ('{"data":{},"strategy":"unknown"}', "strategy"),
    ]:
        source.write_text(invalid, encoding="utf-8")
        error(run_file(command, source), fragment)
        assert source.read_text(encoding="utf-8") == invalid
    error(run_file(command, tmp_path / "missing.json"), "could not read backtest input")
    error(run_file(command, tmp_path), "regular file")
    error(subprocess.run(command, capture_output=True, text=True, encoding="utf-8", timeout=10),
          "usage: aria-runtime backtest --input data.json")


@pytest.mark.parametrize("name,case", list(cases()))
def test_native_backtest_matches_live_python_oracle(tmp_path, name, case):
    command = command_for("rust")
    reference = expected(case)
    source = tmp_path / "bars.json"
    source.write_text(json.dumps(case), encoding="utf-8")
    process = run_file(command, source)
    assert process.returncode == 0, (name, process.stderr)
    same_result(json.loads(process.stdout), reference)


@pytest.mark.parametrize("layout", ["frozen", "platform-wheel"])
def test_packaged_quant_helper_is_discovered_without_overrides(tmp_path, layout):
    binaries = {}
    for name, variable in [
        ("aria-runtime", "ARIA_GO_RUNTIME_BINARY"),
        ("aria-native", "ARIA_NATIVE_BINARY"),
        ("aria-quant", "ARIA_QUANT_BINARY"),
    ]:
        source = os.environ.get(variable)
        if not source:
            pytest.skip(f"Build and configure {variable} first")
        binaries[name] = Path(source).resolve(strict=True)

    suffix = ".exe" if os.name == "nt" else ""
    install = tmp_path / "installed bundle" / ("_bin" if layout == "platform-wheel" else "aria-code-bin")
    helper = install / "_internal" if layout == "frozen" else install
    helper.mkdir(parents=True)
    for name, binary in binaries.items():
        shutil.copy2(binary, (helper if name == "aria-quant" else install) / (name + suffix))
    workspace = tmp_path / "empty project"
    workspace.mkdir()
    empty_path = tmp_path / "empty PATH"
    empty_path.mkdir()
    env = dict(os.environ, PATH=str(empty_path), ARIA_OFFLINE="1", ARIA_HOME=str(tmp_path / "state"))
    for key in ("ARIA_QUANT_BINARY", "ARIA_GO_RUNTIME_BINARY", "ARIA_NATIVE_BINARY", "ARIA_RUNTIME"):
        env.pop(key, None)

    def run(name, *args):
        return subprocess.run(
            [str(install / (name + suffix)), *args], env=env, cwd=workspace,
            capture_output=True, text=True, encoding="utf-8", timeout=15,
        )

    source = workspace / "行情 bars.json"
    original = json.dumps(FIXTURES[0]["input"]).encode()
    source.write_bytes(original)
    result = run("aria-runtime", "backtest", "--input", str(source))
    assert result.returncode == 0, (result.stdout, result.stderr)
    same_result(json.loads(result.stdout), FIXTURES[0]["expected"])
    assert source.read_bytes() == original

    result = run(
        "aria-native", "native-tool", "price_option",
        json.dumps({"s": 100, "k": 100, "t": 1, "r": 0.05, "sigma": 0.20}),
    )
    assert result.returncode == 0, (result.stdout, result.stderr)
    option = json.loads(result.stdout)
    assert option["ok"] is True
    assert option["data"]["source"] == "aria-quant"
    assert option["data"]["greeks"]["price"] == pytest.approx(10.4506, abs=0.001)
    assert list(workspace.iterdir()) == [source]
