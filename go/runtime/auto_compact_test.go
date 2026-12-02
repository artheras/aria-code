package main

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"

	"google.golang.org/genai"
)

func longHistory() []*genai.Content {
	blob := "KEEP-GOAL " + strings.Repeat("NOISE ", 4000)
	contents := []*genai.Content{
		genai.NewContentFromText(blob, genai.RoleUser),
		genai.NewContentFromText("noted the goal", genai.RoleModel),
	}
	for i := 0; i < 4; i++ {
		contents = append(contents,
			genai.NewContentFromText("short question", genai.RoleUser),
			genai.NewContentFromText("short answer", genai.RoleModel),
		)
	}
	contents = append(contents, genai.NewContentFromText("LATEST-QUESTION", genai.RoleUser))
	return contents
}

func TestAutoCompactShrinksAHotHistoryBeforeTheModelSeesIt(t *testing.T) {
	s := approvalServer(t, config{"context_window": 500.0}, appOptions{})
	s.contents = longHistory()
	s.done = make(chan struct{})
	var sent string
	s.provider = providerFunc(func(_ context.Context, history []*genai.Content, _ string, _ []*genai.Tool, _ func(string)) (*genai.Content, error) {
		for _, content := range history {
			sent += contentText(content)
		}
		return genai.NewContentFromText("continued", genai.RoleModel), nil
	})
	s.runTurn(context.Background(), "t", "continue please")
	if !strings.Contains(sent, "KEEP-GOAL") || !strings.Contains(sent, "LATEST-QUESTION") {
		t.Fatal("the summary or the recent turn was dropped", sent[:min(200, len(sent))])
	}
	if strings.Count(sent, "NOISE") > 80 {
		t.Fatal("the model still received the full earlier turn")
	}
	if s.snap.Metadata["auto_compact_count"] != 1 {
		t.Fatal(s.snap.Metadata["auto_compact_count"])
	}
}

func TestAutoCompactStaysOffWhenDisabledOrTheHistoryIsShort(t *testing.T) {
	disabled := approvalServer(t, config{"context_window": 500.0, "auto_compact_context": false}, appOptions{})
	disabled.contents = longHistory()
	if disabled.maybeAutoCompact("t", "continue") {
		t.Fatal("disabled compact ran")
	}
	short := approvalServer(t, config{"context_window": 50.0}, appOptions{})
	short.contents = []*genai.Content{genai.NewContentFromText(strings.Repeat("NOISE ", 4000), genai.RoleUser)}
	if short.maybeAutoCompact("t", "continue") {
		t.Fatal("a short history was compacted")
	}
}

func TestCompactToolPayloads(t *testing.T) {
	hugeOutput := strings.Repeat("log entry line of data\n", 50) // ~1150 chars
	contentWithToolResp := &genai.Content{
		Role: genai.RoleModel,
		Parts: []*genai.Part{
			{
				FunctionResponse: &genai.FunctionResponse{
					Name: "read_file",
					Response: map[string]any{
						"path":    "main.go",
						"content": hugeOutput,
					},
				},
			},
		},
	}

	contents := []*genai.Content{
		contentWithToolResp,
		genai.NewContentFromText("user question 1", genai.RoleUser),
		genai.NewContentFromText("model answer 1", genai.RoleModel),
		genai.NewContentFromText("user question 2", genai.RoleUser),
	}

	// keepTail = 2: first content is older than keepTail, so its tool payload should be compacted
	compacted := compactToolPayloads(contents, 2)
	part := compacted[0].Parts[0].FunctionResponse
	resp := part.Response
	contentStr := resp["content"].(string)

	if !strings.Contains(contentStr, "compacted to save context tokens") {
		t.Fatalf("expected tool payload to be compacted, got: %s", contentStr)
	}
	if len(contentStr) > 200 {
		t.Fatalf("expected compacted string to be small, got %d chars", len(contentStr))
	}
}

func TestEvictStaleGenaiToolResults(t *testing.T) {
	oldFile := strings.Repeat("line of old code\n", 25)
	contents := []*genai.Content{
		{
			Role: genai.RoleModel,
			Parts: []*genai.Part{
				{FunctionCall: &genai.FunctionCall{ID: "c1", Name: "read_file", Args: map[string]any{"path": "main.go"}}},
			},
		},
		{
			Role: genai.RoleUser,
			Parts: []*genai.Part{
				{FunctionResponse: &genai.FunctionResponse{ID: "c1", Name: "read_file", Response: map[string]any{"content": oldFile}}},
			},
		},
		{
			Role: genai.RoleModel,
			Parts: []*genai.Part{
				{FunctionCall: &genai.FunctionCall{ID: "c2", Name: "edit_file", Args: map[string]any{"path": "main.go"}}},
			},
		},
		{
			Role: genai.RoleUser,
			Parts: []*genai.Part{
				{FunctionResponse: &genai.FunctionResponse{ID: "c2", Name: "edit_file", Response: map[string]any{"ok": true}}},
			},
		},
	}

	evicted := evictStaleGenaiToolResults(contents)
	if evicted != 1 {
		t.Fatalf("expected 1 evicted result, got %d", evicted)
	}
	got := contents[1].Parts[0].FunctionResponse.Response["content"].(string)
	if !strings.HasPrefix(got, "[evicted stale read_file for main.go: superseded by later edit_file") {
		t.Fatalf("unexpected evicted text: %s", got)
	}
}

func TestSharedStaleEvictionContract(t *testing.T) {
	raw, err := os.ReadFile(filepath.Join("..", "..", "tests", "fixtures", "stale_eviction_contract.json"))
	if err != nil {
		t.Fatalf("read shared contract fixture: %v", err)
	}
	var fx struct {
		StaleReadPath        string `json:"stale_read_path"`
		StaleReadContent     string `json:"stale_read_content"`
		RepeatCommand        string `json:"repeat_command"`
		RepeatCmdOldOutput   string `json:"repeat_command_old_output"`
		RepeatCmdNewOutput   string `json:"repeat_command_new_output"`
		ExpectedEvictedCount int    `json:"expected_evicted_count"`
		ExpectedPrefix       string `json:"expected_evicted_prefix"`
	}
	if err := json.Unmarshal(raw, &fx); err != nil {
		t.Fatalf("parse shared contract fixture: %v", err)
	}

	contents := []*genai.Content{
		{Role: genai.RoleModel, Parts: []*genai.Part{{FunctionCall: &genai.FunctionCall{ID: "c1", Name: "read_file", Args: map[string]any{"path": fx.StaleReadPath}}}}},
		{Role: genai.RoleUser, Parts: []*genai.Part{{FunctionResponse: &genai.FunctionResponse{ID: "c1", Name: "read_file", Response: map[string]any{"content": fx.StaleReadContent}}}}},
		{Role: genai.RoleModel, Parts: []*genai.Part{{FunctionCall: &genai.FunctionCall{ID: "c2", Name: "edit_file", Args: map[string]any{"path": fx.StaleReadPath}}}}},
		{Role: genai.RoleUser, Parts: []*genai.Part{{FunctionResponse: &genai.FunctionResponse{ID: "c2", Name: "edit_file", Response: map[string]any{"ok": true}}}}},
		{Role: genai.RoleModel, Parts: []*genai.Part{{FunctionCall: &genai.FunctionCall{ID: "c3", Name: "run_command", Args: map[string]any{"command": fx.RepeatCommand}}}}},
		{Role: genai.RoleUser, Parts: []*genai.Part{{FunctionResponse: &genai.FunctionResponse{ID: "c3", Name: "run_command", Response: map[string]any{"output": fx.RepeatCmdOldOutput}}}}},
		{Role: genai.RoleModel, Parts: []*genai.Part{{FunctionCall: &genai.FunctionCall{ID: "c4", Name: "run_command", Args: map[string]any{"command": fx.RepeatCommand}}}}},
		{Role: genai.RoleUser, Parts: []*genai.Part{{FunctionResponse: &genai.FunctionResponse{ID: "c4", Name: "run_command", Response: map[string]any{"output": fx.RepeatCmdNewOutput}}}}},
	}

	evicted := evictStaleGenaiToolResults(contents)
	if evicted != fx.ExpectedEvictedCount {
		t.Fatalf("expected %d evicted results, got %d", fx.ExpectedEvictedCount, evicted)
	}
	if got := contents[1].Parts[0].FunctionResponse.Response["content"].(string); !strings.HasPrefix(got, fx.ExpectedPrefix) {
		t.Fatalf("expected stale read eviction prefix %q, got %q", fx.ExpectedPrefix, got)
	}
	if got := contents[5].Parts[0].FunctionResponse.Response["output"].(string); !strings.HasPrefix(got, fx.ExpectedPrefix) {
		t.Fatalf("expected stale command eviction prefix %q, got %q", fx.ExpectedPrefix, got)
	}
	if got := contents[7].Parts[0].FunctionResponse.Response["output"].(string); got != fx.RepeatCmdNewOutput {
		t.Fatalf("expected latest command output %q, got %q", fx.RepeatCmdNewOutput, got)
	}
}

func TestEstimateTextTokensMatchesRustFormula(t *testing.T) {
	if got := estimateTextTokens(""); got != 0 {
		t.Fatalf("expected 0 tokens for empty text, got %d", got)
	}
	// 7 ASCII/CJK runes -> (7*10 + 34) / 35 = 2 tokens (matches Rust compact::estimate_tokens)
	if got := estimateTextTokens("你好world"); got != 2 {
		t.Fatalf("expected 2 tokens for 7 runes, got %d", got)
	}
}

func TestNativeCompactBridgeContract(t *testing.T) {
	binDir := t.TempDir()
	jsonOut := `{"ok":true,"data":{"compacted":true,"messages":[{"role":"user","content":"[Context summary]"},{"role":"assistant","content":"ok"}]}}`
	var fakeNative string
	if runtime.GOOS == "windows" {
		fakeNative = filepath.Join(binDir, "aria-native.bat")
		script := "@echo off\r\necho " + jsonOut + "\r\n"
		if err := os.WriteFile(fakeNative, []byte(script), 0o755); err != nil {
			t.Fatal(err)
		}
	} else {
		fakeNative = filepath.Join(binDir, "aria-native")
		script := "#!/bin/sh\nprintf '%s\\n' '" + jsonOut + "'\n"
		if err := os.WriteFile(fakeNative, []byte(script), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	t.Setenv("ARIA_NATIVE_BINARY", fakeNative)

	contents := []*genai.Content{
		genai.NewContentFromText("turn 1", genai.RoleUser),
		genai.NewContentFromText("reply 1", genai.RoleModel),
		genai.NewContentFromText("turn 2", genai.RoleUser),
	}
	out, ok := nativeCompactContents(context.Background(), t.TempDir(), contents, 100, 1)
	if !ok {
		t.Fatal("expected nativeCompactContents to bridge to aria-native")
	}
	if len(out) != 2 || contentText(out[0]) != "[Context summary]" {
		t.Fatalf("unexpected bridged compacted contents: %#v", out)
	}
}
