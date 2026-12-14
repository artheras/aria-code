package main

import (
	"context"
	"io"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func approvalServer(t *testing.T, cfg config, options appOptions) *server {
	t.Helper()
	root, project := t.TempDir(), t.TempDir()
	if err := atomicJSON(filepath.Join(root, "config.json"), cfg); err != nil {
		t.Fatal(err)
	}
	options.root, options.workspace, options.noninteractive = root, project, true
	s, err := newServer(options, io.Discard)
	if err != nil {
		t.Fatal(err)
	}
	return s
}

func TestApprovalRequirementFollowsRiskLevels(t *testing.T) {
	for _, tc := range []struct {
		command, mode string
		auto          any
		want          string
	}{
		{"ls", "manual", nil, "ask"},
		{"ls", "risk", nil, "auto"},
		{"git add -A", "risk", 1.0, "auto"},
		{"npm install", "risk", 1.0, "ask"},
		{"npm install", "risk", 2.0, "auto"},
		{"npm install", "risk", "2", "auto"},
		{"git push", "risk", 9.0, "ask"},
		{"git add -A", "risk", "high", "auto"},
		{"git add -A", "risk", -3.0, "ask"},
		{"rm -rf build", "risk", 2.0, "always"},
		{"rm -rf build", "manual", nil, "always"},
	} {
		if got := approvalRequirement(AssessCommand(tc.command), tc.mode, tc.auto); got != tc.want {
			t.Errorf("%q mode=%s auto=%v: %s, want %s", tc.command, tc.mode, tc.auto, got, tc.want)
		}
	}
}

func TestRiskModeAutoApprovesLowRiskAndSaysSo(t *testing.T) {
	s := approvalServer(t, config{"approval_mode": "risk", "auto_approve_level": 1.0}, appOptions{})
	ok, note, err := s.approve(context.Background(), "write_file", map[string]any{"path": "a.txt"}, fileChange{})
	if err != nil || !ok || note != "auto-approved · L1 low · Edit files" {
		t.Fatal(ok, note, err)
	}
	if ok, _, _ := s.approve(context.Background(), "run_command", map[string]any{"command": "npm install"}, fileChange{}); ok {
		t.Fatal("L2 is above auto_approve_level 1")
	}
}

func TestManualModeStillAsks(t *testing.T) {
	s := approvalServer(t, config{}, appOptions{})
	if ok, _, _ := s.approve(context.Background(), "write_file", map[string]any{"path": "a.txt"}, fileChange{}); ok {
		t.Fatal("manual mode must not auto-approve")
	}
	if ok, _, _ := s.approve(context.Background(), "read_file", map[string]any{"path": "a.txt"}, fileChange{}); !ok {
		t.Fatal("reads need no approval")
	}
}

func TestCriticalActionsAlwaysAskEvenWithStandingGrants(t *testing.T) {
	s := approvalServer(t, config{"approval_mode": "risk", "auto_approve_level": 2.0}, appOptions{skipPermissions: true, allowedTools: []string{"run_command"}})
	ok, reason, err := s.approve(context.Background(), "run_command", map[string]any{"command": "rm -rf build"}, fileChange{})
	if err != nil || ok || !strings.Contains(reason, "L4 critical actions always need interactive approval") {
		t.Fatal(ok, reason, err)
	}
	if ok, _, _ := s.approve(context.Background(), "run_command", map[string]any{"command": "git push"}, fileChange{}); !ok {
		t.Fatal("standing grants still cover L3")
	}
}

func TestExplicitAskPolicyIsNotAutoApproved(t *testing.T) {
	s := approvalServer(t, config{"approval_mode": "risk", "auto_approve_level": 2.0}, appOptions{})
	policy := filepath.Join(s.opts.root, "tool_policy.json")
	if err := os.WriteFile(policy, []byte(`{"ask_always":["write_file"]}`), 0o600); err != nil {
		t.Fatal(err)
	}
	if ok, _, _ := s.approve(context.Background(), "write_file", map[string]any{"path": "a.txt"}, fileChange{}); ok {
		t.Fatal("an explicit ask policy must ask")
	}
}

func TestRiskCardMatchesTheApprovalCard(t *testing.T) {
	card := riskCard(AssessCommand("npm install"))
	want := []string{
		"Risk     L2 medium · 43/100 · reversible",
		"Network  registry.npmjs.org",
		"Files    package.json, package-lock.json",
		"Why      Changes installed dependencies (npm install)",
	}
	if strings.Join(card, "\n") != strings.Join(want, "\n") {
		t.Fatalf("%q", card)
	}
}

func TestConfigSetsTheExecutionProtocolSettings(t *testing.T) {
	s := approvalServer(t, config{}, appOptions{})
	ctx := context.Background()
	for command, want := range map[string]string{
		"/config set approval_mode=risk":    "approval_mode=risk",
		"/config set auto_approve_level=2":  "auto_approve_level=2",
		"/config set review_gate=on":        "review_gate=true",
		"/config set delivery_report=false": "delivery_report=false",
	} {
		if got, err := s.command(ctx, "turn", command); err != nil || got != want {
			t.Errorf("%s: %q %v", command, got, err)
		}
	}
	for _, bad := range []string{"/config set approval_mode=auto", "/config set auto_approve_level=3", "/config set review_gate=maybe", "/config set secret=1"} {
		if _, err := s.command(ctx, "turn", bad); err == nil {
			t.Errorf("%s was accepted", bad)
		}
	}
	saved, err := loadConfig(s.opts.root)
	if err != nil || saved["approval_mode"] != "risk" || saved["auto_approve_level"] != 2.0 || saved["review_gate"] != true || saved["delivery_report"] != false {
		t.Fatal(saved, err)
	}
	if newReviewGate(s.cfg) == nil || approvalRequirement(AssessCommand("npm install"), s.cfg.text("approval_mode", ""), s.cfg["auto_approve_level"]) != "auto" {
		t.Fatal("the settings take effect in this session")
	}
	listing, _ := s.command(ctx, "turn", "/config")
	if !strings.Contains(listing, "approval_mode=risk\nauto_approve_level=2\nreview_gate=true\ndelivery_report=false") {
		t.Fatal(listing)
	}
}

func TestUnavailableRiskEvaluatorBlocksWithoutClaimingUserDeclined(t *testing.T) {
	invalid := filepath.Join(t.TempDir(), "not-an-executable")
	if err := os.WriteFile(invalid, []byte("invalid executable"), 0o600); err != nil {
		t.Fatal(err)
	}
	t.Setenv("ARIA_NATIVE_BINARY", invalid)
	cfg := config{"approval_mode": "risk", "auto_approve_level": 2.0}
	s := approvalServer(t, cfg, appOptions{
		skipPermissions: true, allowedTools: []string{"run_command"},
	})
	for _, headless := range []bool{true, false} {
		s.opts.noninteractive = headless
		ok, reason, err := s.approve(context.Background(), "run_command", map[string]any{"command": "echo test"}, fileChange{})
		if err != nil || ok || reason != riskEvaluatorUnavailable {
			t.Fatalf("headless=%v: ok=%v, reason=%q, err=%v", headless, ok, reason, err)
		}
		result := approvalFailure(reason)
		if result.Success || result.Data["approval_error_code"] != "risk_evaluator_unavailable" ||
			strings.Contains(result.Error, "user declined") {
			t.Fatal(result)
		}
	}
}
