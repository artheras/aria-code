package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"net/http"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"time"
)

func localModelProvider(name string) bool {
	switch strings.ToLower(strings.TrimSpace(name)) {
	case "ollama", "lmstudio", "llamacpp", "vllm":
		return true
	}
	return false
}

func localModelProviderError(name string) error {
	return fmt.Errorf("%q is not a local model provider; --local supports Ollama, LM Studio, llama.cpp and vLLM", name)
}

// Compatible local servers may silently serve their default model when they
// receive an unknown ID. Only send the prompt after the local model list
// confirms that the exact, case-sensitive ID selected by the user is served.
func requireCompatibleLocalModel(ctx context.Context, provider *declaredProvider, requested string) error {
	if requested == "" {
		return fmt.Errorf("select an exact model ID from %s with --model %s/<model-id>", provider.Name, provider.ID)
	}
	ctx, cancel := context.WithTimeout(ctx, 3*time.Second)
	defer cancel()
	names, err := declaredModels(ctx, provider)
	if err != nil {
		return fmt.Errorf("cannot verify %s local models: %w; check that the local server is running and exposes /v1/models", provider.Name, err)
	}
	for _, name := range names {
		if name == requested {
			return nil
		}
	}
	if len(names) > 10 {
		names = names[:10]
	}
	served := strings.Join(names, ", ")
	if served == "" {
		served = "(none)"
	}
	return fmt.Errorf("%s is not serving local model %q. Served models: %s. Use its exact ID with --model %s/<model-id>", provider.Name, requested, served, provider.ID)
}

func cloudModelProviderPrefix(name string) bool {
	if localModelProvider(name) {
		return false
	}
	_, preset := findPreset(name)
	return preset || supportedGoogleProvider(name) || name == "gcp" || name == "xai" || name == "grok" || name == gatewayProviderID
}

type localModelPolicyReply struct {
	Schema   int    `json:"schema"`
	Provider string `json:"provider"`
	Model    string `json:"model"`
	Endpoint string `json:"endpoint"`
	Error    string `json:"error"`
}

// New launchers pass their own absolute executable. Missing means an older
// launcher; an available helper's refusal or failure never triggers a retry.
func hostedLocalModelPolicy(saved string, options appOptions) (*localModelPolicyReply, error) {
	host := os.Getenv("ARIA_HOST_MODEL_POLICY")
	if host == "" {
		return nil, nil
	}
	if !filepath.IsAbs(host) {
		return nil, errors.New("local model policy helper must be an absolute host path")
	}
	payload, err := json.Marshal(map[string]any{
		"op": "resolve_local_route_v1", "provider": options.provider, "model": options.model,
		"saved_provider": saved, "endpoint": options.url,
	})
	if err != nil {
		return nil, err
	}
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	cmd := exec.CommandContext(ctx, host, "--host-model-route-v1")
	cmd.Dir = filepath.Dir(host)
	cmd.Stdin = bytes.NewReader(payload)
	output, err := cmd.Output()
	if err != nil {
		return nil, errors.New("could not verify the --local route with the Rust host")
	}
	var reply localModelPolicyReply
	if len(output) > 64*1024 || json.Unmarshal(output, &reply) != nil || reply.Schema != 1 {
		return nil, errors.New("invalid response from the local model policy helper")
	}
	if reply.Error != "" {
		return nil, errors.New(reply.Error)
	}
	if !localModelProvider(reply.Provider) ||
		(strings.TrimSpace(options.url) != "" && !isLoopbackModelURL(reply.Endpoint)) ||
		(strings.TrimSpace(options.url) == "" && reply.Endpoint != "") {
		return nil, errors.New("local model policy helper did not return a valid local route")
	}
	return &reply, nil
}

func applyLocalModelRoute(cfg config, options appOptions) error {
	saved := strings.ToLower(strings.TrimSpace(cfg.text("local_provider", "")))
	provider := strings.ToLower(strings.TrimSpace(options.provider))
	model := strings.TrimSpace(options.model)
	policy := options.localPolicy
	if policy == nil {
		var err error
		policy, err = hostedLocalModelPolicy(saved, options)
		if err != nil {
			return err
		}
	}
	if policy != nil {
		provider, model = policy.Provider, policy.Model
	} else {
		if provider != "" && !localModelProvider(provider) {
			return localModelProviderError(provider)
		}
		if prefix, suffix, found := strings.Cut(model, "/"); found && suffix != "" {
			prefix = strings.ToLower(prefix)
			if localModelProvider(prefix) && (provider == "" || provider == prefix) {
				provider, model = prefix, suffix
			} else if provider == "" && cloudModelProviderPrefix(prefix) {
				return fmt.Errorf("--local cannot use model prefix %q; use --model ollama/<installed-tag> or specify a local provider and its full model ID", prefix)
			}
		}
		if provider == "" && localModelProvider(saved) {
			provider = saved
		}
		if provider == "" {
			provider = "ollama"
		}
	}
	// Generic URLs and model IDs may belong to the previously selected
	// provider. The new route uses its own environment/config defaults.
	if saved != provider {
		delete(cfg, "base_url")
		delete(cfg, "endpoint_url")
	}
	if model == "" && (saved == provider || (saved == "" && provider == "ollama" && !cloudStyledModel(cfg.text("model", "")))) {
		model = cfg.text("model", "")
	}
	if model == "" && provider == "ollama" {
		model = "qwen2.5-coder:7b"
	}
	cfg["local_provider"], cfg["model"] = provider, model
	cfg["use_vertexai"], cfg["local_model_only"] = false, true
	if provider == "lmstudio" {
		// The model endpoint is loopback-only. Do not expose network tools
		// just because the user's ordinary cloud session enabled them.
		cfg["network_enabled"] = false
	}
	return nil
}

func isLoopbackModelURL(raw string) bool {
	u, err := url.Parse(raw)
	if err != nil || (u.Scheme != "http" && u.Scheme != "https") || u.User != nil || u.RawQuery != "" || u.Fragment != "" {
		return false
	}
	host := u.Hostname()
	return strings.EqualFold(host, "localhost") || net.ParseIP(host).IsLoopback()
}

func rejectModelRedirect(*http.Request, []*http.Request) error {
	return http.ErrUseLastResponse
}

func modelTransport(loopbackOnly bool) *http.Transport {
	transport := nativeTransport()
	if !loopbackOnly {
		return transport
	}
	transport.Proxy = nil
	transport.DialContext = func(ctx context.Context, network, address string) (net.Conn, error) {
		host, port, err := net.SplitHostPort(address)
		if err != nil {
			return nil, err
		}
		if strings.EqualFold(host, "localhost") {
			// Do not ask DNS or a configured proxy to resolve a local route.
			return raceConnections(ctx, network, port, []net.IPAddr{{IP: net.IPv4(127, 0, 0, 1)}, {IP: net.IPv6loopback}}, (&net.Dialer{}).DialContext)
		}
		if !net.ParseIP(host).IsLoopback() {
			return nil, errors.New("--local refuses non-loopback model connections")
		}
		return dialContext(ctx, network, address)
	}
	return transport
}
