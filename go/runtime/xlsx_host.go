package main

import (
	"archive/zip"
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"time"
)

const xlsxWorkerLimit = 4 << 20

// Go retains the public tool's path policy and all writes. Only selected
// workbook data and the trusted tenant label cross the subprocess boundary.
func compileXlsxFromParams(ctx context.Context, sc *scope, params map[string]any) ([]byte, int, int, error) {
	workbook := make(map[string]any)
	for _, key := range []string{"title", "sheets", "highlight_inputs", "allow_error_literals", "provenance"} {
		if v, exists := params[key]; exists {
			workbook[key] = v
		}
	}
	if sheets, _ := params["sheets"].([]any); len(sheets) == 0 {
		md := strings.TrimSpace(str(params, "markdown", ""))
		if mdPath := strings.TrimSpace(str(params, "markdown_path", "")); md == "" && mdPath != "" {
			data, err := readXlsxMarkdown(sc, mdPath)
			if err != nil {
				return nil, 0, 0, err
			}
			md = string(data)
		}
		if strings.TrimSpace(md) == "" {
			return nil, 0, 0, errors.New("provide 'sheets' array or 'markdown' / 'markdown_path'")
		}
		if len(md) > maxMarkdownBytes {
			return nil, 0, 0, errors.New("XLSX Markdown exceeds 1 MiB")
		}
		workbook["markdown"] = md
	}
	return runXlsxWorker(ctx, workbook)
}

func readXlsxMarkdown(sc *scope, mdPath string) ([]byte, error) {
	if sc != nil {
		p, err := sc.open(mdPath, false)
		if err != nil {
			return nil, err
		}
		defer p.Close()
		return readRegular(p, maxMarkdownBytes)
	}
	full, err := mcpPathIn(mdPath, true)
	if err != nil {
		return nil, err
	}
	f, err := os.Open(full)
	if err != nil {
		return nil, err
	}
	defer f.Close()
	info, err := f.Stat()
	if err != nil {
		return nil, err
	}
	if !info.Mode().IsRegular() {
		return nil, errors.New("Markdown path must be a regular file")
	}
	if info.Size() > maxMarkdownBytes {
		return nil, errors.New("XLSX Markdown exceeds 1 MiB")
	}
	data, err := io.ReadAll(io.LimitReader(f, maxMarkdownBytes+1))
	if err == nil && len(data) > maxMarkdownBytes {
		return nil, errors.New("XLSX Markdown exceeds 1 MiB")
	}
	return data, err
}

func runXlsxWorker(ctx context.Context, workbook map[string]any) ([]byte, int, int, error) {
	payload, err := json.Marshal(map[string]any{
		"owner_scope": strings.TrimSpace(os.Getenv("ARIA_OWNER_SCOPE")),
		"workbook":    workbook,
	})
	if err != nil {
		return nil, 0, 0, err
	}
	if len(payload) > xlsxWorkerLimit {
		return nil, 0, 0, errors.New("XLSX request exceeds 4 MiB")
	}
	bin := sessionExportBinary()
	if bin == "" {
		return nil, 0, 0, xlsxWorkerInstallError("Rust XLSX worker is missing")
	}
	bin, err = filepath.Abs(bin)
	if err != nil {
		return nil, 0, 0, err
	}
	run, cancel := context.WithTimeout(ctx, 15*time.Second)
	defer cancel()
	cmd := exec.CommandContext(run, bin, "--host-xlsx-v1")
	cmd.Dir = filepath.Dir(bin)
	cmd.Env = []string{}
	cmd.Stdin = bytes.NewReader(payload)
	cmd.WaitDelay = time.Second
	out, diag := exportBuffer{limit: xlsxWorkerLimit + 256}, exportBuffer{limit: 4096}
	cmd.Stdout, cmd.Stderr = &out, &diag
	err = cmd.Run()
	if run.Err() != nil {
		return nil, 0, 0, run.Err()
	}
	if out.exceeded || diag.exceeded {
		return nil, 0, 0, xlsxWorkerInstallError("Rust XLSX worker returned an oversized response")
	}
	if err != nil {
		var exit *exec.ExitError
		if !errors.As(err, &exit) {
			return nil, 0, 0, xlsxWorkerInstallError("Rust XLSX worker could not start; check that it matches your OS and architecture")
		}
		// Only this worker's diagnostic prefix represents workbook errors.
		// An older aria-native can use the generic prefix for an unknown flag.
		if detail, ok := strings.CutPrefix(strings.TrimSpace(diag.buffer.String()), "aria-xlsx-v1: "); ok && detail != "" && len(detail) < 512 {
			return nil, 0, 0, errors.New(detail)
		}
		return nil, 0, 0, xlsxWorkerInstallError("Rust XLSX worker did not complete the export protocol")
	}
	return decodeXlsxWorkerReply(out.buffer.Bytes())
}

func xlsxWorkerInstallError(reason string) error {
	guidance := "reinstall Aria Code with aria-runtime and aria-native from the same release"
	if strings.TrimSpace(os.Getenv("ARIA_NATIVE_BINARY")) != "" {
		guidance += "; unset ARIA_NATIVE_BINARY to use the bundled worker, or point it to that release's aria-native"
	}
	return errors.New(reason + "; " + guidance)
}

func decodeXlsxWorkerReply(reply []byte) ([]byte, int, int, error) {
	line, data, ok := bytes.Cut(reply, []byte{'\n'})
	var meta struct {
		Bytes        int `json:"bytes"`
		SheetCount   int `json:"sheet_count"`
		FormulaCount int `json:"formula_count"`
	}
	if !ok || len(line) > 255 || json.Unmarshal(line, &meta) != nil ||
		meta.Bytes != len(data) || len(data) > xlsxWorkerLimit ||
		!bytes.HasPrefix(data, []byte("PK\x03\x04")) ||
		meta.SheetCount < 1 || meta.SheetCount > 64 || meta.FormulaCount < 0 {
		return nil, 0, 0, xlsxWorkerInstallError("Rust XLSX worker returned an invalid response")
	}
	// Reject truncated ZIPs even if the reply advertises their exact byte size.
	book, err := zip.NewReader(bytes.NewReader(data), int64(len(data)))
	if err != nil {
		return nil, 0, 0, xlsxWorkerInstallError("Rust XLSX worker returned an incomplete workbook")
	}
	for _, part := range book.File {
		if part.Name == "xl/workbook.xml" && part.UncompressedSize64 > 0 && !part.FileInfo().IsDir() {
			return data, meta.SheetCount, meta.FormulaCount, nil
		}
	}
	return nil, 0, 0, xlsxWorkerInstallError("Rust XLSX worker returned a ZIP without a workbook")
}

func mcpReportXlsx(ctx context.Context, args map[string]any) map[string]any {
	title := capRunes(strings.TrimSpace(str(args, "title", "Workbook")), 200)
	out, err := documentOutput(args, title, ".xlsx")
	if err != nil {
		return mcpFail(err.Error())
	}
	data, sheetCount, formulaCount, err := compileXlsxFromParams(ctx, nil, args)
	if err != nil {
		return mcpFail(err.Error())
	}
	if err := writeNew(out, data); err != nil {
		return mcpFail(err.Error())
	}
	return map[string]any{
		"success":       true,
		"path":          out,
		"bytes":         len(data),
		"sheet_count":   sheetCount,
		"formula_count": formulaCount,
	}
}

func init() {
	mcpServerTools = append(mcpServerTools,
		writeTool(
			"aria.report.xlsx",
			"Build an institutional-grade Excel (.xlsx) workbook with live recalculated formulas, Wall Street color conventions (blue inputs, black formulas, green cross-sheet links), number/currency/percentage formats, frozen headers, formula validation, and optional Audit_Provenance sheet.",
			map[string]any{
				"title":            map[string]any{"type": "string", "description": "Workbook title (used for filename and provenance)."},
				"output_path":      map[string]any{"type": "string", "description": "Optional new .xlsx file path (never overwritten); defaults to Aria's artifacts/report."},
				"sheets":           map[string]any{"type": "array", "description": "Structured worksheets: [{name, columns: [string|{header,width,format}], rows: [[value|'=FORMULA'|{value,formula,format,role,bold}]]}]."},
				"markdown":         map[string]any{"type": "string", "description": "Alternative: Markdown containing GFM tables to convert into typed worksheets."},
				"markdown_path":    map[string]any{"type": "string", "description": "Alternative: Path to a Markdown file containing GFM tables."},
				"highlight_inputs": map[string]any{"type": "boolean", "description": "Color hardcoded numeric inputs blue (#0000FF) per financial modeling convention (default true)."},
				"provenance":       map[string]any{"type": "object", "description": "Optional audit metadata {source, as_of, owner_id, assumptions, limitations} rendered as an Audit_Provenance tab."},
			},
		),
	)
	mcpServerHandlers["aria.report.xlsx"] = mcpReportXlsx
}
