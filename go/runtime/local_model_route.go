package main

import (
	"context"
	"errors"
	"fmt"
	"net"
	"net/http"
	"net/url"
	"strings"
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

func cloudModelProviderPrefix(name string) bool {
	if localModelProvider(name) {
		return false
	}
	_, preset := findPreset(name)
	return preset || supportedGoogleProvider(name) || name == "gcp" || name == "xai" || name == "grok" || name == gatewayProviderID
}

func applyLocalModelRoute(cfg config, options appOptions) error {
	saved := strings.ToLower(strings.TrimSpace(cfg.text("local_provider", "")))
	provider := strings.ToLower(strings.TrimSpace(options.provider))
	model := strings.TrimSpace(options.model)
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
