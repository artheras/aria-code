package main

// The review gate — bridges parsing, formatting, and prompt construction to
// `aria-native review-gate` (SSOT in rust/cli/src/review_gate.rs).

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"os/exec"
	"strings"
	"time"
)

const reviewerSystem = "You are an independent code reviewer. You did not write the change in front " +
	"of you, and you cannot run or edit anything: you read and judge. Do not call " +
	"tools. Answer with one JSON object and nothing else."

type reviewFinding struct {
	Severity string `json:"severity"`
	File     string `json:"file"`
	Line     *int64 `json:"line"`
	Issue    string `json:"issue"`
}

func (f reviewFinding) blocking() bool { return f.Severity == "blocking" }

func thousands(n int) string {
	text := fmt.Sprint(n)
	for i := len(text) - 3; i > 0; i -= 3 {
		text = text[:i] + "," + text[i:]
	}
	return text
}

func (r reviewReport) split() (blocking, suggestions []reviewFinding) {
	for _, f := range r.Findings {
		if f.blocking() {
			blocking = append(blocking, f)
		} else {
			suggestions = append(suggestions, f)
		}
	}
	return
}

type reviewReport struct {
	Verdict         string // "pass" | "blocking" | "error"
	Summary         string
	Findings        []reviewFinding
	Attempt         int
	Error           string
	Behaviour       map[string]any
	cachedHeadline  string
	cachedLines     []string
	cachedDirective string
	hasCachedFormat bool
}

type nativeReviewGateResponse struct {
	Verdict         string          `json:"verdict"`
	Summary         string          `json:"summary"`
	Findings        []reviewFinding `json:"findings"`
	Attempt         int             `json:"attempt"`
	Error           string          `json:"error"`
	Headline        string          `json:"headline"`
	Lines           []string        `json:"lines"`
	RepairDirective string          `json:"repair_directive"`
	Behaviour       map[string]any  `json:"behaviour"`
}

func callReviewGate(payload map[string]any, out any) bool {
	bin := findGraphNativeBinary()
	if bin == "" {
		return false
	}
	raw, err := json.Marshal(payload)
	if err != nil {
		return false
	}
	ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer cancel()
	cmd := exec.CommandContext(ctx, bin, "review-gate")
	cmd.Stdin = bytes.NewReader(raw)
	resp, err := cmd.Output()
	if err != nil {
		return false
	}
	return json.Unmarshal(resp, out) == nil
}

func (r reviewReport) formatNative(limit int) nativeReviewGateResponse {
	var resp nativeReviewGateResponse
	if callReviewGate(map[string]any{
		"action":    "format_report",
		"verdict":   r.Verdict,
		"summary":   r.Summary,
		"findings":  r.Findings,
		"attempt":   r.Attempt,
		"error":     r.Error,
		"behaviour": r.Behaviour,
		"limit":     limit,
	}, &resp) {
		return resp
	}
	if r.Verdict == "error" {
		return nativeReviewGateResponse{
			Headline: "Review did not complete: " + r.Error,
			Lines:    []string{"⚠ did not complete: " + r.Error},
		}
	}
	return nativeReviewGateResponse{
		Headline: "Review: " + r.Verdict,
	}
}

func (r reviewReport) headline() string {
	if r.hasCachedFormat {
		return r.cachedHeadline
	}
	return r.formatNative(5).Headline
}

// lines is the Review section of the delivery report.
func (r reviewReport) lines(limit int) []string {
	if r.hasCachedFormat && limit == 5 {
		return append([]string(nil), r.cachedLines...)
	}
	return r.formatNative(limit).Lines
}

func (r reviewReport) repairDirective() string {
	if r.hasCachedFormat {
		return r.cachedDirective
	}
	return r.formatNative(5).RepairDirective
}

// asDict is ReviewReport.as_dict, the shape the delivery report reads.
func (r reviewReport) asDict() map[string]any {
	findings := make([]reviewFinding, len(r.Findings))
	copy(findings, r.Findings)
	var behaviour any
	if len(r.Behaviour) > 0 {
		behaviour = r.Behaviour
	}
	lines := r.lines(5)
	linesAny := make([]any, len(lines))
	for i, l := range lines {
		linesAny[i] = l
	}
	return map[string]any{
		"verdict": r.Verdict, "summary": r.Summary, "findings": findings, "attempt": r.Attempt,
		"error": r.Error, "headline": r.headline(), "lines": linesAny, "behaviour": behaviour,
	}
}

// parseReview is review.parse_review: never fails; an unreadable answer is
// an "error" report, which never blocks.
func parseReview(text string, attempt int) reviewReport {
	var resp nativeReviewGateResponse
	if callReviewGate(map[string]any{
		"action":  "parse",
		"text":    text,
		"attempt": attempt,
		"limit":   5,
	}, &resp) {
		return reviewReport{
			Verdict:         resp.Verdict,
			Summary:         resp.Summary,
			Findings:        resp.Findings,
			Attempt:         resp.Attempt,
			Error:           resp.Error,
			Behaviour:       resp.Behaviour,
			cachedHeadline:  resp.Headline,
			cachedLines:     resp.Lines,
			cachedDirective: resp.RepairDirective,
			hasCachedFormat: true,
		}
	}
	return reviewReport{Verdict: "error", Attempt: attempt, Error: "the reviewer's answer could not be parsed"}
}

// buildReviewPrompt is review.build_review_prompt.
func buildReviewPrompt(goal, diff string, checks []map[string]any, contract string, maxDiffChars int) string {
	var resp struct {
		Prompt string `json:"prompt"`
	}
	if callReviewGate(map[string]any{
		"action":         "build_prompt",
		"goal":           goal,
		"diff":           diff,
		"checks":         checks,
		"contract":       contract,
		"max_diff_chars": maxDiffChars,
	}, &resp) {
		return resp.Prompt
	}
	return ""
}

// reviewGate is review.ReviewGate: armed by a changed diff, reviewing each
// distinct diff once, at most maxAttempts+1 times per turn.
type reviewGate struct {
	maxAttempts  int
	maxDiffChars int
	reports      []reviewReport
	reviewedDiff string
}

func newReviewGate(cfg config) *reviewGate {
	if !cfg.boolean("review_gate", false) || cfg.text("permission_mode", "workspace-write") == "read-only" {
		return nil
	}
	attempts := 1
	if n, ok := pyInt(cfg["review_max_attempts"]); ok {
		attempts = max(0, n)
	}
	return &reviewGate{maxAttempts: attempts, maxDiffChars: 24_000}
}

func (g *reviewGate) shouldRun(changed bool, diff string) bool {
	if !changed || strings.TrimSpace(diff) == "" {
		return false
	}
	if len(g.reports) > 0 && diff == g.reviewedDiff {
		return false
	}
	return len(g.reports) <= g.maxAttempts
}

func (g *reviewGate) canRepair() bool { return len(g.reports) <= g.maxAttempts }

func (g *reviewGate) last() *reviewReport {
	if len(g.reports) == 0 {
		return nil
	}
	return &g.reports[len(g.reports)-1]
}

// record files the reviewer's answer (or the error calling it) as a report.
func (g *reviewGate) record(answer string, err error, diff string) reviewReport {
	report := reviewReport{Verdict: "error", Attempt: len(g.reports) + 1}
	if err != nil {
		report.Error = err.Error()
	} else {
		report = parseReview(answer, len(g.reports)+1)
	}
	g.reports = append(g.reports, report)
	g.reviewedDiff = diff
	return report
}

// reviewCommand answers `aria-runtime review`: {"answers": [...]} parsed into
// report dicts, and {"prompt": {goal, diff, checks, contract, max_diff_chars}}
// rendered as the reviewer's prompt — for comparison with Python.
func reviewCommand(stdin io.Reader, stdout, stderr io.Writer) int {
	var request struct {
		Answers []string `json:"answers"`
		Prompt  *struct {
			Goal         string           `json:"goal"`
			Diff         string           `json:"diff"`
			Checks       []map[string]any `json:"checks"`
			Contract     string           `json:"contract"`
			MaxDiffChars int              `json:"max_diff_chars"`
		} `json:"prompt"`
	}
	if err := json.NewDecoder(io.LimitReader(stdin, 4<<20)).Decode(&request); err != nil {
		fmt.Fprintln(stderr, "review: expected a JSON request:", err)
		return 2
	}
	out := map[string]any{}
	reports := []map[string]any{}
	for i, answer := range request.Answers {
		r := parseReview(answer, i+1)
		dict := r.asDict()
		dict["repair_directive"] = r.repairDirective()
		reports = append(reports, dict)
	}
	out["reports"] = reports
	if p := request.Prompt; p != nil {
		if p.MaxDiffChars == 0 {
			p.MaxDiffChars = 24_000
		}
		out["prompt"] = buildReviewPrompt(p.Goal, p.Diff, p.Checks, p.Contract, p.MaxDiffChars)
	}
	if err := json.NewEncoder(stdout).Encode(out); err != nil {
		return 2
	}
	return 0
}
