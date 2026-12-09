//! Automations: master-detail list + editor, mirroring the Web view.

use danmo_ui::egui::{self, Margin, RichText, ScrollArea};
use danmo_ui::prelude::*;

use super::dto::Automation;
use super::{avatar, bottom_bar, field_label, split_page, truncate, ModuleCtx, Remote};

#[derive(Default)]
pub struct AutomationsModule {
    automations: Remote<Vec<Automation>>,
    selected: Option<String>,
    form: Option<Automation>,
    filter: usize,
}

impl AutomationsModule {
    pub fn ui(&mut self, ui: &mut egui::Ui, ctx: &ModuleCtx) {
        if !ctx.network {
            self.seed_demo();
        }
        ctx.load(&mut self.automations, |api| api.get_json("/automations"));
        let all = self.automations.value().cloned().unwrap_or_default();
        let items: Vec<Automation> = all
            .iter()
            .filter(|a| match self.filter {
                0 => a.enabled,
                1 => !a.enabled,
                _ => true,
            })
            .cloned()
            .collect();
        if self.form.is_none() {
            if let Some(first) = items.first() {
                self.selected = Some(first.id.clone());
                self.form = Some(first.clone());
            }
        }
        let selected_id = self.selected.clone();
        let mut select: Option<String> = None;
        let mut new_request = false;
        let mut filter = self.filter;
        split_page(
            ui,
            "native-automations-split",
            |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(crate::i18n::tr("自动化"))
                            .size(14.0)
                            .strong()
                            .color(ctx.theme.palette.label_primary),
                    );
                    Badge::new(all.len().to_string()).bordered(false).show(ui);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if IconButton::new(Icon::Plus, "新建自动化")
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                        {
                            new_request = true;
                        }
                    });
                });
                ui.add_space(8.0);
                let tabs = [(0usize, "进行中"), (1, "已暂停"), (2, "全部")];
                Segmented::new("native-automation-filter", &mut filter, &tabs)
                    .full_width(true)
                    .show(ui);
                ui.add_space(8.0);
                ScrollArea::vertical()
                    .id_salt("native-automations-list")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if items.is_empty() {
                            ui.label(
                                RichText::new(crate::i18n::tr("暂无自动化"))
                                    .size(12.0)
                                    .color(ctx.theme.palette.label_tertiary),
                            );
                        }
                        for item in &items {
                            let active = selected_id.as_deref() == Some(item.id.as_str());
                            let response = egui::Frame::new()
                                .fill(if active {
                                    ctx.theme.palette.accent_surface
                                } else {
                                    egui::Color32::TRANSPARENT
                                })
                                .corner_radius(egui::CornerRadius::same(8))
                                .inner_margin(Margin::symmetric(6, 5))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        avatar(ui, ctx.theme, &item.name);
                                        ui.vertical(|ui| {
                                            ui.label(
                                                RichText::new(item.name.as_str())
                                                    .size(12.0)
                                                    .color(ctx.theme.palette.label_primary),
                                            );
                                            ui.label(
                                                RichText::new(truncate(
                                                    if item.schedule.is_empty() {
                                                        &item.trigger
                                                    } else {
                                                        &item.schedule
                                                    },
                                                    24,
                                                ))
                                                .size(10.0)
                                                .color(ctx.theme.palette.label_quaternary),
                                            );
                                        });
                                    });
                                })
                                .response
                                .interact(egui::Sense::click());
                            let row_label = item.name.clone();
                            response.widget_info(|| {
                                egui::WidgetInfo::labeled(
                                    egui::Role::Button,
                                    true,
                                    row_label.clone(),
                                )
                            });
                            if response.clicked() {
                                select = Some(item.id.clone());
                            }
                            ui.add_space(2.0);
                        }
                    });
            },
            |ui| self.detail(ui, ctx),
        );
        self.filter = filter;
        if new_request {
            self.selected = None;
            self.form = Some(Automation {
                trigger: "schedule".to_owned(),
                enabled: true,
                ..Default::default()
            });
        }
        if let Some(id) = select {
            self.selected = Some(id.clone());
            self.form = all.iter().find(|a| a.id == id).cloned();
        }
    }

    fn detail(&mut self, ui: &mut egui::Ui, ctx: &ModuleCtx) {
        let theme = ctx.theme;
        let Some(mut form) = self.form.clone() else {
            ui.add_space(80.0);
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new(crate::i18n::tr("选择或新建自动化"))
                        .size(13.0)
                        .color(theme.palette.label_tertiary),
                );
            });
            return;
        };
        let mut save = false;
        let mut delete = false;
        let mut run = false;
        ui.add_space(12.0);
        ui.horizontal_top(|ui| {
            ui.add_space(16.0);
            ui.vertical(|ui| {
                ui.set_max_width(ui.available_width() - 32.0);
                ui.label(
                    RichText::new(if form.name.is_empty() {
                        "新建自动化"
                    } else {
                        form.name.as_str()
                    })
                    .size(18.0)
                    .strong()
                    .color(theme.palette.label_primary),
                );
                ui.add_space(12.0);
                ScrollArea::vertical()
                    .id_salt("native-automation-detail")
                    .auto_shrink([false, false])
                    .max_height(ui.available_height() - 60.0)
                    .show(ui, |ui| {
                        field_label(ui, theme, crate::i18n::tr("名称"));
                        TextInput::new(&mut form.name)
                            .accessible_name("名称")
                            .show(ui);
                        ui.add_space(10.0);
                        field_label(ui, theme, crate::i18n::tr("描述"));
                        TextInput::new(&mut form.description)
                            .accessible_name("描述")
                            .multiline(2)
                            .show(ui);
                        ui.add_space(10.0);
                        ui.columns(2, |cols| {
                            field_label(&mut cols[0], theme, "触发方式");
                            let triggers = [
                                ("schedule".to_owned(), "定时"),
                                ("event".to_owned(), "事件"),
                                ("webhook".to_owned(), "Webhook"),
                            ];
                            Select::new("native-automation-trigger", &mut form.trigger, &triggers)
                                .width(200.0)
                                .show(&mut cols[0]);
                            field_label(&mut cols[1], theme, "Agent ID");
                            TextInput::new(&mut form.agent_id)
                                .accessible_name("Agent ID")
                                .show(&mut cols[1]);
                        });
                        ui.add_space(10.0);
                        match form.trigger.as_str() {
                            "schedule" => {
                                field_label(ui, theme, "Cron");
                                TextInput::new(&mut form.schedule)
                                    .accessible_name("Cron")
                                    .hint("0 9 * * *")
                                    .show(ui);
                            }
                            "event" => {
                                field_label(ui, theme, "事件类型");
                                TextInput::new(&mut form.event_type)
                                    .accessible_name("事件类型")
                                    .show(ui);
                            }
                            _ => {
                                field_label(ui, theme, "Webhook 路径");
                                TextInput::new(&mut form.webhook_path)
                                    .accessible_name("Webhook 路径")
                                    .show(ui);
                            }
                        }
                        ui.add_space(10.0);
                        field_label(ui, theme, "Prompt");
                        TextInput::new(&mut form.prompt)
                            .accessible_name("Prompt")
                            .multiline(6)
                            .show(ui);
                        ui.add_space(10.0);
                        let mut enabled = form.enabled;
                        if Switch::new(&mut enabled, "启用").show(ui).changed() {
                            form.enabled = enabled;
                        }
                    });
                bottom_bar(ui, theme, "⌘S 保存", |ui| {
                    if Button::primary(crate::i18n::tr("保存")).show(ui).clicked() {
                        save = true;
                    }
                    if Button::danger(crate::i18n::tr("删除")).show(ui).clicked() {
                        delete = true;
                    }
                    if Button::new("立即运行").show(ui).clicked() {
                        run = true;
                    }
                });
            });
        });
        let id = form.id.clone();
        self.form = Some(form.clone());
        if save {
            let body = serde_json::json!({
                "name": form.name,
                "description": form.description,
                "enabled": form.enabled,
                "trigger": form.trigger,
                "schedule": form.schedule,
                "eventType": form.event_type,
                "webhookPath": form.webhook_path,
                "agentId": form.agent_id,
                "prompt": form.prompt,
            });
            if ctx.network {
                let _ = ctx
                    .api
                    .save_automation(if id.is_empty() { None } else { Some(&id) }, body);
                self.automations.reset();
            } else if let Some(items) = self.automations.value().cloned() {
                let mut kept = items;
                if let Some(item) = kept.iter_mut().find(|a| a.id == id) {
                    *item = form.clone();
                } else {
                    let mut created = form.clone();
                    created.id = format!("auto-demo-{}", kept.len() + 1);
                    self.selected = Some(created.id.clone());
                    self.form = Some(created.clone());
                    kept.push(created);
                }
                self.automations.set(kept);
            }
            if self.selected.is_none() {
                self.selected = Some(id.clone());
            }
        }
        if run && !id.is_empty() && ctx.network {
            let _ = ctx.post(format!("/automations/{id}/run"));
        }
        if delete && !id.is_empty() {
            if ctx.network {
                let _ = ctx.api.delete_automation(&id);
                self.automations.reset();
            } else if let Some(items) = self.automations.value().cloned() {
                let kept: Vec<Automation> = items.into_iter().filter(|a| a.id != id).collect();
                self.automations.set(kept);
            }
            self.form = None;
            self.selected = None;
        }
    }

    fn seed_demo(&mut self) {
        if self.automations.value().is_some() {
            return;
        }
        self.automations.set(vec![Automation {
            id: "auto-demo".to_owned(),
            name: "每日发布清单".to_owned(),
            description: "每天早 9 点汇总仓库变更".to_owned(),
            enabled: true,
            trigger: "schedule".to_owned(),
            schedule: "0 9 * * *".to_owned(),
            agent_id: "team".to_owned(),
            prompt: "汇总昨日变更并给出发布清单".to_owned(),
            ..Default::default()
        }]);
    }
}
