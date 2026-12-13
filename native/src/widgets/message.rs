//! Chat message bubbles for the native workflow.

use egui::{Align, CornerRadius, Layout, Margin, Response, Stroke, Ui};

use danmo_ui::core::TextRole;
use danmo_ui::widgets::{rich_text, ThemeExt};

/// Who authored a message.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MessageRole {
    User,
    #[default]
    Agent,
    System,
}

/// Role-aware message container.
///
/// User messages are right-aligned bubbles; agent messages are full-width and
/// support rich content such as Markdown; system messages are subtle chips.
pub struct MessageBubble<'a> {
    role: MessageRole,
    author: Option<&'a str>,
    time: Option<&'a str>,
    width_ratio: Option<f32>,
}

impl<'a> MessageBubble<'a> {
    pub fn new(role: MessageRole) -> Self {
        Self {
            role,
            author: None,
            time: None,
            width_ratio: None,
        }
    }

    pub fn author(mut self, author: &'a str) -> Self {
        self.author = Some(author);
        self
    }

    pub fn time(mut self, time: &'a str) -> Self {
        self.time = Some(time);
        self
    }

    /// Fraction of the available width the bubble may use.
    pub fn width(mut self, ratio: f32) -> Self {
        self.width_ratio = Some(ratio.clamp(0.2, 1.0));
        self
    }

    pub fn show<R>(self, ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> egui::InnerResponse<R> {
        let theme = ui.danmo_theme();
        let palette = theme.palette;
        let ratio = self
            .width_ratio
            .unwrap_or(if self.role == MessageRole::User {
                0.82
            } else {
                1.0
            });
        let width = (ui.available_width() * ratio).max(160.0);

        match self.role {
            MessageRole::User => {
                let inner = ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                    egui::Frame::new()
                        .fill(palette.user_bubble)
                        .stroke(Stroke::new(1.0, palette.border_subtle))
                        .corner_radius(CornerRadius {
                            nw: 14,
                            ne: 14,
                            sw: 4,
                            se: 14,
                        })
                        .inner_margin(Margin::symmetric(14, 10))
                        .show(ui, |ui| {
                            ui.set_max_width(width);
                            header(ui, self.author, self.time, true);
                            add(ui)
                        })
                        .inner
                });
                egui::InnerResponse {
                    inner: inner.inner,
                    response: inner.response,
                }
            }
            MessageRole::Agent => {
                let inner = ui.vertical(|ui| {
                    ui.set_max_width(width);
                    header(ui, self.author, self.time, false);
                    add(ui)
                });
                egui::InnerResponse {
                    inner: inner.inner,
                    response: inner.response,
                }
            }
            MessageRole::System => {
                let inner = egui::Frame::new()
                    .fill(palette.surface_inset)
                    .corner_radius(CornerRadius::same(theme.radius.control))
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.set_max_width(width);
                        add(ui)
                    });
                egui::InnerResponse {
                    inner: inner.inner,
                    response: inner.response,
                }
            }
        }
    }

    /// Convenience for plain text content.
    pub fn text(self, ui: &mut Ui, text: &str) -> Response {
        let role = self.role;
        self.show(ui, |ui| {
            let theme = ui.danmo_theme();
            let color = if role == MessageRole::System {
                theme.palette.label_secondary
            } else {
                theme.palette.label_primary
            };
            ui.add(
                egui::Label::new(rich_text(&theme, TextRole::Body, color, text))
                    .selectable(true)
                    .wrap(),
            )
        })
        .inner
    }
}

fn header(ui: &mut Ui, author: Option<&str>, time: Option<&str>, right: bool) {
    if author.is_none() && time.is_none() {
        return;
    }
    let theme = ui.danmo_theme();
    ui.horizontal(|ui| {
        if right {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some(time) = time {
                    ui.label(rich_text(
                        &theme,
                        TextRole::Caption,
                        theme.palette.label_quaternary,
                        time,
                    ));
                }
                if let Some(author) = author {
                    ui.label(rich_text(
                        &theme,
                        TextRole::Caption,
                        theme.palette.label_tertiary,
                        author,
                    ));
                }
            });
        } else {
            if let Some(author) = author {
                ui.label(rich_text(
                    &theme,
                    TextRole::Caption,
                    theme.palette.label_tertiary,
                    author,
                ));
            }
            if let Some(time) = time {
                ui.label(rich_text(
                    &theme,
                    TextRole::Caption,
                    theme.palette.label_quaternary,
                    time,
                ));
            }
        }
    });
    ui.add_space(4.0);
}
