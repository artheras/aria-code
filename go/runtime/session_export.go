package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"time"
)

func exportJSON(value any) (string, error) {
	var body bytes.Buffer
	encoder := json.NewEncoder(&body)
	encoder.SetEscapeHTML(false)
	encoder.SetIndent("", "  ")
	if err := encoder.Encode(value); err != nil {
		return "", err
	}
	return strings.TrimSuffix(body.String(), "\n"), nil
}

func messageHasAttachments(m message) bool {
	value := m["attachments"]
	if value == nil {
		return false
	}
	if items, ok := value.([]any); ok {
		return len(items) > 0
	}
	return true
}

// A misconfigured helper cannot force unbounded stdout/stderr allocation.
type exportBuffer struct {
	buffer   bytes.Buffer
	limit    int
	exceeded bool
}

func (b *exportBuffer) Write(p []byte) (int, error) {
	size := len(p)
	remaining := b.limit - b.buffer.Len()
	if size > remaining {
		b.exceeded = true
		p = p[:remaining]
	}
	_, _ = b.buffer.Write(p)
	return size, nil
}

func sessionExportBinary() string {
	if configured := strings.TrimSpace(os.Getenv("ARIA_NATIVE_BINARY")); configured != "" {
		if info, err := os.Stat(configured); err == nil && info.Mode().IsRegular() {
			return configured
		}
		return ""
	}
	// Frozen applications keep the helper in _internal; platform wheels keep
	// it beside aria-runtime. Source/CI builds use the graph helper discovery.
	if exe, err := os.Executable(); err == nil {
		for _, dir := range []string{filepath.Dir(exe), filepath.Join(filepath.Dir(exe), "_internal")} {
			if candidate := findNativeBinaryInDir(dir); candidate != "" {
				return candidate
			}
		}
	}
	return findGraphNativeBinary()
}

// Session export formats are owned by the aria-session Rust library. Go keeps
// session state, approval, cancellation and durable file-write orchestration.
func sessionExport(format string, messages []message, now time.Time) (body, extension, prefix string, err error) {
	return sessionExportContext(context.Background(), format, messages, now)
}

func sessionExportContext(ctx context.Context, format string, messages []message, now time.Time) (body, extension, prefix string, err error) {
	bin := sessionExportBinary()
	if bin == "" {
		return "", "", "", errors.New("aria-native session exporter is unavailable")
	}
	request, err := json.Marshal(map[string]any{"format": format, "messages": messages, "timestamp": now.Format(time.RFC3339Nano)})
	if err != nil {
		return "", "", "", err
	}
	if len(request) > 10<<20 {
		return "", "", "", errors.New("Session export request exceeds 10 MiB")
	}
	ctx, cancel := context.WithTimeout(ctx, 15*time.Second)
	defer cancel()
	cmd := exec.CommandContext(ctx, bin, "session-export")
	cmd.Stdin = bytes.NewReader(request)
	stdout, stderr := exportBuffer{limit: 26 << 20}, exportBuffer{limit: 4096}
	cmd.Stdout, cmd.Stderr = &stdout, &stderr
	err = cmd.Run()
	output := stdout.buffer.Bytes()
	if stdout.exceeded || stderr.exceeded {
		return "", "", "", errors.New("aria-native session export response exceeds limit")
	}
	if ctx.Err() != nil {
		return "", "", "", ctx.Err()
	}
	if err != nil {
		detail := strings.TrimSpace(stderr.buffer.String())
		if strings.HasPrefix(detail, "aria-native: ") && len(detail) < 512 {
			return "", "", "", errors.New(strings.TrimPrefix(detail, "aria-native: "))
		}
		return "", "", "", errors.New("aria-native session export failed")
	}
	var result struct {
		Body      *string `json:"body"`
		Extension string  `json:"extension"`
		Prefix    string  `json:"prefix"`
	}
	if len(output) > 26<<20 || json.Unmarshal(output, &result) != nil || result.Body == nil || result.Extension == "" || result.Prefix == "" {
		return "", "", "", errors.New("Invalid aria-native session export response")
	}
	if len(*result.Body) > 4<<20 {
		return "", "", "", errors.New("export exceeds the native file tool's 4 MiB limit")
	}
	return *result.Body, result.Extension, result.Prefix, nil
}

func (s *server) exportCommand(ctx context.Context, turn string, args []string) (string, error) {
	format := "json"
	if len(args) > 0 {
		format = strings.ToLower(strings.TrimSpace(args[0]))
	}
	if len(s.snap.Messages) == 0 && format != "bundle" {
		return "Nothing to export", nil
	}
	if err := ctx.Err(); err != nil {
		return "", err
	}
	now := time.Now()
	var body, ext, prefix string
	var err error
	if format != "bundle" && format != "session" {
		body, ext, prefix, err = sessionExportContext(ctx, format, s.snap.Messages, now)
	}
	if format == "bundle" {
		body, err = s.diagnosticBundle(now)
		ext, prefix = "json", "aria_native_diagnostics"
	}
	if format == "session" {
		// Full round-trip export includes provider snapshots, such as @ files.
		copy := s.snap
		copy.ProviderContents, err = json.Marshal(s.contents)
		if err == nil {
			body, err = exportJSON(copy)
		}
		ext, prefix = "json", "aria_session"
		if err == nil && len(body) > 4<<20 {
			err = errors.New("session export exceeds the native file tool's 4 MiB limit")
		}
	}
	if err != nil {
		return "", err
	}
	filename := prefix + "_" + now.Format("20060102_150405") + "." + ext
	if len(args) > 1 {
		filename = strings.Join(args[1:], " ")
	}
	params := map[string]any{"path": filename, "content": body}
	contract := projectContract(s.scope.workspace, "Export this session")
	if contract != nil {
		verdict := contract.Check("write_file", params)
		if !verdict.Allowed {
			return "", errors.New(verdict.toolResult("write_file").Error)
		}
	}
	change, err := propose(s.scope, "write_file", params)
	if err != nil {
		return "", err
	}
	if !change.existed {
		change.mode = 0o600
	}
	allowed, reason, err := s.approve(ctx, "write_file", params, change)
	if err != nil {
		return "", err
	}
	if !allowed {
		return "", fmt.Errorf("export not written: %s", reason)
	}
	if err := s.emit("tool.started", turn, map[string]any{"tool": "write_file", "params": map[string]any{"path": filename, "purpose": "session export"}}); err != nil {
		return "", err
	}
	result := applyRecordedChange(ctx, s.scope, s.opts.root, s.snap.ID, "write_file", change)
	if err := s.emit("tool.completed", turn, map[string]any{"tool": "write_file", "success": result.Success, "error": result.Error, "path": change.path}); err != nil {
		return "", err
	}
	if !result.Success {
		return "", errors.New(result.Error)
	}
	return "Exported to " + change.path, nil
}
