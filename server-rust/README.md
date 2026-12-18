# danmo-work Rust REST

`server-rust` 是 danmo-work 的 Rust 产品后端，目标是在完成 Go/Rust 差分后全量替代 Go REST，就像 Native 替换旧 Web 产品 UI。

```text
danmo-work Native
  → danmo-work Rust REST
  → danmo-agent / agentd
  → llm-client
  → Provider
```

## 当前状态

已提供：

- `GET /api/v1/health`
- `GET /api/v1/agent/catalog/providers`
- `GET /api/v1/agent/providers/:provider/models`
- `POST /api/v1/agent/providers/fetch-models`
- `POST /api/v1/agent/providers/:provider/fetch-models`
- `POST /api/v1/agent/resolve`
- `POST /api/v1/agent/prepare`
- `POST /api/v1/agent/chat`
- `POST /api/v1/agent/chat/stream`（SSE，保留 effective/event/error/done）
- `POST /api/v1/agent/cancel`
- `GET /api/v1/agent/settings?scope=...`
- `PUT /api/v1/agent/settings/providers/:provider`
- `POST /api/v1/agent/settings/providers/:provider/models/:model/enable`
- `POST /api/v1/agent/settings/providers/:provider/models/:model/disable?scope=...`
- `POST /api/v1/agent/runs`（配置 EmbeddedAgent 后可用）
- `GET /api/v1/agent/runs/:run_id`
- `GET /api/v1/agent/runs/:run_id/result`
- Journal 订阅与 Outbox ack 仅作为内嵌 Host 内部接口，不暴露旧 Run events REST
- `GET|PUT /api/v1/agent/runs/:run_id/checkpoint`
- `POST /api/v1/agent/runs/:run_id/cancel`
- `POST /api/v1/agent/runs/:run_id/resume`
- `POST /api/v1/sessions`
- `GET /api/v1/sessions`
- `GET /api/v1/sessions/activity`
- `GET /api/v1/sessions/:id/usage`
- `GET /api/v1/sessions/:id/file-changes?turnId=...&afterSeq=...`
- `GET /api/v1/projects/:id/usage`
- `GET /api/v1/usage/summary|series|models|agents`
- `GET|PATCH|DELETE /api/v1/sessions/:id`
- `POST|GET /api/v1/projects`
- `GET /api/v1/agents`
- `GET /api/v1/agents/:id`
- `GET|PATCH|DELETE /api/v1/projects/:id`
- `GET /api/v1/projects/:id/sessions`
- `GET /api/v1/projects/:id/files?path=...`
- `GET|PUT /api/v1/projects/:id/files/content`
- `POST /api/v1/projects/:id/files/upload`（50 MiB）
- `GET /api/v1/projects/:id/raw/*filepath`
- `GET /api/v1/projects/:id/git-changes`
- `GET /api/v1/projects/:id/git-diff`
- `GET /api/v1/projects/:id/git-branches`
- `POST /api/v1/projects/:id/git-checkout`
- `GET /api/v1/projects/:id/git-remotes`
- `POST /api/v1/projects/:id/git-remote/add`
- `POST /api/v1/projects/:id/git-stage`
- `POST /api/v1/projects/:id/git-commit`
- `GET /api/v1/projects/:id/git-log`
- `POST /api/v1/sessions/:id/turns`
- `GET /api/v1/sessions/:id/turns`
- `DELETE /api/v1/sessions/:id/turns/:turnId`
- `POST /api/v1/sessions/:id/turns/:turnId/resume`
- `GET /api/v2/sessions/:id/timeline?after=...&before=...&limit=...`
- `GET /api/v2/sessions/:id/timeline/stream?after=...`（SSE backfill + live，支持 Last-Event-ID）
- `GET|POST /api/v1/sessions/:id/pending`
- `PATCH|DELETE /api/v1/sessions/:id/pending/:messageId`
- `POST /api/v1/sessions/:id/pending/clear`
- `PUT /api/v1/sessions/:id/pending/order`
- `POST /api/v1/sessions/:id/pending/:messageId/steer`
- `GET|DELETE /api/v1/memories`
- `GET /api/v1/tables`
- `GET /api/v1/tables/:table/rows`
- `GET /api/v1/tables/:table/rows/:key`
- `POST /api/v1/approvals/:id/decide`
- `POST /api/v1/asks/:id/resolve`
- `PUT /api/v1/tables/:table/rows/:key`
- `DELETE /api/v1/tables/:table/rows/:key`

已完成真实闭环：`HTTP → Rust REST → gRPC agentd → mock DeepSeek`，验证 health、Chat、reasoning、Usage、effective effort、Settings 读写、模型启用/禁用、SSE 和 Cancel。默认部署不再依赖 agentd：Catalog/Settings REST 直接调用本地 agent-catalog/agent-settings，FileSettings 与 CatalogRunProviderFactory 共享同一 Catalog/Settings 实例；显式 WORK_AGENTD_ADDR 才启用过渡远程代理，纯本地模式的通用 Chat 代理路由返回 501。Run API 通过 Rust 函数调用内嵌 `danmo_agent::EmbeddedAgent`，REST 不驱动 Step、不读取 agent.db。默认 main 会装配 Catalog、FileSettings、WorkSkillProvider、WorkSecretResolver 和 agent.db，启动时将现有 work.db `llm_configs` 全量同步到默认 scope 的 agent-settings（使直连 Rust 后端的既有配置模型无需先迁移即可使用），支持 `WORK_REST_LISTEN`/`WORK_ADDR` 与 `WORK_CONFIG` 环境变量，并在监听前执行 recover_running；Automations/Knowledge 均使用配置的 product.db 路径与产品库同级 knowledge 根目录，迁移恢复的待审批项会过期并同步投影 permission.decided；未显式配置内嵌 Agent 的测试 AppState 才返回 501。Settings 的 secret_ref 使用 `llm_config:<id>`，由 WorkSecretResolver 只读解析现有 work.db 的 llm_configs.api_key。ProductSession/ProductTurn 写入独立 product.db；UI 历史直接读取 agent.db/event_journal，不再保存 product_stream_events/event_inbox。新 Run 与 Resume 都从 Journal 和 Checkpoint 重建模型历史，SubmitRun 不接受宿主 history 回退。图片附件支持 data URL、base64 规范化、png/jpeg/webp/gif 和 10MiB 解码上限，并随历史及 Resume 保留。自动标题使用独立一次性 Chat 和 10s 超时，不创建 Agent Run；skipAutoTitle 可禁用。Plan Mode 会注入 Go plan prompt，并按 ToolKind/access/trust 能力模型过滤而非工具 ID 白名单；Read/Plan/Interaction/Delegate/Utility 默认允许，Write/Execute/External/Unknown 默认拒绝，执行前还有第二道 PolicyGate，ProductTurn 和 Resume 继承。create_plan/update_plan 已注册为本地工具，plan/todos 通过 ProductStreamEvent 的 tool.pending.input 和 tool.completed.output 提供给 Plan 面板，不另建 Plan 权威存储。Turn cancel 立即更新产品状态，cancelled/failed Run 可 reopen Resume；启动时同时恢复 Agent 和重放产品投影。agent.db schema v4 合并 event_journal，并保留 compaction_checkpoints，按 Session 持久化 Go 完整 Checkpoint JSON（summary/todos/fileChanges/retain 游标等）；新 ProductTurn 会注入 summary 并按 retainFromTurnId/retainSkipMessages 裁剪历史。Outbox 支持批量未确认读取和幂等 ack，ProductEvent 投影成功后确认，文件 DB 重开保留未确认事件；自动 LLM 会话压缩已在生产 Composition 默认启用：复用已完成 Run 的冻结 Provider 快照，采用 Go prompt/3 分钟超时，按 token 或 6/4 轮间隔触发，保留最近 Turn 窗口，保存 Checkpoint 并投影 context.compacted；摘要失败不阻塞新 Turn。动态模型 context limit、Turn 内压力压缩（dedup/prune/snip）、mid-turn block、FileChange/Todo 聚合与 SSE/Turn Log 已纳入 Turn E2E 差分覆盖。store.db 提供 Table Store REST 和 table_upsert/get/query/delete/list 本地工具，ContextualToolHandler 为工具注入 __turn_id/__agent_id/__project_id；TableStore 已切换为 Go 兼容的 `store_rows` schema（旧 Rust `table_rows` 自动迁移），并遵循 `WORK_STORE_DB_PATH` 以共享 Go store.db。product_file_changes 在同一 project_event 事务中由成功文件工具的 ToolResult.meta 生成，支持多路径、create/update/delete、diff/bytes 和 afterSeq；no-op 不记录，历史 Go file_changes 保留原 seq，压缩时按路径聚合工具/Turn IDs 并推进 fileChangeLogSeq。Usage/Activity 直接由 event_journal 的 llm.usage 和 Turn/Approval 状态实时聚合，支持 Turn/Session/Project/Model/Agent、缓存 token、平均轮次、日/周/月 Series 和 awaiting_approval，不新增双写统计表；迁移的历史 usage 事件也会自动进入聚合，但不复制旧 llm_usage_rollups。product_memories 提供 user/project/agent 持久 Memory，memory_update 支持 set/append，memory_read 支持可见 scope、key/query 和 TopK，memories REST 支持 projectId/agentId/allAgents 与删除；memory_read=Read 允许 Plan，memory_update=Write 拒绝 Plan。todowrite 输出执行进度清单和状态/优先级统计，事件流保存输入输出，ToolKind=Write，因此 Plan Mode 继续使用 create_plan/update_plan。product_approvals 支持工具审批等待、decide 唤醒、permission.ask/decided 投影，启动时 pending approvals 自动 expired。审批由 ToolKind 默认规则、ToolTrust 和 high-risk 共同决定：Execute/External/Unknown/Untrusted 在交互模式默认审批，任意类型 high-risk 均升级；auto_approve 只跳过 AutoApprovable 原因，dangerous_command/unsandboxed/desktop_control/desktop_sandbox 仍强制审批。ask_user 已接入真实本地 ToolHandler：Agent Loop 保持 ask_user 串行优先级，Agent 按 ToolKind::Interaction 生成 ask_user.pending（含 options/defaultOption/formFields），/asks/:id/resolve 唤醒等待并把答案作为 tool.completed output；取消移除 waiter，恢复复用未完成工具过期关闭。ContextualToolHandler 注入 __session_id/__turn_id/__call_id/__agent_id/__project_id。product_pending_messages 持久化 queued/steering/sending 状态，支持编辑、排序、删除、清空、原子 dequeue/claim、回合结束自动 drain 和启动恢复；SteerFactory 在普通执行与 Resume 中注入同一 ProductSteerSource，soft-steer 于工具批次后的安全边界进入当前 Turn，未消费消息退回下一 Turn 队列。Timeline SSE 先按 cursor 从 Journal 补发，再推送 live TimelineItem；客户端按 item.id 去重。product_projects 提供 Project CRUD 和项目会话列表；Session PATCH 支持 title/project/status/model/agent/planMode，DELETE 清理 Agent Journal/Run/Checkpoint，并在产品事务中清理 Turn、审批和队列，Project 删除与 Go 一样不级联 Session。生产 Composition 将 ProjectManager 接入 ProductManager，按项目目录生成 Go 同构的 call-time turn-context，不持久化动态上下文。文件 REST 支持目录列表、文本/二进制读取、写入、multipart 唯一文件名上传和 raw 内容；read_file/write 本地工具复用同一项目路径边界，支持行号窗口、目录列表、文件/目录写入、统一 diff、相同内容 no-op 和 Turn 内覆盖前读取指纹校验，写路径拒绝 symlink 逃逸。edit/edit_batch 已支持唯一精确匹配、replaceAll、统一 diff、顺序 batch、100 项上限、失败零写入和写失败回滚，并复用覆盖前读取指纹；apply_patch 已支持 Begin Patch Add/Update/Delete/Move、多 hunk、unified diff fallback、create_if_missing、fuzz、原子验证/回滚和 no-op；file_op 已支持 move/copy/delete、目标不覆盖、递归复制/删除和 symlink 拒绝；grep 支持 regex、include、上下文、大小写、max、gitignore 和默认目录剪枝，glob 支持 **、dotfiles、path/max 并保留 gitignored/依赖目录匹配。fuzzy 编辑匹配（缩进/空白归一化、最近匹配提示）、插件绝对路径、ripgrep 执行引擎和 UTF-8/UTF-8 BOM/UTF-16/GB18030 编解码保留均已迁移。Git 本地工作流支持自动 init、状态/ahead-behind、嵌套项目过滤、未跟踪文件合成 diff、512 KiB 截断、stage/unstage、commit、log、branch checkout 和 http(s) remotes（凭据掩码）；`git-credentials` GET/POST/DELETE、secret store 加密与 `.git-credentials` 派生、`git-stream` pull/push/fetch SSE（合并 stdout/stderr、凭据注入与脱敏、超时/忙保护）也已迁移。文件型 AgentManager 读取 agents/*.md 和 plugin experts，提供 agents REST CRUD（POST/PUT/DELETE/reset）、`GET /agents/:id/available-skills`（bound ∪ orphan，subagent 仅 bound）、frontmatter 写回、`mcpServers`/legacy tool mcpServer 归一化、Core 工具剥离、edit 自动补齐 apply_patch/edit_batch、内置 Agent 只读保护，以及 agent tool/skill/step/system prompt 装配和 available_agents/delegation-policy。delegate_agent 使用 WeakEmbeddedAgent 创建独立嵌套 Run/ProductTurn，支持 turn_path 循环与深度约束、delegate.started/completed、session_result、父子取消传播、子 ask_user/审批、子事件投影和崩溃 delegate 完成事件回填；内置 codegraph/github 专家委派会解析 Go 同款 [codegraph-index] / [github-access] goal 前缀（codegraph archive 提取与异步 init 状态、gh/git degrade 链、GitHub MCP auth 探测），Market codegraph connector 安装复用该解析并注入 CODEGRAPH_MCP_TOOLS/network=deny；嵌套 Turn 不进入父历史、不修改父 Session 状态或阻塞队列。Agent 增删改与更多嵌套并行差分仍未完成。exec_shell 已注册为 high-risk 本地 ToolHandler，复用项目目录，支持默认 30s 超时、stdout/stderr 单管道保序捕获、1 MiB 分段输出上限、Go 同款退出码/信号错误文本、进程组终止和取消传播，生产执行前进入 ProductApproval；已接入 seatbelt / Linux Landlock（完整 ABI 探测、文件系统规则、`__dq-sandbox-landlock` reexec）/ bwrap / Windows win-token（`CreateRestrictedToken` + reexec 受限进程、Job Object 超时清理）/ WSL2 沙箱、network deny/allow/allowlist 代理、审批授权后的网络放行与 turn/session 域名授权；Linux/Windows 选择与状态逻辑已按 Go 对齐并通过跨平台选择单元测试、`sandbox_linux_check`/`sandbox_windows_check` 条件编译检查及宿主 macOS 84 项差分；Linux/Windows 真机运行时差分与 OCI desktop 全链路仍待在对应平台验证。模型生成本地参数已接入 Agent Run：server 从 `llm.models` 配置构建 `ModelGenerationParams`（max_output、temperature、top_p、frequency_penalty、presence_penalty、stop），runner 在每次 ChatRequest 注入对应模型参数；Work provider 对齐 Go Chat Completions 使用 `max_tokens` 字段，llm-client 对带 tools 且未指定 tool_choice 的 OpenAI Chat/Responses 请求默认发送 `tool_choice:"auto"`。服务端已补齐 Go 同构的 `/api/v1/projects/:id/terminal` WebSocket PTY（portable-pty、cols/rows/resize、文本/二进制输入与退出 close 帧）；Native 本地 PTY Terminal 保持现有实现。

`office.rs` 已通过 `danmo-office` 直接封装 BetterOffice 产品工具：`office_read`（info/text/search/paragraphs/outline/cells/csv/formatting/pages/pdfSearch、DOCX/PPTX/PDF 页面 PNG，覆盖 Word 段落样式、Slides 形状/故事长度与样式、表格格式化、PDF 每页尺寸文本与片段搜索、CSV cells/search）、`office_edit`（Word/Sheet/Slides/CSV 有序批量操作，包含 CSV edit_cells/paste_tsv/clear_cells/append_row/insert_rows/delete_rows，支持原文件原子写回和 saveAs）、`office_create`（从 rows/CSV 创建 XLSX，支持 sheets 多工作表，或创建 CSV 文件）与 `office_render`（逐页导出 page-001.png…）。PDF 与 `.doc/.xls/.ppt` 保持只读/不支持，Word/Slides 不支持新建，工作簿/CSV 渲染明确报错；写工具的 `ToolResult.meta` 含 changed/path/op/bytes 或 file_changes，并接入 Product file-change 投影。Rust 侧独立内置 `office` 子专家，不迁移 Go 原版 Office/Document 专家定义；启动同步会把 ArtCraft 与 Web 版 document/office 插件（含 document 专家、kb-office-ir 及 document-writing/playable-slides/sheet-writing 技能）标记为退役并从已有数据目录清理，team 提示词改为委派给 `office`；Office 工具只授权给 `office` 专家，其他 Agent 即使在 Markdown 中绑定 office_* 也会被过滤，未配置 AgentManager 的兜底授权同样排除 Office 工具。

`knowledge.rs` 已完成 Knowledge 迁移：product.db 保存 bases/docs/chapters 元数据与章节索引，Markdown SoT 落在 `<WORK_DATA_DIR>/knowledge/<kbId>/`；提供 Knowledge REST CRUD（`/api/v1/knowledge/bases` 与 `/docs`，状态码/错误文本对齐 Go）、Markdown 章节切分、CJK bigram、BM25 + 可选 hybrid vector 检索、`search_kb/list_kb_docs/get_kb_doc` 本地只读工具（自动授权，按当前 `__agent_id` 的 `knowledgeIds` 限定 search/list，get_kb_doc 可跨 KB 读取）、主 Turn 与 delegate 子 Turn 的自动 top-K 知识注入；删除 Base 自动保留/恢复默认 `kb-default`，重启时从磁盘文档重建索引。

`skills.rs` 已提供文件型 `WorkSkillProvider`：Home/plugin/project 覆盖、ambient/subagent 解析、SKILL.md 与资源读取、绝对路径、placeholder 和插件路径 remap。对外技能身份统一为逻辑 path，提示词与 read_skill 共用 path；相对 ID 仅用于 Provider 内部合并。

`automations.rs` 完成 Automations 迁移：product.db 持久化 `product_automations`，提供 `GET/POST /automations`、`GET/PUT/DELETE /automations/:id`、`toggle`、`run` 与 `POST /hooks/*path` Webhook；执行时创建 ProductSession/Turn（默认 agent=team、首个项目、SkipAutoTitle），记录 lastRunAt/lastTurnId/lastStatus，支持 5 字段 cron 近似 nextRunAt 和 30s 后台调度 tick；update 字段覆盖规则对齐 Go。

`plugins.rs` 完成 `GET /plugins`：读取 `/plugins/installed.json`，用 plugin.json 补全版本/作者/描述等元数据，并扫描 skills、mcp.json、experts 与 knowledge 组件；Market 源/catalog/安装/卸载已在 `market.rs` 实现，内置插件 hooks 已迁移（hooks.json 校验、builtin-only 扫描、userPromptSubmit/subagentStart matcher、command stdin/stdout JSON、10s 默认超时、4000 rune 截断、plugin-context 注入、失败静默跳过）。

`skill_library.rs` 完成 Skills REST 迁移：`GET/POST /skills`、`GET/PUT/DELETE /skills/:id`、`/skills/import`、`/skills/:id/reset|export`、`/skills/:id/files` 及 `/files/*path` 增删改查；扫描 Home/plugin/project 覆盖、frontmatter 解析、metadata 展平、`real_path` 注入、SKILL.md 写回、资源路径校验（scripts/references/assets）、导入时正文资源引用归一化、builtin 技能只读保护、placeholder 目录展示。市场生命周期和更多 Go 路径边界仍需继续差分。

**产品 API、工具、Turn Log、审批与恢复已通过大规模 Go/Rust 差分验证；但 Linux/Windows 真机沙箱运行时、OCI desktop 全链路和更多异常/并发/全量数据库状态验收仍未完成，完成最终平台验收前 Go REST 仍保留。**

## 启动

直接启动 Rust REST（默认纯内嵌，无需 agentd）：

```bash
# 推荐通过 Makefile 启动（默认 Rust 后端）：
#   make backend       # server-rust 仅后端 :7801
#   make dev-native    # Rust 后端 + native Rust UI
#   make dev-web       # Rust 后端 + Vite
#   make check-rust    # fmt + clippy + tests
# 手动运行：
WORK_REST_LISTEN=127.0.0.1:7802 \
WORK_DATA_DIR=./data \
WORK_DB_PATH=./data/work.db \
WORK_PRODUCT_DB_PATH=./data/product.db \
cargo run
```

如需旧 gRPC 过渡模式，可显式设置 `WORK_AGENTD_ADDR=http://127.0.0.1:50051`；地址必须包含 scheme。

### 一次性 Go 数据迁移（显式、尚未全量）

停止 Go REST，确认目标 product.db/agent.db 和 Settings 为空后，才可显式执行：

```bash
WORK_RUN_STARTUP_MIGRATION=1 cargo run
```

迁移器读取 work.db 和 history.db，备份 work/history/product/agent、Settings 与目标 Knowledge 目录到 `WORK_DATA_DIR/migration-backups/`，导入 Project/Session/Turn、pending、approvals、Turn Log、StreamEvent、Checkpoint、provider Settings 和启用模型、Knowledge bases/docs 与 Markdown 文档、Automations、generic channel_bindings、weixin_accounts/weixin_bindings 与 source data/mcp.json；不复制 API key，只写 `llm_config:<id>` secret_ref。目标写入失败会恢复 product/agent/Settings/Knowledge 备份，成功后记录版本和 SHA-256 校验摘要，后续启动不重复导入；v2 迁移支持对 v1 已迁移 product.db 增量补导 automations、渠道绑定/微信账号与 MCP 配置并回滚。Go 运行中的 Turn 迁移为 failed，不会自动重放旧副作用。

该迁移默认关闭；渠道配置 / 市场源 / per-model LLM override 共用同一 WORK_HOME config.yaml，市场安装产物位于共享数据目录，旧 Usage rollup 由历史 llm.usage 事件重算替代，API key 保留在 work.db 并由只读 secret 解析；报告中的 warnings 仍必须人工核对，且全量数据库状态差分尚未完成，不能仅凭此功能执行 Go 下线。

## 验证

- 内置资源同步：`server-rust` 将 Go `core/resource` 的 builtin agents/skills/plugins 静态嵌入 `resources/`，启动时按 Go 内容哈希 gate 同步到 `$WORK_HOME/data` 与 `$WORK_HOME/plugins`（含 `installed.json` Builtin 记录、旧 builtin 清理、plugin knowledge base 扫描）；无项目时创建默认项目“默认项目”。`/config` 支持 `WORK_DATA_DIR`/`WORK_DB_PATH`/`WORK_ADDR`/`WORK_AUTO_APPROVE`/`WORK_SANDBOX_*`/`WORK_BROWSER_*` 等 env 覆盖并对齐 Go 默认字段。
- Go/Rust REST 差分 smoke：先构建冻结 Go 源码二进制与 Rust server，再运行 `python3 scripts/rest_differential.py --go-bin <go-binary> --rust-bin target/debug/danmo-work-server`；当前 **515 项**检查全部通过（临时隔离 `WORK_HOME`/DB/plugins，禁 sandbox/browser/remote；新增本地 Git Market catalog 与 skill/connector/plugin install/uninstall/skip/error 流程、MCP catalog install/get/delete、ClawHub mock source catalog/download/410/metadata、MCP OAuth begin/complete/state mismatch/empty token、Skills import 成功/reset、AI Review apply-hunks 选中 hunk/越界错误、Git branch checkout 与凭据 put/delete、binary 文件读写/raw（兼容冻结 Go 二进制暂未包含并发 WIP binary-write 支持）、remote configure/status、env/weixin/skills import 错误、文件读写/list 缺失错误文本、memory/table scope 校验、browser live 缺失 404 与项目原始文件缺失错误、environment/tar 不支持架构的错误响应形状、malformed JSON/ShouldBindJSON 兼容（空 body EOF、截断、语法与字段类型错误、根对象/数组形状校验、缺失字段按 Go 零值默认、匿名结构体错误名、多类接口 Go 精确类型名映射、缺失 Content-Type 仍解析并返回 Go 风格 JSON 400 error；对齐 Git/审批/ask/技能/表格/LLM Config/MCP/渠道请求错误与 handler 校验顺序、非对象 /config、宽松 optional body、pending reorder 空列表行为，以及未知路由/错误 method 的 Go 404 plain-text fallback、宽松 query 数值解析（events poll/table limit-offset）与 git-log 非法 limit、Git GET 缺失项目错误状态/文本对齐、缺失 session 删除/turn cancel/resume 错误行为、dev proxy 重定向循环 Go 同款 5 跳停止语义与请求头转发、events poll/stream 独立 query 字段与重复参数兼容、JSON 响应 Content-Type charset 对齐、项目文件路径 Go filepath.Join 语义/trim 校验/raw 空路径、proxy/raw HTML 注入与 CSP/X-Frame-Options 放宽对齐、CORS/OPTIONS 204 中间件与响应头、全量 Go JSON 字段类型错误映射（struct/枚举/slice/map/int/float）、PUT /config 完整 schema 校验/未知字段忽略/分节替换语义/Go Load 默认回填、项目 PATCH 缺失 500、agent 空白 ID、重复 query 首值语义（GoQuery）、嵌套 JSON 字段/数组元素/map 值错误路径与 model-configs 根数组错误、AI Review session 校验顺序、Gin 尾斜杠 301/307 Location+HTML body 重定向、HEAD 404、raw/proxy/skills 空 wildcard 尾斜杠语义对齐、Go JSON null 零值语义全请求结构覆盖、Git exit status 文本、Automation 秒级 RFC3339 时间与排序、Table 名称/键/排序校验错误文本、LLM 更新 createdAt/响应及 Session 模型校验顺序、Go JSON 数字字面量错误文本/重复键后值覆盖/非法 UTF-8 替换字符、Agent steps 有符号值对齐、文件上传 Go filename Sanitize/空文件名拒绝/反斜杠处理、Weixin 缺失账号与项目错误文本、Model Config 清空后默认模型回填、PUT /config search/llm/permissionRules 响应原始形状与 float 零值对齐、文件内容 MIME fallback（.md/.py/.toml 等按 Go text/plain）、UTF-8 BOM/UTF-16LE/BE/GB18030 文本解码与非法字节替换、/hooks/ 空 wildcard 路由、Knowledge 秒级 RFC3339 时间与列表排序、Session/Pending 附件 Go NormalizeUserAttachments 校验（type/mime/data URL/empty/base64 错误文本、允许非规范尾位与无 padding base64）、Skills import 非目录路径错误文本对齐）等）。

- Go/Rust 产品 Turn E2E 差分：构建冻结 Go 源码二进制与 Rust server 后运行 `python3 scripts/turn_differential.py --go-bin <go-binary> --rust-bin target/debug/danmo-work-server`；脚本启动本地 mock LLM 与 bundled catalog fixture，覆盖单轮/追问/write/并行工具/ask_user/审批通过/审批拒绝/取消（含等待 ask_user/审批中取消）/resume/审批等待期 pending 入队与 soft-steer/planMode create_plan/delegate_agent 单层、并行双子 Agent 与多层嵌套委派（含子 Agent ask_user、子 Agent exec_shell 审批、父 Turn 取消传播子审批等待、runtime.team.maxDelegationDepth 动态深度限制、未知 Agent 错误文本）/memory_read+update(append)/todowrite/table_* 工具/read_file+edit+apply_patch+grep+glob+file_op/read_skill/knowledge 工具/自动标题/图片附件(data URL)/read_image（vision 与 non-vision）/MCP stdio server 发现与工具调用(成功+isError)/MCP streamable-http JSON+SSE 工具调用与会话头/请求形状/会话自动压缩与增量压缩（含 context.compacted 投影）/动态模型 context limit 与 Turn 内压力压缩（dedup/prune/snip，逐请求比对非 system 消息并校验 dedup/prune 证据）/read_skill 系统提示词 available_skills 注入块与 schema 对比/全部 31 个默认模型工具 schema 与 Go 完全一致/工具错误（edit 无匹配、非法 patch、table_get 缺失、read_file 缺失）/SSE 事件流并校验 Turn Log zip（含 delegation 子 turn）共 **532 项检查全部通过**（含自定义模型生成参数 max_output/temperature/top_p/penalties/stop 注入请求验证、运行中 pending update/delete/reorder/clear REST 流程）（session、turns、events、SSE、usage、project usage、file_changes、usage summary、Turn Log zip）。同时 `scripts/rest_differential.py` 的 **515 项**检查仍全部通过（含 AI Review、git-credentials/git-stream push+fetch、MCP HTTP 会话头与请求形状）。
- Go/Rust WeCom 渠道运行时差分：`python3 scripts/wecom_differential.py --go-bin <go-binary> --rust-bin target/debug/danmo-work-server`，使用本地 mock LLM + mock WebSocket 同时驱动 Go/Rust 渠道运行时，覆盖 configure/status、入站文本回复、语音 ASR 消息、群聊 chatid 绑定与 @ 去除、exec_shell 审批菜单与回复 1 审批、/project 列表与切换、ask_user 菜单与序号解析、LLM 失败路径、运行中消息入队 pending 并在结束后自动 drain 续跑、channels running 同步状态、进度流帧与最终回复帧；当前 **15 项检查全部通过**。过程中对齐了渠道进度节流（800ms）与最终回复包含工具行、/project 命令解析、启用后 running 状态同步、LLM HTTP 错误文本；
- Go/Rust Weixin 渠道运行时差分：`python3 scripts/weixin_differential.py --go-bin <go-binary> --rust-bin target/debug/danmo-work-server`，通过预置微信账号 + mock iLink HTTP 驱动 Go/Rust 运行时，覆盖 configure/status、纯文本入站回复、带 write 工具的追问 Turn、/project 列表与切换、LLM 失败路径、加密图片/文件 CDN 下载与 AES-128-ECB 解密保存、图片 vision 附件、voice ASR 文本入站、sendmessage 帧与绑定 REST、无 ASR 文本的语音媒体与视频媒体落盘解密；当前 **25 项检查全部通过**，并通过测试代理覆盖 QR login/start+wait、账号项目更新、logout 与登录前后 status；过程中对齐了微信 placeholder 仅在真正启动 Turn 时发送（/project 与交互回复不发送）、binding meta initial context_token 与后续 context_token 列更新、失败最终回复的「失败」标题前缀，以及修复仅附件（非图片文件/语音）入站被 process_inbound 误判为空消息的问题；
- Go/Rust QQ 渠道运行时差分：`python3 scripts/qq_differential.py --go-bin <go-binary> --rust-bin target/debug/danmo-work-server`，通过 `channel_https_proxy.py` 本地 HTTPS CONNECT 测试代理 + `SSL_CERT_FILE` + macOS dyld 信任测试 shim 重定向冻结 Go 二进制硬编码的 QQ 端点，再驱动 mock Gateway/OpenAPI 对照 C2C 回复、审批菜单与 REST 决定、群 @ 回复、群媒体附件下载、群策略 denyTools 自动拒绝与 policy note 顺序、`/project` 键盘卡片、ask_user、stale 键盘回调 ack/项目不存在回复与频道绑定；当前 **19 项检查全部通过**（新增 C2C 文件/音频/视频附件落盘校验）（过程中对齐 QQ 懒启动 stream、快捷回复纯 markdown、进度/最终 `**执行中…**`/`**已完成**` 标题、项目选择键盘卡片，以及等待交互期间进度抑制与渠道内 vs REST 决定的差异）。
- Go/Rust Feishu 渠道运行时差分：`python3 scripts/feishu_differential.py --go-bin <go-binary> --rust-bin target/debug/danmo-work-server`，通过同一测试代理重定向 Go lark SDK OpenAPI/WS bootstrap 并驱动 protobuf 二进制 Frame 的 mock Feishu WebSocket，对照纯文本卡片进度/完成 patch、exec_shell 审批卡片与 `card.action.trigger` 回调、`/project` 项目选择卡片回调与新项目会话、ask 选项卡片新消息回调、ask `form_fields` 表单卡片与 `form_value` 提交回调（校验格式化答案与后续 LLM 请求 max_tokens/tool_choice）、入站图片资源下载保存与 vision 附件、ack 帧、OpenAPI 请求体和频道绑定；当前 **24 项检查全部通过**（新增入站 file/audio/media 媒体落盘、格式文本与空 key/sticker 忽略校验）（过程中对齐 Feishu 权限卡片继承上次进度文本、ask 卡片正文/新建卡片语义、progress 延迟启动 placeholder、卡片回调后恢复进度 patch、bootstrap 请求 `ClientAssertion:""`、连接初始 ping 与 ack `headers:null`）。
- Go/Rust Feishu `richProgress=false` 差分：`python3 scripts/feishu_rich_differential.py --go-bin <go-binary> --rust-bin target/debug/danmo-work-server`，覆盖文本 placeholder/PATCH 最终回复、权限/ask 仍以独立交互卡片投递、卡片回调与请求序列/会话/事件对照；当前 **7 项检查全部通过**（修复 richProgress=false 时权限/ask 错误走文本补丁而非独立交互卡片的问题）。
- Go/Rust 运行时数据库状态差分：`python3 scripts/runtime_db_differential.py --go-bin <go-binary> --rust-bin target/debug/danmo-work-server`，同时驱动 Go/Rust 完成记忆/表格/写文件/审批/ask_user/pending 入队 drain/嵌套委派/自动压缩等场景后，逐表比对归一化后的 projects、sessions、turns、approvals、pending、memories、knowledge、automations、stream_events、file_changes、turn_log、compaction_checkpoints 与 store_rows；当前 **14 项检查全部通过**（过程中修复 Rust checkpoint JSON 未按 Go omitempty 省略空字段的问题）。
- Go/Rust LLM 协议运行时差分：`python3 scripts/protocol_differential.py --go-bin <go-binary> --rust-bin target/debug/danmo-work-server`，为 OpenAI Chat Completions、OpenAI Responses、Anthropic Messages 三类协议分别启动 mock 端点并驱动 Go/Rust 完整 Turn（文本/思考、write 工具往返、图片附件与 read_image 工具图片结果），逐请求比对 path、认证/协议头、model、tools、tool_choice、system/instructions、messages/input、sampling 字段、工具参数序列化及响应投影后的 session/turns/events/usage/file_changes/Turn Log，当前 **161 项检查全部通过**；过程中对齐 Rust `llm-client` 请求省略 `stream:false`、Go 排序紧凑 JSON 工具参数、Responses 文本 content 使用字符串、工具图片 image_url 对象形状与 assistant tool message 结构，Anthropic 默认 `max_tokens=4096`、system 分块、文本 content 字符串化、thinking 仅随 assistant tool_calls 回放；对齐 Chat Completions 工具图片结果后置 user 消息的 `[Image output of tool <name>]` 标签与图片块；同时为 agent-runtime 增加可由 SubmitRun 注入的 runtime_environment，server-rust 按 sandbox 状态输出与 Go 一致的 runtime-environment prompt（默认 host-weak）。
- Go/Rust Web 工具运行时差分：`python3 scripts/web_tools_differential.py --go-bin <go-binary> --rust-bin target/debug/danmo-work-server`，通过本地 HTTP 代理 + mock 目标站点同时驱动 Go/Rust，覆盖 `web_search`（DuckDuckGo HTML/SearXNG JSON、baseUrl host:port 与 query alias）、`web_fetch`（HTML readability/article/body 提取、fallback html、JSON/text/SPA/image/redirect/render=always/invalid/SSRF）、`http_request`（GET/POST/DELETE、headers/body、redirect、redirect loop 错误、非文本响应、404、非法 method/body/headers）及被代理观察到的请求头/请求体；当前 **32 项检查全部通过**（过程中修复 agent-runtime doom-loop 在计算工具 description 前就把 tool 名当作签名导致同工具第 10 次不同参数调用被误判循环的严重缺陷，以及 web_fetch/http_request 输出 JSON 排序与 Go HTML 转义、web_fetch readability/fallback 提取与 title、web_search 自定义 baseUrl source host:port、redirect loop 错误文本不一致）。
- Go/Rust Browser 工具与 live WebSocket 运行时差分：`python3 scripts/browser_differential.py --go-bin <go-binary> --rust-bin target/debug/danmo-work-server`，使用真实 Headless Chrome（launch 模式）和本地测试页同时驱动 Go/Rust，覆盖 `/browser/status` 对齐、browser 专家工具 schema、`browser_navigate`/`browser_act`(click/type/press/select/hover/scroll，含 press Enter 与缺 key 错误路径，对齐 click/type/select 的 WaitVisible 超时语义)/`browser_snapshot`/`browser_screenshot`/`browser_close` 的 Tool 事件与输出、`/sessions/:id/browser/live` 的 connecting/live 状态、二进制 JPEG 帧、4 观察者上限与第 5 个 429、页面变化后的 live 状态/帧更新、关闭时 closed 状态与 close reason、关闭后 LastFrame 重放、缺失页面 closed/error 文本、事件页面的真实鼠标/键盘/select change 事件序列；当前 **17 项检查全部通过**（过程中修复 `register_browser_tools` 新建第二个 BrowserManager 导致 live/WebRender 看不到工具创建的 sticky page 的严重问题，以及 Rust live 改为 broadcast 事件队列、连接/关闭/replay/错误状态与 Go 对齐、snapshot/act 发布 live 状态更新、page closed 错误文本和关闭语义对齐，并将 browser_act click/type 改为真实 CDP 鼠标与键盘事件以对齐 Go 的 DOM 事件行为）。
- Go/Rust Computer 桌面控制工具运行时差分：`python3 scripts/computer_differential.py --go-bin <go-binary> --rust-bin target/debug/danmo-work-server`，使用伪 macOS native helper/screencapture/osascript 同时驱动 Go/Rust，覆盖 `/computer/status` 可用与权限缺失降级、list_windows/focus_window/screenshot/zoom/get_screen_size/mouse_move/click/drag/button/scroll/type/key/cursor_position/wait 全动作事件与 helper 调用序列、多显示器拼接截图、zoom 区域校验、非 vision 模型截图拒绝与 maxShotEdge 降采样坐标映射，并覆盖坐标缺失/非法 modifier/未知 action/窗口不存在/非法滚动方向/拖动缺少起点/空文本/缺少 zoom 等错误路径；当前 **10 项检查全部通过**（过程中修复 Rust 每次动作与 status 重复探测 helper、工具与 status 使用不同 ComputerManager、多显示器截图未按 Go 拼接、osascript AXRaise 脚本空白差异、等待/未知 action 错误被不可用状态覆盖以及参数校验与可用性检查顺序不一致）。
- Go/Rust Sandbox 状态与 exec_shell 运行时差分：`python3 scripts/sandbox_differential.py --go-bin <go-binary> --rust-bin target/debug/danmo-work-server`，使用独立 workspace 与本地 HTTP 服务同时驱动 Go/Rust，覆盖 sandbox 启动/workspace-write/read-only/allow/allowlist/空 allowlist/host-weak/未知 backend/disabled/danger-full-access 状态，真实 seatbelt 下的 workspace 外写拒绝、read-only 写拒绝、只读访问、网络 deny/allow、allowlist 代理环境注入与 IP 拒绝、审批授权后的网络放行、host-weak/disabled 执行，以及 autoApprove 对 dangerous_command 仍强制审批与组合输出顺序/退出码文本；断言 workspace 外与只读写入未落盘、敏感操作输出；并在 podman 可用时覆盖 OCI 容器 workspace/自定义 workspaceMount 执行、network deny/allowlist 代理环境与拒绝路径、cpus/memory/pids/networkMode 容器参数 inspect、/environment/status imageLoaded 与 tar 重探测、项目删除 teardown 容器（容器后端激活时行为对齐；切回非容器后端后 Rust 仍清理残留容器，Go 为 no-op，保留更安全清理）；当前 **84 项检查全部通过**（过程中修复 env tar 存在时 /environment/status 未按 Go NotifyTarInstalled 重置 imageLoaded、 agent-runtime auto_approve 错误跳过 unsandboxed/dangerous_command、exec_shell 未使用审批后的网络放行与域名授权、OS 沙箱 strong 判定误把 allowlist 降级当 unsandboxed、stdout/stderr 分离捕获导致交错顺序不一致、退出码错误文本与 Go exit status N 不一致）。
- Go/Rust Remote Connector tunnel/v1 运行时差分：`python3 scripts/remote_differential.py --go-bin <go-binary> --rust-bin target/debug/danmo-work-server`，启动隔离 Go/Rust server 并连接本地 mock hub WebSocket 与 mock 本地 HTTP 后端，覆盖 PUT /remote 热启动与注册帧（deviceId/deviceSecret 形状、appVersion、connected 状态）、pair/code 与 pair/revoke 请求及 hub 错误、GET/POST/分块/提前 Body/流式 chunked/重定向/404/非法 path/非法 method 转发、响应头过滤与规范化、Hub Error 保持连接、断线同身份重连后续转发、禁用后状态与 pair 拒绝；当前 **33 项检查全部通过**（过程中对齐 Rust 响应头 canonical 大小写与过滤 Transfer-Encoding、非法 method 错误文本与 Go net/http 一致）。
- Go/Rust 项目终端 WebSocket 差分：`python3 scripts/terminal_differential.py --go-bin <go-binary> --rust-bin target/debug/danmo-work-server`，校验缺失项目 404 JSON、PTY `cols/rows` 初始尺寸、`resize` 控制帧、文本/二进制输入、工作目录与 `exit` 正常 close 帧；当前 **7 项检查全部通过**。
- Go/Rust 自动化运行时差分：`python3 scripts/automations_differential.py --go-bin <go-binary> --rust-bin target/debug/danmo-work-server`，覆盖 manual 创建/立即 run/更新/get、webhook 触发 run/禁用 webhook 404、schedule 创建/更新的 nextRunAt 本地时区 cron 计算、真实 scheduler 30s tick 到期触发 enabled every-minute 自动化并比对 Session/Turn/Event/自动化状态/列表、生成 Session/Turn/Event 对照与自动化列表；当前 **23 项检查全部通过**（过程中修复 Rust schedule cron 按 UTC 而非本地时区解释导致 nextRunAt 偏差 8 小时的问题）。
- Go/Rust SIGKILL 恢复差分：`python3 scripts/recovery_differential.py --go-bin <go-binary> --rust-bin target/debug/danmo-work-server`，创建处于审批等待、工具运行中、委派子 Agent 审批等待、LLM 响应等待、带持久化 pending 队列、Turn 后自动压缩 handoff LLM 调用等待、pending 已 drain 进入第二 Turn 等待 LLM 响应的会话后同时 SIGKILL Go/Rust，再以相同数据目录重启并比对 session/turn/events/approval/usage/pending/DB 状态与过期审批拒绝结果；当前 **39 项检查全部通过**，覆盖上述七种会话/边界的 SIGKILL 重启恢复（过程中修复子 Agent 外部 turn id 与 agent run id 不一致导致恢复写事件 FOREIGN KEY 失败及恢复期重复 `turn.failed` 的顺序问题）。
- Go/Rust 数据迁移端到端差分：`python3 scripts/migration_differential.py --go-bin <go-binary> --rust-bin target/debug/danmo-work-server`，用冻结 Go server 生成真实产品数据（多轮 Turn/工具副作用/审批通过/运行中待审批、Knowledge、Automation、MCP、Table Store、Memory、LLM Config）后停止 Go，在复制 home 上执行 Rust 启动迁移并逐表比对 product.db/agent.db/Settings/Knowledge/MCP/store.db 与 Rust REST 可读性、幂等重启；当前 **51 项检查全部通过**。过程中修复了 Automations/Knowledge 路径与 product.db 对齐、Table Store Go `store_rows` schema/WORK_STORE_DB_PATH、迁移后过期审批 permission.decided 同步投影；
- Go/Rust 插件 hooks 差分：`python3 scripts/hooks_differential.py --go-bin <go-binary> --rust-bin target/debug/danmo-work-server`，预置 builtin/market/invalid 插件后驱动 Go/Rust 主 Turn 与 delegate 子 Turn，比对 plugin-context 注入块、hook stdin payload、触发次数、matcher 隔离、market hook 不执行与 invalid/failed hook 跳过；当前 **23 项检查全部通过**。
- Go/Rust 专家委派提示差分：`python3 scripts/expert_hints_differential.py --go-bin <go-binary> --rust-bin target/debug/danmo-work-server`，覆盖 delegate_agent 到 codegraph/github 专家的 goal 前缀、子 Turn/Turn Log/事件与使用量；当前 **26 项检查全部通过**。
- [Native live verification against embedded Rust REST](docs/native-live-verification.md)：2026-12-15 隔离迁移数据、无 agentd、7 个 Native API/SSE/Git/Memory live 测试通过；不代表视觉或全模块验收。

```bash
cargo fmt -- --check
cargo clippy --all-targets -- -D warnings
cargo test
```

后续迁移按 Go DTO、错误文本、SSE seq、工具副作用、数据库状态和恢复结果逐组验收，任何未解释差异都阻止 Go REST 退出。