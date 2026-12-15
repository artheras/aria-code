package main

import (
	"google.golang.org/genai"
	"strings"
)

// A UI action must be chosen after the model has had its own turn to read the
// previous observation. A fresh-looking ID in the same batch is not evidence
// the model has seen the result. The browser/desktop adapter still validates
// the live target and its own approval; this is not a replacement for either.
type uiSequence struct {
	observed map[string]bool
	seen     map[string]bool
}

func uiTool(name string) (server, action string, ok bool) {
	qualified, found := strings.CutPrefix(name, "mcp__")
	if !found {
		return "", "", false
	}
	server, action, found = strings.Cut(qualified, "__")
	if !found || server == "" {
		return "", "", false
	}
	switch action {
	case "browser_open", "browser_observe", "browser_click", "browser_fill",
		"browser_select", "browser_press", "browser_drag", "browser_batch",
		"browser_scroll", "browser_hover", "browser_history", "browser_tabs",
		"browser_close", "computer_observe", "computer_find", "computer_action", "computer_close":
		return server, action, true
	default:
		return "", "", false
	}
}

func uiObservation(action string) bool {
	return action == "browser_observe" || action == "computer_observe" || action == "computer_find"
}

func uiScopeKey(server, action string) string {
	if strings.HasPrefix(action, "computer_") {
		return server + ":computer"
	}
	return server + ":browser"
}

func (u *uiSequence) nextRound() {
	u.seen = make(map[string]bool)
}

func (u *uiSequence) check(name string) string {
	server, action, ok := uiTool(name)
	if !ok {
		return ""
	}
	key := uiScopeKey(server, action)
	if u.seen[server] {
		return "The UI call was not run: use one UI tool per model response, and read its result before choosing the next action."
	}
	u.seen[server] = true
	switch action {
	case "browser_click", "browser_fill", "browser_select", "browser_press",
		"browser_drag", "browser_batch", "browser_hover", "computer_action":
		if !u.observed[key] {
			return "The UI call was not run: first observe the current screen, then choose a visible target from that result in a separate response."
		}
	}
	// An unsuccessful action or a navigation may still have changed the UI.
	// Consume the observation before attempting any non-observation action.
	if !uiObservation(action) {
		delete(u.observed, key)
	}
	return ""
}

func (u *uiSequence) completed(name string, success bool) {
	server, action, ok := uiTool(name)
	if !ok || !uiObservation(action) {
		return
	}
	if u.observed == nil {
		u.observed = make(map[string]bool)
	}
	u.observed[uiScopeKey(server, action)] = success
}

func browserToolAllowed(name string) bool {
	_, action, ok := uiTool(name)
	return ok && strings.HasPrefix(action, "browser_")
}

func browserOnlyTools(tools []*genai.Tool) []*genai.Tool {
	var kept []*genai.FunctionDeclaration
	for _, tool := range tools {
		if tool != nil {
			for _, d := range tool.FunctionDeclarations {
				if d != nil && browserToolAllowed(d.Name) {
					kept = append(kept, d)
				}
			}
		}
	}
	if len(kept) == 0 {
		return nil
	}
	return []*genai.Tool{{FunctionDeclarations: kept}}
}
