package main

// One conversion per saved-history restore/import boundary, never per token or
// tool call. The Go host retains randomness, SDK adaptation and session writes.
import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"time"

	"google.golang.org/genai"
)

func findSessionHistoryBinaryInDir(dir string) string {
	name := "aria-session-history"
	if runtime.GOOS == "windows" {
		name += ".exe"
	}
	path := filepath.Join(dir, name)
	if info, err := os.Stat(path); err == nil && info.Mode().IsRegular() {
		return path
	}
	return ""
}

func sessionHistoryBinary() string {
	if strings.TrimSpace(os.Getenv("ARIA_NATIVE_BINARY")) != "" {
		return sessionExportBinary()
	}
	if exe, err := os.Executable(); err == nil {
		for _, dir := range []string{filepath.Dir(exe), filepath.Join(filepath.Dir(exe), "_internal")} {
			if bin := findSessionHistoryBinaryInDir(dir); bin != "" {
				return bin
			}
		}
	}
	if bin, err := exec.LookPath("aria-session-history"); err == nil {
		return bin
	}
	return sessionExportBinary()
}

func legacyContents(messages []message) ([]*genai.Content, error) {
	return legacyContentsContext(context.Background(), messages)
}

func legacyContentsContext(ctx context.Context, messages []message) ([]*genai.Content, error) {
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	if len(messages) == 0 {
		return []*genai.Content{}, nil
	}
	bin := sessionHistoryBinary()
	if bin == "" {
		return nil, errors.New("aria-native session history converter is unavailable")
	}
	prefix, err := legacyHistoryPrefix(messages)
	if err != nil {
		return nil, err
	}
	return invokeHistoryConverter(ctx, bin, 1, map[string]any{"schema_version": 1, "messages": messages, "id_prefix": prefix})
}

func legacyHistoryPrefix(messages []message) (string, error) {
	// A fresh host-generated prefix supplies IDs only to saved calls that lack
	// one. Supplied IDs and the original message objects are never changed.
	prefix := ""
	for _, m := range messages {
		calls, _ := m["tool_calls"].([]any)
		for _, raw := range calls {
			call, ok := raw.(map[string]any)
			if !ok {
				continue
			}
			id, _ := call["id"].(string)
			if id == "" && prefix == "" {
				seed, err := newID()
				if err != nil {
					return "", err
				}
				prefix = "native_" + seed
			}
		}
	}
	return prefix, nil
}

func invokeHistoryConverter(ctx context.Context, bin string, schema int, payload map[string]any) ([]*genai.Content, error) {
	mode := "session-history"
	if schema == 5 {
		mode = "--host-session-restore-v1"
	}
	body, err := runHistoryRequestMode(ctx, bin, mode, payload)
	if err != nil {
		return nil, err
	}
	var result struct {
		SchemaVersion int              `json:"schema_version"`
		Contents      []*genai.Content `json:"contents"`
	}
	if json.Unmarshal(body, &result) != nil || result.SchemaVersion != schema || result.Contents == nil {
		return nil, errors.New("Invalid aria-native session history response")
	}
	for _, content := range result.Contents {
		if content == nil || (content.Role != "user" && content.Role != "model") {
			return nil, errors.New("Invalid aria-native session history response")
		}
		for _, part := range content.Parts {
			if part == nil {
				return nil, errors.New("Invalid aria-native session history response")
			}
		}
	}
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	return result.Contents, nil
}

func runHistoryRequest(ctx context.Context, bin string, payload map[string]any) ([]byte, error) {
	return runHistoryRequestMode(ctx, bin, "session-history", payload)
}

func runHistoryRequestMode(ctx context.Context, bin, mode string, payload map[string]any) ([]byte, error) {
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	var encoded bytes.Buffer
	encoder := json.NewEncoder(&encoded)
	encoder.SetEscapeHTML(false)
	if err := encoder.Encode(payload); err != nil {
		return nil, err
	}
	request := encoded.Bytes()
	if len(request) > 32<<20 {
		return nil, errors.New("Session history request exceeds 32 MiB")
	}
	ctx, cancel := context.WithTimeout(ctx, 15*time.Second)
	defer cancel()
	cmd := exec.CommandContext(ctx, bin, mode)
	if mode == "--host-session-restore-v1" {
		cmd.Dir = filepath.Dir(bin)
	}
	cmd.WaitDelay = time.Second
	cmd.Stdin = bytes.NewReader(request)
	stdout, stderr := exportBuffer{limit: 64<<20 + 1}, exportBuffer{limit: 4096}
	cmd.Stdout, cmd.Stderr = &stdout, &stderr
	err := cmd.Run()
	if ctx.Err() != nil {
		return nil, ctx.Err()
	}
	if stdout.exceeded || stderr.exceeded {
		return nil, errors.New("aria-native session history response exceeds limit")
	}
	if err != nil {
		detail := strings.TrimSpace(stderr.buffer.String())
		for _, prefix := range []string{"aria-native: ", "aria-session-history: "} {
			if strings.HasPrefix(detail, prefix) && len(detail) < 512 {
				return nil, errors.New(strings.TrimPrefix(detail, prefix))
			}
		}
		return nil, errors.New("aria-native session history conversion failed")
	}
	return stdout.buffer.Bytes(), nil
}
