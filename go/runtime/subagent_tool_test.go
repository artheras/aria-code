package main

import (
	"context"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"

	"google.golang.org/genai"
)

type stubSubagentProvider struct {
	reply string
}

func (s *stubSubagentProvider) Generate(_ context.Context, _ []*genai.Content, _ string, _ []*genai.Tool, onDelta func(string)) (*genai.Content, error) {
	if onDelta != nil {
		onDelta(s.reply)
	}
	return genai.NewContentFromText(s.reply, genai.RoleModel), nil
}

func TestSpawnSubagentToolDepthGuardAndSuccess(t *testing.T) {
	p := &stubSubagentProvider{reply: "Found symbol Foo in bar.go:12"}
	sc := &scope{workspace: t.TempDir()}
	cfg := config{}

	res := spawnSubagentTool(context.Background(), p, nil, sc, cfg, map[string]any{
		"task": "Locate Foo symbol",
	}, agentHooks{})
	if !res.Success {
		t.Fatalf("expected spawnSubagentTool to succeed, got error: %s", res.Error)
	}
	if report, _ := res.Data["report"].(string); !strings.Contains(report, "bar.go:12") {
		t.Fatalf("expected report to contain bar.go:12, got %q", report)
	}

	// Recursion guard
	deepCtx := context.WithValue(context.Background(), subagentDepthCtxKey{}, maxSubagentDepth)
	blocked := spawnSubagentTool(deepCtx, p, nil, sc, cfg, map[string]any{
		"task": "Nested search",
	}, agentHooks{})
	if blocked.Success {
		t.Fatal("expected nested spawnSubagentTool to be blocked by recursion guard")
	}
}

func TestSpawnSubagentRejectsUnknownRoleAndReadOnlyImplementer(t *testing.T) {
	p := &stubSubagentProvider{reply: "done"}
	sc := &scope{workspace: t.TempDir(), readOnly: true}
	unknown := spawnSubagentTool(context.Background(), p, nil, sc, config{}, map[string]any{"task": "look", "role": "publisher"}, agentHooks{})
	if unknown.Success || !strings.Contains(unknown.Error, "role") {
		t.Fatal(unknown)
	}
	denied := spawnSubagentTool(context.Background(), p, nil, sc, config{}, map[string]any{"task": "change it", "role": "implementer"}, agentHooks{})
	if denied.Success || !strings.Contains(denied.Error, "read-only") {
		t.Fatal(denied)
	}
	cancelled, cancel := context.WithCancel(context.Background())
	cancel()
	stopped := spawnSubagentTool(cancelled, p, nil, &scope{workspace: t.TempDir()}, config{}, map[string]any{"task": "look"}, agentHooks{})
	if stopped.Success {
		t.Fatal("cancelled context should not run a subagent")
	}
}

func TestSpawnSubagentReviewerReportsRoleAndImplementerUsesWorktree(t *testing.T) {
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git is not installed")
	}
	p := &stubSubagentProvider{reply: "Reviewed auth.go: no blocking findings."}
	root := t.TempDir()
	if err := os.WriteFile(filepath.Join(root, "auth.go"), []byte("package auth\nfunc Login() {}\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	gitInit(t, root)
	t.Setenv("ARIA_HOME", t.TempDir())
	events := []string{}
	review := spawnSubagentTool(context.Background(), p, nil, &scope{workspace: root}, config{}, map[string]any{
		"task": "Review the login change", "role": "reviewer",
	}, agentHooks{emit: func(event string, data map[string]any) {
		events = append(events, event+":"+str(data, "message", ""))
	}})
	if !review.Success || review.Data["role"] != string(RoleReviewer) {
		t.Fatal(review)
	}
	if review.Data["review"] == nil {
		t.Fatal("reviewer did not return the structured review", review.Data)
	}
	if !strings.Contains(strings.Join(events, " "), "turn.status:task ") || !strings.Contains(strings.Join(events, " "), "started") {
		t.Fatal(events)
	}

	p.reply = "Changed nothing."
	impl := spawnSubagentTool(context.Background(), p, nil, &scope{workspace: root}, config{}, map[string]any{
		"task": "Leave the tree unchanged", "role": "implementer",
	}, agentHooks{})
	if !impl.Success || impl.Data["role"] != string(RoleCoder) || impl.Data["worktree_kept"] != false {
		t.Fatal(impl)
	}
}

func TestImplementerKeepsUntrackedDiffAndReviewerReadsTheTask(t *testing.T) {
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git is not installed")
	}
	home := t.TempDir()
	t.Setenv("ARIA_HOME", home)
	root := t.TempDir()
	if err := os.WriteFile(filepath.Join(root, "auth.go"), []byte("package auth\nfunc Login() {}\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	gitInit(t, root)
	tasks := filepath.Join(t.TempDir(), "tasks.json")
	var saved taskRecord
	hooks := agentHooks{
		saveTask: func(task taskRecord) error {
			saved = task
			return rememberTask(tasks, task)
		},
		loadTask: func(id string) (taskRecord, bool) {
			if saved.ID != "" && strings.HasPrefix(saved.ID, id) {
				return saved, true
			}
			return taskRecord{}, false
		},
	}
	writer := &workspaceWriter{reply: "Added new.go."}
	impl := spawnSubagentTool(context.Background(), writer, nil, &scope{workspace: root}, config{}, map[string]any{
		"task": "Add a file", "role": "implementer",
	}, hooks)
	if !impl.Success || impl.Data["worktree_kept"] != true {
		t.Fatal(impl)
	}
	diff, _ := impl.Data["diff"].(string)
	if !strings.Contains(diff, "new.go") || !strings.Contains(diff, "package created") {
		t.Fatal(diff)
	}
	if impl.Data["apply"] == nil || impl.Data["review"] == nil {
		t.Fatal(impl.Data)
	}
	body, err := os.ReadFile(tasks)
	if err != nil || !strings.Contains(string(body), saved.ID) {
		t.Fatal(err, string(body))
	}
	review := spawnSubagentTool(context.Background(), writer, nil, &scope{workspace: root}, config{}, map[string]any{
		"task": "Review the implementer change", "role": "reviewer", "target": saved.ID,
	}, hooks)
	if !review.Success || review.Data["target"] != saved.Path {
		t.Fatal(review)
	}
	removeAgentWorktree(context.Background(), &agentWorktree{repo: saved.Repo, path: saved.Path, branch: saved.Branch})
}

type workspaceWriter struct{ reply string }

func (w *workspaceWriter) Generate(_ context.Context, history []*genai.Content, _ string, _ []*genai.Tool, onDelta func(string)) (*genai.Content, error) {
	for _, content := range history {
		if content == nil {
			continue
		}
		for _, part := range content.Parts {
			if part == nil || !strings.Contains(part.Text, "WORKTREE=") {
				continue
			}
			_, path, _ := strings.Cut(part.Text, "WORKTREE=")
			path = strings.TrimSpace(strings.SplitN(path, "\n", 2)[0])
			if path != "" {
				if err := os.WriteFile(filepath.Join(path, "new.go"), []byte("package created\n"), 0o644); err != nil {
					return nil, err
				}
			}
		}
	}
	if onDelta != nil {
		onDelta(w.reply)
	}
	return genai.NewContentFromText(w.reply, genai.RoleModel), nil
}

func TestImplementerCommandAllowlist(t *testing.T) {
	if !implementerCommandAllowed("go test ./...") || !implementerCommandAllowed("git diff") {
		t.Fatal("checks should be allowed")
	}
	if implementerCommandAllowed("git push") || implementerCommandAllowed("go test && rm -rf /") || implementerCommandAllowed("curl https://example.com") {
		t.Fatal("unrelated commands should be declined")
	}
}

func gitInit(t *testing.T, dir string) {
	t.Helper()
	for _, args := range [][]string{
		{"init"},
		{"add", "."},
		{"-c", "user.email=aria@example.com", "-c", "user.name=Aria", "commit", "-m", "init"},
	} {
		cmd := exec.Command("git", args...)
		cmd.Dir = dir
		if out, err := cmd.CombinedOutput(); err != nil {
			t.Fatalf("git %s: %v\n%s", strings.Join(args, " "), err, out)
		}
	}
}
