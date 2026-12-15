package main

// Risk assessment for agent actions.
// `AssessCommand` and `AssessTool` delegate to `aria-native risk` (backed by
// `rust/cli/src/risk.rs`), while retaining shared path/regex/approval helpers
// used by other runtime modules.

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"strconv"
	"strings"
	"time"
	"unicode"
)

// pyRegexp compiles a pattern written for Python's re module.
func pyRegexp(pattern string) *regexp.Regexp {
	const word, space, digit = `\p{L}\p{N}_`, `\s\v\x1c-\x1f\x{85}\p{Z}`, `\p{Nd}`
	var out strings.Builder
	inClass := false
	for i := 0; i < len(pattern); i++ {
		c := pattern[i]
		if c == '\\' && i+1 < len(pattern) {
			next := pattern[i+1]
			i++
			class, negated := "", false
			switch next {
			case 'w':
				class = word
			case 's':
				class = space
			case 'd':
				class = digit
			case 'S':
				class, negated = space, true
			}
			switch {
			case class == "":
				out.WriteByte('\\')
				out.WriteByte(next)
			case negated:
				if inClass {
					panic("pyRegexp: \\S inside a class: " + pattern)
				}
				out.WriteString("[^" + class + "]")
			case inClass:
				out.WriteString(class)
			default:
				out.WriteString("[" + class + "]")
			}
			continue
		}
		switch {
		case c == '[' && !inClass:
			inClass = true
			out.WriteByte(c)
			if i+1 < len(pattern) && pattern[i+1] == '^' {
				i++
				out.WriteByte('^')
			}
			if i+1 < len(pattern) && pattern[i+1] == ']' {
				i++
				out.WriteByte(']')
			}
			continue
		case c == ']' && inClass:
			inClass = false
		}
		out.WriteByte(c)
	}
	return regexp.MustCompile(out.String())
}

var levelNames = map[int]string{0: "none", 1: "low", 2: "medium", 3: "high", 4: "critical"}

// Capabilities lists every capability an assessment can name.
var Capabilities = set(
	"filesystem.read", "filesystem.write", "filesystem.delete",
	"process.execute",
	"network.read", "network.write",
	"package.install",
	"git.stage", "git.commit", "git.push", "git.history",
	"github.pr",
	"database.read", "database.write",
	"secret.read",
	"cloud.deploy",
	"system.admin",
	"hardware.flash", "actuator.command",
	"screen.capture", "desktop.control",
	"mcp.external_egress", "credential.vault",
)

// RiskAssessment mirrors RiskAssessment.as_dict().
type RiskAssessment struct {
	Level        int      `json:"level"`
	Name         string   `json:"name"`
	Score        int      `json:"score"`
	Capabilities []string `json:"capabilities"`
	Reversible   bool     `json:"reversible"`
	Reasons      []string `json:"reasons"`
	Hosts        []string `json:"hosts"`
	Files        []string `json:"files"`
	Systems      []string `json:"systems"`
	Summary      string   `json:"summary"`
	cachedCard   []string
	unavailable  bool
}

func (a RiskAssessment) uses(capability string) bool {
	for _, c := range a.Capabilities {
		if c == capability {
			return true
		}
	}
	return false
}

func appendNew(list []string, items ...string) []string {
	for _, item := range items {
		found := false
		for _, existing := range list {
			if existing == item {
				found = true
				break
			}
		}
		if !found {
			list = append(list, item)
		}
	}
	return list
}

func orEmpty(list []string) []string {
	if list == nil {
		return []string{}
	}
	return list
}

func set(items ...string) map[string]bool {
	out := make(map[string]bool, len(items))
	for _, item := range items {
		out[item] = true
	}
	return out
}

func contains(list []string, item string) bool {
	for _, x := range list {
		if x == item {
			return true
		}
	}
	return false
}

var commandAliases = map[string]string{"python": "python3", "pip": "pip3"}

func normalizeCommand(command string) string {
	raw := strings.TrimSpace(command)
	head, rest, found := strings.Cut(raw, " ")
	if alias, ok := commandAliases[head]; ok {
		if found {
			return alias + " " + rest
		}
		return alias
	}
	return raw
}

var shellControl = pyRegexp("[|;&<>`\\n]|\\$\\(")
var trimSuffix = pyRegexp(`(\s+2>&1)?(\s*\|\s*(tail|head)(\s+-n)?\s+-?\d+)?\s*$`)

func hasShellControl(command string) bool { return shellControl.MatchString(command) }

var verificationPrefixes = []string{
	"python3 -m py_compile", "python -m py_compile", "python3 -m pytest", "python -m pytest", "pytest",
	"python3 -m unittest", "python -m unittest", "npm test", "npm run test", "yarn test", "pnpm test",
	"npm run build", "npx tsc --noemit", "tsc --noemit", "go test", "cargo test", "mypy", "ruff check",
}

func isVerificationCommand(command string) bool {
	lowered := strings.TrimSpace(strings.ToLower(command))
	if loc := trimSuffix.FindStringIndex(lowered); loc != nil {
		lowered = lowered[:loc[0]] + lowered[loc[1]:]
	}
	if hasShellControl(lowered) {
		return false
	}
	for _, prefix := range verificationPrefixes {
		if strings.HasPrefix(lowered, prefix) {
			return true
		}
	}
	return false
}

func pyIsSpace(r rune) bool {
	return unicode.IsSpace(r) || r >= 0x1c && r <= 0x1f
}

// posixSplit is shlex.split (posix mode, whitespace splitting). ok is false
// where shlex raises ValueError: an unclosed quote or a trailing backslash.
func posixSplit(s string) (words []string, ok bool) {
	var word strings.Builder
	inWord := false
	runes := []rune(s)
	for i := 0; i < len(runes); i++ {
		c := runes[i]
		switch {
		case c == ' ' || c == '\t' || c == '\r' || c == '\n':
			if inWord {
				words = append(words, word.String())
				word.Reset()
				inWord = false
			}
		case c == '\\':
			if i+1 >= len(runes) {
				return nil, false
			}
			i++
			word.WriteRune(runes[i])
			inWord = true
		case c == '\'':
			inWord = true
			closed := false
			for i++; i < len(runes); i++ {
				if runes[i] == '\'' {
					closed = true
					break
				}
				word.WriteRune(runes[i])
			}
			if !closed {
				return nil, false
			}
		case c == '"':
			inWord = true
			closed := false
			for i++; i < len(runes); i++ {
				if runes[i] == '"' {
					closed = true
					break
				}
				if runes[i] == '\\' && i+1 < len(runes) && (runes[i+1] == '"' || runes[i+1] == '\\') {
					i++
				}
				word.WriteRune(runes[i])
			}
			if !closed {
				return nil, false
			}
		default:
			word.WriteRune(c)
			inWord = true
		}
	}
	if inWord {
		words = append(words, word.String())
	}
	return words, true
}

var patchTarget = pyRegexp(`(?m)^\+\+\+ (?:b/)?(\S+)`)

func toolPaths(params map[string]any) []string {
	var paths []string
	for _, key := range []string{"path", "file_path", "filename", "target", "notebook_path"} {
		if value, ok := params[key].(string); ok && strings.TrimSpace(value) != "" {
			paths = append(paths, strings.TrimSpace(value))
		}
	}
	if patch, ok := params["patch"].(string); ok {
		for _, m := range patchTarget.FindAllStringSubmatch(patch, -1) {
			if m[1] != "/dev/null" {
				paths = append(paths, m[1])
			}
		}
	}
	return paths
}

func expandUser(p string) string {
	if p == "~" || strings.HasPrefix(p, "~/") {
		if home, err := os.UserHomeDir(); err == nil {
			return filepath.Join(home, strings.TrimPrefix(p, "~"))
		}
	}
	return p
}

// resolveLoose is Path.resolve(strict=False): symlinks resolved as far as
// the path exists, the rest appended.
func resolveLoose(p string) string {
	if abs, err := filepath.Abs(p); err == nil {
		p = abs
	}
	rest := ""
	for current := p; ; {
		if resolved, err := filepath.EvalSymlinks(current); err == nil {
			if rest == "" {
				return resolved
			}
			return filepath.Join(resolved, rest)
		}
		parent := filepath.Dir(current)
		if parent == current {
			return p
		}
		rest = filepath.Join(filepath.Base(current), rest)
		current = parent
	}
}

func joinPath(root, path string) string {
	if filepath.IsAbs(path) {
		return path
	}
	if path != "" && os.IsPathSeparator(path[0]) {
		return filepath.VolumeName(root) + path
	}
	return filepath.Join(root, path)
}

func insideRoot(path, root string) bool {
	if root == "" {
		return true
	}
	candidate := joinPath(root, expandUser(path))
	rel, err := filepath.Rel(resolveLoose(root), resolveLoose(candidate))
	return err == nil && rel != ".." && !strings.HasPrefix(rel, ".."+string(filepath.Separator))
}

func callNativeRisk(payload any) (RiskAssessment, bool) {
	bin := findGraphNativeBinary()
	if bin == "" {
		return RiskAssessment{}, false
	}
	raw, err := json.Marshal(payload)
	if err != nil {
		return RiskAssessment{}, false
	}
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	cmd := exec.CommandContext(ctx, bin, "risk")
	cmd.Stdin = bytes.NewReader(raw)
	out, err := cmd.Output()
	if err != nil {
		return RiskAssessment{}, false
	}
	var res struct {
		RiskAssessment
		Card []string `json:"card"`
	}
	if err := json.Unmarshal(out, &res); err != nil {
		return RiskAssessment{}, false
	}
	res.RiskAssessment.Capabilities = orEmpty(res.RiskAssessment.Capabilities)
	res.RiskAssessment.Reasons = orEmpty(res.RiskAssessment.Reasons)
	res.RiskAssessment.Hosts = orEmpty(res.RiskAssessment.Hosts)
	res.RiskAssessment.Files = orEmpty(res.RiskAssessment.Files)
	res.RiskAssessment.Systems = orEmpty(res.RiskAssessment.Systems)
	res.RiskAssessment.cachedCard = res.Card
	return res.RiskAssessment, true
}

const riskEvaluatorUnavailable = "aria-native risk evaluator unavailable"

// AssessCommand delegates to `aria-native risk` (backed by Rust).
func AssessCommand(command string) RiskAssessment {
	if res, ok := callNativeRisk(map[string]any{"command": command, "with_card": true}); ok {
		return res
	}
	return RiskAssessment{
		Level: 4, Name: levelNames[4], Score: 85,
		Capabilities: []string{"process.execute"},
		Reasons:      []string{riskEvaluatorUnavailable},
		unavailable:  true,
		Hosts:        []string{}, Files: []string{}, Systems: []string{},
		Summary: "Risk check unavailable",
	}
}

// AssessTool delegates to `aria-native risk` (backed by Rust).
func AssessTool(tool string, params map[string]any, root string) RiskAssessment {
	if params == nil {
		params = map[string]any{}
	}
	if res, ok := callNativeRisk(map[string]any{
		"tool":      tool,
		"params":    params,
		"root":      root,
		"with_card": true,
	}); ok {
		return res
	}
	return RiskAssessment{
		Level: 4, Name: levelNames[4], Score: 85,
		Capabilities: []string{"process.execute"},
		Reasons:      []string{riskEvaluatorUnavailable},
		unavailable:  true,
		Hosts:        []string{}, Files: []string{}, Systems: []string{},
		Summary: "Risk check unavailable",
	}
}

func riskCommand(stdin io.Reader, stdout, stderr io.Writer) int {
	var requests []struct {
		Command   *string        `json:"command"`
		Tool      string         `json:"tool"`
		Params    map[string]any `json:"params"`
		Root      string         `json:"root"`
		Mode      *string        `json:"mode"`
		AutoLevel any            `json:"auto_level"`
	}
	if err := json.NewDecoder(io.LimitReader(stdin, 1<<20)).Decode(&requests); err != nil {
		fmt.Fprintln(stderr, "risk: expected a JSON array of requests:", err)
		return 2
	}
	out := make([]any, 0, len(requests))
	for _, r := range requests {
		var a RiskAssessment
		if r.Command != nil {
			a = AssessCommand(*r.Command)
		} else {
			a = AssessTool(r.Tool, r.Params, r.Root)
		}
		if r.Mode == nil {
			out = append(out, a)
			continue
		}
		out = append(out, map[string]any{"assessment": a, "requirement": approvalRequirement(a, *r.Mode, r.AutoLevel), "card": riskCard(a)})
	}
	if err := json.NewEncoder(stdout).Encode(out); err != nil {
		return 2
	}
	return 0
}

const maxAutoLevel = 2

func pyInt(value any) (int, bool) {
	switch v := value.(type) {
	case float64:
		if v != v || v > 1<<62 || v < -(1<<62) {
			return 0, false
		}
		return int(v), true
	case int:
		return v, true
	case bool:
		if v {
			return 1, true
		}
		return 0, true
	case string:
		n, err := strconv.Atoi(strings.TrimSpace(strings.ReplaceAll(v, "_", "")))
		return n, err == nil
	}
	return 0, false
}

func approvalRequirement(a RiskAssessment, mode string, autoLevel any) string {
	if a.Level >= 4 {
		return "always"
	}
	ceiling, ok := pyInt(autoLevel)
	if !ok {
		ceiling = 1
	}
	ceiling = max(0, min(maxAutoLevel, ceiling))
	if mode == "risk" && a.Level <= ceiling {
		return "auto"
	}
	return "ask"
}

func riskCard(a RiskAssessment) []string {
	if len(a.cachedCard) > 0 {
		return append([]string(nil), a.cachedCard...)
	}
	bin := findGraphNativeBinary()
	if bin != "" {
		if raw, err := json.Marshal(map[string]any{"op": "card", "assessment": a}); err == nil {
			ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
			defer cancel()
			cmd := exec.CommandContext(ctx, bin, "risk")
			cmd.Stdin = bytes.NewReader(raw)
			if out, err := cmd.Output(); err == nil {
				var resp struct {
					Card []string `json:"card"`
				}
				if json.Unmarshal(out, &resp) == nil && len(resp.Card) > 0 {
					return resp.Card
				}
			}
		}
	}
	return []string{fmt.Sprintf("Risk     L%d %s · %d/100", a.Level, a.Name, a.Score)}
}
