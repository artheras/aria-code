package main

import (
	"context"
	"encoding/json"
	"io"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
	"time"
)

func TestSessionExportMatchesLegacyOracle(t *testing.T) {
	binary := locateRealNativeBinary(t)
	if binary == "" {
		t.Fatal("build aria-native before testing migrated exports")
	}
	t.Setenv("ARIA_NATIVE_BINARY", binary)
	sets := [][]message{nil, {}, {nil}, exportConversation(),
		{{"content": " \"quoted\", value\r\n下一行"}, {"role": "tool", "content": "\\."}},
		{{"role": "user", "content": []any{map[string]any{"type": "input_text", "text": "你好"}, nil, map[string]any{"type": "image", "source": "PRIVATE"}}, "future_field": map[string]any{"unknown": true}}},
		{{"role": "user", "content": strings.Repeat("😀", 11)}, {"role": "assistant", "content": strings.Repeat("答", 21), "attachments": []any{}}},
		{{"role": "user", "content": "Tool results: hidden data to exclude"}, {"role": "assistant", "content": strings.Repeat("answer ", 8)}},
		{{"role": "user", "content": true}, {"role": "assistant", "content": map[string]any{"x": "<tag>&\u2028"}}},
		{{"role": "assistant", "content": map[string]any{"integral": 1.0, "small": 1e-9, "boundary": 1e-6, "large": 1e21, "nested": []any{true, nil, "<&>"}}}},
	}
	for i, input := range sets {
		for _, format := range []string{"", " JSON ", "json", "csv", "md", "sft", "ipynb", "unknown"} {
			for _, offset := range []int{0, 8 * 3600, -7 * 3600} {
				now := time.Date(2026, 12, 4, 0, 15, 0, 0, time.FixedZone("local", offset))
				want, ext, prefix, wantErr := oracleSessionExport(format, input, now)
				actual, gotExt, gotPrefix, gotErr := sessionExport(format, input, now)
				if wantErr != nil {
					if gotErr == nil || gotErr.Error() != wantErr.Error() {
						t.Fatalf("set %d %s: got %v want %v", i, format, gotErr, wantErr)
					}
					continue
				}
				if gotErr != nil {
					t.Fatalf("set %d %s: %v", i, format, gotErr)
				}
				if ext != gotExt || prefix != gotPrefix {
					t.Fatalf("export metadata changed: %s/%s vs %s/%s", ext, prefix, gotExt, gotPrefix)
				}
				if gotExt == "json" || gotExt == "ipynb" {
					var a, b any
					if json.Unmarshal([]byte(actual), &a) != nil || json.Unmarshal([]byte(want), &b) != nil || !reflect.DeepEqual(a, b) {
						t.Fatalf("set %d %s: JSON contract changed", i, format)
					}
				} else if actual != want {
					t.Fatalf("set %d %s: got %q want %q", i, format, actual, want)
				}
			}
		}
	}
}

func TestSessionExporterUnavailableNeverWrites(t *testing.T) {
	// Use a real executable which is not the serializer, including on Windows.
	t.Setenv("ARIA_NATIVE_BINARY", os.Args[0])
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	if _, _, _, err := sessionExportContext(ctx, "json", exportConversation(), time.Now()); err == nil {
		t.Fatal("cancelled serializer succeeded")
	}
	missing := filepath.Join(t.TempDir(), "does-not-exist")
	t.Setenv("ARIA_NATIVE_BINARY", missing)
	t.Setenv("PATH", t.TempDir())
	if _, _, _, err := sessionExport("json", exportConversation(), time.Now()); err == nil {
		t.Fatal("missing serializer silently fell back")
	}
}

func TestExportResponseBufferActuallyBoundsCopiedOutput(t *testing.T) {
	buffer := exportBuffer{limit: 16}
	// Hide WriterTo/ReaderFrom fast paths: writes must still hit our bound.
	_, err := io.Copy(&buffer, struct{ io.Reader }{strings.NewReader(strings.Repeat("x", 4096))})
	if err != nil || !buffer.exceeded || buffer.buffer.Len() != 16 {
		t.Fatal("unbounded helper output", err, buffer.buffer.Len())
	}
}
