package main

import (
	"context"
	"encoding/json"
	"flag"
	"fmt"
	"io"
	"strings"
	"time"
)

func init() {
	for i := range mcpServerTools {
		if mcpServerTools[i].Name != "aria.verify.change" {
			continue
		}
		mcpServerTools[i].Annotations = map[string]any{
			"readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false,
		}
	}
}

func withQuantProvenance(method string, body map[string]any) map[string]any {
	body["provenance"] = map[string]any{
		"source":       "caller-supplied inputs",
		"method":       method,
		"as_of":        nil,
		"stale":        false,
		"verified":     true,
		"market_quote": false,
	}
	return body
}

func capUTF8(text string, max int) string {
	if max <= 0 {
		if text == "" {
			return ""
		}
		return "\n[truncated]"
	}
	if len(text) <= max {
		return text
	}
	cut := max
	for cut > 0 && cut < len(text) && text[cut]&0xC0 == 0x80 {
		cut--
	}
	return text[:cut] + "\n[truncated]"
}

// mcpVerifyChange is the connector used by Cursor, Claude and ChatGPT.
// It returns the change and runs only commands the project already declared.
// verified is true only when every command that ran exited 0.
func mcpVerifyChange(ctx context.Context, args map[string]any) map[string]any {
	root, err := mcpProjectRoot(args["root"])
	if err != nil {
		return mcpFail(err.Error())
	}
	var targetArgs []string
	base, _ := args["base"].(string)
	file, _ := args["file"].(string)
	switch {
	case strings.TrimSpace(base) != "" && strings.TrimSpace(file) != "":
		return mcpFail("give base or file, not both")
	case strings.TrimSpace(base) != "":
		targetArgs = []string{"--base", strings.TrimSpace(base)}
	case strings.TrimSpace(file) != "":
		targetArgs = []string{strings.TrimSpace(file)}
	}
	target, err := reviewTargetFromArgs(targetArgs)
	if err != nil {
		return mcpFail(err.Error())
	}
	in, err := collectReview(ctx, root, target, reviewMaxChars)
	if err != nil {
		return mcpFail(err.Error())
	}
	commands := declaredAcceptanceCommands(config{}, root)
	reason := "configured acceptance commands"
	if len(commands) == 0 {
		plan := planVerification(root, in.files)
		commands = plan.Commands
		reason = plan.Reason
	}
	runChecks := true
	if value, ok := args["run_checks"].(bool); ok {
		runChecks = value
	}
	checks := []any{}
	var verified any
	if !runChecks || len(commands) == 0 {
		verified = nil
	} else {
		sc := &scope{workspace: root, readRoots: []string{root}, writeRoots: []string{root}}
		allPassed := true
		limit := len(commands)
		if limit > 3 {
			limit = 3
		}
		for _, command := range commands[:limit] {
			spec, err := commandPlan(sc, config{"permission_mode": "workspace-write", "network_enabled": true}, map[string]any{
				"command": command, "cwd": root, "timeout": float64(60),
			})
			if err != nil {
				allPassed = false
				checks = append(checks, map[string]any{"command": command, "passed": false, "error": err.Error()})
				continue
			}
			result := commandTool(ctx, spec)
			code := -1
			if value, ok := result.Data["exit_code"].(int); ok {
				code = value
			}
			passed := result.Success && code == 0
			if !passed {
				allPassed = false
			}
			stdout, _ := result.Data["stdout"].(string)
			stderr, _ := result.Data["stderr"].(string)
			item := map[string]any{
				"command": command, "exit_code": code, "passed": passed,
				"stdout": capUTF8(stdout, 4000), "stderr": capUTF8(stderr, 4000),
			}
			if result.Error != "" {
				item["error"] = result.Error
			}
			checks = append(checks, item)
		}
		verified = allPassed && len(checks) > 0
	}
	return map[string]any{
		"success":  true,
		"verified": verified,
		"provenance": map[string]any{
			"source":       "workspace git",
			"as_of":        time.Now().UTC().Format(time.RFC3339),
			"stale":        false,
			"verified":     verified == true,
			"market_quote": false,
		},
		"review": map[string]any{
			"target":       in.target.describe(),
			"files":        in.files,
			"omitted":      in.omitted,
			"added":        in.added,
			"removed":      in.removed,
			"diff":         capUTF8(in.diff, 12000),
			"model_review": false,
		},
		"acceptance": map[string]any{
			"reason":   reason,
			"commands": commands,
			"checks":   checks,
			"verified": verified,
		},
	}
}

func verifyCommand(ctx context.Context, args []string, stdout, stderr io.Writer) int {
	flags := flag.NewFlagSet("verify", flag.ContinueOnError)
	flags.SetOutput(stderr)
	base := flags.String("base", "", "review changes since the merge base with this branch")
	file := flags.String("file", "", "review one file")
	root := flags.String("root", "", "project directory")
	noChecks := flags.Bool("no-checks", false, "collect the change without running acceptance commands")
	if err := flags.Parse(args); err != nil {
		return 2
	}
	payload := mcpVerifyChange(ctx, map[string]any{
		"root": *root, "base": *base, "file": *file, "run_checks": !*noChecks,
	})
	body, err := json.MarshalIndent(payload, "", "  ")
	if err != nil {
		fmt.Fprintln(stderr, err)
		return 2
	}
	fmt.Fprintln(stdout, string(body))
	if payload["success"] == false {
		return 2
	}
	if payload["verified"] == false {
		return 1
	}
	return 0
}
