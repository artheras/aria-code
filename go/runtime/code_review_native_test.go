package main

import (
	"context"
	"os"
	"path/filepath"
	"runtime"
	"testing"
)

func TestNativeReviewBridgeContract(t *testing.T) {
	binDir := t.TempDir()
	jsonOut := `{"target":"staged changes","verdict":"changes_requested","files":["app.py"],"added":1,"removed":0,"findings":[{"priority":"P1","title":"Shell injection risk","file":"app.py","line":12,"detail":"shell=True detected"}]}`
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

	findings := nativeReviewFindings(context.Background(), t.TempDir(), reviewTarget{kind: "staged"})
	if len(findings) != 1 {
		t.Fatalf("expected 1 deterministic finding, got %d", len(findings))
	}
	if findings[0].Priority == nil || *findings[0].Priority != 1 {
		t.Fatalf("expected priority P1 (1), got %v", findings[0].Priority)
	}
	if findings[0].FilePath != "app.py" || findings[0].Start != 12 {
		t.Fatalf("unexpected finding location: %+v", findings[0])
	}
}
