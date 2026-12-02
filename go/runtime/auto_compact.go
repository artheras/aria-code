package main

import (
	"context"
	"encoding/json"
	"fmt"
	"strings"
	"time"
	"unicode/utf8"

	"google.golang.org/genai"
)

// Auto-compact runs before a model turn when the history is both long and
// close to the context window. It is local: asking an already-full local
// model to summarise itself is how the turn fails. /compact still asks the
// model. The transcript in the session is left as it is.

const (
	defaultContextWindow    = 16384
	defaultCompactThreshold = 0.78
	autoCompactMinMessages  = 8
	autoCompactTail         = 8
)

func contextWindow(cfg config) int {
	if n := cfg.number("context_window", 0); n > 0 {
		return n
	}
	if n := cfg.number("num_ctx", 0); n > 0 {
		return n
	}
	return defaultContextWindow
}

func compactThreshold(cfg config) float64 {
	raw := defaultCompactThreshold
	switch value := cfg["auto_compact_threshold"].(type) {
	case float64:
		raw = value
	case int:
		raw = float64(value)
	}
	if raw < 0.50 {
		raw = 0.50
	}
	if raw > 0.95 {
		raw = 0.95
	}
	return raw
}

// estimateTextTokens mirrors Rust `engine::compact::estimate_tokens` (~3.5 chars/token).
func estimateTextTokens(text string) int {
	chars := utf8.RuneCountInString(text)
	if chars == 0 {
		return 0
	}
	return (chars*10 + 34) / 35
}

func shouldAutoCompact(contents []*genai.Content, prompt string, cfg config) bool {
	if !cfg.boolean("auto_compact_context", true) || len(contents) < autoCompactMinMessages {
		return false
	}
	window := contextWindow(cfg)
	tokens := estimateTokens(contents) + estimateTextTokens(prompt)
	return float64(tokens)/float64(window) >= compactThreshold(cfg)
}

func (s *server) maybeAutoCompact(turn, prompt string) bool {
	if !shouldAutoCompact(s.contents, prompt, s.cfg) {
		return false
	}
	before := estimateTokens(s.contents)
	var next []*genai.Content
	if s.scope != nil && s.scope.workspace != "" {
		if bridged, ok := nativeCompactContents(context.Background(), s.scope.workspace, s.contents, contextWindow(s.cfg), autoCompactTail); ok {
			next = bridged
		}
	}
	if next == nil {
		next = compactContents(s.contents)
	}
	if estimateTokens(next) >= before {
		return false
	}
	s.contents = next
	if s.snap.Metadata == nil {
		s.snap.Metadata = map[string]any{}
	}
	s.snap.Metadata["compacted_at"] = time.Now().UTC().Format(time.RFC3339)
	count := 0
	switch n := s.snap.Metadata["auto_compact_count"].(type) {
	case int:
		count = n
	case float64:
		count = int(n)
	}
	s.snap.Metadata["auto_compact_count"] = count + 1
	_ = s.emit("turn.status", turn, map[string]any{
		"state":   "auto_compact",
		"message": "Context was close to the window, so earlier turns were summarised locally",
	})
	return true
}

func nativeCompactContents(ctx context.Context, workspace string, contents []*genai.Content, maxTokens, keepRecent int) ([]*genai.Content, bool) {
	if len(contents) <= keepRecent {
		return nil, false
	}
	msgs := make([]map[string]any, 0, len(contents))
	for _, c := range contents {
		if c == nil {
			continue
		}
		for _, p := range c.Parts {
			if p != nil && (p.FunctionCall != nil || p.FunctionResponse != nil) {
				return nil, false
			}
		}
		role := "user"
		if c.Role == genai.RoleModel {
			role = "assistant"
		}
		msgs = append(msgs, map[string]any{
			"role":    role,
			"content": contentText(c),
		})
	}
	data, ok := runNativeWorkspaceTool(ctx, workspace, "compact", map[string]any{
		"messages":    msgs,
		"max_tokens":  maxTokens,
		"keep_recent": keepRecent,
	})
	if !ok {
		return nil, false
	}
	compacted, _ := data["compacted"].(bool)
	if !compacted {
		return nil, false
	}
	rawMsgs, ok := data["messages"].([]any)
	if !ok {
		return nil, false
	}
	out := make([]*genai.Content, 0, len(rawMsgs))
	for _, item := range rawMsgs {
		m, ok := item.(map[string]any)
		if !ok {
			continue
		}
		roleStr, _ := m["role"].(string)
		text, _ := m["content"].(string)
		var role genai.Role = genai.RoleUser
		if roleStr == "assistant" {
			role = genai.RoleModel
		}
		out = append(out, genai.NewContentFromText(text, role))
	}
	if len(out) == 0 {
		return nil, false
	}
	return out, true
}

func compactContents(contents []*genai.Content) []*genai.Content {
	evictStaleGenaiToolResults(contents)
	contents = compactToolPayloads(contents, autoCompactTail)
	if len(contents) <= autoCompactTail {
		return contents
	}
	cut := len(contents) - autoCompactTail
	for cut > 0 && contents[cut].Role != genai.RoleUser {
		cut--
	}
	if cut == 0 {
		return contents
	}
	head := []*genai.Content{
		genai.NewContentFromText("Summary of the conversation so far:\n\n"+summarizeDropped(contents[:cut]), genai.RoleUser),
		genai.NewContentFromText("Understood. I will continue from this summary.", genai.RoleModel),
	}
	return append(head, contents[cut:]...)
}

// compactToolPayloads truncates oversized tool outputs from older turns in the sliding window.
// Recent turns (last keepTail turns) are preserved in full. Older turns have heavy payloads
// (e.g. multi-kilobyte file reads or directory dumps) trimmed to lightweight summaries.
func compactToolPayloads(contents []*genai.Content, keepTail int) []*genai.Content {
	if len(contents) <= keepTail {
		return contents
	}
	cutoff := len(contents) - keepTail
	for i := 0; i < cutoff; i++ {
		content := contents[i]
		for _, part := range content.Parts {
			if part == nil || part.FunctionResponse == nil {
				continue
			}
			fnResp := part.FunctionResponse
			respMap := fnResp.Response
			if respMap != nil {
				for _, key := range []string{"content", "output", "stdout"} {
					if strVal, ok := respMap[key].(string); ok && len(strVal) > 600 {
						lines := strings.Count(strVal, "\n") + 1
						respMap[key] = fmt.Sprintf("[%d lines output previously received; compacted to save context tokens]", lines)
					}
				}
			}
		}
	}
	return contents
}

func summarizeDropped(contents []*genai.Content) string {
	var b strings.Builder
	for _, content := range contents {
		text := strings.Join(strings.Fields(contentText(content)), " ")
		if text == "" {
			continue
		}
		runes := []rune(text)
		if len(runes) > 240 {
			text = string(runes[:240]) + "…"
		}
		role := "Aria"
		if content.Role == genai.RoleUser {
			role = "User"
		}
		if b.Len() > 0 {
			b.WriteString("\n")
		}
		b.WriteString(role)
		b.WriteString(": ")
		b.WriteString(text)
		if b.Len() > 1600 {
			break
		}
	}
	return b.String()
}

// compactLoopContents performs local sliding-window and payload compaction
// inside a multi-round tool loop before the next model generation call.
func compactLoopContents(contents []*genai.Content, cfg config, emit func(string, map[string]any)) []*genai.Content {
	evictStaleGenaiToolResults(contents)
	if !shouldAutoCompact(contents, "", cfg) {
		return contents
	}
	before := estimateTokens(contents)
	next := compactContents(contents)
	if estimateTokens(next) >= before {
		return contents
	}
	if emit != nil {
		emit("turn.status", map[string]any{
			"state":   "auto_compact",
			"message": "Tool loop context neared window; older tool outputs were compacted locally",
		})
	}
	return next
}

// evictStaleGenaiToolResults replaces earlier read_file outputs superseded by a later
// read/write/edit on the same path, as well as earlier identical search/command outputs,
// with compact pointers so stale facts do not pollute model attention.
func evictStaleGenaiToolResults(contents []*genai.Content) int {
	const minEvictChars = 200
	type callMeta struct {
		name string
		path string
		args string
		turn int
	}
	type respLoc struct {
		turn int
		part *genai.Part
	}

	callsByID := map[string]callMeta{}
	priorReads := map[string][]respLoc{}
	priorReruns := map[string][]respLoc{}
	type pendingEvict struct {
		loc       respLoc
		label     string
		laterTool string
		laterTurn int
	}
	var pending []pendingEvict

	for turnIdx, c := range contents {
		if c == nil {
			continue
		}
		for _, p := range c.Parts {
			if p == nil {
				continue
			}
			if p.FunctionCall != nil {
				fc := p.FunctionCall
				rawArgs, _ := json.Marshal(fc.Args)
				path := ""
				if fc.Args != nil {
					if v, ok := fc.Args["path"].(string); ok {
						path = strings.TrimSpace(v)
					} else if v, ok := fc.Args["file_path"].(string); ok {
						path = strings.TrimSpace(v)
					}
				}
				meta := callMeta{
					name: fc.Name,
					path: path,
					args: string(rawArgs),
					turn: turnIdx,
				}
				if fc.ID != "" {
					callsByID[fc.ID] = meta
				}
				switch fc.Name {
				case "search_code", "glob_files", "list_files", "run_command", "bash":
					key := fc.Name + "|" + meta.args
					for _, prev := range priorReruns[key] {
						pending = append(pending, pendingEvict{
							loc:       prev,
							label:     fmt.Sprintf("%s (identical re-run)", fc.Name),
							laterTool: fc.Name,
							laterTurn: turnIdx,
						})
					}
				case "read_file", "write_file", "edit_file", "multi_edit":
					if path != "" {
						for _, prev := range priorReads[path] {
							pending = append(pending, pendingEvict{
								loc:       prev,
								label:     "read_file for " + path,
								laterTool: fc.Name,
								laterTurn: turnIdx,
							})
						}
						if fc.Name != "read_file" {
							delete(priorReads, path)
						}
					}
				}
			}
			if p.FunctionResponse != nil {
				fr := p.FunctionResponse
				meta, hasMeta := callsByID[fr.ID]
				name := fr.Name
				if name == "" && hasMeta {
					name = meta.name
				}
				loc := respLoc{turn: turnIdx, part: p}
				switch name {
				case "read_file":
					if meta.path != "" {
						priorReads[meta.path] = append(priorReads[meta.path], loc)
					}
				case "search_code", "glob_files", "list_files", "run_command", "bash":
					if hasMeta {
						key := name + "|" + meta.args
						priorReruns[key] = append(priorReruns[key], loc)
					}
				}
			}
		}
	}

	evicted := 0
	seen := map[*genai.Part]bool{}
	for _, item := range pending {
		if seen[item.loc.part] || item.loc.part.FunctionResponse == nil || item.loc.part.FunctionResponse.Response == nil {
			continue
		}
		seen[item.loc.part] = true
		respMap := item.loc.part.FunctionResponse.Response
		replaced := false
		for _, key := range []string{"content", "output", "stdout"} {
			if strVal, ok := respMap[key].(string); ok && len(strVal) > minEvictChars && !strings.HasPrefix(strVal, "[evicted stale ") {
				respMap[key] = fmt.Sprintf("[evicted stale %s: superseded by later %s at turn #%d]", item.label, item.laterTool, item.laterTurn)
				replaced = true
			}
		}
		if replaced {
			evicted++
		}
	}
	return evicted
}
