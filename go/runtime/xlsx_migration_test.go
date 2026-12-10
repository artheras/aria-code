package main

import (
	"context"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
)

const spreadsheetRelationships = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"

func migrationWorkbook(t *testing.T) []byte {
	t.Helper()
	xml := map[string][]byte{
		"xl/workbook.xml":            []byte(`<workbook xmlns:r="` + spreadsheetRelationships + `"><sheets><sheet name="Empty" r:id="r1"/><sheet name="FY &amp; Research" r:id="r2"/><sheet name="Archive" r:id="r3"/></sheets></workbook>`),
		"xl/_rels/workbook.xml.rels": []byte(`<Relationships><Relationship Id="r1" Target="worksheets/sheet1.xml" Type="test/worksheet"/><Relationship Id="r2" Target="/xl/worksheets/report.xml" Type="test/worksheet"/><Relationship Id="r3" Target="worksheets/sheet3.xml" Type="test/worksheet"/></Relationships>`),
		"xl/styles.xml":              []byte(`<styleSheet><numFmts><numFmt numFmtId="164" formatCode="yyyy-mm-dd hh:mm"/></numFmts><cellXfs><xf numFmtId="0"/><xf numFmtId="14"/><xf numFmtId="164"/></cellXfs></styleSheet>`),
		"xl/sharedStrings.xml":       []byte(`<sst><si><r><t>Re</t></r><rPh><t>ignored</t></rPh><r><t>search</t></r></si></sst>`),
		"xl/worksheets/sheet1.xml":   []byte(`<worksheet><sheetData/></worksheet>`),
		"xl/worksheets/report.xml": []byte(`<worksheet><sheetData>
    <row><c r="A1" t="inlineStr"><is><t>Desk</t></is></c><c r="B1" t="inlineStr"><is><t>Period</t></is></c><c r="C1" t="inlineStr"><is><t>Amount</t></is></c><c r="D1" t="inlineStr"><is><t>Flag</t></is></c><c r="E1" t="inlineStr"><is><t>Memo</t></is></c></row>
    <row><c r="A2" t="s"><v>0</v></c><c r="B2" s="1"><v>45292</v></c><c r="C2"><f>5+7</f><v>12</v></c><c r="D2" t="b"><v>1</v></c></row>
    <row/>
    <row><c r="A4" t="s"><v>0</v></c><c r="B4" s="2"><v>45292.5</v></c><c r="C4"><v>8</v></c><c r="E4"><f>A4</f></c></row>
    </sheetData></worksheet>`),
		"xl/worksheets/sheet3.xml": []byte(`<worksheet><sheetData><row><c t="inlineStr"><is><r><t>Ar</t></r><r><t>chive</t></r></is></c></row></sheetData></worksheet>`),
	}
	order := []string{"xl/workbook.xml", "xl/_rels/workbook.xml.rels", "xl/styles.xml", "xl/sharedStrings.xml", "xl/worksheets/sheet1.xml", "xl/worksheets/report.xml", "xl/worksheets/sheet3.xml"}
	result, err := zipBinaryFiles(xml, order)
	if err != nil {
		t.Fatal(err)
	}
	return result
}

// These expectations were first run against the original Go workbook reader.
func TestXlsxMigrationContract(t *testing.T) {
	ctx := context.Background()
	dir := t.TempDir()
	workbook := migrationWorkbook(t)
	if err := os.WriteFile(filepath.Join(dir, "review.xlsm"), workbook, 0600); err != nil {
		t.Fatal(err)
	}
	scope, err := newScope(dir, nil, nil, false)
	if err != nil {
		t.Fatal(err)
	}
	p, err := scope.open("review.xlsm", false)
	if err != nil {
		t.Fatal(err)
	}
	defer p.Close()
	content, err := readReferenceDocument(ctx, p, "review.xlsm")
	if err != nil {
		t.Fatal(err)
	}
	want := "[Sheet 2: FY & Research (3 rows)]\n[Formulas: 2 cells; sample: C2=5+7; E4=A4]\nDesk\tPeriod\tAmount\tFlag\tMemo\nResearch\t2024-01-01\t12\tTRUE\t\nResearch\t2024-01-01 12:00:00\t8\t\t=A4\n\n[Sheet 3: Archive (1 rows)]\nArchive\n"
	if string(content) != want {
		t.Fatalf("document text differs:\n%q\nwant:\n%q", content, want)
	}

	run := func(op string, args map[string]any) toolResult {
		args["path"] = "review.xlsm"
		return tabularDataTool(ctx, scope, op, args)
	}
	prof := run("inspect_data", map[string]any{"head": 2})
	explicit := run("inspect_data", map[string]any{"head": 2, "sheet": " FY & research "})
	if !prof.Success || !reflect.DeepEqual(explicit.Data, prof.Data) || prof.Data["sheet"] != "FY & Research" || prof.Data["formula_count"] != float64(2) {
		t.Fatalf("worksheet selection: %+v / %+v", prof, explicit)
	}
	for _, marker := range []string{"Research", "2024-01-01 12:00:00", "TRUE", "=A4"} {
		if !strings.Contains(prof.Data["summary"].(string), marker) {
			t.Fatalf("summary missing %q: %v", marker, prof.Data["summary"])
		}
	}
	limited := run("inspect_data", map[string]any{"max_rows": 1})
	if !limited.Success || limited.Data["formula_count"] != float64(1) {
		t.Fatalf("row limit: %+v", limited)
	}
	missing := run("inspect_data", map[string]any{"sheet": "Unknown"})
	if missing.Success || missing.Error != `sheet "Unknown" not found; available sheets: Empty, FY & Research, Archive` {
		t.Fatalf("missing sheet: %+v", missing)
	}
	empty := run("inspect_data", map[string]any{"sheet": "Empty"})
	if empty.Success || empty.Error != "Excel worksheet has no rows" {
		t.Fatalf("empty sheet: %+v", empty)
	}
	sum := run("aggregate_data", map[string]any{"group_by": "Desk", "metric": "Amount", "function": "sum"})
	if !sum.Success || !strings.Contains(sum.Data["markdown_table"].(string), "20.00") {
		t.Fatalf("aggregation: %+v", sum)
	}
}
