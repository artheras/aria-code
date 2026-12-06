package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"time"
)

type externalSessionInfo struct {
	Source    string    `json:"source"`
	Path      string    `json:"path"`
	Size      int64     `json:"size"`
	UpdatedAt time.Time `json:"updated_at"`
}

func discoverExternalSessions(homeDir string, limit int) []externalSessionInfo {
	if strings.TrimSpace(homeDir) == "" {
		return nil
	}
	if limit <= 0 {
		limit = 20
	}
	roots := []struct {
		source string
		dir    string
	}{
		{"claude_code", filepath.Join(homeDir, ".claude", "projects")},
		{"codex", filepath.Join(homeDir, ".codex", "sessions")},
	}
	var found []externalSessionInfo
	for _, r := range roots {
		if _, err := os.Stat(r.dir); err != nil {
			continue
		}
		_ = filepath.WalkDir(r.dir, func(path string, d fs.DirEntry, err error) error {
			if err != nil || d == nil || d.IsDir() {
				return nil
			}
			if !strings.HasSuffix(strings.ToLower(d.Name()), ".jsonl") {
				return nil
			}
			info, err := d.Info()
			if err != nil || info.Size() == 0 {
				return nil
			}
			found = append(found, externalSessionInfo{
				Source:    r.source,
				Path:      path,
				Size:      info.Size(),
				UpdatedAt: info.ModTime(),
			})
			return nil
		})
	}
	sort.Slice(found, func(i, j int) bool {
		return found[i].UpdatedAt.After(found[j].UpdatedAt)
	})
	if len(found) > limit {
		found = found[:limit]
	}
	return found
}

// Imported IDs are never trusted as destinations. Validate the entire history
// before saving a new independent session; never overwrite the active session.
func decodeSessionImport(body []byte) (snapshot, error) {
	return decodeSessionImportContext(context.Background(), body)
}

func decodeSessionImportContext(ctx context.Context, body []byte) (snapshot, error) {
	var imported snapshot
	if err := ctx.Err(); err != nil {
		return imported, err
	}
	body = bytes.TrimSpace(body)
	if len(body) == 0 || len(body) > maxState {
		return imported, errors.New("session import must contain 1 byte to 16 MiB of JSON")
	}
	externalSource := ""
	ext, matched, err := decodeExternalSessionContext(ctx, body)
	if err != nil {
		return imported, err
	}
	if matched {
		imported = ext
		externalSource, _ = ext.Metadata["source"].(string)
	} else if body[0] == '[' {
		if err := json.Unmarshal(body, &imported.Messages); err != nil {
			return imported, err
		}
	} else if err := json.Unmarshal(body, &imported); err != nil {
		return imported, err
	}
	if imported.Messages == nil || len(imported.Messages) > 10000 {
		return imported, errors.New("expected a messages array with at most 10000 messages")
	}
	for _, m := range imported.Messages {
		switch m["role"] {
		case "user", "assistant", "system", "tool", "function":
		default:
			return imported, errors.New("invalid imported message role")
		}
	}
	// Validate both visible history and native history, not just the preferred
	// one. Unknown fields remain in messages for forward compatibility.
	contents, err := legacyContentsContext(ctx, imported.Messages)
	if err != nil {
		return imported, err
	}
	if bytes.Equal(bytes.TrimSpace(imported.ProviderContents), []byte("null")) {
		imported.ProviderContents = nil
	}
	if len(imported.ProviderContents) > 0 {
		contents, err = sessionContentsContext(ctx, imported)
		if err != nil {
			return imported, err
		}
	}
	imported.ProviderContents, err = json.Marshal(contents)
	if err != nil {
		return imported, err
	}
	imported.ID, err = newID()
	if err != nil {
		return imported, err
	}
	if imported.Metadata == nil {
		imported.Metadata = map[string]any{}
	}
	// Checkpoints belong to the source session and must not become local
	// write authority just because a JSON file contains their identifiers.
	metadata := map[string]any{"imported": true}
	if title, ok := imported.Metadata["title"].(string); ok {
		metadata["title"] = capText(title, 200)
	}
	if externalSource != "" {
		metadata["source"] = externalSource
	}
	imported.Metadata = metadata
	return imported, nil
}

func (s *server) importCommand(ctx context.Context, turn, path string) (string, error) {
	path = strings.TrimSpace(path)
	if len(path) >= 2 && ((path[0] == '"' && path[len(path)-1] == '"') || (path[0] == '\'' && path[len(path)-1] == '\'')) {
		path = path[1 : len(path)-1]
	}
	if path == "" {
		return "", errors.New("usage: /import <JSON/JSONL export or --discover>")
	}
	if path == "--discover" || path == "discover" {
		home, _ := os.UserHomeDir()
		sessions := discoverExternalSessions(home, 15)
		if len(sessions) == 0 {
			return "No local Claude Code (~/.claude/projects) or Codex (~/.codex/sessions) sessions found.", nil
		}
		var b strings.Builder
		b.WriteString("Discovered local sessions (run `/import <path>` to import):\n")
		for _, item := range sessions {
			fmt.Fprintf(&b, "- [%s] %s (%s, %d bytes)\n", item.Source, item.Path, item.UpdatedAt.Format("2006-01-02 15:04"), item.Size)
		}
		return strings.TrimRight(b.String(), "\n"), nil
	}
	params := map[string]any{"path": path}
	if contract := projectContract(s.scope.workspace, "Import session"); contract != nil {
		v := contract.Check("read_file", params)
		if !v.Allowed {
			return "", errors.New(v.toolResult("read_file").Error)
		}
	}
	ok, reason, err := s.approve(ctx, "read_file", params, fileChange{})
	if err != nil {
		return "", err
	}
	if !ok {
		return "", fmt.Errorf("session import refused: %s", reason)
	}
	p, err := s.scope.open(path, false)
	if err != nil {
		return "", err
	}
	defer p.Close()
	body, err := readRegular(p, maxState)
	if err != nil {
		return "", err
	}
	imported, err := decodeSessionImportContext(ctx, body)
	if err != nil {
		return "", fmt.Errorf("session import rejected: %w", err)
	}
	if err := ctx.Err(); err != nil {
		return "", err
	}
	if err := saveSession(s.opts.root, imported); err != nil {
		return "", err
	}
	return fmt.Sprintf("Imported %d messages as a new session. Current conversation unchanged.\n/resume %s", len(imported.Messages), imported.ID), nil
}
