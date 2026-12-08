//! Automations module: scheduled and event driven tasks (`/automations`).

use std::collections::HashSet;

use danmo_ui::egui::{self, RichText, ScrollArea};
use danmo_ui::prelude::*;
use danmo_ui::widgets::Spinner;

use super::dto::Automation;
use super::{empty_block, error_block, loading_block, page_header, ModuleCtx, Remote};

#[derive(Default)]
pub struct AutomationsModule {
    automations: Remote<Vec<Automation>>,
    busy: HashSet<String>,
}

impl AutomationsModule {
    pub fn ui(&mut self, ui: &mut egui::Ui, ctx: &ModuleCtx) {
        let refresh = page_header(
            ui,
            ctx.theme,
            "自动化",
            "自动化来自 GET /automations；可启停与立即运行。",
        );
        if refresh {
            self.automations.reset();
        }
        if !ctx.network {
            self.seed_demo();
        }
        ctx.load(&mut self.automations, |api| api.get_json("/automations"));

        ScrollArea::vertical()
            .id_salt("native-automations-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if let Some(error) = self.automations.error().cloned() {
                    error_block(ui, error.as_str());
                    return;
                }
                let Some(automations) = self.automations.value().cloned() else {
                    if self.automations.loading() {
                        loading_block(ui);
                    }
                    return;
                };
                if automations.is_empty() {
                    empty_block(
                        ui,
                        Icon::Play,
                        "还没有自动化",
                        "在 Web 自动化页创建定时任务后会出现在这里。",
                    );
                    return;
                }
                let mut action: Option<(String, bool)> = None;
                for automation in &automations {
                    let theme = ctx.theme;
                    let busy = self.busy.contains(&automation.id);
                    egui::Frame::new()
                        .fill(theme.palette.surface_inset)
                        .corner_radius(egui::CornerRadius::same(theme.radius.card))
                        .inner_margin(egui::Margin::symmetric(12, 10))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(automation.name.as_str())
                                        .size(13.0)
                                        .strong()
                                        .color(theme.palette.label_primary),
                                );
                                Badge::new(if automation.enabled {
                                    "已启用"
                                } else {
                                    "已停用"
                                })
                                .tone(if automation.enabled {
                                    Tone::Success
                                } else {
                                    Tone::Neutral
                                })
                                .bordered(false)
                                .show(ui);
                                if !automation.trigger.is_empty() {
                                    Badge::new(automation.trigger.as_str())
                                        .tone(Tone::Neutral)
                                        .bordered(false)
                                        .show(ui);
                                }
                                if !automation.schedule.is_empty() {
                                    Badge::new(automation.schedule.as_str())
                                        .bordered(false)
                                        .show(ui);
                                }
                                if !automation.last_status.is_empty() {
                                    Badge::new(automation.last_status.as_str())
                                        .bordered(false)
                                        .show(ui);
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if busy {
                                            Spinner::new().show(ui);
                                        } else {
                                            if Button::new("立即运行")
                                                .size(ControlSize::Small)
                                                .show(ui)
                                                .clicked()
                                            {
                                                action = Some((automation.id.clone(), false));
                                            }
                                            let label = if automation.enabled {
                                                "停用"
                                            } else {
                                                "启用"
                                            };
                                            if Button::new(label)
                                                .size(ControlSize::Small)
                                                .show(ui)
                                                .clicked()
                                            {
                                                action = Some((automation.id.clone(), true));
                                            }
                                        }
                                    },
                                );
                            });
                            if !automation.description.is_empty() {
                                ui.label(
                                    RichText::new(automation.description.as_str())
                                        .size(11.0)
                                        .color(theme.palette.label_tertiary),
                                );
                            }
                            ui.horizontal_wrapped(|ui| {
                                if !automation.agent_id.is_empty() {
                                    ui.label(
                                        RichText::new(format!("Agent {}", automation.agent_id))
                                            .size(10.0)
                                            .color(theme.palette.label_quaternary),
                                    );
                                }
                                if !automation.next_run_at.is_empty() {
                                    ui.label(
                                        RichText::new(format!(
                                            "下次 {}",
                                            short_timestamp(automation.next_run_at.as_str())
                                        ))
                                        .size(10.0)
                                        .color(theme.palette.label_quaternary),
                                    );
                                }
                                if !automation.last_run_at.is_empty() {
                                    ui.label(
                                        RichText::new(format!(
                                            "上次 {}",
                                            short_timestamp(automation.last_run_at.as_str())
                                        ))
                                        .size(10.0)
                                        .color(theme.palette.label_quaternary),
                                    );
                                }
                            });
                        });
                    ui.add_space(8.0);
                }
                if let Some((id, toggle)) = action {
                    self.busy.insert(id.clone());
                    let path = if toggle {
                        format!("/automations/{id}/toggle")
                    } else {
                        format!("/automations/{id}/run")
                    };
                    let _ = ctx.post(path);
                    self.busy.remove(&id);
                    self.automations.reset();
                }
            });
    }

    fn seed_demo(&mut self) {
        if self.automations.value().is_some() {
            return;
        }
        self.automations.set(vec![Automation {
            id: "auto-demo".to_owned(),
            name: "每日发布清单".to_owned(),
            description: "每天早 9 点汇总仓库变更并发到会话。".to_owned(),
            enabled: true,
            trigger: "schedule".to_owned(),
            schedule: "0 9 * * *".to_owned(),
            agent_id: "team".to_owned(),
            last_status: "completed".to_owned(),
            last_run_at: "2026-12-08T01:00:00Z".to_owned(),
            next_run_at: "2026-12-09T01:00:00Z".to_owned(),
            ..Default::default()
        }]);
    }
}

fn short_timestamp(value: &str) -> String {
    value
        .get(5..16)
        .map(|slice| slice.replace('T', " "))
        .unwrap_or_else(|| value.to_owned())
}
