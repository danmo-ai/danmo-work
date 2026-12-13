package service_test

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"danmo-work/core/domain"
	"danmo-work/core/service"
	sqlitestore "danmo-work/core/store/sqlite"
)

func TestReadFileContentKeepsDocumentsBinary(t *testing.T) {
	dir := t.TempDir()
	st, err := sqlitestore.New(filepath.Join(dir, "work.db"))
	if err != nil {
		t.Fatal(err)
	}
	pm := service.NewProjectManager(st, dir)
	ctx := context.Background()
	proj, err := pm.Create(ctx, domain.CreateProjectRequest{Name: "documents", Directory: dir})
	if err != nil {
		t.Fatal(err)
	}
	for _, name := range []string{"sample.pdf", "sample.docx", "sample.xlsx", "sample.pptx"} {
		if err := os.WriteFile(filepath.Join(dir, name), []byte{0x00, 0xff, 0x01}, 0o644); err != nil {
			t.Fatal(err)
		}
		content, err := pm.ReadFileContent(ctx, proj.ID, name)
		if err != nil {
			t.Fatal(err)
		}
		if !content.Binary {
			t.Errorf("%s was decoded as text", name)
		}
		if !strings.HasPrefix(content.Content, "data:") || !strings.Contains(content.Content, ";base64,") {
			t.Errorf("%s content is not a base64 data URL: %q", name, content.Content)
		}
	}
	if err := os.WriteFile(filepath.Join(dir, "notes.txt"), []byte("hello"), 0o644); err != nil {
		t.Fatal(err)
	}
	text, err := pm.ReadFileContent(ctx, proj.ID, "notes.txt")
	if err != nil {
		t.Fatal(err)
	}
	if text.Binary || text.Content != "hello" {
		t.Fatalf("text file changed: binary=%v content=%q", text.Binary, text.Content)
	}
}
