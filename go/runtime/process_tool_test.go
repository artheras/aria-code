package main

import (
	"context"
	"runtime"
	"strings"
	"testing"
	"time"
)

func TestProcessManagerLifecycle(t *testing.T) {
	ws := t.TempDir()
	sc, err := newScope(ws, []string{ws}, []string{ws}, false)
	if err != nil {
		t.Fatal(err)
	}
	mgr := &processManager{procs: map[string]*bgProcess{}}
	cmd := "cat"
	if runtime.GOOS == "windows" {
		cmd = `powershell -NoProfile -Command "while ($null -ne ($l = [Console]::In.ReadLine())) { [Console]::Out.WriteLine($l); [Console]::Out.Flush() }"`
	}
	res, _, appErr := executeProcessTool(context.Background(), mgr, sc, config{}, map[string]any{
		"action":  "start",
		"command": cmd,
	}, nil)
	if appErr != nil || !res.Success {
		t.Fatalf("start failed: %+v %v", res, appErr)
	}
	id, _ := res.Data["id"].(string)
	if id == "" {
		t.Fatal("missing process id")
	}
	t.Cleanup(func() { _, _ = mgr.stop(id) })

	listRes, _, _ := executeProcessTool(context.Background(), mgr, sc, config{}, map[string]any{"action": "list"}, nil)
	if !listRes.Success {
		t.Fatal(listRes)
	}

	writeRes, _, _ := executeProcessTool(context.Background(), mgr, sc, config{}, map[string]any{
		"action": "write",
		"id":     id,
		"input":  "hello-bg\n",
	}, nil)
	if !writeRes.Success {
		t.Fatalf("write failed: %+v", writeRes)
	}

	deadline := time.Now().Add(10 * time.Second)
	seen := false
	for time.Now().Before(deadline) {
		readRes, _, _ := executeProcessTool(context.Background(), mgr, sc, config{}, map[string]any{
			"action": "read",
			"id":     id,
		}, nil)
		if out, _ := readRes.Data["output"].(string); strings.Contains(out, "hello-bg") {
			seen = true
			break
		}
		time.Sleep(50 * time.Millisecond)
	}
	if !seen {
		t.Fatal("did not observe echoed output from background process")
	}

	stopRes, _, _ := executeProcessTool(context.Background(), mgr, sc, config{}, map[string]any{
		"action": "stop",
		"id":     id,
	}, nil)
	if !stopRes.Success {
		t.Fatalf("stop failed: %+v", stopRes)
	}
}
