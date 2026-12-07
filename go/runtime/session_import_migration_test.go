package main

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestExternalImportRequiresCurrentConverterAndNeverSavesOnFailure(t *testing.T) {
	s := approvalServer(t, config{}, appOptions{allowedTools: []string{"read_file"}})
	if err := s.persist(); err != nil {
		t.Fatal(err)
	}
	path := filepath.Join(s.scope.workspace, "external.jsonl")
	if err := os.WriteFile(path, []byte(`{"type":"user","message":{"content":"keep"}}`), 0600); err != nil {
		t.Fatal(err)
	}
	before, _ := json.Marshal(s.snap)
	entries, _ := os.ReadDir(filepath.Join(s.opts.root, "sessions"))
	t.Setenv("ARIA_NATIVE_BINARY", filepath.Join(t.TempDir(), "missing"))
	if _, err := s.importCommand(context.Background(), "t", path); err == nil {
		t.Fatal("import accepted missing helper")
	}
	after, _ := json.Marshal(s.snap)
	saved, _ := os.ReadDir(filepath.Join(s.opts.root, "sessions"))
	if string(before) != string(after) || len(entries) != len(saved) {
		t.Fatal("failed import changed sessions")
	}
	self, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	t.Setenv("ARIA_NATIVE_BINARY", self)
	t.Setenv("ARIA_HISTORY_FIXTURE", "legacy")
	if _, _, err := decodeExternalSessionContext(context.Background(), []byte(`{}`)); err == nil {
		t.Fatal("accepted legacy helper schema")
	}
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	if _, _, err := decodeExternalSessionContext(ctx, []byte(`{}`)); err != context.Canceled {
		t.Fatal(err)
	}
}

func TestExternalImportRejectsOversizedRecordWithoutPartialSuccess(t *testing.T) {
	t.Setenv("ARIA_NATIVE_BINARY", locateRealNativeBinary(t))
	// Old Go JSONL decoding stopped at the first oversized row and kept earlier
	// messages. The Rust bridge must reject the whole payload instead.
	body := `{"type":"user","message":{"content":"prefix"}}` + "\n" + strings.Repeat("x", 4<<20)
	if _, err := decodeSessionImport([]byte(body)); err == nil || !strings.Contains(err.Error(), "4 MiB") {
		t.Fatal(err)
	}
}

func TestExternalImportDecodesSupportedFormatsThroughRustBridge(t *testing.T) {
	t.Setenv("ARIA_NATIVE_BINARY", locateRealNativeBinary(t))
	cases := []struct {
		name  string
		body  string
		ok    bool
		user  string
		title string
	}{
		{"native_array", `[{"role":"user","content":"native"}]`, false, "", ""},
		{"chatgpt", `{"title":" 中文 ","mapping":{"a":{"message":{"author":{"role":"user"},"content":{"parts":["ok"]}}}}}`, true, "ok", "中文"},
		{"jsonl", "\n" + `{"type":"user","message":{"content":[" hi "]}}` + "\n" + `{"type":"assistant","message":{"content":"reply"}}`, true, "hi", ""},
		{"codex", `{"type":"response_item","payload":{"role":"assistant","content":[{"output_text":"reply"}]}}`, true, "", ""},
		{"malformed_mapping", `{"mapping":true}`, false, "", ""},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			got, ok, err := decodeExternalSessionContext(context.Background(), []byte(tc.body))
			if err != nil {
				t.Fatal(err)
			}
			if ok != tc.ok {
				t.Fatalf("matched %v want %v", ok, tc.ok)
			}
			if !ok {
				return
			}
			if tc.user != "" {
				found := false
				for _, m := range got.Messages {
					if m["role"] == "user" && m["content"] == tc.user {
						found = true
						break
					}
				}
				if !found {
					t.Fatalf("missing user content %q in %#v", tc.user, got.Messages)
				}
			}
			if tc.title != "" {
				if title, _ := got.Metadata["title"].(string); title != tc.title {
					t.Fatalf("title %q want %q", title, tc.title)
				}
			}
		})
	}
}
