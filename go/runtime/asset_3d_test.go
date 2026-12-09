package main

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestInspect3DAssetBoundary(t *testing.T) {
	workspace := t.TempDir()
	outside := filepath.Join(t.TempDir(), "private.obj")
	if err := os.WriteFile(outside, []byte("v 1 1 1\n"), 0600); err != nil {
		t.Fatal(err)
	}
	dir := filepath.Join(workspace, "directory.obj")
	if err := os.Mkdir(dir, 0700); err != nil {
		t.Fatal(err)
	}
	file := filepath.Join(workspace, "too-big.obj")
	f, err := os.Create(file)
	if err != nil {
		t.Fatal(err)
	}
	err = f.Truncate((64 << 20) + 1)
	f.Close()
	if err != nil {
		t.Fatal(err)
	}
	// Only tests the host guards: the chosen file must never be executed.
	t.Setenv("ARIA_NATIVE_BINARY", file)
	sc, err := newScope(workspace, nil, nil, false)
	if err != nil {
		t.Fatal(err)
	}
	sc.readOnly = true
	tests := []struct{ path, reason string }{
		{"", "requires 'path'"}, {outside, "outside the selected roots"},
		{dir, "not a regular file"}, {file, "exceeds"}, {"thing.zip", "unsupported"},
	}
	if err := os.Symlink(outside, filepath.Join(workspace, "external.obj")); err == nil {
		tests = append(tests, struct{ path, reason string }{"external.obj", "outside the selected roots"})
	}
	for _, test := range tests {
		t.Run(test.path, func(t *testing.T) {
			r := inspect3DAssetTool(context.Background(), sc, map[string]any{"path": test.path})
			if r.Success || !strings.Contains(r.Error, test.reason) {
				t.Fatalf("expected denial %q, got %#v", test.reason, r)
			}
		})
	}
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	if r := inspect3DAssetTool(ctx, sc, map[string]any{"path": file}); r.Success || r.Error != "context canceled" {
		t.Fatalf("expected cancellation, got %#v", r)
	}
}

func TestInspect3DAssetDoesNotFallBackInGo(t *testing.T) {
	dir := t.TempDir()
	t.Setenv("ARIA_NATIVE_BINARY", filepath.Join(dir, "missing-helper"))
	sc, err := newScope(dir, nil, nil, false)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "model.obj"), []byte("v 0 0 0\n"), 0600); err != nil {
		t.Fatal(err)
	}
	r := inspect3DAssetTool(context.Background(), sc, map[string]any{"path": "model.obj"})
	if r.Success || !strings.Contains(r.Error, "matching aria-native") {
		t.Fatalf("expected missing-helper failure (no Go parser), got %#v", r)
	}
}
