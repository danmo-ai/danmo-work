# 安装与连接

目标状态：Blender 开着、社区 addon 已启用、N 面板 server 在跑、MCP server 能连上 9876。

## 1. 装 uv

`uvx` 是 `uv` 附带的执行器，不是单独包。

| 平台 | 命令 |
|---|---|
| macOS | `brew install uv` |
| Linux | `curl -LsSf https://astral.sh/uv/install.sh \| sh` |
| Windows | `winget install --id=astral-sh.uv -e` |

不要 `pip install uv`。装完 `uvx --version` 必须能跑。

GUI 启动的应用（Tauri / Dock / 开始菜单）不继承终端 PATH。若 MCP server 报
`spawn uvx ENOENT`：

- 用 `which uvx` 的绝对路径替换 `command`，或
- 确保宿主进程跑过 `paths.EnsureHostPATH()`（本产品已有），然后**完全退出并重开应用**。

## 2. 装 addon

```bash
uvx mcp-for-blender install-addon
```

它会打印写入路径。支持 `BLENDERMCP_ADDONS_DIR` 覆盖；`uvx mcp-for-blender addon-paths`
先看探测到哪些目录。

装完在 Blender 内启用：

1. `Edit → Preferences → Add-ons`
2. 找到 `Interface: MCP for Blender`，勾选启用
3. 3D 视口按 `N`，打开 **MCP for Blender** 标签
4. 若未自动运行，点 **Start MCP Server**

addon 随 Blender 启动自动开 server；`get_addon_status` 只是读状态，不会替你启动。

### 手动安装（自动安装失败时）

下载仓库里的 `addon.py` → Blender `Edit → Preferences → Add-ons → Install` → 选中 →
启用。

## 3. MCP server 侧

本插件已内置 `mcp.json`：

```json
{
  "type": "stdio",
  "command": "uvx",
  "args": "mcp-for-blender",
  "env": {
    "DISABLE_TELEMETRY": "true",
    "BLENDER_HOST": "127.0.0.1",
    "BLENDER_PORT": "9876"
  },
  "ambientMount": false,
  "toolTimeout": 900
}
```

- `ambientMount: false`：只有 `mcp_servers` 里绑定 `blender` 的专家能看到工具。
- `toolTimeout: 900`：首次 `uvx` 要下载包，且渲染类调用较慢。
- 改端口时只改 `BLENDER_PORT`，同时改 addon 侧端口。

**不要**在终端里再手动跑一份 `uvx mcp-for-blender`。客户端负责启动它；跑两份会抢同一个 Blender。

## 4. 与官方 addon 共存

Blender Lab 官方 addon（`lab.blender.org` 的 `MCP`，Blender 5.1+）默认同样用 9876。

- 只用社区版：在 `Edit → Preferences → Add-ons` 里**不要启用**官方 `Interface: MCP`。
- 两个都要：给其中一个改端口（例如社区版 `9877`），并在 MCP server 的 `env`
  里设 `BLENDER_PORT=9877`。
- 判断谁在应答：`get_addon_status` 返回的 addon 名字与版本。

要用官方 server 时，它需要单独安装：

```bash
pip install "git+https://projects.blender.org/lab/blender_mcp.git#subdirectory=mcp"
```

再把 `command`/`args` 换成对应的 `uv run blender-mcp` 或 `.mcpb` 入口。官方版偏读取
与文档检索，`execute_blender_code` 同样无护栏。

## 5. 首次连接检查清单

按顺序排，不要跳：

1. Blender 进程在跑？
2. 对应 addon 已启用？
3. N 面板里 server 显示 running？
4. 9876 只有一个监听者？（重复启动、旧进程残留都会占用）
5. MCP server 是否被客户端成功 spawn？（看应用日志里的 `uvx` 报错）
6. `get_addon_status` 能返回？不能就回到 1。

## 6. 何时需要重启

- 刚装完 uv 或 addon：重启应用，让 plugin MCP 重新 spawn。
- 改过 `mcp.json`：重启应用。
- 改过 addon 端口：重启 Blender。
- `uv` 升级后行为异常：`uv cache clean mcp-for-blender blender-mcp`，再重启。
