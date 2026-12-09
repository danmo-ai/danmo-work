//! Manual visual preview of the native shell.

use egui_kittest::kittest::Queryable;

use danmo_work_native::NativeApp;
use egui_kittest::Harness;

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
    harness.get_by_label("轨迹").click();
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
    harness.get_by_label("轨迹").click();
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
    harness.get_by_label("收起侧栏").click();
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
    harness.get_by_label("添加图片").click();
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
        let image = harness.render().expect("render module");
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../out/run/preview-native-{name}.png"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        image.save(&path).expect("save preview");
        println!("wrote {}", path.display());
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
    harness.get_by_label("记忆").click();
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
