//! Headless smoke tests for the native shell (demo data, no network).

use std::cell::RefCell;
use std::rc::Rc;

use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;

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

#[test]
fn demo_renders_session_and_events() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);

    for label in ["新会话", "重构方案讨论", "发送"] {
        assert!(
            harness.query_all_by_label(label).next().is_some(),
            "missing label: {label}"
        );
    }
    assert!(harness
        .query_all_by_label_contains("read_file")
        .next()
        .is_some());
}

#[test]
fn selecting_a_session_updates_state() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    harness.get_by_label("PDF 文本层回归").click();
    harness.run_steps(4);
    assert_eq!(app.borrow().as_ref().unwrap().selected_id(), Some("demo-2"));
}

#[test]
fn inspector_toggles() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    assert!(!app.borrow().as_ref().unwrap().inspector_open());
    harness
        .get_by_role_and_label(egui::Role::Button, "检查器")
        .click();
    harness.run_steps(3);
    assert!(app.borrow().as_ref().unwrap().inspector_open());
    harness
        .get_by_role_and_label(egui::Role::Button, "检查器")
        .click();
    harness.run_steps(3);
    assert!(!app.borrow().as_ref().unwrap().inspector_open());
}

#[test]
fn composer_sends_in_demo() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    let before = app.borrow().as_ref().unwrap().event_count();

    harness.get_by_role(egui::Role::MultilineTextInput).focus();
    harness.run_steps(1);
    harness
        .get_by_role(egui::Role::MultilineTextInput)
        .type_text("继续");
    harness.run_steps(2);
    harness.get_by_label("发送").click();
    harness.run_steps(3);

    let app = app.borrow();
    let app = app.as_ref().unwrap();
    assert_eq!(app.draft(), "");
    assert_eq!(app.event_count(), before + 1);
}

#[test]
fn approval_and_ask_actions_work() {
    let (mut harness, app) = harness();
    harness.run_steps(4);

    harness
        .get_all_by_label("允许一次")
        .next()
        .expect("approval button")
        .click_accesskit();
    harness.run_steps(3);
    assert!(app
        .borrow()
        .as_ref()
        .unwrap()
        .approval_decided("demo-approval-1"));

    harness
        .get_all_by_label("开始")
        .next()
        .expect("ask option")
        .click_accesskit();
    harness.run_steps(3);
    assert!(app.borrow().as_ref().unwrap().ask_answered("demo-ask-1"));
}

#[test]
fn composer_queues_in_demo() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    let before = app.borrow().as_ref().unwrap().pending_count();

    harness.get_by_role(egui::Role::MultilineTextInput).focus();
    harness.run_steps(1);
    harness
        .get_by_role(egui::Role::MultilineTextInput)
        .type_text("队列消息");
    harness.run_steps(2);
    harness.get_by_label("加入队列").click();
    harness.run_steps(3);

    let app = app.borrow();
    let app = app.as_ref().unwrap();
    assert_eq!(app.pending_count(), before + 1);
    assert_eq!(app.draft(), "");
}

#[test]
fn pending_queue_clear_works() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    assert!(app.borrow().as_ref().unwrap().pending_count() > 0);
    harness.get_by_label("检查器").click();
    harness.run_steps(3);
    harness.get_by_label("清空").click_accesskit();
    harness.run_steps(3);
    assert_eq!(app.borrow().as_ref().unwrap().pending_count(), 0);
}

#[test]
fn plan_panel_renders_plan_and_todos() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);

    harness.get_by_label("计划 4").click_accesskit();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label("Native 迁移计划")
        .next()
        .is_some());
    assert!(harness.query_all_by_label("填入输入框").next().is_some());
}

#[test]
fn file_panel_lists_and_previews() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);

    harness.get_by_label("文件").click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("README.md").next().is_some());

    harness.get_by_label("README.md").click();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label_contains("Native 文件预览")
        .next()
        .is_some());

    harness.get_by_label("返回文件列表").click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("src").next().is_some());
}

#[test]
fn left_sidebar_groups_by_project() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);

    assert!(harness.query_all_by_label("danmo-work").next().is_some());
    assert!(harness.query_all_by_label("Danmo Novel").next().is_some());
    assert!(harness.query_all_by_label("浏览器回归").next().is_some());

    harness
        .get_by_role_and_label(egui::Role::Button, "danmo-work")
        .click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("浏览器回归").next().is_none());

    harness
        .get_by_role_and_label(egui::Role::Button, "danmo-work")
        .click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("浏览器回归").next().is_some());
}

#[test]
fn sidebar_search_filters_sessions() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    assert!(harness.query_all_by_label("浏览器回归").next().is_some());

    harness
        .get_all_by_role(egui::Role::TextInput)
        .next()
        .expect("search input")
        .focus();
    harness.run_steps(1);
    harness
        .get_all_by_role(egui::Role::TextInput)
        .next()
        .expect("search input")
        .type_text("PDF");
    harness.run_steps(3);

    assert!(harness
        .query_all_by_label("PDF 文本层回归")
        .next()
        .is_some());
    assert!(harness.query_all_by_label("浏览器回归").next().is_none());
}

#[test]
fn changes_tab_lists_and_shows_diff() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);

    harness
        .query_all_by_label_contains("变更")
        .next()
        .expect("changes toolbar button")
        .click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("main").next().is_some());
    assert!(harness.query_all_by_label("README.md").next().is_some());

    harness.get_by_label("README.md").click();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label_contains("hello from diff")
        .next()
        .is_some());
}

#[test]
fn session_context_menu_archives() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);

    harness.get_by_label("浏览器回归").click_secondary();
    harness.run_steps(3);
    harness.get_by_label("归档会话").click();
    harness.run_steps(3);

    assert!(harness.query_all_by_label("浏览器回归").next().is_none());
}

#[test]
fn project_context_menu_deletes_after_confirm() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);

    harness.get_by_label("Danmo Novel").click_secondary();
    harness.run_steps(3);
    harness
        .get_by_role_and_label(egui::Role::Button, "删除项目")
        .click();
    harness.run_steps(3);
    harness
        .get_all_by_role_and_label(egui::Role::Button, "删除")
        .last()
        .expect("confirm delete")
        .click();
    harness.run_steps(3);

    assert!(harness.query_all_by_label("Danmo Novel").next().is_none());
}

#[test]
fn new_session_from_sidebar_creates_session() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    let before = app.borrow().as_ref().unwrap().session_count();

    harness.get_by_label("新会话").click();
    harness.run_steps(3);
    assert!(app.borrow().as_ref().unwrap().compose_open());
    assert!(harness.query_all_by_label("开始新会话").next().is_some());

    harness.get_by_role(egui::Role::MultilineTextInput).focus();
    harness.run_steps(1);
    harness
        .get_by_role(egui::Role::MultilineTextInput)
        .type_text("整理发布清单");
    harness.run_steps(2);
    harness.get_by_label("发送").click();
    harness.run_steps(4);

    let app = app.borrow();
    let app = app.as_ref().unwrap();
    assert!(!app.compose_open());
    assert_eq!(app.session_count(), before + 1);
}

#[test]
fn new_session_defaults_to_primary_agent_and_project_scope() {
    let (mut harness, app) = harness();
    harness.run_steps(4);

    harness.get_by_label("Danmo Novel").click_secondary();
    harness.run_steps(3);
    harness
        .get_all_by_role_and_label(egui::Role::Button, "新建会话")
        .last()
        .expect("project new session item")
        .click();
    harness.run_steps(3);

    let app = app.borrow();
    let app = app.as_ref().unwrap();
    assert!(app.compose_open());
    assert_eq!(app.compose_agent(), "team");
    assert_eq!(app.compose_project_label().as_deref(), Some("Danmo Novel"));
}

#[test]
fn trajectory_tab_lists_events_and_folds_tools() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);

    harness.get_by_label("轨迹").click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("回合 1").next().is_some());
    assert!(harness.query_all_by_label_contains("工具").next().is_some());

    harness.get_by_label("折叠工具").click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("工具已折叠").next().is_some());

    harness.get_by_label("显示工具").click();
    harness.run_steps(3);
    harness.get_by_label("过滤轨迹").focus();
    harness.run_steps(1);
    harness.get_by_label("过滤轨迹").type_text("read_file");
    harness.run_steps(3);
    assert!(harness.query_all_by_label("回复").next().is_none());
    assert!(harness.query_all_by_label("还没有轨迹").next().is_none());
}

#[test]
fn new_project_dialog_creates_project() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);

    harness.get_by_label("新建项目").click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("项目名称").next().is_some());

    harness
        .get_by_role_and_label(egui::Role::TextInput, "项目名称")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "项目名称")
        .type_text("Native 项目");
    harness.run_steps(2);
    harness.get_by_label("创建").click();
    harness.run_steps(4);

    assert!(harness.query_all_by_label("Native 项目").next().is_some());
}

#[test]
fn sidebar_collapses_to_rail() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);

    harness.get_by_label("收起侧栏").click();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label("搜索会话或项目")
        .next()
        .is_none());
    assert!(harness.query_all_by_label("展开侧栏").next().is_some());

    harness.get_by_label("展开侧栏").click();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label("搜索会话或项目")
        .next()
        .is_some());
}

#[test]
fn settings_page_lists_models_and_agents() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);

    harness.get_by_label("设置").click();
    harness.run_steps(4);
    assert!(harness.query_all_by_label("提供商").next().is_some());
    assert!(harness.query_all_by_label("Anthropic").next().is_some());
    assert!(harness.query_all_by_label("DeepSeek").next().is_some());

    harness.get_by_label("Agents").click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("Team Lead").next().is_some());
    assert!(harness.query_all_by_label("Reviewer").next().is_some());

    harness.get_by_label("外观").click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("版本").next().is_some());

    harness.get_by_label("返回会话").click();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label("搜索会话或项目")
        .next()
        .is_some());
}

#[test]
fn add_image_attachment_then_send() {
    let dir = std::env::temp_dir().join("danmo-native-smoke-attach");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("shot.png");
    std::fs::write(&path, b"foo").unwrap();

    let (mut harness, app) = harness();
    harness.run_steps(4);

    harness.get_by_label("添加图片").click();
    harness.run_steps(3);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "图片路径")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "图片路径")
        .type_text(path.to_str().unwrap());
    harness.run_steps(2);
    harness.get_by_label("添加").click();
    harness.run_steps(3);

    assert_eq!(app.borrow().as_ref().unwrap().attachment_count(), 1);
    assert!(harness.query_all_by_label("shot.png").next().is_some());

    harness.get_by_role(egui::Role::MultilineTextInput).focus();
    harness.run_steps(1);
    harness
        .get_by_role(egui::Role::MultilineTextInput)
        .type_text("看看这张图");
    harness.run_steps(2);
    harness.get_by_label("发送").click();
    harness.run_steps(3);

    assert_eq!(app.borrow().as_ref().unwrap().attachment_count(), 0);
}

#[test]
fn memory_tab_lists_and_deletes() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);

    harness.get_by_label("记忆").click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("language").next().is_some());
    assert!(harness.query_all_by_label("dev-ports").next().is_some());

    harness
        .get_all_by_label("删除记忆")
        .next()
        .expect("delete memory button")
        .click();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label("删除这条记忆？")
        .next()
        .is_some());
    harness
        .get_all_by_role_and_label(egui::Role::Button, "删除")
        .last()
        .expect("confirm delete")
        .click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("language").next().is_none());
    assert!(harness.query_all_by_label("dev-ports").next().is_some());
}

#[test]
fn tables_tab_lists_tables_and_rows() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);

    harness.get_by_label("表格").click();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label("release_checklist")
        .next()
        .is_some());

    harness.get_by_label("release_checklist").click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("native-shell").next().is_some());
    assert!(harness.query_all_by_label("charts").next().is_some());

    harness.get_by_label("返回表格列表").click();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label("release_checklist")
        .next()
        .is_some());
}

#[test]
fn terminal_tab_renders_pty_output() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    harness.get_by_label("终端").click();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label_contains("test result: ok")
        .next()
        .is_some());
    assert!(harness.query_all_by_label("重连").next().is_some());
    assert!(harness.query_all_by_label("清屏").next().is_some());

    harness.get_by_label("清屏").click();
    harness.run_steps(2);
    assert!(harness
        .query_all_by_label_contains("test result: ok")
        .next()
        .is_none());
}

#[test]
fn session_header_cancels_running_turn() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);

    harness.get_by_label("取消运行").scroll_to_me();
    harness.run_steps(2);
    harness.get_by_label("取消运行").click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("取消运行").next().is_none());
}

#[test]
fn inspector_shows_usage_and_file_changes() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    harness.get_by_label("检查器").click();
    harness.run_steps(4);
    assert!(harness.query_all_by_label("用量").next().is_some());
    assert!(harness.query_all_by_label("总 Tokens").next().is_some());
    assert!(harness.query_all_by_label("文件变更").next().is_some());
    assert!(harness
        .query_all_by_label_contains("native/src/app.rs")
        .next()
        .is_some());
}

#[test]
fn file_tools_aggregate_into_one_card() {
    let (mut harness, _app) = harness();
    harness.run_steps(5);
    assert!(harness
        .query_all_by_label_contains("文件变更 · 2 个文件")
        .next()
        .is_some());
    assert!(harness.query_all_by_label_contains("×2").next().is_some());
}

#[test]
fn expert_card_drills_into_child_turn() {
    let (mut harness, _app) = harness();
    harness.run_steps(5);
    assert!(harness
        .query_all_by_label_contains("等待处理")
        .next()
        .is_some());

    harness
        .get_by_role_and_label(egui::Role::Button, "reviewer · 等待处理")
        .click();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label_contains("专家回合")
        .next()
        .is_some());
    assert!(harness
        .query_all_by_label_contains("专家：布局与原版一致")
        .next()
        .is_some());

    harness.get_by_label("返回全部回合").click_accesskit();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label_contains("专家回合")
        .next()
        .is_none());
}

#[test]
fn settings_model_switch_toggles() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    harness.get_by_label("设置").click();
    harness.run_steps(4);
    harness.get_by_label("模型参数").click();
    harness.run_steps(3);

    harness
        .get_by_role_and_label(egui::Role::Switch, "claude-sonnet-4.6")
        .click();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label_contains("1 个可用模型")
        .next()
        .is_some());
}

#[test]
fn settings_provider_create_dialog() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    harness.get_by_label("设置").click();
    harness.run_steps(4);

    harness.get_by_label("添加提供商").click();
    harness.run_steps(3);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "名称")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "名称")
        .type_text("Demo Provider");
    harness.run_steps(2);
    harness.get_by_label("创建").click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("Demo Provider").next().is_some());
}

#[test]
fn file_edit_saves_in_demo() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    harness.get_by_label("文件").click();
    harness.run_steps(3);
    harness.get_by_label("notes.txt").click();
    harness.run_steps(3);

    harness.get_by_label("编辑文件").click();
    harness.run_steps(2);
    harness
        .get_by_role_and_label(egui::Role::MultilineTextInput, "内容")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::MultilineTextInput, "内容")
        .type_text(" + edited");
    harness.run_steps(2);
    harness.get_by_label("保存").click();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label_contains("已保存")
        .next()
        .is_some());
}

#[test]
fn git_stage_and_commit_in_demo() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    harness
        .query_all_by_label_contains("变更")
        .next()
        .expect("changes toolbar")
        .click();
    harness.run_steps(3);

    harness
        .get_all_by_role(egui::Role::CheckBox)
        .next()
        .expect("stage checkbox")
        .click();
    harness.run_steps(2);

    harness.get_by_label("提交").click();
    harness.run_steps(2);
    harness
        .get_by_role_and_label(egui::Role::MultilineTextInput, "提交信息")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::MultilineTextInput, "提交信息")
        .type_text("demo commit");
    harness.run_steps(2);
    harness
        .get_all_by_role_and_label(egui::Role::Button, "提交")
        .last()
        .expect("confirm commit")
        .click();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label_contains("已提交")
        .next()
        .is_some());
}

#[test]
fn table_row_create_and_delete() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    harness.get_by_label("表格").click();
    harness.run_steps(3);
    harness.get_by_label("release_checklist").click();
    harness.run_steps(3);

    harness.get_by_label("新建行").click();
    harness.run_steps(4);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "Key")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "Key")
        .type_text("demo-row");
    harness.run_steps(1);
    harness.get_by_label("保存").click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("demo-row").next().is_some());

    harness
        .get_all_by_label("删除行")
        .last()
        .expect("delete row")
        .click();
    harness.run_steps(2);
    harness
        .get_all_by_role_and_label(egui::Role::Button, "删除")
        .last()
        .expect("confirm")
        .click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("demo-row").next().is_none());
}

#[test]
fn ai_review_diff_and_actions() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    harness.get_by_label("检查器").click();
    harness.run_steps(4);

    harness.get_by_label("diff").click();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label_contains("new line")
        .next()
        .is_some());
    harness.get_by_label("关闭抽屉").click();
    harness.run_steps(2);

    harness.get_by_label("还原").click();
    harness.run_steps(2);
    assert!(harness
        .query_all_by_label_contains("已还原")
        .next()
        .is_some());
}

#[test]
fn turn_log_and_snapshot_buttons() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    harness.get_by_label("下载回合日志").click();
    harness.run_steps(2);
    assert!(harness
        .query_all_by_label_contains("已下载日志")
        .next()
        .is_some());
    harness.get_by_label("创建快照").click();
    harness.run_steps(2);
    assert!(harness
        .query_all_by_label_contains("已创建快照")
        .next()
        .is_some());
}

#[test]
fn slash_picker_inserts_skill() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    harness.get_by_role(egui::Role::MultilineTextInput).focus();
    harness.run_steps(1);
    harness
        .get_by_role(egui::Role::MultilineTextInput)
        .type_text("/brain");
    harness.run_steps(3);
    harness
        .query_all_by_label_contains("/brainstorming")
        .next()
        .expect("slash suggestion")
        .click();
    harness.run_steps(2);
    assert!(app
        .borrow()
        .as_ref()
        .unwrap()
        .draft()
        .starts_with("/brainstorming "));
}

#[test]
fn expert_chip_toggle_and_send() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    harness.get_by_label("专家").click_accesskit();
    harness.run_steps(2);
    harness.get_by_label("Reviewer").click();
    harness.run_steps(2);
    harness.get_by_role(egui::Role::MultilineTextInput).focus();
    harness.run_steps(1);
    harness
        .get_by_role(egui::Role::MultilineTextInput)
        .type_text("review the diff");
    harness.run_steps(2);
    let before = app.borrow().as_ref().unwrap().event_count();
    harness.get_by_label("发送").click();
    harness.run_steps(3);
    let guard = app.borrow();
    let state = guard.as_ref().unwrap();
    assert_eq!(state.draft(), "");
    assert_eq!(state.event_count(), before + 1);
}

#[test]
fn locale_switch_translates_chrome() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    harness.get_by_label("设置").click();
    harness.run_steps(4);
    harness.get_by_label("外观").click();
    harness.run_steps(3);
    harness
        .get_all_by_role(egui::Role::ComboBox)
        .next()
        .expect("locale select")
        .click();
    harness.run_steps(2);
    harness.get_by_label("英文").click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("New session").next().is_some());
    danmo_work_native::i18n::set_locale(danmo_work_native::i18n::Locale::Zh);
}

#[test]
fn ai_diff_hunk_selection() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    harness.get_by_label("检查器").click();
    harness.run_steps(4);
    harness.get_by_label("diff").click();
    harness.run_steps(4);
    assert!(harness
        .query_all_by_label_contains("Hunk 1")
        .next()
        .is_some());
    harness.get_by_label("接受所选").click();
    harness.run_steps(2);
    assert!(harness
        .query_all_by_label_contains("已接受")
        .next()
        .is_some());
}

#[test]
fn git_remote_and_credential_dialogs() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    harness
        .query_all_by_label_contains("变更")
        .next()
        .expect("changes toolbar")
        .click();
    harness.run_steps(3);

    harness.get_by_label("添加远程").click_accesskit();
    harness.run_steps(4);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "名称")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "名称")
        .type_text("origin");
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "URL")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "URL")
        .type_text("https://example.com/repo.git");
    harness.run_steps(1);
    harness.get_by_label("保存").click();
    harness.run_steps(2);
    assert!(harness
        .query_all_by_label_contains("已添加远程")
        .next()
        .is_some());

    harness.get_by_label("添加凭据").click_accesskit();
    harness.run_steps(4);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "Host")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "Host")
        .type_text("github.com");
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "Token")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "Token")
        .type_text("demo-token");
    harness.run_steps(1);
    harness.get_by_label("保存").click();
    harness.run_steps(2);
    assert!(harness
        .query_all_by_label_contains("已保存凭据")
        .next()
        .is_some());
}

#[test]
fn composer_pending_lane_approves() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    harness
        .get_all_by_label("允许一次")
        .next()
        .expect("lane approval")
        .click_accesskit();
    harness.run_steps(3);
    assert!(app
        .borrow()
        .as_ref()
        .unwrap()
        .approval_decided("demo-approval-1"));
}

#[test]
fn skill_chip_remove() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    harness.get_by_role(egui::Role::MultilineTextInput).focus();
    harness.run_steps(1);
    harness
        .get_by_role(egui::Role::MultilineTextInput)
        .type_text("/brainstorming hello");
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label("/brainstorming")
        .next()
        .is_some());
    harness.get_by_label("移除技能").click_accesskit();
    harness.run_steps(2);
    assert!(!app
        .borrow()
        .as_ref()
        .unwrap()
        .draft()
        .starts_with("/brainstorming"));
}

#[test]
fn usage_drill_entry_from_inspector() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    harness.get_by_label("检查器").click();
    harness.run_steps(4);
    harness.get_by_label("Agent 下钻").click_accesskit();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("返回用量列表").next().is_some());
}

#[test]
fn attachment_thumbnail_renders() {
    let dir = std::env::temp_dir().join("danmo-native-thumb-test");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("pixel.png");
    let img = image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255]));
    img.save(&path).unwrap();

    let (mut harness, _app) = harness();
    harness.run_steps(4);
    harness.get_by_label("添加图片").click();
    harness.run_steps(4);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "图片路径")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "图片路径")
        .type_text(path.to_str().unwrap());
    harness.run_steps(1);
    harness.get_by_label("添加").click_accesskit();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_role(egui::Role::Image)
        .next()
        .is_some());
}

#[test]
fn session_tabs_open_and_close() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    harness.get_by_label("PDF 文本层回归").click();
    harness.run_steps(3);
    assert_eq!(app.borrow().as_ref().unwrap().tab_count(), 2);

    harness
        .get_all_by_label("关闭标签")
        .last()
        .expect("close tab")
        .click_accesskit();
    harness.run_steps(3);
    assert_eq!(app.borrow().as_ref().unwrap().tab_count(), 1);
}

#[test]
fn session_rename_dialog() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    harness.get_by_label("浏览器回归").click_secondary();
    harness.run_steps(2);
    harness.get_by_label("重命名会话").click();
    harness.run_steps(3);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "名称")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "名称")
        .type_text(" renamed");
    harness.run_steps(1);
    harness.get_by_label("保存").click_accesskit();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label_contains("renamed")
        .next()
        .is_some());
    let _ = app;
}

#[test]
fn compose_suggestion_fills_draft() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    harness.get_by_label("新会话").click();
    harness.run_steps(3);
    harness
        .get_by_label("梳理当前项目结构并给出改进建议")
        .click_accesskit();
    harness.run_steps(2);
    assert_eq!(
        app.borrow().as_ref().unwrap().draft(),
        "梳理当前项目结构并给出改进建议"
    );
}
