package main

// The acceptance gate — a port of src/aria_code/runtime/acceptance.py, with
// the verification planner (workspace/verify.py) and the declared commands
// (config acceptance_commands, .ariarc acceptance.default). The gate arms
// when a turn writes a file and fires when the model says it is done: it runs
// the checks, and a red result goes back to the model with the failing
// output instead of ending the turn. It is bounded by acceptance_max_attempts
// and runs commands through the same command policy as run_command.
//
// A red check is rerun on the code before the change (baseline.go) so a
// pre-existing failure is not sent back to be repaired. Domain-pack commands
// are not ported yet.
// tests/test_native_go_acceptance.py compares the rest with Python.

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"strings"
	"time"
)

func callVerifyAnalyze(payload map[string]any, out any) bool {
	bin := findGraphNativeBinary()
	if bin == "" {
		return false
	}
	raw, err := json.Marshal(payload)
	if err != nil {
		return false
	}
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	cmd := exec.CommandContext(ctx, bin, "verify-analyze")
	cmd.Stdin = bytes.NewReader(raw)
	resp, err := cmd.Output()
	if err != nil {
		return false
	}
	return json.Unmarshal(resp, out) == nil
}

func unavailableReason(exitCode int, output, errorText string) string {
	var res struct {
		Reason string `json:"reason"`
	}
	if callVerifyAnalyze(map[string]any{
		"op":        "unavailable",
		"exit_code": exitCode,
		"output":    output,
		"error":     errorText,
	}, &res) {
		return res.Reason
	}
	return ""
}

func trimOutput(text string) string {
	var res struct {
		Text string `json:"text"`
	}
	if callVerifyAnalyze(map[string]any{"op": "trim", "text": text}, &res) {
		return res.Text
	}
	return strings.TrimSpace(text)
}

func failureAnchors(text string) []string {
	var res struct {
		Anchors []string `json:"anchors"`
	}
	if callVerifyAnalyze(map[string]any{"op": "anchors", "text": text}, &res) {
		return res.Anchors
	}
	return nil
}

type checkResult struct {
	Command  string
	ExitCode int
	Passed   bool
	Output   string
	Duration float64
	Error    string
	// From the test baseline when the check failed: whether every failure
	// was already there before the change, and which test ids are which.
	Preexisting  bool
	NewFailures  []string
	OldFailures  []string
	BaselineNote string
	// Non-empty when the tool needed to run this check is missing. Not a red
	// check: nothing was verified, and asking the model to fix it only makes
	// it install things.
	Unavailable string
}

func (c checkResult) anchors() []string {
	if c.Passed {
		return nil
	}
	return failureAnchors(c.Output)
}

func (c checkResult) summary() map[string]any {
	data := map[string]any{"command": c.Command, "exit_code": c.ExitCode, "passed": c.Passed,
		"duration": float64(int64(c.Duration*1000+0.5)) / 1000, "error": c.Error}
	if c.Unavailable != "" {
		data["not_run"] = c.Unavailable
	}
	if !c.Passed && c.Unavailable == "" && (c.BaselineNote != "" || len(c.NewFailures) > 0 || len(c.OldFailures) > 0) {
		data["preexisting"] = c.Preexisting
		data["new_failures"] = anySlice(orEmpty(c.NewFailures))
		data["old_failures"] = anySlice(orEmpty(c.OldFailures))
		data["baseline"] = c.BaselineNote
	}
	return data
}

type acceptanceReport struct {
	Attempt           int
	Checks            []checkResult
	Reason            string
	Paths             []string
	AttemptsRemaining int
	// current, changed_during_checks, unavailable, or empty when this report
	// was built without a snapshot. Empty stays not_recorded in the summary.
	RevisionStatus string
	RevisionPaths  []revisionEntry
}

func (r acceptanceReport) notRun() []checkResult {
	var out []checkResult
	for _, c := range r.Checks {
		if c.Unavailable != "" {
			out = append(out, c)
		}
	}
	return out
}

// ran is true when at least one check actually executed. A missing tool
// verified nothing.
func (r acceptanceReport) ran() bool {
	for _, c := range r.Checks {
		if c.Unavailable == "" {
			return true
		}
	}
	return false
}

// passed is true only when a check ran and every check that could run passed.
// A snapshot that moved or could not be read is not a pass.
func (r acceptanceReport) passed() bool {
	if r.RevisionStatus == "changed_during_checks" || r.RevisionStatus == "unavailable" || !r.ran() {
		return false
	}
	for _, c := range r.Checks {
		if c.Unavailable == "" && !c.Passed {
			return false
		}
	}
	return true
}

func (r acceptanceReport) failures() []checkResult {
	var out []checkResult
	for _, c := range r.Checks {
		if !c.Passed && c.Unavailable == "" {
			out = append(out, c)
		}
	}
	return out
}

// regressed: a check failed that was not already failing before the change.
// Without a baseline every failure is the change's.
func (r acceptanceReport) regressed() bool {
	for _, c := range r.failures() {
		if !c.Preexisting {
			return true
		}
	}
	return false
}

func (r acceptanceReport) analyzeNative() (headline, repairDirective string, ok bool) {
	checks := make([]any, len(r.Checks))
	for i, c := range r.Checks {
		checks[i] = map[string]any{
			"command":      c.Command,
			"passed":       c.Passed,
			"exit_code":    c.ExitCode,
			"output":       c.Output,
			"error":        c.Error,
			"unavailable":  c.Unavailable,
			"preexisting":  c.Preexisting,
			"new_failures": orEmpty(c.NewFailures),
			"old_failures": orEmpty(c.OldFailures),
		}
	}
	var resp struct {
		Headline        string `json:"headline"`
		RepairDirective string `json:"repair_directive"`
	}
	if !callVerifyAnalyze(map[string]any{
		"op":                 "acceptance-report",
		"revision_status":    r.RevisionStatus,
		"attempts_remaining": r.AttemptsRemaining,
		"checks":             checks,
	}, &resp) {
		return "", "", false
	}
	return resp.Headline, resp.RepairDirective, true
}

func (r acceptanceReport) headline() string {
	if h, _, ok := r.analyzeNative(); ok {
		return h
	}
	return "验收未执行"
}

// repairDirective is what the model is told when the check came back red.
func (r acceptanceReport) repairDirective() string {
	if _, d, ok := r.analyzeNative(); ok {
		return d
	}
	return ""
}

func (r acceptanceReport) summary() map[string]any {
	checks := make([]any, len(r.Checks))
	for i, c := range r.Checks {
		checks[i] = c.summary()
	}
	status := r.RevisionStatus
	if status == "" {
		status = "not_recorded"
	}
	revisions := make([]any, len(r.RevisionPaths))
	for i, entry := range r.RevisionPaths {
		var digest any
		if entry.State == "file" && entry.SHA256 != "" {
			digest = entry.SHA256
		}
		revisions[i] = map[string]any{"path": entry.Path, "state": entry.State, "sha256": digest}
	}
	return map[string]any{"attempt": r.Attempt, "passed": r.passed(), "regressed": r.regressed(), "ran": r.ran(),
		"reason": r.Reason, "paths": anySlice(orEmpty(r.Paths)), "checks": checks,
		"revision_status": status, "revision_paths": revisions}
}

func anySlice(items []string) []any {
	out := make([]any, len(items))
	for i, s := range items {
		out[i] = s
	}
	return out
}

// readRunResult is acceptance._read_run_result: (exit code, output, error),
// never reading an unreadable result as exit 0.
func readRunResult(raw map[string]any) (int, string, string) {
	if len(raw) == 0 {
		return 1, "", "runner returned no result"
	}
	if success, ok := raw["success"].(bool); ok && !success {
		output, reason := "", "command failed"
		if truthy(raw["output"]) {
			output = pyStr(raw["output"])
		}
		if truthy(raw["error"]) {
			reason = pyStr(raw["error"])
		}
		return 1, output, reason
	}
	data := resultData(raw)
	code, found := 0, false
	for _, key := range []string{"exit_code", "returncode", "code", "status"} {
		value, present := data[key]
		if !present {
			continue
		}
		if n, ok := pyIntStrict(value); ok {
			code, found = n, true
			break
		}
	}
	if !found {
		return 1, "", "runner returned no exit status"
	}
	stdout := ""
	if truthy(data["stdout"]) {
		stdout = pyStr(data["stdout"])
	} else if truthy(data["output"]) {
		stdout = pyStr(data["output"])
	}
	stderr := ""
	if truthy(data["stderr"]) {
		stderr = pyStr(data["stderr"])
	}
	var parts []string
	for _, part := range []string{stdout, stderr} {
		if strings.TrimSpace(part) != "" {
			parts = append(parts, part)
		}
	}
	return code, strings.Join(parts, "\n"), ""
}

// pyIntStrict is int() for an exit status: ints, integral floats truncate,
// numeric strings parse; None and the rest fail.
func pyIntStrict(value any) (int, bool) {
	if value == nil {
		return 0, false
	}
	switch value.(type) {
	case []any, map[string]any:
		return 0, false
	}
	return pyInt(value)
}

// ── planning ────────────────────────────────────────────────────────────────

type verificationPlan struct {
	Commands []string `json:"commands"`
	Reason   string   `json:"reason"`
}

var shellUnsafe = regexp.MustCompile(`[^A-Za-z0-9_@%+=:,./-]`)

// shellQuote is shlex.quote.
func shellQuote(s string) string {
	if s == "" {
		return "''"
	}
	if !shellUnsafe.MatchString(s) {
		return s
	}
	return "'" + strings.ReplaceAll(s, "'", `'"'"'`) + "'"
}

func exists(path string) bool {
	_, err := os.Stat(path)
	return err == nil
}

// planVerification is VerificationPlanner.infer.
func planVerification(root string, paths []string) verificationPlan {
	resolved := resolveLoose(expandUser(root))
	bin := findGraphNativeBinary()
	if bin == "" {
		return verificationPlan{Commands: []string{}, Reason: "No focused check inferred"}
	}
	reqBody, err := json.Marshal(map[string]any{"paths": orEmpty(paths)})
	if err != nil {
		return verificationPlan{Commands: []string{}, Reason: "No focused check inferred"}
	}
	ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer cancel()
	cmd := exec.CommandContext(ctx, bin, "-C", resolved, "verify-plan")
	cmd.Stdin = bytes.NewReader(reqBody)
	out, err := cmd.Output()
	if err != nil {
		return verificationPlan{Commands: []string{}, Reason: "No focused check inferred"}
	}
	var plan verificationPlan
	if err := json.Unmarshal(out, &plan); err != nil {
		return verificationPlan{Commands: []string{}, Reason: "No focused check inferred"}
	}
	plan.Commands = orEmpty(plan.Commands)
	if plan.Reason == "" {
		plan.Reason = "No focused check inferred"
	}
	return plan
}

func packageScripts(root string) map[string]any {
	text, err := os.ReadFile(filepath.Join(root, "package.json"))
	if err != nil {
		return nil
	}
	var data map[string]any
	if json.Unmarshal(text, &data) != nil {
		return nil
	}
	scripts, _ := data["scripts"].(map[string]any)
	return scripts
}

// gitChangedFiles is the planner's fallback when no path was recorded.
func gitChangedFiles(root string) []string {
	run := func(args ...string) (string, bool) {
		ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
		defer cancel()
		cmd := exec.CommandContext(ctx, "git", args...)
		cmd.Dir = root
		out, err := cmd.Output()
		return string(out), err == nil
	}
	var files []string
	if out, ok := run("diff", "--name-only", "HEAD"); ok && strings.TrimSpace(out) != "" {
		for _, line := range pySplitLines(out) {
			if strings.TrimSpace(line) != "" {
				files = append(files, strings.TrimSpace(line))
			}
		}
		return files
	}
	if out, ok := run("status", "--short"); ok {
		for _, line := range pySplitLines(out) {
			if strings.TrimSpace(line) != "" && len(line) > 3 {
				files = append(files, strings.TrimSpace(line[3:]))
			}
		}
	}
	return files
}

// ── declared commands ───────────────────────────────────────────────────────

// declaredAcceptanceCommands is what the session or workspace says "green"
// means: acceptance_commands in the config, else .ariarc acceptance.default.
func declaredAcceptanceCommands(cfg config, workspace string) []string {
	if explicit := asSlice(cfg["acceptance_commands"]); len(explicit) > 0 {
		var out []string
		for _, item := range explicit {
			out = append(out, pyStr(item))
		}
		return out
	}
	data := loadAriarc(workspace)
	table, _ := data["acceptance"].(map[string]any)
	switch value := table["default"].(type) {
	case string:
		if text := strings.TrimSpace(value); text != "" {
			return []string{text}
		}
	case []any:
		var out []string
		for _, item := range value {
			if text, ok := item.(string); ok && strings.TrimSpace(text) != "" {
				out = appendNew(out, strings.TrimSpace(text))
			}
		}
		return out
	}
	return nil
}

// loadAriarc is ariarc.AriaRC.load from start: the nearest .ariarc,
// .ariarc.json or .ariarc.jsonc walking up to $HOME, as JSON with comments.
func loadAriarc(start string) map[string]any {
	home, _ := os.UserHomeDir()
	current := resolveLoose(start)
	for {
		for _, name := range []string{".ariarc", ".ariarc.json", ".ariarc.jsonc"} {
			path := filepath.Join(current, name)
			if info, err := os.Stat(path); err == nil && info.Mode().IsRegular() {
				text, err := os.ReadFile(path)
				if err != nil {
					return nil
				}
				var data map[string]any
				if json.Unmarshal([]byte(stripJSONComments(string(text))), &data) != nil {
					return nil
				}
				return data
			}
		}
		parent := filepath.Dir(current)
		if current == home || parent == current {
			return nil
		}
		current = parent
	}
}

// stripJSONComments is ariarc._strip_comments: /* */ blocks, then // to the
// end of the line unless it follows ":" or "https" (a URL).
func stripJSONComments(text string) string {
	var resp struct {
		Text string `json:"text"`
	}
	if callVerifyAnalyze(map[string]any{"op": "strip-json-comments", "text": text}, &resp) {
		return resp.Text
	}
	return text
}

// ── the gate ────────────────────────────────────────────────────────────────

type checkRunner func(ctx context.Context, command string) map[string]any

type acceptanceGate struct {
	root        string
	maxAttempts int
	commands    []string
	attempts    int
	reports     []acceptanceReport
	pending     []string
	allPaths    []string
	// baseline reruns a red check on the code before the change, so a
	// pre-existing failure is not sent back to be repaired; nil when off.
	baseline       *testBaseline
	revisionInputs []string
	revisionBroken bool
}

// newAcceptanceGate is runtime_bridge.build_acceptance_gate: on unless
// acceptance_gate is false or the session is read-only.
func newAcceptanceGate(cfg config, workspace string) *acceptanceGate {
	if !cfg.boolean("acceptance_gate", true) || cfg.text("permission_mode", "workspace-write") == "read-only" {
		return nil
	}
	attempts, ok := pyInt(cfg["acceptance_max_attempts"])
	if !ok || attempts == 0 {
		attempts = 2
	}
	inputs, okInputs := revisionInputList(cfg["acceptance_revision_inputs"])
	return &acceptanceGate{root: workspace, maxAttempts: max(0, attempts), commands: declaredAcceptanceCommands(cfg, workspace),
		revisionInputs: inputs, revisionBroken: !okInputs}
}

func (g *acceptanceGate) record(paths ...string) {
	for _, p := range paths {
		g.pending = appendNew(g.pending, p)
		g.allPaths = appendNew(g.allPaths, p)
	}
}

func (g *acceptanceGate) armed() bool     { return len(g.pending) > 0 }
func (g *acceptanceGate) shouldRun() bool { return g.armed() && g.attempts < g.maxAttempts }

func (g *acceptanceGate) plan(paths []string) ([]string, string) {
	if len(g.commands) > 0 {
		return g.commands, "configured acceptance commands"
	}
	plan := planVerification(g.root, paths)
	return plan.Commands, plan.Reason
}

// run runs the checks once, stopping at the first red: later checks usually
// fail for the same cause and each failing log costs context. It disarms
// first, so a repair that writes a file re-arms it and one that does not
// cannot re-fire the same checks forever.
func (g *acceptanceGate) run(ctx context.Context, runner checkRunner) *acceptanceReport {
	if !g.shouldRun() {
		return nil
	}
	paths := g.pending
	g.pending = nil
	g.attempts++
	commands, reason := g.plan(paths)
	bound := boundRevisionPaths(paths, g.revisionInputs)
	before, beforeOK := g.fingerprint(bound)
	var checks []checkResult
	for _, command := range commands {
		started := time.Now()
		code, output, errText := readRunResult(runner(ctx, command))
		check := checkResult{Command: command, ExitCode: code, Passed: code == 0 && errText == "", Output: output,
			Error: errText, Duration: time.Since(started).Seconds()}
		if !check.Passed {
			check.Unavailable = unavailableReason(code, output, errText)
		}
		checks = append(checks, check)
		// A check that could not run says nothing about the code, so the rest still run.
		if !check.Passed && check.Unavailable == "" {
			break
		}
	}
	if g.baseline != nil {
		for i, check := range checks {
			if check.Passed || check.Unavailable != "" {
				continue
			}
			comparison := compareBaseline(check.Output, true, g.baseline.result(ctx, check.Command))
			checks[i].Preexisting, checks[i].NewFailures = comparison.Preexisting, comparison.NewFailures
			checks[i].OldFailures, checks[i].BaselineNote = comparison.OldFailures, comparison.Note
		}
	}
	after, afterOK := g.fingerprint(bound)
	status := "unavailable"
	var recorded []revisionEntry
	if beforeOK && afterOK {
		recorded = after
		status = "changed_during_checks"
		if sameRevision(before, after) {
			status = "current"
		}
	}
	report := acceptanceReport{Attempt: g.attempts, Checks: checks, Reason: reason, Paths: paths,
		AttemptsRemaining: max(0, g.maxAttempts-g.attempts), RevisionStatus: status, RevisionPaths: recorded}
	g.reports = append(g.reports, report)
	return &report
}

// summary is AcceptanceGate.summary; verified is true, false, or absent when
// nothing ran.
func (g *acceptanceGate) summary() map[string]any {
	reports := make([]any, len(g.reports))
	for i, r := range g.reports {
		reports[i] = r.summary()
	}
	out := map[string]any{"verified": nil, "regressions": nil, "attempts": g.attempts, "paths": anySlice(orEmpty(g.allPaths)),
		"reports": reports, "pending_paths": anySlice(orEmpty(g.pending)), "headline": "",
		"revision_freshness": "not_checked", "revision_scope": "latest_check_paths_and_host_inputs_content_only"}
	if len(g.reports) == 0 {
		return out
	}
	last := g.reports[len(g.reports)-1]
	freshness := last.RevisionStatus
	if freshness == "" {
		freshness = "not_recorded"
	}
	if last.RevisionStatus == "current" {
		names := make([]string, len(last.RevisionPaths))
		for i, entry := range last.RevisionPaths {
			names[i] = entry.Path
		}
		current, ok := g.fingerprint(names)
		switch {
		case !ok:
			freshness = "unavailable"
		case sameRevision(current, last.RevisionPaths):
			freshness = "current"
		default:
			freshness = "stale"
		}
	}
	out["revision_freshness"] = freshness
	if last.ran() {
		// What could run passed, but part of the plan did not run: not verified.
		// A later edit, or a fingerprint that is not current, is not verified either.
		verified := last.passed() && !g.armed()
		if (verified && len(last.notRun()) > 0) || (freshness != "current" && len(last.failures()) == 0) {
			verified = false
			out["verified"] = nil
		} else {
			out["verified"] = verified
		}
		if !last.passed() {
			out["regressions"] = last.regressed()
		}
	}
	out["headline"] = last.headline()
	if g.armed() {
		out["headline"] = "改动后尚未重新验收"
	} else if freshness != "current" && freshness != "not_checked" && len(last.failures()) == 0 {
		out["headline"] = "文件内容变化或指纹不可用，需重新验收"
	}
	return out
}

// acceptanceCommand answers `aria-runtime acceptance` for the parity tests:
// {"plan": {"root", "paths"}}, {"results": [...]}, {"reports": [...]},
// {"texts": [...]} for trimming and anchors, {"ariarc": "<dir>"} and
// {"jsonc": [...]}.
func acceptanceCommand(stdin io.Reader, stdout, stderr io.Writer) int {
	var request struct {
		Plan *struct {
			Root  string   `json:"root"`
			Paths []string `json:"paths"`
		} `json:"plan"`
		Results []map[string]any `json:"results"`
		Reports []struct {
			Attempt           int    `json:"attempt"`
			AttemptsRemaining int    `json:"attempts_remaining"`
			Reason            string `json:"reason"`
			Paths             []string
			Checks            []struct {
				Command     string   `json:"command"`
				ExitCode    int      `json:"exit_code"`
				Passed      bool     `json:"passed"`
				Output      string   `json:"output"`
				Error       string   `json:"error"`
				Preexisting bool     `json:"preexisting"`
				NewFailures []string `json:"new_failures"`
				OldFailures []string `json:"old_failures"`
				Note        string   `json:"baseline_note"`
			} `json:"checks"`
		} `json:"reports"`
		Compare []struct {
			After  string `json:"after_output"`
			Failed bool   `json:"after_failed"`
			Before *[]any `json:"before"`
		} `json:"compare"`
		Keep   []string `json:"keep"`
		Texts  []string `json:"texts"`
		Ariarc *string  `json:"ariarc"`
		JSONC  []string `json:"jsonc"`
	}
	if err := json.NewDecoder(io.LimitReader(stdin, 4<<20)).Decode(&request); err != nil {
		fmt.Fprintln(stderr, "acceptance: expected a JSON request:", err)
		return 2
	}
	out := map[string]any{}
	if request.Plan != nil {
		out["plan"] = planVerification(request.Plan.Root, request.Plan.Paths)
	}
	results := []any{}
	for _, raw := range request.Results {
		code, output, errText := readRunResult(raw)
		results = append(results, []any{code, output, errText})
	}
	out["results"] = results
	reports := []any{}
	for _, r := range request.Reports {
		report := acceptanceReport{Attempt: r.Attempt, AttemptsRemaining: r.AttemptsRemaining, Reason: r.Reason, Paths: r.Paths}
		for _, c := range r.Checks {
			report.Checks = append(report.Checks, checkResult{Command: c.Command, ExitCode: c.ExitCode, Passed: c.Passed, Output: c.Output, Error: c.Error,
				Preexisting: c.Preexisting, NewFailures: c.NewFailures, OldFailures: c.OldFailures, BaselineNote: c.Note})
		}
		summary := report.summary()
		for _, c := range asSlice(summary["checks"]) {
			delete(c.(map[string]any), "duration")
		}
		reports = append(reports, map[string]any{"headline": report.headline(), "directive": report.repairDirective(), "summary": summary})
	}
	out["reports"] = reports
	texts := []any{}
	for _, t := range request.Texts {
		texts = append(texts, map[string]any{"trim": trimOutput(t), "anchors": anySlice(orEmpty(failureAnchors(t)))})
	}
	out["texts"] = texts
	comparisons := []any{}
	for _, c := range request.Compare {
		var before *baselineRun
		if c.Before != nil {
			code, _ := pyInt((*c.Before)[0])
			output, _ := (*c.Before)[1].(string)
			before = &baselineRun{code: code, output: output}
		}
		comparisons = append(comparisons, compareBaseline(c.After, c.Failed, before))
	}
	out["compare"] = comparisons
	kept := []any{}
	for _, command := range request.Keep {
		kept = append(kept, keepCollecting(command))
	}
	out["keep"] = kept
	if request.Ariarc != nil {
		out["ariarc"] = declaredAcceptanceCommands(config{}, *request.Ariarc)
	}
	jsonc := []any{}
	for _, t := range request.JSONC {
		jsonc = append(jsonc, stripJSONComments(t))
	}
	out["jsonc"] = jsonc
	if err := json.NewEncoder(stdout).Encode(out); err != nil {
		return 2
	}
	return 0
}
