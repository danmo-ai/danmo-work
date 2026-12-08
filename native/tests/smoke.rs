//! Headless smoke tests for the native shell (demo data, no network).

use std::cell::RefCell;
use std::rc::Rc;

use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;

use danmo_work_native::NativeApp;

fn harness() -> (Harness<'static, ()>, Rc<RefCell<Option<NativeApp>>>) {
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

    for label in ["Danmo Work", "重构方案讨论", "read_file", "只读模式"] {
        assert!(
            harness.query_all_by_label(label).next().is_some(),
            "missing label: {label}"
        );
    }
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
    harness.get_by_label("隐藏检查器").click();
    harness.run_steps(3);
    assert!(!app.borrow().as_ref().unwrap().inspector_open());
}
