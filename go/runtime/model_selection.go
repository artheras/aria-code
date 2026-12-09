package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os/exec"
	"path/filepath"
	"sort"
	"strings"
	"time"
	"unicode"

	"google.golang.org/genai"
)

func (s *server) selectModel(ctx context.Context, provider, model string) (string, error) {
	provider = strings.ToLower(provider)
	if provider == "gcp" {
		provider = "vertexai"
	}
	sessionOnly := s.cfg.boolean("local_model_only", false)
	if sessionOnly && provider != providerName(s.cfg) {
		return "", fmt.Errorf("--local is pinned to %s for this session; restart with --local --provider %s to change servers", providerName(s.cfg), provider)
	}
	if model == "" || len(model) > 512 || strings.IndexFunc(model, func(r rune) bool { return unicode.IsSpace(r) || unicode.IsControl(r) }) >= 0 {
		return "", errors.New("model ID must contain 1–512 bytes without spaces or control characters")
	}
	next := config{}
	for key, value := range s.cfg {
		next[key] = value
	}
	next["local_provider"], next["model"] = provider, model
	if provider == "vertexai" {
		next["use_vertexai"] = true
	}
	if supportedGoogleProvider(provider) {
		model = strings.TrimPrefix(model, "google/")
		next["model"] = model
		_, alias := mappingHas(next["tuned_models"], model)
		if !strings.HasPrefix(model, "gemini-") && !strings.HasPrefix(model, "gemma-") && !alias && !tunedEndpointName.MatchString(model) {
			return "", errors.New("use a Google model ID or a configured tuned model")
		}
	}
	if provider == "ollama" {
		d, err := declaredProviderFor(next)
		if err != nil {
			return "", err
		}
		model, err = requireOllamaModel(ctx, d, model)
		if err != nil {
			return "", err
		}
		next["model"] = model
	} else if next.boolean("local_model_only", false) {
		d, err := declaredProviderFor(next)
		if err != nil {
			return "", err
		}
		if err := requireCompatibleLocalModel(ctx, d, model); err != nil {
			return "", err
		}
	}
	p, err := modelProviderFor(next)
	if err != nil {
		return "", err
	}
	if sessionOnly {
		s.cfg, s.provider = next, p
		return fmt.Sprintf("Switched to %s (%s) for this session", model, provider), nil
	}
	// Save provider and model together; a partial save could route a cloud
	// model to a local endpoint after restart. Preserve unrelated settings.
	disk, err := loadConfig(s.opts.root)
	if err != nil {
		return "", err
	}
	disk["local_provider"], disk["model"] = provider, model
	if provider == "vertexai" {
		disk["use_vertexai"] = true
	}
	if err := atomicJSON(filepath.Join(s.opts.root, "config.json"), disk); err != nil {
		return "", err
	}
	s.cfg, s.provider = next, p
	return fmt.Sprintf("Provider: %s\nModel: %s", provider, model), nil
}

func (s *server) modelsCommand(ctx context.Context, args []string) (string, error) {
	if len(args) > 1 {
		return "", errors.New("usage: /model [list] [google|gcp|ollama|declared-provider]")
	}
	name := providerName(s.cfg)
	if len(args) == 1 {
		name = strings.ToLower(args[0])
	}
	if name == "gcp" {
		name = "vertexai"
	}
	names, more, err := s.availableModels(ctx, name)
	if err != nil {
		return "", err
	}
	if len(names) == 0 {
		return "No models returned by " + name + ". For Ollama, install a model with ollama pull <model>, then retry /model " + name + ".", nil
	}
	text := name + " models:\n" + strings.Join(names, "\n") + "\n\nSelect: /model " + name + " <model>"
	if more {
		text += "\nShowing the first 100 models; an exact model ID can also be selected."
	}
	return text, nil
}

func (s *server) availableModels(ctx context.Context, name string) ([]string, bool, error) {
	if s.cfg.boolean("local_model_only", false) && !localModelProvider(name) {
		return nil, false, localModelProviderError(name)
	}
	cfg := config{}
	for k, v := range s.cfg {
		cfg[k] = v
	}
	cfg["local_provider"] = name
	if name == "vertexai" {
		cfg["use_vertexai"] = true
	}
	ctx, cancel := context.WithTimeout(ctx, 20*time.Second)
	defer cancel()
	var names []string
	more := false
	if supportedGoogleProvider(name) {
		p := &googleProvider{cfg: cfg}
		client, err := p.getClient(ctx)
		if err != nil {
			return nil, false, err
		}
		page, err := client.Models.List(ctx, &genai.ListModelsConfig{PageSize: 100})
		if err != nil {
			return nil, false, p.safeError(err)
		}
		var googleIDs []string
		for _, m := range page.Items {
			id := strings.TrimPrefix(m.Name, "models/")
			if _, tail, ok := strings.Cut(id, "/models/"); ok {
				id = tail
			}
			if strings.HasPrefix(id, "gemini-") || strings.HasPrefix(id, "gemma-") {
				googleIDs = append(googleIDs, id)
			}
		}
		names = append(names, filterChatModels(googleIDs)...)
		more = page.NextPageToken != ""
		names = append(names, tunedModelNames(cfg)...)
	} else {
		d, err := declaredProviderFor(cfg)
		if err != nil {
			return nil, false, err
		}
		names, err = declaredModels(ctx, d)
		if err != nil {
			return nil, false, err
		}
		if len(names) > 100 {
			names, more = names[:100], true
		}
	}
	sortNewestFirst(names)
	return names, more, nil
}

func callModelSelect(payload map[string]any, out any) bool {
	bin := findGraphNativeBinary()
	if bin == "" {
		return false
	}
	raw, err := json.Marshal(payload)
	if err != nil {
		return false
	}
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	cmd := exec.CommandContext(ctx, bin, "model-select")
	cmd.Stdin = bytes.NewReader(raw)
	resp, err := cmd.Output()
	if err != nil {
		return false
	}
	return json.Unmarshal(resp, out) == nil
}

func filterChatModels(names []string) []string {
	if len(names) == 0 {
		return nil
	}
	var resp struct {
		Names []string `json:"names"`
	}
	if callModelSelect(map[string]any{"op": "filter_chat", "names": names}, &resp) {
		return resp.Names
	}
	return names
}

// sortNewestFirst puts the highest version first: gemini-4-argon before
// gemini-3.8-flash. Tuned-model names sort among them by the same rule.
func sortNewestFirst(names []string) {
	if len(names) <= 1 {
		return
	}
	var resp struct {
		Names []string `json:"names"`
	}
	if callModelSelect(map[string]any{"op": "sort", "names": names}, &resp) && len(resp.Names) == len(names) {
		copy(names, resp.Names)
	}
}

func presetSuggestedModels(name string) []string {
	var resp struct {
		Names []string `json:"names"`
	}
	if callModelSelect(map[string]any{"op": "suggested", "provider": name}, &resp) && len(resp.Names) > 0 {
		return resp.Names
	}
	if p, ok := findPreset(name); ok && p.model != "" {
		return []string{p.model}
	}
	return nil
}

func (s *server) modelPicker(ctx context.Context, turn string) (string, error) {
	if s.cfg.boolean("local_model_only", false) {
		return s.pickModelFromProvider(ctx, turn, providerName(s.cfg))
	}
	ids := []string{"vertexai", "ollama", "google"}
	choices := [][]string{
		{"Google Cloud / Vertex AI", "Use configured Cloud identity, project and region"},
		{"Ollama", "Local service and installed models"},
		{"Google (current authentication settings)", "Gemini API or configured Cloud route"},
	}
	for _, p := range providerPresets {
		if !contains(ids, p.id) {
			ids = append(ids, p.id)
			desc := p.name
			if p.envKey != "" {
				desc += " (" + p.envKey + ")"
			} else if p.baseURL != "" {
				desc += " · " + p.baseURL
			}
			choices = append(choices, []string{p.id, desc})
		}
	}
	data, _ := loadProviderConfig()
	declared, _ := parseDeclaredProviders(data)
	var extra []string
	for id := range declared {
		if !contains(ids, id) {
			extra = append(extra, id)
		}
	}
	sort.Strings(extra)
	for _, id := range extra {
		ids = append(ids, id)
		choices = append(choices, []string{id, declared[id].Name})
	}
	r, err := s.dialogRequest(ctx, "input.requested", turn, map[string]any{"title": "Select model provider / 选择模型服务", "choices": choices, "selected": 0})
	if err != nil {
		return "", err
	}
	if r.Choice == nil || *r.Choice < 0 || *r.Choice >= len(ids) {
		return "Model selection cancelled", nil
	}
	return s.pickModelFromProvider(ctx, turn, ids[*r.Choice])
}

func (s *server) pickModelFromProvider(ctx context.Context, turn, name string) (string, error) {
	names, more, listErr := s.availableModels(ctx, name)
	if listErr != nil && s.cfg.boolean("local_model_only", false) {
		return "", listErr
	}
	usedFallback := false
	if len(names) == 0 && name != "ollama" && !s.cfg.boolean("local_model_only", false) {
		if fallback := presetSuggestedModels(name); len(fallback) > 0 {
			names = fallback
			usedFallback = true
		}
	}
	if len(names) > 98 {
		names, more = names[:98], true
	}
	if err := ctx.Err(); err != nil {
		return "", err
	}
	contextText := "Select a model. Switching applies to subsequent turns in this conversation. / 选择模型后，后续消息将发送到该服务。"
	if listErr != nil {
		contextText += "\n" + listErr.Error()
	}
	if more {
		contextText += "\nFirst 100 models shown."
	}
	// The picker has no separate context area, so what the old dialog said
	// there (a failed discovery, a truncated list) goes in its title.
	pickerTitle := name + " models"
	if listErr != nil {
		pickerTitle += " — " + listErr.Error()
	} else if more {
		pickerTitle += " — first 100 shown"
	}
	var choices [][]string
	var groups []string
	modelGroup := "Available / 可用模型"
	if usedFallback {
		modelGroup = "Suggested / 推荐模型"
	}
	current := s.cfg.text("model", "")
	selected := 0
	for i, model := range names {
		label := model
		if model == strings.TrimPrefix(current, "google/") {
			label += "  ✓ current"
			selected = i
		}
		// No detail text: the provider is in the title, and repeating it on every
		// row would make a search for "llama" match every Ollama model.
		choices = append(choices, []string{label, ""})
		groups = append(groups, modelGroup)
	}
	choices = append(choices, []string{"Enter model ID / 输入模型名称", "Use an exact ID if discovery is unavailable"}, []string{"Cancel / 取消", "Keep the current model"})
	groups = append(groups, "Actions / 其他操作", "Actions / 其他操作")
	r, err := s.dialogRequest(ctx, "input.requested", turn, map[string]any{"title": pickerTitle, "context": contextText, "choices": choices, "groups": groups, "selected": selected, "picker": true})
	if err != nil {
		return "", err
	}
	if r.Choice == nil || *r.Choice < 0 || *r.Choice > len(names) {
		return "Model selection cancelled", nil
	}
	if *r.Choice < len(names) {
		return s.selectModel(ctx, name, names[*r.Choice])
	}
	r, err = s.dialogRequest(ctx, "input.requested", turn, map[string]any{"prompt": "Model ID / 模型名称", "secret": false})
	if err != nil {
		return "", err
	}
	if strings.TrimSpace(r.Text) == "" {
		return "Model selection cancelled", nil
	}
	return s.selectModel(ctx, name, strings.TrimSpace(r.Text))
}

func declaredModels(ctx context.Context, d *declaredProvider) ([]string, error) {
	u, err := url.Parse(d.endpoint())
	if err != nil {
		return nil, err
	}
	u.Path = strings.TrimSuffix(u.Path, "/chat/completions") + "/models"
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, u.String(), nil)
	if err != nil {
		return nil, err
	}
	req.Header, err = d.headers(ctx, false)
	if err != nil {
		return nil, err
	}
	client := &http.Client{Transport: modelTransport(d.loopbackOnly), Timeout: 20 * time.Second, CheckRedirect: rejectModelRedirect}
	resp, err := client.Do(req)
	if err != nil {
		return nil, fmt.Errorf("cannot list %s models; check the service address and that the service is running", d.ID)
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		return nil, fmt.Errorf("%s model listing returned HTTP %d", d.ID, resp.StatusCode)
	}
	body, err := io.ReadAll(io.LimitReader(resp.Body, (1<<20)+1))
	if err != nil {
		return nil, err
	}
	if len(body) > 1<<20 {
		return nil, errors.New("model list exceeds 1 MiB")
	}
	var result struct {
		Data []struct {
			ID string `json:"id"`
		} `json:"data"`
	}
	if err := json.Unmarshal(body, &result); err != nil {
		return nil, errors.New("invalid model list response")
	}
	var names []string
	for _, row := range result.Data {
		if row.ID != "" && len(row.ID) <= 512 && strings.IndexFunc(row.ID, func(r rune) bool { return unicode.IsSpace(r) || unicode.IsControl(r) }) < 0 {
			names = appendNew(names, row.ID)
		}
	}
	return names, nil
}
