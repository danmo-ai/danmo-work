//! macOS-style traffic lights for borderless windows that are not macOS.
//!
//! The colours are the platform window controls, not theme tokens.

use danmo_ui::egui::{self, Color32, Sense, Stroke, StrokeKind, Vec2};
use danmo_ui::prelude::*;

const LIGHT: f32 = 12.0;
const GAP: f32 = 8.0;
const CLOSE: Color32 = Color32::from_rgb(0xff, 0x5f, 0x57);
const MINIMIZE: Color32 = Color32::from_rgb(0xfe, 0xbc, 0x2e);
const ZOOM: Color32 = Color32::from_rgb(0x28, 0xc8, 0x40);
const GLYPH: Color32 = Color32::from_rgb(0x4d, 0x00, 0x00);

/// Draw close, minimize and zoom. Returns the viewport command for a click.
pub fn traffic_lights(ui: &mut egui::Ui) -> Option<egui::ViewportCommand> {
    let mut action = None;
    let height = ui.available_height().max(LIGHT);
    let (group, _) =
        ui.allocate_exact_size(Vec2::new(LIGHT * 3.0 + GAP * 2.0, height), Sense::hover());
    let show_glyph = ui.rect_contains_pointer(group);
    let y = group.center().y;
    let lights = [
        (
            CLOSE,
            crate::i18n::tr("关闭窗口"),
            egui::ViewportCommand::Close,
            Glyph::Close,
        ),
        (
            MINIMIZE,
            crate::i18n::tr("最小化窗口"),
            egui::ViewportCommand::Minimized(true),
            Glyph::Minimize,
        ),
        (
            ZOOM,
            crate::i18n::tr("最大化窗口"),
            egui::ViewportCommand::Maximized(
                !ui.input(|input| input.viewport().maximized.unwrap_or(false)),
            ),
            Glyph::Zoom,
        ),
    ];
    for (index, (fill, label, command, glyph)) in lights.into_iter().enumerate() {
        let center = egui::pos2(group.left() + LIGHT / 2.0 + index as f32 * (LIGHT + GAP), y);
        let rect = egui::Rect::from_center_size(center, Vec2::splat(LIGHT));
        let response = ui.interact(
            rect,
            ui.scope_id().with(("traffic-light", index)),
            Sense::click(),
        );
        let response = response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(label);
        ui.painter().circle_filled(center, LIGHT / 2.0, fill);
        ui.painter().circle_stroke(
            center,
            LIGHT / 2.0,
            Stroke::new(0.5, Color32::from_black_alpha(40)),
        );
        if show_glyph {
            paint_glyph(ui, center, glyph);
        }
        if response.has_focus() {
            ui.painter().circle_stroke(
                center,
                LIGHT / 2.0 + 2.0,
                Stroke::new(2.0, ui.danmo_theme().palette.focus_ring),
            );
        }
        response
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
        if response.clicked() {
            action = Some(command);
        }
    }
    action
}

#[derive(Clone, Copy)]
enum Glyph {
    Close,
    Minimize,
    Zoom,
}

fn paint_glyph(ui: &egui::Ui, center: egui::Pos2, glyph: Glyph) {
    let stroke = Stroke::new(1.2, GLYPH);
    let painter = ui.painter();
    match glyph {
        Glyph::Close => {
            let d = 2.6;
            painter.line_segment(
                [center + Vec2::new(-d, -d), center + Vec2::new(d, d)],
                stroke,
            );
            painter.line_segment(
                [center + Vec2::new(d, -d), center + Vec2::new(-d, d)],
                stroke,
            );
        }
        Glyph::Minimize => {
            painter.line_segment(
                [center + Vec2::new(-3.0, 0.0), center + Vec2::new(3.0, 0.0)],
                stroke,
            );
        }
        Glyph::Zoom => {
            let rect = egui::Rect::from_center_size(center, Vec2::splat(5.0));
            painter.rect_stroke(rect, 0.5, stroke, StrokeKind::Inside);
        }
    }
}
