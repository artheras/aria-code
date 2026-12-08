package main

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"io"
	"os/exec"
	"sort"
	"strings"
	"sync"
	"time"
)

const maxBgOutputBytes = 256 << 10

type boundedRingWriter struct {
	mu  sync.Mutex
	buf bytes.Buffer
}

func (w *boundedRingWriter) Write(p []byte) (int, error) {
	w.mu.Lock()
	defer w.mu.Unlock()
	if w.buf.Len()+len(p) > maxBgOutputBytes {
		excess := w.buf.Len() + len(p) - maxBgOutputBytes
		if excess >= w.buf.Len() {
			w.buf.Reset()
		} else {
			keep := append([]byte(nil), w.buf.Bytes()[excess:]...)
			w.buf.Reset()
			w.buf.Write(keep)
		}
	}
	if len(p) > maxBgOutputBytes {
		p = p[len(p)-maxBgOutputBytes:]
	}
	return w.buf.Write(p)
}

func (w *boundedRingWriter) String() string {
	w.mu.Lock()
	defer w.mu.Unlock()
	return w.buf.String()
}

type bgProcess struct {
	id       string
	command  string
	cwd      string
	cmd      *exec.Cmd
	cancel   context.CancelFunc
	stdin    io.WriteCloser
	output   *boundedRingWriter
	done     chan struct{}
	mu       sync.Mutex
	running  bool
	exitCode int
}

type processManager struct {
	mu     sync.Mutex
	procs  map[string]*bgProcess
	nextID int
}

var defaultProcessManager = &processManager{procs: map[string]*bgProcess{}}

func (m *processManager) start(spec commandSpec) (map[string]any, error) {
	ctx, cancel := context.WithCancel(context.Background())
	cmd := sandboxedShellCommand(ctx, spec)
	cmd.Dir = spec.cwd
	configureCommandTree(cmd)
	stdin, err := cmd.StdinPipe()
	if err != nil {
		cancel()
		return nil, err
	}
	out := &boundedRingWriter{}
	cmd.Stdout = out
	cmd.Stderr = out
	if err := cmd.Start(); err != nil {
		cancel()
		return nil, err
	}

	m.mu.Lock()
	m.nextID++
	id := fmt.Sprintf("proc-%d", m.nextID)
	proc := &bgProcess{
		id:      id,
		command: spec.command,
		cwd:     spec.cwd,
		cmd:     cmd,
		cancel:  cancel,
		stdin:   stdin,
		output:  out,
		done:    make(chan struct{}),
		running: true,
	}
	m.procs[id] = proc
	m.mu.Unlock()

	go func() {
		waitErr := cmd.Wait()
		code := 0
		if waitErr != nil {
			var ee *exec.ExitError
			if errors.As(waitErr, &ee) {
				code = ee.ExitCode()
			} else {
				code = -1
			}
		}
		proc.mu.Lock()
		proc.running = false
		proc.exitCode = code
		proc.mu.Unlock()
		close(proc.done)
	}()

	return map[string]any{
		"id":      id,
		"command": spec.command,
		"cwd":     spec.cwd,
		"running": true,
	}, nil
}

func (m *processManager) list() []map[string]any {
	m.mu.Lock()
	ids := make([]string, 0, len(m.procs))
	for id := range m.procs {
		ids = append(ids, id)
	}
	sort.Strings(ids)
	out := make([]map[string]any, 0, len(ids))
	for _, id := range ids {
		p := m.procs[id]
		p.mu.Lock()
		out = append(out, map[string]any{
			"id":        p.id,
			"command":   p.command,
			"cwd":       p.cwd,
			"running":   p.running,
			"exit_code": p.exitCode,
		})
		p.mu.Unlock()
	}
	m.mu.Unlock()
	return out
}

func (m *processManager) get(id string) (*bgProcess, error) {
	id = strings.TrimSpace(id)
	if id == "" {
		return nil, errors.New("process id is required")
	}
	m.mu.Lock()
	p, ok := m.procs[id]
	m.mu.Unlock()
	if !ok {
		return nil, fmt.Errorf("unknown process id: %s", id)
	}
	return p, nil
}

func (m *processManager) readOutput(id string) (map[string]any, error) {
	p, err := m.get(id)
	if err != nil {
		return nil, err
	}
	p.mu.Lock()
	running := p.running
	code := p.exitCode
	p.mu.Unlock()
	return map[string]any{
		"id":        p.id,
		"running":   running,
		"exit_code": code,
		"output":    capText(p.output.String(), 30_000),
	}, nil
}

func (m *processManager) writeInput(id, input string) (map[string]any, error) {
	p, err := m.get(id)
	if err != nil {
		return nil, err
	}
	p.mu.Lock()
	running := p.running
	p.mu.Unlock()
	if !running {
		return nil, fmt.Errorf("process %s is no longer running", id)
	}
	if _, err := io.WriteString(p.stdin, input); err != nil {
		return nil, err
	}
	return map[string]any{"id": p.id, "written": true}, nil
}

func (m *processManager) stop(id string) (map[string]any, error) {
	p, err := m.get(id)
	if err != nil {
		return nil, err
	}
	p.cancel()
	stopCommandTree(p.cmd)
	select {
	case <-p.done:
	case <-time.After(2 * time.Second):
	}
	p.mu.Lock()
	code := p.exitCode
	p.mu.Unlock()
	return map[string]any{"id": p.id, "stopped": true, "exit_code": code}, nil
}

func executeProcessTool(ctx context.Context, m *processManager, s *scope, c config, params map[string]any, approve func(context.Context, string, map[string]any, fileChange) (bool, string, error)) (toolResult, string, error) {
	action := strings.ToLower(strings.TrimSpace(str(params, "action", "")))
	switch action {
	case "list":
		return toolResult{Success: true, Data: map[string]any{"processes": m.list()}}, "", nil
	case "read":
		data, err := m.readOutput(str(params, "id", ""))
		if err != nil {
			return failed(err), "", nil
		}
		return toolResult{Success: true, Data: data}, "", nil
	case "start":
		cmdParams := map[string]any{"command": str(params, "command", "")}
		if cwd := str(params, "cwd", ""); cwd != "" {
			cmdParams["cwd"] = cwd
		}
		spec, err := commandPlan(s, c, cmdParams)
		if err != nil {
			return failed(err), "", nil
		}
		if approve != nil {
			allowed, reason, appErr := approve(ctx, "process", params, fileChange{})
			if appErr != nil {
				return toolResult{}, "", appErr
			}
			if !allowed {
				return failed(fmt.Errorf("user declined: %s", reason)), "", nil
			}
			data, err := m.start(spec)
			if err != nil {
				return failed(err), reason, nil
			}
			return toolResult{Success: true, Data: data}, reason, nil
		}
		data, err := m.start(spec)
		if err != nil {
			return failed(err), "", nil
		}
		return toolResult{Success: true, Data: data}, "", nil
	case "write":
		if approve != nil {
			allowed, reason, appErr := approve(ctx, "process", params, fileChange{})
			if appErr != nil {
				return toolResult{}, "", appErr
			}
			if !allowed {
				return failed(fmt.Errorf("user declined: %s", reason)), "", nil
			}
			data, err := m.writeInput(str(params, "id", ""), str(params, "input", ""))
			if err != nil {
				return failed(err), reason, nil
			}
			return toolResult{Success: true, Data: data}, reason, nil
		}
		data, err := m.writeInput(str(params, "id", ""), str(params, "input", ""))
		if err != nil {
			return failed(err), "", nil
		}
		return toolResult{Success: true, Data: data}, "", nil
	case "stop":
		if approve != nil {
			allowed, reason, appErr := approve(ctx, "process", params, fileChange{})
			if appErr != nil {
				return toolResult{}, "", appErr
			}
			if !allowed {
				return failed(fmt.Errorf("user declined: %s", reason)), "", nil
			}
			data, err := m.stop(str(params, "id", ""))
			if err != nil {
				return failed(err), reason, nil
			}
			return toolResult{Success: true, Data: data}, reason, nil
		}
		data, err := m.stop(str(params, "id", ""))
		if err != nil {
			return failed(err), "", nil
		}
		return toolResult{Success: true, Data: data}, "", nil
	default:
		return failed(fmt.Errorf("unknown process action: %s", action)), "", nil
	}
}
