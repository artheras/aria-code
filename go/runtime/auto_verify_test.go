package main

import (
	"context"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
)

func TestExtractFailureDiagnostics(t *testing.T) {
	sample := strings.Join([]string{
		"=== RUN   TestExample",
		"some noisy setup line 1",
		"some noisy setup line 2",
		"--- FAIL: TestExample (0.01s)",
		"    example_test.go:42: expected 10, got 5",
		"FAIL\tgithub.com/artheras/aria-code/go/runtime\t0.123s",
	}, "\n")

	diag := extractFailureDiagnostics(sample)
	if !strings.Contains(diag, "--- FAIL: TestExample") {
		t.Fatalf("expected failure marker in diagnostics, got %q", diag)
	}
	if !strings.Contains(diag, "example_test.go:42: expected 10, got 5") {
		t.Fatalf("expected trailing context line in diagnostics, got %q", diag)
	}
	if strings.Contains(diag, "some noisy setup line 1") {
		t.Fatalf("expected noisy setup lines to be filtered out, got %q", diag)
	}
}

func TestVerifyChangesToolEmptyWorkspace(t *testing.T) {
	dir := t.TempDir()
	res := verifyChangesTool(context.Background(), scope{workspace: dir}, map[string]any{
		"paths": []any{},
	})
	if !res.Success {
		t.Fatalf("expected empty workspace verification to succeed, got error: %s", res.Error)
	}
	if passed, _ := res.Data["passed"].(bool); !passed {
		t.Fatalf("expected passed=true, got %#v", res.Data)
	}
}

func TestNativeImpactBridgeContract(t *testing.T) {
	binDir := t.TempDir()
	jsonOut := `{"paths":["pricing.py"],"direct":["tests/test_pricing.py"],"tests":["tests/test_pricing.py"],"impact_summary":"impact: 1 changed, 1 direct, 1 tests"}`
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

	res := verifyChangesTool(context.Background(), scope{workspace: t.TempDir()}, map[string]any{
		"paths": []any{"pricing.py"},
	})
	if !res.Success {
		t.Fatalf("verifyChangesTool failed: %s", res.Error)
	}
	if got, _ := res.Data["impact_summary"].(string); !strings.Contains(got, "impact: 1 changed") {
		t.Fatalf("expected bridged impact_summary, got %#v", res.Data)
	}
	tests, _ := res.Data["affected_tests"].([]string)
	if len(tests) != 1 || tests[0] != "tests/test_pricing.py" {
		t.Fatalf("expected bridged affected_tests, got %#v", res.Data["affected_tests"])
	}
}
