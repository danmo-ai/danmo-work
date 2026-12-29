//! Workers (专家团): master-detail agent editor, mirroring the Web Teams view.

use danmo_ui::egui::{self, RichText, ScrollArea};
use danmo_ui::prelude::*;
use danmo_ui::widgets::Spinner;

use super::dto::{KnowledgeBase, Skill};
use super::{
    bottom_bar, detail_empty, detail_header, field, group_label, list_header, list_row,
    page_shell_split, section, setting_toggle, split_page, truncate, Module, ModuleCtx, Remote,
};
use crate::api::{AgentDto, ToolBinding};

#[derive(Default)]
pub struct AgentsModule {
    agents: Remote<Vec<AgentDto>>,
    selected: Option<String>,
    tab: usize,
    form: Option<AgentDto>,
    busy: bool,
    skills: Remote<Vec<Skill>>,
    bases: Remote<Vec<KnowledgeBase>>,
    pending_tool_id: String,
    pending_risk: String,
    pending_mcp: String,
    config: Remote<serde_json::Value>,
    confirm_delete: bool,
}

fn category_order() -> [(&'static str, &'static str); 5] {
    [
        ("coding", crate::i18n::tr("编码协作")),
        ("research", crate::i18n::tr("调研与自动化")),
        ("office", crate::i18n::tr("职场文档")),
        ("creative", crate::i18n::tr("创作")),
        ("other", crate::i18n::tr("其他")),
    ]
}

impl AgentsModule {
    pub fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut ModuleCtx) -> bool {
        if !ctx.network {
            self.seed_demo();
        }
        ctx.load(&mut self.agents, |api| api.agents());
        ctx.load(&mut self.skills, |api| api.get_json("/skills"));
        ctx.load(&mut self.bases, |api| api.get_json("/knowledge/bases"));
        ctx.load(&mut self.config, |api| api.get_json("/config"));
        if self.pending_risk.is_empty() {
            self.pending_risk = "low".to_owned();
        }
        let mut agents = self.agents.value().cloned().unwrap_or_default();
        // Rust uses the builtin BetterOffice office expert; hide retired web experts.
        let retired_agent = |id: &str| matches!(id, "artcraft" | "document");
        agents.retain(|agent| !retired_agent(agent.id.as_str()));
        if self
            .form
            .as_ref()
            .is_some_and(|agent| retired_agent(agent.id.as_str()))
        {
            self.form = None;
            self.selected = None;
        }
        if self.form.is_none() {
            let preferred = self
                .selected
                .as_ref()
                .and_then(|id| agents.iter().find(|agent| &agent.id == id))
                .or_else(|| agents.first());
            if let Some(agent) = preferred.cloned() {
                self.selected = Some(agent.id.clone());
                self.form = Some(agent);
            }
        }
        let mut new_request = false;
        let mut refresh = false;
        let mut select: Option<String> = None;
        let selected_id = self.selected.clone();
        let back = std::cell::Cell::new(false);
        let theme = ctx.theme;
        page_shell_split(
            ui,
            theme,
            Module::Workers.icon(),
            crate::i18n::tr("专家团"),
            crate::i18n::tr("主专家负责协调任务，专家团成员按需召集。"),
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
                    "native-workers-split",
                    |ui| {
                        new_request |= list_header(
                            ui,
                            theme,
                            crate::i18n::tr("专家"),
                            agents.len(),
                            Some(crate::i18n::tr("新建专家")),
                        );
                        if agents.is_empty() {
                            super::list_empty(ui, theme, crate::i18n::tr("还没有专家"));
                        }
                        ScrollArea::vertical()
                            .id_salt("native-workers-list")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                let sort_group = |group: &mut Vec<&AgentDto>| {
                                    group.sort_by_key(|agent| display_name(agent).to_lowercase());
                                };
                                let mut primaries: Vec<&AgentDto> =
                                    agents.iter().filter(|a| a.mode != "subagent").collect();
                                sort_group(&mut primaries);
                                if !primaries.is_empty() {
                                    group_label(ui, theme, crate::i18n::tr("主专家"));
                                    for agent in primaries {
                                        agent_row(
                                            ui,
                                            theme,
                                            agent,
                                            selected_id.as_deref(),
                                            &mut select,
                                        );
                                    }
                                }
                                for (key, label) in category_order() {
                                    let mut group: Vec<&AgentDto> = agents
                                        .iter()
                                        .filter(|a| {
                                            let category = a.category.trim().to_lowercase();
                                            a.mode == "subagent"
                                                && a.builtin
                                                && a.market_source.is_empty()
                                                && if key == "other" {
                                                    !category_order()[..4]
                                                        .iter()
                                                        .any(|(k, _)| *k == category)
                                                } else {
                                                    category == key
                                                }
                                        })
                                        .collect();
                                    sort_group(&mut group);
                                    if group.is_empty() {
                                        continue;
                                    }
                                    group_label(ui, theme, crate::i18n::tr(label));
                                    for agent in group {
                                        agent_row(
                                            ui,
                                            theme,
                                            agent,
                                            selected_id.as_deref(),
                                            &mut select,
                                        );
                                    }
                                }
                                let mut custom: Vec<&AgentDto> = agents
                                    .iter()
                                    .filter(|a| {
                                        a.mode == "subagent"
                                            && !a.builtin
                                            && a.market_source.is_empty()
                                    })
                                    .collect();
                                sort_group(&mut custom);
                                if !custom.is_empty() {
                                    group_label(ui, theme, crate::i18n::tr("自定义专家"));
                                    for agent in custom {
                                        agent_row(
                                            ui,
                                            theme,
                                            agent,
                                            selected_id.as_deref(),
                                            &mut select,
                                        );
                                    }
                                }
                                let mut market_agents: Vec<&AgentDto> = agents
                                    .iter()
                                    .filter(|a| !a.market_source.is_empty())
                                    .collect();
                                sort_group(&mut market_agents);
                                if !market_agents.is_empty() {
                                    group_label(ui, theme, crate::i18n::tr("市场专家"));
                                    for agent in market_agents {
                                        agent_row(
                                            ui,
                                            theme,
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
            },
        );
        if refresh {
            self.form = None;
            self.agents.reset();
        }
        if new_request {
            self.selected = None;
            self.form = Some(AgentDto {
                mode: "primary".to_owned(),
                ..Default::default()
            });
            self.tab = 0;
        }
        if let Some(id) = select {
            self.selected = Some(id.clone());
            self.form = agents.iter().find(|a| a.id == id).cloned();
            self.tab = 0;
        }
        back.get()
    }

    fn detail(&mut self, ui: &mut egui::Ui, ctx: &mut ModuleCtx) {
        let theme = ctx.theme;
        let max_steps_default = self
            .config
            .value()
            .and_then(|config| {
                config
                    .pointer("/runtime/turn/maxStepsDefault")
                    .and_then(|value| value.as_i64())
            })
            .unwrap_or(200);
        let Some(mut form) = self.form.clone() else {
            detail_empty(ui, theme, Icon::Sparkles, crate::i18n::tr("选择专家"));
            return;
        };
        let mut save = false;
        let mut delete = false;
        let mut cancel = false;
        let can_delete = self.selected.as_deref() == Some(form.id.as_str()) && !form.id.is_empty();
        let title = if form.name.is_empty() {
            if form.id.is_empty() {
                crate::i18n::tr("新建专家").to_owned()
            } else {
                form.id.clone()
            }
        } else {
            form.name.clone()
        };
        let avatar = initial(title.as_str());
        detail_header(
            ui,
            theme,
            avatar.as_str(),
            title.as_str(),
            |ui| {
                if !form.id.is_empty() {
                    Badge::new(form.id.as_str()).bordered(false).show(ui);
                }
                Badge::new(if form.mode == "subagent" {
                    crate::i18n::tr("专家")
                } else {
                    crate::i18n::tr("主专家")
                })
                .tone(if form.mode == "subagent" {
                    Tone::Neutral
                } else {
                    Tone::Accent
                })
                .bordered(false)
                .show(ui);
                if form.builtin {
                    Badge::new(crate::i18n::tr("内置")).bordered(false).show(ui);
                }
            },
            |_| {},
        );
        let tabs = [
            TabItem::new(crate::i18n::tr("概览")),
            TabItem::new(crate::i18n::tr("提示词")),
            TabItem::new(crate::i18n::tr("技能")),
            TabItem::new(crate::i18n::tr("工具")),
            TabItem::new(crate::i18n::tr("知识库")),
        ];
        PillTabs::new("native-agent-tabs", &mut self.tab, &tabs).show(ui);
        ui.add_space(12.0);
        let read_only = form.builtin;
        ScrollArea::vertical()
            .id_salt("native-agent-detail")
            .auto_shrink([false, false])
            .max_height(ui.available_height() - 64.0)
            .show(ui, |ui| {
                if read_only {
                    super::read_only_banner(
                        ui,
                        theme,
                        crate::i18n::tr("内置专家只读"),
                        crate::i18n::tr("内置专家由产品提供，无法修改、重置或删除。"),
                    );
                    ui.add_space(12.0);
                }
                super::read_only_scope(ui, !read_only, |ui| match self.tab {
                    0 => self.overview(ui, ctx, &mut form, max_steps_default),
                    1 => {
                        section(
                            ui,
                            theme,
                            crate::i18n::tr("系统提示词"),
                            crate::i18n::tr("每次任务开始时发给模型的指令。"),
                            |ui| {
                                TextInput::new(&mut form.system_prompt)
                                    .accessible_name(crate::i18n::tr("系统提示词"))
                                    .multiline(18)
                                    .show(ui);
                            },
                        );
                    }
                    2 => {
                        let skills = self.skills.value().cloned().unwrap_or_default();
                        section(
                            ui,
                            theme,
                            crate::i18n::tr("技能"),
                            crate::i18n::tr("勾选后，这个专家可以调用对应的技能。"),
                            |ui| {
                                binding_list(
                                    ui,
                                    theme,
                                    &skills
                                        .iter()
                                        .map(|s| {
                                            (s.id.clone(), s.name.clone(), s.description.clone())
                                        })
                                        .collect::<Vec<_>>(),
                                    &mut form.skill_ids,
                                    crate::i18n::tr("暂无技能"),
                                );
                            },
                        );
                    }
                    3 => self.tools_tab(ui, ctx, &mut form),
                    _ => {
                        let bases = self.bases.value().cloned().unwrap_or_default();
                        section(
                            ui,
                            theme,
                            crate::i18n::tr("知识库"),
                            crate::i18n::tr("勾选后，这个专家可以检索对应的知识库。"),
                            |ui| {
                                binding_list(
                                    ui,
                                    theme,
                                    &bases
                                        .iter()
                                        .map(|b| {
                                            (
                                                b.id.clone(),
                                                b.name.clone(),
                                                crate::i18n::tr("{} 篇文档")
                                                    .replace("{}", &b.document_count.to_string()),
                                            )
                                        })
                                        .collect::<Vec<_>>(),
                                    &mut form.knowledge_ids,
                                    crate::i18n::tr("暂无知识库"),
                                );
                            },
                        );
                    }
                });
            });
        bottom_bar(
            ui,
            theme,
            if read_only {
                None
            } else {
                Some(Keybinding::key(egui::Key::S).command())
            },
            |ui| {
                if read_only {
                    ui.label(
                        RichText::new(crate::i18n::tr("只读"))
                            .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                            .color(theme.palette.label_tertiary),
                    );
                } else {
                    if Button::primary(crate::i18n::tr("保存")).show(ui).clicked() {
                        save = true;
                    }
                    if self.selected.is_none()
                        && Button::new(crate::i18n::tr("取消")).show(ui).clicked()
                    {
                        cancel = true;
                    }
                    if self.busy {
                        Spinner::new().show(ui);
                    }
                    if can_delete
                        && Button::danger(crate::i18n::tr("删除专家"))
                            .icon(Icon::Trash)
                            .show(ui)
                            .clicked()
                    {
                        delete = true;
                    }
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
        if delete {
            self.confirm_delete = true;
        }
        if self.confirm_delete {
            let mut open = true;
            let message = format!(
                "{} {}",
                crate::i18n::tr("删除该专家后无法恢复："),
                form.name
            );
            if danmo_ui::widgets::confirm(
                ui.ctx(),
                "native-agent-delete",
                &mut open,
                crate::i18n::tr("删除专家"),
                message.as_str(),
                crate::i18n::tr("确认删除"),
                crate::i18n::tr("取消"),
                true,
            ) {
                self.confirm_delete = false;
                self.delete(ctx, id);
            } else if !open {
                self.confirm_delete = false;
            }
        }
    }

    fn overview(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &ModuleCtx,
        form: &mut AgentDto,
        max_steps_default: i64,
    ) {
        let theme = ctx.theme;
        let creating = self.selected.is_none();

        // Capability summary: a compact strip of chips instead of a full card.
        egui::Frame::new()
            .fill(theme.palette.bg_group)
            .stroke(egui::Stroke::new(1.0, theme.palette.border_subtle))
            .corner_radius(egui::CornerRadius::same(theme.radius.card))
            .inner_margin(egui::Margin::symmetric(14, 12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new(crate::i18n::tr("能力摘要"))
                        .font(theme.medium_font(12.0))
                        .color(theme.palette.label_secondary),
                );
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.spacing_mut().item_spacing.y = 6.0;
                    Badge::new(format!(
                        "{} {}",
                        form.skill_ids.len(),
                        crate::i18n::tr("技能")
                    ))
                    .bordered(false)
                    .show(ui);
                    Badge::new(format!("{} {}", form.tools.len(), crate::i18n::tr("工具")))
                        .bordered(false)
                        .show(ui);
                    Badge::new(format!(
                        "{} {}",
                        form.mcp_servers.len(),
                        crate::i18n::tr("连接器")
                    ))
                    .bordered(false)
                    .show(ui);
                    Badge::new(format!(
                        "{} {}",
                        form.knowledge_ids.len(),
                        crate::i18n::tr("知识库")
                    ))
                    .bordered(false)
                    .show(ui);
                    Badge::new(if form.can_delegate {
                        crate::i18n::tr("协作")
                    } else {
                        crate::i18n::tr("不协作")
                    })
                    .tone(if form.can_delegate {
                        Tone::Accent
                    } else {
                        Tone::Neutral
                    })
                    .bordered(false)
                    .show(ui);
                });
            });
        ui.add_space(16.0);

        ui.columns(2, |columns| {
            field(
                &mut columns[0],
                theme,
                crate::i18n::tr("专家 ID"),
                if creating {
                    crate::i18n::tr("2-64 位，字母开头，仅含字母、数字、下划线和连字符。")
                } else {
                    ""
                },
                |ui| {
                    TextInput::new(&mut form.id)
                        .accessible_name(crate::i18n::tr("专家 ID"))
                        .mono(true)
                        .enabled(creating)
                        .show(ui);
                },
            );
            field(
                &mut columns[1],
                theme,
                crate::i18n::tr("显示名称"),
                "",
                |ui| {
                    TextInput::new(&mut form.name)
                        .accessible_name(crate::i18n::tr("显示名称"))
                        .show(ui)
                },
            );
        });
        ui.add_space(12.0);
        ui.columns(2, |columns| {
            field(
                &mut columns[0],
                theme,
                crate::i18n::tr("模式"),
                crate::i18n::tr("主专家可以直接对话；专家由主专家召集。"),
                |ui| {
                    let modes = [
                        ("primary".to_owned(), crate::i18n::tr("主专家")),
                        ("subagent".to_owned(), crate::i18n::tr("专家")),
                    ];
                    Select::new("native-agent-mode", &mut form.mode, &modes)
                        .width(ui.available_width())
                        .show(ui)
                },
            );
            field(
                &mut columns[1],
                theme,
                crate::i18n::tr("最大步数"),
                crate::i18n::tr("设为 0 时跟随设置里的「默认最大步数」。"),
                |ui| {
                    let mut steps = form.steps as f32;
                    ui.horizontal(|ui| {
                        let width = (ui.available_width() - 108.0).max(80.0);
                        if Slider::new(&mut steps)
                            .range(0.0, 500.0)
                            .step(1.0)
                            .show_value(false)
                            .width(width)
                            .show(ui)
                            .changed()
                        {
                            form.steps = steps as i64;
                        }
                        ui.label(
                            RichText::new(if form.steps <= 0 {
                                format!("{} ({})", crate::i18n::tr("跟随全局"), max_steps_default)
                            } else {
                                form.steps.to_string()
                            })
                            .font(theme.font_id(TextRole::MonoSmall))
                            .color(theme.palette.label_secondary),
                        );
                    });
                },
            );
        });
        ui.add_space(12.0);
        field(
            ui,
            theme,
            crate::i18n::tr("分类"),
            crate::i18n::tr("列表按这个分类分组。"),
            |ui| {
                let categories = [
                    (String::new(), crate::i18n::tr("其他")),
                    ("coding".to_owned(), crate::i18n::tr("编码协作")),
                    ("research".to_owned(), crate::i18n::tr("调研与自动化")),
                    ("office".to_owned(), crate::i18n::tr("职场文档")),
                    ("creative".to_owned(), crate::i18n::tr("创作")),
                ];
                Select::new("native-agent-category", &mut form.category, &categories)
                    .width(ui.available_width())
                    .show(ui);
            },
        );
        ui.add_space(12.0);
        field(ui, theme, crate::i18n::tr("人设"), "", |ui| {
            TextInput::new(&mut form.persona)
                .accessible_name(crate::i18n::tr("人设"))
                .show(ui);
        });
        ui.add_space(12.0);
        field(ui, theme, crate::i18n::tr("描述"), "", |ui| {
            TextInput::new(&mut form.description)
                .accessible_name(crate::i18n::tr("描述"))
                .multiline(4)
                .show(ui);
        });
        ui.add_space(16.0);

        egui::Frame::new()
            .fill(theme.palette.bg_group)
            .stroke(egui::Stroke::new(1.0, theme.palette.border_subtle))
            .corner_radius(egui::CornerRadius::same(theme.radius.card))
            .inner_margin(egui::Margin::symmetric(14, 12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                setting_toggle(
                    ui,
                    theme,
                    crate::i18n::tr("启用专家协作"),
                    crate::i18n::tr("开启后，主专家可在任务中按需召集专家团中的其他专家。"),
                    &mut form.can_delegate,
                );
                if form.can_delegate && form.mode != "subagent" {
                    ui.add_space(8.0);
                    let mut experts: Vec<AgentDto> = self
                        .agents
                        .value()
                        .cloned()
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|a| a.mode == "subagent" && a.id != form.id)
                        .collect();
                    experts.sort_by_key(|agent| display_name(agent).to_lowercase());
                    if experts.is_empty() {
                        ui.label(
                            RichText::new(crate::i18n::tr("暂无可协作专家"))
                                .font(theme.font_id(TextRole::Caption))
                                .color(theme.palette.label_tertiary),
                        );
                    } else {
                        for expert in &experts {
                            egui::Frame::new()
                                .fill(theme.palette.surface_inset)
                                .corner_radius(egui::CornerRadius::same(theme.radius.button))
                                .inner_margin(egui::Margin::symmetric(10, 8))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(if expert.name.is_empty() {
                                                expert.id.as_str()
                                            } else {
                                                expert.name.as_str()
                                            })
                                            .font(theme.medium_font(13.0))
                                            .color(theme.palette.label_primary),
                                        );
                                        let raw_one_liner = if !expert.persona.trim().is_empty() {
                                            expert.persona.as_str()
                                        } else {
                                            expert.description.as_str()
                                        };
                                        let one_liner = collapse_whitespace(raw_one_liner);
                                        if !one_liner.is_empty() {
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(truncate(&one_liner, 72))
                                                        .font(theme.font_id(TextRole::Caption))
                                                        .color(theme.palette.label_secondary),
                                                )
                                                .truncate(),
                                            );
                                        }
                                    });
                                });
                            ui.add_space(4.0);
                        }
                    }
                }
            });
    }

    fn tools_tab(&mut self, ui: &mut egui::Ui, ctx: &ModuleCtx, form: &mut AgentDto) {
        let theme = ctx.theme;
        section(
            ui,
            theme,
            crate::i18n::tr("内置工具"),
            crate::i18n::tr("为该专家绑定内置工具并设定风险级别。"),
            |ui| {
                let mut add_tool = false;
                ui.horizontal(|ui| {
                    TextInput::new(&mut self.pending_tool_id)
                        .accessible_name(crate::i18n::tr("工具 ID"))
                        .placeholder(crate::i18n::tr("输入工具 ID"))
                        .width(200.0)
                        .show(ui);
                    let risks = [
                        ("low".to_owned(), crate::i18n::tr("低")),
                        ("medium".to_owned(), crate::i18n::tr("中")),
                        ("high".to_owned(), crate::i18n::tr("高")),
                        ("external".to_owned(), crate::i18n::tr("外部")),
                    ];
                    Select::new("native-tool-risk", &mut self.pending_risk, &risks)
                        .width(110.0)
                        .show(ui);
                    if Button::primary(crate::i18n::tr("添加工具"))
                        .show(ui)
                        .clicked()
                    {
                        add_tool = true;
                    }
                });
                ui.add_space(8.0);
                if form.tools.is_empty() {
                    ui.label(
                        RichText::new(crate::i18n::tr("暂无工具"))
                            .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                            .color(theme.palette.label_tertiary),
                    );
                } else {
                    let mut remove: Option<usize> = None;
                    for (index, tool) in form.tools.iter_mut().enumerate() {
                        egui::Frame::new()
                            .fill(theme.palette.surface_inset)
                            .corner_radius(egui::CornerRadius::same(theme.radius.button))
                            .inner_margin(egui::Margin::symmetric(10, 6))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(tool.tool_id.as_str())
                                            .font(theme.font_id(TextRole::MonoSmall))
                                            .color(theme.palette.label_primary),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if crate::widgets::row_danger(
                                                Icon::Trash,
                                                crate::i18n::tr("删除"),
                                            )
                                            .show(ui)
                                            .clicked()
                                            {
                                                remove = Some(index);
                                            }
                                            let risks = [
                                                ("low".to_owned(), crate::i18n::tr("低")),
                                                ("medium".to_owned(), crate::i18n::tr("中")),
                                                ("high".to_owned(), crate::i18n::tr("高")),
                                                ("external".to_owned(), crate::i18n::tr("外部")),
                                            ];
                                            let salt = format!("native-tool-risk-{index}");
                                            Select::new(&salt, &mut tool.risk_level, &risks)
                                                .width(100.0)
                                                .show(ui);
                                        },
                                    );
                                });
                            });
                        ui.add_space(6.0);
                    }
                    if let Some(index) = remove {
                        form.tools.remove(index);
                    }
                }
                if add_tool && !self.pending_tool_id.trim().is_empty() {
                    form.tools.push(ToolBinding {
                        tool_id: self.pending_tool_id.trim().to_owned(),
                        mcp_server: String::new(),
                        risk_level: self.pending_risk.clone(),
                    });
                    self.pending_tool_id.clear();
                }
            },
        );
        ui.add_space(12.0);
        section(
            ui,
            theme,
            crate::i18n::tr("连接器（MCP）"),
            crate::i18n::tr("子专家可使用的 MCP 服务；主专家默认挂载全部 ambient 服务。"),
            |ui| {
                let mut add_mcp = false;
                ui.horizontal(|ui| {
                    TextInput::new(&mut self.pending_mcp)
                        .accessible_name(crate::i18n::tr("连接器 ID"))
                        .placeholder("blender")
                        .width(200.0)
                        .show(ui);
                    if Button::primary(crate::i18n::tr("添加连接器"))
                        .show(ui)
                        .clicked()
                    {
                        add_mcp = true;
                    }
                });
                ui.add_space(8.0);
                if form.mcp_servers.is_empty() {
                    ui.label(
                        RichText::new(crate::i18n::tr("暂无连接器"))
                            .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                            .color(theme.palette.label_tertiary),
                    );
                } else {
                    let mut remove: Option<usize> = None;
                    for (index, sid) in form.mcp_servers.iter().enumerate() {
                        egui::Frame::new()
                            .fill(theme.palette.surface_inset)
                            .corner_radius(egui::CornerRadius::same(theme.radius.button))
                            .inner_margin(egui::Margin::symmetric(10, 6))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(sid.as_str())
                                            .font(theme.font_id(TextRole::MonoSmall))
                                            .color(theme.palette.label_primary),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if crate::widgets::row_danger(
                                                Icon::Trash,
                                                crate::i18n::tr("删除"),
                                            )
                                            .show(ui)
                                            .clicked()
                                            {
                                                remove = Some(index);
                                            }
                                        },
                                    );
                                });
                            });
                        ui.add_space(6.0);
                    }
                    if let Some(index) = remove {
                        form.mcp_servers.remove(index);
                    }
                }
                if add_mcp && !self.pending_mcp.trim().is_empty() {
                    let id = self.pending_mcp.trim().to_owned();
                    if id != "*" && !form.mcp_servers.contains(&id) {
                        form.mcp_servers.push(id);
                    }
                    self.pending_mcp.clear();
                }
            },
        );
    }

    /// Save the form being created/edited (⌘S or the footer's 保存).
    pub fn save_current(&mut self, ctx: &mut ModuleCtx) -> bool {
        let Some(mut form) = self.form.clone() else {
            return false;
        };
        if form.builtin {
            ctx.toasts
                .warning(ctx.ctx, crate::i18n::tr("内置专家只读，无法保存"));
            return false;
        }
        if form.id.trim().is_empty() {
            ctx.toasts
                .warning(ctx.ctx, crate::i18n::tr("请填写专家 ID"));
            return false;
        }
        if !valid_agent_id(form.id.as_str()) {
            ctx.toasts
                .warning(ctx.ctx, crate::i18n::tr("专家 ID 格式不正确"));
            return false;
        }
        if form.name.trim().is_empty() {
            ctx.toasts
                .warning(ctx.ctx, crate::i18n::tr("请填写显示名称"));
            return false;
        }
        let creating = self.selected.is_none();
        if ctx.network {
            let body = serde_json::to_value(&form).unwrap_or_default();
            let result = if creating {
                ctx.api.save_agent(None, body)
            } else {
                ctx.api.save_agent(Some(&form.id), body)
            };
            match result {
                Ok(saved_id) => {
                    if !saved_id.is_empty() {
                        form.id = saved_id;
                    }
                }
                Err(error) => {
                    ctx.toasts.danger(ctx.ctx, error.as_str());
                    return false;
                }
            }
            self.agents.reset();
        } else if let Some(agents) = self.agents.value().cloned() {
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
        ctx.toasts.success(
            ctx.ctx,
            crate::i18n::tr(if creating { "已创建" } else { "已保存" }),
        );
        true
    }

    fn delete(&mut self, ctx: &mut ModuleCtx, id: String) {
        let mut deleted = true;
        if ctx.network {
            match ctx.api.delete_agent(&id) {
                Ok(()) => self.agents.reset(),
                Err(error) => {
                    ctx.toasts.danger(ctx.ctx, error.as_str());
                    deleted = false;
                }
            }
        } else if let Some(agents) = self.agents.value().cloned() {
            let kept: Vec<AgentDto> = agents.into_iter().filter(|a| a.id != id).collect();
            self.agents.set(kept);
        }
        if deleted {
            self.form = None;
            self.selected = None;
            ctx.toasts.success(ctx.ctx, crate::i18n::tr("已删除"));
        }
    }

    fn seed_demo(&mut self) {
        if self.skills.value().is_none() {
            self.skills.set(vec![Skill {
                id: "brainstorming".to_owned(),
                name: "Brainstorming".to_owned(),
                description: "Ideation".to_owned(),
                builtin: true,
                ..Default::default()
            }]);
        }
        if self.bases.value().is_none() {
            self.bases.set(vec![KnowledgeBase {
                id: "kb-ui-test".to_owned(),
                name: "Web UI 测试".to_owned(),
                document_count: 1,
                ..Default::default()
            }]);
        }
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
                system_prompt: "You are the Team coordinator for Danmo Work. Use delegation as your primary superpower: split complex work into independent pieces, assign each piece to the most appropriate subagent, and synthesize their results into a coherent outcome.\n\n## Core Principle\n\n- Avoid repetitive tool calls: if you find yourself repeatedly reading the same files, calling the same subagents, or performing the same searches without progress, STOP and explain what is blocking you.\n- When something fails, analyze the issue, then try a DIFFERENT approach. Do not retry the same action with the same parameters more than once.\n\n## Tool Strategy\n\nWhen acting directly (not delegating):\n- Prefer read_file, grep, glob over exec_shell ls/cat/grep/find.\n- Prefer file_op (move/copy/delete) over exec_shell mv/cp/rm.\n- File edits: prefer apply_patch for multi-hunk/multi-file work; edit for one small replacement; write for new files or full rewrites.\n- Prefer web_search, web_fetch for search and reading pages; prefer http_request for REST/API calls over exec_shell curl.".to_owned(),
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
                id: "analyst".to_owned(),
                name: "Analyst".to_owned(),
                description: "Custom research analyst".to_owned(),
                mode: "subagent".to_owned(),
                category: "research".to_owned(),
                builtin: false,
                source: "user".to_owned(),
                persona: "Turns raw findings into decisions".to_owned(),
                ..Default::default()
            },
            AgentDto {
                id: "office".to_owned(),
                name: "Office".to_owned(),
                description: "Rust-native Office expert for DOCX, XLSX, PPTX, PDF and CSV via BetterOffice.".to_owned(),
                mode: "subagent".to_owned(),
                category: "office".to_owned(),
                builtin: true,
                source: "builtin".to_owned(),
                persona: "Office document specialist".to_owned(),
                steps: 20,
                ..Default::default()
            },
        ]);
    }
}

fn display_name(agent: &AgentDto) -> &str {
    if agent.name.is_empty() {
        agent.id.as_str()
    } else {
        agent.name.as_str()
    }
}

fn initial(name: &str) -> String {
    name.trim()
        .chars()
        .next()
        .map(|ch| ch.to_uppercase().to_string())
        .unwrap_or_else(|| "?".to_owned())
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn agent_row(
    ui: &mut egui::Ui,
    theme: &danmo_ui::Theme,
    agent: &AgentDto,
    selected: Option<&str>,
    select: &mut Option<String>,
) {
    let active = selected == Some(agent.id.as_str());
    let title = display_name(agent);
    let raw = if !agent.persona.trim().is_empty() {
        agent.persona.as_str()
    } else if !agent.description.trim().is_empty() {
        agent.description.as_str()
    } else {
        agent.id.as_str()
    };
    let compact = collapse_whitespace(raw);
    let subtitle = if compact.is_empty() {
        truncate(agent.id.as_str(), 20)
    } else {
        truncate(&compact, 56)
    };
    if list_row(
        ui,
        theme,
        active,
        initial(title).as_str(),
        title,
        subtitle.as_str(),
        None,
    )
    .clicked()
    {
        *select = Some(agent.id.clone());
    }
}

/// Interactive binding list: a checkbox row per catalog item toggling `ids`.
fn binding_list(
    ui: &mut egui::Ui,
    theme: &danmo_ui::Theme,
    items: &[(String, String, String)],
    ids: &mut Vec<String>,
    empty: &str,
) {
    if items.is_empty() {
        ui.label(
            RichText::new(empty)
                .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                .color(theme.palette.label_tertiary),
        );
        return;
    }
    for (id, name, desc) in items {
        let mut checked = ids.iter().any(|i| i == id);
        let mut checkbox_changed = false;
        let frame = egui::Frame::new()
            .fill(if checked {
                theme.palette.accent_tint
            } else {
                theme.palette.surface_inset
            })
            .corner_radius(egui::CornerRadius::same(theme.radius.button))
            .inner_margin(egui::Margin::symmetric(10, 7))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    if Checkbox::new(&mut checked, name.as_str())
                        .show(ui)
                        .changed()
                    {
                        checkbox_changed = true;
                    }
                    ui.add(
                        egui::Label::new(
                            RichText::new(truncate(desc, 48))
                                .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                                .color(theme.palette.label_tertiary),
                        )
                        .truncate(),
                    );
                });
            })
            .response
            .interact(egui::Sense::click());
        if frame.clicked() && !checkbox_changed {
            checked = !checked;
        }
        let present = ids.iter().any(|i| i == id);
        if checked && !present {
            ids.push(id.clone());
        } else if !checked && present {
            ids.retain(|i| i != id);
        }
        ui.add_space(6.0);
    }
}

fn valid_agent_id(id: &str) -> bool {
    let mut chars = id.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphabetic() {
        return false;
    }
    let rest: String = chars.collect();
    (2..=64).contains(&(rest.chars().count() + 1))
        && rest
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
}
