package main

import (
	"context"
	"io"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"
)

func TestStrictLocalModelStartupRoutes(t *testing.T) {
	t.Setenv("ARIA_HOME", t.TempDir())
	t.Setenv("HOME", t.TempDir())
	t.Setenv("USERPROFILE", t.TempDir())
	for _, key := range []string{"OLLAMA_HOST", "LMSTUDIO_BASE_URL", "LLAMACPP_BASE_URL", "VLLM_BASE_URL"} {
		t.Setenv(key, "")
	}
	tests := []struct {
		name                     string
		saved                    config
		opts                     appOptions
		provider, model, failure string
	}{
		{"saved-google", config{"local_provider": "google", "model": "gemini-3.8-flash", "use_vertexai": true}, appOptions{}, "ollama", "qwen2.5-coder:7b", ""},
		{"saved-openai", config{"local_provider": "openai", "model": "gpt-5", "base_url": "https://example.invalid/v1", "fallback_provider": "google", "fallback_model": "gemini-3.8-flash"}, appOptions{}, "ollama", "qwen2.5-coder:7b", ""},
		{"exact-ollama-tag", config{"local_provider": "ollama", "model": "gemma-3-custom:Q4"}, appOptions{}, "ollama", "gemma-3-custom:Q4", ""},
		{"custom-ollama-namespace", nil, appOptions{model: "ollama/my-team/custom:Q4"}, "ollama", "my-team/custom:Q4", ""},
		{"saved-lmstudio", config{"local_provider": "lmstudio", "model": "community/model"}, appOptions{}, "lmstudio", "community/model", ""},
		{"explicit-llamacpp", nil, appOptions{provider: "llamacpp", model: "team/model", url: "http://[::1]:8080/v1"}, "llamacpp", "team/model", ""},
		{"local-prefix-name", nil, appOptions{model: "lmstudio/google/gemma-3", url: "http://localhost:1234/v1"}, "lmstudio", "google/gemma-3", ""},
		{"explicit-local-model-namespace", nil, appOptions{provider: "lmstudio", model: "google/gemma-3"}, "lmstudio", "google/gemma-3", ""},
		{"explicit-google", nil, appOptions{model: "google/gemini-3.8-flash"}, "", "", "--model ollama/"},
		{"explicit-cloud-model", nil, appOptions{model: "openai/gpt-5"}, "", "", "--model ollama/"},
		{"explicit-cloud-provider", nil, appOptions{provider: "openai", model: "gpt-5"}, "", "", "not a local model provider"},
		{"remote-override", nil, appOptions{url: "http://192.0.2.1:11434"}, "", "", "loopback"},
		{"remote-override-beats-saved-base", config{"local_provider": "lmstudio", "model": "model", "base_url": "http://localhost:1234"}, appOptions{url: "http://192.0.2.1:1234"}, "", "", "loopback"},
		{"remote-saved", config{"local_provider": "lmstudio", "model": "model", "base_url": "http://test.local:1234"}, appOptions{}, "", "", "loopback"},
	}
	for _, tc := range tests {
		t.Run(tc.name, func(t *testing.T) {
			c := config{}
			for k, v := range tc.saved {
				c[k] = v
			}
			tc.opts.local = true
			err := applyRuntimeOptionOverrides(c, tc.opts)
			if tc.failure != "" {
				if err == nil || !strings.Contains(err.Error(), tc.failure) {
					t.Fatalf("wanted %q, got %v (%v)", tc.failure, err, c)
				}
				return
			}
			if err != nil || providerName(c) != tc.provider || c.text("model", "") != tc.model {
				t.Fatalf("route: %v, %v", c, err)
			}
			router, err := modelProviderFor(c)
			if _, ok := router.(*openAIProvider); err != nil || !ok {
				t.Fatalf("local-only route should not build a fallback: %T, %v", router, err)
			}
		})
	}
	t.Setenv("OLLAMA_HOST", "https://example.invalid")
	if err := applyRuntimeOptionOverrides(config{}, appOptions{local: true}); err == nil || !strings.Contains(err.Error(), "loopback") {
		t.Fatalf("nonlocal OLLAMA_HOST should be rejected, got %v", err)
	}
}

func TestStrictLocalProviderDoesNotFollowModelRedirect(t *testing.T) {
	var followed atomic.Bool
	target := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		followed.Store(true)
		w.WriteHeader(http.StatusNoContent)
	}))
	defer target.Close()
	first := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		http.Redirect(w, r, target.URL, http.StatusTemporaryRedirect)
	}))
	defer first.Close()
	t.Setenv("ARIA_HOME", t.TempDir())
	t.Setenv("HOME", t.TempDir())
	t.Setenv("USERPROFILE", t.TempDir())
	c := config{}
	if err := applyRuntimeOptionOverrides(c, appOptions{local: true, model: "lmstudio/custom/model", url: first.URL}); err != nil {
		t.Fatal(err)
	}
	p, err := modelProviderFor(c)
	if err != nil {
		t.Fatal(err)
	}
	client, endpoint, err := p.(*openAIProvider).connection(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	response, err := client.Get(endpoint)
	if err != nil {
		t.Fatal(err)
	}
	response.Body.Close()
	if response.StatusCode != http.StatusTemporaryRedirect || followed.Load() {
		t.Fatalf("redirect must not be followed: %v, followed=%v", response.StatusCode, followed.Load())
	}
}

func TestStrictLocalSessionDoesNotPersistRestrictionOrUseSavedFallback(t *testing.T) {
	root := t.TempDir()
	t.Setenv("ARIA_HOME", root)
	t.Setenv("HOME", t.TempDir())
	t.Setenv("USERPROFILE", t.TempDir())
	t.Setenv("OLLAMA_HOST", "")
	if err := atomicJSON(filepath.Join(root, "config.json"), config{"local_provider": "openai", "model": "gpt-5", "fallback_provider": "google", "fallback_model": "gemini-3.8-flash"}); err != nil {
		t.Fatal(err)
	}
	server, err := newServer(appOptions{root: root, workspace: t.TempDir(), local: true, noninteractive: true}, io.Discard)
	if err != nil {
		t.Fatal(err)
	}
	if providerName(server.cfg) != "ollama" {
		t.Fatalf("unexpected session route: %v", server.cfg)
	}
	if _, _, err := server.availableModels(context.Background(), "google"); err == nil || !strings.Contains(err.Error(), "not a local model provider") {
		t.Fatalf("cloud model discovery should be rejected: %v", err)
	}
	saved, err := loadConfig(root)
	if err != nil || saved.boolean("local_model_only", false) || saved.text("fallback_provider", "") != "google" {
		t.Fatalf("unexpected persisted settings: %v, %v", saved, err)
	}
}

func TestHostedRustLocalPolicySelectsExactTagAndEndpoint(t *testing.T) {
	host := findGraphNativeBinary()
	if host == "" {
		t.Skip("the native Go CI workflow builds aria-native")
	}
	absolute, err := filepath.Abs(host)
	if err != nil {
		t.Fatal(err)
	}
	t.Setenv("ARIA_HOST_MODEL_POLICY", absolute)
	req := appOptions{provider: "", model: "ollama/MyTeam/custom:Q4", url: "localhost:19022/v1/"}
	reply, err := hostedLocalModelPolicy("openai", req)
	if err != nil || reply == nil || reply.Provider != "ollama" || reply.Model != "MyTeam/custom:Q4" ||
		reply.Endpoint != "http://localhost:19022" {
		t.Fatalf("unexpected local resolution: %+v, %v", reply, err)
	}
	reply, err = hostedLocalModelPolicy("ollama", appOptions{
		model: "lmstudio/vendor/model", url: "http://[::1]:1234/custom/v1/",
	})
	if err != nil || reply == nil || reply.Provider != "lmstudio" || reply.Model != "vendor/model" ||
		reply.Endpoint != "http://[::1]:1234/custom/v1" {
		t.Fatalf("unexpected compatible route: %+v, %v", reply, err)
	}
	for _, bad := range []appOptions{
		{model: "openai/gpt"},
		{provider: "openai", model: "ollama/qa"},
		{model: "ollama/test", url: "http://192.0.2.1:19022"},
		{model: "ollama/test", url: "http://localhost:19022/api/chat"},
	} {
		cfg := config{"local_provider": "openai", "model": "saved/cloud"}
		bad.local = true
		if err := applyRuntimeOptionOverrides(cfg, bad); err == nil {
			t.Fatalf("a refused route was accepted: %+v", bad)
		}
		if got := cfg.text("model", ""); got != "saved/cloud" {
			t.Fatalf("a failed policy mutated the saved input: %s", got)
		}
	}
}

func TestHostedRustLocalPolicyUnavailabilityFailsClosed(t *testing.T) {
	t.Setenv("ARIA_HOST_MODEL_POLICY", filepath.Join(t.TempDir(), "missing-aria-native"))
	cfg := config{}
	err := applyRuntimeOptionOverrides(cfg, appOptions{local: true, model: "ollama/valid:tag"})
	if err == nil || !strings.Contains(err.Error(), "Rust host") {
		t.Fatalf("unavailable Rust host did not fail closed: %v", err)
	}
}
