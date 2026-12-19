//! Product-owned Composer surface. danmo-ui supplies only base widgets.

use danmo_ui::egui::{self, Align, Color32, Layout, Modifiers, Sense};
use danmo_ui::prelude::*;

// ---------------------------------------------------------------------------
// Composer surface (product-owned; danmo-ui supplies only base widgets).

pub type ComposerSlot<'a> = Box<dyn FnOnce(&mut egui::Ui) + 'a>;

pub struct ComposerResult {
    pub response: egui::Response,
    pub submitted: bool,
    pub stop_requested: bool,
    pub queued: bool,
    pub changed: bool,
}

pub struct Composer<'a> {
    id_salt: &'a str,
    text: &'a mut String,
    placeholder: &'a str,
    submit_label: &'a str,
    queue_label: Option<&'a str>,
    enabled: bool,
    running: bool,
    queue_mode: bool,
    has_draft: bool,
    floating: bool,
    autofocus: bool,
    rows: usize,
    top: Option<ComposerSlot<'a>>,
    toolbar_left: Option<ComposerSlot<'a>>,
    toolbar_right: Option<ComposerSlot<'a>>,
    footer: Option<ComposerSlot<'a>>,
}

impl<'a> Composer<'a> {
    pub fn new(id_salt: &'a str, text: &'a mut String) -> Self {
        Self {
            id_salt,
            text,
            placeholder: crate::i18n::tr("输入消息，Enter 发送，Shift+Enter 换行"),
            submit_label: crate::i18n::tr("发送"),
            queue_label: None,
            enabled: true,
            running: false,
            queue_mode: false,
            has_draft: false,
            floating: false,
            autofocus: false,
            rows: 2,
            top: None,
            toolbar_left: None,
            toolbar_right: None,
            footer: None,
        }
    }

    pub fn placeholder(mut self, value: &'a str) -> Self {
        self.placeholder = value;
        self
    }
    pub fn submit_label(mut self, value: &'a str) -> Self {
        self.submit_label = value;
        self
    }
    pub fn queue_label(mut self, value: &'a str) -> Self {
        self.queue_label = Some(value);
        self
    }
    pub fn enabled(mut self, value: bool) -> Self {
        self.enabled = value;
        self
    }
    pub fn running(mut self, value: bool) -> Self {
        self.running = value;
        self
    }
    pub fn queue_mode(mut self, value: bool) -> Self {
        self.queue_mode = value;
        self
    }
    pub fn has_draft(mut self, value: bool) -> Self {
        self.has_draft = value;
        self
    }
    pub fn autofocus(mut self, value: bool) -> Self {
        self.autofocus = value;
        self
    }
    pub fn floating(mut self, value: bool) -> Self {
        self.floating = value;
        self
    }
    pub fn rows(mut self, value: usize) -> Self {
        self.rows = value.max(1);
        self
    }
    pub fn top(mut self, content: impl FnOnce(&mut egui::Ui) + 'a) -> Self {
        self.top = Some(Box::new(content));
        self
    }
    pub fn toolbar_left(mut self, content: impl FnOnce(&mut egui::Ui) + 'a) -> Self {
        self.toolbar_left = Some(Box::new(content));
        self
    }
    /// Wide trailing controls are right-to-left: add the rightmost first.
    pub fn toolbar_right(mut self, content: impl FnOnce(&mut egui::Ui) + 'a) -> Self {
        self.toolbar_right = Some(Box::new(content));
        self
    }
    pub fn footer(mut self, content: impl FnOnce(&mut egui::Ui) + 'a) -> Self {
        self.footer = Some(Box::new(content));
        self
    }

    pub fn show(self, ui: &mut egui::Ui) -> ComposerResult {
        let theme = ui.danmo_theme();
        let palette = theme.palette;
        let edit_id = ui.make_persistent_id(self.id_salt);
        let can_send = self.enabled && (self.has_draft || !self.text.trim().is_empty());
        let mut submitted = false;
        let mut queued = false;
        let mut stop_requested = false;
        let shift_enter = self.enabled
            && ui.memory(|memory| memory.has_focus(edit_id))
            && ui.input(|input| {
                input.events.iter().any(|event| {
                    matches!(
                        event,
                        egui::Event::Key {
                            key: egui::Key::Enter,
                            pressed: true,
                            modifiers: Modifiers::SHIFT,
                            ..
                        }
                    )
                })
            });
        let keyboard_submit = self.enabled
            && !shift_enter
            && ui.memory(|memory| memory.has_focus(edit_id))
            && ui.input_mut(|input| {
                let command = input.consume_key(Modifiers::COMMAND, egui::Key::Enter);
                let plain = input.modifiers == Modifiers::NONE
                    && input.consume_key(Modifiers::NONE, egui::Key::Enter);
                command || plain
            });
        if keyboard_submit {
            if self.queue_mode && can_send {
                queued = true;
            } else if self.running && !can_send {
                stop_requested = true;
            } else if !self.queue_mode && can_send {
                submitted = true;
            }
        }

        let frame = WorkspacePane::new()
            .floating(self.floating)
            // Floating surface spec: bg_base + elevation ring/shadow, not layer-01.
            .fill(palette.bg_base)
            .padding(0, 0)
            .margin(0, 0)
            .frame(&theme);
        let mut trailing = self.toolbar_right;
        let footer = self.footer;
        let mut footer_divider: Option<(f32, Color32)> = None;
        let inner = frame.show(ui, |ui| {
            if let Some(content) = self.top {
                content(ui);
            }
            let edit_frame = egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(14, 8))
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(self.text)
                            .id(edit_id)
                            .desired_rows(self.rows)
                            .desired_width(f32::INFINITY)
                            .frame(egui::Frame::NONE)
                            .background_color(Color32::TRANSPARENT)
                            .font(theme.font_id(TextRole::Body))
                            .hint_text(self.placeholder)
                            .text_color(if self.enabled {
                                palette.label_primary
                            } else {
                                palette.label_disabled
                            }),
                    )
                });
            let edit = edit_frame.inner;
            if self.autofocus {
                edit.request_focus();
            }
            let changed = edit.changed();

            egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(14, 8))
                .show(ui, |ui| {
                    let action_width = ui.available_width();
                    let narrow = action_width < 420.0;
                    ui.horizontal(|ui| {
                        if let Some(content) = self.toolbar_left {
                            content(ui);
                        } else {
                            IconButton::new(Icon::Plus, crate::i18n::tr("添加附件"))
                                .size(ControlSize::Large)
                                .enabled(self.enabled)
                                .show(ui);
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if self.queue_mode && can_send {
                                if let Some(label) = self.queue_label {
                                    if Button::primary(label)
                                        .shortcut(Keybinding::key(egui::Key::Enter))
                                        .size(ControlSize::Large)
                                        .show(ui)
                                        .clicked()
                                    {
                                        queued = true;
                                    }
                                }
                            }
                            if self.running {
                                if IconButton::new(Icon::Stop, crate::i18n::tr("停止"))
                                    .variant(ButtonVariant::Danger)
                                    .size(ControlSize::Large)
                                    .enabled(self.enabled)
                                    .show(ui)
                                    .clicked()
                                {
                                    stop_requested = true;
                                }
                            } else if (!self.queue_mode || !can_send)
                                && IconButton::new(Icon::Send, self.submit_label)
                                    .variant(ButtonVariant::Primary)
                                    .shortcut(Keybinding::key(egui::Key::Enter).command())
                                    .size(ControlSize::Large)
                                    .enabled(can_send && !self.queue_mode)
                                    .show(ui)
                                    .clicked()
                            {
                                submitted = true;
                            }
                            if !narrow {
                                if let Some(content) = trailing.take() {
                                    content(ui);
                                }
                            }
                        });
                    });
                    if narrow {
                        if let Some(content) = trailing {
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.with_layout(Layout::right_to_left(Align::Center), content);
                            });
                        }
                    }
                });
            if let Some(content) = footer {
                let width = ui.available_width();
                let (line, _) = ui.allocate_exact_size(egui::Vec2::new(width, 1.0), Sense::hover());
                // Paint after the frame is allocated so the hairline always spans
                // the final card width, even if footer content widens the frame.
                footer_divider = Some((line.center().y, palette.border_hairline));
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(18, 6))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        content(ui);
                    });
            }
            (edit, changed)
        });
        let (edit, changed) = inner.inner;
        if let Some((y, color)) = footer_divider {
            let interior = inner.response.rect.shrink(1.0);
            ui.painter()
                .hline(interior.x_range(), y, egui::Stroke::new(1.0, color));
        }
        if self.floating {
            danmo_ui::widgets::layout::elevation_lit_top(
                ui,
                inner.response.rect,
                theme.radius.card,
                &theme,
            );
        }
        if edit.has_focus() {
            ui.painter().rect_stroke(
                inner.response.rect,
                egui::CornerRadius::same(theme.radius.card),
                egui::Stroke::new(1.5, palette.focus_ring),
                egui::StrokeKind::Inside,
            );
        }
        if submitted || queued {
            ui.ctx().request_repaint();
        }
        ComposerResult {
            response: inner.response,
            submitted,
            stop_requested,
            queued,
            changed,
        }
    }
}
