package main

import (
	"bytes"
	"context"
	"encoding/json"
	"os"
	"os/exec"
	"sort"
	"strings"
	"time"
)

// Symbol names on a delivery report. Delegates diff reversal and symbol-body
// comparison to `aria-native index delivery-symbols` (backed by `rust/graph`).

type deliveryChange struct {
	kind       string
	name       string
	symbolKind string
	label      string
}

type nativeDeliveryChange struct {
	Kind       string `json:"kind"`
	Name       string `json:"name"`
	SymbolKind string `json:"symbol_kind"`
	Label      string `json:"label"`
}

func (l *DeliveryLedger) symbolChanges(path string) []deliveryChange {
	diffs := l.fileDiffs[path]
	if len(diffs) == 0 || graphLanguageOf(path) == "" {
		return nil
	}
	body, err := os.ReadFile(path)
	if err != nil {
		return nil
	}
	bin := findGraphNativeBinary()
	if bin == "" {
		return nil
	}
	reqBody, err := json.Marshal(map[string]any{
		"path":  path,
		"after": string(body),
		"diffs": diffs,
	})
	if err != nil {
		return nil
	}
	ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer cancel()
	root := l.root
	if strings.TrimSpace(root) == "" {
		root = "."
	}
	cmd := exec.CommandContext(ctx, bin, "-C", root, "index", "delivery-symbols")
	cmd.Stdin = bytes.NewReader(reqBody)
	out, err := cmd.Output()
	if err != nil {
		return nil
	}
	var parsed []nativeDeliveryChange
	if err := json.Unmarshal(out, &parsed); err != nil {
		return nil
	}
	changes := make([]deliveryChange, 0, len(parsed))
	for _, item := range parsed {
		changes = append(changes, deliveryChange{
			kind:       item.Kind,
			name:       item.Name,
			symbolKind: item.SymbolKind,
			label:      item.Label,
		})
	}
	return changes
}

func symbolLabels(changes []deliveryChange) []string {
	if len(changes) == 0 {
		return nil
	}
	labels := make([]string, len(changes))
	for i, change := range changes {
		if change.label != "" {
			labels[i] = change.label
		} else {
			labels[i] = change.name + " " + change.kind
		}
	}
	return labels
}

func (l *DeliveryLedger) testedBy(changes []deliveryChange) []string {
	if l.root == "" || len(changes) == 0 {
		return nil
	}
	graph := loadCachedProjectGraph(l.root)
	if graph == nil {
		return nil
	}
	found := map[string]bool{}
	for _, change := range changes {
		if change.kind == "removed" {
			continue
		}
		parts := strings.Split(change.name, ".")
		files := stringSet(graph.refs[parts[len(parts)-1]])
		for _, outer := range parts[:len(parts)-1] {
			files = intersectSets(files, stringSet(graph.refs[outer]))
		}
		for file := range files {
			if isTestPath(file) {
				found[file] = true
			}
		}
	}
	if len(found) == 0 {
		return nil
	}
	out := make([]string, 0, len(found))
	for file := range found {
		out = append(out, file)
	}
	sort.Strings(out)
	return out
}

func stringSet(items []string) map[string]bool {
	out := map[string]bool{}
	for _, item := range items {
		out[item] = true
	}
	return out
}

func intersectSets(a, b map[string]bool) map[string]bool {
	out := map[string]bool{}
	for item := range a {
		if b[item] {
			out[item] = true
		}
	}
	return out
}
