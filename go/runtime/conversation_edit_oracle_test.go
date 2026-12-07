package main

// Frozen command algorithms, kept only to compare the migrated Rust plans.
import (
	"context"
	"fmt"
	"google.golang.org/genai"
	"strings"
)

func oracleUndoConversation(ctx context.Context, s *server) (string, error) {
	if err := ctx.Err(); err != nil {
		return "", err
	}
	start := -1
	for i := len(s.snap.Messages) - 1; i >= 0; i-- {
		if s.snap.Messages[i]["role"] == "user" {
			start = i
			break
		}
	}
	if start < 0 {
		return "Nothing to undo.", nil
	}
	prompt, _ := s.snap.Messages[start]["content"].(string)
	boundary := -1
	if prompt != "" {
		for i := len(s.contents) - 1; i >= 0; i-- {
			content := s.contents[i]
			if content.Role == "user" && len(content.Parts) == 1 && content.Parts[0].Text == prompt && content.Parts[0].FunctionResponse == nil {
				boundary = i
				break
			}
		}
	}
	var contents []*genai.Content
	if boundary >= 0 {
		contents = oracleHistorySettle(s.contents[:boundary])
	} else {
		var err error
		contents, err = oracleLegacyContents(s.snap.Messages[:start])
		if err != nil {
			return "", err
		}
	}
	if err := ctx.Err(); err != nil {
		return "", err
	}
	removed := len(s.snap.Messages) - start
	s.snap.Messages = s.snap.Messages[:start]
	s.contents = contents
	s.historyReset = true
	return fmt.Sprintf("Undone (%d messages removed).", removed), nil
}

func oracleForkConversation(s *server, title string) snapshot {
	metadata := map[string]any{"forked_from": s.snap.ID}
	for key, value := range s.snap.Metadata {
		if key != "created_at" && key != "title" && key != "forked_from" {
			metadata[key] = value
		}
	}
	title = strings.Join(strings.Fields(title), " ")
	if title == "" {
		base, _ := s.snap.Metadata["title"].(string)
		if base == "" {
			base = "session"
		}
		title = base + " (fork)"
	}
	if r := []rune(title); len(r) > 80 {
		title = string(r[:80])
	}
	metadata["title"] = title
	messages := make([]message, len(s.snap.Messages))
	copy(messages, s.snap.Messages)
	return snapshot{Messages: messages, Metadata: metadata}
}
