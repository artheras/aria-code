use serde_json::{json, Value};

pub fn tool_schemas() -> Value {
    let base = json!([
        {
            "type": "function",
            "function": {
                "name": "list_files",
                "description": "List files in the workspace directory.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Relative directory path (default '.')" }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "Read a text file in the workspace with line numbers.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "start_line": { "type": "integer" },
                        "end_line": { "type": "integer" }
                    },
                    "required": ["path"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "search_code",
                "description": "Search for literal text across workspace files. Optionally restrict to a directory and a glob.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string" },
                        "path": { "type": "string", "description": "Directory or file to search (default workspace root)" },
                        "glob": { "type": "string", "description": "Optional glob such as '*.rs' or 'src/**/*.py'" }
                    },
                    "required": ["query"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "write_file",
                "description": "Write content to a file in the workspace.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "content": { "type": "string" }
                    },
                    "required": ["path", "content"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "edit_file",
                "description": "Replace an exact string in a workspace file. Fails when old_string matches more than once unless replace_all is true.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "old_string": { "type": "string" },
                        "new_string": { "type": "string" },
                        "replace_all": { "type": "boolean" }
                    },
                    "required": ["path", "old_string", "new_string"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "multi_edit",
                "description": "Apply several exact replacements to one file. Every old_string must match once in sequence; if any edit fails, the file is left unchanged.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "edits": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "old_string": { "type": "string" },
                                    "new_string": { "type": "string" }
                                },
                                "required": ["old_string", "new_string"]
                            }
                        }
                    },
                    "required": ["path", "edits"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "run_command",
                "description": "Execute a shell command inside the workspace (readonly checks allowed; mutations require --allow-write).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "command": { "type": "string" }
                    },
                    "required": ["command"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "git_status",
                "description": "Show concise git status and current branch for the workspace.",
                "parameters": {
                    "type": "object",
                    "properties": {}
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "git_diff",
                "description": "Show git diff for the workspace or a specific path.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "staged": { "type": "boolean" }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "glob",
                "description": "Find workspace files matching a glob pattern (e.g. '*.rs', 'src/**/*.py').",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "pattern": { "type": "string" }
                    },
                    "required": ["pattern"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "project_scan",
                "description": "Scan the workspace to detect project languages, manifests, key files, and git status.",
                "parameters": {
                    "type": "object",
                    "properties": {}
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "git_log",
                "description": "Show recent git commit history (`git log --oneline`) for the workspace or a path.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "limit": { "type": "integer" }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "find_symbol",
                "description": "Locate function, struct, class, trait, or type definitions by symbol name across the workspace.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "symbol": { "type": "string" }
                    },
                    "required": ["symbol"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "verify_workspace",
                "description": "Run the project's test/verification suite (cargo test, pytest, npm test, or go test) after making edits.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "target": { "type": "string", "description": "Optional test file or filter." }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "verify_changes",
                "description": "Analyze cross-file impact via the project symbol graph for modified files (or explicit paths), run targeted tests when available, and return pass/fail diagnostics.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "paths": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Optional modified file paths (defaults to git changed files)"
                        }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "repo_map",
                "description": "Build a compact symbol outline (functions, structs, classes, interfaces) across workspace source files.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "max_files": { "type": "integer" }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "restore_checkpoint",
                "description": "Rewind the most recent file edit or write made in this workspace.",
                "parameters": {
                    "type": "object",
                    "properties": {}
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "list_checkpoints",
                "description": "List saved file checkpoints (most recent first) before rewinding.",
                "parameters": {
                    "type": "object",
                    "properties": {}
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "git_worktree",
                "description": "List, create, diff, merge, discard, or remove isolated git worktrees under `.aria/worktrees/`.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": { "type": "string", "enum": ["list", "create", "diff", "merge", "discard", "remove"] },
                        "name": { "type": "string" }
                    },
                    "required": ["action"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "process",
                "description": "Manage background shell processes (start, read, write, stop, list).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": { "type": "string", "enum": ["start", "read", "write", "stop", "list"] },
                        "command": { "type": "string" },
                        "id": { "type": "string" },
                        "input": { "type": "string" }
                    },
                    "required": ["action"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "lsp_hover",
                "description": "Query type/doc hover info at a 0-based (line, character) position via LSP.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "line": { "type": "integer" },
                        "character": { "type": "integer" }
                    },
                    "required": ["path", "line", "character"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "lsp_definition",
                "description": "Go to symbol definition at a 0-based (line, character) position via LSP.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "line": { "type": "integer" },
                        "character": { "type": "integer" }
                    },
                    "required": ["path", "line", "character"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "lsp_references",
                "description": "Find symbol references at a 0-based (line, character) position via LSP.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "line": { "type": "integer" },
                        "character": { "type": "integer" }
                    },
                    "required": ["path", "line", "character"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "simulate_action",
                "description": "Pre-flight impact simulation: compute cross-file blast radius, affected tests, and breadth for candidate file paths BEFORE editing.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Single candidate file path" },
                        "paths": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "List of candidate file paths"
                        }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "inspect_data",
                "description": "Profile and summarize tabular/structured datasets (CSV, TSV, JSON, JSONL, XLSX) without loading raw rows into context.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Path to dataset file" },
                        "max_rows": { "type": "integer", "description": "Maximum rows to profile (default 10000)" },
                        "head": { "type": "integer", "description": "Sample rows to show (default 5)" }
                    },
                    "required": ["path"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "aggregate_data",
                "description": "Perform streaming group-by aggregation (sum, avg, count, min, max) on CSV, TSV, JSONL, or XLSX datasets.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Path to dataset file" },
                        "group_by": { "type": "string", "description": "Column name to group by" },
                        "metric": { "type": "string", "description": "Optional numeric column to aggregate" },
                        "function": { "type": "string", "enum": ["count", "sum", "avg", "min", "max"] },
                        "top_n": { "type": "integer", "description": "Maximum groups to return (default 20)" },
                        "sheet": { "type": "string", "description": "Optional Excel worksheet name" }
                    },
                    "required": ["path", "group_by"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "export_xlsx",
                "description": "Build a styled Excel (.xlsx) workbook with live formulas (=SUM, =NPV), Wall Street color coding, currency/percent formats, frozen headers, and optional Audit_Provenance sheet.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Destination .xlsx path" },
                        "title": { "type": "string" },
                        "sheets": { "type": "array", "items": { "type": "object" } },
                        "markdown": { "type": "string" },
                        "markdown_path": { "type": "string" },
                        "highlight_inputs": { "type": "boolean" },
                        "provenance": { "type": "object" }
                    },
                    "required": ["path"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "export_docx",
                "description": "Render Markdown into an executive Word (.docx) document.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Destination .docx path" },
                        "title": { "type": "string" },
                        "subtitle": { "type": "string" },
                        "markdown": { "type": "string" },
                        "markdown_path": { "type": "string" }
                    },
                    "required": ["path"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "export_pptx",
                "description": "Render Markdown into a 16:9 widescreen PowerPoint (.pptx) deck (each heading starts a slide).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Destination .pptx path" },
                        "title": { "type": "string" },
                        "subtitle": { "type": "string" },
                        "markdown": { "type": "string" },
                        "markdown_path": { "type": "string" }
                    },
                    "required": ["path"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "code_diagnostics",
                "description": "Run the language's own static checker (ruff/py_compile, go vet, tsc, cargo check) on a file or directory without editing source files.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "File or directory inside the workspace (defaults to '.')" }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "web_search",
                "description": "Search the web via Brave, Tavily, or Google Programmable Search.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "Search query" },
                        "num_results": { "type": "integer", "description": "Max results (1-10)" }
                    },
                    "required": ["query"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "web_fetch",
                "description": "Fetch a web page over HTTP/HTTPS and return extracted plain text.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "url": { "type": "string", "description": "http:// or https:// URL" },
                        "max_chars": { "type": "integer", "description": "Max characters to return (default 8000)" }
                    },
                    "required": ["url"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "read_skill",
                "description": "List available workspace/global skills (when name is omitted) or load a skill's full SKILL.md instructions by name.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "name": { "type": "string", "description": "Optional skill name to load" }
                    }
                }
            }
        }
    ]);
    let mut schemas = match base {
        Value::Array(items) => items,
        _ => Vec::new(),
    };
    schemas.push(json!({
        "type": "function",
        "function": {
            "name": "spawn_subagent",
            "description": "Delegate one or up to 8 parallel bounded coding/research subtasks to native subagents (optionally inside isolated git worktrees or routed to a specific provider such as grok/xai, gemini, openai, anthropic, deepseek, or ollama).",
            "parameters": {
                "type": "object",
                "properties": {
                    "role": { "type": "string", "enum": ["research", "coder", "reviewer"] },
                    "prompt": { "type": "string" },
                    "max_rounds": { "type": "integer" },
                    "isolated_worktree": { "type": "boolean" },
                    "provider": { "type": "string", "description": "Optional provider override (e.g. grok, xai, gemini, openai, anthropic, deepseek, ollama)" },
                    "model": { "type": "string", "description": "Optional model override for the selected provider" },
                    "tasks": {
                        "type": "array",
                        "description": "Optional list of up to 8 independent subtasks to run in parallel",
                        "items": {
                            "type": "object",
                            "properties": {
                                "role": { "type": "string", "enum": ["research", "coder", "reviewer"] },
                                "prompt": { "type": "string" },
                                "max_rounds": { "type": "integer" },
                                "isolated_worktree": { "type": "boolean" }
                            },
                            "required": ["prompt"]
                        }
                    },
                    "max_concurrency": { "type": "integer", "description": "Optional parallel worker limit (1-8, default 4)" }
                }
            }
        }
    }));
    schemas.extend(super::physical_tools::tool_schemas());
    schemas.push(json!({
        "type": "function",
        "function": {
            "name": "risk_policy_check",
            "description": "Evaluate a proposed position or trade against default or layered institutional risk policies (position weight, leverage, drawdown circuit-breaker, cash reserve, short-selling).",
            "parameters": {
                "type": "object",
                "properties": {
                    "target_weight": { "type": "number", "description": "Proposed portfolio weight (e.g. 0.12 for 12%)" },
                    "gross_leverage": { "type": "number", "description": "Proposed gross leverage (e.g. 1.0)" },
                    "current_drawdown_pct": { "type": "number", "description": "Current drawdown ratio (e.g. 0.05 for 5%)" },
                    "cash_reserve_pct": { "type": "number", "description": "Remaining cash reserve ratio (e.g. 0.15 for 15%)" },
                    "is_short": { "type": "boolean", "description": "Whether the proposed order is a short position" },
                    "max_position_weight": { "type": "number", "description": "Optional override max position weight" },
                    "max_leverage": { "type": "number", "description": "Optional override max leverage" },
                    "max_drawdown_pct": { "type": "number", "description": "Optional override max drawdown circuit-breaker" },
                    "min_cash_reserve_pct": { "type": "number", "description": "Optional override minimum cash reserve" },
                    "allow_short": { "type": "boolean", "description": "Optional override allowing short sales" }
                },
                "required": ["target_weight"]
            }
        }
    }));
    schemas.extend(super::quant_tools::tool_schemas());
    schemas.push(json!({
        "type": "function",
        "function": {
            "name": "research_brief",
            "description": "Persist, list, or load structured project Research Briefs under `.aria/research/<slug>.md` with findings, source citations, open questions, and decisions.",
            "parameters": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["list", "load", "save"] },
                    "slug": { "type": "string", "description": "Short topic slug (e.g. auth-refresh)" },
                    "title": { "type": "string" },
                    "goal": { "type": "string" },
                    "findings": { "type": "array", "items": { "type": "string" } },
                    "sources": { "type": "array", "items": { "type": "string" } },
                    "open_questions": { "type": "array", "items": { "type": "string" } },
                    "decision": { "type": "string" }
                },
                "required": ["action"]
            }
        }
    }));
    Value::Array(schemas)
}
