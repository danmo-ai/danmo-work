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
