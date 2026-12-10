package main

import (
	"context"
	"crypto/sha256"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"unicode/utf8"
)

const xlsxCommandUsage = "/export-xlsx <source.md> <new-output.xlsx> [--as-of <period>]"

type xlsxCommandArgs struct {
	source string
	output string
	asOf   string
}

func parseXlsxCommand(raw string) (xlsxCommandArgs, error) {
	args, valid := posixSplit(raw)
	if !valid || (len(args) != 2 && len(args) != 4) {
		return xlsxCommandArgs{}, fmt.Errorf("usage: %s (quote paths containing spaces)", xlsxCommandUsage)
	}
	out := xlsxCommandArgs{source: args[0], output: args[1]}
	if ext := strings.ToLower(filepath.Ext(out.source)); ext != ".md" && ext != ".markdown" {
		return xlsxCommandArgs{}, errors.New("source must be a Markdown file (.md or .markdown)")
	}
	if !strings.EqualFold(filepath.Ext(out.output), ".xlsx") {
		return xlsxCommandArgs{}, errors.New("output must be a new .xlsx file")
	}
	if len(args) == 4 {
		out.asOf = strings.TrimSpace(args[3])
		if args[2] != "--as-of" || out.asOf == "" || len(out.asOf) > 200 || strings.ContainsAny(out.asOf, "\r\n") {
			return xlsxCommandArgs{}, fmt.Errorf("usage: %s", xlsxCommandUsage)
		}
	}
	return out, nil
}

// exportXlsxCommand runs an explicit host action. It does not ask a model to
// inspect the file or assemble the tool call, and it uses the same scoped read,
// project policy, approval, Rust renderer and checkpoint machinery as tools.
func (s *server) exportXlsxCommand(ctx context.Context, turn, raw string) (string, error) {
	if strings.TrimSpace(raw) == "" {
		return "Usage: " + xlsxCommandUsage + "\n--as-of labels the audit sheet; it does not filter the source rows.", nil
	}
	args, err := parseXlsxCommand(raw)
	if err != nil {
		return "", err
	}
	out, err := s.scope.open(args.output, true)
	if err != nil {
		return "", err
	}
	destination := out.absolute
	_, existing := out.root.Lstat(out.relative)
	out.Close()
	if existing == nil {
		return "", errors.New("output already exists; choose a new .xlsx file")
	}
	if !os.IsNotExist(existing) {
		return "", existing
	}
	source, err := s.scope.open(args.source, false)
	if err != nil {
		return "", err
	}
	defer source.Close()
	readParams := map[string]any{"path": source.absolute}
	provenance := map[string]any{"source": filepath.Base(source.absolute)}
	if args.asOf != "" {
		provenance["as_of"] = args.asOf
	}
	params := map[string]any{
		"path": destination, "markdown_path": source.absolute,
		"title":      strings.TrimSuffix(filepath.Base(destination), filepath.Ext(destination)),
		"provenance": provenance,
	}
	if contract := projectContract(s.scope.workspace, "Export Markdown to a new Excel workbook"); contract != nil {
		for _, request := range []struct {
			tool string
			args map[string]any
		}{{"read_file", readParams}, {"export_xlsx", params}, {"write_file", map[string]any{"path": destination}}} {
			if verdict := contract.Check(request.tool, request.args); !verdict.Allowed {
				return "", errors.New(verdict.toolResult(request.tool).Error)
			}
		}
	}
	// Retain source-read denies and explicit ask policies. The output will
	// separately use the normal export_xlsx approval and write-file denies.
	allowed, why, err := s.approve(ctx, "read_file", readParams, fileChange{})
	if err != nil {
		return "", err
	}
	if !allowed {
		return "", fmt.Errorf("source not read: %s", why)
	}
	policy, err := persistentToolPolicyWithParams(s.opts.root, "write_file", map[string]any{"path": destination})
	if err != nil {
		return "", err
	}
	if policy == "deny" {
		return "", errors.New("export not written: persistent write denial")
	}
	if policy == "ask" {
		allowed, why, err = s.approve(ctx, "write_file", map[string]any{"path": destination}, fileChange{})
		if err != nil {
			return "", err
		}
		if !allowed {
			return "", fmt.Errorf("export not written: %s", why)
		}
	}
	data, err := readRegular(source, maxMarkdownBytes)
	if err != nil {
		return "", err
	}
	if !utf8.Valid(data) || strings.TrimSpace(string(data)) == "" {
		return "", errors.New("source must contain non-empty UTF-8 Markdown")
	}
	// Send the approved bytes once. Do not reopen the path from the renderer
	// or put source contents in permission or event metadata.
	book, sheets, formulas, err := runXlsxWorker(ctx, map[string]any{
		"markdown": string(data), "title": params["title"], "provenance": provenance,
	})
	if err != nil {
		return "", err
	}
	change := fileChange{path: destination, after: book, mode: 0600, sha: fmt.Sprintf("%x", sha256.Sum256(nil)), createOnly: true}
	allowed, why, err = s.approve(ctx, "export_xlsx", params, change)
	if err != nil {
		return "", err
	}
	if !allowed {
		return "", fmt.Errorf("export not written: %s", why)
	}
	if err := s.emit("tool.started", turn, map[string]any{"tool": "export_xlsx", "params": params}); err != nil {
		return "", err
	}
	result := applyRecordedChange(ctx, s.scope, s.opts.root, s.snap.ID, "export_xlsx", change)
	event := map[string]any{"tool": "export_xlsx", "success": result.Success, "error": result.Error, "path": destination}
	if result.Success {
		event["sheet_count"], event["formula_count"] = sheets, formulas
	}
	if err := s.emit("tool.completed", turn, event); err != nil {
		return "", err
	}
	if !result.Success {
		return "", errors.New(result.Error)
	}
	return fmt.Sprintf("Exported Excel to %s (%d sheets, %d formulas).", destination, sheets, formulas), nil
}
