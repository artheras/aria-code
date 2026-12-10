package main

import (
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
)

func TestParseXlsxCommand(t *testing.T) {
	got, err := parseXlsxCommand(`"finances/period data.MD" "new workbook.xlsx" --as-of "FY 2026"`)
	if err != nil || got.source != "finances/period data.MD" || got.output != "new workbook.xlsx" || got.asOf != "FY 2026" {
		t.Fatalf("%+v %v", got, err)
	}
	for _, raw := range []string{
		`"bad quote.md file.xlsx`,
		`source.xlsx dest.xlsx`,
		`source.md dest.txt`,
		`source.md dest.xlsx --period FY26`,
		`source.md dest.xlsx --as-of ""`,
		`source.md dest.xlsx trailing content extra`,
	} {
		if _, err := parseXlsxCommand(raw); err == nil {
			t.Errorf("accepted invalid input %q", raw)
		}
	}
}

func TestCreateOnlyChangeDoesNotReplaceConcurrentWriter(t *testing.T) {
	root := t.TempDir()
	sc, err := newScope(root, nil, nil, false)
	if err != nil {
		t.Fatal(err)
	}
	target := filepath.Join(sc.workspace, "report.xlsx")
	start := make(chan struct{})
	type outcome struct {
		content string
		result  toolResult
	}
	results := make(chan outcome, 2)
	var group sync.WaitGroup
	for _, content := range []string{"first complete file", "second complete file"} {
		group.Go(func() {
			<-start
			results <- outcome{content, applyChange(sc, fileChange{
				path: target, after: []byte(content), mode: 0600, createOnly: true,
			})}
		})
	}
	close(start)
	group.Wait()
	close(results)
	winner := ""
	for item := range results {
		if item.result.Success {
			if winner != "" {
				t.Fatal("multiple writers succeeded")
			}
			winner = item.content
		} else if !strings.Contains(item.result.Error, "already exists") {
			t.Fatal(item.result.Error)
		}
	}
	if data, err := os.ReadFile(target); err != nil || winner == "" || string(data) != winner {
		t.Fatalf("expected complete winner %q; got %q (%v)", winner, data, err)
	}
	if entries, err := os.ReadDir(root); err != nil || len(entries) != 1 {
		t.Fatalf("unexpected temporary files: %v (%v)", entries, err)
	}
}
