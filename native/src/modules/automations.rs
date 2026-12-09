//! Automations module: scheduled and event driven tasks (`/automations`).

use crate::t;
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
    editor: Option<AutomationForm>,
    delete_confirm: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct AutomationForm {
    pub id: Option<String>,
    pub name: String,
    pub description: String,
    pub trigger: String,
    pub schedule: String,
    pub event_type: String,
    pub webhook_path: String,
    pub agent_id: String,
    pub prompt: String,
    pub enabled: bool,
}

impl AutomationForm {
    fn from(a: &Automation) -> Self {
        Self {
            id: Some(a.id.clone()),
            name: a.name.clone(),
            description: a.description.clone(),
            trigger: if a.trigger.is_empty() {
                "schedule".to_owned()
            } else {
                a.trigger.clone()
            },
            schedule: a.schedule.clone(),
            event_type: a.event_type.clone(),
            webhook_path: a.webhook_path.clone(),
            agent_id: a.agent_id.clone(),
            prompt: a.prompt.clone(),
            enabled: a.enabled,
        }
    }

    fn body(&self) -> serde_json::Value {
        serde_json::json!({
            "name": self.name,
            "description": self.description,
            "enabled": self.enabled,
            "trigger": self.trigger,
            "schedule": self.schedule,
            "eventType": self.event_type,
            "webhookPath": self.webhook_path,
            "agentId": self.agent_id,
            "prompt": self.prompt,
        })
    }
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
        if Button::new(t!("新建自动化"))
            .icon(Icon::Plus)
            .size(ControlSize::Small)
            .show(ui)
            .clicked()
        {
            self.editor = Some(AutomationForm {
                trigger: "schedule".to_owned(),
                enabled: true,
                ..Default::default()
            });
        }
        ui.add_space(8.0);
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
                                            if Button::new(t!("立即运行"))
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
                                            if Button::new(t!("编辑"))
                                                .size(ControlSize::Small)
                                                .show(ui)
                                                .clicked()
                                            {
                                                self.editor =
                                                    Some(AutomationForm::from(automation));
                                            }
                                            if IconButton::new(Icon::Trash, "删除自动化")
                                                .size(ControlSize::Small)
                                                .show(ui)
                                                .clicked()
                                            {
                                                self.delete_confirm = Some(automation.id.clone());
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
                if let Some(id) = self.delete_confirm.clone() {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("删除该自动化？")
                                .size(11.0)
                                .color(ctx.theme.palette.label_secondary),
                        );
                        if Button::new(t!("取消"))
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                        {
                            self.delete_confirm = None;
                        }
                        if Button::danger(t!("删除"))
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                        {
                            self.delete_confirm = None;
                            if ctx.network {
                                let _ = ctx.api.delete_automation(&id);
                                self.automations.reset();
                            } else if let Some(items) = self.automations.value().cloned() {
                                let kept: Vec<Automation> =
                                    items.into_iter().filter(|a| a.id != id).collect();
                                self.automations.set(kept);
                            }
                        }
                    });
                }
            });
        self.editor_dialog(ui, ctx);
    }

    fn editor_dialog(&mut self, ui: &mut egui::Ui, ctx: &ModuleCtx) {
        let Some(form) = self.editor.as_mut() else {
            return;
        };
        let egui_ctx = ui.ctx().clone();
        let mut open = true;
        let mut save = false;
        let mut cancel = false;
        danmo_ui::widgets::Dialog::new("native-automation-editor", "自动化")
            .width(520.0)
            .show(&egui_ctx, &mut open, |ui| {
                TextInput::new(&mut form.name).label(t!("名称")).show(ui);
                ui.add_space(6.0);
                TextInput::new(&mut form.description)
                    .label(t!("描述"))
                    .show(ui);
                ui.add_space(6.0);
                let triggers = [
                    ("schedule".to_owned(), "定时"),
                    ("event".to_owned(), "事件"),
                    ("webhook".to_owned(), "Webhook"),
                ];
                Select::new("native-automation-trigger", &mut form.trigger, &triggers)
                    .width(160.0)
                    .show(ui);
                ui.add_space(6.0);
                if form.trigger == "schedule" {
                    TextInput::new(&mut form.schedule)
                        .label("Cron")
                        .hint("0 9 * * *")
                        .show(ui);
                } else if form.trigger == "event" {
                    TextInput::new(&mut form.event_type)
                        .label("事件类型")
                        .show(ui);
                } else {
                    TextInput::new(&mut form.webhook_path)
                        .label("Webhook 路径")
                        .show(ui);
                }
                ui.add_space(6.0);
                TextInput::new(&mut form.agent_id)
                    .label("Agent ID")
                    .hint("team")
                    .show(ui);
                ui.add_space(6.0);
                TextInput::new(&mut form.prompt)
                    .label("Prompt")
                    .multiline(4)
                    .show(ui);
                ui.add_space(6.0);
                let mut enabled = form.enabled;
                if Switch::new(&mut enabled, "启用").show(ui).changed() {
                    form.enabled = enabled;
                }
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if Button::new(t!("取消")).show(ui).clicked() {
                        cancel = true;
                    }
                    if Button::primary(t!("保存"))
                        .enabled(!form.name.trim().is_empty() && !form.prompt.trim().is_empty())
                        .show(ui)
                        .clicked()
                    {
                        save = true;
                    }
                });
            });
        if cancel || !open {
            self.editor = None;
        } else if save {
            let form = self.editor.take().unwrap();
            if ctx.network {
                let _ = ctx.api.save_automation(form.id.as_deref(), form.body());
                self.automations.reset();
            } else if let Some(items) = self.automations.value().cloned() {
                let mut kept = items;
                match &form.id {
                    Some(id) => {
                        if let Some(item) = kept.iter_mut().find(|a| &a.id == id) {
                            item.name = form.name.clone();
                            item.description = form.description.clone();
                            item.trigger = form.trigger.clone();
                            item.schedule = form.schedule.clone();
                            item.prompt = form.prompt.clone();
                            item.enabled = form.enabled;
                        }
                    }
                    None => kept.push(Automation {
                        id: format!("auto-demo-{}", kept.len() + 1),
                        name: form.name.clone(),
                        description: form.description.clone(),
                        trigger: form.trigger.clone(),
                        schedule: form.schedule.clone(),
                        prompt: form.prompt.clone(),
                        enabled: form.enabled,
                        ..Default::default()
                    }),
                }
                self.automations.set(kept);
            }
        }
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
