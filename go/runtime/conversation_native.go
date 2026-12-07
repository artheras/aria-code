package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strings"

	"google.golang.org/genai"
)

type conversationPlan struct {
	Changed  *bool           `json:"changed"`
	Messages []message       `json:"messages"`
	Metadata map[string]any  `json:"metadata"`
	Contents json.RawMessage `json:"contents"`
	Removed  int             `json:"removed"`
	Prompt   string          `json:"prompt"`
	decoded  []*genai.Content
}

func (s *server) conversationPlan(ctx context.Context, operation, title string) (*conversationPlan, error) {
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	bin := sessionHistoryBinary()
	if bin == "" {
		return nil, errors.New("aria-native session history converter is unavailable")
	}
	seed, err := newID()
	if err != nil {
		return nil, err
	}
	raw, err := runHistoryRequest(ctx, bin, map[string]any{
		"schema_version": 4, "operation": operation, "title": title, "id_prefix": "native_" + seed,
		"snapshot": map[string]any{"id": s.snap.ID, "messages": s.snap.Messages, "metadata": s.snap.Metadata}, "provider_contents": s.contents,
	})
	if err != nil {
		return nil, err
	}
	var reply struct {
		SchemaVersion int               `json:"schema_version"`
		Plan          *conversationPlan `json:"plan"`
	}
	if json.Unmarshal(raw, &reply) != nil || reply.SchemaVersion != 4 || reply.Plan == nil || reply.Plan.Changed == nil {
		return nil, errors.New("Invalid aria-native conversation edit response")
	}
	plan := reply.Plan
	if *plan.Changed && (plan.Messages == nil || len(plan.Contents) == 0 || json.Unmarshal(plan.Contents, &plan.decoded) != nil || (operation == "fork" && plan.Metadata == nil) || (operation != "fork" && (plan.Removed < 1 || plan.Removed+len(plan.Messages) != len(s.snap.Messages)))) {
		return nil, errors.New("Invalid aria-native conversation edit response")
	}
	if (operation == "fork" || operation == "regen") && !*plan.Changed {
		return nil, errors.New("Invalid aria-native conversation edit response")
	}
	if operation == "regen" && strings.TrimSpace(plan.Prompt) == "" {
		return nil, errors.New("Invalid aria-native conversation edit response")
	}
	for _, content := range plan.decoded {
		if content == nil || (content.Role != "user" && content.Role != "model") {
			return nil, errors.New("Invalid aria-native conversation edit response")
		}
		for _, part := range content.Parts {
			if part == nil {
				return nil, errors.New("Invalid aria-native conversation edit response")
			}
		}
	}
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	return plan, nil
}

func (s *server) applyConversationPlan(ctx context.Context, operation string) (string, string, error) {
	plan, err := s.conversationPlan(ctx, operation, "")
	if err != nil {
		return "", "", err
	}
	message, prompt := s.commitConversationPlan(plan)
	return message, prompt, nil
}

// Commit a fully validated plan only after all host preconditions succeed.
func (s *server) commitConversationPlan(plan *conversationPlan) (string, string) {
	if !*plan.Changed {
		return "Nothing to undo.", ""
	}
	s.snap.Messages = plan.Messages
	s.contents = plan.decoded
	s.historyReset = true
	return fmt.Sprintf("Undone (%d messages removed).", plan.Removed), plan.Prompt
}
