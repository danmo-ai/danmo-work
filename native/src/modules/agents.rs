//! Workers module: the agent catalog (`/agents`).

use std::collections::HashSet;

use danmo_ui::egui::{self, RichText, ScrollArea};
use danmo_ui::prelude::*;
use danmo_ui::widgets::Spinner;

use super::{empty_block, error_block, loading_block, page_header, ModuleCtx, Remote};
use crate::api::AgentDto;

#[derive(Default)]
pub struct AgentsModule {
    agents: Remote<Vec<AgentDto>>,
    busy: HashSet<String>,
    resetting: HashSet<String>,
}

impl AgentsModule {
    pub fn ui(&mut self, ui: &mut egui::Ui, ctx: &ModuleCtx) {
        let refresh = page_header(
            ui,
            ctx.theme,
            "Workers",
            "Agent 与专家团队来自 GET /agents；主 Agent 可创建会话，专家由主 Agent 委派。",
        );
        if refresh {
            self.agents.reset();
        }
        if !ctx.network {
            self.seed_demo();
        }
        ctx.load(&mut self.agents, |api| api.agents());

        ScrollArea::vertical()
            .id_salt("native-workers-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if let Some(error) = self.agents.error().cloned() {
                    error_block(ui, error.as_str());
                    return;
                }
                let Some(agents) = self.agents.value().cloned() else {
                    if self.agents.loading() {
                        loading_block(ui);
                    }
                    return;
                };
                if agents.is_empty() {
                    empty_block(ui, Icon::Sparkles, "还没有 Agent", "启动后端后刷新。");
                    return;
                }
                let primaries: Vec<_> = agents
                    .iter()
                    .filter(|agent| agent.mode != "subagent")
                    .collect();
                let experts: Vec<_> = agents
                    .iter()
                    .filter(|agent| agent.mode == "subagent")
                    .collect();
                if !primaries.is_empty() {
                    section_label(ui, ctx.theme, "主 Agent", primaries.len());
                    for agent in primaries {
                        self.agent_row(ui, ctx, agent);
                    }
                    ui.add_space(10.0);
                }
                if !experts.is_empty() {
                    section_label(ui, ctx.theme, "专家（子 Agent）", experts.len());
                    for agent in experts {
                        self.agent_row(ui, ctx, agent);
                    }
                }
            });
    }

    fn agent_row(&mut self, ui: &mut egui::Ui, ctx: &ModuleCtx, agent: &AgentDto) {
        let theme = ctx.theme;
        let name = if agent.name.is_empty() {
            agent.id.as_str()
        } else {
            agent.name.as_str()
        };
        egui::Frame::new()
            .fill(theme.palette.surface_inset)
            .corner_radius(egui::CornerRadius::same(theme.radius.card))
            .inner_margin(egui::Margin::symmetric(12, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(name)
                            .size(13.0)
                            .color(theme.palette.label_primary),
                    );
                    Badge::new(agent.id.as_str()).bordered(false).show(ui);
                    if !agent.mode.is_empty() {
                        Badge::new(agent.mode.as_str())
                            .tone(if agent.mode == "subagent" {
                                Tone::Neutral
                            } else {
                                Tone::Accent
                            })
                            .bordered(false)
                            .show(ui);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if self.busy.contains(&agent.id) {
                            Spinner::new().show(ui);
                        } else if agent.builtin
                            && Button::new("重置")
                                .size(ControlSize::Small)
                                .show(ui)
                                .clicked()
                        {
                            self.resetting.insert(agent.id.clone());
                        }
                    });
                });
                if !agent.description.is_empty() {
                    ui.label(
                        RichText::new(agent.description.as_str())
                            .size(11.0)
                            .color(theme.palette.label_tertiary),
                    );
                }
                if self.resetting.contains(&agent.id) {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("重置会恢复内置提示词与工具配置，确定继续？")
                                .size(11.0)
                                .color(theme.palette.label_secondary),
                        );
                        if Button::new("取消")
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                        {
                            self.resetting.remove(&agent.id);
                        }
                        if Button::danger("重置")
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                        {
                            self.resetting.remove(&agent.id);
                            self.busy.insert(agent.id.clone());
                            let _ = ctx.post(format!("/agents/{}/reset", agent.id));
                            self.busy.remove(&agent.id);
                            self.agents.reset();
                        }
                    });
                }
            });
        ui.add_space(6.0);
    }

    fn seed_demo(&mut self) {
        if self.agents.value().is_some() {
            return;
        }
        self.agents.set(demo_agents());
    }
}

fn section_label(ui: &mut egui::Ui, theme: &danmo_ui::Theme, label: &str, count: usize) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(label)
                .size(12.0)
                .color(theme.palette.label_tertiary),
        );
        Badge::new(count.to_string()).bordered(false).show(ui);
    });
    ui.add_space(6.0);
}

pub fn demo_agents() -> Vec<AgentDto> {
    vec![
        AgentDto {
            id: "team".to_owned(),
            name: "Team Lead".to_owned(),
            description: "编排多专家，负责规划、实现与验收。".to_owned(),
            mode: "primary".to_owned(),
            builtin: true,
            source: "builtin".to_owned(),
        },
        AgentDto {
            id: "reviewer".to_owned(),
            name: "Reviewer".to_owned(),
            description: "代码审查与回归检查。".to_owned(),
            mode: "subagent".to_owned(),
            builtin: true,
            source: "builtin".to_owned(),
        },
        AgentDto {
            id: "explorer".to_owned(),
            name: "Explorer".to_owned(),
            description: "快速定位代码与事实。".to_owned(),
            mode: "subagent".to_owned(),
            builtin: true,
            source: "builtin".to_owned(),
        },
    ]
}
