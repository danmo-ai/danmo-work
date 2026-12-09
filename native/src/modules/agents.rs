//! Workers (专家团): master-detail agent editor, mirroring the Web Teams view.

use danmo_ui::egui::{self, Margin, RichText, ScrollArea};
use danmo_ui::prelude::*;
use danmo_ui::widgets::Spinner;

use super::{avatar, bottom_bar, field_label, split_page, ModuleCtx, Remote};
use crate::api::AgentDto;

#[derive(Default)]
pub struct AgentsModule {
    agents: Remote<Vec<AgentDto>>,
    selected: Option<String>,
    tab: usize,
    form: Option<AgentDto>,
    busy: bool,
}

const CATEGORY_ORDER: [(&str, &str); 5] = [
    ("coding", "编码协作"),
    ("research", "调研与自动化"),
    ("office", "职场文档"),
    ("creative", "创作"),
    ("other", "其他"),
];

impl AgentsModule {
    pub fn ui(&mut self, ui: &mut egui::Ui, ctx: &ModuleCtx) {
        if !ctx.network {
            self.seed_demo();
        }
        ctx.load(&mut self.agents, |api| api.agents());
        let agents = self.agents.value().cloned().unwrap_or_default();
        if self.form.is_none() {
            if let Some(first) = agents.first() {
                self.selected = Some(first.id.clone());
                self.form = Some(first.clone());
            }
        }
        let mut new_request = false;
        let mut select: Option<String> = None;
        let selected_id = self.selected.clone();
        split_page(
            ui,
            "native-workers-split",
            |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("专家团")
                            .size(14.0)
                            .strong()
                            .color(ctx.theme.palette.label_primary),
                    );
                    Badge::new(agents.len().to_string())
                        .bordered(false)
                        .show(ui);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if IconButton::new(Icon::Plus, "新建专家")
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                        {
                            new_request = true;
                        }
                    });
                });
                ui.add_space(8.0);
                ScrollArea::vertical()
                    .id_salt("native-workers-list")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let primaries: Vec<&AgentDto> =
                            agents.iter().filter(|a| a.mode != "subagent").collect();
                        if !primaries.is_empty() {
                            group_label(ui, ctx.theme, "主专家");
                            for agent in primaries {
                                agent_row(
                                    ui,
                                    ctx.theme,
                                    agent,
                                    selected_id.as_deref(),
                                    &mut select,
                                );
                            }
                        }
                        for (key, label) in CATEGORY_ORDER {
                            let group: Vec<&AgentDto> = agents
                                .iter()
                                .filter(|a| {
                                    a.mode == "subagent"
                                        && if key == "other" {
                                            !CATEGORY_ORDER[..4]
                                                .iter()
                                                .any(|(k, _)| *k == a.category)
                                        } else {
                                            a.category == key
                                        }
                                })
                                .collect();
                            if group.is_empty() {
                                continue;
                            }
                            group_label(ui, ctx.theme, label);
                            for agent in group {
                                agent_row(
                                    ui,
                                    ctx.theme,
                                    agent,
                                    selected_id.as_deref(),
                                    &mut select,
                                );
                            }
                        }
                    });
            },
            |ui| {
                self.detail(ui, ctx);
            },
        );
        if new_request {
            self.selected = None;
            self.form = Some(AgentDto {
                mode: "subagent".to_owned(),
                category: "coding".to_owned(),
                ..Default::default()
            });
            self.tab = 0;
        }
        if let Some(id) = select {
            self.selected = Some(id.clone());
            self.form = agents.iter().find(|a| a.id == id).cloned();
            self.tab = 0;
        }
    }

    fn detail(&mut self, ui: &mut egui::Ui, ctx: &ModuleCtx) {
        let theme = ctx.theme;
        let Some(mut form) = self.form.clone() else {
            ui.add_space(80.0);
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new("选择专家")
                        .size(13.0)
                        .color(theme.palette.label_tertiary),
                );
            });
            return;
        };
        let mut save = false;
        let mut reset = false;
        let mut delete = false;
        ui.add_space(12.0);
        ui.horizontal_top(|ui| {
            ui.add_space(16.0);
            ui.vertical(|ui| {
                ui.set_max_width(ui.available_width() - 32.0);
                ui.label(
                    RichText::new(if form.name.is_empty() {
                        form.id.as_str()
                    } else {
                        form.name.as_str()
                    })
                    .size(18.0)
                    .strong()
                    .color(theme.palette.label_primary),
                );
                ui.add_space(4.0);
                Badge::new(form.id.as_str()).bordered(false).show(ui);
                ui.add_space(10.0);
                let tabs = [
                    TabItem::new("概览"),
                    TabItem::new("提示词"),
                    TabItem::new("技能"),
                    TabItem::new("工具"),
                    TabItem::new("知识库"),
                ];
                PillTabs::new("native-agent-tabs", &mut self.tab, &tabs).show(ui);
                ui.add_space(12.0);
                ScrollArea::vertical()
                    .id_salt("native-agent-detail")
                    .auto_shrink([false, false])
                    .max_height(ui.available_height() - 60.0)
                    .show(ui, |ui| match self.tab {
                        0 => self.overview(ui, ctx, &mut form),
                        1 => {
                            field_label(ui, theme, "系统提示词");
                            TextInput::new(&mut form.system_prompt)
                                .accessible_name("系统提示词")
                                .multiline(14)
                                .show(ui);
                        }
                        2 => chip_list(ui, theme, "技能", &form.skill_ids),
                        3 => {
                            field_label(ui, theme, "工具");
                            ui.label(
                                RichText::new(format!("{} 个工具绑定", form.tools.len()))
                                    .size(12.0)
                                    .color(theme.palette.label_secondary),
                            );
                        }
                        _ => chip_list(ui, theme, "知识库", &form.knowledge_ids),
                    });
                bottom_bar(ui, theme, "⌘S 保存", |ui| {
                    if Button::primary("保存").show(ui).clicked() {
                        save = true;
                    }
                    if Button::new("重置").show(ui).clicked() {
                        reset = true;
                    }
                    if Button::danger("删除").show(ui).clicked() {
                        delete = true;
                    }
                    if self.busy {
                        Spinner::new().show(ui);
                    }
                });
            });
        });
        let id = form.id.clone();
        self.form = Some(form.clone());
        if save {
            self.save(ctx, form);
        }
        if reset {
            self.reset(ctx, id.clone());
        }
        if delete {
            self.delete(ctx, id);
        }
    }

    fn overview(&mut self, ui: &mut egui::Ui, ctx: &ModuleCtx, form: &mut AgentDto) {
        let theme = ctx.theme;
        egui::Frame::new()
            .fill(theme.palette.surface_inset)
            .corner_radius(egui::CornerRadius::same(theme.radius.card))
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                field_label(ui, theme, "能力摘要");
                ui.horizontal_wrapped(|ui| {
                    Badge::new(format!("{} 技能", form.skill_ids.len())).show(ui);
                    Badge::new(format!("{} 工具", form.tools.len())).show(ui);
                    Badge::new(format!("{} 知识库", form.knowledge_ids.len())).show(ui);
                    Badge::new(if form.can_delegate {
                        "协作"
                    } else {
                        "不协作"
                    })
                    .bordered(false)
                    .show(ui);
                });
            });
        ui.add_space(12.0);
        ui.columns(2, |cols| {
            field_label(&mut cols[0], theme, "专家 ID");
            TextInput::new(&mut form.id)
                .accessible_name("专家 ID")
                .show(&mut cols[0]);
            field_label(&mut cols[1], theme, "显示名称");
            TextInput::new(&mut form.name)
                .accessible_name("显示名称")
                .show(&mut cols[1]);
        });
        ui.add_space(10.0);
        ui.columns(2, |cols| {
            field_label(&mut cols[0], theme, "模式");
            let modes = [
                ("primary".to_owned(), "主专家"),
                ("subagent".to_owned(), "专家"),
            ];
            Select::new("native-agent-mode", &mut form.mode, &modes)
                .width(240.0)
                .show(&mut cols[0]);
            field_label(&mut cols[1], theme, "最大步数");
            let mut steps = form.steps as f32;
            if Slider::new(&mut steps)
                .range(0.0, 64.0)
                .step(1.0)
                .show(&mut cols[1])
                .changed()
            {
                form.steps = steps as i64;
            }
        });
        ui.add_space(10.0);
        field_label(ui, theme, "人设");
        TextInput::new(&mut form.persona)
            .accessible_name("人设")
            .show(ui);
        ui.add_space(10.0);
        field_label(ui, theme, "描述");
        TextInput::new(&mut form.description)
            .accessible_name("描述")
            .multiline(4)
            .show(ui);
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            let mut delegate = form.can_delegate;
            if Switch::new(&mut delegate, "启用专家协作")
                .show(ui)
                .changed()
            {
                form.can_delegate = delegate;
            }
            ui.label(
                RichText::new("开启后，主专家可在任务中按需召集专家团中的其他专家。")
                    .size(11.0)
                    .color(theme.palette.label_quaternary),
            );
        });
    }

    fn save(&mut self, ctx: &ModuleCtx, form: AgentDto) {
        if ctx.network {
            let api = ctx.api.clone();
            let id = form.id.clone();
            let body = serde_json::to_value(&form).unwrap_or_default();
            std::thread::spawn(move || {
                let _ = api.save_agent(Some(&id), body);
            });
        }
        if let Some(agents) = self.agents.value().cloned() {
            let mut kept = agents;
            if let Some(item) = kept.iter_mut().find(|a| a.id == form.id) {
                *item = form.clone();
            } else {
                kept.push(form.clone());
            }
            self.agents.set(kept);
        }
        self.selected = Some(form.id.clone());
        self.form = Some(form);
    }

    fn reset(&mut self, ctx: &ModuleCtx, id: String) {
        if ctx.network {
            let _ = ctx.post(format!("/agents/{id}/reset"));
            self.agents.reset();
        }
    }

    fn delete(&mut self, ctx: &ModuleCtx, id: String) {
        if ctx.network {
            let _ = ctx.api.delete_agent(&id);
            self.agents.reset();
        } else if let Some(agents) = self.agents.value().cloned() {
            let kept: Vec<AgentDto> = agents.into_iter().filter(|a| a.id != id).collect();
            self.agents.set(kept);
        }
        self.form = None;
        self.selected = None;
    }

    fn seed_demo(&mut self) {
        if self.agents.value().is_some() {
            return;
        }
        self.agents.set(vec![
            AgentDto {
                id: "team".to_owned(),
                name: "Team".to_owned(),
                description: "Multi-agent team coordinator".to_owned(),
                mode: "primary".to_owned(),
                builtin: true,
                source: "builtin".to_owned(),
                can_delegate: true,
                ..Default::default()
            },
            AgentDto {
                id: "reviewer".to_owned(),
                name: "Reviewer".to_owned(),
                description: "Senior code reviewer".to_owned(),
                mode: "subagent".to_owned(),
                category: "coding".to_owned(),
                builtin: true,
                source: "builtin".to_owned(),
                persona: "Strict reviewer".to_owned(),
                steps: 16,
                ..Default::default()
            },
            AgentDto {
                id: "artcraft".to_owned(),
                name: "ArtCraft".to_owned(),
                description: "ArtCraft office specialist".to_owned(),
                mode: "subagent".to_owned(),
                category: "office".to_owned(),
                builtin: true,
                source: "builtin".to_owned(),
                steps: 16,
                ..Default::default()
            },
        ]);
    }
}

fn group_label(ui: &mut egui::Ui, theme: &danmo_ui::Theme, label: &str) {
    ui.add_space(6.0);
    ui.label(
        RichText::new(label)
            .size(11.0)
            .color(theme.palette.label_tertiary),
    );
    ui.add_space(4.0);
}

fn agent_row(
    ui: &mut egui::Ui,
    theme: &danmo_ui::Theme,
    agent: &AgentDto,
    selected: Option<&str>,
    select: &mut Option<String>,
) {
    let active = selected == Some(agent.id.as_str());
    let response = egui::Frame::new()
        .fill(if active {
            theme.palette.accent_surface
        } else {
            egui::Color32::TRANSPARENT
        })
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(Margin::symmetric(6, 5))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                avatar(
                    ui,
                    theme,
                    if agent.name.is_empty() {
                        &agent.id
                    } else {
                        &agent.name
                    },
                );
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(if agent.name.is_empty() {
                            agent.id.as_str()
                        } else {
                            agent.name.as_str()
                        })
                        .size(12.0)
                        .color(theme.palette.label_primary),
                    );
                    ui.label(
                        RichText::new(super::truncate(&agent.description, 26))
                            .size(10.0)
                            .color(theme.palette.label_quaternary),
                    );
                });
            });
        })
        .response
        .interact(egui::Sense::click());
    let row_label = if agent.name.is_empty() {
        agent.id.clone()
    } else {
        agent.name.clone()
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, row_label.clone()));
    if response.clicked() {
        *select = Some(agent.id.clone());
    }
    ui.add_space(2.0);
}

fn chip_list(ui: &mut egui::Ui, theme: &danmo_ui::Theme, label: &str, ids: &[String]) {
    field_label(ui, theme, label);
    if ids.is_empty() {
        ui.label(
            RichText::new("无绑定")
                .size(12.0)
                .color(theme.palette.label_quaternary),
        );
        return;
    }
    ui.horizontal_wrapped(|ui| {
        for id in ids {
            Badge::new(id.as_str()).bordered(false).show(ui);
        }
    });
}
