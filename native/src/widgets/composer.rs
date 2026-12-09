//! Composer input: multiline text, submit affordance and shortcut.

use egui::{
    Align, CornerRadius, Frame, Key, Layout, Margin, Modifiers, Response, Stroke, TextEdit, Ui,
};

use danmo_ui::core::{Icon, TextRole};
use danmo_ui::widgets::{rich_text, Button, ControlSize, IconButton, ThemeExt};

/// A one-shot composer slot (toolbar / footer content).
pub type ComposerSlot<'a> = Box<dyn FnOnce(&mut Ui) + 'a>;

/// Outcome of one composer frame.
pub struct ComposerResult {
    pub response: Response,
    pub submitted: bool,
    pub queued: bool,
    pub changed: bool,
}

/// Multiline composer with a send button and `Cmd/Ctrl + Enter` submit.
pub struct Composer<'a> {
    id_salt: &'a str,
    text: &'a mut String,
    placeholder: &'a str,
    submit_label: &'a str,
    queue_label: Option<&'a str>,
    hint: Option<&'a str>,
    enabled: bool,
    rows: usize,
    toolbar_left: Option<ComposerSlot<'a>>,
    toolbar_right: Option<ComposerSlot<'a>>,
    footer: Option<ComposerSlot<'a>>,
}

impl<'a> Composer<'a> {
    pub fn new(id_salt: &'a str, text: &'a mut String) -> Self {
        Self {
            id_salt,
            text,
            placeholder: "输入消息，⌘Enter 发送",
            submit_label: "发送",
            queue_label: None,
            hint: None,
            enabled: true,
            rows: 2,
            toolbar_left: None,
            toolbar_right: None,
            footer: None,
        }
    }

    pub fn placeholder(mut self, placeholder: &'a str) -> Self {
        self.placeholder = placeholder;
        self
    }

    pub fn submit_label(mut self, label: &'a str) -> Self {
        self.submit_label = label;
        self
    }

    pub fn hint(mut self, hint: &'a str) -> Self {
        self.hint = Some(hint);
        self
    }

    /// Optional secondary action that queues the text instead of sending it.
    pub fn queue_label(mut self, label: &'a str) -> Self {
        self.queue_label = Some(label);
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub fn rows(mut self, rows: usize) -> Self {
        self.rows = rows.max(1);
        self
    }

    /// Extra controls at the left of the action row (attach / skills / experts).
    pub fn toolbar_left(mut self, content: impl FnOnce(&mut Ui) + 'a) -> Self {
        self.toolbar_left = Some(Box::new(content));
        self
    }

    /// Extra controls at the right of the action row, before send (model / effort).
    pub fn toolbar_right(mut self, content: impl FnOnce(&mut Ui) + 'a) -> Self {
        self.toolbar_right = Some(Box::new(content));
        self
    }

    /// A row rendered under the card (project / agent / plan / context).
    pub fn footer(mut self, content: impl FnOnce(&mut Ui) + 'a) -> Self {
        self.footer = Some(Box::new(content));
        self
    }

    pub fn show(self, ui: &mut Ui) -> ComposerResult {
        let theme = ui.danmo_theme();
        let palette = theme.palette;
        let mut submitted = false;
        let mut queued = false;
        let frame = Frame::new()
            .fill(palette.bg_base)
            .stroke(Stroke::new(1.0, palette.border_subtle))
            .corner_radius(CornerRadius::same(theme.radius.card))
            .inner_margin(Margin::symmetric(12, 10));
        let inner = frame.show(ui, |ui| {
            let edit = ui.add(
                TextEdit::multiline(self.text)
                    .id_salt(self.id_salt)
                    .desired_rows(self.rows)
                    .desired_width(f32::INFINITY)
                    .frame(Frame::NONE)
                    .hint_text(self.placeholder)
                    .text_color(if self.enabled {
                        palette.label_primary
                    } else {
                        palette.label_disabled
                    }),
            );
            let changed = edit.changed();
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if let Some(content) = self.toolbar_left {
                    content(ui);
                } else {
                    IconButton::new(Icon::Plus, "添加附件")
                        .size(ControlSize::Small)
                        .enabled(self.enabled)
                        .show(ui);
                }
                if let Some(hint) = self.hint {
                    ui.label(rich_text(
                        &theme,
                        TextRole::Caption,
                        palette.label_quaternary,
                        hint,
                    ));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let can_send = self.enabled && !self.text.trim().is_empty();
                    if Button::primary(self.submit_label)
                        .icon(Icon::Send)
                        .size(ControlSize::Small)
                        .enabled(can_send)
                        .show(ui)
                        .clicked()
                    {
                        submitted = true;
                    }
                    if let Some(label) = self.queue_label {
                        if Button::new(label)
                            .size(ControlSize::Small)
                            .enabled(can_send)
                            .show(ui)
                            .clicked()
                        {
                            queued = true;
                        }
                    }
                    ui.label(rich_text(
                        &theme,
                        TextRole::Caption,
                        palette.label_quaternary,
                        "⌘Enter",
                    ));
                    if let Some(content) = self.toolbar_right {
                        content(ui);
                    }
                });
            });
            (edit, changed)
        });
        let (edit, changed) = inner.inner;
        if let Some(content) = self.footer {
            ui.add_space(6.0);
            content(ui);
        }
        if edit.has_focus() {
            ui.painter().rect_stroke(
                inner.response.rect,
                CornerRadius::same(theme.radius.card),
                Stroke::new(1.5, palette.focus_ring),
                egui::StrokeKind::Inside,
            );
        }

        if self.enabled && ui.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::Enter)) {
            submitted = true;
        }
        if submitted {
            ui.ctx().request_repaint();
        }

        ComposerResult {
            response: inner.response,
            submitted,
            queued,
            changed,
        }
    }
}
