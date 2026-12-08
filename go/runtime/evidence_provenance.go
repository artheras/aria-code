package main

// A tool result that carries a provenance envelope (financial-service stamps
// one on every result; Aria's own MCP quant tools stamp one too) says where
// its numbers came from, as of when, and whether the service stands behind
// them. That envelope only helped if the user opened the raw tool output. The
// closing answer now ends with a short "Sources you can check" note built from
// the envelopes of this turn, in the language of the answer, without the JSON.

import (
	"encoding/json"
	"fmt"
	"strconv"
	"strings"
)

const (
	provenanceHeaderEN = "Sources you can check (from this turn's tool results):"
	provenanceHeaderZH = "可核对的来源（来自本轮工具结果）："
	provenanceNoteCap  = 6
)

// provenanceStamp is the part of a provenance envelope worth showing.
type provenanceStamp struct {
	tool        string
	source      string
	method      string
	asOf        string
	verified    *bool
	stale       *bool
	marketQuote *bool
}

func (e *turnEvidence) rememberProvenance(tool string, result toolResult) {
	if e == nil || result.Data == nil {
		return
	}
	label := provenanceToolLabel(tool, result.Data)
	var found []map[string]any
	if prov, ok := result.Data["provenance"].(map[string]any); ok {
		found = append(found, prov)
	}
	if content, _ := result.Data["content"].(string); content != "" {
		if prov := provenanceInJSON(content); prov != nil {
			found = append(found, prov)
		}
	}
	if len(found) == 0 && result.Success {
		// The built-in quant tools (price_option, dcf_valuation, ...) stamp
		// source "aria-quant" but no envelope. They are deterministic
		// calculations on caller-supplied inputs, the same statement Aria's
		// MCP quant tools make in their envelope.
		if source, _ := result.Data["source"].(string); source == quantSource {
			verified, quote := true, false
			e.addProvenance(provenanceStamp{tool: label, source: quantSource, verified: &verified, marketQuote: &quote})
		}
	}
	for _, prov := range found {
		stamp := provenanceStamp{tool: label}
		stamp.source, _ = prov["source"].(string)
		stamp.method, _ = prov["method"].(string)
		stamp.asOf, _ = prov["as_of"].(string)
		stamp.verified = boolField(prov, "verified")
		stamp.stale = boolField(prov, "stale")
		stamp.marketQuote = boolField(prov, "market_quote")
		stamp.source = strings.TrimSpace(stamp.source)
		if stamp.source == "" && stamp.method == "" && stamp.verified == nil {
			continue
		}
		e.addProvenance(stamp)
	}
}

const quantSource = "aria-quant"

func (e *turnEvidence) addProvenance(stamp provenanceStamp) {
	if !e.hasProvenance(stamp) {
		e.provenance = append(e.provenance, stamp)
	}
}

func (e *turnEvidence) hasProvenance(stamp provenanceStamp) bool {
	for _, have := range e.provenance {
		if have.tool == stamp.tool && have.source == stamp.source && have.method == stamp.method &&
			have.asOf == stamp.asOf && sameBool(have.verified, stamp.verified) &&
			sameBool(have.stale, stamp.stale) && sameBool(have.marketQuote, stamp.marketQuote) {
			return true
		}
	}
	return false
}

func sameBool(a, b *bool) bool {
	if a == nil || b == nil {
		return a == b
	}
	return *a == *b
}

func boolField(m map[string]any, key string) *bool {
	if value, ok := m[key].(bool); ok {
		return &value
	}
	return nil
}

// provenanceInJSON returns the top-level provenance object of a JSON tool
// result, or nil when the text is not a JSON object with one.
func provenanceInJSON(content string) map[string]any {
	text := strings.TrimSpace(content)
	if !strings.HasPrefix(text, "{") {
		return nil
	}
	var body map[string]any
	if json.Unmarshal([]byte(text), &body) != nil {
		return nil
	}
	prov, _ := body["provenance"].(map[string]any)
	return prov
}

// provenanceToolLabel is the tool as the user knows it: the MCP tool name
// without the mcp__server__ prefix, or the recorded server tool.
func provenanceToolLabel(tool string, data map[string]any) string {
	if name, _ := data["tool"].(string); strings.TrimSpace(name) != "" {
		return strings.TrimSpace(name)
	}
	if strings.HasPrefix(tool, "mcp__") {
		if _, rest, ok := strings.Cut(strings.TrimPrefix(tool, "mcp__"), "__"); ok && rest != "" {
			return rest
		}
	}
	return tool
}

// provenanceLocaleZH follows the claim note's rule (PR #502): an answer that
// is predominantly Chinese gets the Chinese note, everything else English.
func provenanceLocaleZH(answer string) bool {
	latin, cjk := 0, 0
	for _, r := range answer {
		switch {
		case (r >= 'A' && r <= 'Z') || (r >= 'a' && r <= 'z'):
			latin++
		case r >= 0x4E00 && r <= 0x9FFF:
			cjk++
		}
	}
	return cjk > latin
}

func (s provenanceStamp) line(zh bool) string {
	var parts []string
	head := s.source
	if head == "" {
		head = s.tool
	}
	if s.tool != "" && s.tool != head {
		if zh {
			head += "（" + s.tool + "）"
		} else {
			head += " (" + s.tool + ")"
		}
	}
	parts = append(parts, head)
	if s.method != "" && s.method != s.tool {
		if zh {
			parts = append(parts, "方法 "+s.method)
		} else {
			parts = append(parts, "method "+s.method)
		}
	}
	if s.asOf != "" {
		if zh {
			parts = append(parts, "截至 "+s.asOf)
		} else {
			parts = append(parts, "as of "+s.asOf)
		}
	}
	if s.verified != nil {
		switch {
		case *s.verified && zh:
			parts = append(parts, "已核实")
		case *s.verified:
			parts = append(parts, "verified")
		case zh:
			parts = append(parts, "未核实")
		default:
			parts = append(parts, "not verified")
		}
	}
	if s.stale != nil && *s.stale {
		if zh {
			parts = append(parts, "数据可能过期")
		} else {
			parts = append(parts, "stale")
		}
	}
	if s.marketQuote != nil {
		switch {
		case *s.marketQuote && zh:
			parts = append(parts, "市场报价")
		case *s.marketQuote:
			parts = append(parts, "market quote")
		case zh:
			parts = append(parts, "不是市场报价")
		default:
			parts = append(parts, "not a market quote")
		}
	}
	// "|" rather than "·": the answer sanitizer drops spaces around
	// punctuation between CJK text or other punctuation.
	return strings.Join(parts, " | ")
}

// annotateProvenance appends the sources note to a closing answer when this
// turn received provenance envelopes. The model's words are left in place.
func annotateProvenance(answer string, evidence *turnEvidence) string {
	if evidence == nil || len(evidence.provenance) == 0 || strings.TrimSpace(answer) == "" {
		return answer
	}
	if strings.Contains(answer, provenanceHeaderEN) || strings.Contains(answer, provenanceHeaderZH) {
		return answer
	}
	zh := provenanceLocaleZH(answer)
	var b strings.Builder
	b.WriteString(strings.TrimRight(answer, "\n"))
	b.WriteString("\n\n")
	if zh {
		b.WriteString(provenanceHeaderZH)
	} else {
		b.WriteString(provenanceHeaderEN)
	}
	shown := evidence.provenance
	if len(shown) > provenanceNoteCap {
		shown = shown[:provenanceNoteCap]
	}
	for i, stamp := range shown {
		// Numbered items, not "- ": a dash is punctuation, and the sanitizer
		// joins "- " with following CJK text.
		fmt.Fprintf(&b, "\n%d. ", i+1)
		b.WriteString(stamp.line(zh))
	}
	if extra := len(evidence.provenance) - len(shown); extra > 0 {
		if zh {
			b.WriteString("\n另有 " + strconv.Itoa(extra) + " 个来源未列出")
		} else {
			b.WriteString("\nAnd " + strconv.Itoa(extra) + " more source(s) not listed")
		}
	}
	return b.String()
}
