# Changelog

All notable changes to Aria Code are documented here.

---

## [0.172.0] — 2026-12-28

- Per-action approvals, fail-closed .aria/policy.yaml change contracts, post-compaction session anchors, workspace hooks/MCP trust gate, turn receipts, destructive git guard, --worktree, and multi-provider reasoning controls.
- Merge pull request #567 from artheras/feat/safety-approvals-contracts-receipts
- chore(ci): allowlist synthetic receipt redaction test fixtures in gitleaks
- feat(cli): add per-action approvals, change contracts, compaction anchor, trust gate, receipts, and worktree launch
- Merge pull request #566 from artheras/feat/multi-provider-reasoning-controls
- feat(policy): guide terminal replies to use readable Unicode/code formulas
- feat(cli): extend reasoning controls to Anthropic and Gemini, add --reasoning-summary
- Merge pull request #565 from artheras/feat/wire-reasoning-effort-cli
- Merge pull request #564 from artheras/fix/cloud-loops-test-module-order
- fix(cli): apply --reasoning-effort from stream, app and exec
- fix(cli): move gemini compact test module to end of cloud_loops.rs
- feat(markdown): render LaTeX formulas as terminal Unicode and dim code comments
- feat(tui): surface compaction notices, offline finance hint, and extract ui_sections.rs
- feat(compact): add safe auto-compaction to Gemini cloud agent loop
- fix(chat): keep persisted native-* sessions routed on turn 2+
- style(tui): add crisp hairline border, info steer badge, ctx tint, and remove double bullet
- feat(tui): add Tab live steer, Up queued edit recall, and refresh demo-coding.gif
- test(cloud): read full Content-Length body in Windows mock SSE server
- feat(evals): add --suite trace-regression and --provider/--model flags to run_evals.py
- feat(providers): enforce user-level config, wire CLI agent/ask, add custom endpoint test and docs
- feat(providers): route custom model_providers through /model and native chat/agent turns
- feat(providers): add custom model_providers config and native /status command
- refactor(agent): extract cloud_loops.rs, test TurnBudget, add eval trace importer
- chore(naming): finish aria CLI naming in active docs and proof labels
- test(harness): verify cloud RepeatCallGuard has no orphan calls; update public docs to aria
- feat(harness): wire RepeatCallGuard and TurnBudget into cloud agent loops
- feat(eval): add export-trace command and finish aria CLI naming cleanup
- Merge pull request #563 from artheras/refactor/remove-aria-native-alias
- fix(runtime): locate _internal/aria beside frozen aria-code-worker
- chore(buildtools): include ready/closed/stderr details on verificationSession timeout
- fix(cli): include run, tool, exec, review, setup, update in has_native_subcommand
- fix(cli): handle --version/--help natively when --python is passed
- fix(buildtools,runtime): bundle aria binary and isolate runtime command test
- fix(cli): extract has_native_subcommand for clippy and isolate frozen worker lookup
- fix(cli): route native subcommands directly for aria binary and update test bin env
- fix(runtime): recognize aria binary name alongside aria-native and aria-runtime
- refactor(cli): remove aria-native alias binary and switch workflows/Docker to aria
- Merge pull request #562 from artheras/refactor/rename-binary-to-aria
- test(app_mode): drain mock HTTP request body to avoid Windows TCP RST
- fix(ci): restore aria-native compat bin and update wheel test assertions
- refactor(cli): rename primary Rust binary to aria (keep aria-native fallback)
- fix(chat): prevent stuck turn ownership; wire harness guards and trace eval export
- feat(harness): add lite tool profile, repeat-call guard, and turn budget
- feat(tui): add ctx usage badge, error recovery hints, and clear warnings
- docs(readme): update demo-coding.gif with optical monochrome TUI palette
- style(tui): switch panels to optical monochrome palette and full-width selection
- docs(readme): re-record demo-coding.gif with new minimal optical TUI and live Ollama
- refactor(tui): extract chat/native_routes.rs from chat/mod.rs
- refactor(tui): extract pure formatting helpers into chat/format.rs
- refactor(tui): extract chat/keys.rs and chat/model_routing.rs from chat/mod.rs
- feat(tui): cycle permission mode with Shift+Tab and sync status label
- feat(tui): add user message tinted band, error placeholder, and warning badge
- feat(tui): add collapsible thought summary and 3-line error folding
- style(tui): remove 5-dot cross completely; keep clean dot header everywhere
- style(tui): restore hairline horizontal rules on composer
- style(tui): remove header box for minimal two-line Codex/Claude layout
- style(tui): Codex-style tinted composer, split status bar, and hairline hint
- feat(tui): add zero-dep Kitty/iTerm2 inline 2B optical mark encoder
- feat(tui): match approved B rounded info card and collapse startup hint
- style(tui): frameless optical dot emblem and calm muted status bar
- docs: use fresh aria-code-mark SVG URLs to bypass GitHub CDN cache
- …and 212 more commits

## [0.171.0] — 2026-12-07

- Guides first-run cloud auth and keeps --local on Ollama; migrates undo/regen/fork plans to Rust and removes leftover Go oracles.
- feat(session): remove leftover Go session oracles after Rust ownership (#500)
- feat(session): migrate undo regen and fork plans to Rust (#499)
- fix(first-run): guide missing cloud auth and keep --local on Ollama (#498)
- feat(session): migrate external conversation import decoding to Rust (#497)
- Feat/rust session history (#496)
- feat(session): migrate cached history recovery to Rust and bundle bot helper (#495)
- feat(session): migrate legacy history conversion from Go to Rust (#494)
- refactor(scripts): group maintainer tools and isolate prototype artwork (#493)
- refactor(repo): group deployment configs and runtime documentation (#492)
- fix(chat): bind native background events to their producer turn (#491)
- feat(execution): inspect live journal ownership through OS locks (#490)
- feat(execution): checkpoint native tool batches for interruption inspection (#489)
- fix(agent): honor cancellation across native cloud tool loops (#488)
- fix(execution): stop native tool batches after cancellation (#487)
- refactor(protocol): share application wire contracts across native clients (#486)
- Unify Rust agent core, session contracts and reliable local state (#485)
- refactor(session): migrate Go export formats into a shared Rust library (#481)
- Feat/rust ssot risk card (#480)
- Feat/rust ssot impact report line (#479)
- refactor(review): migrate buildCodeReview prompt builder to aria-nati… (#476)
- ci(native): set GOTOOLCHAIN=local to prevent proxy.golang.org toolchain download timeouts (#478)
- ci(native): pin frozen-resources macOS runner to macos-15 (#477)
- refactor(risk): migrate riskCard formatting to aria-native risk (#475)
- refactor(contract): migrate ChangeContract.Render and PromptBlock to aria-native (#474)
- refactor(models): migrate chat filtering, natural sort, and presets to aria-native (#473)
- feat(runtime): validate PIT timestamps, batch option pricing and skill discovery (#472)
- refactor(delivery): migrate symbol_labels formatting to rust/graph (#471)
- refactor(diagnostics): migrate formatDiagnostics to aria-native diagnostics (#469)
- refactor(review): migrate renderCodeReview to aria-native review-parse (#470)
- refactor(delivery): migrate DeliveryReport.Render to rust/graph via aria-native (#468)
- refactor(graph): migrate project summary and impact rendering to rust/graph (#467)
- refactor(review): migrate review gate parsing, formatting, and prompt builder to aria-native (#466)
- Delete assets/icons directory
- refactor(acceptance): migrate report formatting and JSONC stripping to aria-native (#465)
- refactor(review): migrate diff slicing and review JSON parsing to aria-native (#464)
- refactor(delivery): migrate line_diff and diff_stats to rust/graph via aria-native (#463)
- Feat/rust ssot contract and baseline (#462)
- Feat/rust ssot delivery risk (#461)
- Feat/rust ssot verify diagnostics (#460)
- Feat/quant tools rust ssot (#459)
- Feat/rust ssot delivery risk (#458)
- Feat/quant tools rust ssot (#457)
- feat(quant,runtime): bridge priceOptionTool to Rust aria-quant SSOT (#456)
- Feat/editorial docs UI (#455)
- Create CNAME
- Delete CNAME
- Create CNAME
- Delete CNAME
- Create CNAME
- feat(compact,checkpoints): align restore_checkpoint b64 & auto_compac… (#454)
- feat(runtime): discover sibling aria-native binary beside aria-runtime (#453)
- feat(graph,runtime): add aria-native index impact SSOT and bridge aut… (#452)
- chore(runtime): replace custom itoa helper with strconv.Itoa (#451)
- ci,test: add workflow concurrency cancellation and real aria-native review E2E check (#450)
- feat(skills,runtime): support ARIA_SKILLS_PATH and skill-policy.json in Rust and bridge Go findSkill to aria-native SSOT (#449)
- Feat/seo and package discoverability (#448)
- feat(cli,runtime): expose aria-native review subcommand and bridge deterministic findings to Go (#447)
- fix(bots): align logistics_builtin output fields with channels digest (#446)
- test(runtime): harden capUTF8 and add mcp_verify unit tests (#444)
- test(runtime): add real Go-to-Rust aria-native SSOT end-to-end bridge test (#445)
- …and 69 more commits

- feat(session): remove leftover Go session oracles now that Rust owns export, history conversion, external import and undo/regen/fork plans; Go keeps host commits, IDs, model calls, checkpoints and persistence, with bridge failure and success tests

- fix(first-run): a fresh install without cloud credentials explains how to set a provider or start `aria-code --local`, and `--local` no longer keeps a saved Google model on Vertex. `/doctor` and `aria health` report that unusable default route. In-session `/model qwen2.5-coder:7b`, `/model ollama/qwen2.5-coder:7b`, and `/model ollama qwen2.5-coder:7b` select the same local model.
- feat(proxy): add `aria-native proxy` OpenAI (`/v1/chat/completions`) and Anthropic (`/v1/messages`) context-hygiene proxy with stale tool-result eviction, oversized single-output head+tail guard, real-time SSE streaming, `GET /stats`, and `--print-config claude|cursor|cline|openai|all`
- feat(mcp-serve): add cross-platform clean-slate handoff tools (`save_context_handoff`, `get_clean_handoff`) and OAuth 2.1 PKCE (`S256`) HTTP endpoints (`/.well-known/oauth-authorization-server`, `/oauth/authorize`, `/oauth/token`)
- feat(native): expose top-level `aria-native doctor [--json] [--network]` and expand `/eval run coding` to 11 deterministic Coding Agent regression cases
- feat(ssot): converge Go `code_intel.go` (`findSymbolTool`), `git_tools.go` (`gitStatusTool`, `gitDiffTool`), `search.go` (`fileGlob`, `searchCode`), and `files.go` (`fileList`) onto `aria-native` as the Rust single source of truth, backed by shared `tests/fixtures/stale_eviction_contract.json`
- feat(bots): add per-chat multi-turn session resume and `/new` / `/reset` commands to `telegram_bot.py`

## [0.170.0] — 2026-11-26

- Fix native CLI mascot/version/theme fields, worker CLI/help routing, and transient MCP 503 retries
- Merge branch 'feat/next'
- fix(cli): mention aria-native runtime in product help
- fix(cli): print product help for --help/-h in apps/cli/main.py
- fix(cli): handle --aria-worker cli prefix in apps/cli/main.py
- fix(ci,release): add __main__ entrypoint to cli/main.py and keep mock MCP server alive until connect finishes
- fix(ci): update release/native build entrypoints from retired aria_cli.py to apps/cli/main.py
- fix(tui): populate robot mascot, version, and theme on native session.ready

## [0.169.0] — 2026-11-26

- Commercial agent packs, remote MCP HTTP + skills, xAI/Grok provider, TUI/CLI polish & Windows SQLite fix
- fix(sql): strip Windows UNC prefix and use pathlib as_uri for sqlite readonly mode
- feat(tui): center compact mascot eyes, refine amber detail, and sharpen light theme contrast
- feat(tui): highlight diff/patch code blocks with restrained palette colors
- feat(tui): show active branch and details toggle hint in status line, fold sql_query_readonly inspections
- feat(cli): compact terminal summaries with --json opt-in for pack validate/test/audit/usage
- chore: keep desktop-only icon assets out of aria-code repo
- feat(ui,icons): remove card/mark borders and embed category & runtime icons in landing output
- feat(icons): add Swift/Markdown/Text/SQL icons and restrain service icon palette
- feat(icons): use official brand-colored language icons and redesign Aria service icons
- feat(cli,docs): polish terminal pack promo/export-mcp summary and add desktop redesign spec
- feat(ui): upgrade landing.html template and add enterprise monoline icons + aria-mark.svg
- feat(pack): add pack usage billing summary and pack export-mcp bundle
- feat: add xAI/Grok provider, MCP HTTP + skills/get, generic bot webhook approvals, and bot metering
- feat(mcp-serve): expose sql_query_readonly, skills/list, audit logging, and license gate
- feat(mcp,sql): add Streamable HTTP retry/401 refresh and built-in read-only SQLite connector
- fix(ci): fallback to pitch.html on Windows without PDF printer, add PreSkillShellCommand hook and MCP skills discovery
- feat(enterprise): add HMAC-SHA256 license issuance/verification and auto-export pitch.pptx/pdf in pack promo
- feat(pack): personalize promo kit via --brief, brand.json, and BM25 user memory
- feat(pack): add creator loop commands (pack create, pack test, pack promo)
- feat(mcp,bots): fix aria-logistics discovery, wire onDemand MCP startup, and add aria-native fallback
- chore(dev): add dev_setup.sh, expand dev_check.sh to Rust workspace & Go, update pre-commit and CONTRIBUTING.md
- feat(mcp): add on-demand MCP server registry lazy connection support
- feat(pack,permissions): add Cursor plugin export (.cursor-plugin/plugin.json) and per-tool ask approval rules
- feat(enterprise): add audit trail (.aria/audit.jsonl), pack export-docker, and pack audit
- feat(pack): add native enterprise agent packager (aria-native pack init|validate|inspect)
- test(ci): add logistics host isolation tests, aria-bots workflow, and native mcp-serve contract test
- fix(ci): remove retired python session_store/native_bridge checks from benchmark_rust_cli
- feat(algorithms): add BM25 memory search, priority compaction, covariance shrinkage, and antithetic MC
- fix(ci): remove workflow for gitignored confluence repo and guard dev_check
- fix(ci): update wheel help check for aria-native and add confluence gateway CI
- fix(ci): resolve remaining wheel, rust-cli, and financial-service CI failures
- fix(ci): update GitHub workflows to match native Route A cutover
- refactor(cutover): retire legacy Python CLI/runtime core and switch entrypoints to native Rust (Route A)
- chore(cleanup): retire Python MCP server packages/aria_mcp/server.py (Batch 95)
- refactor(mcp): route PDF report export through aria-native export (Batch 94)
- chore(cleanup): route MCP docx/pptx export to aria-native and retire report_exporters.py (Batch 93)
- feat(rust-cli): expose aria-native export CLI subcommand for html/pdf/docx/pptx (Batch 92)
- feat(rust-report): add pure-Rust Markdown-to-PPTX export (/export-report --pptx) (Batch 91)
- Feat/batch 83 to 88 native rust and cleanup (#420)
- feat(rust-report): add pure-Rust Markdown-to-DOCX export (/export-report --docx) (Batch 90)
- fix(ci): update expected runtime shim count after bot shim retirement
- docs(migration): record Batch 86-89 cleanup and dev tooling
- chore(cleanup): retire aria_feishu_bot.py and aria_telegram_bot.py shims (Batch 89)
- chore(dev): add dev_check.sh pre-push gate and dev_desktop.sh full-stack launcher
- Feat/batch 83 to 88 native rust and cleanup (#419)
- feat(vscode): bridge VS Code extension directly to native Rust aria-native JSONL engine (Batch 85) (#418)
- feat(rust-report): add native Rust Markdown-to-HTML/PDF report exporter (/export-report) (Batch 84) (#417)
- feat(rust-daemon): add native Rust /daemon status inspector and constant-time TradingView webhook server (Batch 83) (#416)
- chore(evals,cleanup): default evals workflow to Ollama deepseek-v3.1:671b-cloud and retire dead data_cleaner.py (Batch 82) (#415)
- feat(rust-subagent): migrate external CLI agent runner (claude/codex) to Rust and retire external_agent_runner.py (Batch 81) (#414)
- feat(rust-auth): add native Rust /login, /logout, and /whoami PKCE OAuth flow (Batch 80) (#413)
- feat(rust-review): native Rust /review engine & retire Python review_service.py / review_runner.py (Batch 79) (#411)
- fix(computer-use): guard req.frame() on target=_blank popups and auto-settle retry in observe()
- feat(rust-canvas): migrate /canvas live artifact preview server to native Rust and retire Python preview_server.py (Batch 77) (#409)
- fix(ci): keep ticker/code instrument detection after packs/finance retirement and use synthetic pack in prompt test
- Merge feat/batch-77-retire-packs-finance into main (Batch 77)
- feat(rust-cli): add native Rust /doctor (--json/--network) and loopback OAuth PKCE callback listener (Batch 78)
- chore(packs): retire legacy packs/finance and empty domain pack directories (Batch 77)
- Merge feat/batch-76-workspace-hygiene-and-finance-cleanup into main (Batch 76)
- chore(finance): retire dead data_analysis_tools and document streamable-http MCP mode (Batch 76)
- …and 146 more commits

## [0.168.0] — 2026-11-11

- runtime: robust local model integration (Ollama / vLLM / llama.cpp) with zero-arg tool call tolerance, HTTP 400 stream options fallback, and direct usage reporting
- runtime: lower local provider temperature to 0.2 to prevent degenerate stuttering and hallucination
- runtime: sanitize CJK spacing and collapse broken single-character newlines from smaller models
- runtime: remove negative boilerplate examples from system prompt to prevent 7B prompt reflection
- tui: balanced symmetric dual pixel eyes for cream mascot face
- tui: simplify input placeholder prompt to eliminate cursor collision and glyph overlap
- tui: ensure message hang marker is attached to the first non-empty text row across scroll states
- ci: fix gitleaks allowlist for project review test fixtures and keep reasoning_content token counts out of visible parts

## [0.167.0] — 2026-11-10

- The terminal shows the robot, each service, an edit's size, and a one-line quote or backtest.
- Merge pull request #312 from artheras/feat/service-status
- Show an edit's size and a service result on one line.
- Show each service on its own and color the turn by where it is.
- Merge pull request #311 from artheras/feat/quiet-terminal
- Let the CLI build and recognize the three-row robot.
- Draw the robot at Claude Code's size beside the title.
- Quiet the idle terminal and draw the supplied mark.
- Merge pull request #310 from artheras/feat/supplied-aria-mark
- Show the supplied mark on the repository page.
- Keep a turn answer inside the record of what it did (#309)
- Bind a passing check to the bytes it ran against (#308)
- Remove the football model nothing imports (#307)
- Native python migration rebased (#305)
- Unified account memory (#306)
- Keep plan, checks and delivery evidence on the native path (#304)
- Make GitHub canonical and migrate project review toward Go (#303)
- aria-bots: market commands on aria-runtime daemon, Telegram bot, drop football/swarm, compose (#302)
- aria-bots: chat turns run on the Go engine, logistics tools over MCP (#301)
- aria-bots: move the chat bots, channels and logistics tools to services/aria-bots (#300)
- runtime: skills bring their tools into the Go agent (#299)
- runtime: web_fetch and web_search in the Go agent (#298)
- build: the Linux frontend runs on glibc 2.17 (#297)
- runtime: aria-runtime daemon runs price alerts and schedules (#296)
- mcp: aria-code-mcp serves with the Go engine (#295)
- Reject unavailable Ollama models instead of silently switching (#279)
- runtime: Canva sign-in, asset upload and autofill in aria-runtime mcp (#293)
- release: platform wheels run the Rust frontend and the Go engine (#294)
- runtime: image, Figma and video-generation clients in aria-runtime mcp (#292)
- runtime: charts and the equity report in aria-runtime mcp (#290)
- runtime: document tools in aria-runtime mcp (#289)
- runtime: video tools in aria-runtime mcp (#288)
- runtime: a person approves every call to an MCP tool marked destructive (#287)
- runtime: aria-runtime mcp serves Aria's core tools over MCP (#286)
- runtime: port the review service to /review and aria-runtime code-review (#285)
- Add public biomedical literature research pack (#284)
- runtime: built-in providers and gateway; release: Go runtime as the native engine (#283)
- runtime: route finance commands to the financial-service; Python removal audit (#282)

## [0.166.0] — 2026-11-02

- Add approved local Computer Use and native MCP vision
- runtime: hooks, /browser, /screenshot (7b); /login (8b); tui: /copy, completions (#281)
- runtime: token usage + /cost /thinking (2b); project graph + /graph /impact /lsp (5b) (#278)
- relay: production runs the Go relay; remove the Python relay (#271)
- runtime: native /providers, /apikey, /whoami, /logout, /doctor, /update, /feedback, /privacy
- runtime: native MCP client, /mcp, /skills, /vision, /upload-image
- runtime: native /task, /worktree, /tasks, /delegate, /agents, /workflow, /wf, /consult
- runtime: native /search, /read, /ls, /write, /edit, /code, /run, /build (#276)
- runtime: native /git, /commit, /pr, /gh, /review, /test, /verify, /fix, /bug, /trace, /quality (#275)
- runtime: project instructions + native /init, /memory, /note, /recall, /todo, /project, /plan, /apply-plan, /checkpoint (#274)
- runtime: native /compact, /btw, /recap, /regen, /history, /rename, /fork, /save, /load (#273)
- runtime: native /clear, /status, /context, /tools, /diff + command migration matrix (#272)
- tui: approvals along the bottom with a numbered diff, ruled composer, quieter screens (#270)
- tui: readable welcome lines (model name, branch, home folder) (#267)
- relay: contract covers what only the Python relay's unit tests checked (#268)
- chore: remove three Python modules nothing calls (#269)
- ci(finance): pin the integration test to the hardened financial service (#266)
- refactor(packaging): make finance optional and remove unused application prototype (#262)
- feat(runtime): persist immutable task intent with durable runs (#261)
- Invalidate stale acceptance evidence and guide reviewable engineering delivery (#260)
- Add bounded research evidence inventories and reproducible no-hardware experiments (#259)
- Harden service images, finance MCP launch and breaker, and eval harness integrity (#265)
- Integrate ten-tool financial service with read-only broker access (#264)
- Connect the shared Financial Service through MCP
- Add host-scoped run queries with persisted ownership and bounded event cursors (#258)
- Expose conservative task acceptance views and fix SDK cancellation success (#257)

## [0.165.0] — 2026-10-30

- Merge pull request #256 from artheras/feat/scoped-task-context
- Merge pull request #255 from artheras/feat/task-evidence-verification
- Preserve verified task context tree on resolved task acceptance baseline
- Resolve stacked integration against main with verified identical source tree
- Merge pull request #254 from artheras/feat/general-task-agents
- Merge verified main baseline into feat/general-task-agents
- Refresh integration checks against main
- Merge verified main baseline into feat/scoped-task-context
- Merge verified main baseline into feat/task-evidence-verification
- Merge pull request #253 from artheras/feat/warehouse-task-agent
- Pin frozen-resource CI to release refs and inspect actual build commands
- Bundle warehouse schemas in frozen workers and test real resource imports
- Supply scoped project skills and memory to delegated tasks
- Verify delegated task predicates with host receipts and artifact read-back
- Add domain-neutral task roles and enforce bounded delegation
- Clarify action-specific task parameters and recoverable errors
- Add goal-directed warehouse task agent with native execution and conversation isolation
- Fix task isolation and financial recovery; add Nebius inventory workflow (#251)
- Add native navigation simulation with guarded actions and migration audit
- Use generic inventory runtime directory names
- Keep public Nebius integration focused on service code
- Fix prompt and Rust CI regressions; add verified Nemotron demo with bounded repair
- Add period-aligned SEC annual statement fallback and source diagnostics
- Record native build and capability regression results
- Route capability questions without financial evidence or file scans
- Run runtime repair validation
- Fix financial-source recovery and task completion on 0.164
- Add Nebius Token Factory configuration and smoke test (#250)
- Clarify security reporting and safe operation (#249)
- Update README logo for light and dark themes (#248)
- Unify browser account sign-in and cross-platform memory (#246)

## [0.164.0] — 2026-10-22

- Changes what Aria may do on your computer: screen, mouse and keyboard actions now need approval, and firmware and robot commands are rated L4. Also fixes MCP calls failing on '_run_id' and Gemini's 'Requests ending with a model turn' error.
- ci(release): the checklist no longer waits on its own job [skip release] (#247)
- fix: keep private arguments out of MCP calls; never end a Gemini request on a model turn (#245)
- chore(prelude): move the locked test sets to aria-evals-holdout (#244)
- chore: move public contacts to arthera.xyz and drop the GCP project name (#243)
- feat(training): turn consented Work-run trajectories into a routing dataset
- feat(evals): record real token usage per task and in the suite report
- fix(models): recognise DeepSeek's current API models so agent turns get tools
- ci(release): a release is started by hand and passes a checklist
- feat(router): opt-in Prelude MLX routing experiment, off by default
- feat(training): Prelude routing and risk — measure, train on MLX, test on locked sets
- fix(safety): the screen, mouse and keyboard now need approval
- fix(write_file): a short file is not a placeholder
- feat(evals): model scorecard; tests actually run; OpenAI new-model fix
- feat(collab): cross-model review, /consult, governance tools over MCP
- feat(physical-ai): L4 for firmware and robot commands, ROS 2 in /test /build, /sim
- feat(commands): /diff /commit /pr /checkpoint /worktree /graph /agents /test /build /fix
- feat(tui): phase strip and structured approval card
- feat(go): searchable /model picker in the Go runtime
- chore: remove dead files, refresh the Python migration audit
- feat(model): default to gemini-3.8-flash
- feat(model): cloud models in the picker, Gemini 4 Argon
- feat(tui): /model opens a searchable picker
- feat(tui,go): Go command descriptions, header and empty-state polish
- feat(tui): / and @ pop-up lists, background self-update

## [0.163.0] — 2026-10-18

- fix: defaults point at arthera.xyz (arthera.finance no longer answers) (#222)

## [0.162.0] — 2026-10-16

- feat(native): document validation, session import/export, diagnostics, Go build tooling (#214)

## [0.161.0] — 2026-10-16

- feat(mascot): two matching eyes (#213)

## [0.160.0] — 2026-10-16

- chore: remove the plugins/ stubs, which no code loads (#212)

## [0.159.0] — 2026-10-16

- Show a failure once, and stop a greeting offering football (#210)

## [0.158.0] — 2026-10-16

- Enter while a turn runs queues the message (#209)

## [0.157.0] — 2026-10-16

- Lead a conversation with markers, not name lines (#208)

## [0.156.0] — 2026-10-16

- Ordinary requests are no longer gated as financial; the gateway finds the session on a new install (#207)

## [0.155.0] — 2026-10-15

- fix(providers): say which cloud providers the deepseek rule is about (#206)

## [0.154.0] — 2026-10-15

- Feat/gateway provider (#204)

## [0.153.0] — 2026-10-15

- Port the video workflow and video agents onto main (#203)

## [0.152.0] — 2026-10-14

- feat(native): persist checkpoints and retire Python release assembler (#202)

## [0.151.0] — 2026-10-13

- Merge pull request #201 from Cinsoul/feat/go-tuning-jobs

## [0.150.0] — 2026-10-13

- Merge pull request #200 from Cinsoul/feat/go-eval-trajectories

## [0.149.0] — 2026-10-13

- Merge pull request #196 from Cinsoul/feat/go-declared-providers

## [0.148.0] — 2026-10-13

- Merge pull request #194 from Cinsoul/feat/go-acceptance-gate

## [0.147.0] — 2026-10-13

- Merge pull request #192 from Cinsoul/fix/go-ci-main

## [0.146.0] — 2026-10-13

- Merge pull request #191 from Cinsoul/diag/go-runtime-ci

## [0.145.0] — 2026-10-13

- Merge pull request #190 from Cinsoul/feat/go-delivery-report

## [0.144.0] — 2026-10-13

- Merge pull request #189 from Cinsoul/diag/go-runtime-ci

## [0.143.0] — 2026-10-13

- Merge pull request #186 from Cinsoul/fix/go-lf-line-endings

## [0.142.0] — 2026-10-13

- Merge pull request #185 from Cinsoul/fix/conversation-ui

## [0.141.0] — 2026-10-13

- fix(ui): refine robot, multiline input and conversation output (#184)

## [0.140.0] — 2026-10-11

- fix(native): preserve formal command routing and bundled worker through symlinks (#183)

## [0.139.0] — 2026-10-11

- Merge pull request #182 from artheras/fix/native-npm-platform

## [0.138.0] — 2026-10-11

- Use Rust for native interactive startup while preserving Aria's robot (#181)

## [0.137.0] — 2026-10-10

- Merge pull request #180 from artheras/fix/rust-ui-approval-context

## [0.136.0] — 2026-10-10

- Merge pull request #175 from artheras/feat/ship-native-indexer

## [0.135.0] — 2026-10-10

- Merge pull request #179 from artheras/feature/rust-interactive-ui

## [0.134.0] — 2026-10-10

- Merge pull request #178 from artheras/feature/rust-stream-rendering

## [0.133.0] — 2026-10-10

- Merge pull request #177 from artheras/fix/eval-premature-stop

## [0.132.0] — 2026-10-10

- Merge pull request #176 from artheras/fix/index-bom-files

## [0.131.0] — 2026-10-10

- Merge pull request #170 from artheras/feature/rust-runtime-state

## [0.130.0] — 2026-10-10

- Merge pull request #174 from artheras/feat/relay-contract

## [0.129.0] — 2026-10-10

- Merge pull request #173 from artheras/fix/relay-routing

## [0.128.0] — 2026-10-10

- Merge pull request #171 from artheras/feat/native-graph-index

## [0.127.0] — 2026-10-10

- Merge pull request #169 from artheras/fix/native-python-compat

## [0.126.0] — 2026-10-09

- Merge pull request #167 from artheras/feat/behavior-evals

## [0.125.0] — 2026-10-09

- Merge pull request #166 from artheras/fix/redact-run-history

## [0.124.0] — 2026-10-09

- Merge pull request #165 from artheras/feat/sleepy-bohr-sp66yu

## [0.123.0] — 2026-10-09

- fix(startup): defer document runtimes and validate native installs before activation (#162)

## [0.122.0] — 2026-10-09

- Merge pull request #163 from artheras/claude/sleepy-bohr-sp66yu

## [0.121.0] — 2026-10-09

- Merge pull request #161 from Cinsoul/feat/execution-protocol-phase2-3

## [0.120.0] — 2026-10-09

- Merge pull request #160 from Cinsoul/feat/execution-protocol

## [0.119.0] — 2026-10-09

- Merge pull request #159 from Cinsoul/fix/compact-robot

## [0.118.0] — 2026-10-09

- Merge pull request #157 from Cinsoul/fix/crisp-robot-mascot

## [0.117.0] — 2026-10-09

- fix: restore task history without quadratic startup writes (#155)

## [0.116.0] — 2026-10-09

- fix: reference artwork, process cleanup and project verification (#154)

## [0.115.0] — 2026-10-09

- Merge pull request #153 from Cinsoul/evals/holdout-support

## [0.114.0] — 2026-10-09

- Merge pull request #152 from Cinsoul/ci/evals-repeat

## [0.113.0] — 2026-10-09

- Merge pull request #149 from Cinsoul/feat/client-isolation-guard

## [0.112.0] — 2026-10-09

- Merge pull request #147 from Cinsoul/fix/vertex-429-retry

## [0.111.0] — 2026-10-09

- fix: verified update recovery and explicit model diagnostics (#146)

## [0.110.0] — 2026-10-08

- fix: npm update checks no longer fail with HTTP 406 (#144)

## [0.109.0] — 2026-10-08

- Merge pull request #143 from Cinsoul/evals/hidden-graders

## [0.108.0] — 2026-10-08

- fix: local workspace execution with Google models and verified outcomes (#140)

## [0.107.0] — 2026-10-08

- Merge pull request #139 from Cinsoul/fix/release-npm-timing

## [0.106.0] — 2026-10-08

- Merge pull request #138 from Cinsoul/evals/batch-1

## [0.105.0] — 2026-10-07

- Merge pull request #137 from Cinsoul/ci/eval-trajectories

## [0.104.0] — 2026-10-07

- Merge pull request #136 from Cinsoul/fix/agent-output-rules

## [0.103.0] — 2026-10-07

- Merge pull request #135 from Cinsoul/feat/vertex-models

## [0.102.0] — 2026-10-07

- Merge pull request #134 from Cinsoul/fix/headless-command-approval

## [0.101.0] — 2026-10-07

- Merge pull request #133 from Cinsoul/ci/eval-agent-tail

## [0.100.0] — 2026-10-07

- Merge pull request #128 from Cinsoul/fix/english-output

## [0.99.0] — 2026-10-07

- Merge pull request #126 from Cinsoul/fix/risk-earnings-ops

## [0.98.0] — 2026-10-07

- Merge pull request #125 from Cinsoul/fix/backtest-summary

## [0.97.0] — 2026-10-06

- Merge pull request #124 from Cinsoul/refactor/terminal-chrome

## [0.96.0] — 2026-10-06

- Merge pull request #122 from Cinsoul/refactor/headless-module

## [0.95.0] — 2026-10-06

- Merge pull request #120 from Cinsoul/fix/compare-strategies

## [0.94.0] — 2026-10-06

- Merge pull request #118 from Cinsoul/feat/exec-events

## [0.93.0] — 2026-10-06

- Merge pull request #117 from Cinsoul/feat/background-processes

## [0.92.0] — 2026-10-06

- Merge pull request #116 from Cinsoul/feat/os-sandbox

## [0.91.0] — 2026-10-06

- Merge pull request #112 from Cinsoul/fix/agent-key-points

## [0.90.0] — 2026-10-06

- Merge pull request #110 from Cinsoul/fix/review-wrap

## [0.89.0] — 2026-10-06

- Merge pull request #109 from Cinsoul/fix/narrow-cjk-output

## [0.88.0] — 2026-10-06

- Merge pull request #107 from Cinsoul/fix/file-links

## [0.87.0] — 2026-10-06

- Merge pull request #105 from Cinsoul/fix/platform-publish-verify

## [0.86.0] — 2026-10-06

- Merge pull request #103 from Cinsoul/feat/natural-language-routing

## [0.85.0] — 2026-10-06

- Merge pull request #102 from Cinsoul/fix/ci-secret-scan-and-npm-poll

## [0.84.0] — 2026-10-05

- Merge pull request #101 from Cinsoul/feat/tool-step-output

## [0.83.0] — 2026-10-05

- Merge pull request #100 from Cinsoul/feat/command-registry

## [0.82.0] — 2026-10-05

- Merge pull request #99 from Cinsoul/fix/first-run-and-output-format

## [0.81.0] — 2026-10-05

- Merge pull request #96 from Cinsoul/fix/market-session-label

## [0.80.0] — 2026-10-05

- Merge pull request #95 from Cinsoul/fix/market-snapshot-language

## [0.79.0] — 2026-10-05

- Merge pull request #94 from Cinsoul/fix/release-npm-wait

## [0.78.0] — 2026-10-04

- fix: wait for npm registry visibility before publishing releases (#92)

## [0.77.0] — 2026-10-04

- Merge pull request #90 from Cinsoul/feat/review-service

## [0.76.0] — 2026-10-04

- Merge pull request #91 from Cinsoul/docs/intro-video-and-demo

## [0.75.0] — 2026-10-04

- Merge pull request #89 from Cinsoul/fix/cli-output-language

## [0.74.0] — 2026-10-04

- Build the production relay with minimal runtime dependencies

## [0.73.0] — 2026-10-04

- Merge pull request #86 from Cinsoul/fix/foreign-endpoints

## [0.72.0] — 2026-10-04

- Merge pull request #84 from Cinsoul/fix/relay-persistent-store

## [0.71.0] — 2026-10-04

- Merge pull request #83 from Cinsoul/docs/positioning

## [0.70.0] — 2026-10-04

- Merge pull request #82 from Cinsoul/fix/relay-secret-required

## [0.69.0] — 2026-10-04

- Fix CLI updates, startup, and verified release publishing (#75)

## [0.68.0] — 2026-10-04

- Merge pull request #81 from Cinsoul/fix/ci-subprocess-pythonpath

## [0.67.0] — 2026-10-03

- Merge pull request #80 from Cinsoul/feat/relay-push-and-callbacks

## [0.66.0] — 2026-10-03

- Merge pull request #79 from Cinsoul/feat/card-approvals

## [0.65.0] — 2026-10-03

- Merge pull request #78 from Cinsoul/feat/shipper-digest

## [0.64.0] — 2026-10-03

- Merge pull request #77 from Cinsoul/feat/conversation-core

## [0.63.0] — 2026-10-03

- Merge pull request #76 from Cinsoul/fix/feishu-bot-fail-closed

## [0.62.0] — 2026-10-03

- Merge pull request #74 from Cinsoul/feat/operations-evals

## [0.61.0] — 2026-10-03

- Merge pull request #73 from Cinsoul/feat/operations-evals

## [0.60.0] — 2026-10-03

- Merge pull request #72 from Cinsoul/fix/release-after-onedir

## [0.59.0] — 2026-10-03

- Merge pull request #71 from Cinsoul/fix/fast-binary-startup

## [0.58.0] — 2026-10-03

- Merge pull request #70 from Cinsoul/fix/binary-collects-runtime-imports

## [0.57.0] — 2026-10-03

- Merge pull request #69 from Cinsoul/feat/logistics-3pl

## [0.56.0] — 2026-10-01

- fix(cloud-run): start relay server on assigned PORT

## [0.55.0] — 2026-10-01

- Merge pull request #65 from artherahq/fix/native-one-command-install

## [0.54.0] — 2026-10-01

- Merge pull request #63 from artherahq/fix/npm-platform-publishing

## [0.53.0] — 2026-10-01

- Merge pull request #64 from Cinsoul/perf/lazy-rebind

## [0.52.0] — 2026-10-01

- Merge pull request #62 from Cinsoul/fix/release-push-is-atomic

## [0.51.0] — 2026-10-01

- Claimed by hand to step over an orphaned v0.51.0 tag. Two merges 24 seconds
  apart raced the release job: the branch push was rejected as a
  non-fast-forward while the tag, pushed in the same non-atomic command,
  landed anyway. That left v0.51.0 pointing at a commit that is not on main,
  and every subsequent release computed 0.51.0 and refused because the tag
  existed.
- Nothing was ever published under that tag. Deleting it needs write access to
  artherahq that the release work does not have, so the version is claimed here
  instead and the next release is 0.52.0. The tag stays as a marker of where
  the race happened.
- The cause is fixed in the same change: the push is now --atomic, so a
  rejected branch can no longer strand a tag, and it rebases and retries when
  a merge lands mid-step.

## [0.50.0] — 2026-10-01

- Merge pull request #57 from Cinsoul/fix/decouple-registries

## [0.49.0] — 2026-10-01

- Merge pull request #56 from Cinsoul/fix/dispatcher-pins

## [0.48.0] — 2026-10-01

- Merge pull request #55 from Cinsoul/fix/platform-package-assembly

## [0.47.0] — 2026-10-01

- Merge pull request #54 from Cinsoul/fix/native-binary-entrypoints

## [0.46.0] — 2026-09-30

- Merge pull request #53 from Cinsoul/chore/apache-2.0

## [0.45.0] — 2026-09-30

- Merge pull request #52 from Cinsoul/fix/release-workflow-permissions

## [0.44.0] — 2026-09-30

Renumbering, not a release. This version is never published: it records that 44
changes have shipped, so the next automated release is 0.45.0.

### Changed
- Version scheme moves to Codex's shape: major stays 0, minor carries the
  release count, patch is reserved for a fix on top of a shipped release
  (0.45.0 → 0.46.0 for releases, 0.45.1 for a hotfix). Measured from Codex's
  196 published stable versions rather than assumed.
- The counter starts at 45 because minor counts releases and 44 pull requests
  were merged before the "one merge, one release" rule existed. Reaching
  0.121.0 takes 76 more merges — the number means "how many" and nothing else,
  which is why it has a basis instead of being chosen to look established.
- v0.1.0 and v0.2.0 remain as unused tags. They were created before the release
  chain worked and reached no registry.

## [0.2.0] — 2026-09-30

- Merge pull request #47 from Cinsoul/fix/empty-wheel

## [0.1.0] — 2026-09-30

- Merge pull request #46 from Cinsoul/feat/codex-style-versioning

## [4.4.5] — 2026-09-30

- Merge pull request #45 from Cinsoul/feat/binaries-intel-and-arm64

## [4.4.4] — 2026-09-30

### Changed
- npm install now ships a prebuilt binary per platform instead of bootstrapping
  at install time. The dispatcher has no runtime dependencies and runs no
  install-time code; the 651-line postinstall (Xcode CLT → Homebrew → Python →
  git clone → venv → pip) is gone, along with lib/paths.js and lib/venv.js whose
  only remaining callers were their own tests. npm/ went from 1055 lines to 152.

## [4.4.3] — 2026-09-30

Two months of work that had been released as 4.4.2 from a branch that never
merged, brought onto main in six verified batches, plus the release machinery
around it.

### Added
- Domain packs (finance, logistics, payments, realty), the acceptance gate and
  the repo map.
- Workspace service, project review, artifact publishing.
- Eval harness, cloud memory, LSP tools.
- One merge to main is now one patch release; the patch component grows without
  bound.

### Fixed
- `-p` was not agentic: it made one provider round, advertised tool schemas that
  nothing executed, and never fed tool results back. CI, pipes and the eval
  harness got a chat reply where the REPL would have done the work.
- `scripts/bump_version.py` pointed at a path that has not existed since the
  src/ restructure, so `--check` — the first job `publish.yml` runs on a tag —
  died with FileNotFoundError. Releases could not start.
- Two enterprise tools invented data: financial statements returned a DuPont
  analysis from a company name alone, and the Stripe tool returned a positive
  payment volume and MRR from a business name alone. Both now refuse.
- MCP re-registration duplicated every tool schema. Vertex rejects such a
  request outright with "Duplicate function declaration found".
- Tools registered with no schema (invisible to the model) and schemas with no
  handler (offered but unrunnable) — both directions, with a guard for each.
- `_rebind_module_function_globals` dropped `__kwdefaults__`, so every rebound
  function's keyword-only parameters silently became required.

## [4.4.2] — 2026-08-27

### Fixed

**已发布的 npm 包在任何 ARIA_HOME 安装上都启动不了 — 包重构后遗留的路径**
- `aria_cli.py` 在包重构时迁到了 `src/aria_code/`，但发布链上有三处仍指向根目录：
  - `npm/bin/aria-code.js` 找 `<installDir>/aria_cli.py`，找不到就报
    "aria_cli.py not found"。已发布的 4.4.1 带的就是这个版本
  - `scripts/bump_version.py` 读根目录的 `aria_cli.py`，`--check` 直接
    FileNotFoundError。而这是 `publish.yml` 在 tag 上跑的第一个 job——
    **发布流程本身跑不起来**，且报错指向一个不存在的文件而不是过期路径
  - `Dockerfile.relay` 的 `COPY aria_relay_server.py .`、`Dockerfile` 的
    `CMD ["python3", "aria_cli.py"]`、`docker-compose.yml` 里两条
    `python3 <script>.py` 命令，同样停留在迁移前
- 发现路径：一个 621MB 的 `$TMPDIR` 目录，是一次 `ARIA_HOME` 指向临时目录的
  npm 安装留下的。那个安装记录把 `ariaCli` 记成了根目录路径，于是 launcher
  一直去够一个再也不会回来的文件
- launcher 现有三条降级候选，所以一条坏记录是可恢复的而非致命的——缺的是
  没有任何东西断言这一点。`npm test` 新增 4 项检查看守
- 容器侧同样补了 4 项检查：每个 `COPY` 源存在、没有命令跑裸脚本、每个
  `python -m` 模块可导入、每个 `CMD` 是可导入模块/已声明 console script/
  依赖提供的命令

**分析工具会编造它所分析的数据**
- `analyze_stripe_data` / `analyze_logistics_data` /
  `analyze_financial_statements` 在没有输入时会静默替换成一份"样本数据集"，
  然后把结果当真实结论返回。空参数调用会给出具体的 ARR、订阅数、
  以及一份挂着所请求公司名字的完整财务诊断
- 三个现在都拒绝并说明需要什么输入。结果附带 `data_source` 说明数据来源
- 物流回退计算里写死的 `overall_on_time_rate = 75.0` 改为实算，
  记录不含该字段时报告为"不可得"

**工具注册与 schema 不一致 — 注册了、能调用、但模型看不见**
- `_dedup_tool_schemas` 只读 OpenAI 信封格式的 name，裸格式 schema 被静默丢弃：
  `analyze_logistics_data`、`analyze_stripe_data`、`analyze_financial_statements`、
  `get_funding_rates_compare`、`audit_code_diagnostics`、`generate_code_diff`
  六个工具从未被告知给模型。现在统一归一化
- 六个企业连接器（Slack / 飞书 / TradingView / QuickBooks / Shopify /
  Snowflake）不联系任何服务却返回伪造的成功。加守卫拒绝执行并说明缺什么，
  且不进 schema 列表

**领域工具在所有 provider 上无差别暴露**
- pack 契约的第三项贡献（工具门控）写了但从未接线：一个"修好挂掉的测试"的
  请求带着全部 74 个 schema 到达模型，其中 34 个是行情/券商/回测工具
- `tool_scope` 按 pack 激活情况筛选：编码回合 38 个，点名标的的回合 72 个

**本地 CLI 跑在远程 worker 隔离模式下**
- `_is_safe_path` 与 `file_tools` 硬编码 `allow_home=False`，而
  `WorkspaceSecurity` 只在 `allow_home` 分支追加临时目录根——连带
  `/tmp` 和 `/var/folders` 一起关掉。CLI 能把文件写进临时目录却读不回来
- 改为尊重 `ARIA_RUNTIME_SCOPE`（`Dockerfile.review` 已在用），
  远程隔离强度不变

---

## [4.4.1] — 2026-08-20

### Fixed

**6 个命令在任何正常安装上都必崩 — `_rebind_mixin_globals` 的作用域契约无人看守**
- `_rebind_mixin_globals()` 用 `FunctionType(code, globals(), …)` 重建每个 mixin
  方法，第二个参数是 `aria_cli` 的 `__dict__`，而且是**整体替换**——mixin 文件
  自己模块级的 import 和 def，对该文件里的方法完全不可见
- ruff 对 `apps/cli/commands/*.py` 关掉了 F821（裸名本来就是运行期解析的），
  而 `aria_cli.py` 整个被写进 ruff 的 `exclude`（理由是"手工对齐不重排"，
  但 `exclude` 是全局的，连带关掉了查 bug 的规则），于是这条契约两头都没人看
- 核对 26 个 mixin、225 个方法，查出 7 个名字、19 处引用解析不到：
  - 硬崩溃 8 处：`/config`、`/config set`、`/setup`、`/project`、`/architecture`、
    `/export`、`/backtest`
  - 被 `except Exception` 吞成静默降级 11 处，其中 `/setup feishu|telegram`
    因为 `__file__` 经 rebind 后指向 `aria_cli.py`，往上数四层算出
    `/Users/setup_wizard.py`，这条分支一直退化成"请手动运行"提示
- `aria_cli.py` 与 `dashboard_generator.py` 重新纳入 lint；顺带修掉一处重复的
  `"/artifacts"` 字典键和一个从未使用的 `import signal`
- 新增 `tests/test_rebind_namespace_contract.py` 钉住契约，按 static/classmethod
  不被重建、普通方法被重建两条规则分别取作用域

**`/review` 静默丢掉确定性首轮检查**
- `workflow_cmds.py` 的 `cmd_review` 在函数体里
  `from agents.code_review import CodeReviewAgent`，而该文件从未提交。干净
  clone 和 4.4.0 的 wheel 里这行必然 ImportError，外面裹着 `except Exception`，
  于是异常被吞掉：用户只拿到纯 LLM 审查，且不会看到任何提示
- 补齐 `agents/code_review.py`、`packages/adk_bridge/code_review_tools.py`、
  `adk_apps/aria_code_review/`，`CodeReviewTools` 走惰性导入以免
  `packages.adk_bridge` 被 `agents/` 的 122 个模块和 numpy 拖重
- `tests/test_no_uncommitted_imports.py` 补第二条守卫：原来那条只查
  `__init__.py` 的同级相对导入，绝对导入和函数体内导入都不在覆盖范围

**发版流水线从来不创建 GitHub Release**
- `build-native-binaries.yml` 用 `gh release upload <tag>` 附二进制，要求
  release 已存在，但没有任何一步创建它——v4.2.0 一个产物都没有，v4.3.0
  干脆没有 release
- `publish.yml` 增加 `create-release` job（`view || create`，幂等），
  binaries 侧补同样的兜底以消除两个 workflow 之间的竞态

---

## [4.4.0] — 2026-08-19

### Fixed

**已发布的包是坏的 — clients/ domain/ tools/ 从未随包发出去**
- `[tool.setuptools.packages.find].include` 漏了 `clients`、`domain`、`tools`
  三个目录。它们正是当年迁移新建、并把 26 个根模块真实实现搬进去的那三个
  （当时补了 `providers`，这三个没补）
- 后果不是"少装几个文件"：24 个 re-export shim 在 `py-modules` 里有声明、
  会随包发布，但它们 `_import_module("clients.market_data_client")` 的目标
  不在包里。实测 PyPI 上的 4.3.0：
  `import market_data_client` → `ModuleNotFoundError: No module named 'clients'`
- 用户实际遇到的样子：跑 `/football` 得到"football_data_client.py 未找到"——
  函数内的 `except ImportError` 吞掉了真实原因，报了条误导性的错
- 连带 29 个文件、15,435 行代码从未随包发布
- CLI 核心（`aria-code --help`、回测、组合、MCP）不受影响

**4 个根模块漏在 py-modules 之外**
- `image_gen_tools` / `spreadsheet_tools` / `markdown_pdf` / `preview_server`
  被代码 import（MCP server、portfolio_cmds、artifacts、aria_cli），但没有
  声明，同样不在 4.3.0 的 wheel 里
- 函数内 import 这种形态最隐蔽：import 期不报错，只有走到那条命令时才炸

**新用户的状态目录被拆成两处**
- `resolve_config_dir()` 早就做对了（`ARIA_HOME` > 已存在的 `~/.arthera` >
  `~/.aria-code`），但只有配置文件走那一层，另外 35 个文件直接写死
  `~/.arthera`，绕过了它
- 全新用户的 `config.json` 落在 `~/.aria-code`，而 `tool_policy.json`、
  `portfolio.db`、`brokers.json` 落在 `~/.arthera`——两个目录，同一个用户
- 新增 `packages/aria_core/paths.aria_home()` 作为唯一解析入口，51 处、
  37 个文件改为走它
- **老用户零影响**：只要 `~/.arthera` 存在就继续用它，不移动任何文件

**公开仓库里的开发者本机绝对路径**
- 4 个 financial 工具写死了 `/Users/<name>/Desktop/...`，别人 clone 下来
  只会得到"脚本不存在"，且路径里带着开发者用户名和一个私有仓库的存在

**其它**
- A股下单前补齐涨跌停 / T+1 / 整手前置检查（`xtquant_broker.place_order()`
  此前一项都没有，直接对着真实柜台下单）
- `DebateAgent` 不再把金融的 BUY/HOLD/SELL 塞进 warehouse 等其它领域的团队

### Added

- **warehouse 本地闭环**：没有真实 ERP 也能跑通分析并出网页仪表盘，
  支持单个 JSON / CSV 目录 / 单张宽表三种输入
- **四条打包与版本守卫**（`tests/test_packaging_manifest.py`、
  `tests/test_version_consistency.py`）：顶层包 ⟺ `packages.find`、
  shim 目标 ⟺ `packages.find`、被 import 的根模块 ⟺ `py-modules`、
  三处版本号一致 + CHANGELOG 必须有当前版本条目。
  这几类漂移不会被任何功能测试碰到——仓库内跑一切正常，只有装出来才炸

### Changed

- `aria_cli.py` 8721 → 7706 行：足球报表、券商渲染、模型目录与 Skills 目录
  拆分到 `apps/cli/` 下的独立模块（通过既有的 `_rebind_module_function_globals`
  桥接，mixin 的裸名调用与模块级状态解析保持不变）
- 删除 `refactor_structure.py`（一次性迁移脚本，任务已完成）与
  `apps/cli/commands/finance_render.py`（死 shim，真身在 `ui/render/finance.py`）
- 根目录两个 `test_*.py` 归置到 `examples/` 并改成 demo 命名——它们带
  `test_` 前缀却在根目录，而 `testpaths = ["tests"]`，pytest 从不收集它们

---

## [4.3.0] — 2026-08-14

> 该版本发布时未撰写变更说明，以下为事后依据 git 历史补录（v4.2.0..v4.3.0，
> 共 24 个 commit）。

### Added
- 视频架构三层：ffmpeg 剪辑 + 本地 AI 分析、Kling / Runway 云端生成（带成本确认闸）
- 图像生成：OpenAI 后端与本地自托管，inpainting 蒙版
- Canvas：实时产物预览服务 + `/canvas` 命令，并对外通告以便跨进程发现
- MCP：`aria.skill.list` / `aria.skill.get` 暴露可移植 skills；
  `aria.broker.confirm_order` 带门禁的聊天确认下单
- 指标 / 对比 / 配置比例图表
- 服务模块化与 warehouse agents；A股预测引擎接入 CLI
- 可验证的 agent 任务编排，任务持久性与行情路由改进

### Fixed
- 6 项修复（详见 git log v4.2.0..v4.3.0）

---

## [4.2.0] — 2026-08-03

### Added

**Portable skill catalog — Aria now actually loads external SKILL.md workflows**
- `ARIA_SKILLS_PATH` (or a sibling `aria-skills/skills` checkout) is discovered at
  startup; each skill registers as `plugin:skill` and its instructions are injected
  only when a task matches
- Every skill tree is verified against `.claude-plugin/skills.lock.json` (SHA-256)
  before anything runs. A skill with no lock entry can never activate automatically —
  only by explicit `$name` invocation — and one whose contents no longer match its
  lock is refused outright
- `/skills doctor` — catalog integrity and declared permissions
- `/skills trace` — why each skill was selected or blocked, with match score
- `/skills` now lists external catalog skills alongside built-in commands
- A skill can declare which specialist agents it orchestrates (`agents` in
  `skill-policy.json`); the active skill's agent list is surfaced in the prompt

**New commands**
- `/export-pdf <report.md>` — renders a structured report to a designed PDF
  (`--theme=institutional|bloomberg`, `--sections=`, `--exclude=`)
- `/artifacts` — manage generated files: `open`, `reveal`, `path`, `copy-path`,
  `stats`, `prune`
- Structured Excel export and bilingual Markdown→PDF deliverables

### Changed

**`/portfolio analyze` now uses your real positions, not an imagined equal-weight basket**
- Previously every risk number — portfolio volatility, diversification ratio, and the
  HEALTHY/NEEDS_ATTENTION/HIGH_RISK verdict — was computed as if every holding were
  the same size, regardless of what `portfolio_ledger` actually held. On a
  90%-concentrated book the difference is 45.4% annualized vol versus 27.4%: the gap
  between "high risk" and "medium risk" on the tool's own thresholds, and it always
  erred toward understating a concentrated position
- With no arguments it now reads your ledger (cost-basis weighted) instead of falling
  through to the static watchlist; the output states which basis it used, so an
  equal-weight run can't be mistaken for real exposure

**Football prediction switched to the Elo + Dixon-Coles engine**
- `FootballAgent` was calling a separate, simpler model: independent Poisson over a
  fixed hand-maintained attack/defense table with a flat 1.25× home-advantage
  constant. It now uses the Elo + Dixon-Coles predictor (negative-binomial tail for
  lopsided fixtures, dynamic Elo/DC mixing, recency form, head-to-head,
  self-calibration) that already shipped in the quant engine but was never wired up
- Expect different numbers: on Germany vs Curaçao the two models' home-win
  probabilities differ by 13.1 percentage points
- New `neutral_venue` argument (defaults to `False`, preserving league semantics)

**Agent team orchestration is no longer hardcoded to finance vocabulary**
- ⚠️ **Behavior change:** the 9 real-estate agents (`cashflow_verify`,
  `contract_rules`, `energy_anomaly`, `fulfillment_risk`, …) no longer emit
  `BUY`/`HOLD`/`SELL`/`STRONG_SELL`. They now use `GOOD`/`WATCH`/`CONCERN`/`SEVERE`.
  Each of those agents had been reusing the stock-trading words to mean nine
  unrelated things ("cash flow is genuine", "contract terms are clean", "low
  fulfillment risk"), which would have produced a meaningless numeric consensus the
  moment they were run as a team. **If you parse agent output programmatically,
  update your mapping.** Financial agents are unchanged — verified byte-for-byte
  against the previous logic with a 20,000-case comparison

### Fixed

- **`pip install aria-code` on Python 3.14 failed with an error naming neither
  aria-code nor its cause.** `requires-python` was `>=3.10` with no upper bound,
  so pip would start the install, resolve the core dependency `pandas_ta` →
  `numba`, and then fail on a numba source build (`Cannot install on Python
  version 3.14.6; only versions >=3.10,<3.14 are supported`). The bound is now
  `>=3.10,<3.14`, so pip refuses up front with a clear "requires a different
  Python" message. Python 3.10–3.13 are unaffected — verified 3.13 installs and
  `aria-code --version` runs. Will be raised once numba ships 3.14 wheels
- Dark-theme input text rendered gray instead of white
- Core file tools (`read_file`, etc.) stayed unavailable when a restrictive skill
  policy was active
- `weasyprint` mangled emoji and CJK glyphs in exported PDFs
- npm `postinstall` treated a non-zero exit code as `uv` install failure even when the
  binary had installed correctly — now checks the filesystem
- npm `postinstall`'s critical notices (PATH reminder, terminal reopen) were being
  swallowed instead of reaching the terminal

### Internal

- `send_message`'s ~580-line inline agent loop deleted; CLI, SDK and self-host backend
  now all run the same `runtime.run_turn` path (validated with real turns —
  plain chat, forced-inline parity, native tool-calling with multi-round recovery —
  before removal)

---

## [4.1.7] — 2026-07-17

### Fixed

**Windows install and startup — genuinely broken end to end, now CI-verified on windows-latest**
- `npm install -g` on Windows showed Linux-only `sudo apt-get install git` instructions when git was missing — added a real Windows branch (winget / git-scm.com)
- No reminder that Windows needs a terminal reopen after install for the new PATH entry to take effect — successful installs looked like `aria` "wasn't found"
- `aria_cli.py` unconditionally imported `readline`, a Unix-only stdlib module — crashed every Windows run at startup regardless of install success
- Terminal dark/light theme detection called `os.uname()` (also Unix-only) in two places (`ui/console.py`, `ui/input_box.py`) — crashed immediately after the readline fix
- `aria --help` crashed with `UnicodeEncodeError` on Windows — its own help text is intentionally bilingual (Chinese examples) and Windows consoles default to a legacy codepage that can't encode it; now forces UTF-8 stdout/stderr
- CI's install-smoke-test itself was structurally blind to any of the above: `postinstall.js` clones the Python runtime from a GitHub release tag / `main`, never from the npm tarball, so a fix to `aria_cli.py` couldn't turn CI green until after merge — added a test-only `ARIA_INSTALL_TEST_REF` override so the smoke test actually exercises the branch under review

## [4.1.0] — 2026-06-17

### Added

**UI: Bloomberg Terminal design system**
- New `apps/cli/prompts/ui.py` — Bloomberg-style design constants, CSS generator (`get_ui_css_base()`), and LLM system prompt for generating high-quality HTML dashboards
- New `/ui <description>` command — generates Bloomberg Terminal-style HTML on demand (dark: `#000000`/amber, light: `#FFFFFF`/brown; `border-radius: 0` everywhere; IBM Plex Mono for all numbers; `prefers-color-scheme` auto-switch with no JS)
- New `dashboard_generator.py` — complete rewrite using Bloomberg design; flat grid cards, ALL CAPS section headers, correct price formatter (no scientific notation)

**UX: Tool call transparency (Claude Code-style)**
- `_print_tool_done(tool, elapsed_ms, success)` — prints `✓ action (42ms)` after each tool completes; `✗` on failure
- `_print_phase(label)` — Bloomberg-style phase dividers (`── Reading diff ────────`) for multi-step operations
- Per-turn cost display — cloud turns now append `$0.0089` to the turn metadata line (only when tokens > 0 and provider is cloud)
- `/review` shows diff statistics before LLM analysis: file count, `+N −N` lines

**Per-user global context**
- `~/.arthera/ARIA.md` — global user profile file, auto-injected into every session as the lowest-priority context layer; project-level `ARIA.md` overrides it
- `/memory profile` — new subcommand to manage the global file: `show`, `add <text>`, `clear`
- Example: `/memory profile add 我主要交易A股，偏好技术分析，风险承受能力中等`

**Quantitative engine**
- 5 new MCP quantitative tools integrated into the CLI tool registry
- Citadel/Jane Street-style quant engine: 5 modules (factor model, risk decomposition, portfolio optimizer, execution simulator, performance attribution)
- Dynamic market scanning for long-term analysis + 4 weekly report enhancements
- Short-term dynamic market pool + A-share limit-up (涨停) prediction model

### Changed

**Slash command consolidation**
- Reduced from ~150 slash commands to 83 focused ones — removed all commands that the LLM can handle naturally through conversation
- `/help` restructured: section 1 shows natural language examples, section 2 shows commands by category
- Startup banner `try` hints now show natural language examples instead of slash commands

**LLM routing & capability awareness**
- System prompt updated: LLM now knows it can call `yfinance`/`akshare` for real-time prices (not say "I don't have real-time data"), generate Bloomberg HTML when asked for dashboards, and read `~/.arthera/portfolio.db` for portfolio queries
- Removed references to deleted commands (`/quote`, `/analyze`, `/football`) from system prompt

**`/memory` command**
- Added `profile` subcommand (see above)
- Updated usage hint to show all subcommands including `profile`

### Fixed

- **xtquant URL pollution** — `xtquant` library printed its documentation URL to stdout on import; now suppressed via stdout redirect in `brokers/cn/xtquant_broker.py`
- **NASDAQ price scientific notation** — `2.638e+04` displayed for index values ≥10,000; fixed `_price_str()` to use `{price:,.0f}` for values ≥10,000
- **Screener price labeling** — `现价` changed to `昨收(qfq)` to accurately reflect the data cutoff; no longer implies real-time data

---

## [4.0.1] — 2026-06-10

### Changed

- npm postinstall: improved Python detection, Xcode CLT auto-install, Homebrew auto-install
- `bootstrap.sh` added — single command for fresh macOS/Linux setup with no prerequisites
- `install.sh` hardened — Windows PowerShell fallback path, venv repair logic
- npm `repair` script: `npm explore -g aria-code -- npm run repair`

### Fixed

- npm postinstall failing on macOS systems without Xcode Command Line Tools
- Python 3.12 path detection on Apple Silicon Homebrew layout

---

## [4.0.0] — 2026-05-28

### Added

- **19+ cloud LLM providers** — OpenAI, Anthropic, DeepSeek, Qwen, Gemini, Mistral, Grok, and more; unified provider routing with automatic fallback
- **Feishu multi-user relay** — enterprise Feishu bot with per-user context isolation; relay server + client wizard
- **Telegram integration** — bot mode with `/start`, `/help`, inline keyboard; same agent backend
- **MCP server support** — connect any MCP server; tools appear automatically in the CLI tool registry
- **Broker integration** — XTQuant (迅投) for CN markets; CCXT for crypto; unified `BrokerBase` interface
- **Financial agent teams** (`/team`) — multi-agent analysis with specialist roles (technical, fundamental, risk, macro); synthesis + confidence score
- **Quantitative backtesting** (`/backtest`, `/wf`) — momentum, SMA-cross, breakout strategies; walk-forward validation; HTML reports
- **A-share market tools** — northbound flow, limit-up pool (涨停板), sector rotation, margin data via akshare
- **ML signal injection** — auto-detected stock queries inject ML confidence signals into LLM context
- **Extended thinking** — DeepSeek-R1, QwQ, claude-3-7-sonnet thinking mode; live token counter during reasoning
- **Bloomberg-inspired terminal UI** — Rich-based layout with robot mascot, status panel, tab completion, arrow-select pickers
- **Auto memory** — facts mentioned in conversation captured to `ARIA.md` via `memory_manager`
- **Walk-forward engine** — rolling / anchored / expanding window; out-of-sample performance breakdown
- **Crypto module** — Binance real-time prices, funding rates, OI, portfolio; CCXT multi-exchange
- **Prediction tracking** — `/accuracy` shows model hit rate vs live prices; DPO training data auto-generated

### Changed

- CLI rewritten from single-file script to modular architecture (`apps/cli/`, `runtime/`, `agents/`, `brokers/`, `ui/`)
- Tool calling upgraded — parallel tool execution, JSON hook system (`PreToolUse`, `PostToolUse`, `ResponseDone`)
- Permission system — per-tool allow/deny with session-level memory; `safe` / `balanced` / `workspace-write` policies

### Fixed

- Ollama streaming echo bug in dumb terminals — batch render mode accumulates tokens, renders Markdown once at end
- LaTeX buffering across token boundaries — `\frac` split across two tokens no longer leaks raw LaTeX to output

---

## Architecture

Aria Code follows an **open core** model:

| Layer | Status | Rationale |
|---|---|---|
| CLI framework (`aria_cli.py`, `runtime/`, `ui/`) | Open source (MIT) | Trust through transparency; community contributions |
| Tool calling & agent loop | Open source (MIT) | Auditable for financial use cases |
| SKILLS / plugin system | Open source (MIT) | Ecosystem growth |
| Real-time A-share data pipeline | Proprietary service | Data quality is the moat, not the code |
| ML signal model weights | Proprietary | Alpha-generating; not distributable |
| Broker API integration secrets | Proprietary | Credential management |

This mirrors the Bloomberg Terminal model: the terminal software could theoretically be replicated, but the data infrastructure cannot.
