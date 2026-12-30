# danmo-work Rust REST

`server-rust` 是 danmo-work 的产品后端。Native UI 通过 REST 使用它，产品 Agent 在同进程内嵌 `danmo-agent`。

```text
Native UI
  → danmo-work Rust REST
  → WorkRunProviderFactory
  → llm-client
  → Provider

ProductTurn
  → EmbeddedAgent.submit
  → Agent Loop / ToolHandler / Journal / Recovery
```

## 模型目录与设置

- `model_catalog.rs`：models.dev v2 index/shard、ETag、每日更新、原子缓存和 Last-Known-Good。
- `model_metadata.rs`：models.dev v2 JSON → 中立 `ProviderModelMetadata`，不包含网络行为。
- `model_settings.rs`：Work 连接实例、启用模型、生成默认值和稀疏模型 override。
- `model_provider.rs`：实现 Agent `RunProviderFactory`，构造 `llm-client` 并冻结单次 Run 的 metadata/profile/snapshot。
- `model_auth.rs`：按 Provider 声明 API Key、环境变量、本地无认证和 GitHub Copilot Device OAuth；OAuth token 加密进入 SecretStore。
- `model_api.rs`：Native 的目录、设置与认证 API。

公开模型接口：

- `GET /api/v1/model-catalog/providers`
- `GET /api/v1/model-catalog/providers/:id/models`
- `POST /api/v1/model-catalog/providers/:id/refresh`
- `POST /api/v1/model-catalog/refresh`
- `GET /api/v1/model-providers`
- `PUT|DELETE /api/v1/model-providers/:id`
- `POST /api/v1/model-providers/:id/refresh-models`
- `PATCH /api/v1/model-providers/:id/models/*modelId`
- `GET /api/v1/models`
- `GET /api/v1/model-dialects`
- `POST /api/v1/model-auth/device/start`
- `POST /api/v1/model-auth/device/poll`
- `POST /api/v1/model-auth/device/cancel`

Provider catalog 返回 `authMethods`；models.dev v2 提供 `env` 等事实，Work 只补充已实际实现的认证集成。环境变量接口只返回变量名和是否存在，不返回值。Device OAuth 轮询完成后由后端保存 token，设置仅保存 `secretRef`、认证方式、账号标签和可选 Enterprise 元数据。Base URL 仍只有用户显式填写时才保存为 override。

`provider_config_id` 是 Work 连接实例 ID，允许同一 models.dev provider 对应多个账号或 endpoint。模型上下文、模态、工具和 reasoning 默认来自 models.dev；用户只保存连接、生成默认值和显式 override。新增目录模型默认不自动启用。

旧 `/llm/configs`、`/llm/models`、`/llm/presets`、`/model-configs`、`/protocol-dialects`、`/agent/chat` 和独立 Catalog/Settings gRPC 服务均已删除。旧 LLM 配置、密钥和 provider/model 别名不导入；历史会话内容保留，旧模型引用允许失效，新回合使用当前启用模型。

## 渠道与市场设置

- 渠道页分别使用 `GET/PUT /channels/{weixin|feishu|wecom|qq}`；Hub 使用 `/remote/status`、`PUT /remote` 和 `/remote/pair/*`。
- 市场设置通过 `GET/PUT /config` 的 `market` section 读写。读取仅返回 `hasToken`；同一来源保存时空 token 会继承原 token，避免编辑器静默清除凭据。
- 渠道凭据保留空值语义不变；桥接同步失败后调用方应重新读取状态，因为配置可能已经写入。

## Run 与恢复

- `POST /api/v1/agent/runs`
- `GET /api/v1/agent/runs/:id`
- `GET /api/v1/agent/runs/:id/result`
- `GET|PUT /api/v1/agent/runs/:id/checkpoint`
- `POST /api/v1/agent/runs/:id/cancel`
- `POST /api/v1/agent/runs/:id/resume`

REST 不逐步驱动 Step，也不直接读取 agent.db。Run 接受时持久化模型选择、生成覆盖、profile 和不透明 provider snapshot；snapshot 不含真实密钥。恢复使用同一 Work Factory 和冻结快照，目录更新不改变旧 Run 的协议或方言。

`ModelProfile` 同时用于 Turn 内压缩、Session 压缩和 Browser/Computer/read_image 的视觉门禁。`GenerationOptions` 逐字段合并模型默认值与 Run 显式覆盖，显式 `0` 与未设置不同。

## 启动

```bash
make dev-server    # Rust REST :7801
make dev           # Rust REST + Native
```

常用环境变量：

- `WORK_HOME`：数据根目录，默认 `~/.danmo-work`
- `WORK_REST_LISTEN` / `WORK_ADDR`：`make` 与桌面端使用 `:7801`；未设置时进程默认 `127.0.0.1:7802`
- `WORK_DATA_DIR`：默认 `$WORK_HOME/data`（裸 `cargo run` 未设 `WORK_HOME` 时为 `./data`）
- `WORK_DB_PATH` / `WORK_PRODUCT_DB_PATH` / `WORK_STORE_DB_PATH`
- `WORK_MODELS_DEV_BASE_URL`：测试或私有 models.dev v2 镜像
- `WORK_BUNDLED_MODEL_CATALOG`：离线 bundled provider shard 目录

数据文件：`$WORK_HOME/work.db`（密钥密文）、`$WORK_DATA_DIR/product.db`、`$WORK_DATA_DIR/agent.db`、`$WORK_HOME/store.db`。内置插件从 `resources/plugins` 编进二进制，运行时落到 `$WORK_HOME/plugins`。

SecretStore 使用 AES-256-GCM，新版密文以 `secret_ref` 作为 AAD，防止不同凭据之间调换密文。主密钥默认保存在 macOS Keychain、Windows 凭据管理器或 Linux Secret Service，进程内只读取一次并缓存；`WORK_SECRET_KEY` 可用于容器和托管部署。系统钥匙串不可用时回退到 `$WORK_HOME/work.secret-key`（Unix 0600）并显示警告，发送消息不会反复弹出钥匙串解锁。设置页刷新和密文无法解密时会再试系统钥匙串。旧主机派生密钥和本地安装密钥密文在成功读取后自动迁移；无法解密时保留原密文。迁移或备份到新机器时，需要同时迁移系统钥匙串条目，或保留本地回退密钥文件。

## 数据迁移

显式 `WORK_RUN_STARTUP_MIGRATION=1` 的一次性旧数据迁移只处理产品、会话、历史、审批、知识、渠道、自动化和其他支持数据。它不导入旧 LLM 配置、API Key 或模型映射。运行中的旧 Turn 仍以失败状态归档，不自动重放副作用。

## 验证

```bash
make fmt
make clippy
make test-server
```

Linux/Windows 真机沙箱和 OCI desktop 仍需对应平台验收。