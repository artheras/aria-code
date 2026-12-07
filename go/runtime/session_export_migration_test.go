package main

import (
	"context"
	"io"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func TestSessionExporterUnavailableNeverWrites(t *testing.T) {
	// Use a real executable which is not the serializer, including on Windows.
	t.Setenv("ARIA_NATIVE_BINARY", os.Args[0])
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	if _, _, _, err := sessionExportContext(ctx, "json", exportConversation(), time.Now()); err == nil {
		t.Fatal("cancelled serializer succeeded")
	}
	missing := filepath.Join(t.TempDir(), "does-not-exist")
	t.Setenv("ARIA_NATIVE_BINARY", missing)
	t.Setenv("PATH", t.TempDir())
	if _, _, _, err := sessionExport("json", exportConversation(), time.Now()); err == nil {
		t.Fatal("missing serializer silently fell back")
	}
}

func TestExportResponseBufferActuallyBoundsCopiedOutput(t *testing.T) {
	buffer := exportBuffer{limit: 16}
	// Hide WriterTo/ReaderFrom fast paths: writes must still hit our bound.
	_, err := io.Copy(&buffer, struct{ io.Reader }{strings.NewReader(strings.Repeat("x", 4096))})
	if err != nil || !buffer.exceeded || buffer.buffer.Len() != 16 {
		t.Fatal("unbounded helper output", err, buffer.buffer.Len())
	}
}
