package main

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

// Real subprocesses exercise the verifier's pipes, timeout and exit contracts.
func verificationFixture(mode string) int {
	args := strings.Join(os.Args[1:], " ")
	if os.Getenv("ARIA_RUNTIME") != "" || os.Getenv("ARIA_FRONTEND") != "" || os.Getenv("PYTHONPATH") != "" || os.Getenv("ARIA_OFFLINE") != "1" {
		return 8
	}
	switch {
	case strings.Contains(args, "--version"):
		if mode == "version-flood" {
			fmt.Print(strings.Repeat("x", 2<<20))
			return 0
		}
		if mode == "mismatch" && strings.Contains(args, "--aria-worker") {
			fmt.Println("aria-code wrong")
		} else {
			fmt.Println("aria-code 0.152.0")
		}
	case args == "--help":
		fmt.Println("Aria Code product help")
	case args == "chat --jsonl":
		if mode == "malformed" {
			fmt.Println("not json")
			return 0
		}
		if mode == "oversized" {
			fmt.Println(strings.Repeat("x", 2<<20))
			return 0
		}
		if mode == "exit" {
			return 9
		}
		if mode == "timeout" {
			if marker := os.Getenv("BUILDTOOLS_VERIFY_STARTED"); marker != "" {
				if err := os.WriteFile(marker, []byte("started"), 0o600); err != nil {
					return 13
				}
			}
			time.Sleep(10 * time.Second)
			return 0
		}
		switch mode {
		case "python-engine":
			fmt.Println(`{"protocol":1,"type":"session.ready","version":"0.152.0","robot":[[],[],[],[]]}`)
		case "legacy-go-engine":
			fmt.Println(`{"protocol":1,"type":"session.ready","version":"0.152.0","robot":{"design":"cream-block-v2"}}`)
		case "runtime-version-mismatch":
			fmt.Println(`{"protocol":1,"type":"session.ready","runtime":"aria-native","version":"0.0.0"}`)
		case "missing-runtime-version":
			fmt.Println(`{"protocol":1,"type":"session.ready","runtime":"aria-native"}`)
		default:
			fmt.Println(`{"protocol":1,"type":"session.ready","runtime":"aria-native","version":"0.152.0"}`)
		}
		line, _ := bufio.NewReader(os.Stdin).ReadString('\n')
		if !strings.Contains(line, `"shutdown"`) {
			return 10
		}
		if mode != "no-close" {
			fmt.Println(`{"protocol":1,"type":"session.closed"}`)
		}
	case strings.HasPrefix(args, "tool read_file "):
		data, err := os.ReadFile("note.txt")
		if err != nil {
			return 11
		}
		if mode == "false-read" {
			data = []byte("wrong file")
		}
		if mode == "ok-false" {
			_ = json.NewEncoder(os.Stdout).Encode(map[string]any{"ok": false, "error": "denied"})
			return 0
		}
		if mode == "legacy-rpc" {
			_ = json.NewEncoder(os.Stdout).Encode(map[string]any{"result": map[string]any{"success": true, "data": map[string]any{"content": string(data)}}})
			return 0
		}
		_ = json.NewEncoder(os.Stdout).Encode(map[string]any{"ok": true, "data": map[string]any{"content": string(data)}})
	default:
		return 12
	}
	return 0
}

func verifierDistribution(t *testing.T, internal bool) string {
	t.Helper()
	root := filepath.Join(t.TempDir(), "distribution with spaces")
	if err := os.MkdirAll(root, 0o755); err != nil {
		t.Fatal(err)
	}
	if internal {
		if err := os.Mkdir(filepath.Join(root, "_internal"), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	binary, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	for _, target := range []string{filepath.Join(root, executable("aria-code-bin")), filepath.Join(root, executable("aria-code-worker")), filepath.Join(contentsDir(root), executable("aria"))} {
		temp, err := copyTemporary(binary, filepath.Dir(target))
		if err != nil {
			t.Fatal(err)
		}
		if err := os.Rename(temp, target); err != nil {
			t.Fatal(err)
		}
	}
	return root
}

func TestVerifyDistribution(t *testing.T) {
	for _, internal := range []bool{true, false} {
		t.Run(fmt.Sprint(internal), func(t *testing.T) {
			t.Setenv("BUILDTOOLS_VERIFY_FIXTURE", "valid")
			t.Setenv("ARIA_RUNTIME", "must-not-run")
			t.Setenv("ARIA_FRONTEND", "python")
			t.Setenv("PYTHONPATH", "must-not-import")
			var output bytes.Buffer
			if err := verifyFrontend(context.Background(), verifierDistribution(t, internal), &output); err != nil {
				t.Fatal(err)
			}
			if !strings.Contains(output.String(), "shutdown passed") {
				t.Fatal(output.String())
			}
		})
	}
}

func TestVerifyRejectsBrokenDistribution(t *testing.T) {
	root := verifierDistribution(t, true)
	for _, mode := range []string{"mismatch", "python-engine", "legacy-go-engine", "runtime-version-mismatch", "missing-runtime-version", "malformed", "oversized", "exit", "no-close", "false-read", "ok-false", "version-flood"} {
		t.Run(mode, func(t *testing.T) {
			t.Setenv("BUILDTOOLS_VERIFY_FIXTURE", mode)
			if err := verifyFrontend(context.Background(), root, io.Discard); err == nil {
				t.Fatal("broken distribution passed")
			}
		})
	}
}

func TestVerificationSessionTimeout(t *testing.T) {
	t.Setenv("BUILDTOOLS_VERIFY_FIXTURE", "timeout")
	root := verifierDistribution(t, true)
	marker := filepath.Join(t.TempDir(), "started")
	t.Setenv("BUILDTOOLS_VERIFY_STARTED", marker)
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	cwd, env := t.TempDir(), verificationEnv(t.TempDir())
	done := make(chan error, 1)
	go func() {
		_, err := verificationSession(ctx, cwd, env, filepath.Join(contentsDir(root), executable("aria")))
		done <- err
	}()
	// Windows process creation / executable scanning can exceed the old 200 ms
	// timeout. Test termination of a running child, independently of startup cost.
	startup := time.NewTimer(15 * time.Second)
	defer startup.Stop()
	tick := time.NewTicker(10 * time.Millisecond)
	defer tick.Stop()
	for {
		if _, err := os.Stat(marker); err == nil {
			break
		}
		select {
		case err := <-done:
			t.Fatalf("fixture exited before startup handshake: %v", err)
		case <-startup.C:
			t.Fatal("fixture did not start")
		case <-tick.C:
		}
	}
	// A timed cancellation must kill the sleeping child and reap it, rather
	// than waiting for its ten-second sleep to finish.
	timer := time.AfterFunc(200*time.Millisecond, cancel)
	defer timer.Stop()
	select {
	case err := <-done:
		if err == nil || ctx.Err() != context.Canceled {
			t.Fatalf("expected timed cancellation, got %v", err)
		}
	case <-time.After(4 * time.Second):
		t.Fatal("timeout did not stop running child")
	}
}

func TestVerifyAcceptsLegacyJSONRPCFileTool(t *testing.T) {
	t.Setenv("BUILDTOOLS_VERIFY_FIXTURE", "legacy-rpc")
	var output bytes.Buffer
	if err := verifyFrontend(context.Background(), verifierDistribution(t, true), &output); err != nil {
		t.Fatal(err)
	}
}

func TestFileToolReturnedMarker(t *testing.T) {
	const marker = "bundled runtime file access"
	if err := fileToolReturnedMarker(`{"ok":true,"data":{"content":"1: bundled runtime file access"}}`, marker); err != nil {
		t.Fatal(err)
	}
	if err := fileToolReturnedMarker(`{"result":{"success":true,"data":{"content":"bundled runtime file access"}}}`, marker); err != nil {
		t.Fatal(err)
	}
	for _, payload := range []string{
		`{"ok":false,"error":"denied"}`,
		`{"ok":true,"data":{"content":"wrong file"}}`,
		`{"result":{"success":false,"data":{"content":"bundled runtime file access"}}}`,
		`{"success":true}`,
		`not json`,
	} {
		if err := fileToolReturnedMarker(payload, marker); err == nil {
			t.Fatalf("accepted failing payload %s", payload)
		}
	}
}

func TestVerifyActualRelease(t *testing.T) {
	root := os.Getenv("ARIA_RELEASE_DIR")
	if root == "" {
		t.Skip("set ARIA_RELEASE_DIR to exercise a frozen distribution")
	}
	if err := verifyFrontend(context.Background(), root, io.Discard); err != nil {
		t.Fatal(err)
	}
}
