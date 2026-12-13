//! Workers (专家团): master-detail agent editor, mirroring the Web Teams view.

use danmo_ui::egui::{self, RichText, ScrollArea};
use danmo_ui::prelude::*;
use danmo_ui::widgets::Spinner;

use super::dto::{KnowledgeBase, Skill};
use super::{
    bottom_bar, detail_empty, detail_header, field, group_label, list_header, list_row, page_shell,
    section, setting_row, setting_toggle, split_page, truncate, Module, ModuleCtx, Remote,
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
}

const CATEGORY_ORDER: [(&str, &str); 5] = [
    ("coding", "编码协作"),
    ("research", "调研与自动化"),
    ("office", "职场文档"),
    ("creative", "创作"),
    ("other", "其他"),
];

impl AgentsModule {
    pub fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut ModuleCtx) -> bool {
        if !ctx.network {
            self.seed_demo();
        }
        ctx.load(&mut self.agents, |api| api.agents());
        ctx.load(&mut self.skills, |api| api.get_json("/skills"));
        ctx.load(&mut self.bases, |api| api.get_json("/knowledge/bases"));
        if self.pending_risk.is_empty() {
            self.pending_risk = "low".to_owned();
        }
        let agents = self.agents.value().cloned().unwrap_or_default();
        if self.form.is_none() {
            if let Some(first) = agents.first() {
                self.selected = Some(first.id.clone());
                self.form = Some(first.clone());
            }
        }
        let mut new_request = false;
        let mut refresh = false;
        let mut select: Option<String> = None;
        let selected_id = self.selected.clone();
        let back = std::cell::Cell::new(false);
        let theme = ctx.theme;
        page_shell(
            ui,
            theme,
            Module::Workers.icon(),
            crate::i18n::tr("专家团"),
            crate::i18n::tr("主专家负责协调任务，专家团成员按需召集。"),
            |ui| {
                if Button::new(crate::i18n::tr("刷新"))
                    .variant(ButtonVariant::Ghost)
                    .size(ControlSize::Small)
                    .show(ui)
                    .clicked()
                {
                    refresh = true;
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
                split_page(
                    ui,
                    "native-workers-split",
                    |ui| {
                        new_request |= list_header(
                            ui,
                            theme,
                            crate::i18n::tr("专家"),
                            agents.len(),
                            Some("新建专家"),
                        );
                        if agents.is_empty() {
                            super::list_empty(ui, theme, crate::i18n::tr("还没有专家"));
                        }
                        ScrollArea::vertical()
                            .id_salt("native-workers-list")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                let primaries: Vec<&AgentDto> =
                                    agents.iter().filter(|a| a.mode != "subagent").collect();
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
                            });
                    },
                    |ui| {
                        self.detail(ui, ctx);
                    },
                );
            },
        );
        if refresh {
            self.agents.reset();
        }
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
        back.get()
    }

    fn detail(&mut self, ui: &mut egui::Ui, ctx: &mut ModuleCtx) {
        let theme = ctx.theme;
        let Some(mut form) = self.form.clone() else {
            detail_empty(ui, theme, Icon::Sparkles, crate::i18n::tr("选择专家"));
            return;
        };
        let mut save = false;
        let mut reset = false;
        let mut delete = false;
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
        let avatar = if form.id.is_empty() {
            title.clone()
        } else {
            form.id.clone()
        };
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
        ScrollArea::vertical()
            .id_salt("native-agent-detail")
            .auto_shrink([false, false])
            .max_height(ui.available_height() - 64.0)
            .show(ui, |ui| {
                match self.tab {
                    0 => self.overview(ui, ctx, &mut form),
                    1 => {
                        section(
                            ui,
                            theme,
                            crate::i18n::tr("系统提示词"),
                            crate::i18n::tr("每次任务开始时发给模型的指令。"),
                            |ui| {
                                TextInput::new(&mut form.system_prompt)
                                    .accessible_name("系统提示词")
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
                                                format!("{} 篇文档", b.document_count),
                                            )
                                        })
                                        .collect::<Vec<_>>(),
                                    &mut form.knowledge_ids,
                                    crate::i18n::tr("暂无知识库"),
                                );
                            },
                        );
                    }
                }
                ui.add_space(12.0);
                if can_delete {
                    crate::modules::danger_zone(
                        ui,
                        theme,
                        crate::i18n::tr("危险操作"),
                        crate::i18n::tr("删除该专家后无法恢复。"),
                        |ui| {
                            if Button::danger(crate::i18n::tr("删除"))
                                .icon(Icon::Trash)
                                .show(ui)
                                .clicked()
                            {
                                delete = true;
                            }
                        },
                    );
                }
            });
        bottom_bar(ui, theme, "⌘S 保存", |ui| {
            if Button::primary(crate::i18n::tr("保存")).show(ui).clicked() {
                save = true;
            }
            if Button::new(crate::i18n::tr("重置")).show(ui).clicked() {
                reset = true;
            }
            if self.busy {
                Spinner::new().show(ui);
            }
        });
        let id = form.id.clone();
        self.form = Some(form.clone());
        if save {
            self.save_current(ctx);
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
        section(ui, theme, crate::i18n::tr("能力摘要"), "", |ui| {
            ui.horizontal_wrapped(|ui| {
                Badge::new(format!("{} 技能", form.skill_ids.len())).show(ui);
                Badge::new(format!("{} 工具", form.tools.len())).show(ui);
                Badge::new(format!("{} 连接器", form.mcp_servers.len())).show(ui);
                Badge::new(format!("{} 知识库", form.knowledge_ids.len())).show(ui);
                Badge::new(if form.can_delegate {
                    crate::i18n::tr("协作")
                } else {
                    crate::i18n::tr("不协作")
                })
                .bordered(false)
                .show(ui);
            });
        });
        ui.add_space(12.0);
        section(ui, theme, crate::i18n::tr("基本信息"), "", |ui| {
            setting_row(
                ui,
                theme,
                crate::i18n::tr("专家 ID"),
                crate::i18n::tr("唯一标识，任务里用它指代这个专家。"),
                |ui| {
                    TextInput::new(&mut form.id)
                        .accessible_name("专家 ID")
                        .show(ui)
                },
            );
            ui.add_space(12.0);
            setting_row(ui, theme, crate::i18n::tr("显示名称"), "", |ui| {
                TextInput::new(&mut form.name)
                    .accessible_name("显示名称")
                    .show(ui)
            });
            ui.add_space(12.0);
            setting_row(
                ui,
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
            ui.add_space(12.0);
            setting_row(
                ui,
                theme,
                crate::i18n::tr("最大步数"),
                crate::i18n::tr("设为 0 时跟随设置里的「默认最大步数」。"),
                |ui| {
                    let mut steps = form.steps as f32;
                    if Slider::new(&mut steps)
                        .range(0.0, 500.0)
                        .step(1.0)
                        .show(ui)
                        .changed()
                    {
                        form.steps = steps as i64;
                    }
                },
            );
        });
        ui.add_space(12.0);
        section(ui, theme, crate::i18n::tr("人设与描述"), "", |ui| {
            field(ui, theme, crate::i18n::tr("人设"), "", |ui| {
                TextInput::new(&mut form.persona)
                    .accessible_name("人设")
                    .show(ui);
            });
            ui.add_space(12.0);
            field(ui, theme, crate::i18n::tr("描述"), "", |ui| {
                TextInput::new(&mut form.description)
                    .accessible_name("描述")
                    .multiline(4)
                    .show(ui);
            });
        });
        ui.add_space(12.0);
        section(
            ui,
            theme,
            crate::i18n::tr("协作"),
            crate::i18n::tr("开启后，主专家可在任务中按需召集专家团中的其他专家。"),
            |ui| {
                setting_toggle(
                    ui,
                    theme,
                    crate::i18n::tr("启用专家协作"),
                    "",
                    &mut form.can_delegate,
                );
                if form.can_delegate && form.mode != "subagent" {
                    ui.add_space(10.0);
                    let experts: Vec<AgentDto> = self
                        .agents
                        .value()
                        .cloned()
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|a| a.mode == "subagent" && a.id != form.id)
                        .collect();
                    if experts.is_empty() {
                        ui.label(
                            RichText::new(crate::i18n::tr("暂无可协作专家"))
                                .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                                .color(theme.palette.label_quaternary),
                        );
                    } else {
                        ui.horizontal_wrapped(|ui| {
                            for expert in &experts {
                                Badge::new(if expert.name.is_empty() {
                                    expert.id.as_str()
                                } else {
                                    expert.name.as_str()
                                })
                                .bordered(false)
                                .show(ui);
                            }
                        });
                    }
                }
            },
        );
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
                        .accessible_name("工具 ID")
                        .hint(crate::i18n::tr("输入工具 ID"))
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
                ui.add_space(10.0);
                if form.tools.is_empty() {
                    ui.label(
                        RichText::new(crate::i18n::tr("暂无工具"))
                            .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                            .color(theme.palette.label_quaternary),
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
                                            if IconButton::new(Icon::Trash, crate::i18n::tr("删除"))
                                                .size(ControlSize::Small)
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
                        .accessible_name("连接器 ID")
                        .hint("blender")
                        .width(200.0)
                        .show(ui);
                    if Button::primary(crate::i18n::tr("添加连接器"))
                        .show(ui)
                        .clicked()
                    {
                        add_mcp = true;
                    }
                });
                ui.add_space(10.0);
                if form.mcp_servers.is_empty() {
                    ui.label(
                        RichText::new(crate::i18n::tr("暂无连接器"))
                            .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                            .color(theme.palette.label_quaternary),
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
                                            if IconButton::new(Icon::Trash, crate::i18n::tr("删除"))
                                                .size(ControlSize::Small)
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
                    if !form.mcp_servers.contains(&id) {
                        form.mcp_servers.push(id);
                    }
                    self.pending_mcp.clear();
                }
            },
        );
    }

    /// Save the form being created/edited (⌘S or the footer's 保存).
    pub fn save_current(&mut self, ctx: &mut ModuleCtx) -> bool {
        let Some(form) = self.form.clone() else {
            return false;
        };
        self.save(ctx, form);
        ctx.toasts.success(ctx.ctx, crate::i18n::tr("已保存"));
        true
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

fn agent_row(
    ui: &mut egui::Ui,
    theme: &danmo_ui::Theme,
    agent: &AgentDto,
    selected: Option<&str>,
    select: &mut Option<String>,
) {
    let active = selected == Some(agent.id.as_str());
    let title = if agent.name.is_empty() {
        agent.id.as_str()
    } else {
        agent.name.as_str()
    };
    let subtitle = truncate(agent.description.as_str(), 30);
    if list_row(
        ui,
        theme,
        active,
        agent.id.as_str(),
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
                .color(theme.palette.label_quaternary),
        );
        return;
    }
    for (id, name, desc) in items {
        let mut checked = ids.iter().any(|i| i == id);
        egui::Frame::new()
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
                    Checkbox::new(&mut checked, name.as_str()).show(ui);
                    ui.add(
                        egui::Label::new(
                            RichText::new(truncate(desc, 48))
                                .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                                .color(theme.palette.label_quaternary),
                        )
                        .truncate(),
                    );
                });
            });
        let present = ids.iter().any(|i| i == id);
        if checked && !present {
            ids.push(id.clone());
        } else if !checked && present {
            ids.retain(|i| i != id);
        }
        ui.add_space(6.0);
    }
}
