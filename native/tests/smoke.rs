//! Headless smoke tests for the native shell (demo data, no network).

use std::cell::RefCell;
use std::rc::Rc;

use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;

use danmo_work_native::NativeApp;

fn harness() -> (Harness<'static, ()>, Rc<RefCell<Option<NativeApp>>>) {
    harness_with_size([1280.0, 860.0])
}

fn harness_with_size(size: [f32; 2]) -> (Harness<'static, ()>, Rc<RefCell<Option<NativeApp>>>) {
    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let app: Rc<RefCell<Option<NativeApp>>> = Rc::new(RefCell::new(None));
    let handle = app.clone();
    let harness = Harness::builder().with_size(size).build_ui(move |ui| {
        let mut guard = handle.borrow_mut();
        let app = guard.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
        app.show_ui(ui);
    });
    (harness, app)
}

/// Open a right-column panel from the + menu (default tabs: Plan only).
fn open_panel(harness: &mut Harness<'static, ()>, label: &str) {
    harness
        .get_by_role_and_label(egui::Role::Button, "打开面板")
        .click();
    harness.run_steps(2);
    harness
        .get_by_role_and_label(egui::Role::Button, label)
        .click();
    harness.run_steps(3);
}

fn stop_demo_turn(harness: &mut Harness<'static, ()>) {
    let stop = harness.query_all_by_label("停止").next();
    let stopped = stop.is_some();
    if let Some(stop) = stop {
        stop.click_accesskit();
    }
    if stopped {
        harness.run_steps(3);
    }
}

fn clear_pending(harness: &mut Harness<'static, ()>) {
    for _ in 0..6 {
        let approve = harness.query_all_by_label("允许一次").last();
        let had = approve.is_some();
        if let Some(b) = approve {
            b.click();
        }
        if had {
            harness.run_steps(12);
        }
        let dismiss = harness.query_all_by_label("忽略").last();
        let had = dismiss.is_some();
        if let Some(b) = dismiss {
            b.click();
        }
        if had {
            harness.run_steps(12);
        }
        if !had && !approve_is_present(harness) {
            break;
        }
    }
    harness.run_steps(12);
}

fn approve_is_present(harness: &mut Harness<'static, ()>) -> bool {
    harness.query_all_by_label("允许一次").last().is_some()
}

#[test]
fn demo_renders_session_and_events() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    clear_pending(&mut harness);
    for label in ["新会话", "重构方案讨论", "停止"] {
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
fn timeline_system_events_expand_and_model_switch_stays_visible() {
    let (mut harness, app) = harness_with_size([1440.0, 1100.0]);
    {
        let mut app = app.borrow_mut();
        let app = app.as_mut().unwrap();
        for event in [
            danmo_work_native::api::EventDto {
                seq: 801,
                kind: "context.trimmed".to_owned(),
                turn_id: Some("turn-1".to_owned()),
                payload: serde_json::json!({
                    "messagesBefore":30,"messagesAfter":18,"messagesRemoved":12,
                    "tokensBefore":48000,"tokensAfter":29600,"tokensFreed":18400,
                    "reason":"context_pressure"
                }),
                ..Default::default()
            },
            danmo_work_native::api::EventDto {
                seq: 802,
                kind: "context.compacted".to_owned(),
                turn_id: Some("turn-1".to_owned()),
                payload: serde_json::json!({
                    "turnsCompacted":48,"tokensBefore":64000,"tokensAfter":6200,
                    "summary":"保留关键决策与代码约束","retainFromTurnId":"turn-40"
                }),
                ..Default::default()
            },
            danmo_work_native::api::EventDto {
                seq: 803,
                kind: "model.switched".to_owned(),
                turn_id: Some("turn-2".to_owned()),
                payload: serde_json::json!({
                    "fromModel":"mock/model-a","toModel":"mock/model-b",
                    "effectiveAt":"next_turn"
                }),
                ..Default::default()
            },
        ] {
            app.seed_demo_event(event);
        }
    }
    harness.run_steps(8);
    for label in ["已整理较早上下文", "已生成深度摘要", "模型已切换"] {
        let node = harness.get_by_label_contains(label);
        node.scroll_to_me();
        harness.run_steps(3);
        assert!(harness.query_all_by_label_contains(label).next().is_some());
    }
    assert!(harness.query_all_by_label("下一轮生效").next().is_some());
    harness
        .get_by_label_contains("已整理较早上下文")
        .click_accesskit();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label("上下文接近阈值")
        .next()
        .is_some());
    assert!(harness.query_all_by_label("48.0K → 29.6K").next().is_some());
    harness
        .get_by_label_contains("已生成深度摘要")
        .click_accesskit();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label_contains("保留关键决策与代码约束")
        .next()
        .is_some());
    assert!(harness.query_all_by_label("turn-40").next().is_some());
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
fn titlebar_toggles_left_panel_and_shows_window_buttons() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    // macOS keeps the native traffic lights. Linux draws the same three
    // lights; Windows draws caption buttons, including fullscreen.
    #[cfg(target_os = "linux")]
    for label in ["关闭窗口", "最小化窗口", "最大化窗口"] {
        assert!(
            harness.query_all_by_label(label).next().is_some(),
            "missing window control: {label}"
        );
    }
    #[cfg(target_os = "windows")]
    for label in ["最小化窗口", "最大化窗口", "全屏", "关闭窗口"] {
        assert!(
            harness.query_all_by_label(label).next().is_some(),
            "missing window control: {label}"
        );
    }
    harness
        .get_by_role_and_label(egui::Role::Button, "收起左面板")
        .click();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label("搜索会话或项目")
        .next()
        .is_none());
    // Collapsed left panel fully hides (no rail), like the right panel.
    assert!(harness.query_all_by_label("新建会话").next().is_none());
    harness
        .get_by_role_and_label(egui::Role::Button, "展开左面板")
        .click();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label("搜索会话或项目")
        .next()
        .is_some());
}

#[test]
fn narrow_session_header_hides_usage_instead_of_overlapping_title() {
    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let mut app: Option<NativeApp> = None;
    let mut harness = Harness::builder()
        .with_size([1000.0, 640.0])
        .build_ui(move |ui| {
            let app = app.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
            app.show_ui(ui);
        });
    harness.run_steps(6);

    assert!(harness.query_all_by_label("重构方案讨论").next().is_some());
    assert!(
        harness.query_by_label("会话用量").is_none(),
        "compact header leaves room for the title and status"
    );
}

#[test]
fn right_panel_toggles() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    // The 3-column layout is the default: right column visible with Plan open.
    assert!(app.borrow().as_ref().unwrap().inspector_open());
    harness
        .get_by_role_and_label(egui::Role::Button, "收起右面板")
        .click();
    harness.run_steps(3);
    assert!(!app.borrow().as_ref().unwrap().inspector_open());
    harness
        .get_by_role_and_label(egui::Role::Button, "展开右面板")
        .click();
    harness.run_steps(3);
    assert!(app.borrow().as_ref().unwrap().inspector_open());
}

#[test]
fn right_panel_tab_strip_shares_one_vertical_centre() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    open_panel(&mut harness, "文件");
    let plan = harness
        .get_by_role_and_label(egui::Role::Button, "计划 4")
        .rect()
        .center()
        .y;
    let files = harness.get_by_label("文件").rect().center().y;
    let add = harness
        .get_by_role_and_label(egui::Role::Button, "打开面板")
        .rect()
        .center()
        .y;
    let maximize = harness
        .get_by_role_and_label(egui::Role::Button, "最大化面板")
        .rect()
        .center()
        .y;
    for centre in [files, add, maximize] {
        assert!((plan - centre).abs() <= 1.0, "plan={plan}, other={centre}");
    }
    let session = harness
        .get_by_role_and_label(egui::Role::Button, "重构方案讨论")
        .rect()
        .center()
        .y;
    assert!(
        (plan - session).abs() <= 1.0,
        "panel tab and session tab should share the title row: plan={plan}, session={session}"
    );
}

#[test]
fn right_panel_maximizes_and_restores() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    assert!(app.borrow().as_ref().unwrap().inspector_open());
    assert!(!app.borrow().as_ref().unwrap().right_maximized());

    harness
        .get_by_role_and_label(egui::Role::Button, "最大化面板")
        .click();
    harness.run_steps(3);
    assert!(app.borrow().as_ref().unwrap().right_maximized());
    assert!(app.borrow().as_ref().unwrap().inspector_open());
    assert!(harness.query_all_by_label("还原面板").next().is_some());

    // Escape leaves maximize first and keeps the panel open.
    harness.event(egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::default(),
    });
    harness.run_steps(3);
    assert!(!app.borrow().as_ref().unwrap().right_maximized());
    assert!(app.borrow().as_ref().unwrap().inspector_open());
    assert!(harness.query_all_by_label("最大化面板").next().is_some());

    // The restore button returns to the normal split layout.
    harness
        .get_by_role_and_label(egui::Role::Button, "最大化面板")
        .click();
    harness.run_steps(2);
    assert!(app.borrow().as_ref().unwrap().right_maximized());
    harness
        .get_by_role_and_label(egui::Role::Button, "还原面板")
        .click();
    harness.run_steps(2);
    assert!(!app.borrow().as_ref().unwrap().right_maximized());

    // Closing the panel clears maximize so reopening never boots full-width.
    harness
        .get_by_role_and_label(egui::Role::Button, "最大化面板")
        .click();
    harness.run_steps(2);
    harness
        .get_by_role_and_label(egui::Role::Button, "收起右面板")
        .click();
    harness.run_steps(2);
    assert!(!app.borrow().as_ref().unwrap().inspector_open());
    assert!(!app.borrow().as_ref().unwrap().right_maximized());
}

#[test]
fn turn_dialogue_is_always_visible_without_outer_collapse() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    clear_pending(&mut harness);
    for text in [
        "先梳理 danmo-ui 的剩余工作",
        "需要我现在开始第一步吗？",
        "README.md",
    ] {
        assert!(
            harness.query_all_by_label_contains(text).next().is_some(),
            "missing always-visible dialogue row: {text}"
        );
    }
    for label in ["展开全部回合", "折叠全部回合"] {
        assert!(harness.query_all_by_label(label).next().is_none());
    }
    assert!(harness
        .query_all_by_label_contains("TURN 1")
        .next()
        .is_none());
}

#[test]
fn composer_morphs_into_dock_while_waiting() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    assert!(harness.query_all_by_label("允许一次").next().is_some());
    assert!(harness.query_all_by_label("发送").next().is_none());
    clear_pending(&mut harness);
    harness.run_steps(3);
    // Composer returns; while the turn runs its primary action is Stop.
    assert!(harness.query_all_by_label("停止").next().is_some());
    assert!(harness.query_all_by_label("允许一次").next().is_none());
}

#[test]
fn composer_stop_cancels_running_turn() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    clear_pending(&mut harness);
    harness.get_by_label("停止").click_accesskit();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("停止").next().is_none());
    assert!(harness.query_all_by_label("发送").next().is_some());
}

#[test]
fn composer_sends_in_demo() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    clear_pending(&mut harness);
    stop_demo_turn(&mut harness);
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
fn delegate_row_hover_does_not_shift_link() {
    let (mut harness, _app) = harness();
    harness.run_steps(6);
    harness
        .get_all_by_label_contains("delegate_agent")
        .next()
        .expect("delegate row")
        .click_accesskit();
    harness.run_steps(3);
    let before = harness.get_by_label("查看专家工作").rect();
    harness
        .get_all_by_label_contains("delegate_agent")
        .next()
        .expect("delegate row")
        .hover();
    harness.run_steps(3);
    let after = harness.get_by_label("查看专家工作").rect();
    assert!(
        (before.left() - after.left()).abs() < 0.5,
        "delegate link shifted on hover: {before:?} -> {after:?}"
    );
}

#[test]
fn drilling_same_child_does_not_duplicate_breadcrumbs() {
    let (mut harness, _app) = harness();
    harness.run_steps(6);
    for _ in 0..2 {
        harness
            .get_by_role_and_label(egui::Role::Button, "reviewer · 等待处理")
            .click_accesskit();
        harness.run_steps(3);
    }
    assert_eq!(harness.query_all_by_label_contains("专家回合").count(), 1);
}

#[test]
fn delegate_uses_plain_collapsed_row_and_expanded_drill_link() {
    let (mut harness, _app) = harness();
    harness.run_steps(6);
    assert!(harness
        .query_all_by_label_contains("delegate_agent")
        .next()
        .is_some());
    assert!(harness.query_all_by_label("查看专家工作").next().is_none());
    harness
        .get_all_by_label_contains("delegate_agent")
        .next()
        .expect("delegate row")
        .click_accesskit();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label_contains("Reviewer · 专家回合")
        .next()
        .is_some());
    harness
        .get_all_by_label("查看专家工作")
        .next()
        .expect("delegate drill link")
        .click_accesskit();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label_contains("专家回合")
        .next()
        .is_some());
    harness.get_by_label("返回全部回合").click_accesskit();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label_contains("先梳理 danmo-ui 的剩余工作")
        .next()
        .is_some());
}

#[test]
fn ordinary_tool_expansion_shows_structured_input_and_output() {
    let (mut harness, _app) = harness();
    harness.run_steps(6);
    harness
        .get_all_by_label_contains("read_file")
        .next()
        .expect("read tool")
        .click_accesskit();
    harness.run_steps(3);
    for label in ["输入", "输出", "path", "已读取 240 行"] {
        assert!(
            harness.query_all_by_label_contains(label).next().is_some(),
            "missing tool detail: {label}"
        );
    }
}

#[test]
fn process_fold_hides_and_restores_tool_rows() {
    let (mut harness, _app) = harness();
    harness.run_steps(6);
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label_contains("read_file")
        .next()
        .is_some());
    harness
        .get_all_by_label_contains("条事件")
        .next()
        .expect("process fold")
        .click_accesskit();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label_contains("read_file")
        .next()
        .is_none());
    harness
        .get_all_by_label_contains("条事件")
        .next()
        .expect("process unfold")
        .click_accesskit();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label_contains("read_file")
        .next()
        .is_some());
}

#[test]
fn composer_keeps_focus_across_frames() {
    let (mut harness, app) = harness();
    harness.run_steps(6);
    harness.get_by_role(egui::Role::MultilineTextInput).focus();
    harness.run_steps(2);
    harness
        .get_by_role(egui::Role::MultilineTextInput)
        .type_text("你");
    harness.run_steps(3);
    harness
        .get_by_role(egui::Role::MultilineTextInput)
        .type_text("好");
    harness.run_steps(3);
    assert_eq!(app.borrow().as_ref().unwrap().draft(), "你好");
}

#[test]
fn composer_overlay_does_not_oscillate() {
    let (mut harness, _app) = harness();
    harness.run_steps(12);
    let first = harness.get_by_label("停止").rect();
    harness.run_steps(6);
    let second = harness.get_by_label("停止").rect();
    assert!(
        (first.min.y - second.min.y).abs() < 0.5 && (first.height() - second.height()).abs() < 0.5,
        "composer overlay jittered: {first:?} -> {second:?}"
    );
}

#[test]
fn composer_queues_in_demo() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    clear_pending(&mut harness);
    let before = app.borrow().as_ref().unwrap().pending_count();

    harness.get_by_role(egui::Role::MultilineTextInput).focus();
    harness.run_steps(1);
    harness
        .get_by_role(egui::Role::MultilineTextInput)
        .type_text("队列消息");
    harness.run_steps(2);
    harness.get_by_label("排队").click_accesskit();
    harness.run_steps(3);

    let app = app.borrow();
    let app = app.as_ref().unwrap();
    assert_eq!(app.pending_count(), before + 1);
    assert_eq!(app.draft(), "");
}

#[test]
fn skill_picker_searches_and_multi_selects() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    clear_pending(&mut harness);
    stop_demo_turn(&mut harness);
    harness.get_by_label("选择技能").click_accesskit();
    harness.run_steps(2);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "搜索技能")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "搜索技能")
        .type_text("white");
    harness.run_steps(2);
    assert!(harness.query_all_by_label("brainstorming").next().is_none());
    harness
        .get_by_role_and_label(egui::Role::Button, "white-model-previz")
        .click_accesskit();
    harness.run_steps(2);
    assert!(harness
        .query_all_by_label("/white-model-previz")
        .next()
        .is_some());
    assert!(app.borrow().as_ref().unwrap().draft().is_empty());

    // Reopening clears the search and keeps the first selection.
    harness.get_by_label("选择技能").click_accesskit();
    harness.run_steps(3);
    harness.get_by_label("选择技能").click_accesskit();
    harness.run_steps(3);
    harness
        .get_by_role_and_label(egui::Role::Button, "brainstorming")
        .click_accesskit();
    harness.run_steps(2);
    assert!(harness
        .query_all_by_label("/brainstorming")
        .next()
        .is_some());
    assert!(harness
        .query_all_by_label("/white-model-previz")
        .next()
        .is_some());
    assert!(app.borrow().as_ref().unwrap().draft().is_empty());
}

#[test]
fn plain_enter_sends_and_shift_enter_inserts_newline() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    clear_pending(&mut harness);
    stop_demo_turn(&mut harness);
    let before = app.borrow().as_ref().unwrap().event_count();
    harness.get_by_role(egui::Role::MultilineTextInput).focus();
    harness.run_steps(1);
    harness
        .get_by_role(egui::Role::MultilineTextInput)
        .type_text("第一行");
    harness.run_steps(1);
    harness.event(egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::SHIFT,
    });
    harness.run_steps(2);
    harness
        .get_by_role(egui::Role::MultilineTextInput)
        .type_text("第二行");
    assert!(app.borrow().as_ref().unwrap().draft().contains('\n'));
    harness.event(egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    harness.run_steps(3);
    let guard = app.borrow();
    let state = guard.as_ref().unwrap();
    assert_eq!(state.draft(), "");
    assert_eq!(state.event_count(), before + 1);
}

#[test]
fn pending_approval_keeps_composer_and_queues_draft() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    assert!(harness.query_all_by_label("允许一次").next().is_some());
    let before = app.borrow().as_ref().unwrap().pending_count();
    harness.get_by_role(egui::Role::MultilineTextInput).focus();
    harness.run_steps(1);
    harness
        .get_by_role(egui::Role::MultilineTextInput)
        .type_text("审批时排队");
    harness.run_steps(2);
    harness.get_by_label("排队").click_accesskit();
    harness.run_steps(3);
    let guard = app.borrow();
    let state = guard.as_ref().unwrap();
    assert_eq!(state.pending_count(), before + 1);
    assert_eq!(state.draft(), "");
    assert!(!state.approval_decided("demo-approval-1"));
    assert!(harness.query_all_by_label("审批时排队").next().is_some());
}

#[test]
fn pending_queue_move_edit_and_steer() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    let before = app.borrow().as_ref().unwrap().pending_contents();
    assert!(before.len() >= 2);
    harness.get_by_label(before[1].as_str()).hover();
    harness.run_steps(2);
    harness
        .get_all_by_label("上移")
        .last()
        .unwrap()
        .click_accesskit();
    harness.run_steps(3);
    assert_eq!(
        app.borrow().as_ref().unwrap().pending_contents()[0],
        before[1]
    );

    harness.get_by_label(before[1].as_str()).hover();
    harness.run_steps(2);
    harness
        .get_all_by_label("编辑队列消息")
        .next()
        .unwrap()
        .click_accesskit();
    harness.run_steps(2);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "编辑队列消息")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "编辑队列消息")
        .type_text(" 修订");
    harness.run_steps(1);
    harness.get_by_label("保存").click_accesskit();
    harness.run_steps(3);
    assert!(app.borrow().as_ref().unwrap().pending_contents()[0].ends_with("修订"));

    harness.get_by_label("插队").click_accesskit();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label("已标记插队，等待当前工具结束")
        .next()
        .is_some());
}

#[test]
fn pending_queue_clear_works() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    assert_eq!(app.borrow().as_ref().unwrap().pending_count(), 2);
    clear_pending(&mut harness);
    assert!(app.borrow().as_ref().unwrap().pending_count() > 0);
    open_panel(&mut harness, "检查器");
    harness
        .get_by_role_and_label(egui::Role::Button, "待发送队列")
        .click_accesskit();
    harness.run_steps(2);
    harness.get_by_label("清空").click_accesskit();
    harness.run_steps(3);
    assert_eq!(app.borrow().as_ref().unwrap().pending_count(), 0);
}

#[test]
fn composer_todo_pill_opens_plan_panel() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    open_panel(&mut harness, "文件");
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label("Native 迁移计划")
        .next()
        .is_none());
    harness.get_by_label("详情").click_accesskit();
    harness.run_steps(2);
    harness
        .get_all_by_label_contains("当前步骤")
        .next()
        .expect("todo pill")
        .click_accesskit();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label("Native 迁移计划")
        .next()
        .is_some());
}

#[test]
fn files_panel_splitter_resizes_centre() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    open_panel(&mut harness, "文件");
    harness.run_steps(4);
    harness.get_by_label("详情").click_accesskit();
    harness.run_steps(2);
    assert!(harness.query_all_by_label("main").next().is_some());
    let press = |pos: egui::Pos2, pressed: bool| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    // Files opens at its 480pt wide-tab floor on a 1280px window, so the
    // centre/right splitter sits at x ≈ 800.
    harness.event(press(egui::pos2(800.0, 430.0), true));
    harness.run_steps(1);
    harness.event(egui::Event::PointerMoved(egui::pos2(600.0, 430.0)));
    harness.run_steps(1);
    harness.event(egui::Event::PointerMoved(egui::pos2(420.0, 430.0)));
    harness.run_steps(1);
    harness.event(press(egui::pos2(420.0, 430.0), false));
    harness.run_steps(3);
    assert!(harness.query_all_by_label("README.md").next().is_some());
    assert!(harness.query_all_by_label("main").next().is_none());
}

#[test]
fn browser_activity_banner_opens_live_window() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    harness.get_by_label("详情").click_accesskit();
    harness.run_steps(2);
    harness.get_by_label("浏览器活动中").click_accesskit();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("浏览器预览").next().is_some());
    assert!(harness
        .query_all_by_label_contains("实时帧")
        .next()
        .is_some());
    assert!(harness.query_all_by_label("只读").next().is_some());
}

#[test]
fn composer_single_agent_is_a_quiet_label() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    harness.get_by_label("详情").click_accesskit();
    harness.run_steps(2);
    assert!(harness.query_all_by_label("Team Lead").next().is_some());
    assert!(harness
        .query_all_by_role_and_label(egui::Role::RadioButton, "Team Lead")
        .next()
        .is_none());
}

#[test]
fn composer_follows_restored_session_model() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    harness
        .get_all_by_label("重构方案讨论")
        .next()
        .expect("session row")
        .click_accesskit();
    harness.run_steps(4);
    assert!(harness
        .query_all_by_role_and_label(egui::Role::ComboBox, "claude-sonnet-4.6")
        .next()
        .is_some());
    assert!(harness
        .query_all_by_role_and_label(egui::Role::ComboBox, "关闭")
        .next()
        .is_some());
    harness
        .get_all_by_label("浏览器回归")
        .next()
        .expect("session row")
        .click_accesskit();
    harness.run_steps(4);
    assert!(harness
        .query_all_by_role_and_label(egui::Role::ComboBox, "deepseek-flash")
        .next()
        .is_some());
    assert!(harness
        .query_all_by_role_and_label(egui::Role::ComboBox, "高")
        .next()
        .is_some());
    harness
        .get_by_role_and_label(egui::Role::ComboBox, "deepseek-flash")
        .click_accesskit();
    harness.run_steps(2);
    assert!(harness
        .query_all_by_label("deepseek-flash · Work DeepSeek (Personal)")
        .next()
        .is_some());
}

#[test]
fn plan_panel_renders_plan_and_todos() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);

    assert!(harness
        .query_all_by_label_contains("计划 4")
        .next()
        .is_some());
    assert!(harness
        .query_all_by_label("Native 迁移计划")
        .next()
        .is_some());
    assert!(harness.query_all_by_label("计划详情").next().is_some());
    assert!(harness
        .query_all_by_label_contains("计划待办 · 4")
        .next()
        .is_some());
    assert!(harness
        .query_all_by_label_contains("进行中 · 1")
        .next()
        .is_some());
    assert!(harness
        .query_all_by_label_contains("未开始 · 1")
        .next()
        .is_some());
    assert!(harness
        .query_all_by_label_contains("完成 native 壳")
        .next()
        .is_some());
    assert!(harness.query_all_by_label("复制计划").next().is_some());
    // A live turn offers progress, not a second Execute action.
    assert!(harness.query_all_by_label("执行计划").next().is_none());
    assert!(harness
        .query_all_by_label_contains("Agent 运行中")
        .next()
        .is_some());
}

#[test]
fn plan_panel_executes_when_idle() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    clear_pending(&mut harness);
    stop_demo_turn(&mut harness);
    harness.run_steps(3);
    harness
        .get_by_role_and_label(egui::Role::Button, "执行计划")
        .click_accesskit();
    harness.run_steps(3);
    let draft = app.borrow().as_ref().unwrap().draft().to_owned();
    assert!(draft.contains("请按以下计划执行"), "draft: {draft}");
    assert!(draft.contains("# Native 迁移计划"), "draft: {draft}");
    assert!(draft.contains("- [ ] 接入 Plan 面板"), "draft: {draft}");
    assert!(harness
        .query_all_by_label_contains("计划已填入输入框")
        .next()
        .is_some());
}

#[test]
fn plan_panel_groups_finished_and_copies() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    assert!(harness
        .query_all_by_label_contains("接入文件 Stage")
        .next()
        .is_some());
    assert!(harness
        .query_all_by_label_contains("已完成 · 2")
        .next()
        .is_some());
    assert!(harness
        .query_all_by_label_contains("接入会话流")
        .next()
        .is_none());
    assert!(harness
        .query_all_by_label_contains("完成 native 壳")
        .next()
        .is_some());
    assert!(harness.query_all_by_label("展开全部").next().is_none());
    harness
        .get_by_label_contains("已完成 · 2")
        .click_accesskit();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label_contains("接入会话流")
        .next()
        .is_some());
    harness.get_by_label("复制计划").click_accesskit();
    harness.run_steps(2);
    assert!(harness
        .query_all_by_label_contains("已复制计划")
        .next()
        .is_some());
}

#[test]
fn plan_panel_collapses_overflowing_content() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    let long_plan = "## 实施步骤\n\n".to_owned() + &"- 细节说明\n".repeat(48);
    app.borrow_mut()
        .as_mut()
        .unwrap()
        .seed_demo_event(danmo_work_native::api::EventDto {
            seq: 120,
            kind: "tool.completed".to_owned(),
            payload: serde_json::json!({
                "name": "update_plan",
                "input": { "plan": long_plan }
            }),
            ..Default::default()
        });
    harness.run_steps(4);
    assert!(harness.query_all_by_label("展开全部").next().is_some());
    harness.get_by_label("展开全部").click_accesskit();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("收起").next().is_some());
    assert!(harness.query_all_by_label("展开全部").next().is_none());
    harness.get_by_label("收起").click_accesskit();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("展开全部").next().is_some());
}

#[test]
fn browser_tab_opens_address_bar() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    open_panel(&mut harness, "浏览器");
    assert!(harness.query_all_by_label("后退").next().is_some());
    assert!(harness.query_all_by_label("前进").next().is_some());
    assert!(harness.query_all_by_label("刷新").next().is_some());
    assert!(harness
        .query_all_by_label_contains("输入网址开始浏览")
        .next()
        .is_some());
    assert!(harness.query_all_by_label("浏览器地址").next().is_some());
    assert!(harness.query_all_by_label("批注元素").next().is_some());
    harness.get_by_label("浏览器操作").click_accesskit();
    harness.run_steps(2);
    assert!(harness.query_all_by_label("复制网址").next().is_some());
    assert!(harness
        .query_all_by_label("在系统浏览器中打开")
        .next()
        .is_some());
}

#[test]
fn file_panel_lists_and_previews() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);

    open_panel(&mut harness, "文件");
    assert!(harness.query_all_by_label("README.md").next().is_some());

    harness.get_by_label("README.md").click();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label_contains("Native 文件预览")
        .next()
        .is_some());

    assert!(harness.query_all_by_label("src").next().is_some());
    harness.get_by_label("关闭文件").click();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label("选择一个文件查看内容")
        .next()
        .is_some());
}

#[test]
fn file_tree_expands_and_collapses_without_changing_preview() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    open_panel(&mut harness, "文件");
    harness.get_by_label("README.md").click_accesskit();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label_contains("Native 文件预览")
        .next()
        .is_some());

    harness.get_by_label("src").click_accesskit();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("main.rs").next().is_some());
    assert!(harness
        .query_all_by_label_contains("Native 文件预览")
        .next()
        .is_some());

    harness.get_by_label("src").click_accesskit();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("main.rs").next().is_none());
    assert!(harness
        .query_all_by_label_contains("Native 文件预览")
        .next()
        .is_some());

    harness.get_by_label("src").click_accesskit();
    harness.run_steps(2);
    harness.get_by_label("收起全部目录").click_accesskit();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("main.rs").next().is_none());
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
fn sidebar_search_expands_projects_and_handles_empty_results() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    let search = |harness: &mut egui_kittest::Harness<'static, ()>| {
        harness
            .get_by_role_and_label(egui::Role::TextInput, "搜索会话或项目")
            .focus();
        harness.run_steps(2);
    };

    harness
        .get_by_role_and_label(egui::Role::Button, "danmo-work")
        .click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("浏览器回归").next().is_none());

    search(&mut harness);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "搜索会话或项目")
        .type_text("浏览器");
    harness.run_steps(3);
    assert!(harness.query_all_by_label("浏览器回归").next().is_some());

    harness
        .get_by_role_and_label(egui::Role::Button, "清除")
        .click();
    harness.run_steps(3);
    // Clearing the query restores the collapsed project state.
    assert!(harness.query_all_by_label("浏览器回归").next().is_none());

    search(&mut harness);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "搜索会话或项目")
        .type_text("zzz-no-such-session");
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label("没有匹配的会话")
        .next()
        .is_some());
    harness.get_by_label("清除搜索").click();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label("没有匹配的会话")
        .next()
        .is_none());
}

#[test]
fn changes_tab_lists_and_shows_diff() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);

    open_panel(&mut harness, "变更");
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
fn changes_panel_groups_filters_and_stages_all() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    open_panel(&mut harness, "变更");
    assert!(harness.query_all_by_label("已暂存").next().is_some());
    assert!(harness.query_all_by_label("未暂存").next().is_some());
    harness
        .get_by_role_and_label(egui::Role::TextInput, "筛选变更")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "筛选变更")
        .type_text("README");
    harness.run_steps(3);
    assert!(harness.query_all_by_label("README.md").next().is_some());
    assert!(harness.query_all_by_label("src/main.rs").next().is_none());
    harness
        .get_all_by_label("清除")
        .last()
        .expect("clear filter")
        .click_accesskit();
    harness.run_steps(3);
    harness.get_by_label("全部暂存").click_accesskit();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("未暂存").next().is_none());
    harness.get_by_label("README.md").click_accesskit();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("分栏").next().is_some());
    assert!(harness.query_all_by_label("统一").next().is_some());
    harness.get_by_label("返回变更列表").click_accesskit();
    harness.run_steps(3);
    harness.get_by_label("提交").click_accesskit();
    harness.run_steps(2);
    assert!(harness
        .query_all_by_label_contains("2 已暂存")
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
        .click_accesskit();
    harness.run_steps(3);

    assert!(harness.query_all_by_label("Danmo Novel").next().is_none());
}

#[test]
fn new_session_from_sidebar_creates_session() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    clear_pending(&mut harness);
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
    // The rail also has a 新建会话 row; the context-menu item is the later one.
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
fn completed_turn_footer_copies_and_downloads() {
    let (mut harness, _app) = harness();
    harness.run_steps(6);
    clear_pending(&mut harness);
    stop_demo_turn(&mut harness);
    harness.run_steps(12);
    for label in ["复制", "日志"] {
        assert!(
            harness.query_all_by_label(label).next().is_some(),
            "missing turn footer item: {label}"
        );
    }
    assert!(
        harness.query_all_by_label_contains("工具").next().is_some(),
        "missing turn footer item: 工具"
    );
    assert!(
        harness.query_all_by_label("轨迹").next().is_none(),
        "turn footer should not open the session trajectory"
    );
    harness.get_by_label("复制").click_accesskit();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label_contains("已复制报告")
        .next()
        .is_some());
    harness.get_by_label("日志").click_accesskit();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label_contains("已下载日志")
        .next()
        .is_some());
    // The turn footer lists the turn's changed files; clicking one opens it
    // in the Files panel, matching the IM channel final report.
    assert!(
        harness
            .query_all_by_label_contains("文件变更 · 1 个文件")
            .next()
            .is_some(),
        "missing turn footer changed-files list"
    );
    harness.get_by_label("native/src/app.rs").click_accesskit();
    harness.run_steps(4);
    assert!(harness.query_all_by_label("文件").next().is_some());
}

#[test]
fn trajectory_tab_lists_events_and_folds_tools() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);

    open_panel(&mut harness, "轨迹");
    assert!(harness.query_all_by_label("回合 1").next().is_some());
    assert!(harness.query_all_by_label_contains("工具").next().is_some());

    harness.get_by_label("折叠工具").click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("工具已折叠").next().is_some());

    harness.get_by_label("显示工具").click();
    harness.run_steps(3);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "过滤轨迹")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "过滤轨迹")
        .type_text("read_file");
    harness.run_steps(3);
    assert!(harness.query_all_by_label("回复").next().is_none());
    assert!(harness.query_all_by_label("还没有轨迹").next().is_none());
}

#[test]
fn rail_create_rows_replace_the_list_board_switch() {
    let (mut harness, app) = harness();
    harness.run_steps(4);

    assert!(harness.query_all_by_label("列表").next().is_none());
    assert!(harness.query_all_by_label("看板").next().is_none());
    assert!(harness
        .query_all_by_role_and_label(egui::Role::Button, "新建会话")
        .next()
        .is_some());
    assert!(harness
        .query_all_by_role_and_label(egui::Role::Button, "新建项目")
        .next()
        .is_some());
    assert!(harness.query_all_by_label("已归档会话").next().is_none());

    harness
        .get_by_role_and_label(egui::Role::Button, "新建会话")
        .click();
    harness.run_steps(3);
    assert!(app.borrow().as_ref().unwrap().compose_open());
}

#[test]
fn new_session_shows_the_whole_composer_footer() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    assert!(harness.query_all_by_label("计划").next().is_none());
    assert!(harness.query_all_by_label("danmo-work").next().is_some());

    harness
        .get_by_role_and_label(egui::Role::Button, "新建会话")
        .click();
    harness.run_steps(3);
    assert!(
        harness.query_all_by_label("浏览器活动中").next().is_none(),
        "new session should not carry the previous session status strip"
    );
    assert!(
        harness.query_all_by_label("计划").next().is_some(),
        "new session should show the whole footer, including plan"
    );
    assert!(
        harness.query_all_by_label("Team Lead").next().is_some(),
        "new session should show the agent with the project picker"
    );

    harness.get_by_label("详情").click_accesskit();
    harness.run_steps(2);
    assert!(
        harness.query_all_by_label("计划").next().is_none(),
        "details toggle hides the whole footer together"
    );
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
fn new_project_accessible_directory_rows_and_reset() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    harness.get_by_label("新建项目").click();
    harness.run_steps(3);

    assert!(harness.query_all_by_label("主目录").next().is_some());
    assert!(harness.query_all_by_label("项目目录").next().is_none());
    assert!(harness.query_all_by_label("可访问目录").next().is_some());
    assert!(harness
        .query_all_by_label("默认只读，不影响主目录")
        .next()
        .is_some());

    harness.get_by_label("添加可访问目录").click_accesskit();
    harness.run_steps(3);
    for (label, text) in [
        ("可访问目录 1 路径", "/tmp/reference"),
        ("别名", "reference"),
        ("描述（可选）", "Shared reference material"),
    ] {
        harness
            .get_by_role_and_label(egui::Role::TextInput, label)
            .focus();
        harness.run_steps(1);
        harness
            .get_by_role_and_label(egui::Role::TextInput, label)
            .type_text(text);
        harness.run_steps(2);
    }
    harness
        .get_by_role_and_label(egui::Role::ComboBox, "访问权限")
        .click_accesskit();
    harness.run_steps(2);
    harness.get_by_label("可读写").click_accesskit();
    harness.run_steps(2);

    harness.get_by_label("移除可访问目录 1").click_accesskit();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_role_and_label(egui::Role::TextInput, "可访问目录 1 路径")
        .next()
        .is_none());

    harness.get_by_label("添加可访问目录").click_accesskit();
    harness.run_steps(2);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "可访问目录 1 路径")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "可访问目录 1 路径")
        .type_text("/tmp/stale");
    harness.run_steps(2);
    harness.get_by_label("取消").click_accesskit();
    harness.run_steps(3);
    harness.get_by_label("新建项目").click();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_role_and_label(egui::Role::TextInput, "可访问目录 1 路径")
        .next()
        .is_none());
}

#[test]
fn escape_closes_the_dialog_and_keeps_the_right_panel() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    harness.get_by_label("新建项目").click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("项目名称").next().is_some());

    harness.event(egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::default(),
    });
    harness.run_steps(3);
    assert!(harness.query_all_by_label("项目名称").next().is_none());
    assert!(app.borrow().as_ref().unwrap().inspector_open());
}
#[test]
fn escape_with_a_menu_open_keeps_the_right_panel() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    harness.get_by_label("浏览器回归").click_secondary();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("归档会话").next().is_some());

    harness.event(egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::default(),
    });
    harness.run_steps(3);
    // The menu closes; the panel it was opened over stays.
    assert!(harness.query_all_by_label("归档会话").next().is_none());
    assert!(app.borrow().as_ref().unwrap().inspector_open());
}

#[test]
fn sidebar_collapses_to_rail() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);

    harness
        .get_by_role_and_label(egui::Role::Button, "收起左面板")
        .click();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label("搜索会话或项目")
        .next()
        .is_none());

    harness
        .get_by_role_and_label(egui::Role::Button, "展开左面板")
        .click();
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

    harness.get_by_label("模块与设置").click();
    harness.run_steps(2);
    harness.get_by_label("设置").click();
    harness.run_steps(4);
    assert!(harness.query_all_by_label("提供商").next().is_some());
    assert!(harness.query_all_by_label("Anthropic").next().is_some());
    assert!(harness.query_all_by_label("DeepSeek").next().is_some());
    assert!(harness.query_all_by_label("系统钥匙串").next().is_some());
    assert!(harness
        .query_all_by_label("提供商密钥仅以密文保存，不会回显。")
        .next()
        .is_some());
    assert!(harness.query_all_by_label("2 个可用模型").next().is_some());

    // Models can be enabled/disabled directly on the provider card.
    harness
        .get_by_role_and_label(egui::Role::Switch, "claude-opus-4.5")
        .click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("3 个可用模型").next().is_some());

    harness.get_by_label("外观").click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("配色方案").next().is_some());
    harness.get_by_label("关于").click();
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
fn settings_refresh_models_and_edit_preserve_the_list() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    harness.get_by_label("模块与设置").click();
    harness.run_steps(2);
    harness.get_by_label("设置").click();
    harness.run_steps(4);

    // Refresh from the provider card adds the fetched model to the list.
    harness.get_all_by_label("刷新模型").next().unwrap().click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("anthropic-new").next().is_some());

    // Editing a provider keeps its models through connection and model steps.
    harness.get_all_by_label("连接设置").next().unwrap().click();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label("连接 Anthropic")
        .next()
        .is_some());
    harness.get_by_label("连接").click();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label("claude-haiku-4.5")
        .next()
        .is_some());
    harness.get_by_label("完成").click();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label("claude-haiku-4.5")
        .next()
        .is_some());
    assert!(harness.query_all_by_label("anthropic-new").next().is_some());
}

#[test]
fn settings_search_advanced_fields_and_save() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    harness.get_by_label("模块与设置").click();
    harness.run_steps(2);
    harness.get_by_label("设置").click();
    harness.run_steps(4);
    harness.get_by_label("搜索").click();
    harness.run_steps(3);

    assert!(harness.query_all_by_label("搜索提供商").next().is_some());
    assert!(harness.query_all_by_label("高级选项").next().is_some());
    harness.get_by_label("高级选项").click();
    harness.run_steps(2);
    assert!(harness.query_all_by_label("HTTP 代理").next().is_some());
    assert!(harness.query_all_by_label("User-Agent").next().is_some());
    assert!(harness.query_all_by_label("HTML 回退").next().is_some());

    harness.get_by_label("保存").click_accesskit();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label("已保存搜索配置")
        .next()
        .is_some());
}

#[test]
fn settings_runtime_groups_and_save() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    harness.get_by_label("模块与设置").click();
    harness.run_steps(2);
    harness.get_by_label("设置").click();
    harness.run_steps(4);
    harness
        .get_by_role_and_label(egui::Role::Button, "运行时")
        .click_accesskit();
    harness.run_steps(3);

    assert!(harness.query_all_by_label("Turn 循环").next().is_some());
    assert!(harness.query_all_by_label("团队协作").next().is_some());
    assert!(harness.query_all_by_label("记忆与知识库").next().is_some());
    assert!(harness.query_all_by_label("沙箱").next().is_some());
    assert!(harness.query_all_by_label("上下文压缩").next().is_some());

    harness
        .get_by_role_and_label(egui::Role::Switch, "自动批准")
        .click();
    harness.run_steps(2);
    harness.get_by_label("保存").click_accesskit();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label_contains("运行时配置已保存")
        .next()
        .is_some());
}

#[test]
fn settings_runtime_container_image_selection_and_downloads() {
    let (mut harness, _app) = harness_with_size([1280.0, 2600.0]);
    harness.run_steps(4);
    harness.get_by_label("模块与设置").click();
    harness.run_steps(2);
    harness.get_by_label("设置").click();
    harness.run_steps(4);
    harness
        .get_by_role_and_label(egui::Role::Button, "运行时")
        .click_accesskit();
    harness.run_steps(3);

    // The bottom environment/image info block is gone.
    assert!(harness.query_all_by_label("环境状态").next().is_none());

    harness.get_by_label("沙箱").scroll_to_me();
    harness.run_steps(3);

    // Demo backend is seatbelt; switch to podman to expose container image controls.
    harness
        .get_by_role_and_label(egui::Role::ComboBox, "seatbelt")
        .click_accesskit();
    harness.run_steps(2);
    harness.get_by_label("podman").click_accesskit();
    harness.run_steps(3);

    // Container image defaults to the non-desktop profile; no address input needed.
    assert!(harness
        .query_all_by_role_and_label(egui::Role::ComboBox, "非桌面 (CLI)")
        .next()
        .is_some());
    assert!(harness
        .query_all_by_role_and_label(egui::Role::TextInput, "镜像")
        .next()
        .is_none());

    // Both profiles expose their own download buttons.
    assert_eq!(harness.query_all_by_label_contains("下载镜像包").count(), 4);

    // Switching to the desktop image reveals desktop size settings.
    harness
        .get_by_role_and_label(egui::Role::ComboBox, "非桌面 (CLI)")
        .click_accesskit();
    harness.run_steps(2);
    harness.get_by_label("桌面 · 未下载").click_accesskit();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("桌面宽度").next().is_some());

    // Custom mode reveals the manual image/tar inputs.
    harness
        .get_by_role_and_label(egui::Role::ComboBox, "桌面")
        .click_accesskit();
    harness.run_steps(2);
    harness.get_by_label("自定义镜像").click_accesskit();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_role_and_label(egui::Role::TextInput, "镜像")
        .next()
        .is_some());
    assert!(harness
        .query_all_by_role_and_label(egui::Role::TextInput, "离线镜像包")
        .next()
        .is_some());

    // Back to a standard image hides the overrides again.
    harness
        .get_by_role_and_label(egui::Role::ComboBox, "自定义镜像")
        .click_accesskit();
    harness.run_steps(2);
    harness
        .get_by_label("非桌面 (CLI) · 未下载")
        .click_accesskit();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_role_and_label(egui::Role::TextInput, "镜像")
        .next()
        .is_none());

    // Download buttons still work.
    harness
        .get_all_by_label("下载镜像包 arm64")
        .next()
        .expect("cli arm64 download")
        .click_accesskit();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label_contains("镜像包已下载")
        .next()
        .is_some());
    assert!(harness.query_all_by_label("环境状态").next().is_none());
}
#[test]
fn add_image_attachment_then_send() {
    let dir = std::env::temp_dir().join("danmo-native-smoke-attach");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("shot.png");
    std::fs::write(&path, b"foo").unwrap();

    let (mut harness, app) = harness();
    harness.run_steps(4);
    clear_pending(&mut harness);
    stop_demo_turn(&mut harness);

    harness.get_by_label("添加附件").click();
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

    open_panel(&mut harness, "记忆");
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
        .next()
        .expect("confirm delete")
        .click_accesskit();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("language").next().is_none());
    assert!(harness.query_all_by_label("dev-ports").next().is_some());
}

#[test]
fn tables_tab_lists_tables_and_rows() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);

    open_panel(&mut harness, "表格");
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
fn tables_grid_filters_and_sorts() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    open_panel(&mut harness, "表格");
    harness.get_by_label("release_checklist").click();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_role_and_label(egui::Role::ColumnHeader, "status")
        .next()
        .is_some());
    harness
        .get_by_role_and_label(egui::Role::TextInput, "筛选行")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "筛选行")
        .type_text("done");
    harness.run_steps(3);
    assert!(harness.query_all_by_label("charts").next().is_some());
    assert!(harness.query_all_by_label("native-shell").next().is_none());
    harness
        .get_all_by_label("清除")
        .last()
        .expect("clear")
        .click_accesskit();
    harness.run_steps(3);
    harness
        .get_by_role_and_label(egui::Role::ColumnHeader, "Key")
        .click();
    harness.run_steps(2);
    harness
        .get_by_role_and_label(egui::Role::ColumnHeader, "Key")
        .click_accesskit();
    harness.run_steps(2);
    assert!(harness.query_all_by_label("native-shell").next().is_some());
}

#[test]
fn tables_row_actions_copy_and_edit() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    open_panel(&mut harness, "表格");
    harness.get_by_label("release_checklist").click();
    harness.run_steps(3);
    harness.get_by_label("charts").click();
    harness.run_steps(2);
    harness.get_by_label("复制行 JSON").click_accesskit();
    harness.run_steps(2);
    assert!(harness
        .query_all_by_label_contains("已复制行 JSON")
        .next()
        .is_some());
    harness.get_by_label("编辑行").click_accesskit();
    harness.run_steps(3);
    assert!(
        harness
            .get_by_role_and_label(egui::Role::TextInput, "Key")
            .value()
            .as_deref()
            == Some("charts")
    );
}

#[test]
fn terminal_selection_copies_with_ctrl_c() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    open_panel(&mut harness, "终端");
    harness.run_steps(3);
    let line = harness
        .get_all_by_label_contains("test result: ok")
        .next()
        .expect("output line")
        .rect();
    let press = |pos: egui::Pos2, pressed: bool| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    harness.event(press(egui::pos2(line.left() + 2.0, line.center().y), true));
    harness.run_steps(1);
    harness.event(egui::Event::PointerMoved(egui::pos2(
        line.right() - 2.0,
        line.center().y,
    )));
    harness.run_steps(1);
    harness.event(press(
        egui::pos2(line.right() - 2.0, line.center().y),
        false,
    ));
    harness.run_steps(2);
    harness.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::C);
    harness.run_steps(2);
    assert!(harness
        .query_all_by_label_contains("已复制选中")
        .next()
        .is_some());
}

#[test]
fn terminal_tab_renders_pty_output() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    open_panel(&mut harness, "终端");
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
fn terminal_find_counts_and_navigates_matches() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    open_panel(&mut harness, "终端");
    harness
        .get_by_role_and_label(egui::Role::Button, "查找输出")
        .click_accesskit();
    harness.run_steps(2);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "查找输出")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "查找输出")
        .type_text("test");
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label_contains("2 处匹配")
        .next()
        .is_some());
    harness.get_by_label("下一处匹配").click_accesskit();
    harness.run_steps(2);
    harness.get_by_label("关闭查找").click_accesskit();
    harness.run_steps(2);
    assert!(harness.query_all_by_label("下一处匹配").next().is_none());
}

#[test]
fn terminal_direct_input_and_copy() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    open_panel(&mut harness, "终端");
    assert!(harness
        .query_all_by_label_contains("\"type\":\"resize\"")
        .next()
        .is_none());
    harness
        .get_all_by_label_contains("test result: ok")
        .next()
        .expect("terminal output")
        .click();
    harness.run_steps(2);
    harness.event(egui::Event::Text("echo hi".into()));
    harness.run_steps(1);
    harness.key_press(egui::Key::Enter);
    harness.run_steps(2);
    assert!(harness
        .query_all_by_label_contains("echo hi")
        .next()
        .is_some());
    harness.get_by_label("复制输出").click_accesskit();
    harness.run_steps(2);
    assert!(harness
        .query_all_by_label_contains("已复制终端输出")
        .next()
        .is_some());
}

#[test]
fn running_turn_can_be_stopped_from_composer() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);

    harness.get_by_label("停止").scroll_to_me();
    harness.run_steps(2);
    harness.get_by_label("停止").click_accesskit();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("停止").next().is_none());
}

#[test]
fn inspector_shows_usage_and_file_changes() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    open_panel(&mut harness, "检查器");
    assert!(harness.query_all_by_label("用量与上下文").next().is_some());
    assert!(harness.query_all_by_label("总 Tokens").next().is_some());
    assert!(harness.query_all_by_label("文件变更").next().is_some());
    assert!(harness
        .query_all_by_label_contains("native/src/app.rs")
        .next()
        .is_some());
}

#[test]
fn inspector_overview_and_health_are_actionable() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    open_panel(&mut harness, "检查器");
    harness.run_steps(3);
    assert!(harness.query_all_by_label("概览").next().is_some());
    harness.get_by_label("回合与工具").click_accesskit();
    harness.run_steps(2);
    assert!(harness.query_all_by_label("工具调用").next().is_some());
    harness.get_by_label("复制会话 ID").click_accesskit();
    harness.run_steps(2);
    assert!(harness
        .query_all_by_label_contains("已复制会话 ID")
        .next()
        .is_some());
    harness
        .get_all_by_label_contains("native/src/app.rs")
        .next()
        .expect("file change row")
        .scroll_to_me();
    harness.run_steps(2);
    harness.event(egui::Event::PointerMoved(egui::pos2(1000.0, 400.0)));
    harness.run_steps(1);
    harness.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0.0, -14.0),
        modifiers: egui::Modifiers::NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
    });
    harness.run_steps(2);
    harness
        .get_all_by_label_contains("native/src/app.rs")
        .next()
        .expect("file change row")
        .click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("文件").next().is_some());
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
        .click_accesskit();
    harness.run_steps(12);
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
    assert!(harness.query_all_by_label("返回全部回合").next().is_none());
}

#[test]
fn settings_channel_forms_save_and_weixin_account_flow() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    harness.get_by_label("模块与设置").click();
    harness.run_steps(2);
    harness.get_by_label("设置").click();
    harness.run_steps(4);

    harness.get_by_label("飞书").click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("飞书应用").next().is_some());
    harness
        .get_by_role_and_label(egui::Role::TextInput, "App ID")
        .set_text_value_accesskit("cli-demo");
    harness
        .get_by_role_and_label(egui::Role::TextInput, "App Secret")
        .set_text_value_accesskit("secret-demo");
    harness
        .get_by_role_and_label(egui::Role::Switch, "启用渠道")
        .click();
    harness.run_steps(2);
    harness.get_by_label("保存").click();
    harness.run_steps(4);
    assert!(harness
        .query_all_by_label("渠道配置已保存（演示数据）")
        .next()
        .is_some());

    for (tab, marker) in [("企业微信", "企业微信机器人"), ("QQ", "QQ 机器人")] {
        harness.get_by_label(tab).click();
        harness.run_steps(3);
        assert!(harness.query_all_by_label(marker).next().is_some());
        assert!(harness.query_all_by_label("默认模型").next().is_some());
    }

    harness.get_by_label("Hub").click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("Hub 连接").next().is_some());
    assert!(harness.query_all_by_label("设备与配对").next().is_some());
    harness
        .get_by_role_and_label(egui::Role::Switch, "跳过 TLS 证书校验")
        .click();
    harness.run_steps(2);
    assert!(harness
        .query_all_by_label("TLS 校验已关闭")
        .next()
        .is_some());

    harness.get_by_label("微信").click();
    harness.run_steps(3);
    harness.get_by_label("添加微信账号").click();
    harness.run_steps(3);
    harness.get_by_label("开始扫码登录").click();
    harness.run_steps(4);
    assert!(harness.query_all_by_label("demo").next().is_some());
}

#[test]
fn settings_market_add_validate_and_save_source() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    harness.get_by_label("模块与设置").click();
    harness.run_steps(2);
    harness.get_by_label("设置").click();
    harness.run_steps(4);
    harness.get_by_label("市场").click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("Danmo 精选").next().is_some());
    assert!(harness
        .query_all_by_label("缓存时间（小时）")
        .next()
        .is_some());

    harness.get_by_label("添加来源").click();
    harness.run_steps(2);
    harness.get_by_label("保存").click();
    harness.run_steps(2);
    assert!(harness
        .query_all_by_label("市场配置操作失败")
        .next()
        .is_some());

    harness
        .query_all_by_role_and_label(egui::Role::TextInput, "仓库 / 包 / 地址")
        .last()
        .unwrap()
        .set_text_value_accesskit("https://github.com/example/catalog");
    harness.run_steps(2);
    harness.get_by_label("保存").click();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label("市场配置已保存（演示数据）")
        .next()
        .is_some());
}
#[test]
fn settings_provider_create_dialog() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    harness.get_by_label("模块与设置").click();
    harness.run_steps(2);
    harness.get_by_label("设置").click();
    harness.run_steps(4);

    harness.get_by_label("添加提供商").click();
    harness.run_steps(3);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "搜索 Provider")
        .type_text("deepseek");
    harness.run_steps(2);
    harness
        .get_by_role_and_label(egui::Role::Button, "DeepSeek")
        .click();
    harness.run_steps(3);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "显示名称")
        .focus();
    harness
        .get_by_role_and_label(egui::Role::TextInput, "显示名称")
        .set_text_value_accesskit("Demo Provider");
    harness
        .get_by_role_and_label(egui::Role::TextInput, "API Key")
        .focus();
    harness
        .get_by_role_and_label(egui::Role::TextInput, "API Key")
        .type_text("demo-secret");
    harness.run_steps(2);
    harness.get_by_label("连接").click();
    harness.run_steps(3);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "搜索模型")
        .type_text("deepseek-new");
    harness.run_steps(2);
    harness
        .query_all_by_role_and_label(egui::Role::Switch, "deepseek-new")
        .last()
        .unwrap()
        .click();
    harness.run_steps(2);
    harness.get_by_label("完成").click();
    harness.run_steps(12);
    assert!(harness.query_all_by_label("Demo Provider").next().is_some());
    assert!(harness.query_all_by_label("添加提供商").next().is_some());
}

#[test]
fn settings_provider_api_key_page_is_focused() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    harness.get_by_label("模块与设置").click();
    harness.run_steps(2);
    harness.get_by_label("设置").click();
    harness.run_steps(4);
    harness.get_by_label("添加提供商").click();
    harness.run_steps(3);
    harness
        .get_by_role_and_label(egui::Role::Button, "DeepSeek")
        .click();
    harness.run_steps(3);

    assert!(harness
        .query_all_by_label("使用 API Key 连接")
        .next()
        .is_some());
    assert!(harness
        .query_all_by_role_and_label(egui::Role::TextInput, "显示名称")
        .next()
        .is_some());
    assert!(harness
        .query_all_by_role_and_label(egui::Role::TextInput, "API Key")
        .next()
        .is_some());
    assert!(harness.query_all_by_label("选择认证方式").next().is_none());
    assert!(harness
        .query_all_by_label("使用环境变量（未设置）")
        .next()
        .is_none());
    assert!(harness
        .query_all_by_role_and_label(egui::Role::TextInput, "Base URL（可选）")
        .next()
        .is_none());

    harness.get_by_label("高级设置").click();
    harness.run_steps(2);
    assert!(harness
        .query_all_by_role_and_label(egui::Role::TextInput, "Base URL（可选）")
        .next()
        .is_some());
}

#[test]
fn markdown_preview_and_source_are_separate_from_editing() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    open_panel(&mut harness, "文件");
    harness.get_by_label("README.md").click_accesskit();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("编辑").next().is_some());
    // The source/preview toggle lives in the overflow menu.
    harness.get_by_label("更多操作").click_accesskit();
    harness.run_steps(2);
    assert!(harness.query_all_by_label("查看源码").next().is_some());
    harness.get_by_label("查看源码").click();
    harness.run_steps(3);
    harness.get_by_label("更多操作").click_accesskit();
    harness.run_steps(2);
    assert!(harness.query_all_by_label("查看预览").next().is_some());
    harness.get_by_label("查看预览").click();
    harness.run_steps(3);
    harness.get_by_label("更多操作").click_accesskit();
    harness.run_steps(2);
    assert!(harness.query_all_by_label("查看源码").next().is_some());
}

#[test]
fn file_header_keeps_metadata_in_more_menu() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    open_panel(&mut harness, "文件");
    harness.get_by_label("README.md").click_accesskit();
    harness.run_steps(3);

    assert!(harness.query_all_by_label("文件信息").next().is_none());
    assert!(harness
        .query_all_by_label_contains("Markdown · ")
        .next()
        .is_none());
    assert!(harness.query_all_by_label("预览").next().is_some());
    assert!(harness.query_all_by_label("编辑").next().is_some());
    assert!(harness.query_all_by_label("更多操作").next().is_some());
    assert!(harness.query_all_by_label("关闭文件").next().is_some());

    harness.get_by_label("更多操作").click_accesskit();
    harness.run_steps(2);
    assert!(harness
        .query_all_by_label_contains("Markdown · ")
        .next()
        .is_some());
    assert!(harness.query_all_by_label("复制路径").next().is_some());
}

#[test]
fn html_source_can_open_in_browser_panel() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    open_panel(&mut harness, "文件");
    harness.get_by_label("samples").click_accesskit();
    harness.run_steps(3);
    harness.get_by_label("preview.html").click_accesskit();
    harness.run_steps(3);
    harness.get_by_label("更多操作").click_accesskit();
    harness.run_steps(2);
    assert!(harness
        .query_all_by_label("在浏览器中打开")
        .next()
        .is_some());
    harness.get_by_label("在浏览器中打开").click_accesskit();
    harness.run_steps(6);
    assert!(harness.query_all_by_label("后退").next().is_some());
    assert!(harness.query_all_by_label("前进").next().is_some());
}

#[test]
fn file_panel_filters_loaded_tree() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    open_panel(&mut harness, "文件");
    harness.get_by_label("samples").click_accesskit();
    harness.run_steps(3);
    // Filtering includes loaded descendants even after their branch closes.
    harness.get_by_label("samples").click_accesskit();
    harness.run_steps(2);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "筛选文件")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "筛选文件")
        .type_text("sample.pdf");
    harness.run_steps(3);
    assert!(harness.query_all_by_label("sample.pdf").next().is_some());
    assert!(harness.query_all_by_label("sample.docx").next().is_none());
    harness.get_by_label("清除").click_accesskit();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("sample.docx").next().is_none());
    harness.get_by_label("samples").click_accesskit();
    harness.run_steps(2);
    assert!(harness.query_all_by_label("sample.docx").next().is_some());
}

#[test]
fn document_files_use_dedicated_read_only_viewers() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    open_panel(&mut harness, "文件");
    harness.get_by_label("samples").click_accesskit();
    harness.run_steps(3);
    for (name, kind) in [
        ("sample.pdf", "PDF"),
        ("sample.docx", "Word"),
        ("sample.xlsx", "Sheet"),
        ("sample.pptx", "Slides"),
        ("architecture.png", "Image"),
    ] {
        harness.get_by_label(name).click_accesskit();
        harness.run_steps(8);
        assert!(harness.query_all_by_label("无法预览文件").next().is_none());
        // Type and metadata live together at the top of the overflow menu.
        harness.get_by_label("更多操作").click_accesskit();
        harness.run_steps(2);
        assert!(harness.query_all_by_label_contains(kind).next().is_some());
        harness.get_by_label("更多操作").click_accesskit();
        harness.run_steps(2);
    }
}

#[test]
fn file_edit_saves_in_demo() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    open_panel(&mut harness, "文件");
    harness.get_by_label("notes.txt").click();
    harness.run_steps(3);

    harness.get_by_label("编辑").click();
    harness.run_steps(3);
    let editor = harness
        .get_all_by_role(egui::Role::TextInput)
        .find(|node| node.value().as_deref() == Some("notes from demo"))
        .expect("source editor must open with raw file text");
    editor.focus();
    harness.run_steps(1);
    harness
        .get_all_by_role(egui::Role::TextInput)
        .find(|node| node.is_focused())
        .expect("focused source editor")
        .type_text(" + edited");
    harness.run_steps(3);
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
    open_panel(&mut harness, "变更");

    harness
        .get_all_by_role(egui::Role::CheckBox)
        .next()
        .expect("stage checkbox")
        .click();
    harness.run_steps(2);

    harness.get_by_label("提交").click();
    harness.run_steps(2);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "提交信息")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "提交信息")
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
    open_panel(&mut harness, "表格");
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

    harness.get_by_label("demo-row").click();
    harness.run_steps(2);
    harness.get_by_label("删除行").click_accesskit();
    harness.run_steps(2);
    assert!(harness
        .query_all_by_label("删除后不可恢复。")
        .next()
        .is_some());
    harness
        .get_all_by_role_and_label(egui::Role::Button, "删除")
        .next()
        .expect("confirm")
        .click_accesskit();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("demo-row").next().is_none());
}

#[test]
fn ai_review_diff_and_actions() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    open_panel(&mut harness, "检查器");
    harness.get_by_label("AI 审查").click_accesskit();
    harness.run_steps(2);
    harness.get_by_label("查看 diff").click_accesskit();
    harness.run_steps(3);
    assert!(harness
        .query_all_by_label_contains("new line")
        .next()
        .is_some());
    harness
        .get_all_by_label("关闭")
        .last()
        .expect("close diff dialog")
        .click_accesskit();
    harness.run_steps(2);

    harness.get_by_label("还原").click_accesskit();
    harness.run_steps(2);
    assert!(harness
        .query_all_by_label_contains("已还原")
        .next()
        .is_some());
}

#[test]
fn session_actions_omit_turn_log_download() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    harness.get_by_label("会话操作").click_accesskit();
    harness.run_steps(2);
    assert!(
        harness.query_all_by_label("下载回合日志").next().is_none(),
        "turn log download belongs on each finished turn, not the session menu"
    );
    assert!(harness
        .query_all_by_label("导出会话 JSONL")
        .next()
        .is_some());
    harness.get_by_label("创建快照").click_accesskit();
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
    clear_pending(&mut harness);
    stop_demo_turn(&mut harness);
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
    assert!(harness
        .query_all_by_label("/brainstorming")
        .next()
        .is_some());
    assert!(app.borrow().as_ref().unwrap().draft().is_empty());
}

#[test]
fn composer_popovers_share_geometry() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    clear_pending(&mut harness);
    stop_demo_turn(&mut harness);
    harness.get_by_label("选择技能").click_accesskit();
    harness.run_steps(3);
    let skill = harness
        .get_by_role_and_label(egui::Role::TextInput, "搜索技能")
        .rect();
    harness.get_by_label("选择技能").click_accesskit();
    harness.run_steps(2);
    harness.get_by_label("选择专家").click_accesskit();
    harness.run_steps(3);
    let expert = harness
        .get_by_role_and_label(egui::Role::TextInput, "搜索专家")
        .rect();
    // Both pickers anchor to the same composer edge and use the same fixed
    // list height, so their frames must coincide horizontally and vertically.
    assert!(
        (skill.left() - expert.left()).abs() <= 1.0,
        "picker left differs: {} vs {}",
        skill.left(),
        expert.left()
    );
    assert!(
        (skill.width() - expert.width()).abs() <= 1.0,
        "picker width differs: {} vs {}",
        skill.width(),
        expert.width()
    );
    assert!(
        (skill.top() - expert.top()).abs() <= 1.0,
        "picker height differs: top {} vs {}",
        skill.top(),
        expert.top()
    );
}

#[test]
fn computer_activity_chip_opens_desktop_window() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    harness.get_by_label("详情").click_accesskit();
    harness.run_steps(2);
    harness.get_by_label("Computer 活动中").click_accesskit();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("桌面预览").next().is_some());
}

#[test]
fn skill_chip_send_clears_chips() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    clear_pending(&mut harness);
    stop_demo_turn(&mut harness);
    harness.get_by_label("选择技能").click_accesskit();
    harness.run_steps(2);
    harness
        .get_by_role_and_label(egui::Role::Button, "brainstorming")
        .click_accesskit();
    harness.run_steps(2);
    harness.get_by_label("选择技能").click_accesskit();
    harness.run_steps(2);
    harness.get_by_role(egui::Role::MultilineTextInput).focus();
    harness.run_steps(1);
    harness
        .get_by_role(egui::Role::MultilineTextInput)
        .type_text("用它梳理方案");
    harness.run_steps(1);
    harness.get_by_label("发送").click_accesskit();
    harness.run_steps(3);
    assert!(app.borrow().as_ref().unwrap().draft().is_empty());
    assert!(harness
        .query_all_by_label("/brainstorming")
        .next()
        .is_none());
}

#[test]
fn expert_chip_toggle_and_send() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    clear_pending(&mut harness);
    stop_demo_turn(&mut harness);
    harness.get_by_label("选择专家").click_accesskit();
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
    harness.get_by_label("模块与设置").click();
    harness.run_steps(2);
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
fn english_locale_buttons_are_translated() {
    let (mut harness, app) = harness();
    danmo_work_native::i18n::set_locale(danmo_work_native::i18n::Locale::En);
    harness.run_steps(4);
    for label in [
        "New session",
        "Stop",
        "Allow once",
        "Allow for session",
        "Reject",
    ] {
        assert!(
            harness.query_all_by_label(label).next().is_some(),
            "missing English button: {label}"
        );
    }
    for label in ["新会话", "停止", "允许一次", "本会话允许", "拒绝"] {
        assert!(
            harness.query_all_by_label(label).next().is_none(),
            "Chinese button leaked into English locale: {label}"
        );
    }
    app.borrow_mut()
        .as_mut()
        .unwrap()
        .open_module(danmo_work_native::modules::Module::Settings);
    harness.run_steps(4);
    for label in ["Back to sessions", "Refresh", "Add provider"] {
        assert!(
            harness.query_all_by_label(label).next().is_some(),
            "missing English settings button: {label}"
        );
    }
    assert!(harness.query_all_by_label("添加提供商").next().is_none());
    app.borrow_mut()
        .as_mut()
        .unwrap()
        .open_module(danmo_work_native::modules::Module::Skills);
    harness.run_steps(4);
    for label in ["Back to sessions", "Refresh", "New skill"] {
        assert!(
            harness.query_all_by_label(label).next().is_some(),
            "missing English module button: {label}"
        );
    }
    assert!(harness.query_all_by_label("新建技能").next().is_none());
    danmo_work_native::i18n::set_locale(danmo_work_native::i18n::Locale::Zh);
}

#[test]
fn appearance_keeps_scheme_without_theme_catalog() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    app.borrow_mut()
        .as_mut()
        .unwrap()
        .open_module(danmo_work_native::modules::Module::Settings);
    harness.run_steps(4);
    harness.get_by_label("外观").click_accesskit();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("配色方案").next().is_some());
    assert!(harness
        .query_all_by_role_and_label(egui::Role::ComboBox, "主题")
        .next()
        .is_none());
    assert!(harness.query_all_by_label("搜索主题").next().is_none());
}

#[test]
fn provider_delete_asks_for_confirmation() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    app.borrow_mut()
        .as_mut()
        .unwrap()
        .open_module(danmo_work_native::modules::Module::Settings);
    harness.run_steps(4);
    harness
        .get_all_by_role_and_label(egui::Role::Button, "删除")
        .next()
        .expect("provider delete")
        .click_accesskit();
    harness.run_steps(3);
    assert!(
        harness.query_all_by_label("确认删除").next().is_some(),
        "provider delete should open a confirmation dialog"
    );
    harness
        .get_all_by_role_and_label(egui::Role::Button, "取消")
        .next()
        .expect("cancel confirm")
        .click_accesskit();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("确认删除").next().is_none());
}

#[test]
fn ai_diff_hunk_selection() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    open_panel(&mut harness, "检查器");
    harness.get_by_label("AI 审查").click_accesskit();
    harness.run_steps(2);
    harness.get_by_label("查看 diff").click_accesskit();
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
    open_panel(&mut harness, "变更");
    harness.get_by_label("远程与凭据").click_accesskit();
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
fn ask_dismiss_hides_form_and_shows_note() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    // The dock answers one request at a time: clear the permission first.
    harness
        .get_all_by_label("允许一次")
        .next()
        .expect("dock approval")
        .click_accesskit();
    harness.run_steps(3);
    harness
        .get_all_by_label("忽略")
        .next()
        .expect("dock dismiss")
        .click_accesskit();
    harness.run_steps(3);
    assert!(app.borrow().as_ref().unwrap().ask_dismissed("demo-ask-1"));
    assert!(harness.query_all_by_label("已忽略").next().is_none());
    assert!(harness.query_all_by_label("发送回答").next().is_none());
    harness
        .get_all_by_label_contains("ask_user")
        .next()
        .expect("ordinary ask_user tool")
        .click_accesskit();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("已忽略").next().is_some());
}

#[test]
fn dock_answers_one_request_at_a_time() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    // Three requests wait; only the oldest is on the dock, with a counter.
    assert!(harness.query_all_by_label("1 / 3").next().is_some());
    assert_eq!(
        harness.query_all_by_label("允许一次").count(),
        1,
        "one approval on the dock"
    );
    harness
        .get_all_by_label("允许一次")
        .next()
        .expect("dock approval")
        .click_accesskit();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("1 / 2").next().is_some());
    // The question is next; its number shortcut answers it.
    harness.event(egui::Event::Key {
        key: egui::Key::Num1,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::default(),
    });
    harness.run_steps(3);
    assert!(app.borrow().as_ref().unwrap().ask_answered("demo-ask-1"));
    // Permission keeps its settled footnote; ask_user is a plain tool until expanded.
    assert!(harness.query_all_by_label("已允许").next().is_some());
    assert!(harness.query_all_by_label("已回答").next().is_none());
    harness
        .get_all_by_label_contains("ask_user")
        .next()
        .expect("ordinary ask_user tool")
        .click_accesskit();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("已回答").next().is_some());
}

#[test]
fn draft_session_keeps_its_composer_while_requests_wait() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    harness.get_by_label("新会话").click();
    harness.run_steps(3);
    // The previous session's requests must not replace the draft composer.
    assert!(harness.query_all_by_label("发送").next().is_some());
    assert!(harness.query_all_by_label("允许一次").next().is_none());
}

#[test]
fn workspace_root_mention_picker_selects_and_dismisses() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    clear_pending(&mut harness);
    stop_demo_turn(&mut harness);
    harness.get_by_role(egui::Role::MultilineTextInput).focus();
    harness.run_steps(1);
    harness
        .get_by_role(egui::Role::MultilineTextInput)
        .type_text("@");
    harness.run_steps(3);

    for label in ["@main", "@docs"] {
        assert!(
            harness.query_all_by_label(label).next().is_some(),
            "missing root candidate: {label}"
        );
    }
    harness.key_press(egui::Key::ArrowDown);
    harness.run_steps(2);
    harness.key_press(egui::Key::Enter);
    harness.run_steps(3);
    assert_eq!(app.borrow().as_ref().unwrap().draft(), "@docs ");
    assert!(harness.query_all_by_label("@main").next().is_none());

    harness.get_by_role(egui::Role::MultilineTextInput).focus();
    harness.run_steps(1);
    harness
        .get_by_role(egui::Role::MultilineTextInput)
        .type_text("@");
    harness.run_steps(3);
    assert!(
        harness.query_all_by_label("@main").next().is_some(),
        "root picker did not reopen; draft={:?}",
        app.borrow().as_ref().unwrap().draft()
    );
    harness.key_press(egui::Key::Escape);
    harness.run_steps(2);
    assert!(harness.query_all_by_label("@main").next().is_none());
    assert_eq!(app.borrow().as_ref().unwrap().draft(), "@docs @");
}

#[test]
fn workspace_root_mention_ignores_email() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    clear_pending(&mut harness);
    stop_demo_turn(&mut harness);
    harness.get_by_role(egui::Role::MultilineTextInput).focus();
    harness.run_steps(1);
    harness
        .get_by_role(egui::Role::MultilineTextInput)
        .type_text("mail@example.com");
    harness.run_steps(3);

    assert_eq!(app.borrow().as_ref().unwrap().draft(), "mail@example.com");
    assert!(harness.query_all_by_label("@main").next().is_none());
    assert!(harness.query_all_by_label("@docs").next().is_none());
}

#[test]
fn slash_picker_answers_the_keyboard() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    clear_pending(&mut harness);
    stop_demo_turn(&mut harness);
    harness.get_by_role(egui::Role::MultilineTextInput).focus();
    harness.run_steps(1);
    harness
        .get_by_role(egui::Role::MultilineTextInput)
        .type_text("/");
    harness.run_steps(3);
    let key = |key: egui::Key| egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::default(),
    };
    // Down moves to the second skill, Enter inserts it without a newline.
    harness.event(key(egui::Key::ArrowDown));
    harness.run_steps(2);
    harness.event(key(egui::Key::Enter));
    harness.run_steps(2);
    assert!(harness
        .query_all_by_label("/white-model-previz")
        .next()
        .is_some());
    assert!(app.borrow().as_ref().unwrap().draft().is_empty());
}

#[test]
fn tool_row_opens_its_file_in_the_files_panel() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    clear_pending(&mut harness);
    harness.get_by_label("停止").click_accesskit();
    harness.get_by_label("清空队列").click_accesskit();
    harness.run_steps(3);
    // The link appears on hover, like every other row action.
    harness
        .query_all_by_label_contains("read_file")
        .next()
        .expect("read row")
        .scroll_to_me();
    harness.run_steps(4);
    // Hover twice: the row may still be moving while the scroll settles.
    for _ in 0..2 {
        harness
            .query_all_by_label_contains("read_file")
            .next()
            .expect("read row")
            .hover();
        harness.run_steps(2);
    }
    harness.get_by_label("查看文件").click();
    harness.run_steps(4);
    // The Files tab opens on the file's directory with the file selected.
    assert!(harness
        .query_all_by_label_contains("README.md")
        .next()
        .is_some());
}
#[test]
fn search_box_arrows_walk_the_sessions() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    assert_eq!(app.borrow().as_ref().unwrap().selected_id(), Some("demo-1"));
    harness
        .get_by_role_and_label(egui::Role::TextInput, "搜索会话或项目")
        .focus();
    // A field keeps its arrow keys from the frame after it gains focus.
    harness.run_steps(3);
    harness.event(egui::Event::Key {
        key: egui::Key::ArrowDown,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::default(),
    });
    harness.run_steps(3);
    let next = app
        .borrow()
        .as_ref()
        .unwrap()
        .selected_id()
        .map(str::to_owned);
    assert_ne!(next.as_deref(), Some("demo-1"));
    harness.event(egui::Event::Key {
        key: egui::Key::ArrowUp,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::default(),
    });
    harness.run_steps(3);
    assert_eq!(app.borrow().as_ref().unwrap().selected_id(), Some("demo-1"));
}
#[test]
fn skill_chip_remove() {
    let (mut harness, app) = harness();
    harness.run_steps(4);
    clear_pending(&mut harness);
    stop_demo_turn(&mut harness);
    harness.get_by_label("选择技能").click_accesskit();
    harness.run_steps(2);
    harness
        .get_by_role_and_label(egui::Role::Button, "brainstorming")
        .click_accesskit();
    harness.run_steps(2);
    harness.get_by_label("选择技能").click_accesskit();
    harness.run_steps(2);
    assert!(harness
        .query_all_by_label("/brainstorming")
        .next()
        .is_some());
    harness.get_by_label("移除技能").click_accesskit();
    harness.run_steps(2);
    assert!(harness
        .query_all_by_label("/brainstorming")
        .next()
        .is_none());
    assert!(app.borrow().as_ref().unwrap().draft().is_empty());
}

#[test]
fn usage_drill_entry_from_inspector() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    open_panel(&mut harness, "检查器");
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
    clear_pending(&mut harness);
    harness.get_by_label("添加附件").click();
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
    clear_pending(&mut harness);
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

#[test]
fn office_file_preview_toggles_editing_and_copies_content() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    open_panel(&mut harness, "文件");
    harness.get_by_label("samples").click_accesskit();
    harness.run_steps(3);
    harness.get_by_label("sample.docx").click_accesskit();
    harness.run_steps(4);
    assert!(harness.query_all_by_label("预览").next().is_some());
    assert!(harness.query_all_by_label("撤销").next().is_none());
    harness.get_by_label("更多操作").click_accesskit();
    harness.run_steps(2);
    assert!(harness.query_all_by_label("复制内容").next().is_some());
    harness.get_by_label("复制内容").click();
    let mut copied = None;
    for _ in 0..4 {
        harness.step();
        if let Some(text) = harness
            .output()
            .platform_output
            .commands
            .iter()
            .find_map(|command| match command {
                egui::OutputCommand::CopyText(text) => Some(text.clone()),
                _ => None,
            })
        {
            copied = Some(text);
        }
    }
    assert!(harness
        .query_all_by_label_contains("已复制内容")
        .next()
        .is_some());
    let copied = copied.expect("document content copied");
    assert!(copied.contains("Danmo UI"), "copied: {copied:?}");
    harness.get_by_label("编辑").click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("撤销").next().is_some());
    harness.get_by_label("预览").click();
    harness.run_steps(3);
    assert!(harness.query_all_by_label("撤销").next().is_none());
}

#[test]
fn user_message_branch_lives_in_the_message_menu() {
    let (mut harness, _app) = harness();
    harness.run_steps(4);
    clear_pending(&mut harness);
    assert!(
        harness.query_all_by_label("从此消息分支").next().is_none(),
        "branch action should stay out of the reading flow until the message menu opens"
    );
    harness.get_by_label("消息操作").click();
    harness.run_steps(3);
    harness.get_by_label("从此消息分支").click();
    harness.run_steps(3);
    assert!(
        harness
            .query_all_by_label_contains("已创建会话分支")
            .next()
            .is_some(),
        "choosing the menu item should create a branch"
    );
}
