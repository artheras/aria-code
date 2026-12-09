package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"time"
)

func findQuantBinary() string {
	if configured := strings.TrimSpace(os.Getenv("ARIA_QUANT_BINARY")); configured != "" {
		if info, err := os.Stat(configured); err == nil && !info.IsDir() {
			return configured
		}
	}
	binName := "aria-quant"
	if runtime.GOOS == "windows" {
		binName = "aria-quant.exe"
	}
	if exe, err := os.Executable(); err == nil {
		candidate := filepath.Join(filepath.Dir(exe), binName)
		if info, err := os.Stat(candidate); err == nil && !info.IsDir() {
			return candidate
		}
	}
	if path, err := exec.LookPath("aria-quant"); err == nil {
		return path
	}
	for _, rel := range []string{
		filepath.Join("..", "..", "rust", "target", "release", binName),
		filepath.Join("..", "..", "rust", "target", "debug", binName),
		filepath.Join("rust", "target", "release", binName),
		filepath.Join("rust", "target", "debug", binName),
	} {
		if info, err := os.Stat(rel); err == nil && !info.IsDir() {
			if abs, err := filepath.Abs(rel); err == nil {
				return abs
			}
			return rel
		}
	}
	return ""
}

func runNativeQuantTool(ctx context.Context, subcommand string, payload map[string]any) (map[string]any, error) {
	bin := findQuantBinary()
	if bin == "" {
		return nil, errors.New("aria-quant binary not found; set ARIA_QUANT_BINARY or install aria-quant in PATH")
	}
	raw, err := json.Marshal(payload)
	if err != nil {
		return nil, err
	}
	runCtx, cancel := context.WithTimeout(ctx, 10*time.Second)
	defer cancel()
	cmd := exec.CommandContext(runCtx, bin, subcommand)
	cmd.Stdin = bytes.NewReader(raw)
	out, err := cmd.Output()
	if err != nil {
		var exitErr *exec.ExitError
		if errors.As(err, &exitErr) && len(exitErr.Stderr) > 0 {
			return nil, errors.New(strings.TrimSpace(string(exitErr.Stderr)))
		}
		return nil, fmt.Errorf("aria-quant %s failed: %w", subcommand, err)
	}
	var parsed map[string]any
	if err := json.Unmarshal(out, &parsed); err != nil || parsed == nil {
		return nil, fmt.Errorf("aria-quant %s returned invalid JSON", subcommand)
	}
	return parsed, nil
}

func num(params map[string]any, key string) (float64, bool) {
	val, exists := params[key]
	if !exists {
		return 0, false
	}
	return numVal(val)
}

func numVal(val any) (float64, bool) {
	switch v := val.(type) {
	case float64:
		return v, true
	case float32:
		return float64(v), true
	case int:
		return float64(v), true
	case int64:
		return float64(v), true
	default:
		return 0, false
	}
}

func toFloatSlice(v any) []float64 {
	raw, ok := v.([]any)
	if !ok {
		return nil
	}
	out := make([]float64, 0, len(raw))
	for _, item := range raw {
		if f, ok := numVal(item); ok {
			out = append(out, f)
		}
	}
	return out
}

func priceOptionTool(ctx context.Context, params map[string]any) toolResult {
	s, okS := num(params, "s")
	k, okK := num(params, "k")
	t, okT := num(params, "t")
	if !okS || !okK || !okT || s <= 0 || k <= 0 || t <= 0 {
		return failed(errors.New("parameters s (spot), k (strike), and t (time to maturity > 0) are required positive numbers"))
	}
	r, _ := num(params, "r")
	q, _ := num(params, "q")
	sigma, _ := num(params, "sigma")
	if sigma <= 0 {
		sigma = 0.20
	}
	isCall, _ := params["is_call"].(bool)
	if _, hasCall := params["is_call"]; !hasCall {
		isCall = true
	}

	specMap := map[string]any{
		"s":       s,
		"k":       k,
		"t":       t,
		"r":       r,
		"q":       q,
		"sigma":   sigma,
		"is_call": isCall,
	}
	greeksMap, err := runNativeQuantTool(ctx, "price", specMap)
	if err != nil {
		return failed(err)
	}
	data := map[string]any{
		"spec":   specMap,
		"greeks": greeksMap,
		"source": "aria-quant",
	}
	if amer, _ := params["american"].(bool); amer {
		amerMap, err := runNativeQuantTool(ctx, "american", specMap)
		if err != nil {
			return failed(err)
		}
		if ap, ok := amerMap["american_price"]; ok {
			data["american_price"] = ap
		}
	}
	if mktPrice, okMkt := num(params, "market_price"); okMkt && mktPrice > 0 {
		ivReq := map[string]any{
			"market_price": mktPrice, "s": s, "k": k, "t": t, "r": r, "q": q, "is_call": isCall,
		}
		if ivMap, err := runNativeQuantTool(ctx, "implied-vol", ivReq); err == nil {
			if ivVal, ok := ivMap["implied_volatility"]; ok {
				data["implied_volatility"] = ivVal
			}
		} else {
			data["implied_volatility_error"] = err.Error()
		}
	}
	return toolResult{Success: true, Data: data}
}

func optimizePortfolioTool(ctx context.Context, params map[string]any) toolResult {
	assetsRaw, _ := params["assets"].([]any)
	returnsRaw, _ := params["returns"].([]any)
	covRaw, _ := params["cov_matrix"].([]any)

	n := len(assetsRaw)
	if n == 0 || len(returnsRaw) != n || len(covRaw) != n {
		return failed(errors.New("assets, returns, and cov_matrix must be provided with matching dimensions"))
	}

	assets := make([]string, n)
	returns := make([]float64, n)
	cov := make([][]float64, n)

	for i := 0; i < n; i++ {
		assets[i] = fmt.Sprint(assetsRaw[i])
		retVal, _ := numVal(returnsRaw[i])
		returns[i] = retVal

		rowRaw, okRow := covRaw[i].([]any)
		if !okRow || len(rowRaw) != n {
			return failed(fmt.Errorf("cov_matrix row %d has length %d, expected %d", i, len(rowRaw), n))
		}
		cov[i] = make([]float64, n)
		for j := 0; j < n; j++ {
			cVal, _ := numVal(rowRaw[j])
			cov[i][j] = cVal
		}
	}

	nativeRes, err := runNativeQuantTool(ctx, "portfolio", map[string]any{
		"assets":     assets,
		"returns":    returns,
		"cov_matrix": cov,
	})
	if err != nil {
		return failed(err)
	}
	for _, key := range []string{"risk_parity", "minimum_variance"} {
		if alloc, ok := nativeRes[key].(map[string]any); ok {
			if ws := toFloatSlice(alloc["weights"]); ws != nil {
				alloc["weights"] = ws
			}
		}
	}
	nativeRes["source"] = "aria-quant"
	return toolResult{Success: true, Data: nativeRes}
}

func runBacktestTool(ctx context.Context, params map[string]any) toolResult {
	barsRaw, ok := params["bars"].([]any)
	if !ok || len(barsRaw) == 0 {
		return failed(errors.New("parameter 'bars' must be a non-empty array of bar objects {date, close, signal, ...}"))
	}
	bars := make([]map[string]any, 0, len(barsRaw))
	for i, item := range barsRaw {
		m, ok := item.(map[string]any)
		if !ok {
			return failed(fmt.Errorf("bar at index %d must be an object", i))
		}
		closePrice, okClose := num(m, "close")
		if !okClose || closePrice <= 0 {
			return failed(fmt.Errorf("bar at index %d missing positive 'close' price", i))
		}
		dateStr, _ := m["date"].(string)
		if dateStr == "" {
			dateStr = fmt.Sprintf("bar-%d", i)
		}
		openPrice, _ := num(m, "open")
		if openPrice <= 0 {
			openPrice = closePrice
		}
		highPrice, _ := num(m, "high")
		if highPrice <= 0 {
			highPrice = closePrice
		}
		lowPrice, _ := num(m, "low")
		if lowPrice <= 0 {
			lowPrice = closePrice
		}
		vol, _ := num(m, "volume")
		signal, _ := num(m, "signal")
		bars = append(bars, map[string]any{
			"date":   dateStr,
			"open":   openPrice,
			"high":   highPrice,
			"low":    lowPrice,
			"close":  closePrice,
			"volume": vol,
			"signal": signal,
		})
	}

	cfg := map[string]any{
		"initial_capital":  100000.0,
		"commission_bps":   5.0,
		"slippage_bps":     5.0,
		"allow_short":      false,
		"risk_free_rate":   0.02,
		"periods_per_year": 252.0,
	}
	if capVal, ok := num(params, "initial_capital"); ok && capVal > 0 {
		cfg["initial_capital"] = capVal
	}
	if comm, ok := num(params, "commission_bps"); ok && comm >= 0 {
		cfg["commission_bps"] = comm
	}
	if slip, ok := num(params, "slippage_bps"); ok && slip >= 0 {
		cfg["slippage_bps"] = slip
	}
	if allowShort, ok := params["allow_short"].(bool); ok {
		cfg["allow_short"] = allowShort
	}
	if rf, ok := num(params, "risk_free_rate"); ok {
		cfg["risk_free_rate"] = rf
	}
	if ppy, ok := num(params, "periods_per_year"); ok && ppy > 0 {
		cfg["periods_per_year"] = ppy
	}

	nativeRes, err := runNativeQuantTool(ctx, "backtest", map[string]any{
		"bars":   bars,
		"config": cfg,
	})
	if err != nil {
		return failed(err)
	}
	if tt, okTT := nativeRes["total_trades"].(float64); okTT {
		nativeRes["total_trades"] = int(tt)
	}
	if rawTrades, okTr := nativeRes["trades"].([]any); okTr {
		if len(rawTrades) > 50 {
			rawTrades = rawTrades[len(rawTrades)-50:]
		}
		nativeRes["recent_trades"] = rawTrades
		delete(nativeRes, "trades")
	}
	nativeRes["source"] = "aria-quant"
	return toolResult{Success: true, Data: nativeRes}
}

func dcfValuationTool(ctx context.Context, params map[string]any) toolResult {
	baseFCF, okFCF := num(params, "base_fcf")
	wacc, okWacc := num(params, "wacc")
	if !okFCF || !okWacc {
		return failed(errors.New("base_fcf and wacc are required numbers"))
	}
	rawRates, okRates := params["growth_rates"].([]any)
	if !okRates || len(rawRates) == 0 {
		return failed(errors.New("growth_rates must be a non-empty array of decimals"))
	}
	rates := make([]float64, 0, len(rawRates))
	for i, item := range rawRates {
		v, ok := numVal(item)
		if !ok {
			return failed(fmt.Errorf("growth_rates[%d] must be numeric", i))
		}
		rates = append(rates, v)
	}
	tg := 0.025
	if v, ok := num(params, "terminal_growth"); ok {
		tg = v
	}
	netDebt, _ := num(params, "net_debt")
	shares := 1.0
	if v, ok := num(params, "diluted_shares"); ok {
		shares = v
	}
	payload := map[string]any{
		"base_fcf":        baseFCF,
		"growth_rates":    rates,
		"wacc":            wacc,
		"terminal_growth": tg,
		"net_debt":        netDebt,
		"diluted_shares":  shares,
	}
	if v, ok := num(params, "current_price"); ok && v > 0 {
		payload["current_price"] = v
	}
	data, err := runNativeQuantTool(ctx, "dcf", payload)
	if err != nil {
		return failed(err)
	}
	data["source"] = "aria-quant"
	return toolResult{Success: true, Data: data}
}

func riskMetricsTool(ctx context.Context, params map[string]any) toolResult {
	isReturns := false
	rawSeries, ok := params["equity_curve"].([]any)
	if !ok || len(rawSeries) == 0 {
		rawSeries, ok = params["returns"].([]any)
		isReturns = true
	}
	if !ok || len(rawSeries) == 0 {
		return failed(errors.New("provide 'equity_curve' or 'returns' array"))
	}
	series := make([]float64, 0, len(rawSeries))
	for i, item := range rawSeries {
		v, ok := numVal(item)
		if !ok {
			return failed(fmt.Errorf("series[%d] must be numeric", i))
		}
		series = append(series, v)
	}
	ppy := 252.0
	if v, ok := num(params, "periods_per_year"); ok && v > 0 {
		ppy = v
	}
	rf := 0.02
	if v, ok := num(params, "risk_free_rate"); ok {
		rf = v
	}
	out, err := runNativeQuantTool(ctx, "risk-metrics", map[string]any{
		"series":           series,
		"is_returns":       isReturns,
		"periods_per_year": ppy,
		"risk_free_rate":   rf,
	})
	if err != nil {
		return failed(err)
	}
	out["source"] = "aria-quant"
	return toolResult{Success: true, Data: out}
}

func waccValuationTool(ctx context.Context, params map[string]any) toolResult {
	rf, okRF := num(params, "risk_free_rate")
	beta, okBeta := num(params, "beta")
	erp, okERP := num(params, "equity_risk_premium")
	kd, okKD := num(params, "cost_of_debt")
	tax, okTax := num(params, "tax_rate")
	eq, okEq := num(params, "equity_value")
	debt, _ := num(params, "debt_value")
	if !okRF || !okBeta || !okERP || !okKD || !okTax || !okEq {
		return failed(errors.New("risk_free_rate, beta, equity_risk_premium, cost_of_debt, tax_rate, and equity_value are required numbers"))
	}
	data, err := runNativeQuantTool(ctx, "wacc", map[string]any{
		"risk_free_rate":      rf,
		"beta":                beta,
		"equity_risk_premium": erp,
		"cost_of_debt":        kd,
		"tax_rate":            tax,
		"equity_value":        eq,
		"debt_value":          debt,
	})
	if err != nil {
		return failed(err)
	}
	data["source"] = "aria-quant"
	return toolResult{Success: true, Data: data}
}

func peerCompsTool(ctx context.Context, params map[string]any) toolResult {
	rawPeers, ok := params["peers"].([]any)
	if !ok || len(rawPeers) == 0 {
		return failed(errors.New("peers must be a non-empty array of objects"))
	}
	netDebt, _ := num(params, "net_debt")
	shares := 1.0
	if v, ok := num(params, "diluted_shares"); ok && v > 0 {
		shares = v
	}
	payload := map[string]any{
		"peers":          rawPeers,
		"net_debt":       netDebt,
		"diluted_shares": shares,
	}
	if v, ok := num(params, "target_ebitda"); ok {
		payload["target_ebitda"] = v
	}
	if v, ok := num(params, "target_net_income"); ok {
		payload["target_net_income"] = v
	}
	if v, ok := num(params, "target_revenue"); ok {
		payload["target_revenue"] = v
	}
	data, err := runNativeQuantTool(ctx, "peer-comps", payload)
	if err != nil {
		return failed(err)
	}
	data["source"] = "aria-quant"
	return toolResult{Success: true, Data: data}
}

// Preserve the shipped aria-runtime alias; Rust now owns file decoding,
// business validation, execution, and the JSON success/error contract.
func runBacktestAlias(args []string) int {
	fail := func(message string) int {
		_ = json.NewEncoder(os.Stderr).Encode(map[string]string{"error": message})
		return 2
	}
	if len(args) != 2 || args[0] != "--input" {
		return fail("usage: aria-runtime backtest --input data.json")
	}
	bin := findQuantBinary()
	if bin == "" {
		return fail("aria-quant binary not found; set ARIA_QUANT_BINARY or install aria-quant in PATH")
	}
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()
	cmd := exec.CommandContext(ctx, bin, "strategy-backtest-file", args[0], args[1])
	diagnostics := exportBuffer{limit: 8 << 10}
	cmd.Stdout, cmd.Stderr = os.Stdout, &diagnostics
	cmd.WaitDelay = time.Second
	if err := cmd.Run(); err != nil {
		if ctx.Err() != nil {
			return fail("aria-quant strategy backtest timed out")
		}
		var exit *exec.ExitError
		var reply struct {
			Error string `json:"error"`
		}
		if errors.As(err, &exit) && !diagnostics.exceeded &&
			json.Unmarshal(diagnostics.buffer.Bytes(), &reply) == nil && reply.Error != "" {
			return fail(reply.Error)
		}
		if errors.As(err, &exit) && exit.ExitCode() == 1 && diagnostics.buffer.Len() == 0 {
			return 1 // preserve output-write failure
		}
		return fail("aria-quant strategy backtest did not return a valid result; install the matching aria-quant")
	}
	return 0
}
