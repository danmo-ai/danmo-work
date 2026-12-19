//! The request dock: the card that stands in the composer's place while a
//! permission or a question waits, and the flat timeline row that records how
//! each request ended.
//!
//! One request shows at a time in arrival order (the reference's single-slot
//! FIFO dock); a "1 / 3" counter appears when more than one is waiting. The
//! timeline keeps a compact row per request so the transcript still reads in
//! order, but the dock is the only place that answers.

use egui::{
    Align, CornerRadius, CursorIcon, Key, Layout, Margin, Response, ScrollArea, Sense, Stroke,
    StrokeKind, Ui, Vec2, WidgetInfo,
};

use danmo_ui::core::{Icon, TextRole};
use danmo_ui::widgets::{rich_text, ThemeExt};
use danmo_ui::{field_row, Button, ButtonVariant, Spinner, TextInput, WorkspacePane};

/// Width of the leading icon column; the body starts past it.
const ICON_W: f32 = 20.0;
const INDENT: f32 = ICON_W + 8.0;
/// Height of an answer row: the dock's 28pt controls plus breathing room.
const OPTION_H: f32 = 32.0;
/// Answers shown before the list scrolls.
const MAX_OPTIONS: usize = 5;

/// What a waiting request asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestKind {
    Permission,
    Question,
}

/// A reply chosen in the dock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RequestReply {
    /// Approve with a scope: `once` or `session`.
    Allow(String),
    Reject,
    Answer(String),
    Dismiss,
}

/// One waiting request, ready to render.
pub struct RequestView<'a> {
    pub id: &'a str,
    pub kind: RequestKind,
    /// Tool name (permission); shown in mono beside the title.
    pub subject: &'a str,
    /// What the tool does, or the question itself.
    pub detail: &'a str,
    /// Second line: why the permission is needed, or the form hint.
    pub note: &'a str,
    /// Sub-agent that raised the request, when it is not the open session.
    pub origin: Option<&'a str>,
    /// Answer options (question).
    pub options: &'a [String],
    /// Option answered by Enter (question).
    pub default_option: &'a str,
    /// Scopes the backend accepts: `once`, `session`.
    pub scopes: &'a [String],
    /// 1-based (position, total) in the waiting queue.
    pub position: (usize, usize),
    /// The reply is on its way; controls are off.
    pub busy: bool,
    /// Number keys / Enter may answer. Off while an overlay owns the keyboard.
    pub shortcuts: bool,
}

impl RequestView<'_> {
    pub fn show(self, ui: &mut Ui) -> Option<RequestReply> {
        let id = ui.make_persistent_id(("native-request-dock", self.id));
        let mut reply = None;
        let width = ui.available_width();

        // A child Ui pinned to the dock's width: nothing laid out inside can
        // widen the floating area it stands in.
        ui.vertical(|ui| {
            ui.set_width(width);
            ui.set_max_width(width);
            self.show_card(ui, id, width, &mut reply);
        });
        reply
    }

    fn show_card(self, ui: &mut Ui, id: egui::Id, width: f32, reply: &mut Option<RequestReply>) {
        let theme = ui.danmo_theme();
        let palette = theme.palette;
        // Floating cards stay opaque; tint only the border/icon so timeline
        // prose never bleeds through the decision surface.
        let (fill, border) = match self.kind {
            RequestKind::Permission => (palette.bg_base, palette.warning_border),
            RequestKind::Question => (palette.bg_base, palette.accent_tint_strong),
        };
        let frame = WorkspacePane::new()
            .floating(true)
            .fill(fill)
            .padding(0, 0)
            .margin(0, 0)
            .frame(&theme)
            .stroke(Stroke::new(1.0, border));
        let card = frame.show(ui, |ui| {
            ui.set_width(width);
            egui::Frame::new()
                .inner_margin(Margin::symmetric(16, 14))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    header(ui, &self);
                    ui.add_space(10.0);
                    ui.horizontal_top(|ui| {
                        ui.add_space(INDENT);
                        ui.vertical(|ui| {
                            ui.set_max_width(ui.available_width());
                            if !self.detail.is_empty() {
                                if self.kind == RequestKind::Permission {
                                    egui::Frame::new()
                                        .fill(palette.surface_inset)
                                        .corner_radius(CornerRadius::same(theme.radius.button))
                                        .inner_margin(Margin::symmetric(10, 8))
                                        .show(ui, |ui| {
                                            ui.set_width(ui.available_width());
                                            ui.add(
                                                egui::Label::new(rich_text(
                                                    &theme,
                                                    TextRole::Body,
                                                    palette.label_primary,
                                                    self.detail,
                                                ))
                                                .wrap(),
                                            );
                                        });
                                } else {
                                    ui.add(
                                        egui::Label::new(
                                            rich_text(
                                                &theme,
                                                TextRole::Body,
                                                palette.label_primary,
                                                self.detail,
                                            )
                                            .strong(),
                                        )
                                        .wrap(),
                                    );
                                }
                            }
                            if !self.note.is_empty() {
                                ui.add_space(4.0);
                                ui.add(
                                    egui::Label::new(rich_text(
                                        &theme,
                                        TextRole::Caption,
                                        palette.label_tertiary,
                                        self.note,
                                    ))
                                    .wrap(),
                                );
                            }
                            if self.kind == RequestKind::Question {
                                ui.add_space(10.0);
                                *reply = answer_area(ui, &self, id);
                            }
                        });
                    });
                });
            // The answers sit inside the card, flush with its bottom edge.
            egui::Frame::new()
                .fill(palette.surface_inset)
                .inner_margin(Margin::symmetric(16, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if self.busy {
                                Spinner::new().show(ui);
                                ui.add_space(4.0);
                            }
                            let live = !self.busy;
                            match self.kind {
                                RequestKind::Permission => {
                                    if Button::primary(crate::i18n::tr("允许一次"))
                                        .enabled(live)
                                        .show(ui)
                                        .clicked()
                                    {
                                        *reply = Some(RequestReply::Allow("once".to_owned()));
                                    }
                                    if self.scopes.iter().any(|scope| scope == "session")
                                        && Button::new(crate::i18n::tr("本会话允许"))
                                            .enabled(live)
                                            .show(ui)
                                            .clicked()
                                    {
                                        *reply = Some(RequestReply::Allow("session".to_owned()));
                                    }
                                    if Button::new(crate::i18n::tr("拒绝"))
                                        .variant(ButtonVariant::Ghost)
                                        .enabled(live)
                                        .show(ui)
                                        .clicked()
                                    {
                                        *reply = Some(RequestReply::Reject);
                                    }
                                }
                                RequestKind::Question => {
                                    if Button::new(crate::i18n::tr("忽略"))
                                        .variant(ButtonVariant::Ghost)
                                        .enabled(live)
                                        .show(ui)
                                        .clicked()
                                    {
                                        *reply = Some(RequestReply::Dismiss);
                                    }
                                }
                            }
                        });
                    });
                });
        });
        let card_rect = card.response.rect;
        danmo_ui::widgets::layout::elevation_lit_top(ui, card_rect, theme.radius.card, &theme);
    }
}
fn header(ui: &mut Ui, view: &RequestView<'_>) {
    let theme = ui.danmo_theme();
    let palette = theme.palette;
    let (icon, color, title) = match view.kind {
        RequestKind::Permission => (Icon::Alert, palette.warning, crate::i18n::tr("申请权限")),
        RequestKind::Question => (Icon::Info, palette.accent, crate::i18n::tr("需要回答")),
    };
    ui.horizontal(|ui| {
        let (slot, _) = ui.allocate_exact_size(Vec2::new(ICON_W, 20.0), Sense::hover());
        icon.paint(
            ui.painter(),
            egui::Rect::from_center_size(slot.center(), Vec2::splat(16.0)),
            color,
        );
        ui.label(rich_text(
            &theme,
            TextRole::Nav,
            palette.label_primary,
            title,
        ));
        if !view.subject.is_empty() {
            ui.label(rich_text(
                &theme,
                TextRole::Caption,
                palette.label_quaternary,
                "·",
            ));
            ui.add(
                egui::Label::new(rich_text(
                    &theme,
                    TextRole::MonoSmall,
                    palette.label_secondary,
                    view.subject,
                ))
                .truncate(),
            );
        }
        if let Some(origin) = view.origin {
            ui.label(rich_text(
                &theme,
                TextRole::Caption,
                palette.label_quaternary,
                "·",
            ));
            ui.add(
                egui::Label::new(rich_text(
                    &theme,
                    TextRole::Caption,
                    palette.label_tertiary,
                    origin,
                ))
                .truncate(),
            );
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if view.position.1 > 1 {
                ui.label(rich_text(
                    &theme,
                    TextRole::Caption,
                    palette.label_tertiary,
                    format!("{} / {}", view.position.0, view.position.1),
                ));
            }
        });
    });
}

/// Answer rows, the free-text field and the keyboard shortcuts (question).
fn answer_area(ui: &mut Ui, view: &RequestView<'_>, id: egui::Id) -> Option<RequestReply> {
    let mut reply = None;
    let live = !view.busy;
    let answer_id = id.with("answer");

    if !view.options.is_empty() {
        // A long list of answers scrolls instead of growing the dock.
        ScrollArea::vertical()
            .id_salt(id.with("options"))
            .max_height(OPTION_H * MAX_OPTIONS as f32)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for (index, option) in view.options.iter().enumerate() {
                    let response =
                        option_row(ui, option, index, option == view.default_option, live);
                    if response.clicked() {
                        reply = Some(RequestReply::Answer(option.clone()));
                    }
                }
            });
        ui.add_space(8.0);
    }

    let mut draft = ui
        .data(|data| data.get_temp::<String>(answer_id))
        .unwrap_or_default();
    let can_send = live && !draft.trim().is_empty();
    let (edit, send) = field_row(
        ui,
        |ui| {
            TextInput::new(&mut draft)
                .placeholder(if view.options.is_empty() {
                    crate::i18n::tr("输入回答")
                } else {
                    crate::i18n::tr("自定义回答")
                })
                .clearable(false)
                .enabled(live)
                .accessible_name(crate::i18n::tr("输入回答"))
                .show(ui)
        },
        |ui| {
            if view.options.is_empty() {
                Button::primary(crate::i18n::tr("发送回答"))
                    .enabled(can_send)
                    .show(ui)
            } else {
                Button::new(crate::i18n::tr("发送回答"))
                    .enabled(can_send)
                    .show(ui)
            }
        },
    );
    let enter = edit.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
    if (send.clicked() || enter) && can_send && reply.is_none() {
        reply = Some(RequestReply::Answer(draft.trim().to_owned()));
        draft.clear();
    }
    ui.data_mut(|data| data.insert_temp(answer_id, draft.clone()));

    // Digits pick an answer and Enter picks the default, but only while nothing
    // else owns the keyboard: a focused field or button keeps its own keys.
    let idle = view.shortcuts && live && ui.memory(|memory| memory.focused()).is_none();
    if idle && reply.is_none() {
        let keys = [
            Key::Num1,
            Key::Num2,
            Key::Num3,
            Key::Num4,
            Key::Num5,
            Key::Num6,
            Key::Num7,
            Key::Num8,
            Key::Num9,
        ];
        for (index, key) in keys.iter().enumerate().take(view.options.len()) {
            if ui.input(|input| input.key_pressed(*key)) {
                reply = Some(RequestReply::Answer(view.options[index].clone()));
            }
        }
        let has_default = view
            .options
            .iter()
            .any(|option| option == view.default_option);
        if has_default && ui.input(|input| input.key_pressed(Key::Enter)) {
            reply = Some(RequestReply::Answer(view.default_option.to_owned()));
        }
    }
    reply
}

/// One answer: a radio mark, the label, and its number shortcut.
fn option_row(ui: &mut Ui, label: &str, index: usize, is_default: bool, enabled: bool) -> Response {
    let theme = ui.danmo_theme();
    let palette = theme.palette;
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, OPTION_H), Sense::click());
    let painter = ui.painter();
    let radius = CornerRadius::same(theme.radius.button);
    if enabled && response.hovered() {
        painter.rect_filled(rect, radius, palette.surface_inset_hover);
    }
    if response.has_focus() {
        painter.rect_stroke(
            rect.shrink(1.0),
            radius,
            Stroke::new(1.5, palette.focus_ring),
            StrokeKind::Inside,
        );
    }
    let mark = egui::Pos2::new(rect.left() + 14.0, rect.center().y);
    let mark_color = if is_default {
        palette.accent
    } else {
        palette.label_tertiary
    };
    painter.circle_stroke(mark, 5.5, Stroke::new(1.5, mark_color));
    if is_default {
        painter.circle_filled(mark, 2.5, palette.accent);
    }

    let hint = if index < 9 && is_default {
        format!("{} · Enter", index + 1)
    } else if index < 9 {
        (index + 1).to_string()
    } else {
        String::new()
    };
    let hint_galley = painter.layout_no_wrap(
        hint.clone(),
        theme.font_id(TextRole::MonoSmall),
        palette.label_quaternary,
    );
    let hint_w = if hint.is_empty() {
        0.0
    } else {
        hint_galley.size().x + 12.0
    };
    if !hint.is_empty() {
        painter.galley(
            egui::Pos2::new(
                rect.right() - 10.0 - hint_galley.size().x,
                rect.center().y - hint_galley.size().y / 2.0,
            ),
            hint_galley,
            palette.label_quaternary,
        );
    }
    let text_color = if enabled {
        palette.label_primary
    } else {
        palette.label_disabled
    };
    let galley = crate::modules::ellipsized(
        ui,
        label,
        theme.font_id(TextRole::Body),
        text_color,
        (rect.width() - 34.0 - hint_w).max(0.0),
    );
    painter.galley(
        egui::Pos2::new(rect.left() + 30.0, rect.center().y - galley.size().y / 2.0),
        galley,
        text_color,
    );
    response.widget_info(|| WidgetInfo::labeled(egui::Role::RadioButton, enabled, label));
    if enabled {
        let response = response.on_hover_cursor(CursorIcon::PointingHand);
        if is_default {
            response.on_hover_text(crate::i18n::tr("默认选项 · Enter 选择"))
        } else {
            response
        }
    } else {
        response
    }
}

/// How a request ended, for the timeline row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RequestOutcome {
    Waiting,
    Allowed { session: bool },
    Rejected,
    Answered(String),
    Dismissed,
    Expired,
}

/// A flat timeline row for one request: what was asked and how it ended.
///
/// The dock answers; this row only records, so the transcript stays in order
/// without a second set of buttons.
pub fn request_row(
    ui: &mut Ui,
    id: &str,
    kind: RequestKind,
    subject: &str,
    detail: &str,
    outcome: &RequestOutcome,
) {
    let theme = ui.danmo_theme();
    let palette = theme.palette;
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 28.0), Sense::hover());
    let row_id = ui.make_persistent_id(("native-request-row", id));

    let waiting_color = match kind {
        RequestKind::Permission => palette.warning,
        RequestKind::Question => palette.accent,
    };
    let (dot, state, state_color) = match outcome {
        RequestOutcome::Waiting => (
            waiting_color,
            match kind {
                RequestKind::Permission => crate::i18n::tr("等待处理"),
                RequestKind::Question => crate::i18n::tr("等待回答"),
            },
            waiting_color,
        ),
        RequestOutcome::Allowed { session } => (
            palette.success,
            if *session {
                crate::i18n::tr("本会话已允许")
            } else {
                crate::i18n::tr("已允许")
            },
            palette.success,
        ),
        RequestOutcome::Rejected => (palette.danger, crate::i18n::tr("已拒绝"), palette.danger),
        RequestOutcome::Answered(_) => (
            palette.label_tertiary,
            crate::i18n::tr("已回答"),
            palette.label_secondary,
        ),
        RequestOutcome::Dismissed => (
            palette.label_tertiary,
            crate::i18n::tr("已忽略"),
            palette.label_tertiary,
        ),
        RequestOutcome::Expired => (
            palette.label_tertiary,
            crate::i18n::tr("已失效"),
            palette.label_tertiary,
        ),
    };
    let title = match kind {
        RequestKind::Permission => crate::i18n::tr("需要审批"),
        RequestKind::Question => crate::i18n::tr("提问"),
    };

    // A waiting request breathes; the pulse needs the Ui, so it paints before
    // the painter is borrowed for the rest of the row.
    let center = egui::Pos2::new(rect.left() + 8.0, rect.center().y);
    let waiting = matches!(outcome, RequestOutcome::Waiting);
    if waiting {
        danmo_ui::widgets::pulse_dot(ui, center, dot, 3.0);
    }
    let painter = ui.painter();
    if !waiting {
        painter.circle_filled(center, 4.5, dot.gamma_multiply(32.0 / 255.0));
        painter.circle_filled(center, 3.0, dot);
    }

    let state_galley = painter.layout_no_wrap(
        state.to_owned(),
        theme.font_id(TextRole::Caption),
        state_color,
    );
    let state_w = state_galley.size().x;
    let state_x = rect.right() - 8.0 - state_w;
    painter.galley(
        egui::Pos2::new(state_x, rect.center().y - state_galley.size().y / 2.0),
        state_galley,
        state_color,
    );
    // The outcome is its own accessible label ("已忽略", "已允许", …) so
    // assistive tech and tests read the state, not a merged sentence.
    ui.interact(
        egui::Rect::from_min_size(
            egui::Pos2::new(state_x, rect.top()),
            Vec2::new(state_w, rect.height()),
        ),
        row_id.with("state"),
        Sense::hover(),
    )
    .widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, state));

    let mut x = rect.left() + 18.0;
    let title_galley = painter.layout_no_wrap(
        title.to_owned(),
        theme.font_id(TextRole::Nav),
        palette.label_tertiary,
    );
    painter.galley(
        egui::Pos2::new(x, rect.center().y - title_galley.size().y / 2.0),
        title_galley.clone(),
        palette.label_tertiary,
    );
    x += title_galley.size().x + 8.0;

    if !subject.is_empty() {
        let subject_galley = painter.layout_no_wrap(
            subject.to_owned(),
            theme.font_id(TextRole::MonoSmall),
            palette.label_secondary,
        );
        painter.galley(
            egui::Pos2::new(x, rect.center().y - subject_galley.size().y / 2.0),
            subject_galley.clone(),
            palette.label_secondary,
        );
        x += subject_galley.size().x + 8.0;
    }

    let body = match outcome {
        RequestOutcome::Answered(answer) if !answer.is_empty() => answer.as_str(),
        _ => detail,
    };
    let max_width = (state_x - x - 8.0).max(0.0);
    if !body.is_empty() && max_width > 8.0 {
        let galley = crate::modules::ellipsized(
            ui,
            body,
            theme.font_id(TextRole::Body),
            palette.label_primary,
            max_width,
        );
        painter.galley(
            egui::Pos2::new(x, rect.center().y - galley.size().y / 2.0),
            galley,
            palette.label_primary,
        );
    }

    let hover_text = match outcome {
        RequestOutcome::Waiting => match kind {
            RequestKind::Permission => crate::i18n::tr("请在 Composer 中审批"),
            RequestKind::Question => crate::i18n::tr("请在 Composer 中回答"),
        },
        RequestOutcome::Answered(answer) if !answer.is_empty() => answer.as_str(),
        _ => detail,
    };
    if !hover_text.is_empty() {
        response.clone().on_hover_text(hover_text);
    }
    let label = format!("{title} {subject} {state}");
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, label.clone()));
}
