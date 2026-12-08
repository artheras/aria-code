package main

import (
	"strings"
	"testing"
)

func financeQuoteResult(content string) toolResult {
	return toolResult{Success: true, Data: map[string]any{
		"server": "arthera-finance", "tool": "financial_quote", "content": content,
	}}
}

func TestProvenanceEnvelopeBecomesASourcesNoteInEnglish(t *testing.T) {
	e := newTurnEvidence(t.TempDir())
	e.finished("mcp__arthera_finance__financial_quote", nil, financeQuoteResult(
		`{"success":true,"data":{"price":210.5},"provenance":{"source":"yfinance","as_of":"2026-12-08T01:00:00Z","stale":false,"verified":true,"market_quote":true,"trading":false}}`))
	answer := annotateProvenance(sanitizeModelAnswer("AAPL last traded at $210.50."), e)
	want := "AAPL last traded at $210.50.\n\nSources you can check (from this turn's tool results):\n" +
		"1. yfinance (financial_quote) | as of 2026-12-08T01:00:00Z | verified | market quote"
	if answer != want {
		t.Fatalf("got %q", answer)
	}
	if again := annotateProvenance(answer, e); again != answer {
		t.Fatal("note added twice")
	}
}

func TestChineseAnswerGetsAChineseSourcesNote(t *testing.T) {
	e := newTurnEvidence(t.TempDir())
	e.finished("mcp__arthera_finance__financial_quote", nil, financeQuoteResult(
		`{"success":true,"provenance":{"source":"yfinance","verified":true,"market_quote":true}}`))
	answer := annotateProvenance("苹果公司股价为 210.5 美元。", e)
	if !strings.Contains(answer, provenanceHeaderZH) || strings.Contains(answer, provenanceHeaderEN) {
		t.Fatal(answer)
	}
	if !strings.Contains(answer, "1. yfinance（financial_quote） | 已核实 | 市场报价") {
		t.Fatal(answer)
	}
}

func TestEnglishAnswerNeverGetsAChineseSourcesNote(t *testing.T) {
	e := newTurnEvidence(t.TempDir())
	e.finished("mcp__arthera_finance__financial_risk_metrics", nil, toolResult{Success: true, Data: map[string]any{
		"server":  "arthera-finance",
		"content": `{"success":true,"provenance":{"source":"caller-supplied equity","market_quote":false,"verified":false,"stale":true}}`,
	}})
	answer := annotateProvenance("Total return was 3%.", e)
	for _, r := range answer {
		if r >= 0x4E00 && r <= 0x9FFF {
			t.Fatalf("Chinese in an English note: %q", answer)
		}
	}
	if !strings.Contains(answer, "not verified | stale | not a market quote") {
		t.Fatal(answer)
	}
}

func TestNoEnvelopeMeansNoNote(t *testing.T) {
	e := newTurnEvidence(t.TempDir())
	e.finished("read_file", nil, toolResult{Success: true, Data: map[string]any{"content": "plain text"}})
	e.finished("mcp__x__y", nil, toolResult{Success: true, Data: map[string]any{"content": `{"success":true,"price":1}`}})
	if got := annotateProvenance("Done.", e); got != "Done." {
		t.Fatal(got)
	}
	if got := annotateProvenance("Done.", nil); got != "Done." {
		t.Fatal(got)
	}
}

func TestBuiltInQuantProvenanceAndRepeats(t *testing.T) {
	e := newTurnEvidence(t.TempDir())
	body := withQuantProvenance("gordon-growth-dcf", map[string]any{"success": true})
	for i := 0; i < 3; i++ {
		e.finished("dcf", nil, toolResult{Success: true, Data: body})
	}
	if len(e.provenance) != 1 {
		t.Fatalf("expected one deduplicated stamp, got %d", len(e.provenance))
	}
	answer := annotateProvenance("Enterprise value is 1,200.", e)
	if !strings.Contains(answer, "caller-supplied inputs (dcf) | method gordon-growth-dcf | verified | not a market quote") {
		t.Fatal(answer)
	}
}

func TestSourcesNoteIsCapped(t *testing.T) {
	e := newTurnEvidence(t.TempDir())
	for i := 0; i < provenanceNoteCap+2; i++ {
		e.provenance = append(e.provenance, provenanceStamp{source: "src" + string(rune('a'+i))})
	}
	answer := annotateProvenance("Summary.", e)
	if strings.Count(answer, "\n") != 2+provenanceNoteCap+1 || !strings.Contains(answer, "And 2 more source(s) not listed") {
		t.Fatal(answer)
	}
}

func TestBuiltInQuantSourceIsListedWithoutAnEnvelope(t *testing.T) {
	e := newTurnEvidence(t.TempDir())
	e.finished("dcf_valuation", nil, toolResult{Success: true, Data: map[string]any{"source": "aria-quant", "enterprise_value": 1200.0}})
	answer := annotateProvenance("The DCF gives an enterprise value of 1,200.", e)
	if !strings.Contains(answer, "1. aria-quant (dcf_valuation) | verified | not a market quote") {
		t.Fatal(answer)
	}
}
