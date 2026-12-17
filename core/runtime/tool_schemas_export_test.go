package runtime

import (
	"encoding/json"
	"os"
	"testing"

	"danmo-work/core/domain"
	"danmo-work/core/runtime/tool/builtin"
)

func TestExportBuiltinToolSchemas(t *testing.T) {
	if os.Getenv("UPDATE_TOOL_SCHEMA_FIXTURE") != "1" {
		t.Skip("set UPDATE_TOOL_SCHEMA_FIXTURE=1 to regenerate")
	}
	handlers := []interface{ Schema() domain.ToolSchema }{
		&builtin.SearchKB{}, &builtin.ListKBDocs{}, &builtin.GetKBDoc{}, &builtin.AskUser{},
		&builtin.MemoryUpdate{}, &builtin.MemoryRead{}, &builtin.RecallToolResult{},
	}
	schemas := make([]domain.ToolSchema, 0, len(handlers))
	for _, handler := range handlers {
		schemas = append(schemas, handler.Schema())
	}
	data, err := json.MarshalIndent(schemas, "", "  ")
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile("../../../danmo-agent/tests/fixtures/builtin-tool-schemas.json", append(data, '\n'), 0o644); err != nil {
		t.Fatal(err)
	}
}
