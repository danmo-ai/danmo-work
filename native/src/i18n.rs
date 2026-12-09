//! Minimal locale layer: Chinese source strings are the keys; English
//! translations live in `EN`. Default locale is zh so existing behaviour and
//! tests are unchanged; settings › general switches to en.

use std::cell::Cell;

thread_local! {
    static LOCALE: Cell<u8> = const { Cell::new(0) };
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Locale {
    Zh,
    En,
}

pub fn set_locale(locale: Locale) {
    LOCALE.with(|cell| cell.set(if locale == Locale::En { 1 } else { 0 }));
}

pub fn locale() -> Locale {
    let value = LOCALE.with(|cell| cell.get());
    if value == 1 {
        Locale::En
    } else {
        Locale::Zh
    }
}

const EN: &[(&str, &str)] = &[
    ("专家团", "Experts"),
    ("技能库", "Skills"),
    ("连接器", "Connectors"),
    ("文档", "Documents"),
    ("概览", "Overview"),
    ("提示词", "Prompt"),
    ("工具", "Tools"),
    ("暂无技能", "No skills"),
    ("暂无知识库", "No knowledge bases"),
    ("暂无工具", "No tools"),
    ("暂无连接器", "No connectors"),
    ("市场暂无该类型条目", "No market entries of this kind"),
    ("无绑定", "No bindings"),
    ("安装", "Install"),
    ("已安装", "Installed"),
    ("新建专家", "New expert"),
    ("新建连接器", "New connector"),
    ("添加提供商", "Add provider"),
    ("添加工具", "Add tool"),
    ("添加连接器", "Add connector"),
    ("专家 ID", "Expert ID"),
    ("显示名称", "Display name"),
    ("模式", "Mode"),
    ("最大步数", "Max steps"),
    ("人设", "Persona"),
    ("系统提示词", "System prompt"),
    ("能力摘要", "Capabilities"),
    ("可协作专家", "Collaboratable experts"),
    ("暂无可协作专家", "No collaboratable experts"),
    ("启用专家协作", "Enable delegation"),
    ("内置工具", "Builtin tools"),
    ("连接器（MCP）", "Connectors (MCP)"),
    ("内置技能", "Builtin skills"),
    ("用户技能", "User skills"),
    ("主专家", "Primary"),
    ("编码协作", "Coding"),
    ("调研与自动化", "Research"),
    ("职场文档", "Office"),
    ("创作", "Creative"),
    ("其他", "Other"),
    ("已启用", "Enabled"),
    ("未启用", "Disabled"),
    ("协作", "Delegates"),
    ("不协作", "No delegation"),
    ("章节", "Sections"),
    ("文内搜索", "Search in doc"),
    ("上一处", "Previous"),
    ("下一处", "Next"),
    ("处匹配", "matches"),
    ("跟随全局默认", "Follow global default"),
    ("知识库设置", "Base settings"),
    ("本地", "Local"),
    ("市场", "Market"),
    ("进行中", "Active"),
    ("已暂停", "Paused"),
    ("全部", "All"),
    ("组件", "Components"),
    ("新会话", "New session"),
    ("收起侧栏", "Collapse sidebar"),
    ("展开侧栏", "Expand sidebar"),
    ("展开并搜索", "Expand and search"),
    ("搜索会话或项目", "Search sessions or projects"),
    ("树", "Tree"),
    ("看板", "Board"),
    ("新建项目", "New project"),
    ("设置", "Settings"),
    ("模块", "Modules"),
    ("命令面板", "Command palette"),
    ("刷新会话", "Refresh sessions"),
    ("计划", "Plan"),
    ("文件", "Files"),
    ("记忆", "Memory"),
    ("表格", "Tables"),
    ("变更", "Changes"),
    ("终端", "Terminal"),
    ("轨迹", "Trajectory"),
    ("检查器", "Inspector"),
    ("添加图片", "Add image"),
    ("发送", "Send"),
    ("加入队列", "Queue"),
    ("专家", "Experts"),
    ("取消运行", "Cancel run"),
    ("继续运行", "Resume"),
    ("复制会话 ID", "Copy session ID"),
    ("下载回合日志", "Download turn log"),
    ("创建快照", "Create snapshot"),
    ("返回全部回合", "Back to all turns"),
    ("上一层", "Up one level"),
    ("查看专家工作", "View expert work"),
    ("新建知识库", "New base"),
    ("新建文档", "New doc"),
    ("编辑文档", "Edit doc"),
    ("删除文档", "Delete doc"),
    ("编辑知识库", "Edit base"),
    ("删除知识库", "Delete base"),
    ("新建技能", "New skill"),
    ("编辑技能", "Edit skill"),
    ("删除技能", "Delete skill"),
    ("新建服务", "New server"),
    ("编辑服务", "Edit server"),
    ("删除服务", "Delete server"),
    ("新建 Agent", "New agent"),
    ("编辑 Agent", "Edit agent"),
    ("删除 Agent", "Delete agent"),
    ("新建自动化", "New automation"),
    ("新建行", "New row"),
    ("编辑行", "Edit row"),
    ("删除行", "Delete row"),
    ("提交", "Commit"),
    ("清屏", "Clear"),
    ("重连", "Reconnect"),
    ("浏览…", "Browse…"),
    ("选择文件…", "Choose file…"),
    ("取消", "Cancel"),
    ("保存", "Save"),
    ("创建", "Create"),
    ("删除", "Delete"),
    ("编辑", "Edit"),
    ("重置", "Reset"),
    ("启用", "Enable"),
    ("停用", "Disable"),
    ("立即运行", "Run now"),
    ("返回文件列表", "Back to files"),
    ("返回表格列表", "Back to tables"),
    ("返回用量列表", "Back to usage"),
    ("用量", "Usage"),
    ("知识库", "Knowledge"),
    ("技能", "Skills"),
    ("插件", "Plugins"),
    ("自动化", "Automations"),
    ("模型服务", "Providers"),
    ("通用", "General"),
    ("添加模型服务", "Add provider"),
    ("名称", "Name"),
    ("描述", "Description"),
    ("标题", "Title"),
    ("内容", "Content"),
    ("提交信息", "Commit message"),
    ("已连接", "Connected"),
    ("未连接", "Disconnected"),
    ("工作区干净", "Working tree clean"),
    ("语言", "Language"),
    ("中文", "Chinese"),
    ("英文", "English"),
    ("AI 审查", "AI review"),
    (
        "Agent 通过 memory_update 写入后会出现在这里。",
        "Memories written by agents via memory_update appear here.",
    ),
    (
        "Agent 通过 table_upsert 写入后会出现在这里。",
        "Rows written by agents via table_upsert appear here.",
    ),
    ("Diff 不可用", "Diff unavailable"),
    ("Diff 已截断", "Diff truncated"),
    ("Git 不可用", "Git unavailable"),
    ("JSON 无效", "Invalid JSON"),
    (
        "Plan Mode 中让 Agent 调用 create_plan 后，计划会显示在这里。",
        "Plans appear here once the agent calls create_plan in Plan Mode.",
    ),
    (
        "事件到达后会按回合分组显示。",
        "Events are grouped by turn as they arrive.",
    ),
    ("二进制文件", "Binary file"),
    ("会话", "Sessions"),
    ("元数据", "Metadata"),
    ("加载失败", "Load failed"),
    (
        "发送第一条消息后，这里会按回合列出事件。",
        "Send the first message to list events by turn.",
    ),
    ("后端", "Backend"),
    ("后端请求失败", "Backend request failed"),
    (
        "启动后端后刷新，或在 Web 中创建专家。",
        "Start the backend and refresh, or create experts in Web.",
    ),
    (
        "启动后端后点击刷新，或先在 Web UI 创建会话。",
        "Start the backend and refresh, or create a session in the Web UI.",
    ),
    (
        "在 Web 设置中添加 provider 后，这里会自动出现。",
        "Providers added in Web settings appear here.",
    ),
    ("审批请求缺少 id", "Approval request missing id"),
    ("开始一个新会话", "Start a new session"),
    ("当前会话没有关联项目。", "This session has no project."),
    (
        "当前只预览文本与 Markdown 文件。",
        "Only text and Markdown files are previewed.",
    ),
    ("待发送队列", "Pending queue"),
    (
        "打开会话后刷新，或确认项目是一个 git 仓库。",
        "Open a session and refresh, or check the project is a git repo.",
    ),
    ("文件变更", "File changes"),
    ("新会话还没有轨迹", "No trajectory yet"),
    ("无法添加附件", "Cannot add attachment"),
    ("未跟踪文件", "Untracked file"),
    ("模型", "Model"),
    ("没有可显示的内容", "Nothing to display"),
    ("版本", "Version"),
    ("状态", "Status"),
    ("目录为空", "Empty directory"),
    ("终端需要项目", "Terminal needs a project"),
    (
        "给 Danmo 发消息，⌘Enter 发送",
        "Message Danmo, ⌘Enter to send",
    ),
    ("该专家回合还没有事件", "No events in this expert turn yet"),
    (
        "该文件尚未加入 git，diff 显示的是完整内容。",
        "File not tracked by git; diff shows full content.",
    ),
    (
        "该文件没有可显示的文本 diff。",
        "No textual diff for this file.",
    ),
    ("读取 diff 失败", "Failed to read diff"),
    ("读取 git 状态失败", "Failed to read git status"),
    ("读取文件失败", "Failed to read file"),
    ("读取模型配置失败", "Failed to read model configs"),
    ("读取目录失败", "Failed to read directory"),
    ("读取表格失败", "Failed to read tables"),
    ("读取表格行失败", "Failed to read table rows"),
    ("读取记忆失败", "Failed to read memories"),
    ("返回全部回合查看上下文。", "Back to all turns for context."),
    ("还没有 Agent", "No agents yet"),
    ("还没有业务表", "No tables yet"),
    ("还没有会话", "No sessions yet"),
    ("还没有变更", "No changes yet"),
    ("还没有模型服务", "No providers yet"),
    ("还没有计划", "No plan yet"),
    ("还没有记忆", "No memories yet"),
    ("还没有轨迹", "No trajectory yet"),
    ("这张表还没有行", "No rows in this table"),
    ("连接", "Connection"),
    (
        "选择左侧会话，或刷新以读取后端数据。",
        "Select a session on the left, or refresh.",
    ),
    ("项目", "Project"),
    ("还没有知识库", "No bases yet"),
    ("暂无自动化", "No automations"),
    ("选择或新建文档", "Select or create a document"),
    ("选择技能", "Select a skill"),
    ("选择专家", "Select an expert"),
    ("选择连接器", "Select a connector"),
    ("选择插件", "Select a plugin"),
    ("选择或新建自动化", "Select or create an automation"),
    (
        "点击「新建知识库」创建第一个。",
        "Create your first base with New base.",
    ),
    ("这个知识库还没有文档", "No docs in this base"),
    (
        "点击「新建文档」写入第一篇 Markdown。",
        "Write your first Markdown with New doc.",
    ),
];

pub fn tr(zh: &'static str) -> &'static str {
    if locale() == Locale::Zh {
        return zh;
    }
    for (key, value) in EN {
        if *key == zh {
            return value;
        }
    }
    zh
}

#[macro_export]
macro_rules! t {
    ($zh:literal) => {
        $crate::i18n::tr($zh)
    };
}
