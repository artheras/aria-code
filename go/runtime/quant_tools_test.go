package main

import (
	"context"
	"encoding/json"
	"math"
	"os"
	"path/filepath"
	"reflect"
	"testing"
)

func TestPriceOptionTool(t *testing.T) {
	ctx := context.Background()

	// 1. European Call with Greeks
	res := priceOptionTool(ctx, map[string]any{
		"s":       100.0,
		"k":       100.0,
		"t":       1.0,
		"r":       0.05,
		"sigma":   0.20,
		"is_call": true,
	})
	if !res.Success {
		t.Fatalf("priceOptionTool failed: %s", res.Error)
	}
	greeks, ok := res.Data["greeks"].(map[string]any)
	if !ok {
		t.Fatalf("expected greeks map, got %#v", res.Data)
	}
	price := greeks["price"].(float64)
	if math.Abs(price-10.4506) > 0.01 {
		t.Fatalf("expected price ~10.45, got %f", price)
	}

	// 2. American Option Price + Implied Volatility
	resAmer := priceOptionTool(ctx, map[string]any{
		"s":            100.0,
		"k":            105.0,
		"t":            0.5,
		"r":            0.04,
		"sigma":        0.25,
		"is_call":      false,
		"american":     true,
		"market_price": 8.50,
	})
	if !resAmer.Success {
		t.Fatalf("priceOptionTool with american failed: %s", resAmer.Error)
	}
	amerPrice, ok := resAmer.Data["american_price"].(float64)
	if !ok || amerPrice <= 0 {
		t.Fatalf("expected valid american price, got %v", resAmer.Data["american_price"])
	}
	iv, ok := resAmer.Data["implied_volatility"].(float64)
	if !ok || iv <= 0 {
		t.Fatalf("expected valid implied vol, got %v", resAmer.Data["implied_volatility"])
	}
}

func TestOptimizePortfolioTool(t *testing.T) {
	ctx := context.Background()

	res := optimizePortfolioTool(ctx, map[string]any{
		"assets":  []any{"AAPL", "NVDA", "TLT"},
		"returns": []any{0.15, 0.25, 0.04},
		"cov_matrix": []any{
			[]any{0.04, 0.02, 0.001},
			[]any{0.02, 0.09, 0.002},
			[]any{0.001, 0.002, 0.015},
		},
	})
	if !res.Success {
		t.Fatalf("optimizePortfolioTool failed: %s", res.Error)
	}
	rp, ok := res.Data["risk_parity"].(map[string]any)
	if !ok {
		t.Fatalf("expected risk_parity allocation, got %#v", res.Data)
	}
	rpWeights := rp["weights"].([]float64)
	if len(rpWeights) != 3 {
		t.Fatalf("expected 3 weights, got %d", len(rpWeights))
	}
	sum := 0.0
	for _, w := range rpWeights {
		sum += w
	}
	if math.Abs(sum-1.0) > 1e-4 {
		t.Fatalf("expected weights sum to 1.0, got %f", sum)
	}
}

func TestRunBacktestTool(t *testing.T) {
	ctx := context.Background()

	res := runBacktestTool(ctx, map[string]any{
		"bars": []any{
			map[string]any{"date": "2026-01-01", "close": 100.0, "signal": 1.0},
			map[string]any{"date": "2026-01-02", "close": 110.0, "signal": 1.0},
			map[string]any{"date": "2026-01-03", "close": 105.0, "signal": 0.0},
		},
		"initial_capital": 100000.0,
		"commission_bps":  5.0,
		"slippage_bps":    5.0,
	})
	if !res.Success {
		t.Fatalf("runBacktestTool failed: %s", res.Error)
	}
	ret, ok := res.Data["total_return_pct"].(float64)
	if !ok || ret <= 0 {
		t.Fatalf("expected positive total_return_pct, got %v", res.Data["total_return_pct"])
	}
	trades, ok := res.Data["total_trades"].(int)
	if !ok || trades < 2 {
		t.Fatalf("expected at least 2 trades, got %v", res.Data["total_trades"])
	}
}

func TestValuationAgentToolsUseRustContract(t *testing.T) {
	if findQuantBinary() == "" {
		t.Skip("aria-quant is not built")
	}
	ctx := context.Background()
	tests := []struct {
		name   string
		run    func(context.Context, map[string]any) toolResult
		input  map[string]any
		direct map[string]any
		bad    map[string]any
		err    string
	}{
		{
			"dcf", dcfValuationTool,
			map[string]any{"base_fcf": 100.0, "wacc": 0.1, "growth_rates": []any{0.1, 0.08, 0.06}, "current_price": -1.0},
			map[string]any{"base_fcf": 100.0, "wacc": 0.1, "growth_rates": []any{0.1, 0.08, 0.06}, "terminal_growth": 0.025, "diluted_shares": 1.0},
			map[string]any{"base_fcf": 100.0, "wacc": 0.1, "growth_rates": []any{0.1, "0.08"}},
			"growth_rates[1] must be numeric",
		},
		{
			"wacc", waccValuationTool,
			map[string]any{"risk_free_rate": 0.04, "beta": 1.2, "equity_risk_premium": 0.05, "cost_of_debt": 0.06, "tax_rate": 0.25, "equity_value": 800.0},
			map[string]any{"risk_free_rate": 0.04, "beta": 1.2, "equity_risk_premium": 0.05, "cost_of_debt": 0.06, "tax_rate": 0.25, "equity_value": 800.0, "debt_value": 0.0},
			map[string]any{"risk_free_rate": 0.04, "beta": 1.2, "equity_risk_premium": 0.05, "cost_of_debt": 0.06, "tax_rate": 1.25, "equity_value": 800.0},
			"WACC error: tax_rate must be in [0, 1]",
		},
		{
			"peer-comps", peerCompsTool,
			map[string]any{"peers": []any{map[string]any{"symbol": "A", "ev_ebitda": 12.0}}, "target_ebitda": 80.0, "diluted_shares": -1.0},
			map[string]any{"peers": []any{map[string]any{"symbol": "A", "ev_ebitda": 12.0}}, "target_ebitda": 80.0, "diluted_shares": 1.0},
			map[string]any{"peers": []any{}},
			"peers must be a non-empty array of objects",
		},
	}
	for _, tc := range tests {
		t.Run(tc.name, func(t *testing.T) {
			want, err := runNativeQuantTool(ctx, tc.name, tc.direct)
			if err != nil {
				t.Fatal(err)
			}
			want["source"] = "aria-quant"
			if got := tc.run(ctx, tc.input); !got.Success || !reflect.DeepEqual(got.Data, want) {
				t.Fatalf("agent valuation %#v does not match direct result %#v", got, want)
			}
			if got := tc.run(ctx, tc.bad); got.Success || got.Error != tc.err {
				t.Fatalf("expected %q, got %#v", tc.err, got)
			}
		})
	}
}

func TestPortfolioAndRiskAgentToolsUseRustContract(t *testing.T) {
	if findQuantBinary() == "" {
		t.Skip("aria-quant is not built")
	}
	ctx := context.Background()
	series := []any{0.01, -0.02, 0.015, -0.005, 0.02}
	portfolioInput := map[string]any{
		"assets":     []any{"A", "B"},
		"returns":    []any{0.08, 0.12},
		"cov_matrix": []any{[]any{0.04, 0.01}, []any{0.01, 0.09}},
	}
	tests := []struct {
		method string
		run    func(context.Context, map[string]any) toolResult
		input  map[string]any
		direct map[string]any
		bad    map[string]any
		err    string
	}{
		{
			"portfolio", optimizePortfolioTool, portfolioInput, portfolioInput,
			map[string]any{"assets": []any{"A"}, "returns": []any{0.08}, "cov_matrix": []any{[]any{nil}}},
			"cov_matrix[0][0] must be numeric",
		},
		{
			"risk-metrics", riskMetricsTool,
			map[string]any{"returns": series},
			map[string]any{"series": series, "is_returns": true, "periods_per_year": 252, "risk_free_rate": 0.02},
			map[string]any{"returns": []any{0.01, "0.02"}},
			"series[1] must be numeric",
		},
	}
	for _, tc := range tests {
		t.Run(tc.method, func(t *testing.T) {
			want, err := runNativeQuantTool(ctx, tc.method, tc.direct)
			if err != nil {
				t.Fatal(err)
			}
			want["source"] = "aria-quant"
			if tc.method == "portfolio" {
				for _, key := range []string{"risk_parity", "minimum_variance"} {
					allocation := want[key].(map[string]any)
					allocation["weights"] = toFloatSlice(allocation["weights"])
				}
			}
			if got := tc.run(ctx, tc.input); !got.Success || !reflect.DeepEqual(got.Data, want) {
				t.Fatalf("agent result %#v does not match direct result %#v", got, want)
			}
			if got := tc.run(ctx, tc.bad); got.Success || got.Error != tc.err {
				t.Fatalf("expected %q, got %#v", tc.err, got)
			}
		})
	}
}

func TestAgentBacktestMatchesTypedQuant(t *testing.T) {
	if findQuantBinary() == "" {
		t.Skip("aria-quant is not built")
	}
	path := filepath.Join("..", "..", "rust", "quant", "tests", "fixtures", "agent-backtest.json")
	raw, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	var fixtures []struct {
		Name  string         `json:"name"`
		Agent map[string]any `json:"agent"`
		Typed map[string]any `json:"typed"`
	}
	if err := json.Unmarshal(raw, &fixtures); err != nil {
		t.Fatal(err)
	}
	ctx := context.Background()
	for _, fixture := range fixtures {
		t.Run(fixture.Name, func(t *testing.T) {
			want, err := runNativeQuantTool(ctx, "backtest", fixture.Typed)
			if err != nil {
				t.Fatal(err)
			}
			want["total_trades"] = int(want["total_trades"].(float64))
			want["recent_trades"] = want["trades"]
			delete(want, "trades")
			want["source"] = "aria-quant"
			got := runBacktestTool(ctx, fixture.Agent)
			if !got.Success || !reflect.DeepEqual(got.Data, want) {
				t.Fatalf("agent result %#v does not match typed result %#v", got, want)
			}
		})
	}
	bad := runBacktestTool(ctx, map[string]any{"bars": []any{map[string]any{"close": 0}}})
	if bad.Success || bad.Error != "bar at index 0 missing positive 'close' price" {
		t.Fatalf("expected positive-close error, got %#v", bad)
	}
}
