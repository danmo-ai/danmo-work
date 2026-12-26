//! Automations: master-detail list + editor, mirroring the Web view.

use danmo_ui::egui::{self, RichText, ScrollArea};
use danmo_ui::prelude::*;

use super::dto::Automation;
use super::{
    bottom_bar, detail_empty, detail_header, field, format_timestamp, list_empty, list_header,
    list_row, page_shell_split, section, setting_row, setting_toggle, split_page, Module,
    ModuleCtx, Remote,
};

#[derive(Default)]
pub struct AutomationsModule {
    automations: Remote<Vec<Automation>>,
    selected: Option<String>,
    form: Option<Automation>,
    filter: usize,
    agents: Remote<Vec<crate::api::AgentDto>>,
    projects: Remote<Vec<crate::api::ProjectDto>>,
    models: Remote<Vec<crate::api::ModelDto>>,
    confirm_delete: bool,
}

impl AutomationsModule {
    pub fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut ModuleCtx) -> bool {
        if !ctx.network {
            self.seed_demo();
        }
        ctx.load(&mut self.automations, |api| api.get_json("/automations"));
        ctx.load(&mut self.agents, |api| api.agents());
        ctx.load(&mut self.projects, |api| api.projects());
        ctx.load(&mut self.models, |api| api.models());
        let all = self.automations.value().cloned().unwrap_or_default();
        let mut items: Vec<Automation> = all
            .iter()
            .filter(|a| match self.filter {
                0 => a.enabled,
                1 => !a.enabled,
                _ => true,
            })
            .cloned()
            .collect();
        items.sort_by_key(|item| item.name.to_lowercase());
        if self.form.is_none() {
            let preferred = self
                .selected
                .as_ref()
                .and_then(|id| items.iter().find(|item| &item.id == id))
                .or_else(|| items.first());
            if let Some(item) = preferred.cloned() {
                self.selected = Some(item.id.clone());
                self.form = Some(item);
            }
        }
        let selected_id = self.selected.clone();
        let mut select: Option<String> = None;
        let mut new_request = false;
        let mut refresh = false;
        let mut filter = self.filter;
        let back = std::cell::Cell::new(false);
        let theme = ctx.theme;
        page_shell_split(
            ui,
            theme,
            Module::Automations.icon(),
            crate::i18n::tr("自动化"),
            crate::i18n::tr("定时、事件或 Webhook 触发一次 Agent 任务。"),
            |ui| {
                if crate::widgets::page_action(crate::i18n::tr("刷新"))
                    .show(ui)
                    .clicked()
                {
                    refresh = true;
                }
                if crate::widgets::page_back(crate::i18n::tr("返回会话"))
                    .show(ui)
                    .clicked()
                {
                    back.set(true);
                }
            },
            |ui| {
                split_page(
                    ui,
                    "native-automations-split",
                    |ui| {
                        let tabs = [
                            (0usize, crate::i18n::tr("进行中")),
                            (1, crate::i18n::tr("已暂停")),
                            (2, crate::i18n::tr("全部")),
                        ];
                        Segmented::new("native-automation-filter", &mut filter, &tabs)
                            .full_width(true)
                            .show(ui);
                        ui.add_space(8.0);
                        new_request |= list_header(
                            ui,
                            theme,
                            crate::i18n::tr("自动化"),
                            items.len(),
                            Some(crate::i18n::tr("新建自动化")),
                        );
                        ScrollArea::vertical()
                            .id_salt("native-automations-list")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                if items.is_empty() {
                                    list_empty(ui, theme, crate::i18n::tr("暂无自动化"));
                                }
                                for item in &items {
                                    let active = selected_id.as_deref() == Some(item.id.as_str());
                                    let subtitle = automation_subtitle(item);
                                    let state = if item.enabled {
                                        (crate::i18n::tr("启用"), Tone::Success)
                                    } else {
                                        (crate::i18n::tr("停用"), Tone::Neutral)
                                    };
                                    if list_row(
                                        ui,
                                        theme,
                                        active,
                                        item.name.as_str(),
                                        item.name.as_str(),
                                        subtitle.as_str(),
                                        Some(state),
                                    )
                                    .clicked()
                                    {
                                        select = Some(item.id.clone());
                                    }
                                }
                            });
                    },
                    |ui| self.detail(ui, ctx),
                );
            },
        );
        self.filter = filter;
        if refresh {
            self.form = None;
            self.automations.reset();
        }
        if new_request {
            self.selected = None;
            self.form = Some(Automation {
                trigger: "manual".to_owned(),
                enabled: true,
                ..Default::default()
            });
        }
        if let Some(id) = select {
            self.selected = Some(id.clone());
            self.form = all.iter().find(|a| a.id == id).cloned();
        }
        back.get()
    }

    fn detail(&mut self, ui: &mut egui::Ui, ctx: &mut ModuleCtx) {
        let theme = ctx.theme;
        let Some(mut form) = self.form.clone() else {
            detail_empty(ui, theme, Icon::Play, crate::i18n::tr("选择或新建自动化"));
            return;
        };
        let mut save = false;
        let mut delete = false;
        let mut cancel = false;
        let can_delete = self.selected.as_deref() == Some(form.id.as_str()) && !form.id.is_empty();
        let mut run = false;
        let mut toggle = false;
        let title = if form.name.is_empty() {
            crate::i18n::tr("新建自动化").to_owned()
        } else {
            form.name.clone()
        };
        let avatar = title.clone();
        detail_header(
            ui,
            theme,
            avatar.as_str(),
            title.as_str(),
            |ui| {
                Badge::new(if form.enabled {
                    crate::i18n::tr("启用")
                } else {
                    crate::i18n::tr("停用")
                })
                .tone(if form.enabled {
                    Tone::Success
                } else {
                    Tone::Neutral
                })
                .bordered(false)
                .show(ui);
                ui.label(
                    RichText::new(trigger_label(form.trigger.as_str()))
                        .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                        .color(theme.palette.label_tertiary),
                );
                if !form.last_status.is_empty() {
                    ui.label(
                        RichText::new(form.last_status.as_str())
                            .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                            .color(theme.palette.label_secondary),
                    );
                }
            },
            |_| {},
        );
        ScrollArea::vertical()
            .id_salt("native-automation-detail")
            .auto_shrink([false, false])
            .max_height(ui.available_height() - 64.0)
            .show(ui, |ui| {
                section(ui, theme, crate::i18n::tr("基本信息"), "", |ui| {
                    setting_row(ui, theme, crate::i18n::tr("名称"), "", |ui| {
                        TextInput::new(&mut form.name)
                            .accessible_name(crate::i18n::tr("名称"))
                            .show(ui)
                    });
                    ui.add_space(12.0);
                    setting_row(ui, theme, crate::i18n::tr("描述"), "", |ui| {
                        TextInput::new(&mut form.description)
                            .accessible_name(crate::i18n::tr("描述"))
                            .show(ui)
                    });
                    ui.add_space(12.0);
                    setting_toggle(
                        ui,
                        theme,
                        crate::i18n::tr("启用"),
                        crate::i18n::tr("暂停后不会触发，直到重新启用。"),
                        &mut form.enabled,
                    );
                });
                ui.add_space(12.0);
                section(
                    ui,
                    theme,
                    crate::i18n::tr("触发"),
                    crate::i18n::tr("什么时候、以谁的身份运行。"),
                    |ui| {
                        setting_row(ui, theme, crate::i18n::tr("触发方式"), "", |ui| {
                            let triggers = [
                                ("schedule".to_owned(), crate::i18n::tr("定时任务")),
                                ("event".to_owned(), crate::i18n::tr("事件触发")),
                                ("webhook".to_owned(), "Webhook"),
                                ("manual".to_owned(), crate::i18n::tr("手动触发")),
                            ];
                            Select::new("native-automation-trigger", &mut form.trigger, &triggers)
                                .width(ui.available_width())
                                .show(ui)
                        });
                        ui.add_space(12.0);
                        setting_row(
                            ui,
                            theme,
                            crate::i18n::tr("执行专家"),
                            crate::i18n::tr("由哪个专家执行。"),
                            |ui| {
                                let agents = self.agents.value().cloned().unwrap_or_default();
                                let mut options: Vec<(String, String)> =
                                    vec![(String::new(), crate::i18n::tr("选择 Agent").to_owned())];
                                options.extend(
                                    agents
                                        .iter()
                                        .map(|agent| (agent.id.clone(), agent.name.clone())),
                                );
                                if !form.agent_id.is_empty()
                                    && !options.iter().any(|(id, _)| id == &form.agent_id)
                                {
                                    options.push((form.agent_id.clone(), form.agent_id.clone()));
                                }
                                let refs: Vec<(String, &str)> = options
                                    .iter()
                                    .map(|(id, name)| (id.clone(), name.as_str()))
                                    .collect();
                                Select::new("native-automation-agent", &mut form.agent_id, &refs)
                                    .width(ui.available_width())
                                    .show(ui)
                            },
                        );
                        ui.add_space(12.0);
                        setting_row(
                            ui,
                            theme,
                            crate::i18n::tr("项目"),
                            crate::i18n::tr("留空时使用当前项目。"),
                            |ui| {
                                let projects = self.projects.value().cloned().unwrap_or_default();
                                let mut options: Vec<(String, String)> =
                                    vec![(String::new(), crate::i18n::tr("当前项目").to_owned())];
                                options.extend(
                                    projects
                                        .iter()
                                        .map(|project| (project.id.clone(), project.name.clone())),
                                );
                                if !form.project_id.is_empty()
                                    && !options.iter().any(|(id, _)| id == &form.project_id)
                                {
                                    options
                                        .push((form.project_id.clone(), form.project_id.clone()));
                                }
                                let refs: Vec<(String, &str)> = options
                                    .iter()
                                    .map(|(id, name)| (id.clone(), name.as_str()))
                                    .collect();
                                Select::new(
                                    "native-automation-project",
                                    &mut form.project_id,
                                    &refs,
                                )
                                .width(ui.available_width())
                                .show(ui)
                            },
                        );
                        ui.add_space(12.0);
                        setting_row(
                            ui,
                            theme,
                            crate::i18n::tr("模型"),
                            crate::i18n::tr("留空时跟随专家的默认模型。"),
                            |ui| {
                                let models = self.models.value().cloned().unwrap_or_default();
                                let mut options: Vec<(String, String)> = vec![(
                                    String::new(),
                                    crate::i18n::tr("跟随默认模型").to_owned(),
                                )];
                                options.extend(models.iter().map(|model| {
                                    let label = if model.name.is_empty() {
                                        model.id.clone()
                                    } else {
                                        model.name.clone()
                                    };
                                    (model.id.clone(), label)
                                }));
                                if !form.model_id.is_empty()
                                    && !options.iter().any(|(id, _)| id == &form.model_id)
                                {
                                    options.push((form.model_id.clone(), form.model_id.clone()));
                                }
                                let refs: Vec<(String, &str)> = options
                                    .iter()
                                    .map(|(id, name)| (id.clone(), name.as_str()))
                                    .collect();
                                Select::new("native-automation-model", &mut form.model_id, &refs)
                                    .width(ui.available_width())
                                    .show(ui)
                            },
                        );
                        ui.add_space(12.0);
                        match form.trigger.as_str() {
                            "schedule" => {
                                setting_row(
                                    ui,
                                    theme,
                                    crate::i18n::tr("定时表达式"),
                                    crate::i18n::tr("五段式表达式，例如 0 9 * * *。"),
                                    |ui| {
                                        TextInput::new(&mut form.schedule)
                                            .accessible_name(crate::i18n::tr("定时表达式"))
                                            .placeholder("0 9 * * *")
                                            .mono(true)
                                            .show(ui)
                                    },
                                );
                            }
                            "event" => {
                                setting_row(ui, theme, crate::i18n::tr("事件类型"), "", |ui| {
                                    TextInput::new(&mut form.event_type)
                                        .accessible_name(crate::i18n::tr("事件类型"))
                                        .show(ui)
                                });
                            }
                            "webhook" => {
                                setting_row(
                                    ui,
                                    theme,
                                    crate::i18n::tr("Webhook 路径"),
                                    "",
                                    |ui| {
                                        TextInput::new(&mut form.webhook_path)
                                            .accessible_name(crate::i18n::tr("Webhook 路径"))
                                            .show(ui)
                                    },
                                );
                            }
                            _ => {}
                        }
                        if form.trigger == "manual" {
                            ui.label(
                                RichText::new(crate::i18n::tr(
                                    "手动触发：在列表里点「立即运行」执行。",
                                ))
                                .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                                .color(theme.palette.label_tertiary),
                            );
                        }
                    },
                );
                ui.add_space(12.0);
                section(
                    ui,
                    theme,
                    crate::i18n::tr("提示词"),
                    crate::i18n::tr("触发时发给 Agent 的指令。"),
                    |ui| {
                        field(ui, theme, "", "", |ui| {
                            TextInput::new(&mut form.prompt)
                                .accessible_name(crate::i18n::tr("提示词"))
                                .multiline(6)
                                .show(ui);
                        });
                    },
                );
                if !form.id.is_empty() {
                    ui.add_space(12.0);
                    section(ui, theme, crate::i18n::tr("运行记录"), "", |ui| {
                        super::info_row(
                            ui,
                            theme,
                            crate::i18n::tr("上次运行"),
                            &dash_time(form.last_run_at.as_str()),
                        );
                        ui.add_space(8.0);
                        super::info_row(
                            ui,
                            theme,
                            crate::i18n::tr("下次运行"),
                            &dash_time(form.next_run_at.as_str()),
                        );
                        ui.add_space(8.0);
                        super::info_row(
                            ui,
                            theme,
                            crate::i18n::tr("最近状态"),
                            if form.last_status.is_empty() {
                                "-"
                            } else {
                                form.last_status.as_str()
                            },
                        );
                    });
                }
            });
        bottom_bar(
            ui,
            theme,
            Some(Keybinding::key(egui::Key::S).command()),
            |ui| {
                if Button::primary(crate::i18n::tr("保存")).show(ui).clicked() {
                    save = true;
                }
                if !form.id.is_empty()
                    && Button::new(if form.enabled {
                        crate::i18n::tr("停用")
                    } else {
                        crate::i18n::tr("启用")
                    })
                    .show(ui)
                    .clicked()
                {
                    toggle = true;
                }
                if !form.id.is_empty()
                    && Button::new(crate::i18n::tr("立即运行"))
                        .icon(Icon::Play)
                        .show(ui)
                        .clicked()
                {
                    run = true;
                }
                if self.selected.is_none()
                    && Button::new(crate::i18n::tr("取消")).show(ui).clicked()
                {
                    cancel = true;
                }
                if can_delete
                    && Button::danger(crate::i18n::tr("删除自动化"))
                        .icon(Icon::Trash)
                        .show(ui)
                        .clicked()
                {
                    delete = true;
                }
            },
        );
        if cancel {
            self.selected = None;
            self.form = None;
            return;
        }
        let id = form.id.clone();
        self.form = Some(form.clone());
        if save {
            self.save_current(ctx);
        }
        if run && !id.is_empty() {
            if ctx.network {
                match ctx.api.run_automation(&id) {
                    Ok(updated) => {
                        self.apply_updated(updated);
                        ctx.toasts.success(ctx.ctx, crate::i18n::tr("自动化已启动"));
                    }
                    Err(error) => {
                        let message = format!("{}: {error}", crate::i18n::tr("运行失败"));
                        ctx.toasts.danger(ctx.ctx, message.as_str());
                    }
                }
            } else {
                ctx.toasts.success(ctx.ctx, crate::i18n::tr("自动化已启动"));
            }
        }
        if toggle && !id.is_empty() {
            if ctx.network {
                match ctx.api.toggle_automation(&id) {
                    Ok(updated) => self.apply_updated(updated),
                    Err(error) => ctx.toasts.danger(ctx.ctx, error.as_str()),
                }
            } else if let Some(mut items) = self.automations.value().cloned() {
                if let Some(item) = items.iter_mut().find(|a| a.id == id) {
                    item.enabled = !item.enabled;
                    if let Some(form) = self.form.as_mut() {
                        form.enabled = item.enabled;
                    }
                }
                self.automations.set(items);
            }
        }
        if delete && !id.is_empty() {
            self.confirm_delete = true;
        }
        if self.confirm_delete {
            let mut open = true;
            let message = format!(
                "{} {}",
                crate::i18n::tr("删除该自动化后无法恢复："),
                form.name
            );
            if danmo_ui::widgets::confirm(
                ui.ctx(),
                "native-automation-delete",
                &mut open,
                crate::i18n::tr("删除自动化"),
                message.as_str(),
                crate::i18n::tr("确认删除"),
                crate::i18n::tr("取消"),
                true,
            ) {
                let mut deleted = true;
                if ctx.network {
                    match ctx.api.delete_automation(&id) {
                        Ok(()) => self.automations.reset(),
                        Err(error) => {
                            ctx.toasts.danger(ctx.ctx, error.as_str());
                            deleted = false;
                        }
                    }
                } else if let Some(items) = self.automations.value().cloned() {
                    let kept: Vec<Automation> = items.into_iter().filter(|a| a.id != id).collect();
                    self.automations.set(kept);
                }
                if deleted {
                    self.form = None;
                    self.selected = None;
                    ctx.toasts.success(ctx.ctx, crate::i18n::tr("已删除"));
                }
                self.confirm_delete = false;
            } else if !open {
                self.confirm_delete = false;
            }
        }
    }

    /// Save the automation being created/edited (⌘S or the footer's 保存).
    pub fn save_current(&mut self, ctx: &mut ModuleCtx) -> bool {
        let Some(form) = self.form.clone() else {
            return false;
        };
        if form.name.trim().is_empty() {
            ctx.toasts.warning(ctx.ctx, crate::i18n::tr("请填写名称"));
            return false;
        }
        if form.trigger == "schedule" && form.schedule.trim().is_empty() {
            ctx.toasts
                .warning(ctx.ctx, crate::i18n::tr("请填写定时表达式"));
            return false;
        }
        if form.trigger == "event" && form.event_type.trim().is_empty() {
            ctx.toasts
                .warning(ctx.ctx, crate::i18n::tr("请填写事件类型"));
            return false;
        }
        let creating = self.selected.is_none();
        let id = form.id.clone();
        self.form = Some(form.clone());
        let body = serde_json::json!({
            "name": form.name,
            "description": form.description,
            "enabled": form.enabled,
            "trigger": form.trigger,
            "schedule": form.schedule,
            "eventType": form.event_type,
            "webhookPath": form.webhook_path,
            "agentId": form.agent_id,
            "projectId": form.project_id,
            "modelId": form.model_id,
            "prompt": form.prompt,
        });
        if ctx.network {
            match ctx
                .api
                .save_automation(if creating { None } else { Some(&id) }, body)
            {
                Ok(saved) => self.apply_updated(saved),
                Err(error) => {
                    ctx.toasts.danger(ctx.ctx, error.as_str());
                    return false;
                }
            }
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
            self.selected = Some(id);
        }
        ctx.toasts.success(
            ctx.ctx,
            crate::i18n::tr(if creating { "已创建" } else { "已保存" }),
        );
        true
    }

    fn apply_updated(&mut self, updated: Automation) {
        self.selected = Some(updated.id.clone());
        self.form = Some(updated.clone());
        if let Some(mut items) = self.automations.value().cloned() {
            if let Some(item) = items.iter_mut().find(|a| a.id == updated.id) {
                *item = updated;
            } else {
                items.push(updated);
            }
            self.automations.set(items);
        } else {
            self.automations.set(vec![updated]);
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
            last_run_at: "2026-12-25T01:00:00Z".to_owned(),
            next_run_at: "2026-12-26T01:00:00Z".to_owned(),
            last_status: "succeeded".to_owned(),
            ..Default::default()
        }]);
    }
}

fn dash_time(value: &str) -> String {
    if value.is_empty() {
        "-".to_owned()
    } else {
        format_timestamp(value)
    }
}

fn automation_subtitle(item: &Automation) -> String {
    let trigger = trigger_label(item.trigger.as_str());
    if !item.last_status.is_empty() {
        format!("{trigger} · {}", item.last_status)
    } else if !item.next_run_at.is_empty() {
        format!(
            "{trigger} · {}",
            format_timestamp(item.next_run_at.as_str())
        )
    } else {
        trigger.to_owned()
    }
}

fn trigger_label(trigger: &str) -> &'static str {
    match trigger {
        "schedule" => crate::i18n::tr("定时任务"),
        "event" => crate::i18n::tr("事件触发"),
        "webhook" => "Webhook",
        _ => crate::i18n::tr("手动触发"),
    }
}
