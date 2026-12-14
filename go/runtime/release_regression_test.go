package main

import (
	"os"
	"path/filepath"
	"runtime"
	"testing"
)

func TestFindBundledNativeBinaryLayouts(t *testing.T) {
	root := t.TempDir()
	exe := filepath.Join(root, "aria-runtime")
	name := "aria-native"
	if runtime.GOOS == "windows" {
		name += ".exe"
	}
	dir := filepath.Join(root, "_internal")
	if err := os.Mkdir(dir, 0700); err != nil {
		t.Fatal(err)
	}
	bundle := filepath.Join(dir, name)
	if err := os.WriteFile(bundle, nil, 0700); err != nil {
		t.Fatal(err)
	}
	if got := findBundledNativeBinary(exe); got != bundle {
		t.Fatalf("companion = %q, want %q", got, bundle)
	}
	sibling := filepath.Join(root, name)
	if err := os.WriteFile(sibling, nil, 0700); err != nil {
		t.Fatal(err)
	}
	if got := findBundledNativeBinary(exe); got != sibling {
		t.Fatalf("companion = %q, want %q", got, sibling)
	}
	if got := findBundledNativeBinary(filepath.Join(t.TempDir(), "aria-runtime")); got != "" {
		t.Fatalf("unexpected companion %q", got)
	}
}

func TestCommandCompletionSeparatesBlockedAndFailed(t *testing.T) {
	for _, tt := range []struct {
		name, status string
		result       toolResult
	}{
		{"passed", "passed", toolResult{Success: true, Data: map[string]any{"exit_code": 0}}},
		{"test failed", "failed", toolResult{Success: true, Data: map[string]any{"exit_code": 1, "stderr": "AssertionError"}}},
		{"sandbox blocked", "blocked", toolResult{Success: true, Data: map[string]any{"exit_code": 1, "stderr": "bwrap: loopback: Operation not permitted"}}},
		{"denied before spawn", "blocked", toolResult{Error: "approval required"}},
	} {
		t.Run(tt.name, func(t *testing.T) {
			fields := map[string]any{"success": tt.status == "passed"}
			addCommandCompletion(fields, t.TempDir(), map[string]any{"command": "python3 -m unittest"}, tt.result)
			if fields["command_status"] != tt.status || str(fields, "command_id", "") == "" {
				t.Fatal(fields)
			}
		})
	}
}
