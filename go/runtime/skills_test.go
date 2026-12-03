package main

import (
	"context"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"

	"google.golang.org/genai"
)

func writeSkill(t *testing.T, dir, name, body string) {
	t.Helper()
	path := filepath.Join(dir, name, "SKILL.md")
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(body), 0o644); err != nil {
		t.Fatal(err)
	}
}

func TestSkillsAreFoundListedAndActivated(t *testing.T) {
	t.Setenv("ARIA_SKILLS_PATH", "")
	t.Setenv("HOME", t.TempDir())
	t.Setenv("USERPROFILE", os.Getenv("HOME"))
	s := approvalServer(t, config{}, appOptions{})
	project := filepath.Join(s.scope.workspace, ".aria", "skills")
	writeSkill(t, project, "release-notes", "---\nname: release-notes\ndescription: Write release notes from git log\n---\nRead git log since the last tag and group changes.\n")
	writeSkill(t, project, "broken", "no front matter")
	writeSkill(t, filepath.Join(s.opts.root, "skills"), "release-notes", "---\nname: release-notes\ndescription: Shadowed copy\n---\nfirst root wins\n")
	out, err := s.command(context.Background(), "t", "/skills")
	if err != nil || !strings.Contains(out, "release-notes") || strings.Contains(out, "broken") {
		t.Fatal(out, err)
	}
	if out, _ := s.command(context.Background(), "t", "/skills show release-notes"); !strings.Contains(out, "first root wins") {
		t.Fatal("the state directory should come before the project", out)
	}
	prompt, _, handled, err := s.turnPrompt("/skills use release-notes for v2.1")
	if err != nil || !handled || !strings.Contains(prompt, "first root wins") || !strings.Contains(prompt, "Task: for v2.1") {
		t.Fatal(prompt, err)
	}
	if _, _, handled, _ := s.turnPrompt("/skills"); handled {
		t.Fatal("listing treated as a turn")
	}
	var system string
	s.provider = providerFunc(func(_ context.Context, _ []*genai.Content, sys string, _ []*genai.Tool, emit func(string)) (*genai.Content, error) {
		system = sys
		emit("ok")
		return genai.NewContentFromText("ok", genai.RoleModel), nil
	})
	s.done = make(chan struct{})
	s.runTurn(context.Background(), "t", "draft notes with $release-notes please")
	if !strings.Contains(system, "activated these skills") || !strings.Contains(system, "first root wins") {
		t.Fatal("$skill did not reach the model", system)
	}
}

func TestVisionPrompt(t *testing.T) {
	prompt, err := visionPrompt("chart.png what trend?")
	if err != nil || prompt != `what trend? @file:"chart.png"` {
		t.Fatal(prompt, err)
	}
	if prompt, _ := visionPrompt("a.png"); !strings.Contains(prompt, "Describe this image") {
		t.Fatal(prompt)
	}
	if _, err := visionPrompt(""); err == nil {
		t.Fatal("empty accepted")
	}
}

func TestNativeSkillBridgeContract(t *testing.T) {
	binDir := t.TempDir()
	jsonOut := `{"ok":true,"data":{"name":"financial-orchestration","description":"Finance playbook","path":"builtin://financial-orchestration/SKILL.md","content":"Use financial_quote first.","allowed_tools":["read_file"]}}`
	var fakeNative string
	if runtime.GOOS == "windows" {
		fakeNative = filepath.Join(binDir, "aria-native.bat")
		script := "@echo off\r\necho " + jsonOut + "\r\n"
		if err := os.WriteFile(fakeNative, []byte(script), 0o755); err != nil {
			t.Fatal(err)
		}
	} else {
		fakeNative = filepath.Join(binDir, "aria-native")
		script := "#!/bin/sh\nprintf '%s\\n' '" + jsonOut + "'\n"
		if err := os.WriteFile(fakeNative, []byte(script), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	t.Setenv("ARIA_NATIVE_BINARY", fakeNative)

	sk, ok := findSkill(t.TempDir(), t.TempDir(), "financial-orchestration")
	if !ok {
		t.Fatal("expected findSkill to bridge to aria-native read_skill")
	}
	if sk.name != "financial-orchestration" || !strings.Contains(sk.instructions, "financial_quote") {
		t.Fatalf("unexpected bridged skill: %+v", sk)
	}
	if len(sk.allowedTools) != 1 || sk.allowedTools[0] != "read_file" {
		t.Fatalf("expected allowed_tools [read_file], got %v", sk.allowedTools)
	}
}

func TestFoldedSkillDescriptionMatchesCatalogText(t *testing.T) {
	lines := []string{"name: profit-engine", "description: >-", "  Compute profit with explicit currencies.", "  Trigger for 净利润分析.", "metadata:", "  short-description: Other text"}
	got := frontmatterValue(lines, "description")
	if got != "Compute profit with explicit currencies. Trigger for 净利润分析." {
		t.Fatalf("folded description = %q", got)
	}
	literal := frontmatterValue([]string{"description: |-", "  first", "  second", "name: another"}, "description")
	if literal != "first\nsecond" {
		t.Fatalf("literal description = %q", literal)
	}
}

func TestSkillCatalogIncludesMoreThanFifteenSkills(t *testing.T) {
	t.Setenv("ARIA_SKILLS_PATH", "")
	t.Setenv("HOME", t.TempDir())
	t.Setenv("USERPROFILE", os.Getenv("HOME"))
	root, workspace := t.TempDir(), t.TempDir()
	for _, name := range []string{"a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q", "r", "s", "t"} {
		writeSkill(t, filepath.Join(root, "skills"), name, "---\nname: "+name+"\ndescription: >-\n  Useful "+name+" workflow\n---\nPerform the task.\n")
	}
	catalog := availableSkillsCatalog(root, workspace)
	if !strings.Contains(catalog, "$t: Useful t workflow") {
		t.Fatal("catalog silently omitted a discovered skill", catalog)
	}
	if strings.Contains(catalog, ": >-") {
		t.Fatal("folded scalar marker leaked to the model", catalog)
	}
}
