package main

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"time"
)

type subagentDepthCtxKey struct{}

const maxSubagentDepth = 1

var subagentCancels sync.Map

func subagentDepth(ctx context.Context) int {
	if v, ok := ctx.Value(subagentDepthCtxKey{}).(int); ok {
		return v
	}
	return 0
}

func cancelSubagent(id string) bool {
	value, ok := subagentCancels.Load(strings.TrimSpace(id))
	if !ok {
		return false
	}
	value.(context.CancelFunc)()
	return true
}

func spawnSubagentTool(ctx context.Context, p modelProvider, router *roleRouter, s *scope, c config, params map[string]any, hooks agentHooks) toolResult {
	task := strings.TrimSpace(str(params, "task", ""))
	if task == "" {
		return failed(errors.New("task is required"))
	}
	roleName := strings.ToLower(strings.TrimSpace(str(params, "role", "researcher")))
	if roleName == "" {
		roleName = "researcher"
	}
	role, ok := subagentRole(roleName)
	if !ok {
		return failed(errors.New("role must be researcher, reviewer, or implementer"))
	}
	if subagentDepth(ctx) >= maxSubagentDepth {
		return failed(errors.New("subagent recursion limit reached; perform remaining inspection directly"))
	}
	if p == nil {
		return failed(errors.New("model provider is required for subagent"))
	}
	if ctx.Err() != nil {
		return failed(ctx.Err())
	}
	readOnlyParent := (s != nil && s.readOnly) || c.text("permission_mode", "workspace-write") == "read-only"
	if role == RoleCoder && readOnlyParent {
		return failed(errors.New("implementer is unavailable in a read-only session; edit in the parent turn or switch to reviewer"))
	}

	full, err := newID()
	if err != nil {
		return failed(err)
	}
	taskID := full[:8]
	subCtx, cancel := context.WithCancel(ctx)
	defer cancel()
	subagentCancels.Store(taskID, cancel)
	defer subagentCancels.Delete(taskID)
	progress := subagentProgress(string(role), taskID, hooks.emit)
	progress("turn.status", map[string]any{"state": "started", "message": "started"})

	if role == RoleReviewer {
		result := reviewSubagent(subCtx, p, router, s, c, params, taskID, hooks.loadTask)
		state := "completed"
		if !result.Success {
			state = "failed"
		}
		progress("turn.status", map[string]any{"state": state, "message": state})
		return result
	}

	subProvider := p
	if router != nil {
		if rp := router.ProviderForRole(role); rp != nil {
			subProvider = rp
		}
	}
	workspace := ""
	if s != nil {
		workspace = s.workspace
	}
	subScope := &scope{}
	if s != nil {
		*subScope = *s
	}
	subScope.readOnly = role != RoleCoder

	var isolated *agentWorktree
	if role == RoleCoder {
		created, err := createAgentWorktree(subCtx, workspace, taskID)
		if err != nil {
			progress("turn.status", map[string]any{"state": "failed", "message": "failed"})
			return failed(err)
		}
		isolated = created
		scoped, err := newScope(created.workspace, nil, nil, false)
		if err != nil {
			removeAgentWorktree(subCtx, created)
			progress("turn.status", map[string]any{"state": "failed", "message": "failed"})
			return failed(err)
		}
		subScope = scoped
	}

	subCfg := config{}
	for k, v := range c {
		subCfg[k] = v
	}
	maxRounds := 10
	roundCap := 12
	if role == RoleCoder {
		roundCap = 20
	}
	if n, ok := pyInt(params["max_rounds"]); ok && n > 0 && n <= roundCap {
		maxRounds = n
	}
	subCfg["max_tool_rounds"] = maxRounds
	subCfg["auto_compact_context"] = true
	subCfg["review_gate"] = false

	subHooks := agentHooks{
		emit: progress,
		approve: func(_ context.Context, name string, params map[string]any, change fileChange) (bool, string, error) {
			if role != RoleCoder {
				return true, "read-only subagent", nil
			}
			if name == "run_command" {
				if implementerCommandAllowed(str(params, "command", "")) {
					return true, "worktree check", nil
				}
				return false, "implementer only runs test, lint, vet, or build checks", nil
			}
			if change.path != "" && isolated != nil {
				if _, inside := within(change.path, isolated.path); !inside {
					return false, "implementer can only edit its worktree", nil
				}
			}
			return true, "isolated worktree", nil
		},
		evidence: newTurnEvidence(subScope.workspace),
	}
	prompt := subagentPrompt(role, task, isolated, taskID)
	_, answer, err := nativeTurn(context.WithValue(subCtx, subagentDepthCtxKey{}, subagentDepth(ctx)+1), subProvider, subScope, subCfg, nil, prompt, subHooks)
	result := toolResult{Success: err == nil, Data: map[string]any{"report": answer, "role": string(role), "task_id": taskID}}
	if err != nil {
		result.Error = err.Error()
	}
	if isolated != nil {
		status, patch := worktreePatch(subCtx, isolated.path)
		result.Data["branch"] = isolated.branch
		result.Data["status"] = status
		if strings.TrimSpace(status) == "" && err == nil {
			removeAgentWorktree(subCtx, isolated)
			result.Data["worktree_kept"] = false
		} else {
			result.Data["worktree_kept"] = true
			result.Data["worktree"] = isolated.path
			result.Data["diff"] = capText(patch, 12000)
			record := taskRecord{ID: taskID, Goal: task, Path: isolated.path, Branch: isolated.branch, Repo: isolated.repo, Created: time.Now().UTC().Format(time.RFC3339), Answer: capText(answer, 4000)}
			if hooks.saveTask != nil {
				if saveErr := hooks.saveTask(record); saveErr != nil {
					result.Data["task_error"] = saveErr.Error()
				} else {
					result.Data["apply"] = "/task apply " + taskID
					result.Data["discard"] = "/task discard " + taskID
				}
			}
			if err == nil {
				attachWorktreeReview(subCtx, router, subProvider, c, isolated.path, &result)
			}
		}
	}
	state := "completed"
	if err != nil {
		state = "failed"
	}
	progress("turn.status", map[string]any{"state": state, "message": state})
	return result
}

func subagentProgress(role, taskID string, parent func(string, map[string]any)) func(string, map[string]any) {
	return func(event string, data map[string]any) {
		if parent == nil {
			return
		}
		switch event {
		case "tool.started":
			params, _ := data["params"].(map[string]any)
			if params == nil {
				params = map[string]any{}
			}
			parent("tool.started", map[string]any{"tool": role + ":" + str(data, "tool", "tool"), "params": params})
		case "tool.completed":
			ok, _ := data["success"].(bool)
			parent("tool.completed", map[string]any{"tool": role + ":" + str(data, "tool", "tool"), "success": ok})
		case "turn.status":
			parent("turn.status", map[string]any{
				"state":   "subagent",
				"message": "task " + taskID + " " + role + " " + str(data, "message", str(data, "state", "")),
				"task_id": taskID,
			})
		}
	}
}

func reviewSubagent(ctx context.Context, p modelProvider, router *roleRouter, s *scope, c config, params map[string]any, taskID string, load func(string) (taskRecord, bool)) toolResult {
	root, err := resolveReviewRoot(s, strings.TrimSpace(str(params, "target", "")), load)
	if err != nil {
		return failed(err)
	}
	provider := p
	if router != nil {
		if rp := router.ProviderForRole(RoleReviewer); rp != nil {
			provider = rp
		}
	}
	reviewed, err := reviewWorkspace(ctx, provider, c, root)
	if err != nil {
		return toolResult{Error: err.Error(), Data: map[string]any{"role": string(RoleReviewer), "task_id": taskID}}
	}
	return toolResult{Success: true, Data: map[string]any{
		"role": string(RoleReviewer), "task_id": taskID, "report": reviewed.report,
		"review": reviewed.raw, "target": root,
	}}
}

func resolveReviewRoot(s *scope, target string, load func(string) (taskRecord, bool)) (string, error) {
	if target == "" {
		if s == nil || s.workspace == "" {
			return "", errors.New("reviewer needs a workspace")
		}
		return s.workspace, nil
	}
	if load != nil {
		if rec, ok := load(target); ok && rec.Path != "" {
			if info, err := os.Stat(rec.Path); err == nil && info.IsDir() {
				return rec.Path, nil
			}
		}
	}
	if info, err := os.Stat(target); err == nil && info.IsDir() {
		if s == nil {
			return target, nil
		}
		if _, ok := within(target, s.workspace); ok || target == s.workspace {
			return target, nil
		}
	}
	if s != nil && !filepath.IsAbs(target) {
		candidate := filepath.Join(s.workspace, target)
		if info, err := os.Stat(candidate); err == nil && info.IsDir() {
			return candidate, nil
		}
	}
	return "", errors.New("review target must be a directory inside the workspace or the current workspace")
}

type reviewBundle struct {
	report string
	raw    map[string]any
}

func reviewWorkspace(ctx context.Context, provider modelProvider, c config, root string) (reviewBundle, error) {
	in, err := collectReview(ctx, root, reviewTarget{kind: "uncommitted"}, reviewMaxChars)
	if err != nil {
		return reviewBundle{}, err
	}
	reviewed, err := runCodeReview(ctx, provider, in, c.text("ui_lang", "en"))
	if err != nil {
		return reviewBundle{}, err
	}
	lang := c.text("ui_lang", "en")
	return reviewBundle{report: renderCodeReview(reviewed, lang), raw: reviewed.asDict()}, nil
}

func attachWorktreeReview(ctx context.Context, router *roleRouter, fallback modelProvider, c config, root string, result *toolResult) {
	provider := fallback
	if router != nil {
		if rp := router.ProviderForRole(RoleReviewer); rp != nil {
			provider = rp
		}
	}
	reviewed, err := reviewWorkspace(ctx, provider, c, root)
	if err != nil {
		result.Data["review_error"] = err.Error()
		return
	}
	result.Data["review"] = reviewed.raw
	result.Data["review_text"] = reviewed.report
}

func subagentRole(name string) (AgentRole, bool) {
	switch name {
	case "researcher", "research":
		return RoleResearch, true
	case "reviewer", "review":
		return RoleReviewer, true
	case "implementer", "coder":
		return RoleCoder, true
	default:
		return "", false
	}
}

func subagentPrompt(role AgentRole, task string, isolated *agentWorktree, taskID string) string {
	switch role {
	case RoleCoder:
		where := "an isolated git worktree"
		path := ""
		if isolated != nil {
			where = "an isolated git worktree on branch " + isolated.branch
			path = isolated.path
		}
		return "You are an implementer working in " + where + " of this project. Task " + taskID + ". WORKTREE=" + path + "\nChange only this checkout. You may run test, lint, vet, or build checks; other commands are declined. Report the files you changed. The user applies the result with /task apply " + taskID + " and can discard it with /task discard " + taskID + ".\n\n" + task
	default:
		return "You are a read-only research subagent with a fresh context. Investigate the task thoroughly using read, search, symbol, and diagnostic tools and return a concise, factual report with exact file paths and line numbers:\n\n" + task
	}
}

func implementerCommandAllowed(command string) bool {
	raw := strings.TrimSpace(command)
	if raw == "" || strings.ContainsAny(raw, "\n;&|`$><") {
		return false
	}
	fields := strings.Fields(raw)
	if len(fields) == 0 {
		return false
	}
	switch fields[0] {
	case "go":
		return len(fields) > 1 && (fields[1] == "test" || fields[1] == "vet" || fields[1] == "fmt" || fields[1] == "build")
	case "cargo":
		return len(fields) > 1 && (fields[1] == "test" || fields[1] == "check" || fields[1] == "clippy" || fields[1] == "fmt")
	case "pytest", "ruff", "pyright", "staticcheck":
		return true
	case "python", "python3":
		return len(fields) > 2 && fields[1] == "-m" && (fields[2] == "pytest" || fields[2] == "py_compile" || fields[2] == "ruff" || fields[2] == "pyright")
	case "npm", "pnpm", "yarn":
		return len(fields) > 1 && (fields[1] == "test" || fields[1] == "run")
	case "npx":
		return len(fields) > 1 && (fields[1] == "tsc" || strings.HasPrefix(fields[1], "--"))
	case "git":
		return len(fields) > 1 && (fields[1] == "diff" || fields[1] == "status" || fields[1] == "log")
	default:
		return false
	}
}

type agentWorktree struct {
	repo, path, workspace, branch string
}

func createAgentWorktree(ctx context.Context, workspace, id string) (*agentWorktree, error) {
	if strings.TrimSpace(workspace) == "" {
		return nil, errors.New("implementer needs a workspace")
	}
	repo, err := git(ctx, workspace, nil, 5*time.Second, "rev-parse", "--show-toplevel")
	if err != nil || strings.TrimSpace(repo) == "" {
		return nil, errors.New("implementer needs a git repository so the change stays in its own worktree")
	}
	root, err := stateRoot()
	if err != nil {
		root = os.TempDir()
	}
	path := filepath.Join(root, "worktrees", "sub-"+id)
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		return nil, err
	}
	branch := "aria/sub-" + id
	if _, err := git(ctx, repo, nil, 60*time.Second, "worktree", "add", "-q", "-b", branch, path, "HEAD"); err != nil {
		return nil, errors.New("could not create the implementer worktree: " + err.Error())
	}
	checkout := path
	if rel, ok := within(workspace, repo); ok && rel != "." {
		checkout = filepath.Join(path, rel)
	}
	return &agentWorktree{repo: repo, path: path, workspace: checkout, branch: branch}, nil
}

func removeAgentWorktree(ctx context.Context, tree *agentWorktree) {
	if tree == nil {
		return
	}
	_, _ = git(ctx, tree.repo, nil, 60*time.Second, "worktree", "remove", "--force", tree.path)
	_, _ = git(ctx, tree.repo, nil, 30*time.Second, "branch", "-D", tree.branch)
}

func worktreePatch(ctx context.Context, path string) (status, patch string) {
	status, _ = git(ctx, path, nil, 15*time.Second, "status", "--porcelain")
	tracked, _ := git(ctx, path, nil, 20*time.Second, "diff", "--no-ext-diff", "HEAD")
	extra := untrackedAsDiff(ctx, path)
	patch = tracked
	if extra != "" {
		if patch != "" && !strings.HasSuffix(patch, "\n") {
			patch += "\n"
		}
		patch += extra
	}
	return status, patch
}
