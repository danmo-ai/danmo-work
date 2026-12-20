//! Regression tests for the `attempt to subtract with overflow` panic in
//! epaint's `CharIndex` subtraction (epaint-0.38.0/src/text/index.rs:134),
//! triggered by word selection on text whose line layout disagrees with the
//! cursor index:
//!
//! - a lone `\r`: `find_line_start` only knows `\n`, while `ccursor_next_line`
//!   treats `\r` as a line break too, so the clicked cursor lands past the end
//!   of the "line" handed to `ccursor_previous_word` (unsigned subtraction);
//! - a cursor stored past the end of the text (e.g. RTL runs with more glyphs
//!   than characters, upstream emilk/egui#8576).

use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;

/// Two quick clicks at the same position, within egui's 0.3s double-click window.
fn double_click(harness: &mut Harness<'static, String>, pos: egui::Pos2) {
    harness.event(egui::Event::PointerMoved(pos));
    for _ in 0..2 {
        for pressed in [true, false] {
            harness.event(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::default(),
            });
        }
        harness.step();
    }
    harness.run_steps(2);
}

fn text_harness(text: &str) -> Harness<'static, String> {
    Harness::builder()
        .with_size([400.0, 200.0])
        .with_step_dt(1.0 / 60.0)
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, text| {
                ui.style_mut().interaction.selectable_labels = true;
                ui.add(egui::TextEdit::multiline(text));
            },
            text.to_owned(),
        )
}

/// Double-clicking a word after a lone `\r` in a TextEdit must not panic.
#[test]
fn double_click_word_after_lone_cr_in_text_edit() {
    let mut harness = text_harness("abc\rdef");
    harness.run_steps(3);
    let edit = harness.get_by_role(egui::Role::MultilineTextInput);
    let rect = edit.rect();
    // Click into "def", i.e. past the `\r` (char index >= 4).
    let pos = egui::Pos2::new(rect.right() - 4.0, rect.center().y);
    double_click(&mut harness, pos);
}

/// The same via a selectable label (the timeline renders agent output as labels).
#[test]
fn double_click_word_after_lone_cr_in_label() {
    let mut harness = Harness::builder()
        .with_size([400.0, 200.0])
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, text| {
                ui.style_mut().interaction.selectable_labels = true;
                ui.add(egui::Label::new(text.as_str()).selectable(true));
            },
            "abc\rdef".to_owned(),
        );
    harness.run_steps(3);
    let label = harness.get_by_role_and_label(egui::Role::Label, "abc\rdef");
    let rect = label.rect();
    let pos = egui::Pos2::new(rect.right() - 4.0, rect.center().y);
    double_click(&mut harness, pos);
}

/// Word-left navigation with a cursor stored past the end of the text
/// (the RTL phantom-cursor variant) must not underflow either.
#[test]
fn previous_word_with_cursor_past_end() {
    use egui::text::CCursor;
    use egui::text_selection::text_cursor_state::ccursor_previous_word;
    let _ = ccursor_previous_word("abc", CCursor::new(5));
}
