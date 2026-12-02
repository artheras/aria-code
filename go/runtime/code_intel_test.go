package main

import (
	"context"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"testing"
)

func TestFindSymbolAndDiagnostics(t *testing.T) {
	root := t.TempDir()
	s, err := newScope(root, nil, nil, false)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(root, "hello.go"), []byte("package hello\n\nfunc HelloWorld() {}\n\nfunc caller() { HelloWorld() }\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	found := findSymbolTool(context.Background(), s, map[string]any{"name": "HelloWorld"})
	if !found.Success {
		t.Fatal(found)
	}
	defs, _ := found.Data["definitions"].([]symbolHit)
	if len(defs) != 1 || defs[0].File != "hello.go" || defs[0].Line != 3 {
		t.Fatal(found.Data)
	}

	if _, err := exec.LookPath("python3"); err != nil {
		t.Skip("python3 is not installed")
	}
	if err := os.WriteFile(filepath.Join(root, "broken.py"), []byte("def broken(:\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	diag := codeDiagnosticsTool(context.Background(), s, map[string]any{"path": "broken.py"})
	if !diag.Success || diag.Data["ok"] != false {
		t.Fatal(diag)
	}
	checks, _ := diag.Data["checks"].([]map[string]any)
	if len(checks) == 0 || checks[0]["language"] != "python" {
		t.Fatal(diag.Data)
	}
	failedCheck := false
	for _, check := range checks {
		if code, _ := check["exit_code"].(int); code != 0 {
			failedCheck = true
		}
	}
	items, _ := diag.Data["items"].([]map[string]any)
	if !failedCheck || len(items) == 0 {
		t.Fatal(diag.Data)
	}
}

func TestSearchIncludesJavaAndDiagnosticLines(t *testing.T) {
	root := t.TempDir()
	s, err := newScope(root, nil, nil, false)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(root, "Widget.java"), []byte("class Widget { void target() {} }\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	found := searchCode(context.Background(), s, map[string]any{"pattern": "target"})
	if !found.Success || found.Data["count"] != 1 {
		t.Fatal(found)
	}
	items := diagnosticItems("ruff", "Widget.java:4:1: broken", "Widget.java")
	if len(items) != 1 || items[0]["line"] != 4 || items[0]["file"] != "Widget.java" {
		t.Fatal(items)
	}
}

func TestReadOnlyToolListOmitsMutations(t *testing.T) {
	filtered := filterReadOnlyTools(nativeTools())
	for _, tool := range filtered {
		for _, decl := range tool.FunctionDeclarations {
			if def, ok := definitionFor(decl.Name); ok && def.mutate {
				t.Fatal("read-only list still offers", decl.Name)
			}
		}
	}
}

func TestSubagentRiskSeparatesImplementer(t *testing.T) {
	read := AssessTool("spawn_subagent", map[string]any{"role": "reviewer"}, t.TempDir())
	if read.Level != 0 {
		t.Fatal(read)
	}
	write := AssessTool("spawn_subagent", map[string]any{"role": "implementer"}, t.TempDir())
	if write.Level < 1 {
		t.Fatal(write)
	}
}

func TestNativeFindSymbolBridgeContract(t *testing.T) {
	binDir := t.TempDir()
	jsonOut := `{"name":"BridgeFn","definitions":[{"file":"bridge.go","line":12,"kind":"function"}],"references":["caller.go"],"definition_count":1,"reference_count":1,"references_truncated":false}`
	var fakeNative string
	if runtime.GOOS == "windows" {
		fakeNative = filepath.Join(binDir, "aria-native.bat")
		script := "@echo off\r\necho " + jsonOut + "\r\n"
		if err := os.WriteFile(fakeNative, []byte(script), 0o755); err != nil {
			t.Fatal(err)
		}
	} else {
		fakeNative = filepath.Join(binDir, "aria-native")
		script := "#!/bin/sh\necho '" + jsonOut + "'\n"
		if err := os.WriteFile(fakeNative, []byte(script), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	t.Setenv("ARIA_NATIVE_BINARY", fakeNative)

	ws := t.TempDir()
	s, err := newScope(ws, nil, nil, false)
	if err != nil {
		t.Fatal(err)
	}
	res := findSymbolTool(context.Background(), s, map[string]any{"name": "BridgeFn"})
	if !res.Success {
		t.Fatal(res)
	}
	if res.Data["source"] != "aria-native" {
		t.Fatalf("expected aria-native bridge source, got %v", res.Data)
	}
	defs, _ := res.Data["definitions"].([]symbolHit)
	if len(defs) != 1 || defs[0].File != "bridge.go" || defs[0].Line != 12 {
		t.Fatalf("unexpected definitions: %+v", defs)
	}
}

func TestFindNativeBinaryChecksSiblingDir(t *testing.T) {
	dir := t.TempDir()
	binName := "aria-native"
	if runtime.GOOS == "windows" {
		binName = "aria-native.exe"
	}
	target := filepath.Join(dir, binName)
	if err := os.WriteFile(target, []byte("stub"), 0o755); err != nil {
		t.Fatal(err)
	}
	if got := findNativeBinaryInDir(dir); got != target {
		t.Fatalf("expected %q, got %q", target, got)
	}
	if got := findNativeBinaryInDir(t.TempDir()); got != "" {
		t.Fatalf("expected empty string for dir without binary, got %q", got)
	}
}
