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
    assert!(
        harness.query_all_by_label("模块").next().is_some(),
        "rail footer should expose the module menu"
    );
    assert!(harness.query_all_by_label("设置").next().is_some());
}

#[test]
fn workers_module_lists_agents() {
    let (harness, _app) = open(Module::Workers);
    assert!(harness.query_all_by_label("Workers").next().is_some());
    assert!(harness.query_all_by_label("Team Lead").next().is_some());
    assert!(harness.query_all_by_label("Reviewer").next().is_some());
    assert!(harness.query_all_by_label("重置").next().is_some());
}

#[test]
fn knowledge_module_lists_bases_then_docs() {
    let (mut harness, _app) = open(Module::Knowledge);
    assert!(harness.query_all_by_label("Web UI 测试").next().is_some());
    assert!(harness
        .query_all_by_label("Office IR 与 Stage 格式")
        .next()
        .is_some());
    harness.get_by_label("Web UI 测试").click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("返回").next().is_some());
    assert!(harness
        .query_all_by_label("开源 Web UI 自动化路线与选型")
        .next()
        .is_some());

    harness.get_by_label("开源 Web UI 自动化路线与选型").click();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label_contains("原生壳复用现有 REST 接口")
        .next()
        .is_some());
}

#[test]
fn skills_module_filters_and_expands() {
    let (mut harness, _app) = open(Module::Skills);
    assert!(harness.query_all_by_label("brainstorming").next().is_some());
    harness.get_by_label("brainstorming").click();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label_contains("先问清目标")
        .next()
        .is_some());

    harness.get_by_label("搜索技能").focus();
    harness.run_steps(1);
    harness.get_by_label("搜索技能").type_text("white");
    harness.run_steps(3);
    assert!(harness.query_all_by_label("brainstorming").next().is_none());
    assert!(harness
        .query_all_by_label("white-model-previz")
        .next()
        .is_some());
}

#[test]
fn plugins_module_shows_components() {
    let (harness, _app) = open(Module::Plugins);
    assert!(harness.query_all_by_label("browser").next().is_some());
    assert!(harness.query_all_by_label("blender").next().is_some());
    assert!(harness.query_all_by_label_contains("技能").next().is_some());
}

#[test]
fn mcp_module_expands_tools() {
    let (mut harness, _app) = open(Module::Mcp);
    assert!(harness.query_all_by_label("Blender").next().is_some());
    harness.get_by_label("查看工具").click();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label("get_scene_info")
        .next()
        .is_some());
}

#[test]
fn automations_module_shows_schedule() {
    let (harness, _app) = open(Module::Automations);
    assert!(harness.query_all_by_label("每日发布清单").next().is_some());
    assert!(harness.query_all_by_label("0 9 * * *").next().is_some());
    assert!(harness.query_all_by_label("立即运行").next().is_some());
}

#[test]
fn usage_module_renders_overview_and_breakdowns() {
    let (mut harness, _app) = open(Module::Usage);
    assert!(harness.query_all_by_label("总 Tokens").next().is_some());
    assert!(harness.query_all_by_label("调用次数").next().is_some());

    harness.get_by_label("模型").click();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label("claude-sonnet-4.6")
        .next()
        .is_some());

    harness.get_by_label("Agents").click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("team").next().is_some());
}

#[test]
fn automation_create_and_delete() {
    let (mut harness, _app) = open(Module::Automations);
    harness.get_by_label("新建自动化").click();
    harness.run_steps(3);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "名称")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "名称")
        .type_text(" nightly");
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::MultilineTextInput, "Prompt")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::MultilineTextInput, "Prompt")
        .type_text("summarize");
    harness.run_steps(2);
    harness.get_by_label("保存").click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label(" nightly").next().is_some());

    harness
        .get_all_by_label("删除自动化")
        .last()
        .expect("delete automation")
        .click();
    harness.run_steps(2);
    harness
        .get_all_by_role_and_label(egui::Role::Button, "删除")
        .last()
        .expect("confirm delete")
        .click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label(" nightly").next().is_none());
}

#[test]
fn knowledge_create_base_and_doc() {
    let (mut harness, _app) = open(Module::Knowledge);
    harness.get_by_label("新建知识库").click();
    harness.run_steps(2);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "名称")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "名称")
        .type_text("Demo KB");
    harness.run_steps(1);
    harness.get_by_label("保存").click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("Demo KB").next().is_some());

    harness.get_by_label("Demo KB").click();
    harness.run_steps(2);
    harness.get_by_label("新建文档").click();
    harness.run_steps(2);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "标题")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "标题")
        .type_text("Demo Doc");
    harness.run_steps(1);
    harness.get_by_label("保存").click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("Demo Doc").next().is_some());
}

#[test]
fn skills_create_dialog() {
    let (mut harness, _app) = open(Module::Skills);
    harness.get_by_label("新建技能").click();
    harness.run_steps(2);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "名称")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "名称")
        .type_text("demo-skill");
    harness.run_steps(1);
    harness.get_by_label("保存").click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("demo-skill").next().is_some());
}

#[test]
fn mcp_create_and_tool_switch() {
    let (mut harness, _app) = open(Module::Mcp);
    harness.get_by_label("新建服务").click();
    harness.run_steps(2);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "名称")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "名称")
        .type_text("demo-mcp");
    harness.run_steps(1);
    harness.get_by_label("保存").click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("demo-mcp").next().is_some());

    harness
        .get_all_by_label("查看工具")
        .next()
        .expect("expand tools")
        .click();
    harness.run_steps(2);
    assert!(harness.get_all_by_role(egui::Role::Switch).next().is_some());
}

#[test]
fn workers_create_agent() {
    let (mut harness, _app) = open(Module::Workers);
    harness.get_by_label("新建 Agent").click();
    harness.run_steps(2);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "ID")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "ID")
        .type_text("demo-agent");
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "名称")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "名称")
        .type_text("Demo Agent");
    harness.run_steps(1);
    harness.get_by_label("保存").click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("Demo Agent").next().is_some());
}

#[test]
fn usage_drill_down_and_back() {
    let (mut harness, _app) = open(Module::Usage);
    harness.get_by_label("模型").click();
    harness.run_steps(3);
    harness.get_by_label("claude-sonnet-4.6").click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("返回用量列表").next().is_some());
    harness.get_by_label("返回用量列表").click();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label("claude-sonnet-4.6")
        .next()
        .is_some());
}

#[test]
fn knowledge_search_and_doc_toc() {
    let (mut harness, _app) = open(Module::Knowledge);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "搜索知识库")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "搜索知识库")
        .type_text("UI");
    harness.run_steps(2);
    assert!(harness.query_all_by_label("Web UI 测试").next().is_some());
    assert!(harness
        .query_all_by_label("Office IR 与 Stage 格式")
        .next()
        .is_none());

    harness.get_by_label("Web UI 测试").click();
    harness.run_steps(2);
    harness.get_by_label("开源 Web UI 自动化路线与选型").click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("章节").next().is_some());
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
fn locale_translates_empty_states() {
    let (mut harness, _app) = open(Module::Knowledge);
    danmo_work_native::i18n::set_locale(danmo_work_native::i18n::Locale::En);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "搜索知识库")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "搜索知识库")
        .type_text("zzz");
    harness.run_steps(2);
    assert!(harness.query_all_by_label("No bases yet").next().is_some());
    danmo_work_native::i18n::set_locale(danmo_work_native::i18n::Locale::Zh);
}
