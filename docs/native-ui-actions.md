# Native UI 动作与按钮映射

规范来源：`danmo-ui/docs/design-system.md` §4.2 Button 与 §4.2.1 产品页动作规范（宿主）。
本文记录 danmo-work Native 的落地约定；组件令牌与尺寸以 danmo-ui 为准，产品语义留在本仓库。

## 1. 代码入口

- 公共构建器：`native/src/widgets/actions.rs`
  - `page_action` / `page_back`：页面级头部 28px ghost（返回带 `Icon::ChevronLeft`）。
  - `row_action` / `row_danger`：列表、卡片、面板工具条的 24px 图标动作，label 同时是可访问名称与默认 tooltip。
  - `dialog_footer`：弹窗右对齐 footer（取消在左、primary 在右，支持 disabled/loading/danger）。
- 模块页：`page_shell` 使用 `page_action`/`page_back`；`bottom_bar` 只接收 28px 动作并接收 `Option<Keybinding>`；`list_header` 使用 `row_action(Icon::Plus, ..)`。
- 面板工具条：图标动作统一 `row_action`/`row_danger`；主要文字动作（提交、新建行、保存文档）保持 24px；终端「重连」为 Refresh 图标 + tooltip，「清屏」为文字 Secondary。
- 自绘控件：`tab_chip` 关闭按钮在悬停或聚焦时显示，可聚焦 + Enter/Space + tooltip；`caption_button` 有焦点环、Enter/Space 与 tooltip；`theme_picker` 使用与 Select 一致的 28px 边框触发器，支持 Enter/Space 打开、方向键/Home/End 移动、Enter 确认、Escape 关闭并归还焦点；`plan_disclosure`/`plan_expand_toggle` 使用 2px 焦点环。

## 2. 动作矩阵

| 动作 | 形式 | 尺寸 | 位置 | 说明 |
| --- | --- | --- | --- | --- |
| 返回会话 | Ghost + ChevronLeft + 文字 | 28 | 页面 header 右侧动作区最左 | 模块页与设置页一致 |
| 刷新（页面级） | Ghost + 文字 | 28 | 页面 header 最右 | 对象级刷新用图标 + tooltip「刷新 X」 |
| 刷新/复制/关闭/更多（面板工具条） | 图标 + tooltip | 24 | 面板 header 右侧 | 使用 `row_action` |
| 删除（持久对象） | Danger（可带 Trash 图标） | 28（底栏/卡片行内按所在区域） | 表单底栏最左或卡片操作组 | 必须确认：`confirm()` 或行内确认；provider 删除使用确认弹窗 |
| 删除/清空（临时队列/未保存行） | Danger 图标或 text | 24 | 行内 | 不影响持久数据，可直接执行 |
| 保存/提交/创建 | Primary | 28 | 底栏或标题右侧最右 | 同屏只保留一个主保存入口 |
| 新建 X | Primary/Secondary/列表头 Plus | 空态 28，列表头 24 | 空态居中或列表/页面 header 右侧 | 持久对象用「新建 X」 |
| 添加 X | Secondary/Ghost | 28 或 24 | 对象所在卡片/表单 | 附属项/账号用「添加 X」 |
| 移除（chip/附件/绑定） | Ghost 图标（Close）或文字 | 24 / 28 | 行内末尾 | 不删除持久对象 |
| 查找上一处/下一处 | ArrowUp/ArrowDown 图标 + tooltip | 24 | 查找行末尾 | 终端、知识库一致 |
| 发送 / 停止 | 主槽位图标按钮 | 32 | Composer 右下角 | 运行中只在 Composer 停止；会话 header 不重复 |

## 3. 文案与 i18n

- 所有按钮 label、tooltip、弹窗标题/按钮、toast 与主要表单提示都通过 `t!` / `crate::i18n::tr`；中文为源键，`native/src/i18n.rs` 的 EN 表必须有对应英文。
- 带占位符的翻译模板用 `crate::i18n::fill(template, &[(key, value)])`（`""` 表示 `{}`）；不使用 `format!(t!(...))`（Rust 要求格式串为字面量）。
- 术语：新建 X（持久对象）/ 添加 X（附属项或账号）/ 删除 X（持久数据）/ 移除（chip、附件、绑定）/ 刷新（页面级）/ 刷新 X（对象级）/ 停止（运行中任务）。
- 快捷键提示统一 `Keybinding::current_platform()`；底栏chip 与 tooltip 均使用平台文本。
- Hover 预览、键盘高亮等状态使用 `RowActive` / `SurfaceInset` 令牌；不使用裸色值。
- 标题栏右侧的命令面板与右面板开关放入 `ToolbarGroup`（可访问名称「视图」）；主操作「新会话」留在组外。
- 侧栏会话行使用 `ListRow::sidebar(true)`；设置导航行同样走侧栏样式。
- 搜索与筛选输入使用 `TextInput::search(true)`。

## 4. 校验

- `cargo test --manifest-path native/Cargo.toml --test design_guard`
  - 按钮 label 不得有未包装的裸中文；
  - 不得使用 `‹` 字符代替 `Icon::ChevronLeft`；
  - 24px 图标按钮必须使用 `row_action`/`row_danger`；
  - `bottom_bar` 内不得出现 `ControlSize::Small`；
  - 所有 UI 使用的 `t!/tr` 键必须在 `i18n.rs` 有英文条目。
- `cargo test --manifest-path native/Cargo.toml`：含英文 locale 按钮断言、外观页只保留配色方案断言、提供商删除确认断言。
- 视觉：渲染 `native/tests/preview.rs` 的非 live 预览并检查；本轮已核对主界面、设置、审批与模块预览。
- 改 `danmo-ui` 后另跑其 fmt/clippy/tests、a11y golden、`kit_diff`（ignored）与 wasm check。
