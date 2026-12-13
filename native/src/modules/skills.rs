//! Skills (技能库): master-detail list + editor, mirroring the Web view.

use danmo_ui::egui::{self, RichText, ScrollArea};
use danmo_ui::prelude::*;

use super::dto::Skill;
use super::{
    bottom_bar, detail_empty, detail_header, group_label, list_header, list_row, page_shell,
    section, setting_row, split_page, Module, ModuleCtx, Remote,
};

#[derive(Default)]
pub struct SkillsModule {
    skills: Remote<Vec<Skill>>,
    selected: Option<String>,
    form: Option<Skill>,
    market_tab: bool,
    market: Remote<crate::api::MarketCatalogDto>,
    filter: String,
}

impl SkillsModule {
    pub fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut ModuleCtx) -> bool {
        if !ctx.network {
            self.seed_demo();
        }
        ctx.load(&mut self.skills, |api| api.get_json("/skills"));
        let all = self.skills.value().cloned().unwrap_or_default();
        let filter = self.filter.trim().to_lowercase();
        let items: Vec<Skill> = all
            .iter()
            .filter(|s| {
                filter.is_empty()
                    || s.id.to_lowercase().contains(&filter)
                    || s.name.to_lowercase().contains(&filter)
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
        let mut refresh = false;
        let mut market = self.market_tab;
        let mut filter_input = self.filter.clone();
        let back = std::cell::Cell::new(false);
        let theme = ctx.theme;
        page_shell(
            ui,
            theme,
            Module::Skills.icon(),
            crate::i18n::tr("技能库"),
            crate::i18n::tr("用 SKILL.md 教 Agent 新的做事方法；内置技能只读，用户技能可编辑。"),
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
                    "native-skills-split",
                    |ui| {
                        let tabs = [
                            (false, crate::i18n::tr("本地")),
                            (true, crate::i18n::tr("市场")),
                        ];
                        Segmented::new("native-skills-source", &mut market, &tabs)
                            .full_width(true)
                            .show(ui);
                        ui.add_space(10.0);
                        new_request |= list_header(
                            ui,
                            theme,
                            crate::i18n::tr("技能"),
                            items.len(),
                            Some("新建技能"),
                        );
                        TextInput::new(&mut filter_input)
                            .accessible_name("搜索技能")
                            .hint("搜索技能")
                            .icon(Icon::Search)
                            .show(ui);
                        ui.add_space(6.0);
                        if items.is_empty() {
                            super::list_empty(ui, theme, crate::i18n::tr("还没有技能"));
                        }
                        ScrollArea::vertical()
                            .id_salt("native-skills-list")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                let builtin: Vec<&Skill> =
                                    items.iter().filter(|s| s.builtin).collect();
                                let user: Vec<&Skill> =
                                    items.iter().filter(|s| !s.builtin).collect();
                                for (label, group) in [
                                    (crate::i18n::tr("内置技能"), builtin),
                                    (crate::i18n::tr("用户技能"), user),
                                ] {
                                    if group.is_empty() {
                                        continue;
                                    }
                                    group_label(ui, theme, label);
                                    for item in group {
                                        let active =
                                            selected_id.as_deref() == Some(item.id.as_str());
                                        let subtitle = if item.name == item.id {
                                            item.description.as_str()
                                        } else {
                                            item.name.as_str()
                                        };
                                        if list_row(
                                            ui,
                                            theme,
                                            active,
                                            item.id.as_str(),
                                            item.id.as_str(),
                                            subtitle,
                                            None,
                                        )
                                        .clicked()
                                        {
                                            select = Some(item.id.clone());
                                        }
                                    }
                                }
                            });
                    },
                    |ui| {
                        if self.market_tab {
                            super::market_pane(ui, ctx, &mut self.market, "skill");
                        } else {
                            self.detail(ui, ctx);
                        }
                    },
                );
            },
        );
        self.market_tab = market;
        self.filter = filter_input;
        if refresh {
            self.skills.reset();
        }
        if new_request {
            self.selected = None;
            self.form = Some(Skill {
                source: "user".to_owned(),
                ..Default::default()
            });
        }
        if let Some(id) = select {
            self.selected = Some(id.clone());
            self.form = all.iter().find(|s| s.id == id).cloned();
        }
        back.get()
    }

    fn detail(&mut self, ui: &mut egui::Ui, ctx: &mut ModuleCtx) {
        let theme = ctx.theme;
        let Some(mut form) = self.form.clone() else {
            detail_empty(ui, theme, Icon::Star, crate::i18n::tr("选择技能"));
            return;
        };
        let mut save = false;
        let mut delete = false;
        let can_delete = self.selected.as_deref() == Some(form.id.as_str()) && !form.id.is_empty();
        let title = if form.id.is_empty() {
            crate::i18n::tr("新建技能").to_owned()
        } else {
            form.id.clone()
        };
        let avatar = title.clone();
        detail_header(
            ui,
            theme,
            avatar.as_str(),
            title.as_str(),
            |ui| {
                Badge::new(if form.builtin {
                    crate::i18n::tr("内置")
                } else {
                    crate::i18n::tr("用户")
                })
                .bordered(false)
                .show(ui);
                if !form.name.is_empty() && form.name != form.id {
                    ui.label(
                        RichText::new(form.name.as_str())
                            .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                            .color(theme.palette.label_tertiary),
                    );
                }
            },
            |_| {},
        );
        ScrollArea::vertical()
            .id_salt("native-skill-detail")
            .auto_shrink([false, false])
            .max_height(ui.available_height() - 64.0)
            .show(ui, |ui| {
                section(ui, theme, crate::i18n::tr("基本信息"), "", |ui| {
                    setting_row(
                        ui,
                        theme,
                        "ID",
                        "技能的唯一标识，Agent 用它调用。",
                        |ui| TextInput::new(&mut form.id).accessible_name("ID").show(ui),
                    );
                    ui.add_space(12.0);
                    setting_row(ui, theme, crate::i18n::tr("名称"), "", |ui| {
                        TextInput::new(&mut form.name)
                            .accessible_name("名称")
                            .show(ui)
                    });
                    ui.add_space(12.0);
                    setting_row(
                        ui,
                        theme,
                        crate::i18n::tr("描述"),
                        "一句话说明它什么时候该用。",
                        |ui| {
                            TextInput::new(&mut form.description)
                                .accessible_name("描述")
                                .show(ui)
                        },
                    );
                });
                ui.add_space(12.0);
                section(
                    ui,
                    theme,
                    "SKILL.md",
                    "技能正文，支持 Markdown。",
                    |ui| {
                        TextInput::new(&mut form.body)
                            .accessible_name("SKILL.md")
                            .multiline(14)
                            .show(ui);
                    },
                );
                ui.add_space(12.0);
                if can_delete {
                    crate::modules::danger_zone(
                        ui,
                        theme,
                        crate::i18n::tr("危险操作"),
                        crate::i18n::tr("删除该技能后无法恢复。"),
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
        });
        let id = form.id.clone();
        self.form = Some(form.clone());
        if save {
            self.save_current(ctx);
        }
        if delete && !id.is_empty() {
            if ctx.network {
                let _ = ctx.api.delete_skill(&id);
                self.skills.reset();
            } else if let Some(items) = self.skills.value().cloned() {
                let kept: Vec<Skill> = items.into_iter().filter(|s| s.id != id).collect();
                self.skills.set(kept);
            }
            self.form = None;
            self.selected = None;
        }
    }

    /// Save the skill being created/edited (⌘S or the footer's 保存).
    pub fn save_current(&mut self, ctx: &mut ModuleCtx) -> bool {
        let Some(form) = self.form.clone() else {
            return false;
        };
        let id = form.id.clone();
        if ctx.network {
            let _ = ctx.api.save_skill(
                if id.is_empty() { None } else { Some(&id) },
                &form.name,
                &form.description,
                &form.body,
            );
            self.skills.reset();
        } else if let Some(items) = self.skills.value().cloned() {
            let mut kept = items;
            if let Some(item) = kept.iter_mut().find(|s| s.id == id) {
                *item = form.clone();
            } else {
                kept.push(form.clone());
            }
            self.skills.set(kept);
        }
        self.selected = Some(id.clone());
        ctx.toasts.success(ctx.ctx, crate::i18n::tr("已保存"));
        true
    }

    fn seed_demo(&mut self) {
        if self.skills.value().is_some() {
            return;
        }
        self.skills.set(vec![
            Skill {
                id: "brainstorming".to_owned(),
                name: "brainstorming".to_owned(),
                description: "Clarify intent before building.".to_owned(),
                builtin: true,
                source: "builtin".to_owned(),
                body: "# Brainstorming\n\n先问清目标，再给方案。".to_owned(),
                ..Default::default()
            },
            Skill {
                id: "white-model-previz".to_owned(),
                name: "white-model-previz".to_owned(),
                description: "Blender blockout previz.".to_owned(),
                builtin: true,
                source: "builtin".to_owned(),
                body: "# 白模预演".to_owned(),
                ..Default::default()
            },
        ]);
    }
}
