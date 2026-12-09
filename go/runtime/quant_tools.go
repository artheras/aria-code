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
		dir := filepath.Dir(exe)
		// A wheel installs all engines together; a frozen distribution places
		// the Rust helper in _internal beside the root Go runtime.
		for _, candidate := range []string{
			filepath.Join(dir, binName),
			filepath.Join(dir, "_internal", binName),
		} {
			if info, err := os.Stat(candidate); err == nil && info.Mode().IsRegular() {
				return candidate
			}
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

func toFloatSlice(v any) []float64 {
	raw, ok := v.([]any)
	if !ok {
		return nil
	}
	out := make([]float64, 0, len(raw))
	for _, item := range raw {
		if f, ok := item.(float64); ok {
			out = append(out, f)
		}
	}
	return out
}

func priceOptionTool(ctx context.Context, params map[string]any) toolResult {
	return runAgentQuantTool(ctx, "price", params)
}

func optimizePortfolioTool(ctx context.Context, params map[string]any) toolResult {
	result := runAgentQuantTool(ctx, "portfolio", params)
	// Keep the legacy Go in-process result type; JSON consumers see an array.
	for _, key := range []string{"risk_parity", "minimum_variance"} {
		if alloc, ok := result.Data[key].(map[string]any); ok {
			if weights := toFloatSlice(alloc["weights"]); weights != nil {
				alloc["weights"] = weights
			}
		}
	}
	return result
}

func runBacktestTool(ctx context.Context, params map[string]any) toolResult {
	result := runAgentQuantTool(ctx, "backtest", params)
	// Preserve the in-process integer type; the wire format is unchanged.
	if total, ok := result.Data["total_trades"].(float64); ok {
		result.Data["total_trades"] = int(total)
	}
	return result
}

func dcfValuationTool(ctx context.Context, params map[string]any) toolResult {
	return runAgentQuantTool(ctx, "dcf", params)
}

func riskMetricsTool(ctx context.Context, params map[string]any) toolResult {
	return runAgentQuantTool(ctx, "risk-metrics", params)
}

func waccValuationTool(ctx context.Context, params map[string]any) toolResult {
	return runAgentQuantTool(ctx, "wacc", params)
}

func peerCompsTool(ctx context.Context, params map[string]any) toolResult {
	return runAgentQuantTool(ctx, "peer-comps", params)
}

// The Rust agent entry point owns validation, defaults, and the result.
func runAgentQuantTool(ctx context.Context, method string, params map[string]any) toolResult {
	data, err := runNativeQuantTool(ctx, "agent-"+method, params)
	if err != nil {
		return failed(err)
	}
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
