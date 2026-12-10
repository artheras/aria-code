package main

import (
	"archive/zip"
	"bytes"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestXlsxProposalKeepsGoScopeAndStagesWithoutWriting(t *testing.T) {
	workspace := t.TempDir()
	sc, err := newScope(workspace, nil, nil, false)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(workspace, "data.md"), []byte("| Ticker | Margin |\n| --- | --- |\n| 002594 | 9.5% |\n"), 0600); err != nil {
		t.Fatal(err)
	}
	out := filepath.Join(workspace, "report.xlsx")
	args := map[string]any{"path": out, "markdown_path": "data.md"}
	sc.readOnly = true
	if _, err := propose(sc, "export_xlsx", args); err == nil || !strings.Contains(err.Error(), "read-only") {
		t.Fatalf("expected Go to deny staging in a read-only session, got %v", err)
	}
	sc.readOnly = false
	if sessionExportBinary() == "" {
		t.Skip("requires the matching aria-native helper")
	}
	plan, err := propose(sc, "export_xlsx", args)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(out); !os.IsNotExist(err) {
		t.Fatalf("staging unexpectedly wrote a file: %v", err)
	}
	book, err := zip.NewReader(bytes.NewReader(plan.after), int64(len(plan.after)))
	if err != nil {
		t.Fatalf("expected valid staged workbook: %v", err)
	}
	sheet, err := book.Open("xl/worksheets/sheet1.xml")
	if err != nil {
		t.Fatal(err)
	}
	defer sheet.Close()
	if err := os.WriteFile(out, []byte("previous workbook"), 0600); err != nil {
		t.Fatal(err)
	}
	if plan, err := propose(sc, "export_xlsx", args); err != nil || !plan.existed {
		t.Fatalf("existing output did not use existing Go proposal machinery: %v", err)
	}
	if got, err := os.ReadFile(out); err != nil || string(got) != "previous workbook" {
		t.Fatalf("staging replaced the original: %q (%v)", got, err)
	}
}

func TestXlsxWorkerRejectsIncompleteOrWrongArchives(t *testing.T) {
	t.Setenv("ARIA_NATIVE_BINARY", "")
	var buffer bytes.Buffer
	archive := zip.NewWriter(&buffer)
	part, err := archive.Create("xl/workbook.xml")
	if err != nil {
		t.Fatal(err)
	}
	if _, err := part.Write([]byte("<workbook/>")); err != nil {
		t.Fatal(err)
	}
	if err := archive.Close(); err != nil {
		t.Fatal(err)
	}
	content := buffer.Bytes()
	makeReply := func(data []byte) []byte {
		header := fmt.Sprintf("{\"bytes\":%d,\"sheet_count\":1,\"formula_count\":0}\n", len(data))
		return append([]byte(header), data...)
	}
	if got, _, _, err := decodeXlsxWorkerReply(makeReply(content)); err != nil || !bytes.Equal(got, content) {
		t.Fatalf("valid reply failed: %v", err)
	}
	for name, malformed := range map[string][]byte{
		"invalid framing": []byte("wrong command"),
		"partial zip":     makeReply(content[:len(content)-10]),
	} {
		t.Run(name, func(t *testing.T) {
			if data, _, _, err := decodeXlsxWorkerReply(malformed); data != nil || err == nil || !strings.Contains(err.Error(), "same release") {
				t.Fatalf("expected actionable failure for an invalid workbook, got %d bytes, %v", len(data), err)
			}
		})
	}
}
