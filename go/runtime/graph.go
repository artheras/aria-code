package main

// The project graph: `buildProjectGraph` delegates scanning, symbol
// extraction, cross-language import resolution, and service discovery to
// `aria-native -C <root> index project-graph` (backed by `rust/graph`).

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path"
	"path/filepath"
	"runtime"
	"strings"
	"time"
)

var graphSkipDirs = map[string]bool{".git": true, "node_modules": true, "target": true, "dist": true, "build": true, ".venv": true, "venv": true, "__pycache__": true, ".mypy_cache": true, ".next": true, "vendor": true}

type graphSymbol struct {
	name, kind, parent string
	line               int
}

type graphFile struct {
	language string
	imports  []string
	symbols  []graphSymbol
}

type projectGraph struct {
	root          string
	files         map[string]*graphFile
	defs          map[string][]string // symbol -> files defining it
	refs          map[string][]string // symbol -> files mentioning it, narrow impact set
	mentions      map[string][]string // symbol -> files mentioning it, for lookup
	services      map[string]string   // name -> directory ("" for the root)
	cachedSummary string
}

func graphLanguageOf(p string) string {
	switch strings.ToLower(path.Ext(p)) {
	case ".py":
		return "python"
	case ".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs", ".vue", ".svelte":
		return "javascript"
	case ".go":
		return "go"
	case ".rs":
		return "rust"
	case ".java":
		return "java"
	case ".kt", ".kts":
		return "kotlin"
	case ".scala":
		return "scala"
	case ".c", ".h", ".cc", ".cpp", ".cxx", ".hpp", ".hh":
		return "cpp"
	case ".cs":
		return "csharp"
	case ".swift":
		return "swift"
	case ".rb":
		return "ruby"
	case ".php":
		return "php"
	}
	return ""
}

type nativeProjectSymbolPayload struct {
	Name   string `json:"name"`
	Kind   string `json:"kind"`
	Parent string `json:"parent"`
	Line   int    `json:"line"`
}

type nativeProjectFilePayload struct {
	Language string                       `json:"language"`
	Imports  []string                     `json:"imports"`
	Symbols  []nativeProjectSymbolPayload `json:"symbols"`
}

type nativeProjectGraphPayload struct {
	Files    map[string]nativeProjectFilePayload `json:"files"`
	Defs     map[string][]string                 `json:"defs"`
	Refs     map[string][]string                 `json:"refs"`
	Mentions map[string][]string                 `json:"mentions"`
	Services map[string]string                   `json:"services"`
	Summary  string                              `json:"summary"`
}

func (g *projectGraph) toNativePayload() nativeProjectGraphPayload {
	files := make(map[string]nativeProjectFilePayload, len(g.files))
	for p, f := range g.files {
		syms := make([]nativeProjectSymbolPayload, 0, len(f.symbols))
		for _, s := range f.symbols {
			syms = append(syms, nativeProjectSymbolPayload{
				Name:   s.name,
				Kind:   s.kind,
				Parent: s.parent,
				Line:   s.line,
			})
		}
		imports := f.imports
		if imports == nil {
			imports = []string{}
		}
		files[p] = nativeProjectFilePayload{
			Language: f.language,
			Imports:  imports,
			Symbols:  syms,
		}
	}
	defs := g.defs
	if defs == nil {
		defs = map[string][]string{}
	}
	refs := g.refs
	if refs == nil {
		refs = map[string][]string{}
	}
	mentions := g.mentions
	if mentions == nil {
		mentions = map[string][]string{}
	}
	services := g.services
	if services == nil {
		services = map[string]string{}
	}
	return nativeProjectGraphPayload{
		Files:    files,
		Defs:     defs,
		Refs:     refs,
		Mentions: mentions,
		Services: services,
	}
}

func findGraphNativeBinary() string {
	if configured := strings.TrimSpace(os.Getenv("ARIA_NATIVE_BINARY")); configured != "" {
		if info, err := os.Stat(configured); err == nil && !info.IsDir() {
			return configured
		}
	}
	if exe, err := os.Executable(); err == nil {
		if sibling := findNativeBinaryInDir(filepath.Dir(exe)); sibling != "" {
			return sibling
		}
	}
	candidates := []string{
		filepath.Join("..", "..", "rust", "target", "release"),
		filepath.Join("..", "..", "rust", "target", "debug"),
		filepath.Join("rust", "target", "release"),
		filepath.Join("rust", "target", "debug"),
	}
	if _, thisFile, _, ok := runtime.Caller(0); ok {
		repoRoot := filepath.Clean(filepath.Join(filepath.Dir(thisFile), "..", ".."))
		candidates = append(candidates,
			filepath.Join(repoRoot, "rust", "target", "release"),
			filepath.Join(repoRoot, "rust", "target", "debug"),
		)
	}
	for _, rel := range candidates {
		if found := findNativeBinaryInDir(rel); found != "" {
			if abs, err := filepath.Abs(found); err == nil {
				return abs
			}
			return found
		}
	}
	if bin, err := exec.LookPath("aria-native"); err == nil {
		return bin
	}
	return ""
}

func buildProjectGraph(ctx context.Context, root string) (*projectGraph, error) {
	bin := findGraphNativeBinary()
	if bin == "" {
		return nil, errors.New("aria-native binary not found; set ARIA_NATIVE_BINARY or install aria-native in PATH")
	}
	runCtx, cancel := context.WithTimeout(ctx, 30*time.Second)
	defer cancel()
	cmd := exec.CommandContext(runCtx, bin, "-C", root, "index", "project-graph")
	cmd.Stdin = bytes.NewReader([]byte("{}"))
	out, err := cmd.Output()
	if err != nil {
		var exitErr *exec.ExitError
		if errors.As(err, &exitErr) && len(exitErr.Stderr) > 0 {
			return nil, errors.New(strings.TrimSpace(string(exitErr.Stderr)))
		}
		return nil, fmt.Errorf("aria-native index project-graph failed: %w", err)
	}
	var raw nativeProjectGraphPayload
	if err := json.Unmarshal(out, &raw); err != nil {
		return nil, fmt.Errorf("aria-native index project-graph returned invalid JSON: %w", err)
	}
	g := &projectGraph{
		root:          root,
		files:         make(map[string]*graphFile, len(raw.Files)),
		defs:          raw.Defs,
		refs:          raw.Refs,
		mentions:      raw.Mentions,
		services:      raw.Services,
		cachedSummary: raw.Summary,
	}
	if g.defs == nil {
		g.defs = map[string][]string{}
	}
	if g.refs == nil {
		g.refs = map[string][]string{}
	}
	if g.mentions == nil {
		g.mentions = map[string][]string{}
	}
	if g.services == nil {
		g.services = map[string]string{}
	}
	for p, f := range raw.Files {
		syms := make([]graphSymbol, 0, len(f.Symbols))
		for _, s := range f.Symbols {
			syms = append(syms, graphSymbol{
				name:   s.Name,
				kind:   s.Kind,
				parent: s.Parent,
				line:   s.Line,
			})
		}
		g.files[p] = &graphFile{
			language: f.Language,
			imports:  f.Imports,
			symbols:  syms,
		}
	}
	return g, nil
}

func graphSetOf(items []string) map[string]bool {
	out := map[string]bool{}
	for _, item := range items {
		out[item] = true
	}
	return out
}

type graphImpact struct {
	root             string
	targets          []string
	unresolved       []string
	direct           []string
	indirect         []string
	tests            []string
	services         []string
	cachedBreadth    string
	cachedRendered   string
	cachedReportLine string
}

type nativeProjectImpactPayload struct {
	Targets    []string `json:"targets"`
	Unresolved []string `json:"unresolved"`
	Direct     []string `json:"direct"`
	Indirect   []string `json:"indirect"`
	Tests      []string `json:"tests"`
	Services   []string `json:"services"`
	Breadth    string   `json:"breadth"`
	Rendered   string   `json:"rendered"`
	ReportLine string   `json:"report_line"`
}

func (g *projectGraph) impact(targets []string) graphImpact {
	result := graphImpact{root: g.root, targets: targets}
	bin := findGraphNativeBinary()
	if bin == "" {
		return result
	}
	reqBody, err := json.Marshal(map[string]any{
		"targets": targets,
		"graph":   g.toNativePayload(),
	})
	if err != nil {
		return result
	}
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()
	cmd := exec.CommandContext(ctx, bin, "-C", g.root, "index", "project-impact")
	cmd.Stdin = bytes.NewReader(reqBody)
	out, err := cmd.Output()
	if err != nil {
		return result
	}
	var raw nativeProjectImpactPayload
	if err := json.Unmarshal(out, &raw); err != nil {
		return result
	}
	result.targets = raw.Targets
	result.unresolved = raw.Unresolved
	result.direct = raw.Direct
	result.indirect = raw.Indirect
	result.tests = raw.Tests
	result.services = raw.Services
	result.cachedBreadth = raw.Breadth
	result.cachedRendered = raw.Rendered
	result.cachedReportLine = raw.ReportLine
	return result
}

func (r graphImpact) breadth() string {
	if r.cachedBreadth != "" {
		return r.cachedBreadth
	}
	switch reach := len(r.direct) + len(r.indirect); {
	case reach == 0:
		return "isolated"
	case reach <= 5:
		return "narrow"
	case reach <= 25:
		return "moderate"
	}
	return "wide"
}

func (r graphImpact) render(limit int) string {
	if limit == 12 && r.cachedRendered != "" {
		return r.cachedRendered
	}
	if bin := findGraphNativeBinary(); bin != "" {
		reqBody, err := json.Marshal(map[string]any{
			"op": "render",
			"impact": nativeProjectImpactPayload{
				Targets:    orEmpty(r.targets),
				Unresolved: orEmpty(r.unresolved),
				Direct:     orEmpty(r.direct),
				Indirect:   orEmpty(r.indirect),
				Tests:      orEmpty(r.tests),
				Services:   orEmpty(r.services),
				Breadth:    r.breadth(),
			},
			"limit": limit,
		})
		if err == nil {
			ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
			defer cancel()
			root := r.root
			if root == "" {
				root = "."
			}
			cmd := exec.CommandContext(ctx, bin, "-C", root, "index", "project-impact")
			cmd.Stdin = bytes.NewReader(reqBody)
			if out, err := cmd.Output(); err == nil {
				var resp struct {
					Rendered string `json:"rendered"`
				}
				if json.Unmarshal(out, &resp) == nil && resp.Rendered != "" {
					return resp.Rendered
				}
			}
		}
	}
	return ""
}

func (g *projectGraph) summary() string {
	if g.cachedSummary != "" {
		return g.cachedSummary
	}
	if bin := findGraphNativeBinary(); bin != "" {
		reqBody, err := json.Marshal(map[string]any{
			"op":    "summary",
			"graph": g.toNativePayload(),
		})
		if err == nil {
			ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
			defer cancel()
			root := g.root
			if root == "" {
				root = "."
			}
			cmd := exec.CommandContext(ctx, bin, "-C", root, "index", "project-impact")
			cmd.Stdin = bytes.NewReader(reqBody)
			if out, err := cmd.Output(); err == nil {
				var resp struct {
					Summary string `json:"summary"`
				}
				if json.Unmarshal(out, &resp) == nil && resp.Summary != "" {
					return resp.Summary
				}
			}
		}
	}
	return ""
}

// graphRoot is the repository the workspace is in, or the workspace.
func (s *server) graphRoot(ctx context.Context) string {
	if top, err := git(ctx, s.scope.workspace, nil, 5*time.Second, "rev-parse", "--show-toplevel"); err == nil && top != "" {
		if canonicalTop, err := canonical(top); err == nil {
			return canonicalTop
		}
		return top
	}
	return s.scope.workspace
}

func (s *server) graphCommand(ctx context.Context, args []string) (string, error) {
	g, err := buildProjectGraph(ctx, s.graphRoot(ctx))
	if err != nil {
		return "", err
	}
	if len(args) == 0 {
		return g.summary(), nil
	}
	return g.impact(args).render(12), nil
}

func (s *server) impactCommand(ctx context.Context, args []string) (string, error) {
	if len(args) == 0 {
		return "", errors.New("usage: /impact <path|symbol> … — e.g. /impact go/runtime/server.go turnHooks")
	}
	return s.graphCommand(ctx, args)
}

// ── /lsp: diagnostics through the language's own graphChecker ─────────────────

type graphChecker struct {
	language, binary string
	command          func(file string) string
}

var graphCheckers = []graphChecker{
	{"python", "ruff", func(f string) string { return "ruff check " + argQuote(f) }},
	{"python", "pyright", func(f string) string { return "pyright " + argQuote(f) }},
	{"python", "python3", func(f string) string { return "python3 -m py_compile " + argQuote(f) }},
	{"go", "go", func(f string) string { return "go vet ./" + filepath.ToSlash(filepath.Dir(f)) }},
	{"javascript", "npx", func(string) string { return "npx --no-install tsc --noEmit" }},
	{"rust", "cargo", func(string) string { return "cargo check --quiet" }},
}

var graphLanguageServers = []string{"gopls", "pyright-langserver", "pylsp", "typescript-language-server", "rust-analyzer", "ruff"}

func (s *server) lspCommand(ctx context.Context, turn string, args []string) (string, error) {
	if len(args) == 0 {
		var b strings.Builder
		b.WriteString("Language tools on PATH")
		for _, name := range graphLanguageServers {
			if p, err := exec.LookPath(name); err == nil {
				fmt.Fprintf(&b, "\n  ● %-28s %s", name, p)
			} else {
				fmt.Fprintf(&b, "\n  ○ %-28s not found", name)
			}
		}
		return b.String() + "\n\n/lsp <file> runs the file's graphChecker and shows its diagnostics", nil
	}
	if len(args) != 1 {
		return "", errors.New("usage: /lsp [file]")
	}
	file := args[0]
	if _, err := s.readTool(ctx, "read_file", map[string]any{"path": file, "limit": float64(1)}); err != nil {
		return "", err
	}
	language := graphLanguageOf(file)
	for _, c := range graphCheckers {
		if c.language != language {
			continue
		}
		if _, err := exec.LookPath(c.binary); err != nil {
			continue
		}
		result := codeDiagnosticsTool(ctx, s.scope, map[string]any{"path": file})
		if result.Error != "" {
			return "", errors.New(result.Error)
		}
		return formatDiagnostics(result), nil
	}
	if language == "" {
		return "", fmt.Errorf("no checker for %s", file)
	}
	return "", fmt.Errorf("no %s checker found on PATH", language)
}
