package main

// Google SDK adaptation and bounded UI projection remain in Go. Legacy message
// conversion, saved-content validation and recovery belong to aria-session.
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
	// Preserve SDK nil-vs-empty representation without a helper for empty caches.
	if len(contents) == 0 {
		return contents, nil
	}
	bin := sessionHistoryBinary()
	if bin == "" {
		return nil, errors.New("aria-native session history converter is unavailable")
	}
	return invokeHistoryConverter(ctx, bin, 2, map[string]any{"schema_version": 2, "provider_contents": contents})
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
