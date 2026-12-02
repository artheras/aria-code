package quant

import (
	"encoding/json"
	"math"
	"os"
	"path/filepath"
	"testing"
)

func TestRunSignalBacktestEmptyAndUptrend(t *testing.T) {
	empty := RunSignalBacktest(nil, SignalBacktestConfig{InitialCapital: 50000})
	if empty.FinalEquity != 50000 || empty.TotalTrades != 0 {
		t.Fatalf("unexpected empty backtest result: %+v", empty)
	}

	bars := []SignalBarInput{
		{Date: "2026-01-01", Open: 100, High: 101, Low: 99, Close: 100, Signal: 1.0},
		{Date: "2026-01-02", Open: 100, High: 106, Low: 100, Close: 105, Signal: 1.0},
		{Date: "2026-01-03", Open: 105, High: 112, Low: 104, Close: 110, Signal: 1.0},
		{Date: "2026-01-04", Open: 110, High: 115, Low: 109, Close: 114, Signal: 0.0},
	}
	res := RunSignalBacktest(bars, SignalBacktestConfig{
		InitialCapital: 100000,
		CommissionBps:  5,
		SlippageBps:    2,
		AllowShort:     false,
		PeriodsPerYear: 252,
	})
	if res.FinalEquity <= 100000 || res.TotalReturnPct <= 0 {
		t.Fatalf("expected positive return on uptrend, got %+v", res)
	}
	if res.TotalTrades < 2 || res.TotalCommission <= 0 {
		t.Fatalf("expected at least entry+exit trades and commission, got %+v", res)
	}
	if len(res.EquityCurve) != len(bars) {
		t.Fatalf("expected %d equity points, got %d", len(bars), len(res.EquityCurve))
	}
}

func TestSharedBacktestContract(t *testing.T) {
	raw, err := os.ReadFile(filepath.Join("..", "..", "..", "tests", "fixtures", "quant_backtest_contract.json"))
	if err != nil {
		t.Fatalf("read shared backtest contract: %v", err)
	}
	var fx struct {
		Bars               []SignalBarInput `json:"bars"`
		InitialCapital     float64          `json:"initial_capital"`
		CommissionBps      float64          `json:"commission_bps"`
		SlippageBps        float64          `json:"slippage_bps"`
		AllowShort         bool             `json:"allow_short"`
		PeriodsPerYear     float64          `json:"periods_per_year"`
		ExpectedFinalEq    float64          `json:"expected_final_equity"`
		ExpectedReturnPct  float64          `json:"expected_total_return_pct"`
		ExpectedTrades     int              `json:"expected_total_trades"`
		ExpectedCommission float64          `json:"expected_total_commission"`
		Tolerance          float64          `json:"tolerance"`
	}
	if err := json.Unmarshal(raw, &fx); err != nil {
		t.Fatalf("parse shared backtest contract: %v", err)
	}
	res := RunSignalBacktest(fx.Bars, SignalBacktestConfig{
		InitialCapital: fx.InitialCapital,
		CommissionBps:  fx.CommissionBps,
		SlippageBps:    fx.SlippageBps,
		AllowShort:     fx.AllowShort,
		PeriodsPerYear: fx.PeriodsPerYear,
	})
	if res.TotalTrades != fx.ExpectedTrades {
		t.Fatalf("total_trades mismatch: got %d, want %d", res.TotalTrades, fx.ExpectedTrades)
	}
	if math.Abs(res.FinalEquity-fx.ExpectedFinalEq) > fx.Tolerance {
		t.Fatalf("final_equity mismatch: got %v, want %v", res.FinalEquity, fx.ExpectedFinalEq)
	}
	if math.Abs(res.TotalReturnPct-fx.ExpectedReturnPct) > fx.Tolerance {
		t.Fatalf("total_return_pct mismatch: got %v, want %v", res.TotalReturnPct, fx.ExpectedReturnPct)
	}
	if math.Abs(res.TotalCommission-fx.ExpectedCommission) > fx.Tolerance {
		t.Fatalf("total_commission mismatch: got %v, want %v", res.TotalCommission, fx.ExpectedCommission)
	}
}
