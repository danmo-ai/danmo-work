package plugins

import (
	"io/fs"
	"strings"
	"testing"

	"gopkg.in/yaml.v3"
)

func TestBuiltinPluginNames(t *testing.T) {
	names := BuiltinPluginNames()
	want := map[string]bool{
		"github": true, "danmo-make": true, "danmo-novel": true,
		"browser": true, "computer": true, "blender": true, "ui-test": true,
		"implementer": true, "explorer": true, "reviewer": true,
		"researcher": true, "document": true, "data": true,
	}
	if len(names) != len(want) {
		t.Fatalf("names=%v want %d entries", names, len(want))
	}
	for _, n := range names {
		if !want[n] {
			t.Errorf("unexpected plugin %q", n)
		}
	}
}

func TestBuiltinPluginManifestsAndExperts(t *testing.T) {
	for _, name := range BuiltinPluginNames() {
		data, err := fs.ReadFile(FS, name+"/plugin.json")
		if err != nil {
			t.Fatalf("%s: plugin.json: %v", name, err)
		}
		if !strings.Contains(string(data), `"name": "`+name+`"`) {
			t.Errorf("%s: plugin.json name mismatch", name)
		}
		expertPath := name + "/ai.danmo.work/experts/" + name + ".md"
		ed, err := fs.ReadFile(FS, expertPath)
		if err != nil {
			t.Fatalf("%s: expert: %v", name, err)
		}
		var fm struct {
			ID     string `yaml:"id"`
			Source string `yaml:"source"`
			Mode   string `yaml:"mode"`
		}
		parts := strings.SplitN(string(ed), "---", 3)
		if len(parts) < 3 {
			t.Fatalf("%s: missing frontmatter", name)
		}
		if err := yaml.Unmarshal([]byte(parts[1]), &fm); err != nil {
			t.Fatalf("%s: frontmatter: %v", name, err)
		}
		if fm.ID != name {
			t.Errorf("%s: id=%q", name, fm.ID)
		}
		if fm.Source != "builtin" {
			t.Errorf("%s: source=%q want builtin", name, fm.Source)
		}
		if fm.Mode != "subagent" {
			t.Errorf("%s: mode=%q want subagent", name, fm.Mode)
		}
	}
}

func TestDocumentPluginAbsorbedComms(t *testing.T) {
	ed, err := fs.ReadFile(FS, "document/ai.danmo.work/experts/document.md")
	if err != nil {
		t.Fatal(err)
	}
	body := string(ed)
	for _, needle := range []string{"email", "notification", "workplace writing"} {
		if !strings.Contains(strings.ToLower(body), strings.ToLower(needle)) {
			t.Errorf("document expert missing comms coverage for %q", needle)
		}
	}
	if _, err := fs.Stat(FS, "comms/plugin.json"); err == nil {
		t.Fatal("comms should not be a separate plugin after merge")
	}
}

func TestDanmoNovelPluginIsThinMCP(t *testing.T) {
	// danmo-novel mirrors danmo-make: thin MCP-driven expert + one skill, no KB,
	// no filesystem/gate tools, no novel expert leftovers.
	if _, err := fs.Stat(FS, "novel"); err == nil {
		t.Fatal("novel plugin should be removed (replaced by danmo-novel)")
	}
	expert, err := fs.ReadFile(FS, "danmo-novel/ai.danmo.work/experts/danmo-novel.md")
	if err != nil {
		t.Fatal(err)
	}
	body := string(expert)
	for _, banned := range []string{"exec_shell", "novel_gate", "kb-novel-craft"} {
		if strings.Contains(body, banned) {
			t.Fatalf("danmo-novel expert must not reference %q", banned)
		}
	}
	if !strings.Contains(body, "mcp_servers:") || !strings.Contains(body, "danmo-novel") {
		t.Fatal("danmo-novel expert must bind the danmo-novel MCP server")
	}
	if _, err := fs.ReadFile(FS, "danmo-novel/skills/danmo-novel/SKILL.md"); err != nil {
		t.Fatal(err)
	}
	if _, err := fs.Stat(FS, "danmo-novel/ai.danmo.work/knowledge"); err == nil {
		t.Fatal("danmo-novel should not ship a knowledge base")
	}
	mcpRaw, err := fs.ReadFile(FS, "danmo-novel/mcp.json")
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(string(mcpRaw), "danmo-novel") || !strings.Contains(string(mcpRaw), "7804") {
		t.Fatalf("danmo-novel mcp.json should bind :7804: %s", mcpRaw)
	}
}

func TestDocumentPluginPacksOfficeIRKnowledge(t *testing.T) {
	meta, err := fs.ReadFile(FS, "document/ai.danmo.work/knowledge/_meta.json")
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(string(meta), `"id": "kb-office-ir"`) {
		t.Fatalf("document KB meta missing stable id: %s", meta)
	}
	for _, p := range []string{
		"document/ai.danmo.work/knowledge/01-format-matrix.md",
		"document/ai.danmo.work/knowledge/02-slides-ir.md",
		"document/ai.danmo.work/knowledge/03-sheet-ir.md",
		"document/ai.danmo.work/knowledge/04-doc-ir.md",
	} {
		if _, err := fs.ReadFile(FS, p); err != nil {
			t.Fatalf("%s: %v", p, err)
		}
	}
	doc, err := fs.ReadFile(FS, "document/ai.danmo.work/experts/document.md")
	if err != nil {
		t.Fatal(err)
	}
	s := string(doc)
	if !strings.Contains(s, "kb-office-ir") {
		t.Fatal("document expert must bind kb-office-ir")
	}
	if !strings.Contains(s, "search_kb") {
		t.Fatal("document expert must expose search_kb for IR KB")
	}
}

func TestBrowserAndComputerPluginsPackSkills(t *testing.T) {
	if _, err := fs.ReadFile(FS, "browser/skills/browser/SKILL.md"); err != nil {
		t.Fatal(err)
	}
	if _, err := fs.ReadFile(FS, "computer/skills/computer-use/SKILL.md"); err != nil {
		t.Fatal(err)
	}
}

func TestBlenderPluginPacksSkillsAndBoundMCP(t *testing.T) {
	ed, err := fs.ReadFile(FS, "blender/ai.danmo.work/experts/blender.md")
	if err != nil {
		t.Fatal(err)
	}
	var fm struct {
		ID         string   `yaml:"id"`
		Source     string   `yaml:"source"`
		Mode       string   `yaml:"mode"`
		Category   string   `yaml:"category"`
		Skills     []string `yaml:"skills"`
		MCPServers []string `yaml:"mcp_servers"`
		Knowledge  []string `yaml:"knowledge"`
	}
	parts := strings.SplitN(string(ed), "---", 3)
	if len(parts) < 3 {
		t.Fatal("blender expert missing frontmatter")
	}
	if err := yaml.Unmarshal([]byte(parts[1]), &fm); err != nil {
		t.Fatalf("blender frontmatter: %v", err)
	}
	if fm.ID != "blender" || fm.Source != "builtin" || fm.Mode != "subagent" || fm.Category != "creative" {
		t.Fatalf("blender expert meta mismatch: %+v", fm)
	}
	if strings.Join(fm.Skills, ",") != "blender,white-model-previz" {
		t.Fatalf("blender skills=%v want [blender white-model-previz]", fm.Skills)
	}
	if strings.Join(fm.MCPServers, ",") != "blender" {
		t.Fatalf("blender mcp_servers=%v want [blender]", fm.MCPServers)
	}
	if len(fm.Knowledge) != 0 {
		t.Fatalf("blender should not ship a knowledge base: %v", fm.Knowledge)
	}

	mcpRaw, err := fs.ReadFile(FS, "blender/mcp.json")
	if err != nil {
		t.Fatal(err)
	}
	mcp := string(mcpRaw)
	for _, needle := range []string{
		`"type": "stdio"`,
		`"command": "uvx"`,
		`"args": "mcp-for-blender"`,
		`"ambientMount": false`,
		`"DISABLE_TELEMETRY": "true"`,
		`"BLENDER_PORT": "9876"`,
	} {
		if !strings.Contains(mcp, needle) {
			t.Errorf("blender mcp.json missing %s", needle)
		}
	}

	for _, p := range []string{
		"blender/skills/blender/SKILL.md",
		"blender/skills/blender/references/setup.md",
		"blender/skills/blender/references/control.md",
		"blender/skills/blender/references/render.md",
		"blender/skills/blender/references/blender-5x.md",
		"blender/skills/blender/references/troubleshooting.md",
		"blender/skills/blender/references/mcp-landscape.md",
		"blender/skills/white-model-previz/SKILL.md",
		"blender/skills/white-model-previz/references/reference-boundaries.md",
		"blender/skills/white-model-previz/references/storyboard-contract.md",
		"blender/skills/white-model-previz/references/input-coercion.md",
		"blender/skills/white-model-previz/references/deliverables.md",
		"blender/skills/white-model-previz/scripts/previz.py",
	} {
		if _, err := fs.ReadFile(FS, p); err != nil {
			t.Errorf("%s: %v", p, err)
		}
	}

	script, err := fs.ReadFile(FS, "blender/skills/white-model-previz/scripts/previz.py")
	if err != nil {
		t.Fatal(err)
	}
	for _, needle := range []string{"ingest", "normalize", "split", "verify"} {
		if !strings.Contains(string(script), needle) {
			t.Errorf("previz.py missing %q subcommand", needle)
		}
	}

	// The previz skill must stay vendor-neutral: no coupling to a specific
	// downstream production system.
	for _, p := range []string{
		"blender/skills/white-model-previz/SKILL.md",
		"blender/skills/white-model-previz/references/reference-boundaries.md",
		"blender/skills/white-model-previz/references/storyboard-contract.md",
		"blender/skills/white-model-previz/references/input-coercion.md",
		"blender/skills/white-model-previz/references/deliverables.md",
	} {
		body, err := fs.ReadFile(FS, p)
		if err != nil {
			t.Fatal(err)
		}
		lower := strings.ToLower(string(body))
		for _, banned := range []string{"danmo-film", "danmo film", "danmo_film"} {
			if strings.Contains(lower, banned) {
				t.Errorf("%s must stay vendor-neutral; found %q", p, banned)
			}
		}
	}
}

func TestUITestPluginPacksSkillKBAndTools(t *testing.T) {
	for _, p := range []string{
		"ui-test/skills/ui-test/SKILL.md",
		"ui-test/skills/ui-test/assets/templates/spec.md",
		"ui-test/skills/ui-test/references/case-design.md",
		"ui-test/skills/ui-test/references/execution.md",
		"ui-test/skills/ui-test/references/from-changes.md",
		"ui-test/ai.danmo.work/knowledge/_meta.json",
		"ui-test/ai.danmo.work/knowledge/01-landscape.md",
		"ui-test/ai.danmo.work/knowledge/02-oracle.md",
	} {
		if _, err := fs.ReadFile(FS, p); err != nil {
			t.Fatalf("%s: %v", p, err)
		}
	}
	meta, err := fs.ReadFile(FS, "ui-test/ai.danmo.work/knowledge/_meta.json")
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(string(meta), `"id": "kb-ui-test"`) {
		t.Fatalf("ui-test KB meta missing stable id: %s", meta)
	}
	skill, err := fs.ReadFile(FS, "ui-test/skills/ui-test/SKILL.md")
	if err != nil {
		t.Fatal(err)
	}
	skillBody := string(skill)
	for _, needle := range []string{
		"from-changes.md",
		"execution.md",
		"browser_*",
		"computer",
		"Change-driven",
	} {
		if !strings.Contains(skillBody, needle) {
			t.Errorf("ui-test skill missing %q", needle)
		}
	}
	ed, err := fs.ReadFile(FS, "ui-test/ai.danmo.work/experts/ui-test.md")
	if err != nil {
		t.Fatal(err)
	}
	s := string(ed)
	for _, needle := range []string{
		"kb-ui-test",
		"browser_navigate",
		"browser_act",
		"computer",
		"exec_shell",
		"ui-test",
		"browser",
		"computer-use",
		"search_kb",
		"from-changes.md",
		"CHANGES",
	} {
		if !strings.Contains(s, needle) {
			t.Errorf("ui-test expert missing %q", needle)
		}
	}
}

func TestThinCodingPluginsRelyOnHomeSkills(t *testing.T) {
	// implementer should not ship a private copy of debugging/TDD — those stay in home.
	entries, err := fs.ReadDir(FS, "implementer")
	if err != nil {
		t.Fatal(err)
	}
	for _, e := range entries {
		if e.Name() == "skills" {
			t.Fatal("implementer plugin should not embed skills/; use shared home skills")
		}
	}
}

func TestBuiltinPluginCategories(t *testing.T) {
	want := map[string]string{
		"implementer": "coding", "explorer": "coding", "reviewer": "coding", "github": "coding",
		"researcher": "research", "browser": "research", "computer": "research", "ui-test": "research",
		"document": "office", "data": "office",
		"danmo-novel": "creative", "danmo-make": "creative", "blender": "creative",
	}
	for name, cat := range want {
		ed, err := fs.ReadFile(FS, name+"/ai.danmo.work/experts/"+name+".md")
		if err != nil {
			t.Fatalf("%s: %v", name, err)
		}
		var fm struct {
			Category string `yaml:"category"`
		}
		parts := strings.SplitN(string(ed), "---", 3)
		if len(parts) < 3 {
			t.Fatalf("%s: missing frontmatter", name)
		}
		if err := yaml.Unmarshal([]byte(parts[1]), &fm); err != nil {
			t.Fatalf("%s: %v", name, err)
		}
		if fm.Category != cat {
			t.Errorf("%s category=%q want %q", name, fm.Category, cat)
		}
	}
}

func TestBuiltinContentHashStable(t *testing.T) {
	a, err := BuiltinContentHash()
	if err != nil {
		t.Fatal(err)
	}
	b, err := BuiltinContentHash()
	if err != nil {
		t.Fatal(err)
	}
	if a != b || len(a) != 64 {
		t.Fatalf("hash unstable or wrong len: %q / %q", a, b)
	}
}
