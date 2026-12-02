package main

import (
	"bytes"
	"context"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
)

func TestWindowsVerbatimSpellingsAreEquivalentWithoutDeviceRewrites(t *testing.T) {
	for input, want := range map[string]string{
		`\\?\C:\project\new.txt`:       `C:\project\new.txt`,
		`\\?\UNC\server\share\new.txt`: `\\server\share\new.txt`,
		`\\?\unc\server\share\new.txt`: `\\server\share\new.txt`,
		`\\?\Volume{123}\file`:         `\\?\Volume{123}\file`,
		`\\.\pipe\name`:                `\\.\pipe\name`,
		`C:relative`:                   `C:relative`,
	} {
		if got := normalWindowsPath(input); got != want {
			t.Fatalf("%q became %q, wanted %q", input, got, want)
		}
	}
	if runtime.GOOS != "windows" {
		return
	}
	root := t.TempDir()
	project, err := newScope(`\\?\`+root, nil, nil, false)
	if err != nil {
		t.Fatal(err)
	}
	change, err := propose(project, "write_file", map[string]any{"path": "new.txt", "content": "complete native body"})
	if err != nil {
		t.Fatal(err)
	}
	if result := applyRecordedChange(context.Background(), project, t.TempDir(), "session", "write_file", change); !result.Success {
		t.Fatal(result)
	}
	p, err := project.open(filepath.Join(root, "new.txt"), true)
	if err != nil {
		t.Fatal(err)
	}
	p.Close()
}

func TestFilesReadAndEditActualSourceWithoutPython(t *testing.T) {
	root := t.TempDir()
	scope, err := newScope(root, nil, nil, false)
	if err != nil {
		t.Fatal(err)
	}
	path := filepath.Join(root, "note.txt")
	if err := os.WriteFile(path, []byte("first\r\nsecond\r\n"), 0644); err != nil {
		t.Fatal(err)
	}
	read := fileRead(context.Background(), scope, map[string]any{"path": "note.txt", "offset": 1, "limit": 1})
	if !read.Success || read.Data["lines"] != 1 || !strings.Contains(read.Data["content"].(string), "   2│ second") {
		t.Fatal(read)
	}
	change, err := propose(scope, "edit_file", map[string]any{"path": "note.txt", "old_string": "first\nsecond", "new_string": "first\nchanged"})
	if err != nil {
		t.Fatal(err)
	}
	if result := applyChange(scope, change); !result.Success {
		t.Fatal(result)
	}
	body, err := os.ReadFile(path)
	if err != nil || string(body) != "first\r\nchanged\r\n" {
		t.Fatal(string(body), err)
	}
	listed := fileList(context.Background(), scope, map[string]any{"path": "."})
	if !listed.Success || listed.Data["count"] != 1 {
		t.Fatal(listed)
	}
}
func TestFilesRejectSpoofedRootsAndUnapprovedExternalTargets(t *testing.T) {
	root := t.TempDir()
	outside := t.TempDir()
	scope, err := newScope(root, nil, nil, false)
	if err != nil {
		t.Fatal(err)
	}
	for _, p := range []map[string]any{{"path": filepath.Join(outside, "data")}, {"path": "../escape"}, {"path": "note.txt", "_permission_mode": "full-access"}, {"path": "note.txt", "_workspace": outside}} {
		if result := fileRead(context.Background(), scope, p); result.Success {
			t.Fatal("read escape", p)
		}
		p["content"] = "must not be written"
		if _, err := propose(scope, "write_file", p); err == nil {
			t.Fatal("write escape", p)
		}
	}
	file := filepath.Join(outside, "secret.txt")
	if err := os.WriteFile(file, []byte("external"), 0600); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(file, filepath.Join(root, "link")); err == nil {
		if result := fileRead(context.Background(), scope, map[string]any{"path": "link"}); result.Success {
			t.Fatal("symlink escape")
		}
	}
}
func TestExplicitReadRootsDoNotGrantWriteAccess(t *testing.T) {
	root, outside := t.TempDir(), t.TempDir()
	file := filepath.Join(outside, "note.txt")
	if err := os.WriteFile(file, []byte("read-only"), 0644); err != nil {
		t.Fatal(err)
	}
	scope, err := newScope(root, []string{outside}, nil, false)
	if err != nil {
		t.Fatal(err)
	}
	if result := fileRead(context.Background(), scope, map[string]any{"path": file}); !result.Success {
		t.Fatal(result)
	}
	if _, err := propose(scope, "write_file", map[string]any{"path": file, "content": "overwrite"}); err == nil {
		t.Fatal("read root became writable")
	}
}
func TestAnApprovalCannotOverwriteAnInterveningExternalEdit(t *testing.T) {
	root := t.TempDir()
	scope, err := newScope(root, nil, nil, false)
	if err != nil {
		t.Fatal(err)
	}
	path := filepath.Join(root, "note.txt")
	if err := os.WriteFile(path, []byte("original"), 0644); err != nil {
		t.Fatal(err)
	}
	change, err := propose(scope, "edit_file", map[string]any{"path": "note.txt", "old_string": "original", "new_string": "approved"})
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte("changed by user"), 0644); err != nil {
		t.Fatal(err)
	}
	if result := applyChange(scope, change); result.Success || !strings.Contains(result.Error, "changed during approval") {
		t.Fatal(result)
	}
	body, err := os.ReadFile(path)
	if err != nil || string(body) != "changed by user" {
		t.Fatal(string(body), err)
	}
}
func TestNewFilesAreAtomicAndAmbiguousEditsRemainUnchanged(t *testing.T) {
	root := t.TempDir()
	scope, err := newScope(root, nil, nil, false)
	if err != nil {
		t.Fatal(err)
	}
	change, err := propose(scope, "write_file", map[string]any{"path": "src/note.txt", "content": "two two"})
	if err != nil {
		t.Fatal(err)
	}
	if result := applyChange(scope, change); !result.Success {
		t.Fatal(result)
	}
	if _, err := propose(scope, "edit_file", map[string]any{"path": "src/note.txt", "old_string": "two", "new_string": "one"}); err == nil {
		t.Fatal("ambiguous edit was accepted")
	}
	change, err = propose(scope, "edit_file", map[string]any{"path": "src/note.txt", "old_string": "two", "new_string": "one", "replace_all": true})
	if err != nil {
		t.Fatal(err)
	}
	if result := applyChange(scope, change); !result.Success {
		t.Fatal(result)
	}
	body, err := os.ReadFile(filepath.Join(root, "src", "note.txt"))
	if err != nil || string(body) != "one one" {
		t.Fatal(string(body), err)
	}
	files, err := filepath.Glob(filepath.Join(root, "src", ".aria-edit-*"))
	if err != nil || len(files) != 0 {
		t.Fatal(files, err)
	}
}

func TestFuzzyEditMatching(t *testing.T) {
	root := t.TempDir()
	scope, err := newScope(root, nil, nil, false)
	if err != nil {
		t.Fatal(err)
	}
	src := "package main\n\nfunc compute() int {\n    val := 10\n    return val * 2\n}\n"
	path := filepath.Join(root, "calc.go")
	if err := os.WriteFile(path, []byte(src), 0644); err != nil {
		t.Fatal(err)
	}

	// 1. Edit with trailing whitespace in old_string should still match and replace
	fuzzyOld := "    val := 10   \n    return val * 2  \n"
	fuzzyNew := "    val := 20\n    return val * 3\n"
	change, err := propose(scope, "edit_file", map[string]any{
		"path":       "calc.go",
		"old_string": fuzzyOld,
		"new_string": fuzzyNew,
	})
	if err != nil {
		t.Fatalf("propose with fuzzy trailing whitespace failed: %v", err)
	}
	if res := applyChange(scope, change); !res.Success {
		t.Fatalf("applyChange failed: %v", res)
	}
	content, _ := os.ReadFile(path)
	if !strings.Contains(string(content), "val := 20\n    return val * 3") {
		t.Fatalf("expected updated content, got:\n%s", string(content))
	}

	// 2. Multi-edit with indentation tolerance
	multiEdits := []any{
		map[string]any{
			"old_string": "val := 20\nreturn val * 3", // missing leading indent in old_string
			"new_string": "    val := 50\n    return val * 10\n",
		},
	}
	mChange, err := propose(scope, "multi_edit", map[string]any{
		"path":  "calc.go",
		"edits": multiEdits,
	})
	if err != nil {
		t.Fatalf("propose multi_edit with indent tolerance failed: %v", err)
	}
	if res := applyChange(scope, mChange); !res.Success {
		t.Fatalf("applyChange multi_edit failed: %v", res)
	}
	content, _ = os.ReadFile(path)
	if !strings.Contains(string(content), "val := 50\n    return val * 10") {
		t.Fatalf("expected updated content after multi_edit, got:\n%s", string(content))
	}
}

func TestWriteFilePDFAutoCompilation(t *testing.T) {
	root := t.TempDir()
	scope, err := newScope(root, nil, nil, false)
	if err != nil {
		t.Fatal(err)
	}
	change, err := propose(scope, "write_file", map[string]any{
		"path":    "financial_report.pdf",
		"content": "# 2026 Annual Financial Report\n\nOperating Cash Flow: $3.5B\n\n| Metric | FY25 | FY26 |\n|---|---|---|\n| Revenue | $10B | $12.5B |\n| Gross Margin | 42% | 46% |\n",
	})
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.HasPrefix(change.after, []byte("%PDF-")) {
		t.Fatalf("expected compiled PDF starting with %%PDF-, got %s", string(change.after[:30]))
	}
	if result := applyChange(scope, change); !result.Success {
		t.Fatal(result)
	}
	data, err := os.ReadFile(filepath.Join(root, "financial_report.pdf"))
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.HasPrefix(data, []byte("%PDF-")) {
		t.Fatalf("file on disk is not a valid PDF")
	}
}

func TestNativeFileListBridgeContract(t *testing.T) {
	binDir := t.TempDir()
	jsonOut := `{"ok":true,"data":{"entries":["src/","README.md"]}}`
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
	res := fileList(context.Background(), s, map[string]any{"path": "."})
	if !res.Success {
		t.Fatalf("fileList failed: %s", res.Error)
	}
	if res.Data["source"] != "aria-native" {
		t.Fatalf("expected aria-native bridge source, got %v", res.Data)
	}
	if res.Data["count"] != 2 {
		t.Fatalf("expected count 2, got %v", res.Data["count"])
	}
}

func TestNativeFileReadBridgeContract(t *testing.T) {
	binDir := t.TempDir()
	jsonOut := `{"ok":true,"data":{"content":"1: alpha\n2: beta"}}`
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

	ws := t.TempDir()
	target := filepath.Join(ws, "sample.txt")
	if err := os.WriteFile(target, []byte("alpha\nbeta\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	s, err := newScope(ws, nil, nil, false)
	if err != nil {
		t.Fatal(err)
	}
	res := fileRead(context.Background(), s, map[string]any{"path": "sample.txt"})
	if !res.Success {
		t.Fatalf("fileRead failed: %s", res.Error)
	}
	if res.Data["source"] != "aria-native" {
		t.Fatalf("expected aria-native bridge source, got %v", res.Data)
	}
	if res.Data["lines"] != 2 {
		t.Fatalf("expected lines 2, got %v", res.Data)
	}
	if !strings.Contains(res.Data["content"].(string), "1: alpha") {
		t.Fatalf("expected bridged content, got %v", res.Data["content"])
	}
}
