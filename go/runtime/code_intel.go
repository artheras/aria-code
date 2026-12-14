package main

import (
	"bytes"
	"context"
	"crypto/sha1"
	"encoding/hex"
	"encoding/json"
	"errors"
	"io/fs"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"sort"
	"strings"
	"sync"
	"time"
)

type symbolHit struct {
	File string `json:"file"`
	Line int    `json:"line,omitempty"`
	Kind string `json:"kind,omitempty"`
}

type graphMemoEntry struct {
	key   string
	graph *projectGraph
}

var (
	graphMemoMu sync.Mutex
	graphMemo   = map[string]graphMemoEntry{}
)

func graphFingerprint(ctx context.Context, root string) string {
	head, _ := git(ctx, root, nil, 3*time.Second, "rev-parse", "HEAD")
	status, _ := git(ctx, root, nil, 3*time.Second, "status", "--porcelain")
	if head == "" && status == "" {
		info, err := os.Stat(root)
		if err != nil {
			return root
		}
		return info.ModTime().UTC().Format(time.RFC3339Nano)
	}
	sum := sha1.Sum([]byte(head + "\n" + status))
	return hex.EncodeToString(sum[:])
}

func cachedProjectGraph(ctx context.Context, root string) (*projectGraph, error) {
	key := graphFingerprint(ctx, root)
	graphMemoMu.Lock()
	if entry, ok := graphMemo[root]; ok && entry.key == key && entry.graph != nil {
		graph := entry.graph
		graphMemoMu.Unlock()
		return graph, nil
	}
	graphMemoMu.Unlock()
	graph, err := buildProjectGraph(ctx, root)
	if err != nil {
		return nil, err
	}
	graphMemoMu.Lock()
	graphMemo[root] = graphMemoEntry{key: key, graph: graph}
	graphMemoMu.Unlock()
	return graph, nil
}

func findSymbolTool(ctx context.Context, s *scope, params map[string]any) toolResult {
	if err := noHostFlags(params); err != nil {
		return failed(err)
	}
	name := strings.TrimSpace(str(params, "name", ""))
	if name == "" || len(name) > 200 || strings.ContainsRune(name, 0) {
		return failed(errors.New("name must be a symbol of 1 to 200 bytes"))
	}
	root := s.workspace
	if raw := strings.TrimSpace(str(params, "path", "")); raw != "" {
		opened, err := s.open(raw, false)
		if err != nil {
			return failed(err)
		}
		opened.Close()
		info, err := os.Stat(opened.absolute)
		if err != nil {
			return failed(err)
		}
		if !info.IsDir() {
			return failed(errors.New("find_symbol path must be a directory"))
		}
		root = opened.absolute
	}
	if bridged, ok := nativeFindSymbol(ctx, root, name); ok {
		return bridged
	}
	graph, err := cachedProjectGraph(ctx, root)
	if err != nil {
		return failed(err)
	}
	query := name
	if len(graph.defs[query]) == 0 {
		folded := strings.ToLower(query)
		var names []string
		for defined := range graph.defs {
			lower := strings.ToLower(defined)
			if lower == folded || strings.HasPrefix(lower, folded) {
				names = append(names, defined)
			}
		}
		sort.Strings(names)
		if len(names) == 1 {
			query = names[0]
		} else if len(names) > 1 {
			if len(names) > 20 {
				names = names[:20]
			}
			return toolResult{Success: true, Data: map[string]any{"name": name, "matches": names, "note": "several symbols match; ask again with the exact name"}}
		}
	}
	defs := symbolSites(graph, query)
	refs := append([]string(nil), graph.mentions[query]...)
	if refs == nil {
		refs = append([]string(nil), graph.refs[query]...)
	}
	truncated := len(graph.mentions[query]) >= 40
	return toolResult{Success: true, Data: map[string]any{
		"name": query, "definitions": defs, "references": refs,
		"definition_count": len(defs), "reference_count": len(refs),
		"references_truncated": truncated,
	}}
}

func findNativeBinaryInDir(dir string) string {
	if strings.TrimSpace(dir) == "" {
		return ""
	}
	binName := "aria-native"
	if runtime.GOOS == "windows" {
		binName = "aria-native.exe"
	}
	candidate := filepath.Join(dir, binName)
	if info, err := os.Stat(candidate); err == nil && !info.IsDir() {
		return candidate
	}
	return ""
}

// Packaged runtimes live next to the launcher; PyInstaller puts the Rust
// companion under _internal. Never resolve this path from the workspace.
func findBundledNativeBinary(executable string) string {
	dir := filepath.Dir(executable)
	if sibling := findNativeBinaryInDir(dir); sibling != "" {
		return sibling
	}
	return findNativeBinaryInDir(filepath.Join(dir, "_internal"))
}

func findNativeBinary() string {
	if configured := strings.TrimSpace(os.Getenv("ARIA_NATIVE_BINARY")); configured != "" {
		if info, err := os.Stat(configured); err == nil && !info.IsDir() {
			return configured
		}
	}
	if exe, err := os.Executable(); err == nil {
		if sibling := findBundledNativeBinary(exe); sibling != "" {
			return sibling
		}
	}
	path, err := exec.LookPath("aria-native")
	if err != nil {
		return ""
	}
	return path
}

// runNativeWorkspaceTool invokes `aria-native -C <workspace> native-tool <toolName> <jsonArgs>`
// so Go runtime tools can share the Rust implementation as the single source of truth.
func runNativeWorkspaceTool(ctx context.Context, workspace, toolName string, params map[string]any) (map[string]any, bool) {
	bin := findNativeBinary()
	if bin == "" {
		return nil, false
	}
	rawArgs, err := json.Marshal(params)
	if err != nil {
		return nil, false
	}
	runCtx, cancel := context.WithTimeout(ctx, 10*time.Second)
	defer cancel()
	cmd := exec.CommandContext(runCtx, bin, "-C", workspace, "native-tool", toolName, string(rawArgs))
	out, err := cmd.Output()
	if err != nil {
		return nil, false
	}
	var parsed struct {
		OK   bool           `json:"ok"`
		Data map[string]any `json:"data"`
	}
	if err := json.Unmarshal(out, &parsed); err != nil || !parsed.OK || parsed.Data == nil {
		return nil, false
	}
	return parsed.Data, true
}

// nativeFindSymbol delegates symbol lookup to `aria-native -C <root> index find-symbol`
// so Rust remains the single source of truth when the native binary is installed.
func nativeFindSymbol(ctx context.Context, root, name string) (toolResult, bool) {
	bin := findNativeBinary()
	if bin == "" {
		return toolResult{}, false
	}
	reqBody, err := json.Marshal(map[string]string{"name": name})
	if err != nil {
		return toolResult{}, false
	}
	callCtx, cancel := context.WithTimeout(ctx, 3*time.Second)
	defer cancel()
	cmd := exec.CommandContext(callCtx, bin, "-C", root, "index", "find-symbol")
	cmd.Stdin = bytes.NewReader(reqBody)
	out, err := cmd.Output()
	if err != nil {
		return toolResult{}, false
	}
	var parsed struct {
		Name        string      `json:"name"`
		Definitions []symbolHit `json:"definitions"`
		References  []string    `json:"references"`
		DefCount    int         `json:"definition_count"`
		RefCount    int         `json:"reference_count"`
		Truncated   bool        `json:"references_truncated"`
	}
	if err := json.Unmarshal(out, &parsed); err != nil || parsed.DefCount == 0 {
		return toolResult{}, false
	}
	if parsed.References == nil {
		parsed.References = []string{}
	}
	return toolResult{Success: true, Data: map[string]any{
		"name": parsed.Name, "definitions": parsed.Definitions, "references": parsed.References,
		"definition_count": parsed.DefCount, "reference_count": parsed.RefCount,
		"references_truncated": parsed.Truncated, "source": "aria-native",
	}}, true
}

func symbolSites(graph *projectGraph, name string) []symbolHit {
	var hits []symbolHit
	for _, file := range graph.defs[name] {
		entry := graph.files[file]
		if entry == nil {
			hits = append(hits, symbolHit{File: file})
			continue
		}
		found := false
		for _, symbol := range entry.symbols {
			if symbol.name == name {
				hits = append(hits, symbolHit{File: file, Line: symbol.line, Kind: symbol.kind})
				found = true
			}
		}
		if !found {
			hits = append(hits, symbolHit{File: file})
		}
	}
	return hits
}

func codeDiagnosticsTool(ctx context.Context, s *scope, params map[string]any) toolResult {
	return diagnose(ctx, s, params, 45*time.Second)
}

func editDiagnostics(ctx context.Context, s *scope, path string) []map[string]any {
	if s == nil || strings.TrimSpace(path) == "" || graphLanguageOf(path) == "" {
		return nil
	}
	result := diagnose(ctx, s, map[string]any{"path": path}, 20*time.Second)
	if !result.Success {
		return nil
	}
	items, _ := result.Data["items"].([]map[string]any)
	return items
}

func diagnose(ctx context.Context, s *scope, params map[string]any, timeout time.Duration) toolResult {
	if err := noHostFlags(params); err != nil {
		return failed(err)
	}
	raw := strings.TrimSpace(str(params, "path", "."))
	opened, err := s.open(raw, false)
	if err != nil {
		return failed(err)
	}
	opened.Close()
	info, err := os.Stat(opened.absolute)
	if err != nil {
		return failed(err)
	}
	rel, err := filepath.Rel(s.workspace, opened.absolute)
	if err != nil {
		return failed(err)
	}
	rel = filepath.ToSlash(rel)
	if rel == "." {
		rel = ""
	}
	languages := map[string]string{}
	if info.IsDir() {
		matches, err := languagesIn(ctx, s, opened.absolute)
		if err != nil {
			return failed(err)
		}
		for language, sample := range matches {
			languages[language] = sample
		}
	} else {
		language := graphLanguageOf(rel)
		if language == "" {
			return failed(errors.New("no checker for " + rel))
		}
		languages[language] = rel
	}
	if len(languages) == 0 {
		return failed(errors.New("no supported source files to check"))
	}
	checks := []map[string]any{}
	var items []map[string]any
	okAll := true
	for _, language := range []string{"python", "go", "javascript", "rust", "java", "kotlin"} {
		sample, wanted := languages[language]
		if !wanted {
			continue
		}
		ran := runLanguageChecks(ctx, s.workspace, language, sample, timeout)
		if len(ran) == 0 {
			checks = append(checks, map[string]any{"language": language, "ran": false, "error": "no " + language + " checker found on PATH"})
			okAll = false
			continue
		}
		for _, check := range ran {
			checks = append(checks, check)
			if code, _ := check["exit_code"].(int); code != 0 {
				okAll = false
			}
			if found, _ := check["items"].([]map[string]any); len(found) > 0 {
				items = append(items, found...)
			}
		}
	}
	if items == nil {
		items = []map[string]any{}
	}
	return toolResult{Success: true, Data: map[string]any{"path": opened.absolute, "ok": okAll, "checks": checks, "items": items}}
}

func languagesIn(ctx context.Context, s *scope, dir string) (map[string]string, error) {
	opened, err := s.open(dir, false)
	if err != nil {
		return nil, err
	}
	defer opened.Close()
	base, err := filepath.Rel(s.workspace, opened.absolute)
	if err != nil {
		return nil, err
	}
	found := map[string]string{}
	err = walk(ctx, opened, "**/*", 5000, func(rel string, entry fs.DirEntry) error {
		if entry.IsDir() {
			name := filepath.Base(rel)
			if graphSkipDirs[name] || strings.HasPrefix(name, ".") {
				return fs.SkipDir
			}
			return nil
		}
		language := graphLanguageOf(rel)
		if language == "" {
			return nil
		}
		if _, ok := found[language]; ok {
			return nil
		}
		sample := rel
		if base != "." {
			sample = filepath.ToSlash(filepath.Join(base, rel))
		}
		found[language] = sample
		if len(found) >= 6 {
			return errEnoughLanguages
		}
		return nil
	})
	if err != nil && !errors.Is(err, errEnoughLanguages) {
		return nil, err
	}
	return found, nil
}

var errEnoughLanguages = errors.New("enough languages")

func runLanguageChecks(ctx context.Context, workspace, language, rel string, timeout time.Duration) []map[string]any {
	bin := findGraphNativeBinary()
	if bin == "" {
		return nil
	}
	reqBody, err := json.Marshal(map[string]any{
		"op":       "run",
		"language": language,
		"rel":      rel,
	})
	if err != nil {
		return nil
	}
	if timeout <= 0 {
		timeout = 45 * time.Second
	}
	runCtx, cancel := context.WithTimeout(ctx, timeout)
	defer cancel()
	cmd := exec.CommandContext(runCtx, bin, "-C", workspace, "diagnostics")
	cmd.Stdin = bytes.NewReader(reqBody)
	out, err := cmd.Output()
	if err != nil {
		return nil
	}
	var raw []map[string]any
	if err := json.Unmarshal(out, &raw); err != nil {
		return nil
	}
	for _, check := range raw {
		if code, ok := check["exit_code"].(float64); ok {
			check["exit_code"] = int(code)
		}
		if rawItems, ok := check["items"].([]any); ok {
			items := make([]map[string]any, 0, len(rawItems))
			for _, item := range rawItems {
				if m, ok := item.(map[string]any); ok {
					if l, okL := m["line"].(float64); okL {
						m["line"] = int(l)
					}
					items = append(items, m)
				}
			}
			check["items"] = items
		}
	}
	return raw
}

func diagnosticItems(command, text, fallback string) []map[string]any {
	bin := findGraphNativeBinary()
	if bin == "" {
		return nil
	}
	reqBody, err := json.Marshal(map[string]any{
		"op":       "parse",
		"command":  command,
		"text":     text,
		"fallback": fallback,
	})
	if err != nil {
		return nil
	}
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	cmd := exec.CommandContext(ctx, bin, "diagnostics")
	cmd.Stdin = bytes.NewReader(reqBody)
	out, err := cmd.Output()
	if err != nil {
		return nil
	}
	var raw []map[string]any
	if err := json.Unmarshal(out, &raw); err != nil {
		return nil
	}
	for _, item := range raw {
		if l, ok := item["line"].(float64); ok {
			item["line"] = int(l)
		}
	}
	return raw
}

func formatDiagnostics(result toolResult) string {
	if result.Error != "" {
		return result.Error
	}
	bin := findGraphNativeBinary()
	if bin == "" {
		return "No diagnostics."
	}
	reqBody, err := json.Marshal(map[string]any{
		"op":     "format",
		"error":  result.Error,
		"ok":     result.Data["ok"] == true,
		"items":  result.Data["items"],
		"checks": result.Data["checks"],
	})
	if err != nil {
		return "No diagnostics."
	}
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	cmd := exec.CommandContext(ctx, bin, "diagnostics")
	cmd.Stdin = bytes.NewReader(reqBody)
	out, err := cmd.Output()
	if err != nil {
		return "No diagnostics."
	}
	var resp struct {
		Text string `json:"text"`
	}
	if json.Unmarshal(out, &resp) != nil {
		return "No diagnostics."
	}
	return resp.Text
}
