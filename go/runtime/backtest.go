package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"strings"
	"time"
)

type backtestBar struct {
	Date   string  `json:"date"`
	Open   float64 `json:"open"`
	High   float64 `json:"high"`
	Low    float64 `json:"low"`
	Close  float64 `json:"close"`
	Volume float64 `json:"volume"`
}

type backtestSeries struct {
	Symbol string        `json:"symbol"`
	Bars   []backtestBar `json:"bars"`
}

type backtestPoint struct {
	Date   string  `json:"date"`
	Equity float64 `json:"equity"`
}

type backtestTrade struct {
	Date        string   `json:"date"`
	Symbol      string   `json:"symbol"`
	Side        string   `json:"side"`
	Quantity    float64  `json:"qty"`
	Price       float64  `json:"price"`
	Fee         float64  `json:"fee"`
	RealizedPnL *float64 `json:"realized_pnl,omitempty"`
}

type backtestMetrics struct {
	TotalReturn  float64 `json:"total_return"`
	AnnualReturn float64 `json:"annual_return"`
	Sharpe       float64 `json:"sharpe"`
	MaxDrawdown  float64 `json:"max_drawdown"`
	Trades       int     `json:"n_trades"`
	WinRate      float64 `json:"win_rate"`
}

type backtestResult struct {
	Strategy     string             `json:"strategy"`
	Symbols      []string           `json:"symbols"`
	StartingCash float64            `json:"starting_cash"`
	Equity       []backtestPoint    `json:"equity_curve"`
	Trades       []backtestTrade    `json:"trades"`
	Metrics      backtestMetrics    `json:"metrics"`
	Benchmark    map[string]float64 `json:"benchmark"`
}

type backtestInput struct {
	Data         json.RawMessage `json:"data"`
	Strategy     string          `json:"strategy"`
	StartingCash *float64        `json:"starting_cash"`
	Commission   *float64        `json:"commission"`
	Slippage     *float64        `json:"slippage"`
	Periods      int             `json:"periods_per_year"`
	Fast         int             `json:"fast"`
	Slow         int             `json:"slow"`
	Weight       *float64        `json:"weight"`
}

func orderedSeries(raw json.RawMessage) ([]backtestSeries, error) {
	decoder := json.NewDecoder(bytes.NewReader(raw))
	token, err := decoder.Token()
	if err != nil || token != json.Delim('{') {
		return nil, errors.New("data must be an object of symbol/bar arrays")
	}
	series := []backtestSeries{}
	seen := map[string]bool{}
	for decoder.More() {
		key, err := decoder.Token()
		if err != nil {
			return nil, err
		}
		symbol, ok := key.(string)
		if !ok || seen[symbol] {
			return nil, errors.New("invalid or duplicate symbol")
		}
		seen[symbol] = true
		var bars []backtestBar
		if err := decoder.Decode(&bars); err != nil {
			return nil, err
		}
		series = append(series, backtestSeries{Symbol: symbol, Bars: bars})
	}
	if _, err := decoder.Token(); err != nil {
		return nil, err
	}
	return series, nil
}

func runBacktest(input backtestInput) (backtestResult, error) {
	data, err := orderedSeries(input.Data)
	if err != nil {
		return backtestResult{}, err
	}
	bin := findQuantBinary()
	if bin == "" {
		return backtestResult{}, errors.New("aria-quant binary not found; set ARIA_QUANT_BINARY or install aria-quant in PATH")
	}
	req := map[string]any{
		"data":             data,
		"strategy":         input.Strategy,
		"periods_per_year": input.Periods,
		"fast":             input.Fast,
		"slow":             input.Slow,
	}
	if input.StartingCash != nil {
		req["starting_cash"] = *input.StartingCash
	}
	if input.Commission != nil {
		req["commission"] = *input.Commission
	}
	if input.Slippage != nil {
		req["slippage"] = *input.Slippage
	}
	if input.Weight != nil {
		req["weight"] = *input.Weight
	}
	raw, err := json.Marshal(req)
	if err != nil {
		return backtestResult{}, err
	}
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()
	cmd := exec.CommandContext(ctx, bin, "strategy-backtest")
	cmd.Stdin = bytes.NewReader(raw)
	out, err := cmd.Output()
	if err != nil {
		var exitErr *exec.ExitError
		if errors.As(err, &exitErr) && len(exitErr.Stderr) > 0 {
			return backtestResult{}, errors.New(strings.TrimSpace(string(exitErr.Stderr)))
		}
		return backtestResult{}, fmt.Errorf("aria-quant strategy-backtest failed: %w", err)
	}
	var result backtestResult
	if err := json.Unmarshal(out, &result); err != nil {
		return backtestResult{}, err
	}
	return result, nil
}

func backtestCommand(args []string) int {
	if len(args) != 2 || args[0] != "--input" {
		json.NewEncoder(os.Stderr).Encode(map[string]any{"error": "usage: aria-runtime backtest --input data.json"})
		return 2
	}
	var input backtestInput
	if err := readJSON(args[1], &input); err != nil {
		json.NewEncoder(os.Stderr).Encode(map[string]any{"error": err.Error()})
		return 2
	}
	result, err := runBacktest(input)
	if err != nil {
		json.NewEncoder(os.Stderr).Encode(map[string]any{"error": err.Error()})
		return 2
	}
	if err := json.NewEncoder(os.Stdout).Encode(result); err != nil {
		return 1
	}
	return 0
}
