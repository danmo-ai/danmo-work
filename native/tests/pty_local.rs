//! Local PTY end-to-end: spawn the project shell, echo, resize, teardown.

use danmo_work_native::terminal::Terminal;
use egui_kittest::kittest::Queryable;

#[test]
fn local_pty_echoes_and_resizes() {
    let ctx = egui::Context::default();
    let mut term = Terminal::new();
    term.bind_context(&ctx);
    let dir = std::env::temp_dir().to_string_lossy().to_string();
    term.connect(dir);
    assert!(term.error.is_none(), "connect: {:?}", term.error);
    term.send_input("echo native-pty-ok\r");
    let mut seen = String::new();
    for _ in 0..100 {
        term.poll();
        seen = term.output_text();
        if seen.matches("native-pty-ok").count() >= 2 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(
        seen.matches("native-pty-ok").count() >= 2,
        "echo not observed: {seen:?}"
    );
    term.resize(100, 30);
    term.send_input("exit\r");
    term.disconnect();
    assert!(!term.connected);
}

#[test]
fn resize_requests_are_debounced() {
    let ctx = egui::Context::default();
    let mut term = Terminal::new();
    term.bind_context(&ctx);
    term.connect(std::env::temp_dir().to_string_lossy().to_string());
    assert!(term.error.is_none(), "connect: {:?}", term.error);
    let start = term.size();
    let mut changes = 0;
    let mut last = start;
    for i in 0..60 {
        let cols = if i % 2 == 0 { 79 } else { 80 };
        term.resize(cols, 24);
        let now = term.size();
        if now != last {
            changes += 1;
            last = now;
        }
    }
    assert!(changes <= 2, "resize storm: {changes} applies in one burst");
    std::thread::sleep(std::time::Duration::from_millis(200));
    term.poll();
    assert_eq!(term.size(), (80, 24), "pending resize never applied");
    term.disconnect();
}

#[test]
fn large_output_renders_without_stalling() {
    use std::cell::RefCell;
    use std::rc::Rc;
    let term = Rc::new(RefCell::new(Terminal::new()));
    {
        let mut term = term.borrow_mut();
        let ctx = egui::Context::default();
        term.bind_context(&ctx);
        let mut text = String::new();
        for i in 0..600 {
            text.push_str(&format!(
                "drwxr-xr-x@  14 nil.luo  staff   448 May 28  2026 .dir-{i:03}\r\n"
            ));
        }
        text.push_str("nil.luo@host ~ % ");
        term.feed(&text);
    }
    let mut harness = egui_kittest::Harness::builder()
        .with_size([640.0, 480.0])
        .build_ui(move |ui| {
            let mut term = term.borrow_mut();
            let font = danmo_ui::theme(ui.ctx()).font_id(danmo_ui::TextRole::MonoSmall);
            term.render(ui, true, &font, "");
        });
    let started = std::time::Instant::now();
    harness.run_steps(60);
    let elapsed = started.elapsed();
    assert!(
        elapsed < std::time::Duration::from_secs(5),
        "60 frames took {elapsed:?}"
    );
}

#[test]
fn scrollback_history_lines_stay_visible() {
    use std::cell::RefCell;
    use std::rc::Rc;
    let term = Rc::new(RefCell::new(Terminal::new()));
    {
        let mut term = term.borrow_mut();
        let ctx = egui::Context::default();
        term.bind_context(&ctx);
        let mut text = String::new();
        for i in 0..300 {
            text.push_str(&format!("line-{i:03} marker\r\n"));
        }
        term.feed(&text);
        term.scroll_to_line(50);
    }
    let mut harness = egui_kittest::Harness::builder()
        .with_size([640.0, 480.0])
        .build_ui(move |ui| {
            let mut term = term.borrow_mut();
            let font = danmo_ui::theme(ui.ctx()).font_id(danmo_ui::TextRole::MonoSmall);
            term.render(ui, true, &font, "");
        });
    harness.run_steps(4);
    let node = harness
        .query_all_by_label_contains("line-050 marker")
        .next()
        .expect("history line visible after scroll");
    let rect = node.rect();
    let screen = harness.ctx.content_rect();
    assert!(
        screen.contains(rect.center()),
        "history line painted outside viewport: {rect:?}"
    );
}
