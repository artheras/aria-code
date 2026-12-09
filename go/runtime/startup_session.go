package main

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"

	"google.golang.org/genai"
)

// Startup resume in a paired build uses one Rust history invocation for both
// the saved envelope and its recovery plan. Older launchers use their existing
// decoder. A paired host failure never falls back to opening a new session.
func startupSession(ctx context.Context, root, id string) (snapshot, []*genai.Content, error) {
	host := os.Getenv("ARIA_HOST_SESSION_RESTORE")
	if host == "" {
		s, err := loadSession(root, id)
		if err != nil {
			return s, nil, err
		}
		contents, err := sessionContentsContext(ctx, s)
		return s, contents, err
	}
	if !filepath.IsAbs(host) {
		return snapshot{}, nil, errors.New("session restore helper must be an absolute host path")
	}
	s, err := readSession(root, id)
	if err != nil {
		return s, nil, err
	}
	payload := map[string]any{
		"schema_version": 5, "session_id": id,
		"snapshot": map[string]any{"id": s.ID, "messages": s.Messages},
	}
	var cache []*genai.Content
	if len(s.ProviderContents) != 0 {
		if err := json.Unmarshal(s.ProviderContents, &cache); err != nil {
			return s, nil, errors.New("invalid native provider history")
		}
		payload["provider_contents"] = cache
	} else {
		prefix, err := legacyHistoryPrefix(s.Messages)
		if err != nil {
			return s, nil, err
		}
		payload["id_prefix"] = prefix
	}
	contents, err := invokeHistoryConverter(ctx, host, 5, payload)
	if err == nil && len(s.ProviderContents) > 0 && len(cache) == 0 && len(contents) == 0 {
		// Preserve the old SDK distinction between a null and empty cache.
		contents = cache
	}
	return s, contents, err
}
