package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os/exec"
	"path/filepath"
	"strings"
	"time"
)

const gitOutputLimit = 16000

func runNativeGitTool(ctx context.Context, workspace, toolName string, params map[string]any) (map[string]any, bool) {
	bin := findNativeBinary()
	if bin == "" {
		return nil, false
	}
	rawArgs, err := json.Marshal(params)
	if err != nil {
		return nil, false
	}
	runCtx, cancel := context.WithTimeout(ctx, 10*time.Second)
	defer cancel()
	cmd := exec.CommandContext(runCtx, bin, "-C", workspace, "tool", toolName, string(rawArgs))
	out, err := cmd.Output()
	if err != nil {
		return nil, false
	}
	var parsed struct {
		OK   bool           `json:"ok"`
		Data map[string]any `json:"data"`
	}
	if err := json.Unmarshal(out, &parsed); err != nil || !parsed.OK || parsed.Data == nil {
		return nil, false
	}
	return parsed.Data, true
}

func gitSafeRelPath(workspace, rawPath string) (string, error) {
	trimmed := strings.TrimSpace(rawPath)
	if trimmed == "" || trimmed == "." {
		return ".", nil
	}
	absRoot, err := filepath.Abs(workspace)
	if err != nil {
		return "", err
	}
	candidate := trimmed
	if !filepath.IsAbs(candidate) {
		candidate = filepath.Join(absRoot, candidate)
	}
	absTarget, err := filepath.Abs(candidate)
	if err != nil {
		return "", err
	}
	rel, err := filepath.Rel(absRoot, absTarget)
	if err != nil {
		return "", err
	}
	if rel == ".." || strings.HasPrefix(rel, ".."+string(filepath.Separator)) {
		return "", fmt.Errorf("path %q escapes workspace", rawPath)
	}
	return rel, nil
}

func runGitReadOnly(ctx context.Context, workspace string, args ...string) (string, error) {
	if strings.TrimSpace(workspace) == "" {
		return "", errors.New("workspace is required")
	}
	runCtx, cancel := context.WithTimeout(ctx, 15*time.Second)
	defer cancel()

	fullArgs := append([]string{"--no-pager"}, args...)
	cmd := exec.CommandContext(runCtx, "git", fullArgs...)
	cmd.Dir = workspace
	var stdout, stderr bytes.Buffer
	cmd.Stdout = &stdout
	cmd.Stderr = &stderr
	if err := cmd.Run(); err != nil {
		errText := strings.TrimSpace(stderr.String())
		if errText == "" {
			errText = err.Error()
		}
		return "", errors.New(errText)
	}
	return stdout.String(), nil
}

func gitStatusTool(ctx context.Context, s *scope, params map[string]any) toolResult {
	args := []string{"status", "--short", "--branch"}
	rawPath := str(params, "path", "")
	if rawPath != "" {
		rel, err := gitSafeRelPath(s.workspace, rawPath)
		if err != nil {
			return failed(err)
		}
		if rel != "." {
			args = append(args, "--", rel)
		}
	}
	var out string
	usedNative := false
	if rawPath == "" {
		if data, ok := runNativeGitTool(ctx, s.workspace, "git_status", map[string]any{}); ok {
			if statusText, ok := data["status"].(string); ok {
				out = statusText
				usedNative = true
			}
		}
	}
	if !usedNative {
		var err error
		out, err = runGitReadOnly(ctx, s.workspace, args...)
		if err != nil {
			return failed(err)
		}
	}
	lines := strings.Split(strings.TrimRight(out, "\r\n"), "\n")
	changedCount := 0
	for _, line := range lines {
		if strings.TrimSpace(line) != "" && !strings.HasPrefix(line, "## ") {
			changedCount++
		}
	}
	data := map[string]any{
		"output":        capText(out, gitOutputLimit),
		"changed_count": changedCount,
	}
	if usedNative {
		data["source"] = "aria-native"
	}
	return toolResult{
		Success: true,
		Data:    data,
	}
}

func gitDiffTool(ctx context.Context, s *scope, params map[string]any) toolResult {
	staged, _ := params["staged"].(bool)
	statOnly, _ := params["stat"].(bool)

	args := []string{"diff"}
	if staged {
		args = append(args, "--staged")
	}
	if statOnly {
		args = append(args, "--stat")
	} else {
		args = append(args, "--unified=3")
	}
	base := strings.TrimSpace(str(params, "base", ""))
	if base != "" {
		if strings.HasPrefix(base, "-") {
			return failed(errors.New("invalid git base ref"))
		}
		args = append(args, base)
	}
	relPath := ""
	if rawPath := str(params, "path", ""); rawPath != "" {
		rel, err := gitSafeRelPath(s.workspace, rawPath)
		if err != nil {
			return failed(err)
		}
		if rel != "." {
			relPath = rel
			args = append(args, "--", rel)
		}
	}
	var out string
	usedNative := false
	if !statOnly && base == "" {
		nativeParams := map[string]any{"staged": staged}
		if relPath != "" {
			nativeParams["path"] = relPath
		}
		if data, ok := runNativeGitTool(ctx, s.workspace, "git_diff", nativeParams); ok {
			if diffText, ok := data["diff"].(string); ok {
				out = diffText
				usedNative = true
			}
		}
	}
	if !usedNative {
		var err error
		out, err = runGitReadOnly(ctx, s.workspace, args...)
		if err != nil {
			return failed(err)
		}
	}
	if strings.TrimSpace(out) == "" {
		out = "(no differences)"
	}
	data := map[string]any{
		"output": capText(out, gitOutputLimit),
		"staged": staged,
	}
	if usedNative {
		data["source"] = "aria-native"
	}
	return toolResult{
		Success: true,
		Data:    data,
	}
}

func gitLogTool(ctx context.Context, s *scope, params map[string]any) toolResult {
	limit := 10
	if n, ok := pyInt(params["limit"]); ok && n > 0 {
		limit = n
	}
	if limit > 50 {
		limit = 50
	}
	args := []string{"log", fmt.Sprintf("-n%d", limit), "--oneline", "--decorate"}
	if rawPath := str(params, "path", ""); rawPath != "" {
		rel, err := gitSafeRelPath(s.workspace, rawPath)
		if err != nil {
			return failed(err)
		}
		if rel != "." {
			args = append(args, "--", rel)
		}
	}
	out, err := runGitReadOnly(ctx, s.workspace, args...)
	if err != nil {
		return failed(err)
	}
	return toolResult{
		Success: true,
		Data: map[string]any{
			"output": capText(out, gitOutputLimit),
			"limit":  limit,
		},
	}
}
