# 排障

按“从外到内”的顺序查，不要跳步乱试。

## `spawn uvx ENOENT`

客户端启动的 MCP server 找不到 `uvx`。

- GUI 应用不继承终端 PATH。用 `which uvx` 的绝对路径替换 `command`。
- 或者让宿主跑 `paths.EnsureHostPATH()`（本产品已内置），然后完全退出重开应用。
- Windows 上可能是 `cmd /c uvx` 形式。
- 确认 `uv --version` 与 `uvx --version` 都能跑；`pip install uv` 装的 `uv` 不带
  `uvx` 链路。

## `Connection refused` / “Could not connect to Blender”

MCP server 起来了，但 9876 没有应答。

1. Blender 是否在跑？
2. addon 是否启用？
3. N 面板里 server 是否 running？没跑就点 Start。
4. 9876 是否被别的进程占用？`lsof -nP -iTCP:9876 -sTCP:LISTEN`（Linux/macOS）。

注意：Blender 没开时 `get_scene_info` 可能返回错误文本但 `isError=false`。脚本化
检查必须读返回文本，不能只看退出码。

## 端口被两个 addon 抢占

社区 addon 与官方 `Interface: MCP` 都用 9876。两者同时启用时，后启动的绑不上，
表现是“有时能连有时不能”。

- 只启用一个；或
- 把其中一个改到别的端口，并同步改 MCP server 的 `BLENDER_PORT`。

## 多个 server 实例

同一个人反复点、或开了两个客户端（Cursor 与 Claude Desktop），会 spawn 多份
`mcp-for-blender`，互相抢 socket，表现为随机成功。

- 只在一个客户端里配置。
- 检查残留进程：`pgrep -fl mcp-for-blender`，清掉再重启。
- 不要在终端手动再跑一份。

## 第一个命令总失败，第二个成功

已知现象。若持续发生：

1. 重启 Blender 里的 server；
2. 重启应用里的 MCP server；
3. 再试。

先做这两步，不要先改代码。

## Python 环境错乱

`conda` / `pyenv` / 新版 CPython 无 wheel 时 server 启动崩。

- 用 `uv` 管理的 Python：`uvx --python 3.11 mcp-for-blender`
- 或 `env` 里设 `UV_PYTHON_PREFERENCE=only-managed`

## 更新后行为没变

`uv` 缓存没刷新：

```bash
uv cache clean mcp-for-blender blender-mcp
uvx --refresh mcp-for-blender
```

## 容器内连不上宿主 Blender

容器里的 `localhost` 是容器自己。

- macOS / Windows：`BLENDER_HOST=host.docker.internal`
- Linux：`--network=host`

## Blender 卡住

- Poly Haven 等资产下载跑在 Blender 主线程，等它下完。
- 渲染中调用 scene 修改会被队列化或阻塞；不要在长渲染同时批改场景。
- 真的卡死：保存后重启 Blender，别强杀后继续写场景。

## 版本不匹配

`get_addon_status` 里 addon 版本落后于 server 内置版本时会提示更新：

```bash
uvx mcp-for-blender install-addon
```

server 不会自动改你的 addon 文件。
