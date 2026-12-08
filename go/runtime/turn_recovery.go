package main

import (
	"encoding/json"
	"regexp"
	"strings"

	"google.golang.org/genai"
)

// Local and small models often write a tool call, or continue the prompt, as
// their final answer. The Python loop asks once and then ends the turn
// incomplete (runtime/agent_loop.py). The native loop does the same so a
// plan that was never executed is not delivered as done.
//
// Some Ollama models (notably qwen2.5-coder) also emit tool calls as bare
// JSON in message.content instead of structured tool_calls (ollama#12174).
// extractTextToolCalls promotes those into real FunctionCalls so a stock
// ollama_url works without a sidecar proxy.

const (
	maxTextToolCallRetries = 2
	maxPromptEchoRetries   = 1
	promptEchoMaxChars     = 240
	textToolCallDirective  = "Your last reply wrote tool calls (or tool results) as text. None of them were executed and no files were changed. Do not write calls or results out as text: call the tools through function calling, and only report results you actually received."
	promptEchoDirective    = "Your last reply was an instruction, not an answer: it reads like a continuation of the prompt, and the task is not finished. Carry on with the user's request — call the tools you need. When the work is actually done, reply with what you changed and how you checked it."
)

var (
	codeSpan     = regexp.MustCompile("(?s)```.*?(?:```|\\z)|`[^`\n]*`")
	textToolCall = regexp.MustCompile("(?m)<tool_call>|<function=\\w+>|\\[TOOL_CALLS\\]|<\\|python_tag\\|>|<｜tool▁calls▁begin｜>|\\bdefault_api[:.]\\w|^#{2,3} ?Tool Results\\b|^### \\[\\w+\\] (?:✓ Success|❌ Error)")
	toolCallXML  = regexp.MustCompile(`(?s)<tool_call>\s*(.*?)\s*</tool_call>`)
	toolFence    = regexp.MustCompile("(?s)```(?:json)?\\s*(.*?)```")
	promptEcho   = regexp.MustCompile(`(?i)^(?:do not stop|don't stop|if you are (?:finished|done)|if the task is|continue (?:using|with|the task)|use (?:the )?tools|you (?:must|should) (?:continue|now)|make sure (?:to|you)|remember to)\b|\b(?:necessary actions|your final (?:response|answer)|describe your findings|continue using tools|\d+-\d+ sentences)\b`)
)

func withoutCodeSpans(text string) string { return codeSpan.ReplaceAllString(text, "") }

func looksLikeTextToolCalls(text string) bool {
	if text == "" {
		return false
	}
	if textToolCall.MatchString(withoutCodeSpans(text)) {
		return true
	}
	// Bare JSON tool calls (Ollama qwen2.5-coder) have no XML markers.
	// Only treat mostly-JSON replies as calls so prose that quotes an example
	// object is not sent back through the recovery loop.
	stripped := strings.TrimSpace(withoutCodeSpans(text))
	if stripped == "" || (stripped[0] != '{' && stripped[0] != '[') {
		return false
	}
	return len(extractTextToolCalls(stripped, nil)) > 0
}

func looksLikePromptEcho(text string) bool {
	stripped := strings.TrimSpace(text)
	if stripped == "" || len(stripped) > promptEchoMaxChars || strings.Contains(stripped, "\n\n") {
		return false
	}
	return promptEcho.MatchString(withoutCodeSpans(stripped))
}

// toolNameSet collects declared function names. An empty set means "accept any
// name that looks like a tool call object" (used only for detection).
func toolNameSet(tools []*genai.Tool) map[string]bool {
	names := map[string]bool{}
	for _, tool := range tools {
		if tool == nil {
			continue
		}
		for _, decl := range tool.FunctionDeclarations {
			if decl != nil && decl.Name != "" {
				names[decl.Name] = true
			}
		}
	}
	return names
}

// extractTextToolCalls promotes tool-call JSON written into assistant text into
// structured FunctionCalls. When allowed is non-empty, only those names count.
func extractTextToolCalls(text string, allowed map[string]bool) []*genai.FunctionCall {
	text = strings.TrimSpace(text)
	if text == "" {
		return nil
	}
	var candidates []string
	if matches := toolCallXML.FindAllStringSubmatch(text, -1); len(matches) > 0 {
		for _, m := range matches {
			candidates = append(candidates, m[1])
		}
	} else if fences := toolFence.FindAllStringSubmatch(text, -1); len(fences) > 0 {
		for _, m := range fences {
			candidates = append(candidates, m[1])
		}
	} else {
		candidates = []string{text}
	}
	var calls []*genai.FunctionCall
	seen := map[string]bool{}
	for _, candidate := range candidates {
		for _, obj := range jsonObjects(candidate) {
			for _, call := range parseToolCallValue(obj, allowed) {
				key := call.Name + "\x00" + mustJSON(call.Args)
				if seen[key] {
					continue
				}
				seen[key] = true
				calls = append(calls, call)
			}
		}
	}
	return calls
}

func mustJSON(v any) string {
	b, err := json.Marshal(v)
	if err != nil {
		return ""
	}
	return string(b)
}

func jsonObjects(text string) []any {
	var out []any
	for i := 0; i < len(text); {
		if text[i] == '{' || text[i] == '[' {
			dec := json.NewDecoder(strings.NewReader(text[i:]))
			dec.UseNumber()
			var v any
			if err := dec.Decode(&v); err == nil {
				out = append(out, v)
				i += int(dec.InputOffset())
				continue
			}
		}
		i++
	}
	return out
}

func parseToolCallValue(v any, allowed map[string]bool) []*genai.FunctionCall {
	switch n := v.(type) {
	case []any:
		var out []*genai.FunctionCall
		for _, item := range n {
			out = append(out, parseToolCallValue(item, allowed)...)
		}
		return out
	case map[string]any:
		if call := parseToolCallObject(n, allowed); call != nil {
			return []*genai.FunctionCall{call}
		}
	}
	return nil
}

func parseToolCallObject(obj map[string]any, allowed map[string]bool) *genai.FunctionCall {
	name, args, ok := toolCallFields(obj)
	if !ok {
		return nil
	}
	if len(allowed) > 0 && !allowed[name] {
		return nil
	}
	if args == nil {
		args = map[string]any{}
	}
	return &genai.FunctionCall{Name: name, Args: args}
}

func toolCallFields(obj map[string]any) (string, map[string]any, bool) {
	if nested, ok := obj["function"].(map[string]any); ok {
		return toolCallFields(nested)
	}
	name, _ := obj["name"].(string)
	if name == "" {
		if fn, ok := obj["function"].(string); ok {
			name = fn
		}
	}
	name = strings.TrimSpace(name)
	if name == "" {
		return "", nil, false
	}
	rawArgs, hasArgs := obj["arguments"]
	if !hasArgs {
		rawArgs, hasArgs = obj["parameters"]
	}
	// Require an arguments/parameters field so prose like {"name":"John"} is ignored.
	if !hasArgs {
		return "", nil, false
	}
	args, ok := coerceToolArgs(rawArgs)
	if !ok {
		return "", nil, false
	}
	return name, args, true
}

func coerceToolArgs(raw any) (map[string]any, bool) {
	switch v := raw.(type) {
	case nil:
		return map[string]any{}, true
	case map[string]any:
		return v, true
	case string:
		trimmed := strings.TrimSpace(v)
		if trimmed == "" || trimmed == "null" {
			return map[string]any{}, true
		}
		var args map[string]any
		if err := json.Unmarshal([]byte(trimmed), &args); err != nil || args == nil {
			return map[string]any{"_raw": v}, true
		}
		return args, true
	default:
		return nil, false
	}
}

// promoteTextToolCalls rewrites a model content that only has text into
// FunctionCall parts when the text is bare tool-call JSON for allowed tools.
func promoteTextToolCalls(content *genai.Content, tools []*genai.Tool) []*genai.FunctionCall {
	if content == nil {
		return nil
	}
	for _, part := range content.Parts {
		if part != nil && part.FunctionCall != nil {
			return nil // already structured
		}
	}
	allowed := toolNameSet(tools)
	if len(allowed) == 0 {
		return nil
	}
	calls := extractTextToolCalls(contentText(content), allowed)
	if len(calls) == 0 {
		return nil
	}
	parts := make([]*genai.Part, 0, len(calls))
	for _, call := range calls {
		parts = append(parts, &genai.Part{FunctionCall: call})
	}
	content.Parts = parts
	return calls
}
