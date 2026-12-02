"""Unit tests for services/aria-bots/src/aria_bots/market.py."""

from __future__ import annotations

import asyncio
import sys
from pathlib import Path

import pytest

BOTS_SRC = Path(__file__).resolve().parents[1] / "services" / "aria-bots" / "src"
if str(BOTS_SRC) not in sys.path:
    sys.path.insert(0, str(BOTS_SRC))

from aria_bots import engine, market  # noqa: E402


def test_parse_daemon_json_handles_direct_and_noisy_output() -> None:
    assert market._parse_daemon_json('{"symbol":"AAPL","price":190.5}') == {
        "symbol": "AAPL",
        "price": 190.5,
    }
    noisy = 'warning: cache miss\n{"title":"Morning","body":"ok"}\n'
    assert market._parse_daemon_json(noisy) == {"title": "Morning", "body": "ok"}

    with pytest.raises(market.MarketError, match="无效的 JSON"):
        market._parse_daemon_json("not json at all")


def test_price_card_formats_currencies_and_direction_colors() -> None:
    title, body, color = market.price_card(
        {"symbol": "600519.SH", "price": 1680.5, "currency": "CNY", "change_pct": 2.34, "source": "eastmoney"}
    )
    assert title == "📈 600519.SH"
    assert "¥1,680.500" in body
    assert "+2.34%" in body
    assert "eastmoney" in body
    assert color == "red"

    title_down, body_down, color_down = market.price_card(
        {"symbol": "NVDA", "price": 120.0, "currency": "USD", "change_pct": -1.5}
    )
    assert title_down == "📉 NVDA"
    assert "$120.000" in body_down
    assert color_down == "green"

    title_flat, body_flat, color_flat = market.price_card(
        {"symbol": "0700.HK", "price": 380.0, "currency": "HKD"}
    )
    assert title_flat == "📈 0700.HK"
    assert "HK$380.000" in body_flat
    assert color_flat == "blue"


def test_add_alert_validates_condition_and_daemon_missing_runtime(monkeypatch: pytest.MonkeyPatch) -> None:
    with pytest.raises(market.MarketError, match="条件必须是"):
        asyncio.run(market.add_alert("AAPL", "invalid_cond", "200"))

    monkeypatch.setattr(engine, "find_engine", lambda: None)
    with pytest.raises(market.MarketError, match="未找到 aria-runtime"):
        asyncio.run(market.status())
