package main

import (
	"context"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
)

func TestNativeGlobSearchAndHiddenDirectoryListing(t *testing.T) {
	root, outside := t.TempDir(), t.TempDir()
	s, err := newScope(root, nil, nil, false)
	if err != nil {
		t.Fatal(err)
	}
	for _, dir := range []string{"src", ".git", "node_modules"} {
		if err := os.MkdirAll(filepath.Join(root, dir), 0755); err != nil {
			t.Fatal(err)
		}
	}
	for _, path := range []string{"src/a.py", "root.py", "src/skip.txt"} {
		if err := os.WriteFile(filepath.Join(root, path), []byte("first\r\nTARGET source\r\n"), 0644); err != nil {
			t.Fatal(err)
		}
	}
	if err := os.WriteFile(filepath.Join(outside, "secret.py"), []byte("target must stay outside"), 0600); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(filepath.Join(outside, "secret.py"), filepath.Join(root, "leak.py")); err != nil && os.PathSeparator != '\\' {
		t.Fatal(err)
	}
	listed := fileList(context.Background(), s, map[string]any{"path": "."})
	if !listed.Success || listed.Data["count"] != 4 {
		t.Fatal("visible entries were silently hidden or symlink escaped", listed)
	}
	glob := fileGlob(context.Background(), s, map[string]any{"pattern": "**/*.py"})
	if !glob.Success || glob.Data["count"] != 2 {
		t.Fatal(glob)
	}
	search := searchCode(context.Background(), s, map[string]any{"pattern": "target", "glob": "**/*.py"})
	if !search.Success || search.Data["count"] != 2 {
		t.Fatal(search)
	}
	for _, match := range search.Data["matches"].([]map[string]any) {
		if match["line"] != 2 {
			t.Fatal("line evidence is incorrect", match)
		}
	}
	if err := os.WriteFile(filepath.Join(root, "src", "main.go"), []byte("package src\nfunc Target() {}\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(root, "notes.txt"), []byte("TARGET in notes\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	all := searchCode(context.Background(), s, map[string]any{"pattern": "target"})
	if !all.Success {
		t.Fatal(all)
	}
	sawGo := false
	for _, match := range all.Data["matches"].([]map[string]any) {
		file, _ := match["file"].(string)
		if strings.HasSuffix(file, ".txt") {
			t.Fatal("default search included a non-source file", match)
		}
		if strings.HasSuffix(file, ".go") {
			sawGo = true
		}
	}
	if !sawGo {
		t.Fatal("default search missed Go source", all.Data["matches"])
	}
}

func TestNativeMultiEditCommitsAllOrNoneAndPreservesCRLF(t *testing.T) {
	root := t.TempDir()
	s, err := newScope(root, nil, nil, false)
	if err != nil {
		t.Fatal(err)
	}
	path := filepath.Join(root, "note.txt")
	original := "old\r\nunchanged\r\n"
	if err := os.WriteFile(path, []byte(original), 0644); err != nil {
		t.Fatal(err)
	}
	params := map[string]any{"path": "note.txt", "edits": []any{map[string]any{"old_string": "old", "new_string": "new"}, map[string]any{"old_string": "missing", "new_string": "bad"}}}
	if _, err := propose(s, "multi_edit", params); err == nil {
		t.Fatal("missing edit was accepted")
	}
	body, _ := os.ReadFile(path)
	if string(body) != original {
		t.Fatal("a failed batch partially changed the file")
	}
	params["edits"] = []any{map[string]any{"old_string": "old", "new_string": "new"}, map[string]any{"old_string": "new\nunchanged", "new_string": "final\nunchanged"}}
	change, err := propose(s, "multi_edit", params)
	if err != nil {
		t.Fatal(err)
	}
	if result := applyChange(s, change); !result.Success {
		t.Fatal(result)
	}
	body, _ = os.ReadFile(path)
	if string(body) != "final\r\nunchanged\r\n" {
		t.Fatal("ordered edits or CRLF lost", string(body))
	}
}

func TestNativeGlobBridgeContract(t *testing.T) {
	binDir := t.TempDir()
	jsonOut := `{"ok":true,"data":{"files":["src/a.rs","src/b.rs"]}}`
	var fakeNative string
	if runtime.GOOS == "windows" {
		fakeNative = filepath.Join(binDir, "aria-native.bat")
		script := "@echo off\r\necho " + jsonOut + "\r\n"
		if err := os.WriteFile(fakeNative, []byte(script), 0o755); err != nil {
			t.Fatal(err)
		}
	} else {
		fakeNative = filepath.Join(binDir, "aria-native")
		script := "#!/bin/sh\nprintf '%s\\n' '" + jsonOut + "'\n"
		if err := os.WriteFile(fakeNative, []byte(script), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	t.Setenv("ARIA_NATIVE_BINARY", fakeNative)

	s, err := newScope(t.TempDir(), nil, nil, false)
	if err != nil {
		t.Fatal(err)
	}
	res := fileGlob(context.Background(), s, map[string]any{"pattern": "**/*.rs"})
	if !res.Success {
		t.Fatalf("fileGlob failed: %s", res.Error)
	}
	if res.Data["source"] != "aria-native" {
		t.Fatalf("expected aria-native bridge source, got %v", res.Data)
	}
	if res.Data["count"] != 2 {
		t.Fatalf("expected count 2, got %v", res.Data["count"])
	}
}

func TestNativeSearchCodeBridgeContract(t *testing.T) {
	binDir := t.TempDir()
	jsonOut := `{"ok":true,"data":{"hits":["src/main.rs:42: fn target_fn() {}"]}}`
	var fakeNative string
	if runtime.GOOS == "windows" {
		fakeNative = filepath.Join(binDir, "aria-native.bat")
		script := "@echo off\r\necho " + jsonOut + "\r\n"
		if err := os.WriteFile(fakeNative, []byte(script), 0o755); err != nil {
			t.Fatal(err)
		}
	} else {
		fakeNative = filepath.Join(binDir, "aria-native")
		script := "#!/bin/sh\nprintf '%s\\n' '" + jsonOut + "'\n"
		if err := os.WriteFile(fakeNative, []byte(script), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	t.Setenv("ARIA_NATIVE_BINARY", fakeNative)

	s, err := newScope(t.TempDir(), nil, nil, false)
	if err != nil {
		t.Fatal(err)
	}
	res := searchCode(context.Background(), s, map[string]any{"pattern": "target_fn"})
	if !res.Success {
		t.Fatalf("searchCode failed: %s", res.Error)
	}
	if res.Data["source"] != "aria-native" {
		t.Fatalf("expected aria-native bridge source, got %v", res.Data)
	}
	matches, _ := res.Data["matches"].([]map[string]any)
	if len(matches) != 1 || matches[0]["line"] != 42 {
		t.Fatalf("unexpected matches: %+v", matches)
	}
}
