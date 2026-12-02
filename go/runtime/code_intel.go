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
	"regexp"
	"runtime"
	"sort"
	"strconv"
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

func findNativeBinary() string {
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

func checkerCommands(language, rel string) [][]string {
	var specs [][]string
	add := func(argv []string) {
		if _, err := exec.LookPath(argv[0]); err == nil {
			specs = append(specs, argv)
		}
	}
	switch language {
	case "python":
		add([]string{"ruff", "check", "--output-format", "concise", rel})
		add([]string{"pyright", "--outputjson", rel})
		if len(specs) == 0 {
			add([]string{"python3", "-c", pythonSyntaxScript, rel})
		}
	case "go":
		dir := filepath.ToSlash(filepath.Dir(rel))
		if dir == "." || dir == "" {
			dir = "."
		}
		add([]string{"go", "vet", "./" + dir})
	case "javascript":
		add([]string{"npx", "--no-install", "tsc", "--noEmit", "--pretty", "false", "--incremental", "false"})
	case "rust":
		add([]string{"cargo", "check", "--message-format", "short"})
	case "java":
		add([]string{"javac", "-Xlint", rel})
	case "kotlin":
		add([]string{"kotlinc", rel})
	}
	return specs
}

const pythonSyntaxScript = `import ast,sys
p=sys.argv[1]
try:
    ast.parse(open(p,encoding="utf-8").read())
except SyntaxError as e:
    print(f"{p}:{e.lineno or 1}: {e.msg}")
    sys.exit(1)
`

func runLanguageChecks(ctx context.Context, workspace, language, rel string, timeout time.Duration) []map[string]any {
	commands := checkerCommands(language, rel)
	if len(commands) == 0 {
		return nil
	}
	var out []map[string]any
	for _, args := range commands {
		out = append(out, runOneCheck(ctx, workspace, language, rel, args, timeout))
	}
	return out
}

func runOneCheck(ctx context.Context, workspace, language, rel string, args []string, timeout time.Duration) map[string]any {
	if timeout <= 0 {
		timeout = 45 * time.Second
	}
	runArgs := append([]string(nil), args...)
	var cleanup func()
	if runArgs[0] == "cargo" || runArgs[0] == "javac" || runArgs[0] == "kotlinc" {
		dir, err := os.MkdirTemp("", "aria-check-")
		if err == nil {
			cleanup = func() { os.RemoveAll(dir) }
			if runArgs[0] == "cargo" {
				runArgs = append(runArgs, "--target-dir", dir)
			} else {
				runArgs = append([]string{runArgs[0], "-d", dir}, runArgs[1:]...)
			}
		}
	}
	if cleanup != nil {
		defer cleanup()
	}
	runCtx, cancel := context.WithTimeout(ctx, timeout)
	defer cancel()
	cmd := exec.CommandContext(runCtx, runArgs[0], runArgs[1:]...)
	cmd.Dir = workspace
	var output bytes.Buffer
	cmd.Stdout = &output
	cmd.Stderr = &output
	err := cmd.Run()
	code := 0
	text := strings.TrimSpace(output.String())
	if err != nil {
		var exit *exec.ExitError
		if errors.As(err, &exit) {
			code = exit.ExitCode()
		} else if runCtx.Err() != nil {
			code = -1
			text = runCtx.Err().Error()
		} else {
			code = -1
			if text == "" {
				text = err.Error()
			}
		}
	}
	items := diagnosticItems(runArgs[0], text, rel)
	if code != 0 && len(items) == 0 && text != "" {
		items = []map[string]any{{"file": rel, "line": 1, "message": capText(text, 500)}}
	}
	if rel != "" && !strings.HasSuffix(rel, "/") {
		items = filterDiagnosticFile(items, rel)
	}
	return map[string]any{
		"language": language, "command": strings.Join(runArgs, " "), "ran": true,
		"exit_code": code, "diagnostics": capText(text, 8000), "items": items,
	}
}

var (
	diagnosticLine = regexp.MustCompile(`(?m)^(?:\./)?([^\s:][^:\n]*?):(\d+)(?::\d+)?:\s*(.+)$`)
	tscDiagnostic  = regexp.MustCompile(`(?m)^([^\s(][^(]*?)\((\d+),\d+\):\s*(.+)$`)
)

func diagnosticItems(command, text, fallback string) []map[string]any {
	if command == "pyright" {
		if items := pyrightItems(text); items != nil {
			return items
		}
	}
	var items []map[string]any
	for _, match := range tscDiagnostic.FindAllStringSubmatch(text, -1) {
		items = append(items, diagnosticItem(match[1], match[2], match[3], fallback))
	}
	if len(items) > 0 {
		return items
	}
	for _, match := range diagnosticLine.FindAllStringSubmatch(text, -1) {
		items = append(items, diagnosticItem(match[1], match[2], match[3], fallback))
		if len(items) >= 40 {
			break
		}
	}
	return items
}

func diagnosticItem(file, lineText, message, fallback string) map[string]any {
	file = filepath.ToSlash(strings.TrimSpace(file))
	if file == "" {
		file = fallback
	}
	line := 0
	for _, r := range lineText {
		if r < '0' || r > '9' {
			break
		}
		line = line*10 + int(r-'0')
	}
	if line < 1 {
		line = 1
	}
	return map[string]any{"file": file, "line": line, "message": capText(strings.TrimSpace(message), 400)}
}

func pyrightItems(text string) []map[string]any {
	var doc struct {
		GeneralDiagnostics []struct {
			File    string `json:"file"`
			Message string `json:"message"`
			Range   struct {
				Start struct {
					Line int `json:"line"`
				} `json:"start"`
			} `json:"range"`
		} `json:"generalDiagnostics"`
	}
	if json.Unmarshal([]byte(text), &doc) != nil || doc.GeneralDiagnostics == nil {
		return nil
	}
	items := make([]map[string]any, 0, len(doc.GeneralDiagnostics))
	for _, item := range doc.GeneralDiagnostics {
		items = append(items, map[string]any{
			"file": filepath.ToSlash(item.File), "line": item.Range.Start.Line + 1,
			"message": capText(item.Message, 400),
		})
		if len(items) >= 40 {
			break
		}
	}
	return items
}

func filterDiagnosticFile(items []map[string]any, rel string) []map[string]any {
	rel = strings.TrimPrefix(filepath.ToSlash(rel), "./")
	var kept []map[string]any
	for _, item := range items {
		file, _ := item["file"].(string)
		file = strings.TrimPrefix(filepath.ToSlash(file), "./")
		if file == rel || strings.HasSuffix(file, "/"+rel) || strings.HasSuffix(rel, "/"+file) {
			kept = append(kept, item)
		}
	}
	if len(kept) == 0 {
		return items
	}
	return kept
}

func formatDiagnostics(result toolResult) string {
	if result.Error != "" {
		return result.Error
	}
	items, _ := result.Data["items"].([]map[string]any)
	if len(items) == 0 {
		if result.Data["ok"] == true {
			return "No diagnostics."
		}
		checks, _ := result.Data["checks"].([]map[string]any)
		var b strings.Builder
		for _, check := range checks {
			fmtLine := str(check, "error", "")
			if fmtLine == "" {
				fmtLine = str(check, "diagnostics", "")
			}
			if fmtLine != "" {
				b.WriteString(fmtLine)
				b.WriteByte('\n')
			}
		}
		text := strings.TrimSpace(b.String())
		if text == "" {
			return "No diagnostics."
		}
		return text
	}
	var b strings.Builder
	for _, item := range items {
		file, _ := item["file"].(string)
		line, _ := item["line"].(int)
		message, _ := item["message"].(string)
		if b.Len() > 0 {
			b.WriteByte('\n')
		}
		b.WriteString(file)
		b.WriteByte(':')
		b.WriteString(strconv.Itoa(line))
		b.WriteString(": ")
		b.WriteString(message)
	}
	return b.String()
}
