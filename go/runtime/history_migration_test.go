package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
	"time"
)

func historyCall(id string) map[string]any {
	return map[string]any{"id": id, "function": map[string]any{"name": "read_file", "arguments": "{\"path\":\"你好.txt\"}"}, "extra_content": map[string]any{"google": map[string]any{"thought_signature": "c2lnbmVk"}}}
}

func TestHistoryConversionMatchesRetainedGoOracle(t *testing.T) {
	bin := locateRealNativeBinary(t)
	if bin == "" {
		t.Fatal("build aria-native before testing history migration")
	}
	t.Setenv("ARIA_NATIVE_BINARY", bin)
	sets := [][]message{
		nil, {}, {nil}, {{"role": "user", "content": "你好 <tag> & \u2028"}},
		{{"role": "system", "content": "keep instruction"}, {"role": "developer", "content": "legacy role"}},
		{{"role": "user", "content": []any{map[string]any{"type": "text", "text": ""}, map[string]any{"type": "input_text", "text": "hello"}}}},
		{{"role": "user", "content": []any{map[string]any{"type": "image_url", "image_url": map[string]any{"url": "data:image/png;base64,aW1hZ2U="}}, map[string]any{"type": "document", "source": map[string]any{"type": "base64", "media_type": "application/pdf", "data": "cGRm"}}}}},
		{{"role": "user", "content": []any{map[string]any{"type": "input_image", "image_url": "gs://bucket/image"}, map[string]any{"type": "image_url", "image_url": "https://example.invalid/image"}, map[string]any{"type": "image", "source": map[string]any{"type": "base64", "media_type": "image/png", "data": "Zh==\r\n"}}}}},
		{{"role": "assistant", "content": nil, "tool_calls": []any{historyCall("first"), historyCall("second")}},
			{"role": "tool", "tool_call_id": "second", "content": "{\"ok\":true}"},
			{"role": "function", "name": "read_file", "content": "done"}},
		{{"role": "assistant", "tool_calls": []any{historyCall("pending")}}, {"role": "user", "content": "next"}, {"role": "tool", "name": "orphan", "content": map[string]any{"value": "<tag>&\u2028", "small": 1e-9, "large": 1e21}}},
		{{"role": "tool", "content": "{\"value\":9007199254740993,\"z\":1.0}"}},
		{{"role": "tool", "name": "orphan", "content": "[1,2]"}},
		{{"role": "assistant", "tool_calls": []any{historyCall("duplicate"), historyCall("duplicate")}}, {"role": "tool", "tool_call_id": "duplicate", "content": "null"}},
		{{"role": "user", "content": true}}, {{"content": []any{nil}}},
		{{"content": []any{map[string]any{"type": "unknown"}}}},
		{{"content": []any{map[string]any{"type": "text", "text": 1}}}},
		{{"content": []any{map[string]any{"type": "image_url"}}}},
		{{"content": []any{map[string]any{"type": "image_url", "image_url": "http://example.invalid/image"}}}},
		{{"content": []any{map[string]any{"type": "image_url", "image_url": "data:image/png,abc"}}}},
		{{"content": []any{map[string]any{"type": "image", "source": map[string]any{"type": "url"}}}}},
		{{"content": []any{map[string]any{"type": "document", "source": map[string]any{"type": "base64", "media_type": "application/pdf", "data": "YQ"}}}}},
		{{"tool_calls": false}}, {{"tool_calls": []any{nil}}},
		{{"tool_calls": []any{map[string]any{"function": nil}}}},
		{{"tool_calls": []any{map[string]any{"function": map[string]any{}}}}},
		{{"tool_calls": []any{map[string]any{"id": "id", "function": map[string]any{"name": "read_file", "arguments": "null"}}}}},
		{{"role": "tool", "content": nil}},
	}
	for index, input := range sets {
		t.Run(fmt.Sprintf("case_%02d", index), func(t *testing.T) {
			before, _ := json.Marshal(input)
			want, wantErr := oracleLegacyContents(input)
			got, err := legacyContents(input)
			if wantErr != nil {
				if err == nil || err.Error() != wantErr.Error() {
					t.Fatalf("error mismatch: got %v; want %v", err, wantErr)
				}
			} else {
				if err != nil {
					t.Fatal(err)
				}
				a, _ := json.Marshal(got)
				b, _ := json.Marshal(want)
				var av, bv any
				_ = json.Unmarshal(a, &av)
				_ = json.Unmarshal(b, &bv)
				if !reflect.DeepEqual(av, bv) {
					t.Fatalf("history differs:\n got %s\nwant %s", a, b)
				}
			}
			after, _ := json.Marshal(input)
			if string(after) != string(before) {
				t.Fatal("saved input was mutated")
			}
		})
	}
}

func TestHistoryMissingIDsAreGeneratedAndPendingResultsStayUnknown(t *testing.T) {
	t.Setenv("ARIA_NATIVE_BINARY", locateRealNativeBinary(t))
	input := []message{{"role": "assistant", "tool_calls": []any{historyCall(""), historyCall("")}}, {"role": "tool", "name": "read_file", "content": "done"}}
	got, err := legacyContents(input)
	if err != nil {
		t.Fatal(err)
	}
	first, second := got[0].Parts[0].FunctionCall.ID, got[0].Parts[1].FunctionCall.ID
	if !strings.HasPrefix(first, "native_") || first == second || got[1].Parts[0].FunctionResponse.ID != first || got[2].Parts[0].FunctionResponse.ID != second || got[2].Parts[0].FunctionResponse.Response["success"] != false {
		t.Fatal("lost generated identity or interrupted outcome", got)
	}
	again, err := legacyContents(input)
	if err != nil {
		t.Fatal(err)
	}
	if again[0].Parts[0].FunctionCall.ID == first {
		t.Fatal("ID prefix reused between conversions")
	}
}

func TestHistoryDedicatedHelperDiscoveryAndErrorContract(t *testing.T) {
	bin := findSessionHistoryBinaryInDir(filepath.Dir(locateRealNativeBinary(t)))
	if bin == "" {
		t.Skip("build the aria-session-history service helper to exercise its transport")
	}
	t.Setenv("ARIA_NATIVE_BINARY", "")
	t.Setenv("PATH", filepath.Dir(bin)+string(os.PathListSeparator)+os.Getenv("PATH"))
	if sessionHistoryBinary() != bin {
		t.Fatal("dedicated helper was not discovered")
	}
	contents, err := legacyContents([]message{{"role": "user", "content": "service history"}})
	if err != nil || len(contents) != 1 || contents[0].Parts[0].Text != "service history" {
		t.Fatal(contents, err)
	}
	_, err = legacyContents([]message{{"content": true}})
	if err == nil || err.Error() != "saved message content must be text or attachment blocks" {
		t.Fatal(err)
	}
	// An explicit invalid override must not silently fall through to PATH.
	t.Setenv("ARIA_NATIVE_BINARY", filepath.Join(t.TempDir(), "missing"))
	if sessionHistoryBinary() != "" {
		t.Fatal("invalid explicit override ignored")
	}
}

func TestNativeHistoryMatchesRetainedSDKOracle(t *testing.T) {
	t.Setenv("ARIA_NATIVE_BINARY", locateRealNativeBinary(t))
	fixtures := []string{
		`null`, `[]`, `[null]`, `[{}]`, `[true]`,
		`[{"role":"user","parts":null}]`, `[{"role":"model","parts":[null]}]`,
		`[{"role":"assistant","parts":[]}]`, `[{"role":"user","parts":false}]`,
		`[{"role":"user","parts":[{"text":"你好","future":{"opaque":true}}]}]`,
		`[{"role":"model","parts":[{"thoughtSignature":"c2lnbmVk","functionCall":{"name":"write_file","id":"pending","args":{"path":"never.txt"}}}]}]`,
		`[{"role":"model","parts":[{"functionCall":{"name":"read_file"}}]},{"role":"user","parts":[{"functionResponse":{"name":"read_file","id":"any","response":{"ok":true}}}]}]`,
		`[{"role":"model","parts":[{"functionCall":{}}]}]`,
		`[{"role":"model","parts":[{"functionCall":{"name":"read_file","id":"same"}},{"functionCall":{"name":"read_file","id":"same"}}]},{"role":"user","parts":[{"functionResponse":{"name":"read_file","id":"same","response":{"ok":true}}}]}]`,
		`[{"role":"model","parts":[{"functionCall":{"name":"same","id":"x"},"functionResponse":{"name":"same","id":"x","response":{"ok":true}}}]}]`,
		`[{"role":"user","parts":[{"inlineData":{"mimeType":"image/png","data":"aW1hZ2U="}}]}]`,
		`[{"role":"model","parts":[{"thoughtSignature":"?"}]}]`, `{broken`,
	}
	for i, input := range fixtures {
		t.Run(fmt.Sprintf("cache_%02d", i), func(t *testing.T) {
			raw := json.RawMessage(input)
			want, wantErr := oracleProviderContents(raw)
			got, err := sessionContents(snapshot{ProviderContents: raw})
			if wantErr != nil {
				if err == nil || err.Error() != wantErr.Error() {
					t.Fatalf("got %v, want %v", err, wantErr)
				}
				return
			}
			if err != nil {
				t.Fatal(err)
			}
			a, _ := json.Marshal(got)
			b, _ := json.Marshal(want)
			if string(a) != string(b) {
				t.Fatalf("cache differs:\n got %s\nwant %s", a, b)
			}
			if string(raw) != input {
				t.Fatal("saved cache mutated")
			}
		})
	}
}

func TestNativeHistoryRejectsLegacyOnlyConverterAndKeepsEmptyCachesLocal(t *testing.T) {
	self, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	t.Setenv("ARIA_NATIVE_BINARY", self)
	t.Setenv("ARIA_HISTORY_FIXTURE", "legacy")
	_, err = sessionContents(snapshot{ProviderContents: json.RawMessage(`[{"role":"user","parts":[{"text":"saved"}]}]`)})
	if err == nil {
		t.Fatal("legacy-only converter accepted for native cache")
	}
	t.Setenv("ARIA_NATIVE_BINARY", filepath.Join(t.TempDir(), "missing"))
	for _, raw := range []string{`null`, `[]`} {
		_, err := sessionContents(snapshot{ProviderContents: json.RawMessage(raw)})
		if err != nil {
			t.Fatal("empty cache required a converter", err)
		}
	}
}

func fakeHistoryConverter() int {
	switch os.Getenv("ARIA_HISTORY_FIXTURE") {
	case "wait":
		_ = os.WriteFile(os.Getenv("ARIA_HISTORY_READY"), []byte("ready"), 0600)
		time.Sleep(time.Minute)
	case "stderr":
		_, _ = os.Stderr.WriteString(strings.Repeat("private", 1000))
		return 1
	case "invalid":
		_, _ = os.Stdout.WriteString(`{"schema_version":1,"contents":[null]}`)
	case "schema":
		_, _ = os.Stdout.WriteString(`{"schema_version":2,"contents":[]}`)
	case "legacy":
		_, _ = os.Stdout.WriteString(`{"schema_version":1,"contents":[{"role":"user","parts":[{"text":"wrong cache"}]}]}`)
	case "edit-missing":
		_, _ = os.Stdout.WriteString(`{"schema_version":4,"plan":{}}`)
	case "edit-invalid":
		_, _ = os.Stdout.WriteString(`{"schema_version":4,"plan":{"changed":true,"messages":[],"contents":[null],"removed":4,"prompt":"first","metadata":{}}}`)
	default:
		_, _ = os.Stdout.WriteString(`{"schema_version":1,"contents":null}`)
	}
	return 0
}

func TestHistoryConverterErrorsAndCancellationNeverMutateSavedState(t *testing.T) {
	input := []message{{"role": "user", "content": "private saved message"}}
	before, _ := json.Marshal(input)
	t.Setenv("ARIA_NATIVE_BINARY", filepath.Join(t.TempDir(), "missing"))
	if _, err := legacyContents(input); err == nil {
		t.Fatal("missing converter accepted")
	}
	self, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	t.Setenv("ARIA_NATIVE_BINARY", self)
	for _, mode := range []string{"invalid", "schema", "null", "stderr"} {
		t.Setenv("ARIA_HISTORY_FIXTURE", mode)
		if _, err := legacyContents(input); err == nil || strings.Contains(err.Error(), "private") {
			t.Fatal("bad converter response accepted or leaked diagnostics", err)
		}
	}
	t.Setenv("ARIA_HISTORY_FIXTURE", "wait")
	marker := filepath.Join(t.TempDir(), "ready")
	t.Setenv("ARIA_HISTORY_READY", marker)
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	result := make(chan error, 1)
	go func() { _, err := legacyContentsContext(ctx, input); result <- err }()
	deadline := time.Now().Add(10 * time.Second)
	for {
		if _, err := os.Stat(marker); err == nil {
			break
		}
		if time.Now().After(deadline) {
			t.Fatal("helper did not start")
		}
		time.Sleep(10 * time.Millisecond)
	}
	cancel()
	select {
	case err := <-result:
		if !errors.Is(err, context.Canceled) {
			t.Fatal(err)
		}
	case <-time.After(5 * time.Second):
		t.Fatal("cancel did not terminate converter")
	}
	after, _ := json.Marshal(input)
	if string(after) != string(before) {
		t.Fatal("saved input changed")
	}
}
