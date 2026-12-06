package main

// Frozen pre-migration external decoder; test-only compatibility reference.
import (
	"bufio"
	"bytes"
	"encoding/json"
	"sort"
	"strings"
)

func oracleExtractExternalContentText(raw any) string {
	switch v := raw.(type) {
	case string:
		return strings.TrimSpace(v)
	case []any:
		var parts []string
		for _, item := range v {
			switch elem := item.(type) {
			case string:
				if t := strings.TrimSpace(elem); t != "" {
					parts = append(parts, t)
				}
			case map[string]any:
				if t, _ := elem["text"].(string); strings.TrimSpace(t) != "" {
					parts = append(parts, strings.TrimSpace(t))
				} else if t, _ := elem["input_text"].(string); strings.TrimSpace(t) != "" {
					parts = append(parts, strings.TrimSpace(t))
				} else if t, _ := elem["output_text"].(string); strings.TrimSpace(t) != "" {
					parts = append(parts, strings.TrimSpace(t))
				}
			}
		}
		return strings.Join(parts, "\n")
	}
	return ""
}

func oracleDecodeChatGPTConversationObject(conv map[string]any) (snapshot, bool) {
	mapping, ok := conv["mapping"].(map[string]any)
	if !ok || len(mapping) == 0 {
		return snapshot{}, false
	}

	var orderedIDs []string
	visited := map[string]bool{}
	cur, _ := conv["current_node"].(string)
	for cur != "" && !visited[cur] {
		visited[cur] = true
		orderedIDs = append(orderedIDs, cur)
		node, ok := mapping[cur].(map[string]any)
		if !ok {
			break
		}
		cur, _ = node["parent"].(string)
	}
	// Reverse to chronological order
	for i, j := 0, len(orderedIDs)-1; i < j; i, j = i+1, j-1 {
		orderedIDs[i], orderedIDs[j] = orderedIDs[j], orderedIDs[i]
	}
	if len(orderedIDs) == 0 {
		for k := range mapping {
			orderedIDs = append(orderedIDs, k)
		}
		sort.Strings(orderedIDs)
	}

	var msgs []message
	for _, id := range orderedIDs {
		node, ok := mapping[id].(map[string]any)
		if !ok {
			continue
		}
		msgObj, ok := node["message"].(map[string]any)
		if !ok || msgObj == nil {
			continue
		}
		author, _ := msgObj["author"].(map[string]any)
		role, _ := author["role"].(string)
		switch role {
		case "user", "assistant", "system":
		default:
			continue
		}
		contentObj, _ := msgObj["content"].(map[string]any)
		text := oracleExtractExternalContentText(contentObj["parts"])
		if text == "" {
			text = oracleExtractExternalContentText(contentObj["text"])
		}
		if text == "" {
			continue
		}
		msgs = append(msgs, message{"role": role, "content": text})
	}
	if len(msgs) == 0 {
		return snapshot{}, false
	}
	meta := map[string]any{"source": "chatgpt"}
	if title, _ := conv["title"].(string); strings.TrimSpace(title) != "" {
		meta["title"] = capText(strings.TrimSpace(title), 200)
	}
	return snapshot{Messages: msgs, Metadata: meta}, true
}

func oracleTryDecodeChatGPTExport(body []byte) (snapshot, bool) {
	if body[0] == '{' {
		var single map[string]any
		if err := json.Unmarshal(body, &single); err == nil {
			if snap, ok := oracleDecodeChatGPTConversationObject(single); ok {
				return snap, true
			}
		}
		return snapshot{}, false
	}
	if body[0] == '[' {
		var list []map[string]any
		if err := json.Unmarshal(body, &list); err == nil {
			for _, conv := range list {
				if snap, ok := oracleDecodeChatGPTConversationObject(conv); ok {
					return snap, true
				}
			}
		}
	}
	return snapshot{}, false
}

func oracleTryDecodeExternalJSONL(body []byte) (snapshot, bool) {
	scanner := bufio.NewScanner(bytes.NewReader(body))
	scanner.Buffer(make([]byte, 0, 64*1024), 4*1024*1024)

	var msgs []message
	detectedSource := ""
	for scanner.Scan() {
		line := bytes.TrimSpace(scanner.Bytes())
		if len(line) == 0 || line[0] != '{' {
			continue
		}
		var row map[string]any
		if err := json.Unmarshal(line, &row); err != nil {
			continue
		}
		rowType, _ := row["type"].(string)
		// Claude Code JSONL format: {"type":"user"|"assistant", "message":{"role":...,"content":...}}
		if msgObj, ok := row["message"].(map[string]any); ok && (rowType == "user" || rowType == "assistant") {
			role, _ := msgObj["role"].(string)
			if role == "" {
				role = rowType
			}
			text := oracleExtractExternalContentText(msgObj["content"])
			if text != "" && (role == "user" || role == "assistant" || role == "system") {
				msgs = append(msgs, message{"role": role, "content": text})
				if detectedSource == "" {
					detectedSource = "claude_code"
				}
			}
			continue
		}
		// Codex JSONL format: {"type":"response_item", "payload":{"role":...,"content":...}}
		if rowType == "response_item" {
			if payload, ok := row["payload"].(map[string]any); ok {
				role, _ := payload["role"].(string)
				text := oracleExtractExternalContentText(payload["content"])
				if text != "" && (role == "user" || role == "assistant" || role == "system") {
					msgs = append(msgs, message{"role": role, "content": text})
					if detectedSource == "" {
						detectedSource = "codex"
					}
				}
			}
			continue
		}
	}
	if len(msgs) == 0 {
		return snapshot{}, false
	}
	return snapshot{
		Messages: msgs,
		Metadata: map[string]any{"source": detectedSource},
	}, true
}
