package main

import (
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

	"github.com/artheras/aria-code/go/runtime/quant"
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
	return ""
}

func runNativeQuantTool(ctx context.Context, subcommand string, payload map[string]any) (map[string]any, bool) {
	bin := findQuantBinary()
	if bin == "" {
		return nil, false
	}
	raw, err := json.Marshal(payload)
	if err != nil {
		return nil, false
	}
	runCtx, cancel := context.WithTimeout(ctx, 10*time.Second)
	defer cancel()
	out, err := exec.CommandContext(runCtx, bin, subcommand, string(raw)).Output()
	if err != nil {
		return nil, false
	}
	var parsed map[string]any
	if err := json.Unmarshal(out, &parsed); err != nil || parsed == nil {
		return nil, false
	}
	return parsed, true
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
		sigma = 0.20 // default 20% vol
	}
	isCall, _ := params["is_call"].(bool)
	if _, hasCall := params["is_call"]; !hasCall {
		isCall = true // default Call
	}

	spec := quant.OptionSpec{
		S:      s,
		K:      k,
		T:      t,
		R:      r,
		Sigma:  sigma,
		IsCall: isCall,
		Q:      q,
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
	data := map[string]any{"spec": specMap}

	// Prefer Rust `aria-quant` SSOT when available, falling back to Go `quant`.
	if greeksMap, ok := runNativeQuantTool(ctx, "price", specMap); ok {
		data["greeks"] = greeksMap
		data["source"] = "aria-quant"
		if amer, _ := params["american"].(bool); amer {
			if amerMap, ok := runNativeQuantTool(ctx, "american", specMap); ok {
				if ap, ok := amerMap["american_price"]; ok {
					data["american_price"] = ap
				}
			} else {
				data["american_price"] = quant.PriceAmericanCRR(spec, 500)
			}
		}
		if mktPrice, okMkt := num(params, "market_price"); okMkt && mktPrice > 0 {
			ivReq := map[string]any{
				"market_price": mktPrice, "s": s, "k": k, "t": t, "r": r, "q": q, "is_call": isCall,
			}
			if ivMap, ok := runNativeQuantTool(ctx, "implied-vol", ivReq); ok {
				if ivVal, ok := ivMap["implied_volatility"]; ok {
					data["implied_volatility"] = ivVal
				}
			} else if iv, err := quant.ImpliedVolatility(mktPrice, spec); err == nil {
				data["implied_volatility"] = iv
			} else {
				data["implied_volatility_error"] = err.Error()
			}
		}
		return toolResult{Success: true, Data: data}
	}

	// 1. Black-Scholes Greeks (Go fallback)
	greeks := quant.CalculateGreeks(spec)
	data["greeks"] = map[string]any{
		"price": greeks.Price,
		"delta": greeks.Delta,
		"gamma": greeks.Gamma,
		"vega":  greeks.Vega,
		"theta": greeks.Theta,
		"rho":   greeks.Rho,
		"vanna": greeks.Vanna,
		"volga": greeks.Volga,
	}

	// 2. American option price if requested
	if amer, _ := params["american"].(bool); amer {
		data["american_price"] = quant.PriceAmericanCRR(spec, 500)
	}

	// 3. Implied volatility if market_price is supplied
	if mktPrice, okMkt := num(params, "market_price"); okMkt && mktPrice > 0 {
		if iv, err := quant.ImpliedVolatility(mktPrice, spec); err == nil {
			data["implied_volatility"] = iv
		} else {
			data["implied_volatility_error"] = err.Error()
		}
	}

	return toolResult{
		Success: true,
		Data:    data,
	}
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

	if nativeRes, ok := runNativeQuantTool(ctx, "portfolio", map[string]any{
		"assets":     assets,
		"returns":    returns,
		"cov_matrix": cov,
	}); ok {
		nativeRes["source"] = "aria-quant"
		return toolResult{Success: true, Data: nativeRes}
	}

	rpWeights, errRP := quant.OptimizeRiskParity(cov)
	if errRP != nil {
		return failed(errRP)
	}
	rpVol := quant.PortfolioVolatility(rpWeights, cov)
	rpRet := quant.PortfolioReturn(rpWeights, returns)

	mvWeights, errMV := quant.OptimizeMinVariance(cov)
	if errMV != nil {
		return failed(errMV)
	}
	mvVol := quant.PortfolioVolatility(mvWeights, cov)
	mvRet := quant.PortfolioReturn(mvWeights, returns)

	allocations := map[string]any{
		"assets": assets,
		"risk_parity": map[string]any{
			"weights":             rpWeights,
			"expected_return":     rpRet,
			"expected_volatility": rpVol,
			"sharpe_ratio":        rpRet / mathMax(rpVol, 1e-8),
		},
		"minimum_variance": map[string]any{
			"weights":             mvWeights,
			"expected_return":     mvRet,
			"expected_volatility": mvVol,
			"sharpe_ratio":        mvRet / mathMax(mvVol, 1e-8),
		},
	}

	return toolResult{
		Success: true,
		Data:    allocations,
	}
}

func runBacktestTool(ctx context.Context, params map[string]any) toolResult {
	barsRaw, ok := params["bars"].([]any)
	if !ok || len(barsRaw) == 0 {
		return failed(errors.New("parameter 'bars' must be a non-empty array of bar objects {date, close, signal, ...}"))
	}
	bars := make([]quant.SignalBarInput, 0, len(barsRaw))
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
		highPrice, _ := num(m, "high")
		lowPrice, _ := num(m, "low")
		vol, _ := num(m, "volume")
		signal, _ := num(m, "signal")
		bars = append(bars, quant.SignalBarInput{
			Date:   dateStr,
			Open:   openPrice,
			High:   highPrice,
			Low:    lowPrice,
			Close:  closePrice,
			Volume: vol,
			Signal: signal,
		})
	}

	cfg := quant.SignalBacktestConfig{
		InitialCapital: 100000.0,
		CommissionBps:  5.0,
		SlippageBps:    5.0,
		RiskFreeRate:   0.02,
		PeriodsPerYear: 252.0,
	}
	if capVal, ok := num(params, "initial_capital"); ok && capVal > 0 {
		cfg.InitialCapital = capVal
	}
	if comm, ok := num(params, "commission_bps"); ok && comm >= 0 {
		cfg.CommissionBps = comm
	}
	if slip, ok := num(params, "slippage_bps"); ok && slip >= 0 {
		cfg.SlippageBps = slip
	}
	if allowShort, ok := params["allow_short"].(bool); ok {
		cfg.AllowShort = allowShort
	}
	if rf, ok := num(params, "risk_free_rate"); ok {
		cfg.RiskFreeRate = rf
	}
	if ppy, ok := num(params, "periods_per_year"); ok && ppy > 0 {
		cfg.PeriodsPerYear = ppy
	}

	if nativeRes, ok := runNativeQuantTool(ctx, "backtest", map[string]any{
		"bars": func() []map[string]any {
			out := make([]map[string]any, 0, len(bars))
			for _, b := range bars {
				op, hi, lo := b.Open, b.High, b.Low
				if op <= 0 {
					op = b.Close
				}
				if hi <= 0 {
					hi = b.Close
				}
				if lo <= 0 {
					lo = b.Close
				}
				out = append(out, map[string]any{
					"date": b.Date, "open": op, "high": hi, "low": lo,
					"close": b.Close, "volume": b.Volume, "signal": b.Signal,
				})
			}
			return out
		}(),
		"config": map[string]any{
			"initial_capital":  cfg.InitialCapital,
			"commission_bps":   cfg.CommissionBps,
			"slippage_bps":     cfg.SlippageBps,
			"allow_short":      cfg.AllowShort,
			"risk_free_rate":   cfg.RiskFreeRate,
			"periods_per_year": cfg.PeriodsPerYear,
		},
	}); ok {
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

	res := quant.RunSignalBacktest(bars, cfg)
	// Return concise summary + truncated curve/trades if huge to keep LLM context clean
	maxTrades := 50
	tradesOut := res.Trades
	if len(tradesOut) > maxTrades {
		tradesOut = tradesOut[len(tradesOut)-maxTrades:]
	}
	return toolResult{
		Success: true,
		Data: map[string]any{
			"initial_capital":           res.InitialCapital,
			"final_equity":              res.FinalEquity,
			"total_return_pct":          res.TotalReturnPct,
			"annualized_return_pct":     res.AnnualizedReturnPct,
			"annualized_volatility_pct": res.AnnualizedVolatilityPct,
			"sharpe_ratio":              res.SharpeRatio,
			"sortino_ratio":             res.SortinoRatio,
			"max_drawdown_pct":          res.MaxDrawdownPct,
			"calmar_ratio":              res.CalmarRatio,
			"win_rate_pct":              res.WinRatePct,
			"profit_factor":             res.ProfitFactor,
			"total_trades":              res.TotalTrades,
			"total_commission":          res.TotalCommission,
			"recent_trades":             tradesOut,
		},
	}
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

func mathMax(a, b float64) float64 {
	if a > b {
		return a
	}
	return b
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
	var curPx *float64
	if v, ok := num(params, "current_price"); ok && v > 0 {
		curPx = &v
	}
	payload := map[string]any{
		"base_fcf":        baseFCF,
		"growth_rates":    rates,
		"wacc":            wacc,
		"terminal_growth": tg,
		"net_debt":        netDebt,
		"diluted_shares":  shares,
	}
	if curPx != nil {
		payload["current_price"] = *curPx
	}
	if data, ok := runNativeQuantTool(ctx, "dcf", payload); ok {
		data["source"] = "aria-quant"
		return toolResult{Success: true, Data: data}
	}
	res, err := quant.DCFValuation(baseFCF, rates, wacc, tg, netDebt, shares, curPx)
	if err != nil {
		return failed(err)
	}
	return toolResult{
		Success: true,
		Data: map[string]any{
			"source":                     "deterministic Gordon-Growth DCF",
			"projections":                res.Projections,
			"pv_explicit_fcf":            res.PVExplicitFCF,
			"terminal_value":             res.TerminalValue,
			"pv_terminal_value":          res.PVTerminalValue,
			"terminal_value_share_of_ev": res.TerminalValueShareEV,
			"enterprise_value":           res.EnterpriseValue,
			"equity_value":               res.EquityValue,
			"implied_share_price":        res.ImpliedSharePrice,
			"upside_vs_current_price":    res.UpsideVsCurrentPrice,
			"sensitivity_matrix":         res.SensitivityMatrix,
		},
	}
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
	res, err := quant.CalculateRiskMetrics(series, isReturns, ppy, rf)
	if err != nil {
		return failed(err)
	}
	out := map[string]any{
		"observations":              res.Observations,
		"total_return_pct":          res.TotalReturnPct,
		"annualized_return_pct":     res.AnnualizedReturnPct,
		"annualized_volatility_pct": res.AnnualizedVolPct,
		"sharpe_ratio":              res.SharpeRatio,
		"sortino_ratio":             res.SortinoRatio,
		"max_drawdown_pct":          res.MaxDrawdownPct,
		"calmar_ratio":              res.CalmarRatio,
		"historical_var_95_pct":     res.HistoricalVaR95Pct,
		"historical_cvar_95_pct":    res.HistoricalCVaR95Pct,
		"historical_var_99_pct":     res.HistoricalVaR99Pct,
		"historical_cvar_99_pct":    res.HistoricalCVaR99Pct,
		"parametric_var_95_pct":     res.ParametricVaR95Pct,
		"parametric_cvar_95_pct":    res.ParametricCVaR95Pct,
		"monte_carlo_var_95_pct":    res.MonteCarloVaR95Pct,
		"monte_carlo_cvar_95_pct":   res.MonteCarloCVaR95Pct,
	}
	if mcRes, ok := runNativeQuantTool(ctx, "monte-carlo", map[string]any{
		"s0":        1.0,
		"r":         res.AnnualizedReturnPct / 100.0,
		"q":         0.0,
		"sigma":     res.AnnualizedVolPct / 100.0,
		"t":         1.0 / ppy,
		"steps":     1,
		"num_paths": 5000,
		"seed":      42,
	}); ok {
		if v95, okV := mcRes["var_95"].(float64); okV {
			out["monte_carlo_var_95_pct"] = v95 * 100.0
		}
		if cv95, okCV := mcRes["cvar_95"].(float64); okCV {
			out["monte_carlo_cvar_95_pct"] = cv95 * 100.0
		}
		out["source"] = "aria-quant"
	}
	return toolResult{
		Success: true,
		Data:    out,
	}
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
	if data, ok := runNativeQuantTool(ctx, "wacc", map[string]any{
		"risk_free_rate":      rf,
		"beta":                beta,
		"equity_risk_premium": erp,
		"cost_of_debt":        kd,
		"tax_rate":            tax,
		"equity_value":        eq,
		"debt_value":          debt,
	}); ok {
		data["source"] = "aria-quant"
		return toolResult{Success: true, Data: data}
	}
	res, err := quant.ComputeWACC(rf, beta, erp, kd, tax, eq, debt)
	if err != nil {
		return failed(err)
	}
	return toolResult{
		Success: true,
		Data: map[string]any{
			"cost_of_equity":         res.CostOfEquity,
			"after_tax_cost_of_debt": res.AfterTaxDebt,
			"equity_weight":          res.EquityWeight,
			"debt_weight":            res.DebtWeight,
			"wacc":                   res.WACC,
		},
	}
}

func peerCompsTool(ctx context.Context, params map[string]any) toolResult {
	rawPeers, ok := params["peers"].([]any)
	if !ok || len(rawPeers) == 0 {
		return failed(errors.New("peers must be a non-empty array of objects"))
	}
	peers := make([]quant.PeerMultipleInput, 0, len(rawPeers))
	for _, item := range rawPeers {
		m, ok := item.(map[string]any)
		if !ok {
			continue
		}
		sym, _ := m["symbol"].(string)
		p := quant.PeerMultipleInput{Symbol: sym}
		if v, ok := numVal(m["ev_ebitda"]); ok && v > 0 {
			val := v
			p.EVEBITDA = &val
		}
		if v, ok := numVal(m["pe"]); ok && v > 0 {
			val := v
			p.PE = &val
		}
		if v, ok := numVal(m["ev_revenue"]); ok && v > 0 {
			val := v
			p.EVRevenue = &val
		}
		peers = append(peers, p)
	}
	targetEBITDA, okEBITDA := num(params, "target_ebitda")
	targetNI, okNI := num(params, "target_net_income")
	targetRev, okRev := num(params, "target_revenue")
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
	if okEBITDA {
		payload["target_ebitda"] = targetEBITDA
	}
	if okNI {
		payload["target_net_income"] = targetNI
	}
	if okRev {
		payload["target_revenue"] = targetRev
	}
	if data, ok := runNativeQuantTool(ctx, "peer-comps", payload); ok {
		data["source"] = "aria-quant"
		return toolResult{Success: true, Data: data}
	}
	res, err := quant.PeerCompsValuation(peers, targetEBITDA, targetNI, targetRev, netDebt, shares)
	if err != nil {
		return failed(err)
	}
	return toolResult{
		Success: true,
		Data: map[string]any{
			"peer_count": res.PeerCount,
			"ev_ebitda":  res.EVEBITDA,
			"pe":         res.PE,
			"ev_revenue": res.EVRevenue,
		},
	}
}
