package main

import (
	"bytes"
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"unicode/utf8"
)

func TestCapUTF8PreservesBoundariesAndHandlesZeroLimit(t *testing.T) {
	if got := capUTF8("", 0); got != "" {
		t.Fatalf("expected empty string, got %q", got)
	}
	if got := capUTF8("abc", -5); got != "\n[truncated]" {
		t.Fatalf("expected truncated marker for non-positive limit, got %q", got)
	}
	sample := "a你好世界"
	// Cut in the middle of a 3-byte UTF-8 rune; capUTF8 must back up to a valid rune boundary.
	got := capUTF8(sample, 2)
	if !utf8.ValidString(got) {
		t.Fatalf("capUTF8 produced invalid UTF-8: %q", got)
	}
	if !strings.HasSuffix(got, "\n[truncated]") {
		t.Fatalf("expected truncation suffix, got %q", got)
	}
}

func TestWithQuantProvenanceMarksCallerSuppliedInputs(t *testing.T) {
	body := withQuantProvenance("black-scholes", map[string]any{"delta": 0.5})
	prov, ok := body["provenance"].(map[string]any)
	if !ok {
		t.Fatalf("expected provenance map, got %T", body["provenance"])
	}
	if prov["method"] != "black-scholes" || prov["verified"] != true || prov["market_quote"] != false {
		t.Fatalf("unexpected provenance payload: %#v", prov)
	}
}

func TestMCPVerifyChangeAndVerifyCommand(t *testing.T) {
	dir := initTestGitRepo(t)
	oldWd, err := os.Getwd()
	if err != nil {
		t.Fatal(err)
	}
	if err := os.Chdir(dir); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.Chdir(oldWd) })
	if err := os.WriteFile(filepath.Join(dir, "main.go"), []byte("package main\nfunc main() { _ = 1 }\n"), 0o644); err != nil {
		t.Fatal(err)
	}

	ctx := context.Background()
	conflict := mcpVerifyChange(ctx, map[string]any{"root": dir, "base": "HEAD", "file": "main.go"})
	if conflict["success"] != false {
		t.Fatalf("expected base+file conflict to fail, got %#v", conflict)
	}

	var stdout, stderr bytes.Buffer
	code := verifyCommand(ctx, []string{"--root", dir, "--no-checks"}, &stdout, &stderr)
	if code != 0 {
		t.Fatalf("verifyCommand failed with code %d: stderr=%s stdout=%s", code, stderr.String(), stdout.String())
	}
	var payload map[string]any
	if err := json.Unmarshal(stdout.Bytes(), &payload); err != nil {
		t.Fatalf("invalid json output: %v\n%s", err, stdout.String())
	}
	if payload["success"] != true || payload["verified"] != nil {
		t.Fatalf("unexpected verify payload: %#v", payload)
	}

	var badOut, badErr bytes.Buffer
	if badCode := verifyCommand(ctx, []string{"--unknown-flag"}, &badOut, &badErr); badCode != 2 {
		t.Fatalf("expected exit code 2 for invalid flag, got %d", badCode)
	}
}
