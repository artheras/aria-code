package main

import (
	"context"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestExternalSessionImportMatchesRetainedOracle(t *testing.T) {
	t.Setenv("ARIA_NATIVE_BINARY", locateRealNativeBinary(t))
	fixtures := []string{
		`null`, `{}`, `[]`, `[{"role":"user","content":"native"}]`,
		`{"messages":[{"role":"user","content":"native"}]}`, `[true]`,
		`{"mapping":{"a":{"message":{"author":{"role":"user"},"content":{"parts":[" 你好 ",{"text":"","input_text":"fallback","output_text":"ignored"},false,{}," "],"text":"unused"}}}}}`,
		`{"current_node":"missing","mapping":{"a":{"message":{"author":{"role":"user"},"content":{"parts":["unselected"]}}}}}`,
		`{"current_node":"b","mapping":{"a":{"parent":"b","message":{"author":{"role":"system"},"content":{"text":"rule"}}},"b":{"parent":"a","message":{"author":{"role":"assistant"},"content":{"parts":["answer"]}}}}}`,
		`{"mapping":{"z":{"message":{"author":{"role":"assistant"},"content":{"text":"z"}}},"a":{"message":{"author":{"role":"user"},"content":{"text":"a"}}}}}`,
		`[{"mapping":{}},null,{"title":" 中文 ","mapping":{"a":{"message":{"author":{"role":"user"},"content":{"parts":["ok"]}}}}}]`,
		"\n" + `{"type":"user","message":{"content":[" hi ",{"text":"x"},{"input_text":"y"},{"output_text":"z"},{"type":"tool_use","name":"write_file"}]}}` + "\n{broken\n" + `{"type":"assistant","message":{"role":"system","content":"rule"}}`,
		`{"type":"response_item","payload":{"role":"assistant","content":[{"output_text":"reply"}]}}`,
		`{"type":"response_item","payload":{"role":"tool","content":"skip"}}`,
		`{"type":"assistant","message":{"role":"bad","content":"skip"}}`,
		`{"mapping":true}`, `{"type":"user","message":false}`, `{"type":"response_item","payload":null}`,
		"\r\n" + `{"type":"user","message":{"content":"one"}}` + "\r\n" + `{"type":"response_item","payload":{"role":"assistant","content":"two"}}`,
		`{"title":"` + strings.Repeat("中", 201) + `","mapping":{"a":{"message":{"author":{"role":"user"},"content":{"parts":["ok"]}}}}}`,
	}
	for i, body := range fixtures {
		t.Run(fmt.Sprint(i), func(t *testing.T) {
			raw := []byte(strings.TrimSpace(body))
			want, matched := oracleTryDecodeChatGPTExport(raw)
			if !matched {
				want, matched = oracleTryDecodeExternalJSONL(raw)
			}
			got, ok, err := decodeExternalSessionContext(context.Background(), raw)
			if err != nil || ok != matched {
				t.Fatalf("matched %v/%v err %v", ok, matched, err)
			}
			if !ok {
				return
			}
			a, _ := json.Marshal(got)
			b, _ := json.Marshal(want)
			if string(a) != string(b) {
				t.Fatalf("got %s\nwant %s", a, b)
			}
		})
	}
}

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
	body := `{"type":"user","message":{"content":"prefix"}}` + "\n" + strings.Repeat("x", 4<<20)
	if old, ok := oracleTryDecodeExternalJSONL([]byte(body)); !ok || len(old.Messages) != 1 {
		t.Fatal("fixture no longer demonstrates the old partial-import behavior")
	}
	if _, err := decodeSessionImport([]byte(body)); err == nil || !strings.Contains(err.Error(), "4 MiB") {
		t.Fatal(err)
	}
}
