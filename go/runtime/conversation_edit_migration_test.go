package main

import (
	"context"
	"encoding/json"
	"fmt"
	"google.golang.org/genai"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func cloneEditServer(t *testing.T, original *server) *server {
	t.Helper()
	copy := &server{}
	raw, err := json.Marshal(original.snap)
	if err != nil {
		t.Fatal(err)
	}
	if err = json.Unmarshal(raw, &copy.snap); err != nil {
		t.Fatal(err)
	}
	raw, err = json.Marshal(original.contents)
	if err != nil {
		t.Fatal(err)
	}
	if err = json.Unmarshal(raw, &copy.contents); err != nil {
		t.Fatal(err)
	}
	return copy
}

func editState(s *server) string {
	raw, _ := json.Marshal(map[string]any{"snapshot": s.snap, "contents": s.contents, "reset": s.historyReset})
	return string(raw)
}

func TestConversationEditsMatchRetainedCommandOracle(t *testing.T) {
	t.Setenv("ARIA_NATIVE_BINARY", locateRealNativeBinary(t))
	fixtures := []*server{
		{},
		{snap: snapshot{Messages: []message{{"role": "system", "content": "rules"}}}},
		seeded(t),
		{snap: snapshot{Messages: []message{{"role": "user", "content": "first"}, {"role": "assistant", "content": "answer"}, {"role": "user", "content": "second"}, {"role": "assistant", "content": "latest"}}}, contents: []*genai.Content{
			genai.NewContentFromText("first", genai.RoleUser),
			{Role: "model", Parts: []*genai.Part{{ThoughtSignature: []byte("signed"), FunctionCall: &genai.FunctionCall{ID: "pending", Name: "write_file", Args: map[string]any{"path": "never.txt"}}}}},
			genai.NewContentFromText("second", genai.RoleUser), genai.NewContentFromText("latest", genai.RoleModel),
		}},
		{snap: snapshot{Messages: []message{{"role": "user", "content": "same"}, {"role": "assistant", "content": "one"}, {"role": "user", "content": "same"}}}, contents: []*genai.Content{genai.NewContentFromText("same", genai.RoleUser), genai.NewContentFromText("one", genai.RoleModel), genai.NewContentFromText("same", genai.RoleUser)}},
		{snap: snapshot{Messages: []message{{"role": "user", "content": []any{map[string]any{"type": "text", "text": "block"}}}, {"role": "assistant", "content": "answer"}}}},
		{snap: snapshot{Messages: []message{{"role": "user", "content": " "}}}},
		{snap: snapshot{Messages: []message{{"role": "user", "content": "first"}, {"role": "assistant", "tool_calls": []any{map[string]any{"id": "given", "function": map[string]any{"name": "read_file", "arguments": "{}"}}}}, {"role": "user", "content": "last"}}}},
	}
	for i, source := range fixtures {
		for _, operation := range []string{"undo", "regen"} {
			t.Run(fmt.Sprintf("%d_%s", i, operation), func(t *testing.T) {
				want, got := cloneEditServer(t, source), cloneEditServer(t, source)
				prompt := ""
				if operation == "regen" {
					for j := len(want.snap.Messages) - 1; j >= 0; j-- {
						if want.snap.Messages[j]["role"] == "user" {
							prompt, _ = want.snap.Messages[j]["content"].(string)
							break
						}
					}
					if strings.TrimSpace(prompt) == "" {
						before := editState(got)
						if _, err := got.prepareRegen(context.Background()); err == nil || err.Error() != "nothing to regenerate" {
							t.Fatal(err)
						}
						if editState(got) != before {
							t.Fatal("failed regen changed state")
						}
						return
					}
				}
				status, err := oracleUndoConversation(context.Background(), want)
				if err != nil {
					t.Fatal(err)
				}
				if operation == "undo" {
					actual, err := got.undoConversation()
					if err != nil || actual != status {
						t.Fatal(actual, status, err)
					}
				} else {
					actual, err := got.prepareRegen(context.Background())
					if err != nil || actual != prompt {
						t.Fatal(actual, prompt, err)
					}
				}
				if editState(got) != editState(want) {
					t.Fatalf("got %s\nwant %s", editState(got), editState(want))
				}
			})
		}
	}
}

func TestForkPlansMatchRetainedCommandOracle(t *testing.T) {
	t.Setenv("ARIA_NATIVE_BINARY", locateRealNativeBinary(t))
	for _, source := range []*server{{}, seeded(t), {snap: snapshot{ID: "local", Messages: []message{{"role": "user", "content": "你好", "future": true}}, Metadata: map[string]any{"title": "Base", "created_at": "old", "forked_from": "older", "checkpoint_ids": []any{"local-checkpoint"}, "usage": map[string]any{"model_calls": 3}}}}} {
		for _, title := range []string{"", "  New  \n title ", strings.Repeat("中", 90)} {
			before := editState(source)
			want := oracleForkConversation(source, title)
			plan, err := source.conversationPlan(context.Background(), "fork", title)
			if err != nil {
				t.Fatal(err)
			}
			a, _ := json.Marshal(snapshot{Messages: plan.Messages, Metadata: plan.Metadata})
			b, _ := json.Marshal(want)
			cached, _ := json.Marshal(source.contents)
			if string(a) != string(b) || string(cached) != string(plan.Contents) || editState(source) != before {
				t.Fatalf("fork differs %s/%s, cache %s/%s", a, b, cached, plan.Contents)
			}
		}
	}
}

func TestConversationEditFailuresLeaveLiveAndSavedSessionsUnchanged(t *testing.T) {
	s := seeded(t)
	if err := s.persist(); err != nil {
		t.Fatal(err)
	}
	before := editState(s)
	sessions := filepath.Join(s.opts.root, "sessions")
	files, _ := os.ReadDir(sessions)
	saved, _ := os.ReadFile(filepath.Join(sessions, s.snap.ID+".json"))
	self, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	for _, mode := range []string{"missing", "legacy", "edit-missing", "edit-invalid", "wait"} {
		t.Run(mode, func(t *testing.T) {
			t.Setenv("ARIA_NATIVE_BINARY", self)
			t.Setenv("ARIA_HISTORY_FIXTURE", mode)
			if mode == "missing" {
				t.Setenv("ARIA_NATIVE_BINARY", filepath.Join(t.TempDir(), "missing"))
			}
			for _, op := range []string{"undo", "regen", "fork"} {
				timeout := 5 * time.Second
				if mode == "wait" {
					timeout = 80 * time.Millisecond
				}
				ctx, cancel := context.WithTimeout(context.Background(), timeout)
				if op == "fork" {
					_, err = s.forkCommandContext(ctx, "")
				} else {
					_, _, err = s.applyConversationPlan(ctx, op)
				}
				cancel()
				if err == nil {
					t.Fatal("accepted failed helper", op)
				}
				if mode != "wait" && mode != "missing" && err.Error() != "Invalid aria-native conversation edit response" {
					t.Fatal("fixture did not reach response validation", op, err)
				}
				after, _ := os.ReadFile(filepath.Join(sessions, s.snap.ID+".json"))
				entries, _ := os.ReadDir(sessions)
				if editState(s) != before || len(entries) != len(files) || string(after) != string(saved) {
					t.Fatal("failure changed sessions", op)
				}
			}
		})
	}
}

func TestRewindBothPreparesConversationBeforeRestoringFiles(t *testing.T) {
	for _, available := range []bool{false, true} {
		t.Run(fmt.Sprint(available), func(t *testing.T) {
			scope, root, store := checkpointFixture(t)
			id := recordedWrite(t, scope, root, "session", "new.txt", "postimage")
			s := &server{scope: scope, opts: appOptions{root: root}, snap: snapshot{ID: "session", Messages: []message{{"role": "user", "content": "first"}, {"role": "assistant", "content": "answer"}, {"role": "user", "content": "second"}}}}
			before := editState(s)
			binary := filepath.Join(t.TempDir(), "missing")
			if available {
				binary = locateRealNativeBinary(t)
			}
			t.Setenv("ARIA_NATIVE_BINARY", binary)
			result, err := s.rewindCommand(context.Background(), "turn", []string{"both", id, "--yes"})
			path := filepath.Join(scope.workspace, "new.txt")
			if !available {
				data, _ := os.ReadFile(path)
				if err == nil || string(data) != "postimage" || editState(s) != before {
					t.Fatal("helper failure changed files or conversation", result, err)
				}
				if _, err := store.selectRecords(context.Background(), "session", id); err != nil {
					t.Fatal("checkpoint consumed on helper failure", err)
				}
			} else {
				if err != nil || !strings.Contains(result, "Undone (1 messages removed)") || len(s.snap.Messages) != 2 {
					t.Fatal(result, err)
				}
				if _, err := os.Stat(path); !os.IsNotExist(err) {
					t.Fatal("checkpoint file was not removed", err)
				}
			}
		})
	}
}
