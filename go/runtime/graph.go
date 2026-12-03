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
	"sort"
	"strings"
	"time"
)

const (
	graphDepth     = 3
	graphHubFanOut = 20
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
	root     string
	files    map[string]*graphFile
	defs     map[string][]string // symbol -> files defining it
	refs     map[string][]string // symbol -> files mentioning it, narrow impact set
	mentions map[string][]string // symbol -> files mentioning it, for lookup
	services map[string]string   // name -> directory ("" for the root)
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

type nativeProjectGraphPayload struct {
	Files map[string]struct {
		Language string   `json:"language"`
		Imports  []string `json:"imports"`
		Symbols  []struct {
			Name   string `json:"name"`
			Kind   string `json:"kind"`
			Parent string `json:"parent"`
			Line   int    `json:"line"`
		} `json:"symbols"`
	} `json:"files"`
	Defs     map[string][]string `json:"defs"`
	Refs     map[string][]string `json:"refs"`
	Mentions map[string][]string `json:"mentions"`
	Services map[string]string   `json:"services"`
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
		root:     root,
		files:    make(map[string]*graphFile, len(raw.Files)),
		defs:     raw.Defs,
		refs:     raw.Refs,
		mentions: raw.Mentions,
		services: raw.Services,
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

func (g *projectGraph) importers() map[string][]string {
	reverse := map[string][]string{}
	for p, f := range g.files {
		for _, target := range f.imports {
			reverse[target] = append(reverse[target], p)
		}
	}
	return reverse
}

func (g *projectGraph) serviceOf(p string) string {
	best, bestLen := "", -1
	for name, dir := range g.services {
		if dir == "" || p == dir || strings.HasPrefix(p, strings.TrimSuffix(dir, "/")+"/") {
			if len(dir) > bestLen {
				best, bestLen = name, len(dir)
			}
		}
	}
	return best
}

func (g *projectGraph) isHub(p string) bool {
	return path.Base(p) == "__init__.py" || len(g.files[p].imports) > graphHubFanOut
}

func graphSetOf(items []string) map[string]bool {
	out := map[string]bool{}
	for _, item := range items {
		out[item] = true
	}
	return out
}

// symbolUsers are (defining files, mentioning files) for name or
// Class.method.
func (g *projectGraph) symbolUsers(dotted string) (map[string]bool, map[string]bool) {
	parts := []string{}
	for _, part := range strings.Split(dotted, ".") {
		if part != "" {
			parts = append(parts, part)
		}
	}
	if len(parts) == 0 {
		return nil, nil
	}
	last := parts[len(parts)-1]
	defining, users := graphSetOf(g.defs[last]), graphSetOf(g.refs[last])
	for _, outer := range parts[:len(parts)-1] {
		outerRefs := graphSetOf(g.refs[outer])
		for u := range users {
			if !outerRefs[u] {
				delete(users, u)
			}
		}
		if outerDefs := graphSetOf(g.defs[outer]); len(outerDefs) > 0 {
			for d := range defining {
				if !outerDefs[d] {
					delete(defining, d)
				}
			}
		}
	}
	return defining, users
}

func (g *projectGraph) fileUsers(p string, importers map[string][]string) map[string]bool {
	users := graphSetOf(importers[p])
	for _, s := range g.files[p].symbols {
		if s.parent != "" {
			continue // a method is reached through its type
		}
		if contains(g.defs[s.name], p) {
			for _, u := range g.refs[s.name] {
				users[u] = true
			}
		}
	}
	delete(users, p)
	return users
}

func (g *projectGraph) resolveTarget(target string) string {
	raw := strings.TrimSpace(target)
	if filepath.IsAbs(raw) {
		rel, err := filepath.Rel(g.root, raw)
		if err != nil || strings.HasPrefix(rel, "..") {
			return ""
		}
		raw = rel
	}
	raw = strings.TrimPrefix(filepath.ToSlash(raw), "./")
	if _, ok := g.files[raw]; ok {
		return raw
	}
	var matches []string
	for p := range g.files {
		if strings.HasSuffix(p, "/"+raw) {
			matches = append(matches, p)
		}
	}
	if len(matches) == 1 {
		return matches[0]
	}
	return ""
}

type graphImpact struct {
	targets, unresolved, direct, indirect, tests, services []string
}

func (g *projectGraph) impact(targets []string) graphImpact {
	result := graphImpact{targets: targets}
	origin, changed, direct := map[string]bool{}, map[string]bool{}, map[string]bool{}
	importers := g.importers()
	for _, target := range targets {
		if p := g.resolveTarget(target); p != "" {
			origin[p], changed[p] = true, true
			for u := range g.fileUsers(p, importers) {
				direct[u] = true
			}
			continue
		}
		// Importing the file that defines a symbol is not using it: only
		// files naming it are affected, and the walk starts from them.
		defining, users := g.symbolUsers(target)
		if len(defining) == 0 && len(users) == 0 {
			result.unresolved = append(result.unresolved, target)
			continue
		}
		for d := range defining {
			origin[d] = true
		}
		for u := range users {
			direct[u] = true
		}
	}
	for o := range origin {
		delete(direct, o)
	}
	type step struct {
		path  string
		depth int
	}
	var frontier []step
	visited := map[string]bool{}
	for p := range direct {
		frontier, visited[p] = append(frontier, step{p, 1}), true
	}
	for p := range changed {
		frontier = append(frontier, step{p, 1})
	}
	for p := range origin {
		visited[p] = true
	}
	indirect := map[string]bool{}
	for len(frontier) > 0 {
		s := frontier[0]
		frontier = frontier[1:]
		if s.depth > graphDepth || (!changed[s.path] && g.isHub(s.path)) {
			continue
		}
		for _, parent := range importers[s.path] {
			if !visited[parent] {
				visited[parent], indirect[parent] = true, true
				frontier = append(frontier, step{parent, s.depth + 1})
			}
		}
	}
	sorted := func(m map[string]bool) []string {
		out := make([]string, 0, len(m))
		for k := range m {
			out = append(out, k)
		}
		sort.Strings(out)
		return out
	}
	for p := range direct {
		delete(indirect, p)
	}
	result.direct, result.indirect = sorted(direct), sorted(indirect)
	services := map[string]bool{}
	for _, set := range []map[string]bool{origin, direct, indirect} {
		for p := range set {
			if isTestPath(p) && !origin[p] {
				result.tests = appendNew(result.tests, p)
			}
			if s := g.serviceOf(p); s != "" {
				services[s] = true
			}
		}
	}
	sort.Strings(result.tests)
	result.services = sorted(services)
	return result
}

func (r graphImpact) breadth() string {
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
	targets := strings.Join(r.targets, ", ")
	if targets == "" {
		targets = "(nothing)"
	}
	lines := []string{fmt.Sprintf("Impact of %s: %s", targets, r.breadth())}
	if len(r.unresolved) > 0 {
		lines = append(lines, "  not found: "+strings.Join(r.unresolved, ", "))
	}
	block := func(title string, items []string) {
		if len(items) == 0 {
			return
		}
		lines = append(lines, fmt.Sprintf("  %s (%d)", title, len(items)))
		for i, item := range items {
			if i == limit {
				lines = append(lines, fmt.Sprintf("    … and %d more", len(items)-limit))
				break
			}
			lines = append(lines, "    "+item)
		}
	}
	block("Used directly by", r.direct)
	block("Reached through imports", r.indirect)
	block("Tests", r.tests)
	if len(r.services) > 0 {
		lines = append(lines, "  Services  "+strings.Join(r.services, ", "))
	}
	if len(r.direct)+len(r.indirect)+len(r.tests) == 0 {
		lines = append(lines, "  Nothing else in the repository depends on it.")
	}
	return strings.Join(lines, "\n")
}

func (g *projectGraph) summary() string {
	edges, tests := 0, 0
	for p, f := range g.files {
		edges += len(f.imports)
		if isTestPath(p) {
			tests++
		}
	}
	text := fmt.Sprintf("Project graph: %d files · %d symbols · %d imports · %d test files", len(g.files), len(g.defs), edges, tests)
	if len(g.services) > 0 {
		names := make([]string, 0, len(g.services))
		for name, dir := range g.services {
			if dir == "" {
				dir = "."
			}
			names = append(names, name+" ("+dir+")")
		}
		sort.Strings(names)
		text += "\nServices: " + strings.Join(names, ", ")
	}
	return text + "\n\n/impact <path|symbol> … shows what a change reaches"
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
