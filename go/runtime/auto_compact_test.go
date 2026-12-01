package main

import (
	"context"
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
