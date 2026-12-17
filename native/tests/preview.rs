//! Manual visual preview of the native shell.

use egui_kittest::kittest::Queryable;

use danmo_work_native::NativeApp;
use egui_kittest::Harness;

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

#[test]
#[ignore = "renders a PNG for manual visual review"]
fn preview_native() {
    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let mut app: Option<NativeApp> = None;
    let mut harness = Harness::builder()
        .with_size([1280.0, 860.0])
        .with_pixels_per_point(1.0)
        .build_ui(move |ui| {
            let app = app.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
            app.show_ui(ui);
        });
    for _ in 0..6 {
        harness.step();
    }
    let image = harness.render().expect("render native shell");
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../out/run/preview-native.png");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    image.save(&path).expect("save preview");
    println!("wrote {}", path.display());
    harness.get_by_label("会话操作").click_accesskit();
    harness.run_steps(2);
    harness
        .render()
        .unwrap()
        .save("../out/run/session-actions-menu.png")
        .unwrap();
}

#[test]
#[ignore = "renders permission and ask_user dock states"]
fn preview_request_states() {
    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let mut app: Option<NativeApp> = None;
    let mut harness = Harness::builder()
        .with_size([1280.0, 860.0])
        .with_pixels_per_point(1.0)
        .build_ui(move |ui| {
            let app = app.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
            app.show_ui(ui);
        });
    harness.run_steps(6);
    harness
        .render()
        .unwrap()
        .save("../out/run/request-permission.png")
        .unwrap();
    harness
        .get_all_by_label("允许一次")
        .last()
        .expect("permission action")
        .click_accesskit();
    harness.run_steps(12);
    harness
        .render()
        .unwrap()
        .save("../out/run/request-question.png")
        .unwrap();
}

#[test]
#[ignore = "renders a PNG for manual visual review"]
fn preview_compose() {
    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let mut app: Option<NativeApp> = None;
    let mut harness = Harness::builder()
        .with_size([1280.0, 860.0])
        .with_pixels_per_point(1.0)
        .build_ui(move |ui| {
            let app = app.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
            app.show_ui(ui);
        });
    for _ in 0..6 {
        harness.step();
    }
    harness.get_by_label("新会话").click();
    for _ in 0..3 {
        harness.step();
    }
    let image = harness.render().expect("render compose");
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../out/run/preview-native-compose.png");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    image.save(&path).expect("save preview");
    println!("wrote {}", path.display());
}

#[test]
#[ignore = "renders a live scroll PNG (requires backend on :7801)"]
fn preview_live_long_code_scroll() {
    use std::time::Duration;
    let mut app: Option<NativeApp> = None;
    let mut harness = Harness::builder()
        .with_size([1280.0, 860.0])
        .allow_missing_glyphs()
        .with_pixels_per_point(1.0)
        .build_ui(move |ui| {
            let app = app.get_or_insert_with(|| NativeApp::new(ui.ctx()));
            app.show_ui(ui);
        });
    for _ in 0..20 {
        harness.step();
        std::thread::sleep(Duration::from_millis(120));
    }
    harness.get_by_label("制作简单网页小游戏").click();
    for _ in 0..4 {
        harness.step();
        std::thread::sleep(Duration::from_millis(200));
    }
    open_panel(&mut harness, "文件");
    for _ in 0..3 {
        harness.step();
        std::thread::sleep(Duration::from_millis(200));
    }
    harness.get_by_label("beauty.svg").click();
    for _ in 0..4 {
        harness.step();
        std::thread::sleep(Duration::from_millis(200));
    }
    harness.event(egui::Event::PointerMoved(egui::pos2(1050.0, 520.0)));
    harness.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -620.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
        modifiers: egui::Modifiers::default(),
    });
    for _ in 0..4 {
        harness.step();
    }
    let image = harness.render().expect("render live scroll");
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../out/run/preview-native-scroll.png");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    image.save(&path).expect("save preview");
    println!("wrote {}", path.display());
}

#[test]
#[ignore = "renders a PNG for manual visual review"]
fn preview_browser() {
    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let mut app: Option<NativeApp> = None;
    let mut harness = Harness::builder()
        .with_size([1280.0, 860.0])
        .with_pixels_per_point(1.0)
        .build_ui(move |ui| {
            let app = app.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
            app.show_ui(ui);
        });
    for _ in 0..6 {
        harness.step();
    }
    open_panel(&mut harness, "浏览器");
    for _ in 0..3 {
        harness.step();
    }
    let image = harness.render().expect("render browser");
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../out/run/preview-native-browser.png");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    image.save(&path).expect("save preview");
    println!("wrote {}", path.display());
}

#[test]
#[ignore = "renders a PNG for manual visual review"]
fn preview_composer_popups() {
    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let mut app: Option<NativeApp> = None;
    let mut harness = Harness::builder()
        .with_size([1280.0, 860.0])
        .with_pixels_per_point(1.0)
        .build_ui(move |ui| {
            let app = app.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
            app.show_ui(ui);
        });
    for _ in 0..6 {
        harness.step();
    }
    // Clear decisions and the running state so both button pickers are live.
    for _ in 0..4 {
        if let Some(approve) = harness.query_all_by_label("允许一次").last() {
            approve.click_accesskit();
            harness.run_steps(2);
        }
        if let Some(dismiss) = harness.query_all_by_label("忽略").last() {
            dismiss.click_accesskit();
            harness.run_steps(2);
        }
    }
    if harness.query_all_by_label("取消运行").next().is_some() {
        harness.get_by_label("取消运行").click_accesskit();
        harness.run_steps(6);
    }
    if harness.query_all_by_label("清空队列").next().is_some() {
        harness.get_by_label("清空队列").click_accesskit();
        harness.run_steps(3);
    }

    harness.get_by_label("选择技能").click_accesskit();
    harness.run_steps(4);
    let image = harness.render().expect("render skill picker");
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../out/run/preview-native-skill-picker.png");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    image.save(&path).expect("save skill picker preview");

    harness.get_by_label("选择技能").click_accesskit();
    harness.run_steps(2);
    harness.get_by_label("选择专家").click_accesskit();
    harness.run_steps(4);
    let image = harness.render().expect("render expert picker");
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../out/run/preview-native-popups.png");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    image.save(&path).expect("save expert picker preview");

    harness.get_by_label("选择专家").click_accesskit();
    harness.run_steps(2);
    harness.get_by_role(egui::Role::MultilineTextInput).focus();
    harness.run_steps(1);
    harness
        .get_by_role(egui::Role::MultilineTextInput)
        .type_text("/");
    harness.run_steps(4);
    let image = harness.render().expect("render slash picker");
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../out/run/preview-native-slash.png");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    image.save(&path).expect("save slash picker preview");
    println!("wrote {}", path.display());
}
#[test]
#[ignore = "renders a PNG for manual visual review"]
fn preview_session_board() {
    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let mut app: Option<NativeApp> = None;
    let mut harness = Harness::builder()
        .with_size([1280.0, 860.0])
        .with_pixels_per_point(1.0)
        .build_ui(move |ui| {
            let app = app.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
            app.show_ui(ui);
        });
    for _ in 0..6 {
        harness.step();
    }
    harness.get_by_label("看板").click();
    for _ in 0..4 {
        harness.step();
    }
    let image = harness.render().expect("render session board");
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../out/run/preview-native-board.png");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    image.save(&path).expect("save preview");
    println!("wrote {}", path.display());
}
#[test]
#[ignore = "renders a PNG per right-column panel for manual visual review"]
fn preview_right_tabs() {
    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    for (label, name) in [
        ("变更", "changes"),
        ("表格", "tables"),
        ("终端", "terminal"),
        ("检查器", "inspector"),
        ("浏览器", "browser"),
    ] {
        let mut app: Option<NativeApp> = None;
        let mut harness = Harness::builder()
            .with_size([1280.0, 860.0])
            .with_pixels_per_point(1.0)
            .build_ui(move |ui| {
                let app = app.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
                app.show_ui(ui);
            });
        for _ in 0..6 {
            harness.step();
        }
        open_panel(&mut harness, label);
        for _ in 0..4 {
            harness.step();
        }
        let image = harness.render().expect("render right tab");
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../out/run/preview-native-{name}.png"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        image.save(&path).expect("save preview");
        println!("wrote {}", path.display());
    }
}
#[test]
#[ignore = "renders a PNG for manual visual review"]
fn preview_files_split() {
    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let mut app: Option<NativeApp> = None;
    let mut harness = Harness::builder()
        .with_size([1280.0, 860.0])
        .with_pixels_per_point(1.0)
        .build_ui(move |ui| {
            let app = app.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
            app.show_ui(ui);
        });
    for _ in 0..6 {
        harness.step();
    }
    open_panel(&mut harness, "文件");
    harness.get_by_label("src").click();
    for _ in 0..2 {
        harness.step();
    }
    harness.get_by_label("main.rs").click();
    for _ in 0..3 {
        harness.step();
    }
    let image = harness.render().expect("render files split");
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../out/run/preview-native-files.png");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    image.save(&path).expect("save preview");
    println!("wrote {}", path.display());
}

#[test]
#[ignore = "renders a PNG for manual visual review"]
fn preview_trajectory() {
    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let mut app: Option<NativeApp> = None;
    let mut harness = Harness::builder()
        .with_size([1280.0, 860.0])
        .with_pixels_per_point(1.0)
        .build_ui(move |ui| {
            let app = app.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
            app.show_ui(ui);
        });
    for _ in 0..6 {
        harness.step();
    }
    open_panel(&mut harness, "轨迹");
    for _ in 0..3 {
        harness.step();
    }
    let image = harness.render().expect("render trajectory");
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../out/run/preview-native-trajectory.png");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    image.save(&path).expect("save preview");
    println!("wrote {}", path.display());
}

#[test]
#[ignore = "debug wide layout"]
fn preview_trajectory_wide() {
    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let mut app: Option<NativeApp> = None;
    let mut harness = Harness::builder()
        .with_size([1600.0, 900.0])
        .with_pixels_per_point(1.0)
        .build_ui(move |ui| {
            let app = app.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
            app.show_ui(ui);
        });
    for _ in 0..6 {
        harness.step();
    }
    open_panel(&mut harness, "轨迹");
    for _ in 0..3 {
        harness.step();
    }
    let image = harness.render().expect("render trajectory");
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../out/run/preview-native-trajectory-wide.png");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    image.save(&path).expect("save preview");
    println!("wrote {}", path.display());
}

#[test]
#[ignore = "renders a PNG for manual visual review"]
fn preview_collapsed_rail() {
    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let mut app: Option<NativeApp> = None;
    let mut harness = Harness::builder()
        .with_size([1280.0, 860.0])
        .with_pixels_per_point(1.0)
        .build_ui(move |ui| {
            let app = app.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
            app.show_ui(ui);
        });
    for _ in 0..6 {
        harness.step();
    }
    harness
        .get_by_role_and_label(egui::Role::Button, "收起左面板")
        .click();
    for _ in 0..3 {
        harness.step();
    }
    let image = harness.render().expect("render collapsed rail");
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../out/run/preview-native-rail.png");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    image.save(&path).expect("save preview");
    println!("wrote {}", path.display());
}

#[test]
#[ignore = "renders a PNG for manual visual review"]
fn preview_settings() {
    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let mut app: Option<NativeApp> = None;
    let mut harness = Harness::builder()
        .with_size([1280.0, 860.0])
        .with_pixels_per_point(1.0)
        .build_ui(move |ui| {
            let app = app.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
            app.show_ui(ui);
        });
    for _ in 0..6 {
        harness.step();
    }
    harness.get_by_label("模块与设置").click();
    harness.run_steps(2);
    harness.get_by_label("设置").click();
    for _ in 0..4 {
        harness.step();
    }
    let image = harness.render().expect("render settings");
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../out/run/preview-native-settings.png");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    image.save(&path).expect("save preview");
    println!("wrote {}", path.display());

    harness.get_all_by_label("编辑").next().unwrap().click();
    harness.run_steps(3);
    let image = harness.render().expect("render provider dialog");
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../out/run/preview-native-settings-provider.png");
    image.save(&path).expect("save provider preview");
    println!("wrote {}", path.display());

    harness.get_by_label("关闭").click_accesskit();
    harness.run_steps(2);
    harness.get_by_label("搜索").click();
    harness.run_steps(3);
    harness.get_by_label("高级选项").click();
    harness.run_steps(2);
    let image = harness.render().expect("render search settings");
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../out/run/preview-native-settings-search.png");
    image.save(&path).expect("save search preview");
    println!("wrote {}", path.display());

    harness
        .get_by_role_and_label(egui::Role::Button, "运行时")
        .click_accesskit();
    harness.run_steps(3);
    let image = harness.render().expect("render runtime settings");
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../out/run/preview-native-settings-runtime.png");
    image.save(&path).expect("save runtime preview");
    println!("wrote {}", path.display());

    harness.get_by_label("外观").click();
    harness.run_steps(3);
    let image = harness.render().expect("render appearance settings");
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../out/run/preview-native-settings-appearance.png");
    image.save(&path).expect("save appearance preview");
    println!("wrote {}", path.display());

    harness
        .get_by_role_and_label(egui::Role::Button, "主题")
        .click_accesskit();
    harness.run_steps(3);
    let image = harness.render().expect("render theme picker");
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../out/run/preview-native-theme-picker.png");
    image.save(&path).expect("save theme picker preview");
    println!("wrote {}", path.display());
}

#[test]
#[ignore = "renders a PNG for manual visual review"]
fn preview_attachment() {
    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let dir = std::env::temp_dir().join("danmo-native-preview-attach");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("screenshot.png");
    std::fs::write(&path, vec![0u8; 2048]).unwrap();

    let mut app: Option<NativeApp> = None;
    let mut harness = Harness::builder()
        .with_size([1280.0, 860.0])
        .with_pixels_per_point(1.0)
        .build_ui(move |ui| {
            let app = app.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
            app.show_ui(ui);
        });
    for _ in 0..6 {
        harness.step();
    }
    // The dock stands in the composer's place while requests wait; answer
    // them so the composer's attach action is back.
    for _ in 0..4 {
        if let Some(approve) = harness.query_all_by_label("允许一次").last() {
            approve.click();
            harness.run_steps(2);
        }
        if let Some(dismiss) = harness.query_all_by_label("忽略").last() {
            dismiss.click();
            harness.run_steps(2);
        }
    }
    harness.run_steps(6);
    harness.get_by_label("添加附件").click();
    for _ in 0..3 {
        harness.step();
    }
    harness
        .get_by_role_and_label(egui::Role::TextInput, "图片路径")
        .focus();
    harness.step();
    harness
        .get_by_role_and_label(egui::Role::TextInput, "图片路径")
        .type_text(path.to_str().unwrap());
    harness.step();
    harness.get_by_label("添加").click();
    for _ in 0..3 {
        harness.step();
    }
    let image = harness.render().expect("render attachment");
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../out/run/preview-native-attachment.png");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    image.save(&path).expect("save preview");
    println!("wrote {}", path.display());
}

#[test]
#[ignore = "renders a PNG for manual visual review"]
fn preview_modules() {
    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    use std::cell::RefCell;
    use std::rc::Rc;

    for (module, name) in [
        (danmo_work_native::modules::Module::Usage, "usage"),
        (danmo_work_native::modules::Module::Workers, "workers"),
        (danmo_work_native::modules::Module::Knowledge, "knowledge"),
        (danmo_work_native::modules::Module::Skills, "skills"),
        (danmo_work_native::modules::Module::Plugins, "plugins"),
        (danmo_work_native::modules::Module::Mcp, "mcp"),
        (
            danmo_work_native::modules::Module::Automations,
            "automations",
        ),
    ] {
        let app: Rc<RefCell<Option<NativeApp>>> = Rc::new(RefCell::new(None));
        let handle = app.clone();
        let mut harness = Harness::builder()
            .with_size([1280.0, 860.0])
            .with_pixels_per_point(1.0)
            .build_ui(move |ui| {
                let mut guard = handle.borrow_mut();
                let app = guard.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
                app.show_ui(ui);
            });
        for _ in 0..4 {
            harness.step();
        }
        app.borrow_mut().as_mut().unwrap().open_module(module);
        for _ in 0..4 {
            harness.step();
        }
        if name == "knowledge" {
            harness
                .get_all_by_role_and_label(egui::Role::Button, "开源 Web UI 自动化路线与选型")
                .next()
                .expect("knowledge document")
                .click_accesskit();
            harness.run_steps(4);
        }
        let image = harness.render().expect("render module");
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../out/run/preview-native-{name}.png"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        image.save(&path).expect("save preview");
        println!("wrote {}", path.display());

        if name == "workers" {
            harness
                .get_by_role_and_label(egui::Role::Button, "Analyst")
                .click_accesskit();
            harness.run_steps(3);
            let image = harness.render().expect("render custom worker");
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../out/run/preview-native-workers-custom.png");
            image.save(&path).expect("save custom worker preview");
            println!("wrote {}", path.display());

            harness.get_by_label("提示词").click_accesskit();
            harness.run_steps(3);
            let image = harness.render().expect("render workers prompt");
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../out/run/preview-native-workers-prompt.png");
            image.save(&path).expect("save workers prompt preview");
            println!("wrote {}", path.display());
        }

        if matches!(name, "skills" | "plugins" | "mcp") {
            harness.get_by_label("市场").click_accesskit();
            harness.run_steps(4);
            let image = harness.render().expect("render market");
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(format!("../out/run/preview-native-{name}-market.png"));
            image.save(&path).expect("save market preview");
            println!("wrote {}", path.display());
        }
    }
}

#[test]
#[ignore = "renders a PNG for manual visual review"]
fn preview_memory_tab() {
    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let mut app: Option<NativeApp> = None;
    let mut harness = Harness::builder()
        .with_size([1280.0, 860.0])
        .with_pixels_per_point(1.0)
        .build_ui(move |ui| {
            let app = app.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
            app.show_ui(ui);
        });
    for _ in 0..6 {
        harness.step();
    }
    open_panel(&mut harness, "记忆");
    for _ in 0..3 {
        harness.step();
    }
    let image = harness.render().expect("render memory tab");
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../out/run/preview-native-memory.png");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    image.save(&path).expect("save preview");
    println!("wrote {}", path.display());
}

#[test]
#[ignore = "renders live Plonky session states for manual review"]
fn preview_live_plonky_states() {
    use std::time::Duration;
    let mut app: Option<NativeApp> = None;
    let mut harness = Harness::builder()
        .with_size([1280.0, 860.0])
        .with_pixels_per_point(1.0)
        .allow_missing_glyphs()
        .build_ui(move |ui| {
            let app = app.get_or_insert_with(|| NativeApp::new(ui.ctx()));
            app.show_ui(ui);
        });
    for _ in 0..20 {
        harness.step();
        std::thread::sleep(Duration::from_millis(120));
    }
    harness
        .get_by_role_and_label(egui::Role::TextInput, "搜索会话或项目")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "搜索会话或项目")
        .type_text("Plonky");
    for _ in 0..4 {
        harness.step();
        std::thread::sleep(Duration::from_millis(150));
    }
    harness
        .get_all_by_label_contains("Plonky")
        .next()
        .expect("plonky session")
        .click();
    for _ in 0..8 {
        harness.step();
        std::thread::sleep(Duration::from_millis(200));
    }
    harness
        .render()
        .unwrap()
        .save("../out/run/plonky-collapsed.png")
        .unwrap();

    for _ in 0..4 {
        harness.step();
    }
    harness
        .render()
        .unwrap()
        .save("../out/run/plonky-expanded.png")
        .unwrap();
    harness.event(egui::Event::PointerMoved(egui::pos2(650.0, 430.0)));
    for _ in 0..24 {
        harness.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, 600.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: egui::Modifiers::default(),
        });
        harness.step();
    }
    for _ in 0..3 {
        harness.step();
    }
    harness
        .render()
        .unwrap()
        .save("../out/run/plonky-expanded-top.png")
        .unwrap();
    let opened_delegate =
        if let Some(delegate) = harness.query_all_by_label_contains("delegate_agent").next() {
            delegate.click_accesskit();
            true
        } else {
            false
        };
    if opened_delegate {
        harness.run_steps(6);
    }
    if harness.query_all_by_label("查看专家工作").next().is_some() {
        harness
            .get_all_by_label("查看专家工作")
            .next()
            .unwrap()
            .click_accesskit();
        for _ in 0..4 {
            harness.step();
        }
        harness
            .render()
            .unwrap()
            .save("../out/run/plonky-delegate.png")
            .unwrap();
        harness.get_by_label("返回全部回合").click_accesskit();
        for _ in 0..3 {
            harness.step();
        }
    }

    if harness
        .query_all_by_label_contains("条事件")
        .next()
        .is_some()
    {
        harness
            .get_all_by_label_contains("折叠")
            .next()
            .expect("fold")
            .click_accesskit();
        for _ in 0..3 {
            harness.step();
        }
        harness
            .render()
            .unwrap()
            .save("../out/run/plonky-folded.png")
            .unwrap();
    }
    if harness.query_all_by_label_contains("思考").next().is_some() {
        harness
            .get_all_by_label_contains("思考")
            .next()
            .expect("thinking")
            .click_accesskit();
        for _ in 0..3 {
            harness.step();
        }
        harness
            .render()
            .unwrap()
            .save("../out/run/plonky-thinking.png")
            .unwrap();
    }
    if harness.query_all_by_label("查看专家工作").next().is_some() {
        harness
            .get_all_by_label("查看专家工作")
            .next()
            .unwrap()
            .click_accesskit();
        for _ in 0..4 {
            harness.step();
        }
        harness
            .render()
            .unwrap()
            .save("../out/run/plonky-delegate.png")
            .unwrap();
    }
}

#[test]
#[ignore = "renders live Browser Use Testing fold state"]
fn preview_live_browser_testing_fold() {
    use std::time::Duration;
    let mut app: Option<NativeApp> = None;
    let mut harness = Harness::builder()
        .with_size([1280.0, 860.0])
        .with_pixels_per_point(1.0)
        .allow_missing_glyphs()
        .build_ui(move |ui| {
            let app = app.get_or_insert_with(|| NativeApp::new(ui.ctx()));
            app.show_ui(ui);
        });
    for _ in 0..20 {
        harness.step();
        std::thread::sleep(Duration::from_millis(120));
    }
    harness
        .get_by_role_and_label(egui::Role::TextInput, "搜索会话或项目")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "搜索会话或项目")
        .type_text("Browser Use Testing");
    for _ in 0..4 {
        harness.step();
        std::thread::sleep(Duration::from_millis(150));
    }
    harness
        .get_all_by_label_contains("Browser Use Testing")
        .next()
        .expect("session")
        .click();
    for _ in 0..8 {
        harness.step();
        std::thread::sleep(Duration::from_millis(200));
    }
    for _ in 0..4 {
        harness.step();
    }
    harness.event(egui::Event::PointerMoved(egui::pos2(650.0, 430.0)));
    for _ in 0..30 {
        harness.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, 600.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: egui::Modifiers::default(),
        });
        harness.step();
    }
    for _ in 0..3 {
        harness.step();
    }
    harness
        .render()
        .unwrap()
        .save("../out/run/browser-testing-expanded.png")
        .unwrap();
    if harness
        .query_all_by_label_contains("条事件")
        .next()
        .is_some()
    {
        harness
            .get_all_by_label_contains("条事件")
            .next()
            .expect("fold")
            .click_accesskit();
        for _ in 0..30 {
            harness.step();
        }
        harness
            .render()
            .unwrap()
            .save("../out/run/browser-testing-folded.png")
            .unwrap();
    }
}

#[test]
#[ignore = "renders live weather session root turns"]
fn preview_live_weather_root_turns() {
    use std::time::Duration;
    let mut app: Option<NativeApp> = None;
    let mut harness = Harness::builder()
        .with_size([1280.0, 860.0])
        .with_pixels_per_point(1.0)
        .allow_missing_glyphs()
        .build_ui(move |ui| {
            let app = app.get_or_insert_with(|| NativeApp::new(ui.ctx()));
            app.show_ui(ui);
        });
    for _ in 0..20 {
        harness.step();
        std::thread::sleep(Duration::from_millis(120));
    }
    harness
        .get_by_role_and_label(egui::Role::TextInput, "搜索会话或项目")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "搜索会话或项目")
        .type_text("今日天气");
    for _ in 0..4 {
        harness.step();
        std::thread::sleep(Duration::from_millis(150));
    }
    harness
        .get_all_by_label_contains("今日天气")
        .nth(2)
        .expect("session")
        .click();
    for _ in 0..8 {
        harness.step();
        std::thread::sleep(Duration::from_millis(200));
    }
    harness
        .render()
        .unwrap()
        .save("../out/run/weather-root-turns.png")
        .unwrap();
    if let Some(footer) = harness.get_all_by_label("复制报告").last() {
        footer.scroll_to_me();
    }
    harness.run_steps(30);
    for label in ["本轮", "耗时", "复制报告", "日志", "轨迹"] {
        assert!(
            harness.query_all_by_label_contains(label).next().is_some(),
            "missing real turn footer data: {label}"
        );
    }
    harness
        .render()
        .unwrap()
        .save("../out/run/weather-turn-footer.png")
        .unwrap();
    let found_report =
        if let Some(report) = harness.get_all_by_label_contains("未来 7 天预报").next() {
            report.scroll_to_me();
            true
        } else {
            false
        };
    if found_report {
        harness.run_steps(30);
        harness
            .render()
            .unwrap()
            .save("../out/run/weather-report-before-hover.png")
            .unwrap();
        let following_before = harness
            .get_all_by_label_contains("写一个小网页游戏")
            .next()
            .expect("following user message")
            .rect();
        let report = harness
            .get_all_by_label_contains("未来 7 天预报")
            .next()
            .expect("weather report heading");
        report.hover();
        harness.run_steps(5);
        let following_after = harness
            .get_all_by_label_contains("写一个小网页游戏")
            .next()
            .expect("following user message")
            .rect();
        assert!(
            (following_before.top() - following_after.top()).abs() < 0.5,
            "report hover moved following content: {following_before:?} -> {following_after:?}"
        );
        let copy_rect = harness
            .get_all_by_label("复制报告")
            .last()
            .expect("copy report")
            .rect();
        assert!(copy_rect.right() <= 870.0);
        harness
            .render()
            .unwrap()
            .save("../out/run/weather-report-hover.png")
            .unwrap();
    }
}

#[test]
#[ignore = "renders ordinary tool and delegate expanded details"]
fn preview_tool_details() {
    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let mut app: Option<NativeApp> = None;
    let mut harness = Harness::builder()
        .with_size([1280.0, 860.0])
        .with_pixels_per_point(1.0)
        .build_ui(move |ui| {
            let app = app.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
            app.show_ui(ui);
        });
    harness.run_steps(6);
    for _ in 0..4 {
        let allowed = if let Some(button) = harness.query_all_by_label("允许一次").last() {
            button.click_accesskit();
            true
        } else {
            false
        };
        let answered = if let Some(button) = harness.query_all_by_label("开始").last() {
            button.click_accesskit();
            true
        } else {
            false
        };
        harness.run_steps(4);
        if !allowed && !answered {
            break;
        }
    }
    let cleared = if let Some(clear) = harness.query_all_by_label("清空队列").next() {
        clear.click_accesskit();
        true
    } else {
        false
    };
    if cleared {
        harness.run_steps(4);
    }
    if let Some(tool) = harness.query_all_by_label_contains("read_file").next() {
        tool.click_accesskit();
    }
    harness.run_steps(6);
    if let Some(tool) = harness.query_all_by_label_contains("read_file").next() {
        tool.scroll_to_me();
    }
    if let Some(delegate) = harness.query_all_by_label_contains("delegate_agent").next() {
        delegate.click_accesskit();
    }
    harness.run_steps(30);
    harness
        .render()
        .unwrap()
        .save("../out/run/tool-details.png")
        .unwrap();
    if let Some(delegate) = harness.query_all_by_label_contains("delegate_agent").next() {
        delegate.scroll_to_me();
    }
    harness.run_steps(30);
    harness
        .render()
        .unwrap()
        .save("../out/run/delegate-details.png")
        .unwrap();
    let opened_ask = if let Some(ask) = harness.query_all_by_label_contains("ask_user").next() {
        ask.click_accesskit();
        true
    } else {
        false
    };
    if opened_ask {
        harness.run_steps(6);
    }
    if let Some(ask) = harness.query_all_by_label_contains("ask_user").next() {
        ask.scroll_to_me();
    }
    harness.run_steps(30);
    harness
        .render()
        .unwrap()
        .save("../out/run/ask-user-tool.png")
        .unwrap();
}

#[test]
#[ignore = "renders a real settled ask_user tool with merged lifecycle input"]
fn preview_live_ask_user_tool() {
    use std::time::Duration;
    let mut app: Option<NativeApp> = None;
    let mut harness = Harness::builder()
        .with_size([1280.0, 860.0])
        .with_pixels_per_point(1.0)
        .allow_missing_glyphs()
        .build_ui(move |ui| {
            let app = app.get_or_insert_with(|| NativeApp::new(ui.ctx()));
            app.show_ui(ui);
        });
    for _ in 0..20 {
        harness.step();
        std::thread::sleep(Duration::from_millis(120));
    }
    harness
        .get_by_role_and_label(egui::Role::TextInput, "搜索会话或项目")
        .focus();
    harness.run_steps(1);
    harness
        .get_by_role_and_label(egui::Role::TextInput, "搜索会话或项目")
        .type_text("切换到main分支");
    for _ in 0..4 {
        harness.step();
        std::thread::sleep(Duration::from_millis(150));
    }
    harness
        .get_all_by_label_contains("切换到main分支")
        .next()
        .expect("ask_user session")
        .click();
    for _ in 0..8 {
        harness.step();
        std::thread::sleep(Duration::from_millis(200));
    }
    let tool = harness
        .get_all_by_label_contains("ask_user")
        .next()
        .expect("settled ask_user tool");
    tool.click_accesskit();
    harness.run_steps(6);
    let tool = harness
        .get_all_by_label_contains("ask_user")
        .next()
        .expect("settled ask_user tool");
    tool.scroll_to_me();
    harness.run_steps(30);
    for label in ["问题", "选项", "回答", "直接切 main"] {
        assert!(
            harness.query_all_by_label_contains(label).next().is_some(),
            "missing personalized ask_user detail: {label}"
        );
    }
    harness
        .render()
        .unwrap()
        .save("../out/run/ask-user-tool-live.png")
        .unwrap();
}

#[test]
#[ignore = "renders image, PDF and read-only Office file previews"]
fn preview_document_files() {
    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let mut app: Option<NativeApp> = None;
    let mut harness = Harness::builder()
        .with_size([1280.0, 860.0])
        .with_pixels_per_point(1.0)
        .allow_missing_glyphs()
        .build_ui(move |ui| {
            let app = app.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
            app.show_ui(ui);
        });
    harness.run_steps(6);
    open_panel(&mut harness, "文件");
    harness.get_by_label("samples").click_accesskit();
    harness.run_steps(4);
    for (name, output) in [
        ("sample.pdf", "document-pdf.png"),
        ("sample.docx", "document-word.png"),
        ("sample.xlsx", "document-sheet.png"),
        ("sample.pptx", "document-slides.png"),
        ("architecture.png", "document-image.png"),
        ("preview.html", "document-html.png"),
    ] {
        harness.get_by_label(name).click_accesskit();
        harness.run_steps(30);
        assert!(
            harness.query_all_by_label("无法预览文件").next().is_none(),
            "failed to preview {name}"
        );
        harness
            .render()
            .unwrap()
            .save(format!("../out/run/{output}"))
            .unwrap();
    }
}

#[test]
#[ignore = "renders Markdown preview/source and text editing modes"]
fn preview_file_modes() {
    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let mut app: Option<NativeApp> = None;
    let mut harness = Harness::builder()
        .with_size([1280.0, 860.0])
        .with_pixels_per_point(1.0)
        .build_ui(move |ui| {
            let app = app.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
            app.show_ui(ui);
        });
    harness.run_steps(6);
    open_panel(&mut harness, "文件");
    harness.get_by_label("README.md").click_accesskit();
    harness.run_steps(6);
    harness
        .render()
        .unwrap()
        .save("../out/run/file-markdown-preview.png")
        .unwrap();
    harness.get_by_label("查看源码").click_accesskit();
    harness.run_steps(6);
    harness
        .render()
        .unwrap()
        .save("../out/run/file-markdown-source.png")
        .unwrap();
    harness.get_by_label("编辑文件").click_accesskit();
    harness.run_steps(6);
    harness
        .render()
        .unwrap()
        .save("../out/run/file-edit.png")
        .unwrap();
}

#[test]
#[ignore = "renders changes list and shared DiffView modes"]
fn preview_changes_panel() {
    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let mut app: Option<NativeApp> = None;
    let mut harness = Harness::builder()
        .with_size([1280.0, 860.0])
        .with_pixels_per_point(1.0)
        .build_ui(move |ui| {
            let app = app.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
            app.show_ui(ui);
        });
    harness.run_steps(6);
    open_panel(&mut harness, "变更");
    harness.run_steps(6);
    harness
        .render()
        .unwrap()
        .save("../out/run/changes-list.png")
        .unwrap();
    harness.get_by_label("README.md").click_accesskit();
    harness.run_steps(6);
    harness
        .render()
        .unwrap()
        .save("../out/run/changes-diff-unified.png")
        .unwrap();
    harness.get_by_label("分栏").click_accesskit();
    harness.run_steps(6);
    harness
        .render()
        .unwrap()
        .save("../out/run/changes-diff-split.png")
        .unwrap();
}

#[test]
#[ignore = "renders terminal chrome and find bar"]
fn preview_terminal_panel() {
    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let mut app: Option<NativeApp> = None;
    let mut harness = Harness::builder()
        .with_size([1280.0, 860.0])
        .with_pixels_per_point(1.0)
        .build_ui(move |ui| {
            let app = app.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
            app.show_ui(ui);
        });
    harness.run_steps(6);
    open_panel(&mut harness, "终端");
    harness.run_steps(6);
    harness
        .get_all_by_label_contains("test result: ok")
        .next()
        .expect("output")
        .click();
    harness.run_steps(3);
    harness
        .render()
        .unwrap()
        .save("../out/run/terminal-panel.png")
        .unwrap();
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
    harness.run_steps(4);
    harness
        .render()
        .unwrap()
        .save("../out/run/terminal-find.png")
        .unwrap();
    harness.event(egui::Event::PointerMoved(egui::pos2(1050.0, 400.0)));
    harness.run_steps(1);
    harness.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0.0, 6.0),
        modifiers: egui::Modifiers::NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
    });
    harness.run_steps(3);
    harness
        .render()
        .unwrap()
        .save("../out/run/terminal-scrolled.png")
        .unwrap();
}

#[test]
#[ignore = "renders tables list and row grid"]
fn preview_tables_panel() {
    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let mut app: Option<NativeApp> = None;
    let mut harness = Harness::builder()
        .with_size([1280.0, 860.0])
        .with_pixels_per_point(1.0)
        .build_ui(move |ui| {
            let app = app.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
            app.show_ui(ui);
        });
    harness.run_steps(6);
    open_panel(&mut harness, "表格");
    harness.run_steps(6);
    harness
        .render()
        .unwrap()
        .save("../out/run/tables-list.png")
        .unwrap();
    harness.get_by_label("release_checklist").click();
    harness.run_steps(6);
    harness.get_by_label("charts").click();
    harness.run_steps(4);
    harness
        .get_by_role_and_label(egui::Role::ColumnHeader, "status")
        .click();
    harness.run_steps(4);
    harness
        .render()
        .unwrap()
        .save("../out/run/tables-grid.png")
        .unwrap();
    harness.get_by_label("删除行").click_accesskit();
    harness.run_steps(4);
    harness
        .render()
        .unwrap()
        .save("../out/run/tables-delete.png")
        .unwrap();
}

#[test]
#[ignore = "renders plan progress, active steps and finished group"]
fn preview_plan_panel() {
    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let mut app: Option<NativeApp> = None;
    let mut harness = Harness::builder()
        .with_size([1280.0, 860.0])
        .with_pixels_per_point(1.0)
        .build_ui(move |ui| {
            let app = app.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
            app.show_ui(ui);
        });
    harness.run_steps(6);
    harness
        .render()
        .unwrap()
        .save("../out/run/plan-panel.png")
        .unwrap();
    harness
        .get_by_label_contains("已完成 / 已取消 · 2")
        .click_accesskit();
    harness.run_steps(3);
    harness.get_by_label("计划详情").click_accesskit();
    harness.run_steps(4);
    harness
        .render()
        .unwrap()
        .save("../out/run/plan-expanded.png")
        .unwrap();
}

#[test]
#[ignore = "renders composer footer alignment and single-agent label"]
fn preview_composer_footer() {
    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let mut app: Option<NativeApp> = None;
    let mut harness = Harness::builder()
        .with_size([1280.0, 860.0])
        .with_pixels_per_point(2.0)
        .build_ui(move |ui| {
            let app = app.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
            app.show_ui(ui);
        });
    harness.run_steps(6);
    harness
        .render()
        .unwrap()
        .save("../out/run/composer-footer.png")
        .unwrap();
}

#[test]
#[ignore = "renders expert picker floating above the composer"]
fn preview_composer_pickers() {
    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let mut app: Option<NativeApp> = None;
    let mut harness = Harness::builder()
        .with_size([1600.0, 900.0])
        .with_pixels_per_point(1.0)
        .build_ui(move |ui| {
            let app = app.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
            app.show_ui(ui);
        });
    harness.run_steps(6);
    harness
        .get_all_by_label("PDF 文本层回归")
        .next()
        .expect("idle session")
        .click_accesskit();
    harness.run_steps(4);
    harness.get_by_label("选择专家").click_accesskit();
    harness.run_steps(4);
    harness
        .render()
        .unwrap()
        .save("../out/run/composer-expert-popover.png")
        .unwrap();
    harness.get_by_label("选择专家").click_accesskit();
    harness.run_steps(2);
    harness.get_by_label("选择技能").click_accesskit();
    harness.run_steps(3);
    harness
        .render()
        .unwrap()
        .save("../out/run/composer-skill-popover.png")
        .unwrap();
}

#[test]
#[ignore = "renders emoji glyphs in markdown"]
fn preview_markdown_emoji() {
    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let mut harness = Harness::builder()
        .with_size([720.0, 420.0])
        .with_pixels_per_point(2.0)
        .build_ui(|ui| {
            static INIT: std::sync::Once = std::sync::Once::new();
            INIT.call_once(|| danmo_ui::prelude::install(ui.ctx()));
            danmo_ui::egui::Frame::new()
                .fill(danmo_ui::theme(ui.ctx()).palette.bg_page)
                .inner_margin(danmo_ui::egui::Margin::same(24))
                .show(ui, |ui| {
                    let mut markdown = danmo_ui::markdown::MarkdownView::new(
                        "## 发布检查\n\n- ✅ 单元测试全绿\n- ❌ 遗留回归一处\n- 🚀 准备发布\n- 💡 下一步优化\n- ⚠ 注意缓存\n- 🔶 重点标记\n\n✅ **完成** / ❌ **失败** / 🚀 **发布** / 🔶 **标记**".to_owned(),
                    )
                    .selectable(true);
                    markdown.show(ui);
                });
        });
    harness.run_steps(4);
    harness
        .render()
        .unwrap()
        .save("../out/run/markdown-emoji.png")
        .unwrap();
}

#[test]
#[ignore = "renders a finished plan without redundant status chrome"]
fn preview_plan_finished() {
    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let mut app: Option<NativeApp> = None;
    let mut seeded = false;
    let mut harness = Harness::builder()
        .with_size([1280.0, 860.0])
        .with_pixels_per_point(2.0)
        .build_ui(move |ui| {
            let app = app.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
            if !seeded {
                seeded = true;
                app.seed_demo_event(danmo_work_native::api::EventDto {
                    seq: 99,
                    kind: "tool.completed".to_owned(),
                    payload: serde_json::json!({
                        "name": "update_plan",
                        "input": {
                            "todos": [
                                {"content": "接入会话流", "status": "completed"},
                                {"content": "接入 Composer", "status": "completed"},
                                {"content": "接入文件 Stage", "status": "completed"},
                                {"content": "接入 Plan 面板", "status": "completed"}
                            ]
                        }
                    }),
                    created_at: Some("2026-12-08T12:40:00Z".to_owned()),
                    ..Default::default()
                });
            }
            app.show_ui(ui);
        });
    harness.run_steps(6);
    harness
        .render()
        .unwrap()
        .save("../out/run/plan-finished.png")
        .unwrap();
}

#[test]
#[ignore = "renders redesigned session inspector"]
fn preview_inspector() {
    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let mut app: Option<NativeApp> = None;
    let mut harness = Harness::builder()
        .with_size([1280.0, 860.0])
        .with_pixels_per_point(2.0)
        .build_ui(move |ui| {
            let app = app.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
            app.show_ui(ui);
        });
    harness.run_steps(6);
    open_panel(&mut harness, "检查器");
    harness.run_steps(6);
    harness
        .render()
        .unwrap()
        .save("../out/run/inspector.png")
        .unwrap();
}

#[test]
#[ignore = "renders browser activity banner and live preview window"]
fn preview_browser_live() {
    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let mut app: Option<NativeApp> = None;
    let mut harness = Harness::builder()
        .with_size([1280.0, 860.0])
        .with_pixels_per_point(2.0)
        .build_ui(move |ui| {
            let app = app.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
            app.show_ui(ui);
        });
    harness.run_steps(6);
    harness.get_by_label("浏览器活动中").click_accesskit();
    harness.run_steps(4);
    harness
        .render()
        .unwrap()
        .save("../out/run/browser-live.png")
        .unwrap();
}

#[test]
#[ignore = "renders computer activity chip and desktop preview window"]
fn preview_computer_window() {
    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let mut app: Option<NativeApp> = None;
    let mut harness = Harness::builder()
        .with_size([1280.0, 860.0])
        .with_pixels_per_point(2.0)
        .build_ui(move |ui| {
            let app = app.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
            app.show_ui(ui);
        });
    harness.run_steps(6);
    harness.get_by_label("Computer 活动中").click_accesskit();
    harness.run_steps(4);
    harness
        .render()
        .unwrap()
        .save("../out/run/computer-window.png")
        .unwrap();
}

#[test]
#[ignore = "renders a PNG for manual visual review"]
fn preview_about_update() {
    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let mut app: Option<NativeApp> = None;
    let mut harness = Harness::builder()
        .with_size([1280.0, 860.0])
        .with_pixels_per_point(1.0)
        .build_ui(move |ui| {
            let app = app.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
            app.show_ui(ui);
        });
    for _ in 0..6 {
        harness.step();
    }
    harness.get_by_label("模块与设置").click();
    harness.run_steps(2);
    harness.get_by_label("设置").click();
    harness.run_steps(3);
    harness.get_by_label("关于").click();
    for _ in 0..4 {
        harness.step();
    }
    let image = harness.render().expect("render about page");
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../out/run/preview-native-about.png");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    image.save(&path).expect("save preview");
    println!("wrote {}", path.display());
}
