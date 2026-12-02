package main

import (
	"context"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
)

func locateRealNativeBinary(t *testing.T) string {
	t.Helper()
	if env := strings.TrimSpace(os.Getenv("ARIA_NATIVE_BINARY")); env != "" {
		if info, err := os.Stat(env); err == nil && !info.IsDir() {
			return env
		}
	}
	binName := "aria-native"
	if runtime.GOOS == "windows" {
		binName = "aria-native.exe"
	}
	for _, rel := range []string{
		filepath.Join("..", "..", "rust", "target", "debug", binName),
		filepath.Join("..", "..", "rust", "target", "release", binName),
	} {
		if abs, err := filepath.Abs(rel); err == nil {
			if info, err := os.Stat(abs); err == nil && !info.IsDir() {
				return abs
			}
		}
	}
	if p, err := exec.LookPath("aria-native"); err == nil {
		return p
	}
	return ""
}

func TestRealNativeSSOTBridgeEndToEnd(t *testing.T) {
	if testing.Short() {
		t.Skip("skipping real aria-native SSOT E2E test in -short mode")
	}
	nativeBin := locateRealNativeBinary(t)
	if nativeBin == "" {
		t.Skip("aria-native binary not built or installed on PATH")
	}
	t.Setenv("ARIA_NATIVE_BINARY", nativeBin)

	ws := initTestGitRepo(t)
	if err := os.MkdirAll(filepath.Join(ws, "src"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(ws, "src", "helper.go"), []byte("package main\nfunc helperToken() {}\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(ws, "main.go"), []byte("package main\nfunc main() { println(\"ssot\") }\n"), 0o644); err != nil {
		t.Fatal(err)
	}

	s, err := newScope(ws, nil, nil, false)
	if err != nil {
		t.Fatal(err)
	}
	ctx := context.Background()

	listRes := fileList(ctx, s, map[string]any{"path": "."})
	if !listRes.Success || listRes.Data["source"] != "aria-native" {
		t.Fatalf("fileList did not bridge to real aria-native: success=%v err=%s data=%#v", listRes.Success, listRes.Error, listRes.Data)
	}
	if count, _ := listRes.Data["count"].(int); count < 2 {
		t.Fatalf("expected at least 2 listed entries, got %#v", listRes.Data)
	}

	globRes := fileGlob(ctx, s, map[string]any{"pattern": "*.go"})
	if !globRes.Success || globRes.Data["source"] != "aria-native" {
		t.Fatalf("fileGlob did not bridge to real aria-native: success=%v err=%s data=%#v", globRes.Success, globRes.Error, globRes.Data)
	}

	searchRes := searchCode(ctx, s, map[string]any{"pattern": "helperToken"})
	if !searchRes.Success || searchRes.Data["source"] != "aria-native" {
		t.Fatalf("searchCode did not bridge to real aria-native: success=%v err=%s data=%#v", searchRes.Success, searchRes.Error, searchRes.Data)
	}
	if count, _ := searchRes.Data["count"].(int); count < 1 {
		t.Fatalf("expected helperToken match, got %#v", searchRes.Data)
	}

	statusRes := gitStatusTool(ctx, s, map[string]any{})
	if !statusRes.Success || statusRes.Data["source"] != "aria-native" {
		t.Fatalf("gitStatusTool did not bridge to real aria-native: success=%v err=%s data=%#v", statusRes.Success, statusRes.Error, statusRes.Data)
	}
	if count, _ := statusRes.Data["changed_count"].(int); count < 1 {
		t.Fatalf("expected changed_count >= 1, got %#v", statusRes.Data)
	}

	diffRes := gitDiffTool(ctx, s, map[string]any{"path": "main.go"})
	if !diffRes.Success || diffRes.Data["source"] != "aria-native" {
		t.Fatalf("gitDiffTool did not bridge to real aria-native: success=%v err=%s data=%#v", diffRes.Success, diffRes.Error, diffRes.Data)
	}
	if out, _ := diffRes.Data["output"].(string); !strings.Contains(out, "ssot") {
		t.Fatalf("expected diff output to contain ssot, got %q", out)
	}

	logRes := gitLogTool(ctx, s, map[string]any{"limit": 5})
	if !logRes.Success || logRes.Data["source"] != "aria-native" {
		t.Fatalf("gitLogTool did not bridge to real aria-native: success=%v err=%s data=%#v", logRes.Success, logRes.Error, logRes.Data)
	}
	if out, _ := logRes.Data["output"].(string); !strings.Contains(out, "initial commit") {
		t.Fatalf("expected log output to contain initial commit, got %q", out)
	}

	if err := os.WriteFile(filepath.Join(ws, "risky.py"), []byte("import subprocess\nsubprocess.run(cmd, shell=True)\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	reviewFindings := nativeReviewFindings(ctx, ws, reviewTarget{})
	if len(reviewFindings) == 0 {
		t.Fatalf("expected nativeReviewFindings to detect shell=True from real aria-native")
	}
}
