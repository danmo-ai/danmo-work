# Blender MCP 方案调研与选型

调研日期：2026-12-07。结论按“能否支撑白模闭环（写代码 → 看结果 → 修 → 再渲染）”排序，不是按 star 数排序。

## 前提：Blender 没有网络 API

所有方案都是同一两段式结构：

1. **Blender 内 addon**：在 Blender 主线程起一个本地 socket（默认 9876），接收命令并执行。
2. **外部 MCP server**：客户端启动的进程，讲 MCP 协议，把工具调用经 socket 转发给 addon。

因此 addon 未启用、未启动、端口被占、或 addon 与 server 版本不匹配，都会表现为“连不上 Blender”。排查顺序永远是：Blender 是否开着 → addon 是否启用 → N 面板 server 是否在跑 → 端口 → 是否有第二个实例。

## 候选对比

| | `mcp-for-blender` | Blender Lab 官方 `blender_mcp` | `blenderwright` | `blender-open-mcp` |
|---|---|---|---|---|
| 维护方 | 社区（ahujasid） | Blender Lab（基金会） | 社区（HoldMyBeer） | 社区（dhakalnirajan） |
| 许可 | MIT | GPL-3.0-or-later | MIT | MIT |
| 最低 Blender | 3.0 | 5.1 | 5.2 | 3.0 |
| 工具数 | 约 10 | 26 | 276 | 19 |
| 安装 | `uvx mcp-for-blender`（PyPI） | `lab.blender.org` 扩展 + git 安装 server | PyPI | PyPI |
| 默认端口 | 9876 | 9876 | 9876 | 9876 |
| socket 鉴权 | 无 | 未见 | HMAC-SHA256 | 未见 |
| raw Python | 默认开，可 `BLENDER_MCP_SAFE_MODE=1` | 默认开，官方明示无护栏 | 默认关，N 面板按会话开启 | 默认开 |

### `ahujasid/mcp-for-blender`（原 `blender-mcp`）

- 2026-09 更名为 `mcp-for-blender`，`uvx blender-mcp` 仍兼容。
- 关键工具：`execute_blender_code`（在活动 Blender 里跑 Python）、`look`（viewport / camera / 多角度 sheet / 动画条，solid/material/rendered/wireframe/xray）、`get_scene_info`、`get_addon_status`，另有资产库（Poly Haven / Sketchfab / Poly Pizza）与 3D 生成入口。
- `execute` + `look` 是白模最需要的组合：能写场景，也能看到构图是否成立。
- 环境变量：`BLENDER_HOST`（默认 localhost）、`BLENDER_PORT`（默认 9876）、`BLENDER_MCP_SAFE_MODE=1`（执行前检查脚本，拦截文件读写、进程、网络）、`DISABLE_TELEMETRY=true`（关闭匿名使用统计）。
- 已知坑：GUI 启动的应用拿不到终端 PATH，`uvx` 需全路径或先 `paths.EnsureHostPATH()`；Blender 没开时 `get_scene_info` 返回错误文本但 `isError=false`，脚本化检查必须看文本而不是只看退出码。

### Blender Lab 官方 `blender_mcp`

- Blender 5.1+，通过 `lab.blender.org` 扩展仓库安装 addon；server 需 `pip install git+…#subdirectory=mcp` 或 `.mcpb`。
- 26 个工具偏读取：datablock / 缺失文件 / 链接库 / 路径摘要、对象摘要、窗口或区域截图、跳转到某个 tab 或对象、缩略图与 viewport 渲染、Blender Python API 与用户手册全文检索。
- 多个文件工具带 `_for_cli` 变体，用 `blender --background` 打开 `.blend`，不需要开窗口。
- 官方明示：执行 LLM 生成的代码“没有任何护栏”，建议在虚拟机或无非敏感数据的机器上用。
- 强项是“解释一个已有文件、找丢失贴图、查 API”，不适合作为唯一写入通道。

### `blenderwright`

- 276 个细粒度工具、13 个 prompt；README 自述工具 schema 全量约 48k tokens/请求。
- HMAC 签名 socket、raw Python 默认关闭、渲染中自动排队。
- 工具粒度太细、上下文成本太高，不适合作为内置默认；需要“不写 Python 也能改场景”时再评估。

### `blender-open-mcp`

- 19 工具，面向本地小模型（Ollama / LM Studio / llama.cpp），与 `mcp-for-blender` 共用 9876。
- 小模型写出的 `bpy` 代码质量更差，重试次数更高；不作为默认。

## 选型

**默认内置 `mcp-for-blender`**，理由：

1. `uvx` 一行启动，无 git clone、无 pip 环境管理，跨 macOS/Linux/Windows 一致。
2. Blender 3.0+ 覆盖广。
3. `execute_blender_code` 给足表达力，`look` 提供视觉复核，正好闭环。
4. MIT，可内嵌配置。

**不内置官方 server**：它的写入能力弱于社区版，且与社区 addon 抢同一个默认端口；需要时由 `references/setup.md` 的切换步骤手动启用。

**不内置 blenderwright**：48k tokens 的工具 schema 会挤占上下文，且白模用不上 276 个细粒度工具。

## 端口与共存

三套 addon 默认都用 **9876**。同一时刻只允许一个 addon server 在跑：

- 只用 `mcp-for-blender`：在 Blender 的 `Edit → Preferences → Add-ons` 里**不要**启用官方 `Interface: MCP`，或在官方面板里改端口。
- 两个都要：给其中一个改端口（如社区版 `9877`），并在对应 MCP server 的 `env` 里设 `BLENDER_PORT`。
- 端口被旧进程占用：先确认没有遗留的 `mcp-for-blender` 进程，再重启 Blender。

## 安全默认

- socket 只绑 `127.0.0.1`，不开放远程；远程 Blender 走 SSH 隧道。
- `env` 固定 `DISABLE_TELEMETRY=true`。
- `BLENDER_MCP_SAFE_MODE=1` 按工作流开启：白模需要 `bpy` 保存 `.blend`、导出文件、启动外部渲染，safe mode 会拦截文件读写，因此默认关闭但**每次批量改动前先保存**；需要跑用户脚本时单独评估。
- 任何删除/批量重命名对象的操作，先让模型把脚本回述给人看。

## 来源

- `mcp-for-blender` 仓库与 README：https://github.com/ahujasid/mcp-for-blender
- `mcp-for-blender` PyPI：https://pypi.org/project/mcp-for-blender/
- Blender 官方 MCP 页面：https://www.blender.org/lab/mcp-server/
- Blender Lab `blender_mcp` 源码：https://projects.blender.org/lab/blender_mcp
- `blenderwright`：https://github.com/holdmybeer-gg/blenderwright
- 四方案代码级对比：https://agentmods.dev/compare/blender-mcp-compared
- 安装排障汇总：https://hostedmcp.org/mcp/blender
