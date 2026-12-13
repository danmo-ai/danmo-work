//! Usage module: token accounting from `/usage/*`.

use crate::t;
use danmo_ui::egui::{self, RichText, ScrollArea};
use danmo_ui::prelude::*;

use super::dto::{UsageAgents, UsageModels, UsageRow, UsageSeries, UsageSummary};
use super::{
    avatar_tile, empty_block, error_block, format_compact, format_count, loading_block, page_shell,
    section, stat_tile, Module, ModuleCtx, Remote,
};

#[derive(Default)]
pub struct UsageModule {
    summary: Remote<UsageSummary>,
    series: Remote<UsageSeries>,
    models: Remote<UsageModels>,
    agents: Remote<UsageAgents>,
    tab: usize,
    drill: Option<(String, String)>,
    drill_series: Remote<UsageSeries>,
    pub session_request: Option<String>,
}

impl UsageModule {
    pub fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut ModuleCtx) -> bool {
        let refresh = std::cell::Cell::new(false);
        let back = std::cell::Cell::new(false);
        let theme = ctx.theme;
        page_shell(
            ui,
            theme,
            Module::Usage.icon(),
            crate::i18n::tr("用量"),
            crate::i18n::tr("Token 统计来自 /usage/*，与 Web 用量页同源。"),
            |ui| {
                if Button::new(crate::i18n::tr("刷新"))
                    .variant(ButtonVariant::Ghost)
                    .size(ControlSize::Small)
                    .show(ui)
                    .clicked()
                {
                    refresh.set(true);
                }
                if Button::new(crate::i18n::tr("返回会话"))
                    .icon(Icon::ChevronLeft)
                    .size(ControlSize::Small)
                    .show(ui)
                    .clicked()
                {
                    back.set(true);
                }
            },
            |ui| {
                if refresh.get() {
                    self.summary.reset();
                    self.series.reset();
                    self.models.reset();
                    self.agents.reset();
                }
                if !ctx.network {
                    self.seed_demo();
                }
                ctx.load(&mut self.summary, |api| api.get_json("/usage/summary"));
                ctx.load(&mut self.series, |api| api.get_json("/usage/series"));
                ctx.load(&mut self.models, |api| api.get_json("/usage/models"));
                ctx.load(&mut self.agents, |api| api.get_json("/usage/agents"));

                let tabs = [
                    TabItem::new(crate::i18n::tr("概览")),
                    TabItem::new(crate::i18n::tr("模型")),
                    TabItem::new(crate::i18n::tr("Agents")),
                ];
                PillTabs::new("native-usage-tabs", &mut self.tab, &tabs).show(ui);
                ui.add_space(12.0);
                ScrollArea::vertical()
                    .id_salt("native-usage-scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| match self.tab {
                        0 => self.overview(ui, ctx),
                        1 => self.breakdown_models(ui, ctx),
                        _ => self.breakdown_agents(ui, ctx),
                    });
            },
        );
        back.get()
    }

    pub fn preset_drill(&mut self, kind: &str, id: &str) {
        self.drill = Some((kind.to_owned(), id.to_owned()));
        self.drill_series.reset();
        self.tab = if kind == "model" { 1 } else { 2 };
    }

    fn overview(&mut self, ui: &mut egui::Ui, ctx: &ModuleCtx) {
        let theme = ctx.theme;
        if let Some(error) = self.summary.error().cloned() {
            error_block(ui, error.as_str());
            return;
        }
        let Some(summary) = self.summary.value().cloned() else {
            if self.summary.loading() {
                loading_block(ui);
            }
            return;
        };
        let width = ui.available_width();
        let tiles: Vec<(&str, String, String)> = vec![
            (
                crate::i18n::tr("总 Tokens"),
                format_compact(summary.total_tokens),
                String::new(),
            ),
            (
                crate::i18n::tr("输入"),
                format_compact(summary.prompt_tokens),
                String::new(),
            ),
            (
                crate::i18n::tr("输出"),
                format_compact(summary.completion_tokens),
                String::new(),
            ),
            (
                crate::i18n::tr("缓存读取"),
                format_compact(summary.cache_read_tokens),
                format!(
                    "{} {}",
                    crate::i18n::tr("缓存占比"),
                    percent(summary.cache_read_tokens, summary.prompt_tokens)
                ),
            ),
            (
                crate::i18n::tr("调用次数"),
                format_count(summary.call_count),
                String::new(),
            ),
            (
                crate::i18n::tr("轮次"),
                format_count(summary.turn_count),
                String::new(),
            ),
            (
                crate::i18n::tr("平均每轮"),
                format_compact(summary.avg_turn_tokens),
                String::new(),
            ),
            (
                crate::i18n::tr("单次最大输入"),
                format_compact(summary.max_prompt_tokens),
                String::new(),
            ),
        ];
        let per_row = if width > 940.0 {
            4
        } else if width > 640.0 {
            3
        } else {
            2
        };
        let gap = 10.0;
        let tile_width = ((width - gap * (per_row as f32 - 1.0)) / per_row as f32).max(140.0);
        for chunk in tiles.chunks(per_row) {
            ui.horizontal(|ui| {
                for (label, value, hint) in chunk {
                    ui.allocate_ui_with_layout(
                        egui::Vec2::new(tile_width, 84.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(tile_width);
                            ui.set_min_height(84.0);
                            stat_tile(ui, theme, label, value.as_str(), hint.as_str());
                        },
                    );
                    ui.add_space(gap);
                }
            });
            ui.add_space(gap);
        }
        ui.add_space(8.0);

        let points = self
            .series
            .value()
            .map(|series| series.points.clone())
            .unwrap_or_default();
        section(
            ui,
            theme,
            crate::i18n::tr("按天用量"),
            crate::i18n::tr("按天总量，悬停查看明细。"),
            |ui| {
                if points.is_empty() {
                    if self.series.loading() {
                        Skeleton::new(ui.available_width(), 100.0).show(ui);
                    } else {
                        empty_block(
                            ui,
                            Icon::Code,
                            "还没有用量记录",
                            "完成一轮对话后这里会出现曲线。",
                        );
                    }
                    return;
                }
                let chart_points: Vec<ChartPoint> = points
                    .iter()
                    .map(|point| {
                        ChartPoint::new(
                            short_date(point.period_start.as_str()),
                            point.total_tokens as f64,
                        )
                    })
                    .collect();
                BarChart::new("native-usage-series", &chart_points)
                    .name("Tokens")
                    .height(160.0)
                    .tone(Tone::Accent)
                    .show(ui);
            },
        );
    }

    fn breakdown_models(&mut self, ui: &mut egui::Ui, ctx: &ModuleCtx) {
        let rows = self
            .models
            .value()
            .map(|models| models.models.clone())
            .unwrap_or_default();
        self.breakdown(ui, ctx, rows, "还没有模型用量");
    }

    fn breakdown_agents(&mut self, ui: &mut egui::Ui, ctx: &ModuleCtx) {
        let rows = self
            .agents
            .value()
            .map(|agents| agents.agents.clone())
            .unwrap_or_default();
        self.breakdown(ui, ctx, rows, "还没有 Agent 用量");
    }

    fn breakdown(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &ModuleCtx,
        rows: Vec<UsageRow>,
        empty: &'static str,
    ) {
        let theme = ctx.theme;
        if let Some((kind, id)) = self.drill.clone() {
            self.drill_view(ui, ctx, &kind, &id, &rows);
            return;
        }
        if rows.is_empty() {
            empty_block(ui, Icon::Code, empty, "统计来自历史相册与调用日志。");
            return;
        }
        let total: i64 = rows.iter().map(|row| row.total_tokens).sum();
        let kind = if self.tab == 1 { "model" } else { "agent" };
        let mut drill_request = None;
        for row in rows.iter().take(40) {
            let share = if total > 0 {
                row.total_tokens as f32 / total as f32
            } else {
                0.0
            };
            let response = egui::Frame::new()
                .fill(theme.palette.bg_base)
                .stroke(egui::Stroke::new(1.0, theme.palette.border_subtle))
                .corner_radius(egui::CornerRadius::same(theme.radius.card))
                .inner_margin(egui::Margin::symmetric(14, 12))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        avatar_tile(ui, theme, row.ref_id.as_str());
                        ui.add_space(12.0);
                        // Painted, so the row itself is the only widget and
                        // the id is not announced twice.
                        let text_width = (ui.available_width() - 130.0).max(60.0);
                        let (text_rect, _) = ui.allocate_exact_size(
                            egui::Vec2::new(text_width, 34.0),
                            egui::Sense::hover(),
                        );
                        let painter = ui.painter();
                        let title = super::ellipsized(
                            ui,
                            row.ref_id.as_str(),
                            theme.font_id(TextRole::Nav),
                            theme.palette.label_primary,
                            text_width,
                        );
                        painter.galley(text_rect.min, title, theme.palette.label_primary);
                        let meta = super::ellipsized(
                            ui,
                            format!(
                                "{} {} · {} {} · {} {}",
                                format_count(row.call_count),
                                crate::i18n::tr("次"),
                                crate::i18n::tr("输入"),
                                format_compact(row.prompt_tokens),
                                crate::i18n::tr("输出"),
                                format_compact(row.completion_tokens)
                            )
                            .as_str(),
                            theme.font_id(TextRole::Caption),
                            theme.palette.label_quaternary,
                            text_width,
                        );
                        painter.galley(
                            egui::Pos2::new(text_rect.left(), text_rect.top() + 19.0),
                            meta,
                            theme.palette.label_quaternary,
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            Badge::new(format!("{:.0}%", share * 100.0))
                                .bordered(false)
                                .show(ui);
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(format_compact(row.total_tokens))
                                    .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Nav))
                                    .strong()
                                    .color(theme.palette.label_primary),
                            );
                        });
                    });
                    ui.add_space(10.0);
                    let (rect, _) = ui.allocate_exact_size(
                        egui::Vec2::new(ui.available_width(), 4.0),
                        egui::Sense::hover(),
                    );
                    ui.painter().rect_filled(
                        rect,
                        egui::CornerRadius::same(2),
                        theme.palette.fill_muted,
                    );
                    let mut filled = rect;
                    filled.set_width((rect.width() * share.clamp(0.0, 1.0)).max(2.0));
                    ui.painter().rect_filled(
                        filled,
                        egui::CornerRadius::same(2),
                        theme.palette.accent,
                    );
                })
                .response
                .interact(egui::Sense::click());
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, true, row.ref_id.clone())
            });
            if response.clicked() {
                drill_request = Some((kind.to_owned(), row.ref_id.clone()));
            }
            ui.add_space(8.0);
        }
        if let Some((kind, id)) = drill_request {
            self.drill = Some((kind, id));
            self.drill_series.reset();
        }
    }

    fn drill_view(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &ModuleCtx,
        kind: &str,
        id: &str,
        rows: &[UsageRow],
    ) {
        let theme = ctx.theme;
        let mut back = false;
        ui.horizontal(|ui| {
            if IconButton::new(Icon::ChevronLeft, t!("返回用量列表"))
                .size(ControlSize::Small)
                .show(ui)
                .clicked()
            {
                back = true;
            }
            avatar_tile(ui, theme, id);
            ui.add_space(8.0);
            ui.add(
                egui::Label::new(
                    RichText::new(id)
                        .font(theme.font_id(TextRole::Title))
                        .color(theme.palette.label_primary),
                )
                .truncate(),
            );
        });
        if back {
            self.drill = None;
            return;
        }
        ui.add_space(12.0);
        let query = if kind == "model" {
            format!("/usage/series?grain=day&model={}", id)
        } else {
            format!("/usage/series?grain=day&agent_id={}", id)
        };
        ctx.load(&mut self.drill_series, move |api| api.get_json(&query));
        let points = self
            .drill_series
            .value()
            .map(|series| series.points.clone())
            .unwrap_or_default();
        section(ui, theme, crate::i18n::tr("按天用量"), "", |ui| {
            if points.is_empty() {
                if self.drill_series.loading() {
                    loading_block(ui);
                } else {
                    empty_block(
                        ui,
                        Icon::Code,
                        "没有该维度的按天数据",
                        "换个时间范围或维度。",
                    );
                }
            } else {
                let chart_points: Vec<ChartPoint> = points
                    .iter()
                    .map(|point| {
                        ChartPoint::new(
                            point
                                .period_start
                                .get(5..10)
                                .unwrap_or("")
                                .replace('-', "/"),
                            point.total_tokens as f64,
                        )
                    })
                    .collect();
                BarChart::new("native-usage-drill", &chart_points)
                    .name("Tokens")
                    .height(140.0)
                    .show(ui);
            }
        });
        ui.add_space(12.0);
        let sessions: Vec<&UsageRow> = rows
            .iter()
            .filter(|row| {
                if kind == "model" {
                    row.model == id || row.ref_id == id
                } else {
                    row.agent_id == id || row.ref_id == id
                }
            })
            .collect();
        section(
            ui,
            theme,
            crate::i18n::tr("按会话"),
            crate::i18n::tr("点击会话可跳转到对应的对话。"),
            |ui| {
                if sessions.is_empty() {
                    ui.label(
                        RichText::new("—")
                            .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                            .color(theme.palette.label_quaternary),
                    );
                    return;
                }
                let mut open_session = None;
                for row in sessions.iter().take(30) {
                    let response = egui::Frame::new()
                        .fill(theme.palette.surface_inset)
                        .corner_radius(egui::CornerRadius::same(theme.radius.button))
                        .inner_margin(egui::Margin::symmetric(10, 7))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(row.session_id.as_str())
                                            .font(
                                                danmo_ui::theme(ui.ctx())
                                                    .font_id(TextRole::Caption),
                                            )
                                            .color(theme.palette.label_secondary),
                                    )
                                    .truncate(),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        Badge::new(format_compact(row.total_tokens))
                                            .bordered(false)
                                            .show(ui);
                                    },
                                );
                            });
                        })
                        .response
                        .interact(egui::Sense::click());
                    if response.clicked() && !row.session_id.is_empty() {
                        open_session = Some(row.session_id.clone());
                    }
                    ui.add_space(4.0);
                }
                if let Some(session) = open_session {
                    self.session_request = Some(session);
                }
            },
        );
    }

    fn seed_demo(&mut self) {
        if self.summary.value().is_some() {
            return;
        }
        self.summary.set(UsageSummary {
            prompt_tokens: 18_240_000,
            completion_tokens: 640_000,
            total_tokens: 18_880_000,
            cache_read_tokens: 12_100_000,
            call_count: 412,
            max_prompt_tokens: 96_000,
            turn_count: 88,
            avg_turn_tokens: 214_545,
        });
        self.series.set(UsageSeries {
            points: (0..14)
                .map(|index| {
                    let total = 480_000 + (index as i64 % 5) * 260_000;
                    let day = 25 + index;
                    let (month, day) = if day > 30 { (12, day - 30) } else { (11, day) };
                    super::dto::UsagePoint {
                        period_start: format!("2026-{month:02}-{day:02}T00:00:00Z"),
                        prompt_tokens: total,
                        completion_tokens: total / 12,
                        total_tokens: total + total / 12,
                        call_count: 12 + index as i64,
                    }
                })
                .collect(),
        });
        self.models.set(UsageModels {
            models: vec![
                usage_row("claude-sonnet-4.6", 9_400_000, 22),
                usage_row("deepseek/deepseek-flash", 5_200_000, 8),
                usage_row("gpt-5.2", 3_100_000, 4),
            ],
        });
        self.agents.set(UsageAgents {
            agents: vec![
                usage_row("team", 12_400_000, 30),
                usage_row("reviewer", 3_200_000, 9),
                usage_row("explorer", 1_800_000, 5),
            ],
        });
    }
}

fn usage_row(id: &str, total: i64, calls: i64) -> UsageRow {
    UsageRow {
        ref_id: id.to_owned(),
        session_id: String::new(),
        model: id.to_owned(),
        agent_id: id.to_owned(),
        prompt_tokens: total,
        completion_tokens: total / 10,
        total_tokens: total + total / 10,
        cache_read_tokens: total / 2,
        call_count: calls,
        max_prompt_tokens: total / 40,
        updated_at: "2026-12-08T12:00:00Z".to_owned(),
    }
}

fn percent(part: i64, whole: i64) -> String {
    if whole <= 0 {
        "—".to_owned()
    } else {
        format!("{:.0}%", part as f64 / whole as f64 * 100.0)
    }
}

fn short_date(value: &str) -> String {
    value
        .get(5..10)
        .map(|slice| slice.replace('-', "/"))
        .unwrap_or_default()
}
