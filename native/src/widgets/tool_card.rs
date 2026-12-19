//! Collapsible tool-call cards for agent activity streams.

use egui::{CornerRadius, CursorIcon, Response, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo};

use danmo_ui::core::{Icon, TextRole};
use danmo_ui::widgets::ThemeExt;

/// Lifecycle of a tool call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToolStatus {
    #[default]
    Pending,
    Running,
    Completed,
    Error,
    Cancelled,
}

impl ToolStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => crate::i18n::tr("等待"),
            Self::Running => crate::i18n::tr("运行中"),
            Self::Completed => crate::i18n::tr("完成"),
            Self::Error => crate::i18n::tr("失败"),
            Self::Cancelled => crate::i18n::tr("已取消"),
        }
    }
}

/// Result of rendering a [`ToolCard`].
pub struct ToolCardResult<R> {
    pub response: Response,
    pub open: bool,
    pub link_clicked: bool,
    pub body: Option<R>,
}

/// A compact card for one tool call: status dot, name, summary, preview and an
/// expandable body.
///
/// Expansion state is stored per `id_salt`, so callers can render a streaming
/// list of tool calls without owning per-row UI state.
pub struct ToolCard<'a> {
    id_salt: &'a str,
    name: &'a str,
    status: ToolStatus,
    summary: Option<&'a str>,
    preview: Option<&'a str>,
    awaiting: bool,
    awaiting_label: Option<&'a str>,
    status_label: Option<&'a str>,
    link_label: Option<&'a str>,
    link_persistent: bool,
    default_open: bool,
}

impl<'a> ToolCard<'a> {
    pub fn new(id_salt: &'a str, name: &'a str) -> Self {
        Self {
            id_salt,
            name,
            status: ToolStatus::Pending,
            summary: None,
            preview: None,
            awaiting: false,
            awaiting_label: None,
            status_label: None,
            link_label: None,
            link_persistent: false,
            default_open: false,
        }
    }

    pub fn status(mut self, status: ToolStatus) -> Self {
        self.status = status;
        self
    }

    pub fn summary(mut self, summary: &'a str) -> Self {
        self.summary = Some(summary);
        self
    }

    /// One-line result preview shown while collapsed.
    pub fn preview(mut self, preview: &'a str) -> Self {
        self.preview = Some(preview);
        self
    }

    /// The tool is waiting for user approval.
    pub fn awaiting(mut self, awaiting: bool) -> Self {
        self.awaiting = awaiting;
        self
    }

    pub fn awaiting_label(mut self, label: &'a str) -> Self {
        self.awaiting_label = Some(label);
        self
    }

    pub fn status_label(mut self, label: &'a str) -> Self {
        self.status_label = Some(label);
        self
    }

    /// Trailing action link, e.g. "查看文件".
    pub fn link(mut self, label: &'a str) -> Self {
        self.link_label = Some(label);
        self
    }

    /// Keep the trailing link visible without hover (delegate drill-in).
    pub fn link_persistent(mut self, persistent: bool) -> Self {
        self.link_persistent = persistent;
        self
    }

    pub fn default_open(mut self, open: bool) -> Self {
        self.default_open = open;
        self
    }

    pub fn show<R>(self, ui: &mut Ui, body: impl FnOnce(&mut Ui) -> R) -> ToolCardResult<R> {
        let theme = ui.danmo_theme();
        let palette = theme.palette;
        let id = ui.make_persistent_id(("danmo-tool-card", self.id_salt));
        let mut open = ui
            .data(|data| data.get_temp::<bool>(id))
            .unwrap_or(self.default_open);

        // Reference tool rows are flat 28pt lines on the pane (no card border):
        // muted tool name, bright target, hover-revealed chevron / actions.
        let width = ui.available_width();
        let (row_rect, header) = ui.allocate_exact_size(Vec2::new(width, 28.0), Sense::click());
        // Status dot: the only always-on state cue (reference shimmers / tags instead
        // of a textual status label). A live call breathes; the pulse needs the Ui,
        // so it paints before the painter is borrowed for the rest of the row.
        let dot_color = if self.awaiting {
            palette.warning
        } else {
            match self.status {
                ToolStatus::Running => palette.accent,
                ToolStatus::Error => palette.danger,
                ToolStatus::Completed => palette.success,
                _ => palette.label_tertiary,
            }
        };
        let dot_center = egui::Pos2::new(row_rect.left() + 8.0, row_rect.center().y);
        let live = self.awaiting || self.status == ToolStatus::Running;
        if live {
            danmo_ui::widgets::pulse_dot(ui, dot_center, dot_color, 3.0);
        }
        let painter = ui.painter();
        if !live {
            painter.circle_filled(dot_center, 4.5, dot_color.gamma_multiply(32.0 / 255.0));
            painter.circle_filled(dot_center, 3.0, dot_color);
        }
        let hovered = header.hovered();
        let show_controls = hovered || open;

        if hovered {
            painter.rect_filled(
                row_rect,
                CornerRadius::same(theme.radius.button),
                palette.surface_inset_hover,
            );
        }
        if header.has_focus() {
            painter.rect_stroke(
                row_rect.shrink(1.0),
                CornerRadius::same(theme.radius.button),
                Stroke::new(1.5, palette.focus_ring),
                StrokeKind::Inside,
            );
        }

        let mut right = row_rect.right() - 4.0;
        let chevron_rect = egui::Rect::from_center_size(
            egui::Pos2::new(right - 8.0, row_rect.center().y),
            Vec2::splat(16.0),
        );
        // Reserve the control column even while hidden: hover must not move
        // the name/summary/link, which would otherwise shake under the pointer.
        right -= 18.0;

        // Awaiting and terminal failures need words as well as colour. Ordinary
        // running/completed rows stay quiet and use only the status dot.
        let tag_spec = if self.awaiting {
            Some((
                self.awaiting_label
                    .filter(|label| !label.is_empty())
                    .unwrap_or(crate::i18n::tr("等待处理")),
                palette.warning,
                palette.warning_surface,
            ))
        } else if self.status == ToolStatus::Error {
            Some((self.status.label(), palette.danger, palette.danger_surface))
        } else {
            self.status_label
                .filter(|label| !label.is_empty())
                .map(|label| (label, palette.label_tertiary, palette.surface_inset))
        };
        if let Some((label, color, fill)) = tag_spec {
            let galley =
                painter.layout_no_wrap(label.to_owned(), theme.font_id(TextRole::Caption), color);
            let rect = egui::Rect::from_min_size(
                egui::Pos2::new(right - galley.size().x - 10.0, row_rect.center().y - 9.0),
                Vec2::new(galley.size().x + 10.0, 18.0),
            );
            painter.rect_filled(rect, CornerRadius::same(theme.radius.button), fill);
            painter.galley(
                egui::Pos2::new(rect.left() + 5.0, rect.center().y - galley.size().y / 2.0),
                galley,
                color,
            );
            right = rect.left() - 8.0;
        }

        let link_galley = self.link_label.map(|label| {
            painter.layout_no_wrap(
                label.to_owned(),
                theme.font_id(TextRole::Caption),
                palette.accent,
            )
        });
        let mut link = None;
        if let Some(galley) = &link_galley {
            let rect = egui::Rect::from_min_size(
                egui::Pos2::new(
                    right - galley.size().x,
                    row_rect.center().y - galley.size().y / 2.0,
                ),
                galley.size(),
            );
            right -= galley.size().x + 8.0;
            if hovered || self.link_persistent {
                link = Some((rect, galley.clone()));
            }
        }

        let header_right = link
            .as_ref()
            .map(|(rect, _)| rect.left() - 6.0)
            .unwrap_or(right);
        let header_label = match self.summary {
            Some(summary) if !summary.is_empty() => format!("{} {}", self.name, summary),
            _ => self.name.to_owned(),
        };
        header.widget_info(|| {
            WidgetInfo::selected(egui::Role::Button, true, open, header_label.clone())
        });

        let mut x = row_rect.left() + 18.0;
        let name_color = if self.awaiting {
            palette.warning
        } else if self.status == ToolStatus::Running {
            palette.accent
        } else {
            palette.label_tertiary
        };
        let name_galley = painter.layout_no_wrap(
            self.name.to_owned(),
            theme.font_id(TextRole::MonoSmall),
            name_color,
        );
        painter.galley(
            egui::Pos2::new(x, row_rect.center().y - name_galley.size().y / 2.0),
            name_galley.clone(),
            name_color,
        );
        x += name_galley.size().x + 8.0;

        if let Some(summary) = self.summary {
            if !summary.is_empty() {
                let max_width = (header_right - x - 8.0).max(0.0);
                if max_width > 8.0 {
                    // The target reads bright (reference: tool muted, what it touched bright).
                    let galley = crate::modules::ellipsized(
                        ui,
                        summary,
                        theme.font_id(TextRole::Body),
                        palette.label_primary,
                        max_width,
                    );
                    painter.galley(
                        egui::Pos2::new(x, row_rect.center().y - galley.size().y / 2.0),
                        galley,
                        palette.label_primary,
                    );
                }
            }
        }

        if show_controls {
            let icon = if open {
                Icon::ChevronDown
            } else {
                Icon::ChevronRight
            };
            icon.paint(painter, chevron_rect, palette.label_quaternary);
        }
        if let Some((rect, galley)) = &link {
            painter.galley(rect.min, galley.clone(), palette.accent);
        }

        let link_response = link.map(|(rect, _)| {
            let response = ui.interact(rect, id.with("link"), Sense::click());
            let label = self.link_label.unwrap_or_default();
            response.widget_info(|| WidgetInfo::labeled(egui::Role::Link, true, label));
            response.on_hover_cursor(CursorIcon::PointingHand)
        });
        let link_clicked = link_response
            .as_ref()
            .map(|response| response.clicked())
            .unwrap_or(false);

        if header.clicked() && !link_clicked {
            open = !open;
            ui.data_mut(|data| data.insert_temp(id, open));
        }

        if !open {
            if let Some(preview) = self.preview {
                if self.status != ToolStatus::Running && !self.awaiting {
                    let (rect, _) = ui
                        .allocate_exact_size(Vec2::new(ui.available_width(), 16.0), Sense::hover());
                    let galley = crate::modules::ellipsized(
                        ui,
                        preview,
                        theme.font_id(TextRole::Caption),
                        palette.label_quaternary,
                        (rect.width() - 24.0).max(0.0),
                    );
                    ui.painter().galley(
                        egui::Pos2::new(
                            rect.left() + 20.0,
                            rect.center().y - galley.size().y / 2.0,
                        ),
                        galley,
                        palette.label_quaternary,
                    );
                }
            }
        }

        let body_out = if open {
            ui.add_space(4.0);
            let width = ui.available_width();
            let (line, _) = ui.allocate_exact_size(Vec2::new(width, 1.0), Sense::hover());
            let content_line =
                egui::Rect::from_min_max(egui::pos2(line.left() + 18.0, line.top()), line.max);
            ui.painter()
                .rect_filled(content_line, CornerRadius::ZERO, palette.border_hairline);
            ui.add_space(6.0);
            Some(ui.indent(id.with("body"), |ui| body(ui)).inner)
        } else {
            None
        };

        let mut response = header;
        if let Some(link_response) = link_response {
            response = response.union(link_response);
        }

        ui.add_space(2.0);
        ToolCardResult {
            response,
            open,
            link_clicked,
            body: body_out,
        }
    }
}
