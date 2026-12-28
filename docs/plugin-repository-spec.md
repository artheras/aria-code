# Plugin & Skill Repository Specification

Aria Code aligns with the same **Plugin + Skill + MCP** packaging pattern used by Claude Code (`.claude-plugin/plugin.json`) and OpenAI Codex (`plugin.json` + `mcp.json` + `skills/*/SKILL.md`).

## 1. Repository Ownership Boundary

| Repository | Responsibility |
| :--- | :--- |
| **`aria-code`** | Core CLI/TUI runtime, MCP client/lazy-schema discovery (`server:skill`), sandbox/approval policy, and minimal zero-dependency fallback skills (`3d-modeling`, `spreadsheet-modeling`). |
| **`aria-skills`** | Standalone, portable `SKILL.md` workflows (`skills/<name>/SKILL.md`) that work across Aria Code, Claude Code, and Codex. |
| **`aria-plugins`** | Packaged domain plugins (`plugins/<name>/`) bundling MCP configs + domain-specific skills (`commerce`, `commerce-remote`, `computer-use`, `creative-media`, `finance`, `healthcare`, `work-coordination`). |
| **Dedicated MCP repos** | Service implementations (`financial-service`, `arthera-doc-studio`, `career-service`, `aria-computer-use`). Keep each service's tool-coupled `SKILL.md` versioned beside the MCP server itself. |

## 2. Standard Plugin Layout

```text
<plugin-name>/
├── .claude-plugin/
│   └── plugin.json        # Metadata, version, component paths
├── .mcp.json              # Portable MCP server definitions
├── skills/
│   └── <skill-name>/
│       └── SKILL.md       # YAML frontmatter (name, description) + workflow steps
├── commands/              # Optional slash-command markdown
└── README.md
```

### Rules
1. **Progressive disclosure**: Only `name` and `description` from `SKILL.md` frontmatter are indexed upfront; the full body is loaded on demand (`read_skill` / `/skill <name>` / `server:skill`).
2. **No secrets in plugin manifests**: Reference environment variable names (`api_key_env` / `env`), never literal tokens.
3. **Co-version tool-coupled skills**: When a skill calls specific MCP tool names (e.g., `doc_build_xlsx`, `career_match_jd`), keep or mirror it inside the owning plugin or MCP repo so tool renames and instructions update in the same PR.
4. **Cross-agent compatibility**: Keep `SKILL.md` pure Markdown with standard YAML frontmatter so the exact same directory works in Aria Code, Claude Code, and Codex.
