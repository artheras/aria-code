package main

// Google SDK adaptation and bounded UI projection remain in Go. Legacy message
// and attachment conversion is owned by the aria-session Rust library.
import (
	"context"
	"encoding/json"
	"errors"
	"google.golang.org/genai"
	"strings"
)

func sessionContents(s snapshot) ([]*genai.Content, error) {
	return sessionContentsContext(context.Background(), s)
}

func sessionContentsContext(ctx context.Context, s snapshot) ([]*genai.Content, error) {
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	if len(s.ProviderContents) == 0 {
		return legacyContentsContext(ctx, s.Messages)
	}
	var contents []*genai.Content
	if err := json.Unmarshal(s.ProviderContents, &contents); err != nil {
		return nil, errors.New("invalid native provider history")
	}
	for _, content := range contents {
		if content == nil || (content.Role != "user" && content.Role != "model") {
			return nil, errors.New("invalid provider content role")
		}
		for _, part := range content.Parts {
			if part == nil {
				return nil, errors.New("invalid nil provider part")
			}
		}
	}
	return settlePending(contents), nil
}

func displayMessages(messages []message) []message {
	if len(messages) > 40 {
		messages = messages[len(messages)-40:]
	}
	visible := make([]message, 0, len(messages))
	for _, m := range messages {
		text, ok := m["content"].(string)
		if !ok {
			var lines []string
			if blocks, ok := m["content"].([]any); ok {
				for _, raw := range blocks {
					if block, ok := raw.(map[string]any); ok {
						if value, ok := block["text"].(string); ok {
							lines = append(lines, value)
						} else {
							lines = append(lines, "[attachment]")
						}
					}
				}
			}
			text = strings.Join(lines, "\n")
		}
		visible = append(visible, message{"role": m["role"], "content": capText(text, 4096)})
	}
	return visible
}
