<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/aria-code-mark-dark.svg">
    <img src="docs/assets/aria-code-mark-light.svg" alt="Aria Code 图标" width="72">
  </picture>
</p>

<h1 align="center">Aria Code</h1>

<p align="center">开源（Apache-2.0）终端编程 Agent。<br>
默认循环会在每次操作前征求批准，为每一轮写下可核验回执，可用本地模型且无需云订阅，并能在 CI 中拦截高严重级别审查问题。</p>

<p align="center">简体中文 · <a href="README.md">English</a> · <a href="https://artheras.github.io/aria-code/">文档</a></p>

<p align="center">
  <a href="https://www.npmjs.com/package/@artheras/aria-code"><img src="https://img.shields.io/npm/v/@artheras/aria-code/latest?style=flat-square&logo=npm&label=npm" alt="npm 版本"></a>
  <!-- Release automation pins PyPI: the default endpoint still selects legacy 4.x. -->
  <a href="https://pypi.org/project/aria-code/0.172.0/"><img src="https://img.shields.io/badge/dynamic/json?url=https%3A%2F%2Fpypi.org%2Fpypi%2Faria-code%2F0.172.0%2Fjson&amp;query=%24.info.version&amp;prefix=v&amp;style=flat-square&amp;logo=pypi&amp;label=PyPI&amp;color=blue&amp;cacheSeconds=300" alt="PyPI 版本"></a>
  <a href="https://github.com/artheras/aria-code/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/artheras/aria-code/ci.yml?branch=main&style=flat-square&logo=githubactions&label=CI" alt="CI 状态"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache%202.0-64748b?style=flat-square" alt="Apache License 2.0"></a>
</p>

<p align="center"><code>npm install -g @artheras/aria-code</code> · <code>pip install "aria-code&gt;=0.172.0,&lt;4"</code></p>

<p align="center"><img src="docs/assets/demo-coding.gif" alt="Aria Code v0.172.0 TUI 界面演示：原生工具执行、紧凑 Diff 摘要与安全包络验证" width="860"></p>

## 默认开发循环

1. **逐项批准。** 原生终端里，每次写文件和非只读命令默认进入 `ask`。你会先看到有界 diff 或完整命令与风险等级，再选择 **Allow once**、**Allow for this session**（仅作用于该路径或命令）或 **Deny**。
2. **每轮回执。** 有活动的回合会写入 `.aria/receipts/<turn_id>.json`。用 `aria receipt latest`、`aria receipt show <turn_id>` 或 `aria receipt verify` 核对。
3. **本地模型。** 用 `--local` 连接本机 Ollama 或 LM Studio，本地推理不需要云订阅。
4. **CI 审查门禁。** `aria-code review --base main --fail-on P1` 审查合并请求 diff，出现 P1 或 P0 时以退出码 1 失败。

最短试用路径见 [docs/developer-demo.md](docs/developer-demo.md)：安装、本地编程回合、回执校验和 CI 审查命令。带日期的样例回执在 [`examples/developer-trial/`](examples/developer-trial/)。

## Aria Code 能做什么

**写代码、做项目。** 用大白话描述任务。Aria 读懂项目、编写和修改文件、运行命令和测试，每一处改动落地前都先给你看。[`/review`](docs/code-review.md) 按 P0–P3 列出问题，标明文件和行号，并给出结论。可用本地 Ollama / LM Studio、Google Cloud 上的 Gemini（Vertex AI，只需 `gcloud` 登录）或其他受支持的服务商。

**也提供领域工具。** 金融、估值、文档导出和第三方物流能力仍保留在下文。它们是可选的，编程试用并不需要。

## 架构与生态 MCP 服务

Aria Code 保持核心 CLI 零依赖，同时自动发现同级目录或工作区内的独立 MCP 服务来扩展高阶能力：

```mermaid
flowchart LR
    U[用户 / 终端 / 飞书] --> CLI[aria<br/>Rust 原生前端与 Diff/摘要渲染]
    CLI --> RT[aria-runtime<br/>Go 沙箱、原生 OOXML、量化与可选 C++20 内核]
    CLI --> MCP1[arthera-doc-studio<br/>Tier-2 高颜值文档 + LibreOffice/Poppler 视觉质检]
    CLI --> MCP2[career-service<br/>简历解析、JD 匹配、ATS 职位拉取与 SQLite 追踪]
    CLI --> MCP3[financial-service & aria-computer-use<br/>机构金融数据与受控浏览器自动化]
```

| 服务 | 仓库 / 路径 | 职责 |
| :--- | :--- | :--- |
| **Document Studio** | [`artheras/arthera-doc-studio`](https://github.com/artheras/arthera-doc-studio) | Tier-2 高设计感 `.xlsx`/`.pptx`/`.docx`、LibreOffice 公式审计与 `pdftoppm` 视觉自检 |
| **Career Copilot** | [`artheras/career-service`](https://github.com/artheras/career-service) | 简历解析、JD 匹配、Greenhouse/Lever/Ashby 与订阅邮件解析、SQLite 投递追踪 |
| **Financial Service** | [`artheras/financial-service`](https://github.com/artheras/financial-service) | 财报指标、Piotroski F / Altman Z''、组合回测与 Bearer 鉴权 `streamable-http` |
| **Computer Use** | [`artheras/aria-computer-use`](https://github.com/artheras/aria-computer-use) | 带宿主机审批门控的受控浏览器与 macOS 自动化 |
| **Bots & Relay** | [`services/aria-bots`](services/aria-bots/README.md) & [`services/go/relay`](services/go/relay/README.md) | 飞书/Telegram 3PL 与行情机器人，支持多轮 `--resume` |

## 快速开始

macOS 和 Linux 可直接安装独立 CLI，无需预装 Python、Node.js 或 npm：

```bash
curl -fsSL https://raw.githubusercontent.com/artheras/aria-code/main/scripts/install.sh | sh
~/.local/bin/aria
```

Windows x64 请在 PowerShell 中运行：

```powershell
irm https://raw.githubusercontent.com/artheras/aria-code/main/scripts/install.ps1 | iex
aria
```

`aria` 是原生 CLI 二进制。`aria-code` 是 npm、pip 和安装脚本提供的同一产品命令；`aria code` 也会打开交互会话。

安装脚本从最新的 [GitHub Release](https://github.com/artheras/aria-code/releases/latest) 下载对应平台的二进制文件，校验 SHA-256 后安装到当前用户目录。重新打开终端后，可用 `aria`、`aria code` 或 `aria-code` 打开交互界面。设置 `ARIA_CODE_VERSION=v0.172.0` 可固定当前稳定版本。

也可以选择包管理器：`npm install -g @artheras/aria-code`（需要 npm），或 `python3 -m pip install --upgrade "aria-code>=0.172.0,<4"`（需要 Python 3.10–3.13）。PyPI 仍保留旧的 `4.x` 编号；不加 `<4` 时，pip 可能选中那条历史版本线。源码开发方式见 [CONTRIBUTING.md](CONTRIBUTING.md)。

### 更新

Aria 启动时会在后台自动检查稳定版本，每天最多检查一次。已有的更新提醒立即显示，网络检查不会阻塞输入。版本来自 GitHub Releases；npm 安装使用 `@artheras/aria-code`。pip 更新会固定 GitHub 版本并确认该版本已在 PyPI 发布，避免误装 PyPI 仍标为最新版的旧 4.x 系列。源码安装会显示 Git 更新指引。

```bash
aria update --check  # 只检查，不安装
aria update          # 按当前安装方式更新到最新稳定版本
aria update --to 0.110.0  # 安装指定稳定版本
aria update --rollback   # macOS/Linux 独立安装：离线恢复上一个受管理版本
```

交互界面内可用 `/update --check` 或 `/update`，更新后重新启动 Aria。独立安装先验证 SHA-256 和下载程序的版本，再切换启动命令；下载或校验失败会保留原命令。启动检查只提醒，不会自动替换程序。要关闭启动检查，可将 `~/.aria-code/config.json` 中的 `check_for_update_on_startup` 设为 `false`。

也可打开[本仓库](https://github.com/artheras/aria-code)，选择 **Watch → Custom → Releases** 并保存，GitHub 会按你的通知设置提醒发布。所有平台安装包及包管理器发布完成后，稳定版本会出现在[发布页面](https://github.com/artheras/aria-code/releases/latest)。

macOS/Linux 独立安装的更新器会保留中断下载；GitHub 下载失败时，可自动尝试同版本的官方 npm 平台包并校验完整性。用 `aria health --model --tools --json` 可验证当前模型的文本输出和工具调用。详见[更新、恢复及模型诊断](docs/update-and-model-diagnostics.md)。

使用本地模型时，先安装 [Ollama](https://ollama.com/download)，拉取一个编码模型，再以仅本地模式启动。`--local` 只连接本机的模型服务，默认是 Ollama，不会请求 Google。已安装的 Rust 终端也可以用 LM Studio：用 `aria-code --local --provider lmstudio --url http://127.0.0.1:1234/v1` 启动，再在会话里用 `/model` 按准确的模型 ID 选择；llama.cpp 和 vLLM 仍需走 Go 命令行路径。即使没有写 `--model`，也不会继续使用先前保存的 Google 模型。未指定模型时，若当前没有已保存的非 Google 模型，则使用 `qwen2.5-coder:7b`。

```bash
ollama pull qwen2.5-coder:7b
aria-code --local
```

进入会话后，用你拉取的模型标签切换。下面三条命令选择同一个本地模型：

```text
/model qwen2.5-coder:7b
/model ollama/qwen2.5-coder:7b
/model ollama qwen2.5-coder:7b
```

`/doctor` 和 `aria health` 会指出默认模型没有可用凭据，并给出上面的本地路径。全新安装不会停在一条原始的 Google 凭据错误上。

本地模型下的核对方式完全相同：

- `/review` 让独立审查者审查未提交的改动，按优先级列出问题并标明文件和行号；`/verify` 先运行项目检查，再做这次审查（见[代码审查](docs/code-review.md)）。
- 如果某一轮用到了返回 provenance 信封的工具，回答末尾会附上简短的**可核对的来源**：数据来源、截至时间，以及信封是否标明已核实、可能过期、是否为市场报价。financial-service 的每个结果都带有该信封，Aria 自带的量化工具通过 MCP 提供时也会带上；内置量化工具如 `dcf_valuation` 会把结果标为 `source: aria-quant`，同样会列出来。这条说明跟随回答的语言，英文会话得到英文说明，也不会贴出原始 JSON。回答里没有对应记录的说法，仍会像以前一样标为未核实。

也可以在现有项目中执行单次任务：

```bash
aria-code -p "检查这个项目，修复失败的测试，运行测试并总结代码差异。"
```

Aria 会根据所配置的权限模式，在编辑文件或运行命令前请求批准。提交代码前请检查改动和测试结果。

在脚本或 CI 中，`--json` 输出一份 JSON 结果，`--format jsonl` 在运行过程中每一步输出一行 JSON 事件（`turn.started`、`tool.started`、`tool.completed`、`turn.completed`）。stdout 只有 JSON，失败时退出码为 1。无人审批时，用 `--allow-tools edit_file,run_command` 指定允许使用的工具。

```bash
aria-code -p "修复失败的测试并运行" --format jsonl --allow-tools edit_file,run_command > events.jsonl
```

## 模型与账户

| 使用方式 | 需要准备 |
| --- | --- |
| 本地 Ollama | 已安装并运行的 Ollama 模型；本地推理无需云端账户。 |
| 本地 LM Studio | 本机 loopback 上已启动的 LM Studio 服务；本地推理无需云端账户。 |
| 直接连接云端供应商 | 对应供应商的 API 凭证和网络连接。 |
| 直接连接 Google Cloud Vertex AI | `GOOGLE_CLOUD_PROJECT`，外加 `gcloud auth login` 登录（Aria 用该登录的令牌访问 Vertex AI 的 OpenAI 兼容端点），或安装 `aria-code[google]` 并配置应用默认凭证。`GOOGLE_CLOUD_LOCATION` 默认为 `global`。项目可用的模型都无需 API key：`/model google/gemini-3.8-flash`、Gemini 3 预览版（仅在 `global` 提供），以及 Gemma 等 Model Garden 托管模型（`/model google/<模型 ID>`，经 Vertex 的 OpenAI 兼容端点调用）。 |
| Aria 托管服务 | 可选：在 CLI 中使用 `/login` 登录。托管账户登录不会自动给本机授予 Vertex AI 凭证。本地 Ollama 与 LM Studio 不需要这条路径。 |

只安装所需功能的可选依赖；当前安装选项以 [pyproject.toml](pyproject.toml) 为准。本地推理可以离线运行，但实时行情、远程集成、登录和云端模型不能离线使用。

## 领域工作流（金融、文档、3PL）

这些能力仍在产品中，位置次于上面的编程循环。

**做金融分析、估值建模与办公文档导出。** 行情、技术指标、带 HTML 报告的回测、SEC 公告、确定性 **DCF / WACC / 可比公司估值 / 蒙特卡洛 VaR & CVaR**（支持可选 C++20 数值加速核），以及零依赖原生 `.xlsx`（含实时公式与 `Audit_Provenance` 审计页）、16:9 `.pptx`、`.docx` 和 SVG 图表导出。结果写明数据来源、区间和缺口。

**管物流运营。** 面向第三方物流：补货点、安全库存、ABC/XYZ 分类、呆滞库存、承运商评分和运费异常；在飞书里，每个货主每天一份简报，附带审批卡片。

**数字算给你看。** 补货点、安全库存、承运商排名和回测都来自公开公式和注明来源的数据，结果里写明公式和每一条假设；可安装的 [Aria skills](https://github.com/artheras/skills) 里的稳定币结算对账也是如此。数据撑不起结论时——需求历史不足 14 天、数据行没有标明货主——它会直接说明，而不是估一个数。[`operations` 评测套件](docs/verifiable-evals.md)专门检验这些陷阱。

**客户数据分开管。** 第三方物流（3PL）同时保管很多货主的库存。一个群绑定一个货主后，所有分析都只针对这个货主；物流工具本身会拒绝别家货主的数据和无法归属的文件。

**飞书里的审批。** `/补货` 会把补货清单变成一张采购单草稿审批卡片；审批人点「批准」之前什么都不会发生。草稿是交给你们自己采购系统的文件——Aria Code 不会自动下单。

新安装不带任何实时业务数据：物流工具读取你们导出的 CSV 或 JSON，行情来自公开数据源，聊天功能需要飞书应用或 Aria 中继。

## 继续了解

| 主题 | 文档 |
| --- | --- |
| 开发者短演示、样例回执与 CI 审查 | [开发者演示](docs/developer-demo.md) |
| 源码目录、部署文件和文档放置规则 | [仓库目录说明](docs/development/repository-layout.md) · [文档索引](docs/README.md) |
| 跨平台抗上下文腐化代理（`aria proxy`）与 MCP 交接（`aria mcp-serve`） | [上下文保鲜指南](docs/context-hygiene.md) |
| 自定义 `model_providers`（第三方、Ollama、自建 / Aria 模型）与 `/status` | [模型接入指南](docs/model-providers.md) |
| 代码化 3D 建模（`/skill 3d-modeling`：OpenSCAD/CadQuery、Blender `bpy`、Three.js HTML） | [3D 建模指南](docs/3d-modeling.md) |
| 插件与技能仓库规范（`aria-skills`、`aria-plugins`、独立 MCP 仓库） | [插件仓库规范](docs/plugin-repository-spec.md) |
| 架构与运行时 | [架构](docs/architecture.md) |
| 工具权限与数据边界 | [安全说明](docs/aria-code-safety.md) |
| Rust CLI 试验入口与分阶段迁移 | [Rust CLI 迁移说明](docs/migrations/rust-cli-migration.md) |
| 仓储智能体及只读数据契约 | [仓储 ERP 智能体](docs/warehouse-erp-agents.md) |
| 策略与回测流程 | [策略工作台](docs/strategy_workspace.md) |
| 更多示例 | [示例](examples/README.md) |
| 版本变化 | [更新日志](CHANGELOG.md) |

当前命令行参数请运行 `aria-code --help`；交互会话内可运行 `/help`。这比在 README 中复制一份容易过时的完整命令清单更可靠。

## 参与贡献与许可

欢迎参与贡献，见 [CONTRIBUTING.md](CONTRIBUTING.md)。Aria Code 以 [Apache License 2.0](LICENSE) 开源。

4.2.0 到 4.4.5 这些版本发布时使用的是 Business Source License 1.1，它们仍然按那份许可证的条款提供；4.1.2 及更早的版本是 MIT。已经授予出去的许可无法收回，所以每个版本都保留它发布时所用的许可证 —— 见 [NOTICE](NOTICE)。
