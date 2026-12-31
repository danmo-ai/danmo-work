# 专家使用说明 / Expert usage

Danmo Work 用**主专家（lead / primary）**跑会话，用**子专家（subagent）**做专项工作。子专家**不会**常驻主链：主专家通过 Core 工具 `delegate_agent` 按需委派，专家上下文单独开，主链前缀更稳，也更利于 KV Cache。

更多架构说明见 [core-design.md](./core-design.md)。

---

## 1. 主专家 vs 子专家

| 类型 | `mode` | 典型用途 |
|------|--------|----------|
| 主专家 | `primary` | Composer 里选择的会话主角：内置 `team`（可协作）；自定义 primary 专家会一并出现在选择器中 |
| 子专家 | `subagent` | 被 `delegate_agent` 召唤：文档、代码实现、GitHub、调研等 |

只有主专家打开 **`canDelegate`（启用专家协作）** 时，运行时才会挂载 `delegate_agent`，并在 system prompt 注入 `<available_agents>`。内置 **Team** 默认开启；可在 **Teams → 专家** 中开关。Composer 的 **Plan 模式**开关会进一步把当前回合限制为只读工具（另含全局 `create_plan` / `update_plan`），并注入计划模式提示词；模型用这些工具把**实现计划**写入右侧 Plan 面板，用户可点 **执行** 发送到 Composer。日常编码进度仍用专家绑定的 `todowrite`（计划模式不可用）。

---

## 2. 如何在 Composer 召唤专家

召唤的本质：在用户消息前注入委派提示词，引导主专家调用：

```text
delegate_agent(agent_id="<id>", goal="...")
```

### 前置条件

1. 会话主专家已启用专家协作（推荐选 **Team**）。
2. 目标专家是 `subagent`（Teams 库中的协作专家）。

### 入口

| 入口 | 行为 |
|------|------|
| 工具栏**专家**图标（人物） | 打开可搜索的多选列表；选中后出现「专家」chip |
| 输入 `@` | 统一浮层：上区**技能**、下区**专家**；选中后去掉 `@query`，加入 chip |
| 发送 | 前缀顺序：**专家委派提示 → 技能提示 → 用户正文** |

**专家 chip = 明确委派（透传模式）**：选中专家 chip 后发送，Composer 会注入 **relay** 前缀，要求 Team 将 `delegate_agent.goal` **原文转述**用户任务正文，禁止 Team 扩写、拆步或改写意图。

若希望 Team **自行协调拆任务**（例如只说「帮我写小说」、不选专家 chip），则不要勾选专家 chip，让 Team 按 `<delegation-policy>` 正常分工。

无协作权限时，专家按钮会提示切换到 Team，或在 Teams 为主专家开启协作；此时不会注入无效的 `delegate_agent` 前缀。

### 与技能 `@` 的区别

- **技能**：前缀要求 `read_skill`，主专家自己按技能 SOP 执行。
- **专家**：前缀要求 `delegate_agent`，把专项工作交给子专家独立上下文。

也可不点 UI：直接在对话里写「请委派 document 专家写报告」——有协作能力的主专家同样会调 `delegate_agent`。

---

## 3. 内置专家清单

### 主专家（home embed）

| id | 名称 | 说明 |
|----|------|------|
| `team` | Team | 默认可协作；适合跨文件、多步骤任务 |

`team` 在 `server-rust/resources/home` 随内置资源同步。共享技能（brainstorming、debugging、deep-research、git-workflow、mcp-connectors、requesting-code-review、skill-creator、skill-installer、test-driven-development、writing-plans）也留在 home，供多个专家按 id 绑定。

### 子专家（全部为内置插件）

同步到 `~/.danmo-work/plugins/<name>/`，不可卸载。

| 分组 | id | 名称 | 同包资源 |
|------|-----|------|----------|
| 编码 | `implementer` | Implementer | 专家（技能用 home：TDD / debugging） |
| 编码 | `explorer` | Explorer | 专家 |
| 编码 | `reviewer` | Reviewer | 专家 |
| 编码 | `security-reviewer` | Security Reviewer | 专家 + skill；项目只读安全代码审查 |
| 编码 | `danmo-sec` | Danmo Sec | 专家 + skill + bound MCP；企业 AppSec 控制面 Native 入口 |
| 编码 | `github` | GitHub | 专家 + skill + bound MCP |
| 调研/自动化 | `researcher` | Researcher | 专家（技能用 home：deep-research） |
| 调研/自动化 | `browser` | Browser | 专家 + skill + `browser_*` |
| 调研/自动化 | `computer` | Computer | 专家 + `computer-use` + `computer` |
| 调研/自动化 | `ui-test` | UI Test | 用户项目：代码变更 → 自动写 Markdown 用例 → `browser_*`/`computer` 执行 + `kb-ui-test` |
| 办公 | `office` | Office | Rust 内置专家（非插件）：`office_read` / `office_edit` / `office_create` / `office_render`，经 BetterOffice 处理真实 `.docx` / `.xlsx` / `.pptx` / `.pdf` / `.csv` |
| 数据 | `data` | Data | 专家 |
| 创作 | `danmo-novel` | Danmo Novel | 专家 + skill + bound MCP（生成在 danmo-novel 内，candidate-accept） |
| 创作 | `danmo-make` | Danmo Make | 专家 + skill + bound MCP |
| 创作 | `blender` | Blender | 专家 + 2 个 skill（`blender` 工具机制 / `white-model-previz` 预演 SOP）+ bound MCP（`uvx mcp-for-blender`，仅绑定） |

旧的 `document` / `operator` / `novel` / `artcraft` 内置插件已退役；真实 Office 文件交给 `office` 专家，普通 `.md` / 文本报告用文件工具直接编辑。

市场安装的专家（如 **CodeGraph**）同样会出现在可召唤列表中。

---

## 4. Danmo Novel 专家（简介）

`danmo-novel` 是绑定 **Danmo Novel MCP** 的创作专家（与 `danmo-make` 同型：专家 + 单 skill + bound MCP，无 KB、无本地文件/门闸工具）：

1. 主专家选 **Team**（或开启协作）。
2. 确保 Danmo Novel 在跑（默认 `http://127.0.0.1:7804`；连接 URL 由 `~/.danmo-novel/api.port` 解析）。Composer `@` / 专家图标选中「Danmo Novel」，描述本单元目标后发送。
3. 专家经 `mcp_danmo_novel_*` 工具走五阶段：**立项**（`create_book` → `start_run kind=plan mode=init`）→ **规划**（`start_run kind=plan mode=volume` → 人批准 → `accept_candidate` / `accept_volume`）→ **一批细纲**（`start_run kind=outline`）→ **写单元**（`start_run kind=write`）→ **定稿**（`start_run kind=review` → 人勾选 findings → `accept_candidate`）。
4. **生成全部在 danmo-novel 内**（其管线禁止 LLM 工具）；canon/正文只由 `accept_candidate` 在人确认后写回，单元状态 `proposed → accepted → drafted → reviewed`。书落在 `novel/<book-id>/`（与 Danmo Novel 磁盘契约兼容）。写与定稿建议分 turn，便于写作用更好模型。

详细 SOP 见插件技能 `danmo-novel/SKILL.md`（应用内 `read_skill`）。

---

## 4a. Security Reviewer 专家（简介）

`security-reviewer` 是**项目只读**的静态应用安全代码审查专家，与通用 `reviewer` 分工：

| 需求 | 专家 |
|------|------|
| 正确性、可维护性、性能和基础安全检查 | `reviewer` |
| 认证授权、租户隔离、注入、文件/网络边界、敏感数据、安全业务逻辑 | `security-reviewer` |
| 动态扫描、真实漏洞利用、渗透测试 | 不在此专家范围内 |

典型用法：主专家选 **Team**，说「让 Security Reviewer 审查这次改动的安全问题」，或在 `@` 中选中 **Security Reviewer**。

- 专家只有 `read_file` / `grep` / `glob` 项目读取工具，不修改代码、不执行 Shell/扫描器/PoC，也不访问网络。
- 变更审查由 Team 用只读 Git 准备 base/head、变更文件列表和适度大小的 diff，通过 `delegate_agent.context` 提供；显式召唤时 `goal` 仍保持用户任务原文。
- 专家读取完整变更文件，并跨文件追踪 Source → 传播/转换 → Sink 或权限决策，确认现有框架防护、可达路径和利用前提。
- 报告固定为 SUMMARY / SCOPE / FINDINGS / OPEN_QUESTIONS / LIMITATIONS / BLOCKERS；Finding 必须有 `path:line`、严重度、置信度、影响、修复和回归测试建议。
- 未发现时只表示「本次范围内无可确认问题」，不代表代码整体安全；修复由 Team 另行委派 `implementer`。

## 4b. UI Test 专家（简介）

**产品能力：按你项目的代码变更自动写 UI 用例，再用 browser use / computer use 自动跑**（不是给 Danmo Work 本仓库做回归）。

| 需求 | 专家 |
|------|------|
| diff/PR → 自动写本项目 UI 用例并执行 + 报告 | **`ui-test`** |
| 一次性网页操作（无套件） | `browser` |
| 任意桌面 GUI（非 Web 测试交付） | `computer` |
| 代码单测 / 集成测 | `implementer` + TDD |

典型路径：Team / Implementer 改完 UI → 说「根据这次改动写 UI 测试并跑」→ **UI Test** 读 diff、写 `ui-tests/specs/`、用 `browser_*` / `computer` 执行。

用法：

1. 打开**你的项目**会话；主专家选 **Team**；说「根据这次改动写/跑 UI 测试」，或 `@` **UI Test**。
2. 专家 `read_skill(ui-test)` → `from-changes`：只读 git/`git diff`（或目标里给的路径）→ 映射 UI 影响面 → 把用例写进/更新到**该项目**的 `ui-tests/specs/*.md`。
3. `Target` 指向你的应用：本机服务走 `/api/v1/proxy/http/<host>-<port>/…`，项目内静态页走 `/api/v1/projects/<id>/raw/…`（禁止 `file://`）。
4. **执行**：默认 **browser use**（`browser_*`：navigate → snapshot refs → act → verify）；布局 / canvas / headed 或 `browser_*` 不可用时升到 **computer use**（`computer`）。
5. 断言必须可核对（文案、URL、禁止态）；截图作证据，不能单靠「看起来没问题」。
6. 写入项目内 `ui-tests/runs/<YYYYMMDD-HHMMSS>/report.md`，按专家输出格式交 SUMMARY / CHANGES / RESULTS / ARTIFACTS。

沙箱：容器后端设 `runtime.sandbox.profile=desktop`（Xvfb + Chromium CDP + noVNC），见 [agent-desktop-sandbox.md](./agent-desktop-sandbox.md)。禁止脚手架 Playwright / Cypress；`exec_shell` 不用于点 UI。

---

## 4c. Blender 专家（简介）

`blender` 是本地 Blender 专家：**工具机制**与**预演领域 SOP** 分成两个技能，放在同一个插件里。

| 技能 | 负责 |
|------|------|
| `blender` | 装 uv/addon、连接 MCP、`bpy` 场景操控、headless 渲染、5.x API 陷阱、排障 |
| `white-model-previz` | 分镜归一、参考边界、几何校验、逐镜导出、交付口径（厂商中立） |

### 一次性安装

1. 装 `uv`（`brew install uv` / 官方 installer / `winget install astral-sh.uv`），确认 `uvx --version`。
2. `uvx mcp-for-blender install-addon`。
3. Blender → `Edit → Preferences → Add-ons` → 启用 `Interface: MCP for Blender` → 视口 `N` 面板 → **Start MCP Server**。
4. 重启应用，让插件 MCP（`uvx mcp-for-blender`，`127.0.0.1:9876`）重新 spawn。

> 官方 Blender Lab addon 与社区 addon 默认都用 **9876**，同一时刻只允许一个。切换方法见插件技能 `blender/references/setup.md`。

### 委派路径

Team（主链）**不要直接操作 Blender**。说「让 blender 专家……」「做白模预演」「把这份分镜转成白模视频」时，Team 走 `delegate_agent` 到 `blender` 专家：

1. 专家先 `read_skill(blender)`，预演目标再 `read_skill(white-model-previz)`。
2. `get_addon_status` / `get_scene_info` 探测；不通就按 `setup.md` 处理，不猜。
3. `execute_blender_code` 只做搭建与短预览；长渲染走 `exec_shell` 的 `blender --background`。

### 通用分镜输入

`white-model-previz` 不假设任何特定制作系统。接受自由文本、CSV/TSV、Markdown 表格、半结构化 JSON 或已是合约的 JSON：

```bash
python3 ~/.danmo-work/plugins/blender/skills/white-model-previz/scripts/previz.py \
  ingest storyboard.md -o build/storyboard.json      # 推导字段 + assumptions
python3 .../previz.py normalize build/storyboard.json -o build/previz_manifest.json
python3 .../previz.py verify build/previz_manifest.json exports --master exports/master.mp4
```

`ingest` 的每个推导都写进 `inferred` / `assumptions[]` 并生成 `ingest_review.md`；专家必须先把这些假设回述给用户再建模。`--strict` 可禁止任何推导。

---

## 4d. Danmo Sec 专家（Native 控制面入口）

`danmo-sec` 把独立 Danmo Sec 控制面接入 Danmo Work Native，不复制其业务：

- 轻量、一次性本地代码安全审查仍用 `security-reviewer`；需要组织级持久 Scan、Finding 台账、审计或 SARIF 时用 `danmo-sec`。
- 插件绑定 stdio MCP `danmo-sec-mcp`，默认连接 `http://127.0.0.1:7901`。需要先把 Danmo Sec 构建产物放到 PATH，并启动其 PostgreSQL + Server。
- 支持 `project_list/create`、`engagement_create`、`scan_list/start/get/cancel`、`finding_list`、`audit_list`、`sarif_get`，完整工具名为 `mcp_danmo_sec_<action>`。
- M0 只做被动只读审查；Connector、认证、脏 Git 工作区和 Engagement 过期都应作为真实 BLOCKER，不得用 Shell/HTTP 绕过。
- 专家不修改代码；报告 Finding 后由 Team 另行委派 `implementer` 修复，再按需复测。

OIDC Token 通过 Danmo Sec MCP 进程的 `SEC_ACCESS_TOKEN` 环境变量提供；本机开发身份沿用 `SEC_ORGANIZATION_ID` / `SEC_SUBJECT` / `SEC_ROLES`。内置插件不保存 Token。

## 5. 市场、内置插件与自定义专家

- **内置插件（Builtin plugins）**：所有内置**子专家**均以 Agent Plugins 布局落在 `~/.danmo-work/plugins/<name>/`。能力包可同带 `skills/`、`mcp.json`、knowledge；薄专家只带 `ai.danmo.work/experts/`，共享技能仍从 home 解析。
- **孤儿技能**：跨专家复用的 SOP（TDD、debugging、document-writing…）仍走原 home / catalog 模式，不强制塞进某个专家插件。
- **市场（Market）**：安装 `kind: plugin` 或 `skill`。连接器随插件的 `mcp.json` 安装。历史上的 `kind: expert` / `bundle` / `connector` 已由插件取代。**ArtCraft** 是市场插件（专家 + 技能 + 绑定 MCP）：安装时按操作系统下载 WordCraft / GridCraft / DeckCraft / PdfCraft 的无头 CLI 到 `$WORK_HOME/bin`，不使用桌面 `.app`。
- **自定义**：在 Teams 新建子专家，绑定技能、工具、知识库与 MCP；主专家开启协作后即可被 `@` / 图标召唤。
- **Ambient**：子专家不继承全量 Ambient（磁盘技能 / ambient MCP）；需要的连接器应写在专家的 `mcpServers` 绑定里（如 GitHub、Danmo Make）。

---

## 6. 界面与工具展示

会话时间线里，`delegate_agent` 工具卡片会显示为「召唤专家 / Summon expert」。完成与否以工具结果与子专家产出文件为准，而不是主专家的口头声明。
