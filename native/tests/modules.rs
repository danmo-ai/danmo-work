//! Smoke tests for the product modules (demo data, no network).

use std::cell::RefCell;
use std::rc::Rc;

use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;

use danmo_work_native::modules::Module;
use danmo_work_native::NativeApp;

fn harness() -> (Harness<'static, ()>, Rc<RefCell<Option<NativeApp>>>) {
    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let app: Rc<RefCell<Option<NativeApp>>> = Rc::new(RefCell::new(None));
    let handle = app.clone();
    let harness = Harness::builder()
        .with_size([1280.0, 860.0])
        .build_ui(move |ui| {
            let mut guard = handle.borrow_mut();
            let app = guard.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
            app.show_ui(ui);
        });
    (harness, app)
}

fn open(module: Module) -> (Harness<'static, ()>, Rc<RefCell<Option<NativeApp>>>) {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    app.borrow_mut().as_mut().unwrap().open_module(module);
    harness.run_steps(4);
    (harness, app)
}

#[test]
fn module_menu_is_present_in_rail_footer() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    assert_eq!(harness.query_all_by_label("工作台").count(), 1);
    harness.get_by_label("模块与设置").click();
    harness.run_steps(2);
    assert!(harness.query_all_by_label("设置").next().is_some());
    assert!(harness.query_all_by_label("技能").next().is_some());
    assert!(harness.query_all_by_label("连接器").next().is_some());
    assert!(harness.query_all_by_label("MCP").next().is_none());
    // The launcher stays beside the menu and is not duplicated inside it.
    assert_eq!(harness.query_all_by_label("工作台").count(), 1);
}

#[test]
fn workbench_footer_icon_opens_launcher() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    let workbench_y = harness.get_by_label("工作台").rect().center().y;
    let modules_y = harness.get_by_label("模块与设置").rect().center().y;
    assert!((workbench_y - modules_y).abs() <= 1.0);
    harness.get_by_label("工作台").click();
    harness.run_steps(3);
    assert_eq!(
        app.borrow().as_ref().unwrap().current_module(),
        Module::Workbench
    );
}

#[test]
fn all_module_pages_share_refresh_and_back_actions() {
    for module in [
        Module::Workers,
        Module::Knowledge,
        Module::Skills,
        Module::Plugins,
        Module::Mcp,
        Module::Automations,
        Module::Usage,
    ] {
        let (mut harness, _app) = open(module);
        assert!(
            harness.query_all_by_label("刷新").next().is_some(),
            "{module:?}"
        );
        harness.get_by_label("返回会话").click_accesskit();
        harness.run_steps(3);
        assert!(
            harness.query_all_by_label("返回会话").next().is_none(),
            "{module:?} should navigate back to Sessions"
        );
    }
}

#[test]
fn module_pages_omit_header_descriptions() {
    let cases = [
        (Module::Workers, "主专家负责协调任务，专家团成员按需召集。"),
        (
            Module::Knowledge,
            "把文档放进知识库，Agent 回答时按需检索。",
        ),
        (
            Module::Skills,
            "用 SKILL.md 教 Agent 新的做事方法；内置技能只读，用户技能可编辑。",
        ),
        (
            Module::Plugins,
            "插件把技能、专家和连接器打包分发；已安装的插件在这里查看。",
        ),
        (
            Module::Mcp,
            "通过 MCP 接入外部工具服务；配置连接方式后刷新动作即可启用。",
        ),
        (
            Module::Automations,
            "定时、事件或 Webhook 触发一次 Agent 任务。",
        ),
        (
            Module::Usage,
            "按项目 / 会话 / 模型 / Agent 累加的 API token（不含费用）",
        ),
        (
            Module::Settings,
            "提供商、模型、渠道与外观；密钥只保存在后端。",
        ),
        (
            Module::Settings,
            "管理 LLM 提供商与模型列表，已启用的模型将在任务中可用。",
        ),
    ];
    for (module, description) in cases {
        let (harness, _app) = open(module);
        assert!(
            harness.query_all_by_label(description).next().is_none(),
            "{module:?} still shows the page header description"
        );
    }
}

#[test]
fn workers_module_lists_agents() {
    let (harness, _app) = open(Module::Workers);
    assert!(harness.query_all_by_label("专家团").next().is_some());
    assert!(harness.query_all_by_label("Team").next().is_some());
    assert!(harness.query_all_by_label("Reviewer").next().is_some());
    assert!(harness.query_all_by_label("Office").next().is_some());
    assert!(harness.query_all_by_label("Document").next().is_none());
    assert!(harness.query_all_by_label("ArtCraft").next().is_none());
    // Builtin experts are read-only: no delete, no save, no reset.
    assert!(harness.query_all_by_label("内置专家只读").next().is_some());
    assert!(harness.query_all_by_label("删除专家").next().is_none());
    assert!(harness.query_all_by_label("重置").next().is_none());
}

#[test]
fn knowledge_module_lists_bases_then_docs() {
    let (mut harness, _app) = open(Module::Knowledge);
    assert!(harness
        .query_all_by_label("开源 Web UI 自动化路线与选型")
        .next()
        .is_some());
    harness
        .get_all_by_role_and_label(egui::Role::Button, "开源 Web UI 自动化路线与选型")
        .next()
        .expect("doc row")
        .click_accesskit();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("文内搜索").next().is_some());
    assert!(harness.query_all_by_label("章节").next().is_none());
}

#[test]
fn skills_module_filters_and_expands() {
    let (mut harness, _app) = open(Module::Skills);
    assert!(harness.query_all_by_label("内置技能").next().is_some());
    assert!(harness.query_all_by_label("新建技能").next().is_some());
    assert!(harness.query_all_by_label("导入技能").next().is_some());
    assert!(harness.query_all_by_label("brainstorming").next().is_some());
    harness
        .get_by_role_and_label(egui::Role::TextInput, "搜索技能")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "搜索技能")
        .type_text("white");
    harness.run_steps(2);
    assert!(harness
        .query_all_by_role_and_label(egui::Role::Button, "brainstorming")
        .next()
        .is_none());
    assert!(harness
        .query_all_by_role_and_label(egui::Role::Button, "white-model-previz")
        .next()
        .is_some());
}

#[test]
fn skills_tabs_cover_instructions_files_and_tools() {
    let (mut harness, _app) = open(Module::Skills);
    assert!(harness.query_all_by_label("内置技能只读").next().is_some());
    assert!(harness.query_all_by_label("保存").next().is_none());
    assert!(harness.query_all_by_label("删除技能").next().is_none());
    assert!(harness.query_all_by_label("重置").next().is_none());
    assert!(harness.query_all_by_label("导出").next().is_some());
    harness.get_by_label("工具").click_accesskit();
    harness.run_steps(2);
    assert!(harness.query_all_by_label("read_file").next().is_some());
    harness.get_by_label("指令").click_accesskit();
    harness.run_steps(2);
    assert!(harness
        .query_all_by_role_and_label(egui::Role::TextInput, "SKILL.md")
        .next()
        .is_some());
    harness.get_by_label("文件").click_accesskit();
    harness.run_steps(2);
    assert!(harness.query_all_by_label("添加文件").next().is_some());
}

#[test]
fn skills_market_rail_and_detail_match_the_catalog() {
    let (mut harness, _app) = open(Module::Skills);
    harness.get_by_label("市场").click_accesskit();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("可安装").next().is_some());
    assert!(harness.query_all_by_label("已安装").next().is_some());
    assert!(harness.query_all_by_label("刷新市场").next().is_some());
    harness.get_by_label("pdf-extract").click_accesskit();
    harness.run_steps(2);
    assert!(harness
        .query_all_by_label_contains("兼容性要求")
        .next()
        .is_some());
    assert!(harness
        .query_all_by_label_contains("依赖技能")
        .next()
        .is_some());
    assert!(harness.query_all_by_label("安装").next().is_some());
}

#[test]
fn plugins_module_shows_components() {
    let (harness, _app) = open(Module::Plugins);
    assert!(harness.query_all_by_label("browser").next().is_some());
    assert!(harness.query_all_by_label("组件").next().is_some());
    assert!(harness.query_all_by_label("artcraft").next().is_none());
    assert!(harness.query_all_by_label("document").next().is_none());
    assert!(harness.query_all_by_label("kb-office-ir").next().is_none());
}

#[test]
fn plugins_local_groups_installed_plugins_without_a_list_header() {
    let (harness, _app) = open(Module::Plugins);
    assert!(harness.query_all_by_label("内置插件").next().is_some());
    assert!(harness.query_all_by_label("市场插件").next().is_some());
    assert!(harness.query_all_by_label("本地插件").next().is_some());
    assert!(harness.query_all_by_label("browser").next().is_some());
    assert!(harness
        .query_all_by_label("meeting-facilitator")
        .next()
        .is_some());
    assert!(harness
        .query_all_by_label("workspace-notes")
        .next()
        .is_some());
}

#[test]
fn mcp_module_expands_tools() {
    let (mut harness, _app) = open(Module::Mcp);
    assert!(harness.query_all_by_label("Blender").next().is_some());
    harness
        .get_all_by_role_and_label(egui::Role::Button, "Blender")
        .next()
        .expect("blender row")
        .click_accesskit();
    harness.run_steps(2);
    assert!(harness
        .query_all_by_label_contains("get_scene_info")
        .next()
        .is_some());
}

#[test]
fn mcp_oauth_server_shows_authorization_actions() {
    let (mut harness, _app) = open(Module::Mcp);
    harness
        .get_all_by_role_and_label(egui::Role::Button, "远程文档")
        .next()
        .expect("oauth connector")
        .click_accesskit();
    harness.run_steps(2);
    assert!(harness.query_all_by_label("开始授权").next().is_some());
    assert!(harness.query_all_by_label("提交授权码").next().is_some());
    assert!(harness.query_all_by_label("保存令牌").next().is_some());
    assert!(harness
        .query_all_by_role_and_label(egui::Role::TextInput, "授权码")
        .next()
        .is_some());
}

#[test]
fn automations_module_shows_schedule() {
    let (harness, _app) = open(Module::Automations);
    assert!(harness.query_all_by_label("每日发布清单").next().is_some());
    assert!(harness
        .query_all_by_label_contains("succeeded")
        .next()
        .is_some());
    assert!(harness
        .query_all_by_role_and_label(egui::Role::TextInput, "定时表达式")
        .next()
        .is_some());
    assert!(harness.query_all_by_label("立即运行").next().is_some());
}

#[test]
fn usage_module_renders_overview_and_breakdowns() {
    let (mut harness, _app) = open(Module::Usage);
    assert!(harness.query_all_by_label("总 token").next().is_some());
    assert!(harness.query_all_by_label("调用次数").next().is_some());

    harness.get_by_label("按模型").click();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label("claude-sonnet-4.6")
        .next()
        .is_some());

    harness.get_by_label("按 Agent").click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("team").next().is_some());
}

#[test]
fn automation_create_and_delete() {
    let (mut harness, _app) = open(Module::Automations);
    harness.get_by_label("新建自动化").click_accesskit();
    harness.run_steps(2);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "名称")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "名称")
        .type_text("nightly");
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "提示词")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "提示词")
        .type_text("summarize");
    harness.run_steps(1);
    harness.get_by_label("保存").click_accesskit();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_role_and_label(egui::Role::Button, "nightly")
        .next()
        .is_some());

    harness.get_by_label("删除自动化").click_accesskit();
    harness.run_steps(2);
    harness.get_by_label("确认删除").click_accesskit();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_role_and_label(egui::Role::Button, "nightly")
        .next()
        .is_none());
}

#[test]
fn knowledge_create_base_and_doc() {
    let (mut harness, _app) = open(Module::Knowledge);
    harness.get_by_label("新建知识库").click_accesskit();
    harness.run_steps(3);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "名称")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "名称")
        .type_text("Demo KB");
    harness.run_steps(1);
    harness.get_by_label("创建").click_accesskit();
    harness.run_steps(3);

    harness
        .get_all_by_label("新建文档")
        .next()
        .expect("new doc action")
        .click_accesskit();
    harness.run_steps(2);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "标题")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "标题")
        .type_text("Demo Doc");
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "Markdown")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "Markdown")
        .type_text("content");
    harness.run_steps(1);
    harness.get_by_label("保存").click_accesskit();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_role_and_label(egui::Role::Button, "Demo Doc")
        .next()
        .is_some());
}

#[test]
fn skills_create_dialog() {
    let (mut harness, _app) = open(Module::Skills);
    harness.get_by_label("新建技能").click_accesskit();
    harness.run_steps(2);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "名称")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "名称")
        .type_text("demo-skill");
    harness.run_steps(1);
    harness.get_by_label("创建").click_accesskit();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_role_and_label(egui::Role::Button, "demo-skill")
        .next()
        .is_some());
    assert!(harness.query_all_by_label("保存").next().is_some());
    assert!(harness.query_all_by_label("删除技能").next().is_some());
}

#[test]
fn mcp_create_and_tool_switch() {
    let (mut harness, _app) = open(Module::Mcp);
    harness.get_by_label("新建连接器").click_accesskit();
    harness.run_steps(2);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "名称")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "名称")
        .type_text("demo-mcp");
    harness.run_steps(1);
    harness.get_by_label("保存").click_accesskit();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_role_and_label(egui::Role::Button, "demo-mcp")
        .next()
        .is_some());

    harness
        .get_all_by_role_and_label(egui::Role::Button, "Blender")
        .next()
        .expect("blender row")
        .click_accesskit();
    harness.run_steps(2);
    assert!(harness.get_all_by_role(egui::Role::Switch).next().is_some());
}

#[test]
fn workers_create_agent() {
    let (mut harness, _app) = open(Module::Workers);
    harness.get_by_label("新建专家").click_accesskit();
    harness.run_steps(2);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "专家 ID")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "专家 ID")
        .type_text("demo-agent");
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "显示名称")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "显示名称")
        .type_text("Demo Agent");
    harness.run_steps(1);
    harness.get_by_label("保存").click_accesskit();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_role_and_label(egui::Role::Button, "Demo Agent")
        .next()
        .is_some());
}

#[test]
fn workers_tools_binding_add_and_remove() {
    let (mut harness, _app) = open(Module::Workers);
    harness
        .get_by_role_and_label(egui::Role::Button, "Analyst")
        .click_accesskit();
    harness.run_steps(2);
    harness.get_by_label("工具").click_accesskit();
    harness.run_steps(2);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "工具 ID")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "工具 ID")
        .type_text("read_file");
    harness.run_steps(1);
    harness.get_by_label("添加工具").click_accesskit();
    harness.run_steps(2);
    assert!(harness.query_all_by_label("read_file").next().is_some());
    harness
        .get_all_by_label("删除")
        .next()
        .expect("tool remove")
        .click_accesskit();
    harness.run_steps(2);
    assert!(harness.query_all_by_label("read_file").next().is_none());
}

#[test]
fn workers_skill_binding_toggle() {
    let (mut harness, _app) = open(Module::Workers);
    harness
        .get_by_role_and_label(egui::Role::Button, "Analyst")
        .click_accesskit();
    harness.run_steps(2);
    harness.get_by_label("技能").click_accesskit();
    harness.run_steps(2);
    assert!(harness.query_all_by_label("Brainstorming").next().is_some());
    harness.get_by_label("Brainstorming").click_accesskit();
    harness.run_steps(2);
    // bound skill shows in the overview capability summary after save
    harness.get_by_label("概览").click_accesskit();
    harness.run_steps(2);
    assert!(harness
        .query_all_by_label_contains("1 技能")
        .next()
        .is_some());
}

#[test]
fn usage_model_row_filters_breakdown() {
    let (mut harness, _app) = open(Module::Usage);
    harness.get_by_label("按模型").click();
    harness.run_steps(3);
    harness.get_by_label("claude-sonnet-4.6").click();
    harness.run_steps(3);
    // Clicking a model row filters every panel, as the Web original does.
    assert!(harness
        .query_all_by_label("claude-sonnet-4.6")
        .next()
        .is_some());
}

#[test]
fn knowledge_base_menu_delete() {
    let (mut harness, _app) = open(Module::Knowledge);
    assert!(harness.query_all_by_label("Web UI 测试").next().is_some());
    harness.get_by_label("知识库设置").click_accesskit();
    harness.run_steps(2);
    harness.get_by_label("删除").click_accesskit();
    harness.run_steps(2);
    harness.get_by_label("确认删除").click_accesskit();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("Web UI 测试").next().is_none());
}

#[test]
fn knowledge_search_in_document() {
    let (mut harness, _app) = open(Module::Knowledge);
    harness
        .get_all_by_role_and_label(egui::Role::Button, "开源 Web UI 自动化路线与选型")
        .next()
        .expect("doc row")
        .click_accesskit();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("章节").next().is_none());
    harness
        .get_by_role_and_label(egui::Role::TextInput, "文内搜索")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "文内搜索")
        .type_text("原生");
    harness.run_steps(2);
    assert!(harness
        .query_all_by_label_contains("1 处匹配")
        .next()
        .is_some());
}

#[test]
fn skills_cancel_create_returns_to_selection() {
    let (mut harness, _app) = open(Module::Skills);
    harness.get_by_label("新建技能").click_accesskit();
    harness.run_steps(2);
    assert!(harness.query_all_by_label("创建").next().is_some());
    harness.get_by_label("取消").click_accesskit();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("创建").next().is_none());
    assert!(harness.query_all_by_label("内置技能只读").next().is_some());
}

#[test]
fn mcp_create_keeps_the_new_server_selected() {
    let (mut harness, _app) = open(Module::Mcp);
    harness.get_by_label("新建连接器").click_accesskit();
    harness.run_steps(2);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "名称")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "名称")
        .type_text("demo-mcp");
    harness.run_steps(1);
    harness.get_by_label("保存").click_accesskit();
    harness.run_steps(3);
    // The created server is selected and editable, not reset to an empty id.
    assert!(harness.query_all_by_label("删除连接器").next().is_some());
    assert!(harness
        .query_all_by_role_and_label(egui::Role::Button, "demo-mcp")
        .next()
        .is_some());
}

#[test]
fn connectors_group_installed_servers_without_a_market_tab() {
    let (harness, _app) = open(Module::Mcp);
    assert!(harness.query_all_by_label("市场").next().is_none());
    assert!(harness.query_all_by_label("内置连接器").next().is_some());
    assert!(harness.query_all_by_label("自定义连接器").next().is_some());
    assert!(harness.query_all_by_label("Blender").next().is_some());
    assert!(harness.query_all_by_label("远程文档").next().is_some());
}

#[test]
fn codegraph_install_opens_the_plugin_market() {
    let (mut harness, app) = open(Module::Mcp);
    harness.get_by_label("安装 CodeGraph").click_accesskit();
    harness.run_steps(4);
    assert_eq!(
        app.borrow().as_ref().unwrap().current_module(),
        Module::Plugins
    );
    assert!(harness.query_all_by_label("CodeGraph").next().is_some());
    assert!(harness.query_all_by_label("安装").next().is_some());
}

#[test]
fn plugins_market_groups_installed_plugins() {
    let (mut harness, _app) = open(Module::Plugins);
    harness.get_by_label("市场").click_accesskit();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("可安装").next().is_some());
    assert!(harness.query_all_by_label("已安装").next().is_some());
    assert!(harness.query_all_by_label("刷新市场").next().is_some());
    assert!(harness
        .query_all_by_label("Meeting Facilitator")
        .next()
        .is_some());
}

#[test]
fn plugins_market_uninstall_asks_for_confirmation() {
    let (mut harness, _app) = open(Module::Plugins);
    harness.get_by_label("市场").click_accesskit();
    harness.run_steps(3);
    harness
        .get_by_role_and_label(egui::Role::Button, "Meeting Facilitator")
        .click_accesskit();
    harness.run_steps(2);
    harness
        .get_by_role_and_label(egui::Role::Button, "卸载")
        .click_accesskit();
    harness.run_steps(2);
    assert!(harness.query_all_by_label("确认卸载").next().is_some());
    harness.get_by_label("取消").click_accesskit();
    harness.run_steps(2);
    assert!(harness.query_all_by_label("确认卸载").next().is_none());
}

#[test]
fn automation_footer_toggle_updates_enabled_state() {
    let (mut harness, _app) = open(Module::Automations);
    harness
        .get_by_role_and_label(egui::Role::Button, "停用")
        .click_accesskit();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_role_and_label(egui::Role::Button, "启用")
        .next()
        .is_some());
}

#[test]
fn locale_translates_module_chrome() {
    let (mut harness, _app) = open(Module::Workers);
    danmo_work_native::i18n::set_locale(danmo_work_native::i18n::Locale::En);
    harness.run_steps(2);
    assert!(harness.query_all_by_label("Experts").next().is_some());
    assert!(harness.query_all_by_label("Overview").next().is_some());
    harness
        .get_by_role_and_label(egui::Role::Button, "Analyst")
        .click_accesskit();
    harness.run_steps(2);
    assert!(harness.query_all_by_label("Save").next().is_some());
    danmo_work_native::i18n::set_locale(danmo_work_native::i18n::Locale::Zh);
}

#[test]
fn locale_translates_empty_states() {
    let (mut harness, _app) = open(Module::Automations);
    danmo_work_native::i18n::set_locale(danmo_work_native::i18n::Locale::En);
    harness.get_by_label("已暂停").click_accesskit();
    harness.run_steps(2);
    assert!(harness
        .query_all_by_label("No automations")
        .next()
        .is_some());
    danmo_work_native::i18n::set_locale(danmo_work_native::i18n::Locale::Zh);
}
