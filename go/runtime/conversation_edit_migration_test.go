package main

import (
	"context"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"google.golang.org/genai"
)

func editState(s *server) string {
	raw, _ := json.Marshal(map[string]any{"snapshot": s.snap, "contents": s.contents, "reset": s.historyReset})
	return string(raw)
}

func TestConversationEditsCommitValidatedRustPlans(t *testing.T) {
	t.Setenv("ARIA_NATIVE_BINARY", locateRealNativeBinary(t))

	empty := &server{}
	if status, err := empty.undoConversation(); err != nil || status != "Nothing to undo." {
		t.Fatal(status, err)
	}
	if _, err := empty.prepareRegen(context.Background()); err == nil || err.Error() != "nothing to regenerate" {
		t.Fatal(err)
	}

	whitespace := &server{snap: snapshot{Messages: []message{{"role": "user", "content": " "}}}}
	before := editState(whitespace)
	if _, err := whitespace.prepareRegen(context.Background()); err == nil || err.Error() != "nothing to regenerate" {
		t.Fatal(err)
	}
	if editState(whitespace) != before {
		t.Fatal("failed regen changed state")
	}

	signed := &server{
		snap: snapshot{Messages: []message{
			{"role": "user", "content": "first"}, {"role": "assistant", "content": "answer"},
			{"role": "user", "content": "second"}, {"role": "assistant", "content": "latest"},
		}},
		contents: []*genai.Content{
			genai.NewContentFromText("first", genai.RoleUser),
			{Role: "model", Parts: []*genai.Part{{ThoughtSignature: []byte("signed"), FunctionCall: &genai.FunctionCall{ID: "pending", Name: "write_file", Args: map[string]any{"path": "never.txt"}}}}},
			genai.NewContentFromText("second", genai.RoleUser),
			genai.NewContentFromText("latest", genai.RoleModel),
		},
	}
	status, err := signed.undoConversation()
	if err != nil || status != "Undone (2 messages removed)." || len(signed.snap.Messages) != 2 || !signed.historyReset {
		t.Fatal(status, err, len(signed.snap.Messages))
	}
	if len(signed.contents) != 3 || signed.contents[1].Parts[0].ThoughtSignature == nil || signed.contents[2].Parts[0].FunctionResponse == nil {
		t.Fatal("signed cache was not retained with a settled pending call", signed.contents)
	}
	if ok, _ := signed.contents[2].Parts[0].FunctionResponse.Response["success"].(bool); ok {
		t.Fatal("pending call was marked successful")
	}

	legacy := &server{snap: snapshot{Messages: []message{
		{"role": "user", "content": "first"},
		{"role": "assistant", "tool_calls": []any{map[string]any{"id": "given", "function": map[string]any{"name": "read_file", "arguments": "{}"}}}},
		{"role": "user", "content": "last"},
	}}}
	prompt, err := legacy.prepareRegen(context.Background())
	if err != nil || prompt != "last" || len(legacy.snap.Messages) != 2 || len(legacy.contents) != 3 {
		t.Fatal(prompt, err, legacy.snap.Messages, legacy.contents)
	}
	if legacy.contents[1].Parts[0].FunctionCall.ID != "given" {
		t.Fatal("legacy reconstruction lost supplied call id", legacy.contents)
	}

	seed := seeded(t)
	prompt, err = seed.prepareRegen(context.Background())
	if err != nil || prompt != "second question" || len(seed.snap.Messages) != 2 || len(seed.contents) != 2 {
		t.Fatal(prompt, err, seed.snap.Messages, seed.contents)
	}

	source := seeded(t)
	source.snap.ID = "local"
	source.snap.Metadata = map[string]any{"title": "Base", "created_at": "old", "forked_from": "older", "checkpoint_ids": []any{"local-checkpoint"}}
	before = editState(source)
	plan, err := source.conversationPlan(context.Background(), "fork", "  New  \n title ")
	if err != nil || !*plan.Changed || plan.Metadata["title"] != "New title" || plan.Metadata["forked_from"] != "local" {
		t.Fatal(plan, err)
	}
	if _, ok := plan.Metadata["created_at"]; ok {
		t.Fatal("fork retained created_at", plan.Metadata)
	}
	if editState(source) != before {
		t.Fatal("fork planning mutated the live session")
	}
	out, err := source.forkCommandContext(context.Background(), strings.Repeat("中", 90))
	if err != nil || !strings.Contains(out, "Forked to ") || editState(source) != before {
		t.Fatal(out, err)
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
