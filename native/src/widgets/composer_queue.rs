//! Pending-message queue shown directly above the product-owned Composer.

use std::collections::HashSet;

use danmo_ui::egui::{self, Align, Layout, RichText};
use danmo_ui::prelude::*;
use danmo_ui::widgets::Spinner;

use crate::api::PendingDto;

/// Queue mutations understood by the Native shell and the real pending API.
pub enum PendingUiAction {
    Delete { id: String },
    Steer { id: String },
    Move { id: String, delta: i32 },
    Edit { id: String, content: String },
    Clear,
}

/// The queue lives directly above Composer, as in the Web reference.
pub fn pending_queue(
    ui: &mut egui::Ui,
    items: &[PendingDto],
    busy: &HashSet<String>,
    editing: &mut Option<(String, String)>,
    running: bool,
) -> Option<PendingUiAction> {
    if items.is_empty() {
        return None;
    }
    let theme = ui.danmo_theme();
    let palette = theme.palette;
    let mut action = None;
    egui::Frame::new()
        .fill(palette.bg_elevated)
        .stroke(egui::Stroke::new(1.0, palette.border))
        .corner_radius(egui::CornerRadius::same(theme.radius.card))
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(crate::i18n::tr("待发送队列"))
                        .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                        .strong()
                        .color(palette.label_primary),
                );
                Badge::new(items.len().to_string()).bordered(false).show(ui);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if Button::new(crate::i18n::tr("清空队列"))
                        .variant(ButtonVariant::Ghost)
                        .size(ControlSize::Small)
                        .show(ui)
                        .clicked()
                    {
                        action = Some(PendingUiAction::Clear);
                    }
                });
            });
            ui.add_space(8.0);
            for (index, item) in items.iter().enumerate() {
                let item_busy = busy.contains(&item.id);
                let is_editing = editing.as_ref().is_some_and(|(id, _)| id == &item.id);
                let row_id = ui.scope_id().with(("queue-row", item.id.as_str()));
                let row_rect = ui.ctx().data(|data| data.get_temp::<egui::Rect>(row_id));
                let revealed = row_rect.is_some_and(|rect| ui.rect_contains_pointer(rect));
                let row = egui::Frame::new()
                    .fill(if index == 0 {
                        palette.accent_tint
                    } else {
                        palette.surface_inset
                    })
                    .stroke(egui::Stroke::new(
                        1.0,
                        if index == 0 {
                            palette.accent_tint_strong
                        } else {
                            palette.border_subtle
                        },
                    ))
                    .corner_radius(egui::CornerRadius::same(theme.radius.control))
                    .inner_margin(egui::Margin::symmetric(10, 8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        if is_editing {
                            let mut save = false;
                            let mut cancel = false;
                            if let Some((_, draft)) = editing.as_mut() {
                                TextInput::new(draft)
                                    .multiline(2)
                                    .accessible_name(crate::i18n::tr("编辑队列消息"))
                                    .show(ui);
                                ui.add_space(6.0);
                                ui.horizontal(|ui| {
                                    if Button::primary(crate::i18n::tr("保存"))
                                        .size(ControlSize::Small)
                                        .enabled(!draft.trim().is_empty())
                                        .show(ui)
                                        .clicked()
                                    {
                                        save = true;
                                    }
                                    if Button::new(crate::i18n::tr("取消"))
                                        .size(ControlSize::Small)
                                        .show(ui)
                                        .clicked()
                                    {
                                        cancel = true;
                                    }
                                });
                            }
                            if save {
                                let content = editing
                                    .as_ref()
                                    .map(|(_, draft)| draft.trim().to_owned())
                                    .unwrap_or_default();
                                action = Some(PendingUiAction::Edit {
                                    id: item.id.clone(),
                                    content,
                                });
                                *editing = None;
                            } else if cancel {
                                *editing = None;
                            }
                            return;
                        }
                        ui.horizontal_top(|ui| {
                            if index == 0 {
                                if Button::primary(crate::i18n::tr("插队"))
                                    .icon(Icon::ArrowRight)
                                    .size(ControlSize::Small)
                                    .enabled(!item_busy)
                                    .show(ui)
                                    .clicked()
                                {
                                    action = Some(PendingUiAction::Steer {
                                        id: item.id.clone(),
                                    });
                                }
                            } else {
                                Badge::new((index + 1).to_string())
                                    .tone(Tone::Accent)
                                    .bordered(false)
                                    .show(ui);
                            }
                            ui.add_space(4.0);
                            ui.vertical(|ui| {
                                ui.set_width(ui.available_width());
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(preview(item.content.as_str()))
                                            .font(
                                                danmo_ui::theme(ui.ctx())
                                                    .font_id(TextRole::Caption),
                                            )
                                            .color(palette.label_primary),
                                    )
                                    .truncate(),
                                );
                                let meta = queue_meta(item);
                                if !meta.is_empty() {
                                    ui.label(
                                        RichText::new(meta)
                                            .font(
                                                danmo_ui::theme(ui.ctx())
                                                    .font_id(TextRole::Caption),
                                            )
                                            .color(palette.label_secondary),
                                    );
                                }
                                if index == 0 || item.status == "steering" {
                                    ui.label(
                                        RichText::new(if item.status == "steering" {
                                            crate::i18n::tr("已标记插队，等待当前工具结束")
                                        } else if running {
                                            crate::i18n::tr("当前回合结束后优先处理")
                                        } else {
                                            crate::i18n::tr("下一条执行")
                                        })
                                        .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                                        .color(palette.accent),
                                    );
                                }
                            });
                        });
                        if revealed {
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if queue_icon(
                                        ui,
                                        Icon::Close,
                                        crate::i18n::tr("删除队列消息"),
                                        !item_busy,
                                        revealed,
                                    )
                                    .clicked()
                                    {
                                        action = Some(PendingUiAction::Delete {
                                            id: item.id.clone(),
                                        });
                                    }
                                    if queue_icon(
                                        ui,
                                        Icon::TextBox,
                                        crate::i18n::tr("编辑队列消息"),
                                        !item_busy && item.status != "steering",
                                        revealed,
                                    )
                                    .clicked()
                                    {
                                        *editing = Some((item.id.clone(), item.content.clone()));
                                    }
                                    if queue_icon(
                                        ui,
                                        Icon::ArrowDown,
                                        crate::i18n::tr("下移"),
                                        !item_busy && index + 1 < items.len(),
                                        revealed,
                                    )
                                    .clicked()
                                    {
                                        action = Some(PendingUiAction::Move {
                                            id: item.id.clone(),
                                            delta: 1,
                                        });
                                    }
                                    if queue_icon(
                                        ui,
                                        Icon::ArrowUp,
                                        crate::i18n::tr("上移"),
                                        !item_busy && index > 0,
                                        revealed,
                                    )
                                    .clicked()
                                    {
                                        action = Some(PendingUiAction::Move {
                                            id: item.id.clone(),
                                            delta: -1,
                                        });
                                    }
                                    if item_busy {
                                        Spinner::new().show(ui);
                                    }
                                });
                            });
                        }
                    });
                ui.ctx()
                    .data_mut(|data| data.insert_temp(row_id, row.response.rect));
                if revealed {
                    ui.ctx().request_repaint();
                }
                ui.add_space(6.0);
            }
        });
    action
}

fn queue_meta(item: &PendingDto) -> String {
    let mut parts = Vec::new();
    if !item.agent_id.is_empty() {
        parts.push(item.agent_id.clone());
    }
    if !item.model_id.is_empty() {
        parts.push(item.model_id.clone());
    }
    let names: Vec<&str> = item
        .attachments
        .iter()
        .map(|attachment| attachment.name.as_str())
        .filter(|name| !name.is_empty())
        .collect();
    if !names.is_empty() {
        parts.push(names.join("、"));
    }
    parts.join(" · ")
}

fn preview(content: &str) -> String {
    let one = content.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= 120 {
        one
    } else {
        format!("{}…", one.chars().take(117).collect::<String>())
    }
}

fn queue_icon(
    ui: &mut egui::Ui,
    icon: Icon,
    label: &str,
    enabled: bool,
    revealed: bool,
) -> egui::Response {
    if revealed {
        return crate::widgets::row_action(icon, label)
            .enabled(enabled)
            .show(ui);
    }
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (_rect, response) = ui.allocate_exact_size(egui::Vec2::splat(24.0), sense);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    response
}
