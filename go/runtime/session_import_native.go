package main

import (
	"context"
	"encoding/json"
	"errors"
)

// External format recognition and text extraction belong to aria-session.
// The host still authorizes reads, validates SDK history and writes a new ID.
func decodeExternalSessionContext(ctx context.Context, body []byte) (snapshot, bool, error) {
	bin := sessionHistoryBinary()
	if bin == "" {
		return snapshot{}, false, errors.New("aria-native session history converter is unavailable")
	}
	raw, err := runHistoryRequest(ctx, bin, map[string]any{"schema_version": 3, "external_body": string(body)})
	if err != nil {
		return snapshot{}, false, err
	}
	var reply struct {
		SchemaVersion int       `json:"schema_version"`
		External      *snapshot `json:"external"`
	}
	var fields map[string]json.RawMessage
	if json.Unmarshal(raw, &reply) != nil || json.Unmarshal(raw, &fields) != nil || reply.SchemaVersion != 3 || fields["external"] == nil {
		return snapshot{}, false, errors.New("Invalid aria-native session import response")
	}
	if reply.External == nil {
		return snapshot{}, false, nil
	}
	source, _ := reply.External.Metadata["source"].(string)
	if len(reply.External.Messages) == 0 || (source != "chatgpt" && source != "claude_code" && source != "codex") {
		return snapshot{}, false, errors.New("Invalid aria-native session import response")
	}
	return *reply.External, true, nil
}
