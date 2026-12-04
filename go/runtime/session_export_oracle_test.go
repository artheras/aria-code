// Legacy Go export behavior retained only as an independent migration oracle.
package main

import (
	"bytes"
	"encoding/csv"
	"encoding/json"
	"errors"
	"strings"
	"time"
	"unicode/utf8"
)

// JSON exports retain the complete legacy message array, including attachment
// blocks and unknown fields. Human-readable exports never print base64 images.
func oracleExportText(content any) (string, bool) {
	if text, ok := content.(string); ok {
		return text, false
	}
	if content == nil {
		return "", false
	}
	if blocks, ok := content.([]any); ok {
		var lines []string
		attachments := false
		for _, value := range blocks {
			block, ok := value.(map[string]any)
			if !ok {
				lines = append(lines, "[Unsupported content block; preserved in JSON export]")
				attachments = true
				continue
			}
			kind, _ := block["type"].(string)
			if kind == "text" || kind == "input_text" || kind == "output_text" {
				if text, ok := block["text"].(string); ok {
					lines = append(lines, text)
					continue
				}
			}
			attachments = true
			lines = append(lines, "["+kind+" attachment; preserved in JSON export]")
		}
		return strings.Join(lines, "\n"), attachments
	}
	body, err := json.Marshal(content)
	if err != nil {
		return "[Unsupported content; use JSON export]", true
	}
	return string(body), true
}

func oracleExportJSON(value any) (string, error) {
	var body bytes.Buffer
	encoder := json.NewEncoder(&body)
	encoder.SetEscapeHTML(false)
	encoder.SetIndent("", "  ")
	if err := encoder.Encode(value); err != nil {
		return "", err
	}
	return strings.TrimSuffix(body.String(), "\n"), nil
}

func oracleSessionExport(format string, messages []message, now time.Time) (body, extension, prefix string, err error) {
	format = strings.ToLower(strings.TrimSpace(format))
	if format == "" {
		format = "json"
	}
	extension, prefix = format, "aria_code_chat"
	switch format {
	case "json":
		if messages == nil {
			messages = []message{}
		}
		body, err = oracleExportJSON(messages)
	case "csv":
		var buffer bytes.Buffer
		writer := csv.NewWriter(&buffer)
		err = writer.Write([]string{"role", "content"})
		for _, m := range messages {
			text, _ := oracleExportText(m["content"])
			role, _ := m["role"].(string)
			if role == "" {
				role = "user"
			}
			if err == nil {
				err = writer.Write([]string{role, strings.ReplaceAll(text, "\n", " ")})
			}
		}
		writer.Flush()
		if err == nil {
			err = writer.Error()
		}
		body = strings.TrimSuffix(buffer.String(), "\n")
	case "md":
		lines := []string{"# Aria Code Chat Export — " + now.Format("2006-01-02 15:04") + "\n"}
		for _, m := range messages {
			label := "**Aria:**"
			if m["role"] == "user" {
				label = "**You:**"
			}
			text, _ := oracleExportText(m["content"])
			lines = append(lines, label+"\n"+text+"\n")
		}
		body = strings.Join(lines, "\n")
	case "sft":
		extension, prefix = "json", "aria_sft"
		pairs := []map[string]string{}
		for i := 0; i+1 < len(messages); i++ {
			if messages[i]["role"] != "user" || messages[i+1]["role"] != "assistant" {
				continue
			}
			user, userMedia := oracleExportText(messages[i]["content"])
			answer, answerMedia := oracleExportText(messages[i+1]["content"])
			user, answer = strings.TrimSpace(user), strings.TrimSpace(answer)
			// Text-only SFT cannot represent attachment-dependent examples.
			if !userMedia && !answerMedia && !oracleMessageHasAttachments(messages[i]) && !oracleMessageHasAttachments(messages[i+1]) && utf8.RuneCountInString(user) > 10 && utf8.RuneCountInString(answer) > 20 && !strings.HasPrefix(user, "Tool results:") {
				pairs = append(pairs, map[string]string{"instruction": user, "input": "", "output": answer, "source": "aria_cli_export", "timestamp": now.Format("2006-01-02")})
			}
			i++
		}
		if len(pairs) == 0 {
			err = errors.New("No user→assistant pairs to export")
			return
		}
		body, err = oracleExportJSON(pairs)
	case "ipynb":
		cells := []map[string]any{{"cell_type": "markdown", "metadata": map[string]any{}, "source": []string{"# Aria Code Chat Export — " + now.Format("2006-01-02 15:04") + "\n\n", "*(This notebook contains the conversation history. Math formulas and LaTeX will render natively here.)*"}}}
		for _, m := range messages {
			if m["role"] != "user" && m["role"] != "assistant" {
				continue
			}
			label := "**Aria:**\n\n"
			if m["role"] == "user" {
				label = "**You:**\n\n"
			}
			text, _ := oracleExportText(m["content"])
			cells = append(cells, map[string]any{"cell_type": "markdown", "metadata": map[string]any{}, "source": []string{label + text}})
		}
		body, err = oracleExportJSON(map[string]any{"cells": cells, "metadata": map[string]any{"kernelspec": map[string]string{"display_name": "Python 3", "language": "python", "name": "python3"}, "language_info": map[string]string{"name": "python"}}, "nbformat": 4, "nbformat_minor": 4})
	default:
		err = errors.New("native export formats: json, csv, md, sft, ipynb; diagnostic bundle remains available in the Python interface")
	}
	if err == nil && len(body) > 4<<20 {
		err = errors.New("export exceeds the native file tool's 4 MiB limit")
	}
	return
}

func oracleMessageHasAttachments(m message) bool {
	value := m["attachments"]
	if value == nil {
		return false
	}
	if items, ok := value.([]any); ok {
		return len(items) > 0
	}
	return true
}
