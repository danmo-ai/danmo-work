# Native 浏览器过程 / 轨迹预览方案

> 状态：P1 已实施（按评审意见改为 Composer 横幅 + 独立窗口形态）；P2/P3 待立项。对照原版 Web `BrowserLiveSurface.vue` + `SessionWorkspace.vue` 与后端 `browser_live.go` / `port.BrowserWatcher`。

## 1. 原版做了什么

| 能力 | Web 原版 | 后端现状 | Native 现状 |
| --- | --- | --- | --- |
| Agent 浏览器**实时过程**预览 | `BrowserLiveSurface`：ws 二进制 JPEG 帧 → `<img>`；文本帧 `{type:status,state,url,title,error}`；状态镜像到 Stage header（单 chrome 行）；只读标识；断线重试 ≤3 | `GET /sessions/:id/browser/live`（ws，每会话 ≤4 观察者；**观察者绝不启动浏览器**）；关闭时补发 `LastPageFrame` 再 close | 无 |
| 活动自动打开 | `SessionWorkspace` watch 到最后一条 `browser_navigate/act/snapshot/screenshot` 的 `tool.running` → `openBrowserLive(session, true)`；`browser_close` 清除 dismissed 标记 | 事件流已有这些工具事件 | 无（浏览器 tab 是用户自驱 wry WebView） |
| **历史轨迹**（步骤+截图） | 无独立回放；截图仅作为模型输入 | `browser_screenshot` 的 PNG base64 在 `ToolResult.Parts`，**stream/history 的 `tool.completed` 只带 `Output` 文本**（`turn_runner.go:756`），截图不落盘 | 无 |
| 帧持久化 | — | `BrowserFrame` 明确 ephemeral，仅进程内 `LastPageFrame` | — |

结论：实时预览可**零后端改动**落地；历史轨迹缩略图需要后端最小产物化改动；真·视频回放（scrub）需要帧环缓冲，列为可选 P3。

## 2. 目标与非目标

目标：
1. Native 能看 Agent 浏览器的**实时过程**（只读），chrome 与 Web 同语义（状态/URL/标题/只读）。
2. Native 能看**浏览器轨迹**：步骤列表（navigate/act/snapshot/screenshot/close）+ 截图缩略图 + 放大 + 与时间线回合联动。
3. 不违反 Native 布局不变量：后台活动**不默认抢面板**（Web 的自动打开做成偏好项）。

非目标：远程操控 Agent 浏览器（只读观察者）；容器/桌面预览；帧级视频回放（P3 可选）。

## 3. 架构与归属

```
ws /sessions/:id/browser/live ──► BrowserLiveClient（danmo-work/native/src/browser_live.rs）
   binary JPEG ─► FrameView（danmo-ui/danmo-image 新增：复用 TextureHandle 上传）
   text status ─► LiveStatus {state,url,title,error} ─► 浏览器面板 chrome 行
events(browser_*) ─► BrowserTrace模型（danmo-work）─► 步骤条 + 缩略图（danmo-image ImageView）
 shots REST ────────► 缩略图/放大（P2 后端产物引用）
```

归属边界（沿用 ui-layer-boundaries）：
- **danmo-ui**：`danmo-image` 增加 `FrameView`（纹理复用 + fit/zoom + 空/错误态插槽），纯像素流组件，不感知会话。
- **danmo-work**：ws 客户端、重连/退避、status 状态机、步骤模型、面板组合、自动打开偏好、与时间线联动。
- **后端（P2 最小改动）**：`browser_screenshot` 落盘 PNG 到 `data/browser-shots/<session>/<callId>.png`；`tool.completed` payload 增加 `artifacts:[{kind:"image",mime,url:"/api/v1/sessions/:id/browser-shots/:callId"}]`；新增只读 GET 该路径（校验会话归属）。history 同步保留引用（不内嵌 base64，避免 DB 膨胀）。

## 4. UI / 交互

浏览器面板顶部增加来源切换（Segmented，共享组件）：`我的浏览 | Agent 浏览器`。
- **我的浏览**：现有 wry WebViewPanel，实例保留不销毁。工具栏「批注元素」在页面内高亮选择元素（选中后页面保持压暗），面板内批注卡片写修改意图；列表可悬停回看、删除，或「填入输入框」把批注整理成给 Composer 的修改请求（本机操作，不经过 Agent 工具）。
- **Agent 浏览器**（live 模式）：
  - chrome 单行：状态点+文案（connecting/live/closed/error）、只读 Badge、页面标题/URL（truncate+tooltip）、重连按钮；与 Web Stage header 同语义，不画第二套 bar。
  - 视口：FrameView fit-window；无帧时 EmptyState（`等待 Agent 打开页面` / 错误文案）；closed 时显示最后一帧 + 「页面已关闭」Notice。
  - 底部**步骤条**（Collapse，默认展开当有步骤）：横向缩略图列表（P2 有截图的步骤）+ 无截图步骤显示图标+动作摘要；当前运行步骤 pulse dot；点击 → 放大 Dialog（ImageView zoom）+ 「定位回合」按钮 drill 时间线。
  - 步骤条数据：`tool.running/completed/error` 中 name ∈ {browser_navigate, browser_act, browser_snapshot, browser_screenshot, browser_close}；摘要取 input（url / action / ref）与 output 首行。
- **活动提示**：最后一条 browser 活动事件到达时，浏览器 tab 加活动点（TabMark::Dot）；偏好 `browser.auto_open_live`（默认 false）开启时才自动切到 live 模式（对齐 Web 行为可选）。`browser_close` 清 dismissed 语义沿用。
- 轨迹面板/检查器中 browser_* 工具行增加「预览」IconButton → 打开浏览器面板 live 模式并滚动到对应步骤。

状态机：`idle → connecting → live ⇄ reconnect(≤3, 1s*n) → closed/error`；切换会话/离开 live 模式即 disconnect（释放观察者名额）；面板关闭不保留连接。

## 5. 分期

- **P1（零后端改动）**：BrowserLiveClient + FrameView + live 模式 chrome + 活动点 + 偏好自动打开 + closed 末帧。回归：mock ws 服务喂 JPEG/状态帧的 headless 测试；kittest smoke（模式切换、状态文案、重连按钮）；preview 合成帧。
- **P2（后端最小产物化）**：截图落盘 + artifacts 引用 + GET；步骤条缩略图/放大/定位回合；history 回放旧会话轨迹。回归：api_live 截图产物 URL 可取；smoke 步骤点击联动。
- **P3（可选）**：服务端每会话帧环缓冲（最近 N 帧 + ts/url）+ REST 回放 scrub；仅当产品要「录像式」回看再立项。

## 6. 验证与风险

- 观察者并发上限 4：Native 多窗口/重复切换必须释放连接（disconnect 幂等 + 面板析构断连）。
- JPEG 解码失败/半帧：FrameView 保留上一帧 + 错误计数，不闪空。
- 纹理上传频率：live 帧率受后端 screencast 限制；FrameView 复用纹理，避免每帧新建 GPU 纹理。
- 不变量：默认不抢面板；live 只读（无输入注入）；wry 实例与 live 客户端互不干扰。
- headless 无法跑真实浏览器：P1 用 mock ws + 合成 JPEG；真实 Agent 浏览器路径留运行中手动验证并诚实记录。
## 7. P1 实施记录（评审后形态）

- 交互改为：Composer 上方「浏览器活动中」横幅（pulse dot + 页面标题 + chevron，整行可点、可访问 Button 名）→ 点击打开独立 `egui::Window`「浏览器预览」（Foreground 层、可拖拽/缩放、默认 760×560）。
- 窗口 chrome 单行：状态徽标（实时/连接中/已关闭/错误）+ 只读 Badge + 标题/URL + 重连；错误 Notice；closed 显示末帧 + Notice；无帧 EmptyState。
- 活动判定：事件流中 browser 活动晚于最后一次 browser_close（`browser_activity()`）；窗口打开且 ws live 时也显示横幅。
- 连接生命周期：窗口开 → connect（每会话观察者名额）；窗口关 → disconnect 释放；重连按钮 disconnect 后下一帧自动重连。
- 共享 `danmo-image::FrameView`：复用 TextureHandle（resolution 匹配则 set）、fit 居中、`allocate_rect` 占位（否则 Window 高度塌缩画面溢出）、帧计数可访问标签；解码失败保留上帧并计数。
- 回归：tests/browser_live.rs mock ws（status+JPEG 帧、frame_seq、disconnect）；smoke 横幅→窗口→实时帧→只读；preview browser-live.png。离线 demo 用渐变 JPEG（Rgb8 编码，Rgba8 会产空帧）。
- 踩坑：Window 默认 Middle 层低于审批 dock 的 Foreground Area → 设 Order::Foreground；egui 0.38 TextureHandle/ColorImage::size 已更名 resolution。

## 8. 状态条形态（评审后）

- 「Agent 运行中 / 浏览器活动中 / 当前步骤」不再放 Composer 内部，改为 Composer 卡片**上方**的悬浮状态条：共享 `StatusChip`（danmo-ui-egui/chip.rs）紧凑胶囊，宽度随内容、不贯穿。
- 视觉：28pt 高、8 圆角、bg_elevated + border_subtle 描边 + 近阴影悬浮；tone 点（运行中 pulse）+ Nav 标签 + Caption meta（截断 200pt）+ 可点 chip 的 chevron；hover 描边加强 + 手型光标；可点=Button 可访问角色，纯状态=Label。
- 组合：运行中 chip（meta=N 项待处理，pending-only 时 Warning 静态点）；浏览器 chip（pulse + 页面标题，点击开预览窗口）；当前步骤 chip（meta=done/total · 步骤，点击开计划面板）。
- 状态条高度计入 composer Area 实测高度 → 时间线底部预留自动包含，不遮内容。
- chip 内标签用 painter galley 绘制，避免与 response 可访问节点重名（kittest 双节点陷阱）。

## 9. Computer use（noVNC）同模式接入

- 状态 chip「Computer 活动中」（pulse + 几何 meta，如 1280×800）与 Browser chip 同排；点击开「桌面预览」窗口。
- 窗口内嵌 wry WebViewPanel 指向 `/environment/status` 的 novncUrl + `autoconnect=1&resize=scale&view_only=0`（可操作，对齐 Web DesktopPanel）；状态轮询 4s（仅窗口开或 computer 活动时）；无 novncUrl 时 Notice 说明 desktop profile 未就绪；关窗销毁 webview。
- 活动判定：computer 工具 running，或本回合已驱动过桌面且回合运行中。
- 窗口尺寸：`fit_window_size(w,h,screen)` = 期望尺寸按屏幕 85% 缩放、不上采样；Computer 用桌面几何（默认 1280×800），Browser 默认 960×640；min_size 分别 640×480 / 420×320，可拖拽缩放。
- 回归：smoke computer_activity_chip_opens_desktop_window；preview computer-window.png（headless wry 内容空白属预期，真实应用显示 noVNC）。
- 已知：kittest 对 composer 工具栏两个断言改用 click_accesskit（入场滑动动画下指针陈旧矩形 flaky）；产品命中逻辑未改。composer Area 保持 Foreground（降 Middle 会被后创建的同层时间线 ScrollArea 盖住指针）。
