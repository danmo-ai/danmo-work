# Danmo Work

[English](README.md) | [中文](README.zh-CN.md)

[![Release](https://img.shields.io/github/v/release/danmo-ai/danmo-work?label=release)](https://github.com/danmo-ai/danmo-work/releases/latest)
[![License](https://img.shields.io/github/license/danmo-ai/danmo-work)](LICENSE)
[![Rust](https://img.shields.io/badge/runtime-Rust%201.100-orange)](https://www.rust-lang.org/)
[![Stars](https://img.shields.io/github/stars/danmo-ai/danmo-work?style=social)](https://github.com/danmo-ai/danmo-work)

**开源 AI 工作 Agent**——多 Agent 协作、跑长程任务的本地工作引擎，原生 Rust 桌面应用（**egui / eframe + wgpu**，不加载 Chromium）。写代码、做调研、出报告、做幻灯片、填表格、改真实 Office 文件、写小说，还能**给在这里开发的 Web 应用跑 UI 测试**——一条 Agent Loop 全包了。你可以全程看着它干，随时纠正，中断了也能接着跑。自托管，MIT 协议。

- **编排交给模型。** 没有工作流画布这回事。子专家（`delegate_agent`）、向你提问（`ask_user`）、MCP 连接器，本质上都是工具——调哪个、什么时候调，模型规划时自己说了算。
- **Event Journal 就是状态。** 每次 Run 都落在 SQLite（`agent.db`）的只追加日志里：模型历史与 UI 时间线是同一批事实的两个投影。崩溃恢复、检查点、压缩、续跑都是原生能力。
- **一套引擎，多个界面。** 原生桌面工作台 · 浏览器 / 桌面实时预览 · 飞书 / QQ / 微信 / 企微——工具永远跑在你自己的机器上。

[![产品截图轮播 — 原生工作台、Plan、Trajectory、Files、Office Surface、Diff、专家、技能、MCP、模型目录、IM、审批](docs/screenshots/carousel.gif)](docs/screenshots/carousel.html?lang=zh)

[交互轮播（带说明）](docs/screenshots/carousel.html?lang=zh) · [架构演示](docs/demo/product-tour.html?lang=zh) · [Office 协作演示](docs/demo/office-coedit-tour.html?lang=zh&tour=1)

> 代码、报告、幻灯片、表格、小说、Office 文件、演示、给你的应用做 UI 测试——一条链做完。

---

## 亮点

| | |
|--|--|
| **原生 Rust 工作台** | 三栏桌面壳（egui + `danmo-ui`）：会话 / 项目栏、流式 Agent 回合、右侧面板页签 **计划 / 文件 / 记忆 / 表格 / 变更 / 终端 / 轨迹 / 检查器 / 浏览器**。47 套内置主题（浅 / 深）、命令面板、图片附件、待发送队列（插队 / 排序 / 删除）、内联审批与 `ask_user` 停靠区、带快照与 hunk 接受 / 回滚的 AI 审查 |
| **多 Agent 团队** | **Team** 主专家按需委派内置专家——**Office、Implementer、Explorer、Researcher、Reviewer、Browser、Computer、UI Test、Data、GitHub、Danmo Make、Danmo Novel、Blender**——各自在独立 sub-turn 里干活，主链上下文保持精简、对 KV Cache 友好 |
| **计划 → 执行** | Plan 模式用 `create_plan` / `update_plan` 把方案写进右侧 Plan 面板；点 **执行** 送入 Composer 开工。日常清单仍用 `todowrite` |
| **文件面板 + 原生文档 Surface** | 项目文件树支持 Markdown、源码与纯文本的查看 / 编辑 / 保存；原生 **PDF**（搜索、选区、缩略图、大纲、旋转）、BetterOffice 驱动的 **Word / Sheet / Slides**（排版、公式重算、编辑、保存）、图片，以及内嵌 WebView 浏览器面板（元素批注 + **Agent 浏览器实时预览**） |
| **真正处理 Office** | 内置 **Office** 专家独占 `office_read` / `office_edit` / `office_create` / `office_render`，覆盖 `.docx` / `.xlsx` / `.pptx` / `.pdf` / `.csv`；批量原子编辑，回合前快照进入 **AI 审查**（看 diff、接受 hunk、回滚） |
| **给项目做 UI 测试** | 根据**你项目的代码变更**，**UI Test** 专家自动把 Markdown 用例写进该项目的 `ui-tests/`，再用 **browser use**（`browser_*`）与 **computer use**（`computer`）在 Linux **desktop** 沙箱执行，交回带证据的 PASS / FAIL——测的是你的项目，不是 Danmo Work 自身 |
| **随时向你请示** | `ask_user` 带选项、带表单；危险 Shell、桌面控制或外部 MCP 执行前走审批门禁——桌面与 IM 同一套流程 |
| **活着的计划** | `todowrite` 随进度更新状态，验证完才标完成，范围变了就重写计划 |
| **记忆、表与知识库** | `memory_*` 按 user / project / agent 三级作用域；无 schema 的 `table_*` 流水在 `store.db`；Markdown 知识库按章节全文检索 |
| **技能、插件与连接器** | 技能 / 插件市场（官方目录、Tech Leads Club、ClawHub）；内置 brainstorming、debugging、deep-research、TDD、git-workflow、writing-plans、requesting-code-review、skill-creator 等技能；磁盘 Ambient 技能；按 Agent 绑定的 MCP；Codex 风格插件 `hooks.json` |
| **实打实的沙箱** | OS 级隔离（Seatbelt / Landlock / bwrap / WSL2）或 Podman / Docker 容器；`cli` Alpine Shell 或 `desktop`（Xvfb + Chromium CDP + noVNC）配置；网络 deny / 全开 / 域名白名单；四种权限模式（`discuss` / `plan` / `interactive` / `auto`） |
| **长程会话** | `agent.db` 只追加 Event Journal；回合 / 会话压缩检查点；崩溃后 `recover_running`；时间线回放；会话可跨天、跨周 |
| **自动化与 IM** | cron 定时 + webhook 触发；飞书 / QQ / 微信 / 企微出站直连——进度卡片、提问、审批全在聊天里 |
| **模型、数据都是你的** | models.dev v2 目录与多账号连接实例；API Key / 环境变量 / 本地无认证 / OAuth（含 GitHub Copilot device flow）；逐模型稀疏覆盖。协议支持 OpenAI Chat Completions + Responses、Anthropic Messages、Gemini GenerateContent，并按厂商绑定 **协议方言**（DeepSeek、GLM（智谱）、通义、Kimi、Gemini、Grok、MiniMax、本地 Ollama……）。数据都在 `~/.danmo-work/` |

---

## 设计

整个系统就三条设计理念（架构见 [docs/core-design.md](docs/core-design.md)，后端见 [server-rust/README.md](server-rust/README.md)，原生 UI 壳见 [native/README.md](native/README.md)）：

1. **一切都是工具。** 文件、Shell、浏览器、桌面、记忆、业务表、知识库、Office 文档、子专家（`delegate_agent`），甚至你本人（`ask_user`），共享同一个接口。调谁、何时调，模型说了算。
2. **模型驱动一切。** 没有开发者预先写死的控制流：主专家自己规划、自己委派、自己来找你请示。写代码和跑长程任务，是同一条 Loop 的两种深度，压根不需要「模式切换」。
3. **日志即状态。** 内嵌的 `danmo-agent` 运行时把每个事实写进只追加 SQLite 日志（`agent.db`）。`ModelHistory` 与 UI `Timeline` 都是投影；检查点、压缩、恢复与续跑都基于持久化事实，而不是内存里的聊天记录。

```text
danmo-work native (egui + danmo-ui)
  │ REST / SSE (/api/v1)
  ▼
server-rust (axum) + 内嵌 danmo-agent
  ├─ models.dev v2 目录 / Provider 设置 / SecretStore
  ├─ WorkRunProviderFactory  ─► llm-client (Protocol + Dialect)
  ├─ EmbeddedAgent: Run / Agent Loop / Tool Registry / Journal / Recovery
  └─ 产品工具：文件 / shell / 浏览器 / 桌面 / office / 记忆 / 表 / MCP
```

相关仓库：[danmo-agent](https://github.com/danmo-ai/danmo-agent)（内嵌 Agent Loop + `llm-client`）、[danmo-ui](https://github.com/danmo-ai/danmo-ui)（设计系统与文档 Surface）、[danmo-hub](https://github.com/danmo-ai/danmo-hub)（远程配对）。

### 专家与团队

主专家撑起整个会话，子专家负责专项，随叫随到、上下文隔离（完整清单与用法见 [docs/experts.md](docs/experts.md)）：

| 专家 | 职责 |
|------|------|
| **Team**（主） | 默认可协作；适合跨文件、多步骤任务，可透传或自行拆任务 |
| **Office** | 通过 BetterOffice 工具处理真实 `.docx` / `.xlsx` / `.pptx` / `.pdf` / `.csv`：结构化读取、批量编辑、工作簿 / CSV 创建、按页渲染 |
| **Implementer** | 按规格改代码（绑定 TDD / debugging 技能）；同文件有序改动用 `edit_batch` |
| **Explorer** | 只读摸清代码库 |
| **Researcher** | 深度检索与研究 |
| **Reviewer** | 代码与产物审查 |
| **Browser** | 粘性多步浏览器 Tab（`browser_*`，经 CDP） |
| **Computer** | 桌面 GUI 控制——找窗口、点击、键入、截屏（每次审批） |
| **UI Test** | 代码变更 → 自动写进**你的**项目的 Markdown 用例 → 用 `browser_*` + `computer` 在 Linux desktop 沙箱自动执行 |
| **Data** | CSV / JSON 分析与报表 |
| **GitHub** | Issue / PR / Actions / Release（绑定 MCP → `gh` → `git` 降级路径） |
| **Danmo Make** | 本机图片 / 视频 / 音频生成（需另装 Danmo Make，经 MCP） |
| **Danmo Novel** | 长篇小说（需另装 Danmo Novel）：立项 → 规划 → 细纲 → 写单元 → 定稿（candidate-accept） |
| **Blender** | Blender MCP 桥接、`bpy` 场景控制、无头渲染、分镜白模预演 |
| **CodeGraph**（市场） | 代码智能：定义、引用、影响面 |

Composer 里 `@` 一下，或者干脆说一句「让 Office 专家改这份文档」，主专家就知道该委派了。勾选专家 chip 走 **透传（relay）**——主专家原文转发你的目标；不勾 chip，则由 Team 自己协调拆任务。主专家只看子专家交回来的报告，主链上下文保持精简。想在 **专家团** 里自建子专家也行，技能、工具、知识库、连接器随你绑。

专家之外，同一个库里还装着**技能**（工作流：brainstorming、debugging、deep-research、git-workflow、mcp-connectors、requesting-code-review、skill-creator、skill-installer、test-driven-development、writing-plans，以及插件自带技能）和**连接器**（MCP 集成）。可以从市场装（官方目录 / Tech Leads Club / ClawHub），可以按 Agent 绑，也可以把技能丢进 `~/.danmo-work/skills/`、`~/.agents/skills/` 或项目技能目录。内置子专家以插件形式落在 `~/.danmo-work/plugins/`，可带 Codex 风格 `hooks.json` 做回合上下文注入。

### Plan 模式

在 Composer 打开 **Plan**：本回合只读（外加 `create_plan` / `update_plan`）。模型把 Markdown + todos 写进右侧 **Plan** 面板；点 **执行** 退出计划模式并预填 Composer，按谈妥的方案开工——不是聊完就散的一坨文字。

### 原生工作台

- **左栏** — 项目与会话（列表 / 看板两种视图）、状态点、搜索、折叠、右键操作；**新会话** 是可选的草稿 Composer，带专家 / 模型选择。
- **中栏** — 流式用户 / 助手 / 思考 / 工具卡片、内联 Diff 与文件变更组、嵌套子专家回合、待发送队列（插队 / 调序 / 删除）、Composer 上方状态胶囊（Agent 运行中 · 浏览器活动中 · Computer 活动中 · 当前计划步骤）、模型与 reasoning effort 选择、技能 / 专家选择器、斜杠命令、附件。
- **右侧面板** — 可拖拽图标页签：**计划**、**文件**、**记忆**、**表格**、**变更**（git 状态 + 统一 / 分栏 Diff）、**终端**（PTY + 查找）、**轨迹**（可筛选的逐回合事件日志）、**检查器**（用量、文件变更、AI 审查、待发送队列、审批）、**浏览器**。
- **体验细节** — 47 套内置主题（浅 / 深，JSON token 体系）、减少动效、键盘导航与可访问名称、平台化快捷键、破坏性操作确认、中英双语。

### 文件面板与文档 Surface

点右侧 **文件** 页签即可浏览项目树并预览，不用离开会话：

- **Markdown** — 阅读视图 / 源码 / 编辑保存、目录、搜索、选区复制、Mermaid 图（flowchart、sequence、class、state、ER、pie、gantt、mindmap、timeline、journey、quadrant、gitGraph、sankey、block、requirement、xychart、kanban、packet、architecture）、数学公式、安全 HTML、远程图片加载与重试。
- **代码 / 文本 / CSV** — 虚拟化 `CodeView`，tree-sitter 语法着色、查找替换（区分大小写 / 全词）、跳转到行、括号匹配、行编辑快捷键、撤销 / 重做、编辑保存。
- **PDF** — 纯 Rust 渲染（hayro），连续滚动、缩放、页面旋转、缩略图 + 大纲、文本搜索、几何选区与复制、可点击链接。
- **Word / Sheet / Slides** — BetterOffice 分页排版、公式重算与丰富的原生编辑（样式、表格、批注修订、页眉页脚、条件格式、格式刷、幻灯片形状 / 表格 / 备注 / 批注、搜索替换），支持只读开关与保存。
- **图片** — 缩放 / 平移 / 适应窗口。
- **浏览器** — 「我的浏览」内嵌 wry WebView，地址栏、缩放、页内查找、打印与**元素批注**（把精确 HTML/CSS 上下文发回 Composer）；「Agent 浏览器」实时展示 Agent 的 CDP 画面流，支持重连与末帧保留。
- **Office 协作回路** — Office 专家通过 BetterOffice 工具改真实文件；回合前自动记快照，**变更 / 检查器 → AI 审查** 展示 Diff，可按 hunk 接受或回滚到快照。文档 Surface 自身通过 BetterOffice 编辑会话修改，何时写回由宿主决定。

### 给在这里开发的应用做 UI 测试

Danmo Work 既是车间，也是**按代码变更驱动**的 UI 测试跑手：

1. **先在项目里做出 UI** — 页面 / SPA 照常交付（Implementer / Team）
2. **按变更测** — 例如说「根据这次改动写 UI 测试并跑一遍」，或 `@` **UI Test**
3. **从 diff 自动写用例** — 专家读 git / 工作区变更，映射 UI 影响面，把 Markdown 写进 / 更新到项目的 `ui-tests/specs/`
4. **browser + computer 自动执行** — 优先 `browser_*`（无障碍 ref）；布局 / canvas 用 `computer`（`runtime.sandbox.profile=desktop`）
5. **证据交回** — `ui-tests/runs/<stamp>/report.md`，按场景 PASS / FAIL（可附截图）

应用入口走 `/api/v1/proxy/…`，静态页走 `/api/v1/projects/<id>/raw/…`。测的是用 Danmo Work 开发的应用，不是给 Danmo Work 本仓库做 CI。不是 Playwright 脚手架；只做 Web。详见 [docs/experts.md](docs/experts.md)、[docs/agent-desktop-sandbox.md](docs/agent-desktop-sandbox.md)。

### 安全

- **软门禁** — 四种权限模式（`discuss` / `plan` / `interactive` / `auto`），危险命令、桌面控制与外部 MCP 先问再跑；桌面停靠区与 IM 同一套审批
- **硬沙箱** — OS 级隔离或 Podman / Docker 容器（`cli` / `desktop` 配置）；网络 `deny`、全开或经环回代理的域名白名单；四种沙箱模式（`read-only` / `workspace-write` / `danger-full-access`）
- `auto_approve` 绝不会静默放行危险命令或非沙箱执行
- 密钥保存在后端 SecretStore；模型目录接口只返回环境变量名与是否存在，不返回值

### 通道、远程与自动化

- **IM 同一条 Loop** — 飞书、QQ、微信、企微都是出站直连你自己的账号，不用折腾公网回调；进度卡片、提问、审批全在聊天里呈现，工具照旧跑在本机。
- **Remote Hub** — 配合 [danmo-hub](https://github.com/danmo-ai/danmo-hub) 配对，让远端客户端穿透 NAT 驱动这台电脑。
- **iOS** — 原生 iPhone 客户端在 [`ios/`](ios/README.md)，通过 Hub 连接这台电脑，任务仍在本机执行。
- **自动化** — cron 定时、webhook 触发，人不在也能让会话自己跑起来。

---

## 安装

| 平台 | 方式 |
|------|------|
| **macOS**（Apple Silicon） | Homebrew 或 `.dmg` |
| **Windows** | 安装包 `.exe` |
| **Linux**（x86_64） | AppImage / `.deb` |

安装包见 [GitHub Releases](https://github.com/danmo-ai/danmo-work/releases/latest)。

### macOS

```bash
brew tap danmo-ai/tap
brew install --cask danmo-work
# 升级：brew update && brew upgrade --cask danmo-work
```

或者 `brew tap danmo-ai/danmo-work https://github.com/danmo-ai/danmo-work.git`，也可以直接从 Releases 下载 `Danmo.Work_*_arm64.dmg`。目前还没过 Apple 公证，首次打开请右键 → **打开**。

### Windows / Linux

- **Windows：** `Danmo.Work_*_x64-setup.exe` — Authenticode 签名启用前，SmartScreen 可能拦一下 → **更多信息 → 仍要运行**。
- **Linux：** `chmod +x Danmo.Work_*_amd64.AppImage && ./…`，或 `sudo apt install ./Danmo.Work_*_amd64.deb`（需要 WebKitGTK）。

### 首次使用

打开应用，在 **设置 → 提供商** 里添加提供商与 LLM API Key（或编辑 `~/.danmo-work/config.yaml`），再启用模型。项目、会话、记忆与缓存都在 `~/.danmo-work/`：

```text
~/.danmo-work/
  config.yaml
  work.db              # 密钥与 Provider 设置
  store.db             # Agent 业务表（无 schema 行数据）
  plugins/             # 内置 + 已安装插件 / 专家
  skills/              # 可选的环境自定义技能
  data/                # WORK_DATA_DIR
    agent.db           # Run、只追加 Event Journal、检查点、恢复
    product.db         # 会话 / 回合、记忆、知识库元数据、自动化、通道
    knowledge/         # Markdown 知识库源文件
    skills/            # 技能库（市场安装与新建技能）
    projects/…
```

旧版工作区（`work.db` / `history.db`）可用 `WORK_RUN_STARTUP_MIGRATION=1` 做一次性迁移；旧 LLM Key 与 provider 别名不会导入。

### 从源码运行

原生 Rust UI 需要同级 [`danmo-ui`](https://github.com/danmo-ai/danmo-ui) 与 [`danmo-agent`](https://github.com/danmo-ai/danmo-agent) 仓库；后端为 `server-rust`（内嵌 `danmo-agent`），产品前端为 `native/` 的 native Rust UI：

```bash
make dev        # Rust 后端 :7801 + native Rust UI
make dev-server # 仅启动 Rust 后端 (:7801)
```

---

## 开发

**依赖：** Rust 1.100.1（由 `server-rust/rust-toolchain.toml` 与 `native/rust-toolchain.toml` 固定），以及同级 [`danmo-ui`](https://github.com/danmo-ai/danmo-ui) 与 [`danmo-agent`](https://github.com/danmo-ai/danmo-agent) 仓库。Node.js 20 仅用于发布时的更新包签名。

```bash
make dev              # Rust 后端 :7801 + native Rust UI
make dev-server       # 仅启动 Rust 后端 (:7801)
make stop             # 停掉所有 DQ_DEV 进程
make test             # server-rust + native 测试
make check            # fmt + clippy + test
mkdir -p ~/.danmo-work && cp config.example.yaml ~/.danmo-work/config.yaml
```

构建、打包、测试、环境变量与 CI 见 [`AGENTS.md`](AGENTS.md)，架构见 [`docs/core-design.md`](docs/core-design.md)，截图重生成见 [`docs/screenshots/README.md`](docs/screenshots/README.md)。

---

## 文档

| 文档 | 说明 |
|------|------|
| [docs/core-design.md](docs/core-design.md) | Agent 架构、工具系统、通道、工作区概念 |
| [docs/experts.md](docs/experts.md) | 专家使用说明、内置清单、委派、UI Test |
| [docs/agent-desktop-sandbox.md](docs/agent-desktop-sandbox.md) | Desktop 沙箱配置（Chromium CDP + computer + noVNC） |
| [docs/native-browser-preview.md](docs/native-browser-preview.md) | Native 浏览器 / 桌面预览设计 |
| [docs/native-ui-actions.md](docs/native-ui-actions.md) | Native UI 动作 / 按钮规范 |
| [docs/ui-layer-boundaries.md](docs/ui-layer-boundaries.md) | `danmo-ui` 与 Work 原生壳的分层 |
| [docs/desktop-signing.md](docs/desktop-signing.md) | 桌面签名、公证与更新包 |
| [docs/media-protocol-design.md](docs/media-protocol-design.md) | danmo-agent 媒体客户端设计（Work 对接已撤销） |
| [docs/remote/README.md](docs/remote/README.md) | Remote Hub 配对与隧道协议 |
| [docs/screenshots/README.md](docs/screenshots/README.md) | 产品截图轮播（README 头图）与重生成 |
| [docs/demo/README.md](docs/demo/README.md) | 架构演示 HTML / GIF / MP4 |
| [AGENTS.md](AGENTS.md) | 贡献者速查 |
| [config.example.yaml](config.example.yaml) | 配置参考 |

## 许可证

[MIT](LICENSE)
