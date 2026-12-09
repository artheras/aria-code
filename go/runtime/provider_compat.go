package main

// Vertex's Chat Completions API is the existing CLI-login route. Preserve that
// contract during migration, including fragmented calls and opaque signatures.
import (
	"bufio"
	"bytes"
	"context"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"regexp"
	"sort"
	"strings"
	"sync"
	"time"

	"google.golang.org/genai"
)

type openAIProvider struct {
	cfg      config
	model    string
	mu       sync.Mutex
	client   *http.Client
	endpoint string
	// declared is a user-declared provider (provider_declared.go); nil for
	// Vertex's Chat Completions route.
	declared *declaredProvider
}

var errNoVisibleCompletion = errors.New("model returned no visible response or tool call")

func googleModelProvider(c config) modelProvider {
	model := c.text("model", "gemini-3.8-flash")
	options := googleClientConfig(c)
	backend := strings.ToLower(strings.TrimSpace(c.text("local_provider", "google")))
	compat := options.Backend == genai.BackendVertexAI && !hasDefaultCredentials() && (backend == "google" || backend == "gemini")
	compat = compat || strings.Contains(model, "-maas") || strings.HasPrefix(strings.TrimPrefix(model, "google/"), "gemma-")
	if c.text("google_protocol", "") == "chat-completions" {
		compat = true
	}
	if c.text("google_protocol", "") == "generate-content" {
		compat = false
	}
	if compat {
		return &openAIProvider{cfg: c, model: model}
	}
	return &googleProvider{cfg: c, model: model}
}

func (p *openAIProvider) connection(ctx context.Context) (*http.Client, string, error) {
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.client != nil {
		return p.client, p.endpoint, nil
	}
	if d := p.declared; d != nil {
		transport := modelTransport(d.loopbackOnly)
		transport.ResponseHeaderTimeout = d.Timeout
		endpoint := d.endpoint()
		if p.cfg.boolean("local_only", false) && !isLocalEndpoint(endpoint) {
			return nil, "", fmt.Errorf("local-only mode is active: refusing external connection to %s", endpoint)
		}
		p.client, p.endpoint = &http.Client{Transport: transport}, endpoint
		if d.loopbackOnly {
			p.client.CheckRedirect = rejectModelRedirect
		}
		return p.client, p.endpoint, nil
	}
	options, err := googleHTTPOptions(ctx, p.cfg)
	if err != nil {
		return nil, "", err
	}
	if options.Backend != genai.BackendVertexAI {
		return nil, "", errors.New("Vertex Chat Completions requires a Google Cloud identity")
	}
	// IDs become URL path components; reject separators rather than allowing
	// a configuration value to change the authenticated destination.
	if !validID.MatchString(options.Project) || !validID.MatchString(options.Location) {
		return nil, "", errors.New("a valid Google Cloud project and location are required")
	}
	host := "aiplatform.googleapis.com"
	if options.Location != "global" {
		host = options.Location + "-" + host
	}
	p.endpoint = "https://" + host + "/v1/projects/" + url.PathEscape(options.Project) + "/locations/" + url.PathEscape(options.Location) + "/endpoints/openapi/chat/completions"
	if p.cfg.boolean("local_only", false) && !isLocalEndpoint(p.endpoint) {
		return nil, "", fmt.Errorf("local-only mode is active: refusing external connection to %s", p.endpoint)
	}
	p.client = options.HTTPClient
	return p.client, p.endpoint, nil
}

func compactToolResponseForLocal(raw string) string {
	if len(raw) <= 1500 {
		return raw
	}
	var m map[string]any
	if err := json.Unmarshal([]byte(raw), &m); err == nil {
		changed := false
		for k, v := range m {
			if s, ok := v.(string); ok && len(s) > 800 {
				m[k] = s[:400] + fmt.Sprintf("\n... [truncated %d bytes for local context] ...\n", len(s)-600) + s[len(s)-200:]
				changed = true
			}
		}
		if changed {
			if compacted, err := json.Marshal(m); err == nil {
				return string(compacted)
			}
		}
	}
	return raw[:400] + fmt.Sprintf("\n... [truncated %d bytes for local context] ...\n", len(raw)-600) + raw[len(raw)-200:]
}

func openAIMessages(contents []*genai.Content, system string, isLocal ...bool) ([]map[string]any, error) {
	messages := []map[string]any{{"role": "system", "content": system}}
	type pendingCall struct{ id, name string }
	var pending []pendingCall
	for i, content := range contents {
		if content == nil {
			return nil, errors.New("invalid nil provider content")
		}
		var text strings.Builder
		var blocks []map[string]any
		calls := []map[string]any{}
		responses := []map[string]any{}
		for j, part := range content.Parts {
			if part == nil {
				continue
			}
			if !part.Thought {
				text.WriteString(part.Text)
				if part.Text != "" {
					blocks = append(blocks, map[string]any{"type": "text", "text": part.Text})
				}
			}
			if call := part.FunctionCall; call != nil {
				args, err := json.Marshal(call.Args)
				if err != nil {
					return nil, err
				}
				id := call.ID
				if id == "" {
					id = fmt.Sprintf("native_%d_%d", i, j)
				}
				value := map[string]any{"id": id, "type": "function", "function": map[string]any{"name": call.Name, "arguments": string(args)}}
				if len(part.ThoughtSignature) > 0 {
					value["extra_content"] = map[string]any{"google": map[string]any{"thought_signature": base64.StdEncoding.EncodeToString(part.ThoughtSignature)}}
				}
				calls = append(calls, value)
				pending = append(pending, pendingCall{id, call.Name})
			}
			if response := part.FunctionResponse; response != nil {
				id := response.ID
				match := -1
				for k, call := range pending {
					if (id != "" && call.id == id) || (id == "" && call.name == response.Name) {
						id = call.id
						match = k
						break
					}
				}
				if match < 0 {
					return nil, errors.New("tool response does not match a pending call")
				}
				pending = append(pending[:match], pending[match+1:]...)
				body, err := json.Marshal(response.Response)
				if err != nil {
					return nil, err
				}
				contentStr := string(body)
				if len(isLocal) > 0 && isLocal[0] && i < len(contents)-2 && len(contentStr) > 1500 {
					contentStr = compactToolResponseForLocal(contentStr)
				}
				responses = append(responses, map[string]any{"role": "tool", "tool_call_id": id, "content": contentStr})
			}
			if data := part.InlineData; data != nil {
				if !strings.HasPrefix(data.MIMEType, "image/") {
					return nil, errors.New("Chat Completions requires a native adapter for this attachment MIME type")
				}
				blocks = append(blocks, map[string]any{"type": "image_url", "image_url": map[string]any{"url": "data:" + data.MIMEType + ";base64," + base64.StdEncoding.EncodeToString(data.Data)}})
			}
			if data := part.FileData; data != nil {
				if !strings.HasPrefix(data.MIMEType, "image/") {
					return nil, errors.New("Chat Completions requires a native adapter for this attachment MIME type")
				}
				blocks = append(blocks, map[string]any{"type": "image_url", "image_url": map[string]any{"url": data.FileURI}})
			}
		}
		if len(calls) > 0 || len(blocks) > 0 {
			role := "user"
			if content.Role == "model" {
				role = "assistant"
			}
			value := map[string]any{"role": role, "content": text.String()}
			if len(blocks) > 0 && (len(blocks) != 1 || blocks[0]["type"] != "text") {
				value["content"] = blocks
			}
			if len(calls) > 0 {
				value["tool_calls"] = calls
			}
			messages = append(messages, value)
		}
		messages = append(messages, responses...)
	}
	return messages, nil
}

type completionCall struct {
	Index    int    `json:"index"`
	ID       string `json:"id"`
	Function struct {
		Name      string `json:"name"`
		Arguments string `json:"arguments"`
	} `json:"function"`
	Extra struct {
		Google struct {
			Signature string `json:"thought_signature"`
		} `json:"google"`
	} `json:"extra_content"`
}
type completionDelta struct {
	Content          string           `json:"content"`
	ReasoningContent string           `json:"reasoning_content"`
	Reasoning        string           `json:"reasoning"`
	Calls            []completionCall `json:"tool_calls"`
}
type completionEvent struct {
	Choices []struct {
		Index   int             `json:"index"`
		Delta   completionDelta `json:"delta"`
		Message completionDelta `json:"message"`
		Finish  *string         `json:"finish_reason"`
	} `json:"choices"`
	Error *struct {
		Message string `json:"message"`
	} `json:"error"`
	Usage *tokenCounts `json:"usage"`
}

// tokenCounts is the usage object of a Chat Completions response; streams
// send it in the last event when stream_options.include_usage is set.
type tokenCounts struct {
	PromptTokens     int64 `json:"prompt_tokens"`
	CompletionTokens int64 `json:"completion_tokens"`
	Details          *struct {
		ReasoningTokens int64 `json:"reasoning_tokens"`
	} `json:"completion_tokens_details"`
}

var trailingCommaRegex = regexp.MustCompile(`,(\s*[}\]])`)

func parseJSONArguments(raw string, target *map[string]any) error {
	raw = strings.TrimSpace(raw)
	if raw == "" || raw == "null" {
		return nil
	}
	if err := json.Unmarshal([]byte(raw), target); err == nil && *target != nil {
		return nil
	}
	cleaned := raw
	if start := strings.Index(cleaned, "{"); start != -1 {
		if end := strings.LastIndex(cleaned, "}"); end != -1 && end >= start {
			cleaned = cleaned[start : end+1]
		}
	}
	if err := json.Unmarshal([]byte(cleaned), target); err == nil && *target != nil {
		return nil
	}
	fixed := trailingCommaRegex.ReplaceAllString(cleaned, "$1")
	if err := json.Unmarshal([]byte(fixed), target); err == nil && *target != nil {
		return nil
	}
	return errors.New("tool call arguments are not a complete JSON object")
}

// A stream is not executable until every call's arguments have been parsed and
// the server sends a completion marker. An EOF halfway through a call is an error.
func parseCompletions(r io.Reader, streaming bool, emit func(string), usage ...*tokenCounts) (*genai.Content, error) {
	content := &genai.Content{Role: "model"}
	calls := map[int]*completionCall{}
	bytesRead := 0
	finished := false
	filter := &thoughtStreamFilter{}
	// With stream_options.include_usage the usage event comes after the
	// finish_reason; keep reading for it until [DONE] or the stream ends.
	wantUsage := len(usage) > 0 && usage[0] != nil
	done, gotUsage := false, false
	consume := func(body []byte) error {
		if bytes.Equal(bytes.TrimSpace(body), []byte("[DONE]")) {
			finished, done = true, true
			return nil
		}
		var event completionEvent
		if err := json.Unmarshal(body, &event); err != nil {
			return errors.New("invalid Chat Completions event")
		}
		if event.Error != nil {
			return errors.New("model stream reported an API error")
		}
		if event.Usage != nil && wantUsage {
			*usage[0] = *event.Usage
			gotUsage = true
		}
		for _, choice := range event.Choices {
			if choice.Index != 0 {
				continue
			}
			delta := choice.Delta
			if !streaming {
				delta = choice.Message
				finished = true
			}

			// Filter embedded <think>...</think> blocks and decouple reasoning:
			// delta.ReasoningContent / delta.Reasoning are private model thoughts (DeepSeek-R1 / QwQ)
			// and are never emitted as visible text.
			if delta.Content != "" {
				text := delta.Content
				if streaming {
					text = filter.Feed(delta.Content)
				} else if strings.Contains(text, "<think>") {
					_, text = splitThinkingContent(text)
				}
				if text != "" {
					content.Parts = append(content.Parts, &genai.Part{Text: text})
					emit(text)
				}
			}
			for n, call := range delta.Calls {
				index := call.Index
				if !streaming {
					index = n
				}
				if index < 0 || index >= 32 {
					return errors.New("tool call index exceeds native batch limit")
				}
				acc := calls[index]
				if acc == nil {
					acc = &completionCall{}
					calls[index] = acc
				}
				acc.ID += call.ID
				acc.Function.Name += call.Function.Name
				acc.Function.Arguments += call.Function.Arguments
				if call.Extra.Google.Signature != "" {
					acc.Extra.Google.Signature += call.Extra.Google.Signature
				}
			}
			if choice.Finish != nil {
				switch *choice.Finish {
				case "stop", "tool_calls":
					finished = true
				case "length":
					return errors.New("model output was truncated at its token limit")
				case "content_filter":
					return errors.New("model output was blocked by its content filter")
				}
			}
		}
		return nil
	}
	if !streaming {
		body, err := io.ReadAll(io.LimitReader(r, 4<<20+1))
		if err != nil {
			return content, err
		}
		if len(body) > 4<<20 {
			return content, errors.New("model response exceeds 4 MiB")
		}
		if err := consume(body); err != nil {
			return content, err
		}
	} else {
		scanner := bufio.NewScanner(r)
		scanner.Buffer(make([]byte, 4096), 1<<20)
		var data []byte
		flush := func() error {
			if len(data) == 0 {
				return nil
			}
			err := consume(data)
			data = nil
			return err
		}
		for scanner.Scan() {
			line := scanner.Text()
			bytesRead += len(line)
			if bytesRead > 4<<20 {
				return content, errors.New("model response exceeds 4 MiB")
			}
			if line == "" {
				if err := flush(); err != nil {
					return content, err
				}
				if finished && (!wantUsage || done || gotUsage) {
					break
				}
				continue
			}
			if strings.HasPrefix(line, "data:") {
				if len(data) > 0 {
					data = append(data, '\n')
				}
				data = append(data, strings.TrimPrefix(strings.TrimPrefix(line, "data:"), " ")...)
			}
		}
		if err := scanner.Err(); err != nil {
			return content, err
		}
		if err := flush(); err != nil {
			return content, err
		}
		if trailing := filter.Flush(); trailing != "" {
			content.Parts = append(content.Parts, &genai.Part{Text: trailing})
			emit(trailing)
		}
	}
	if !finished {
		return content, errors.New("model stream ended before completion")
	}
	indices := make([]int, 0, len(calls))
	for i := range calls {
		indices = append(indices, i)
	}
	sort.Ints(indices)
	ids := map[string]bool{}
	// Validate the entire batch first: no partial call is returned on errors.
	parts := []*genai.Part{}
	for _, index := range indices {
		call := calls[index]
		args := map[string]any{}
		if call.Function.Name == "" {
			return content, errors.New("tool call is missing its name")
		}
		rawArgs := strings.TrimSpace(call.Function.Arguments)
		if rawArgs != "" && rawArgs != "null" {
			if err := parseJSONArguments(rawArgs, &args); err != nil || args == nil {
				return content, errors.New("tool call arguments are not a complete JSON object")
			}
		}
		if call.ID == "" {
			id, err := newID()
			if err != nil {
				return content, err
			}
			call.ID = "native_" + id
		}
		if ids[call.ID] {
			return content, errors.New("model returned duplicate tool call IDs")
		}
		ids[call.ID] = true
		part := &genai.Part{FunctionCall: &genai.FunctionCall{ID: call.ID, Name: call.Function.Name, Args: args}}
		if signature := call.Extra.Google.Signature; signature != "" {
			value, err := base64.StdEncoding.DecodeString(signature)
			if err != nil {
				return content, errors.New("invalid Google tool signature")
			}
			part.ThoughtSignature = value
		}
		parts = append(parts, part)
	}
	content.Parts = append(content.Parts, parts...)
	if !visibleOrCalls(content) {
		return content, errNoVisibleCompletion
	}
	return content, nil
}

func (p *openAIProvider) isLocal() bool {
	if p.declared != nil {
		id := strings.ToLower(p.declared.ID)
		if id == "ollama" || id == "vllm" || id == "llamacpp" || id == "local" {
			return true
		}
		if strings.Contains(p.declared.BaseURL, "127.0.0.1") || strings.Contains(p.declared.BaseURL, "localhost") {
			return true
		}
	}
	lp := strings.ToLower(p.cfg.text("local_provider", ""))
	return lp == "ollama" || lp == "vllm" || lp == "llamacpp" || lp == "local"
}

func (p *openAIProvider) Generate(ctx context.Context, contents []*genai.Content, system string, tools []*genai.Tool, emit func(string)) (*genai.Content, error) {
	safe := (&googleProvider{cfg: p.cfg}).safeError
	label := "Google Chat Completions"
	if p.declared != nil {
		safe, label = p.declared.redact, p.declared.Name
	}
	client, endpoint, err := p.connection(ctx)
	if err != nil {
		return nil, safe(err)
	}
	messages, err := openAIMessages(contents, system, p.isLocal())
	if err != nil {
		return nil, err
	}
	model := p.model
	if p.declared != nil && p.declared.ID == "ollama" {
		model, err = requireOllamaModel(ctx, p.declared, model)
		if err != nil {
			return nil, err
		}
	} else if p.declared != nil && p.declared.loopbackOnly {
		if err := requireCompatibleLocalModel(ctx, p.declared, model); err != nil {
			return nil, err
		}
	}
	if p.declared == nil && !strings.Contains(model, "/") {
		model = "google/" + model
	}
	maxTokens := p.cfg.number("max_output_tokens", 32768)
	temp := 0.7
	if p.isLocal() {
		temp = 0.2
	}
	if temperature, ok := p.cfg["temperature"].(float64); ok {
		temp = temperature
	}
	payload := map[string]any{"model": model, "messages": messages, "stream": true, "temperature": temp, "max_tokens": maxTokens}
	if p.isLocal() {
		numCtx := p.cfg.number("num_ctx", 16384)
		if numCtx <= 0 {
			numCtx = 16384
		}
		rp := 1.1
		if val, ok := p.cfg["repeat_penalty"].(float64); ok && val > 0 {
			rp = val
		}
		topP := 0.9
		if val, ok := p.cfg["top_p"].(float64); ok && val > 0 {
			topP = val
		}
		payload["options"] = map[string]any{
			"num_ctx":        numCtx,
			"repeat_penalty": rp,
			"top_p":          topP,
		}
	}
	if p.cfg.boolean("stream_usage", true) {
		payload["stream_options"] = map[string]any{"include_usage": true}
	}
	declarations := []map[string]any{}
	for _, tool := range tools {
		for _, d := range tool.FunctionDeclarations {
			// For local models (Ollama, vLLM, llama.cpp):
			// Skip multi_edit: small models struggle with nested replace arrays.
			// edit_file provides a reliable, direct single-replacement interface.
			if p.isLocal() && d.Name == "multi_edit" {
				continue
			}
			schema := d.ParametersJsonSchema
			if schema == nil {
				schema = d.Parameters
			}
			declarations = append(declarations, map[string]any{"type": "function", "function": map[string]any{"name": d.Name, "description": d.Description, "parameters": schema}})
		}
	}
	if len(declarations) > 0 {
		payload["tools"] = declarations
		payload["tool_choice"] = "auto"
	}
	body, err := json.Marshal(payload)
	if err != nil {
		return nil, err
	}
	reauthorized := false
	strippedStreamOptions := false
	for attempt := 0; attempt < 4; attempt++ {
		req, err := http.NewRequestWithContext(ctx, http.MethodPost, endpoint, bytes.NewReader(body))
		if err != nil {
			return nil, err
		}
		if p.declared != nil {
			headers, err := p.declared.headers(ctx, reauthorized)
			if err != nil {
				return nil, safe(err)
			}
			req.Header = headers
		}
		req.Header.Set("Content-Type", "application/json")
		req.Header.Set("Accept", "text/event-stream")
		response, err := client.Do(req)
		if err != nil {
			return nil, safe(err)
		}
		var content *genai.Content
		retry := false
		visible := false
		if response.StatusCode == http.StatusUnauthorized && p.declared != nil && p.declared.Auth != nil && !reauthorized {
			// A command-issued token may have expired: fetch a new one once.
			io.Copy(io.Discard, io.LimitReader(response.Body, 65536))
			response.Body.Close()
			reauthorized = true
			attempt--
			continue
		}
		if response.StatusCode == http.StatusBadRequest && p.declared != nil && (payload["stream_options"] != nil || payload["options"] != nil) && (!strippedStreamOptions || payload["options"] != nil) {
			// Local servers (llama.cpp, older vLLM/LM Studio) may reject stream_options or options.
			io.Copy(io.Discard, io.LimitReader(response.Body, 65536))
			response.Body.Close()
			delete(payload, "stream_options")
			delete(payload, "options")
			if nextBody, marshalErr := json.Marshal(payload); marshalErr == nil {
				body = nextBody
				strippedStreamOptions = true
				attempt--
				continue
			}
		}
		if response.StatusCode != http.StatusOK {
			// Do not expose reflected bodies or credentials in public events.
			io.Copy(io.Discard, io.LimitReader(response.Body, 65536))
			err = fmt.Errorf("%s returned HTTP %d", label, response.StatusCode)
			retry = response.StatusCode == 429 || response.StatusCode == 500 || response.StatusCode == 503 || response.StatusCode == 504
		} else {
			streaming := !strings.Contains(response.Header.Get("Content-Type"), "application/json")
			var counts tokenCounts
			content, err = parseCompletions(response.Body, streaming, func(text string) { visible = true; emit(text) }, &counts)
			var reasoningTokens int64
			if counts.Details != nil && counts.Details.ReasoningTokens > 0 {
				reasoningTokens = counts.Details.ReasoningTokens
			}
			outTokens := counts.CompletionTokens
			if reasoningTokens > 0 && outTokens >= reasoningTokens {
				outTokens -= reasoningTokens
			}
			recordUsage(ctx, counts.PromptTokens, outTokens, reasoningTokens)
			retry = errors.Is(err, errNoVisibleCompletion)
		}
		response.Body.Close()
		if err == nil {
			return content, nil
		}
		// Transport/protocol errors and partial output are never replayed.
		if visible || (content != nil && len(content.Parts) > 0) || !retry || attempt == 3 {
			return content, safe(err)
		}
		if err := waitModelRetry(ctx, attempt); err != nil {
			return content, err
		}
	}
	return nil, errors.New("model retry budget exhausted")
}

func waitModelRetry(ctx context.Context, attempt int) error {
	timer := time.NewTimer(time.Duration(attempt+1) * time.Second)
	defer timer.Stop()
	select {
	case <-ctx.Done():
		return ctx.Err()
	case <-timer.C:
		return nil
	}
}

type thoughtStreamFilter struct {
	inThink bool
	buf     string
}

func (f *thoughtStreamFilter) Feed(chunk string) string {
	f.buf += chunk
	var visible strings.Builder
	for len(f.buf) > 0 {
		if !f.inThink {
			idx := strings.Index(f.buf, "<think>")
			if idx == -1 {
				prefixLen := 0
				for l := min(len(f.buf), len("<think>")-1); l > 0; l-- {
					if strings.HasSuffix(f.buf, "<think>"[:l]) {
						prefixLen = l
						break
					}
				}
				emitLen := len(f.buf) - prefixLen
				if emitLen > 0 {
					visible.WriteString(f.buf[:emitLen])
					f.buf = f.buf[emitLen:]
				}
				break
			}
			visible.WriteString(f.buf[:idx])
			f.buf = f.buf[idx+len("<think>"):]
			f.inThink = true
		} else {
			idx := strings.Index(f.buf, "</think>")
			if idx == -1 {
				prefixLen := 0
				for l := min(len(f.buf), len("</think>")-1); l > 0; l-- {
					if strings.HasSuffix(f.buf, "</think>"[:l]) {
						prefixLen = l
						break
					}
				}
				discardLen := len(f.buf) - prefixLen
				if discardLen > 0 {
					f.buf = f.buf[discardLen:]
				}
				break
			}
			f.buf = f.buf[idx+len("</think>"):]
			f.inThink = false
		}
	}
	return visible.String()
}

func (f *thoughtStreamFilter) Flush() string {
	if f.inThink {
		f.buf = ""
		return ""
	}
	res := f.buf
	f.buf = ""
	return res
}

func splitThinkingContent(text string) (thoughts []string, answer string) {
	rem := text
	for {
		start := strings.Index(rem, "<think>")
		if start == -1 {
			break
		}
		end := strings.Index(rem, "</think>")
		if end == -1 {
			th := strings.TrimPrefix(rem[start:], "<think>")
			if strings.TrimSpace(th) != "" {
				thoughts = append(thoughts, th)
			}
			rem = rem[:start]
			break
		}
		th := rem[start+7 : end]
		if strings.TrimSpace(th) != "" {
			thoughts = append(thoughts, th)
		}
		rem = rem[:start] + rem[end+8:]
	}
	return thoughts, strings.TrimSpace(rem)
}

func isLocalEndpoint(rawURL string) bool {
	u, err := url.Parse(rawURL)
	if err != nil {
		return false
	}
	host := strings.ToLower(u.Hostname())
	return host == "localhost" || host == "127.0.0.1" || host == "::1" || strings.HasSuffix(host, ".local")
}
