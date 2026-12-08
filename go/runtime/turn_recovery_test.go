package main

import (
	"testing"

	"google.golang.org/genai"
)

func TestTextToolCallsIgnoreQuotedExamples(t *testing.T) {
	if !looksLikeTextToolCalls("I will call it.\n<tool_call>\n{\"name\":\"read_file\"}\n</tool_call>") {
		t.Fatal("a written tool call should not count as a finished answer")
	}
	if !looksLikeTextToolCalls("default_api.read_file") {
		t.Fatal("default_api call syntax should be recovered")
	}
	for _, snippet := range []string{
		"Let me inspect.\n<function=read_file>{\"path\":\"main.go\"}</function>",
		"[TOOL_CALLS] [{\"name\":\"read_file\"}]",
		"<|python_tag|>read_file(path=\"main.go\")",
	} {
		if !looksLikeTextToolCalls(snippet) {
			t.Fatalf("expected text tool call detection for %q", snippet)
		}
	}
	if looksLikeTextToolCalls("The repo contains ```\n<tool_call>\n``` in a fixture.") {
		t.Fatal("a tool call inside a code span is an example, not a call")
	}
}

func TestPromptEchoIsOnlyAShortInstruction(t *testing.T) {
	if !looksLikePromptEcho(" Do not stop until all necessary actions have been performed.") {
		t.Fatal("a prompt continuation should be sent back")
	}
	if looksLikePromptEcho("Changed session.go.\n\nMake sure to run the tests before you commit.") {
		t.Fatal("a real answer that mentions a follow-up is not an echo")
	}
}

func TestPromoteBareJSONToolCalls(t *testing.T) {
	tools := []*genai.Tool{{FunctionDeclarations: []*genai.FunctionDeclaration{
		{Name: "read_file"},
		{Name: "list_files"},
	}}}
	cases := []struct {
		name string
		text string
		want []string
	}{
		{"object", `{"name":"read_file","arguments":{"path":"main.go"}}`, []string{"read_file"}},
		{"parameters", `{"name":"list_files","parameters":{"path":"."}}`, []string{"list_files"}},
		{"nested_function", `{"function":{"name":"read_file","arguments":{"path":"a.txt"}}}`, []string{"read_file"}},
		{"xml", "<tool_call>{\"name\":\"read_file\",\"arguments\":{\"path\":\"x\"}}</tool_call>", []string{"read_file"}},
		{"concat", `{"name":"read_file","arguments":{"path":"a"}}{"name":"list_files","arguments":{}}`, []string{"read_file", "list_files"}},
		{"fence", "```json\n{\"name\":\"read_file\",\"arguments\":{\"path\":\"z\"}}\n```", []string{"read_file"}},
		{"unknown_ignored", `{"name":"not_a_tool","arguments":{}}`, nil},
		{"prose_name_only", `{"name":"read_file"}`, nil},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			content := genai.NewContentFromText(tc.text, genai.RoleModel)
			got := promoteTextToolCalls(content, tools)
			if len(tc.want) == 0 {
				if len(got) != 0 {
					t.Fatalf("expected no promotion, got %#v", got)
				}
				return
			}
			if len(got) != len(tc.want) {
				t.Fatalf("got %d calls %#v, want %v", len(got), got, tc.want)
			}
			for i, name := range tc.want {
				if got[i].Name != name {
					t.Fatalf("call %d: got %q want %q", i, got[i].Name, name)
				}
			}
			if content.Parts[0].FunctionCall == nil {
				t.Fatal("content parts should be rewritten to function calls")
			}
		})
	}
	if !looksLikeTextToolCalls(`{"name":"read_file","arguments":{"path":"main.go"}}`) {
		t.Fatal("bare JSON tool call should look like text tool calls")
	}
	if looksLikeTextToolCalls(`Here is an example object {"name":"read_file","arguments":{"path":"x"}} in prose.`) {
		t.Fatal("prose that quotes a tool JSON object should not trigger recovery")
	}
}
