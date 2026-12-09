//! Skills (技能库): master-detail list + editor, mirroring the Web view.

use danmo_ui::egui::{self, Margin, RichText, ScrollArea};
use danmo_ui::prelude::*;

use super::dto::Skill;
use super::{avatar, bottom_bar, field_label, split_page, ModuleCtx, Remote};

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
    pub fn ui(&mut self, ui: &mut egui::Ui, ctx: &ModuleCtx) {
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
        let mut market = self.market_tab;
        let mut filter_input = self.filter.clone();
        split_page(
            ui,
            "native-skills-split",
            |ui| {
                ui.label(
                    RichText::new(crate::i18n::tr("技能库"))
                        .size(14.0)
                        .strong()
                        .color(ctx.theme.palette.label_primary),
                );
                ui.add_space(8.0);
                let tabs = [(false, "本地"), (true, "市场")];
                Segmented::new("native-skills-source", &mut market, &tabs)
                    .full_width(true)
                    .show(ui);
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(crate::i18n::tr("技能"))
                            .size(11.0)
                            .color(ctx.theme.palette.label_tertiary),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if IconButton::new(Icon::Plus, "新建技能")
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                        {
                            new_request = true;
                        }
                    });
                });
                ui.add_space(4.0);
                TextInput::new(&mut filter_input)
                    .accessible_name("搜索技能")
                    .hint("搜索技能")
                    .icon(Icon::Search)
                    .show(ui);
                ui.add_space(6.0);
                ScrollArea::vertical()
                    .id_salt("native-skills-list")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let builtin: Vec<&Skill> = items.iter().filter(|s| s.builtin).collect();
                        let user: Vec<&Skill> = items.iter().filter(|s| !s.builtin).collect();
                        for (label, group) in [("内置技能", builtin), ("用户技能", user)] {
                            if group.is_empty() {
                                continue;
                            }
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(label)
                                    .size(11.0)
                                    .color(ctx.theme.palette.label_tertiary),
                            );
                            ui.add_space(4.0);
                            for item in group {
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
                                            avatar(ui, ctx.theme, &item.id);
                                            ui.label(
                                                RichText::new(item.id.as_str())
                                                    .size(12.0)
                                                    .color(ctx.theme.palette.label_primary),
                                            );
                                        });
                                    })
                                    .response
                                    .interact(egui::Sense::click());
                                let row_label = item.id.clone();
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
        self.market_tab = market;
        self.filter = filter_input;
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
    }

    fn detail(&mut self, ui: &mut egui::Ui, ctx: &ModuleCtx) {
        let theme = ctx.theme;
        let Some(mut form) = self.form.clone() else {
            ui.add_space(80.0);
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new(crate::i18n::tr("选择技能"))
                        .size(13.0)
                        .color(theme.palette.label_tertiary),
                );
            });
            return;
        };
        let mut save = false;
        let mut delete = false;
        ui.add_space(12.0);
        ui.horizontal_top(|ui| {
            ui.add_space(16.0);
            ui.vertical(|ui| {
                ui.set_max_width(ui.available_width() - 32.0);
                ui.label(
                    RichText::new(if form.id.is_empty() {
                        "新建技能"
                    } else {
                        form.id.as_str()
                    })
                    .size(18.0)
                    .strong()
                    .color(theme.palette.label_primary),
                );
                ui.add_space(4.0);
                Badge::new(if form.builtin { "内置" } else { "用户" })
                    .bordered(false)
                    .show(ui);
                ui.add_space(12.0);
                ScrollArea::vertical()
                    .id_salt("native-skill-detail")
                    .auto_shrink([false, false])
                    .max_height(ui.available_height() - 60.0)
                    .show(ui, |ui| {
                        ui.columns(2, |cols| {
                            field_label(&mut cols[0], theme, "ID");
                            TextInput::new(&mut form.id)
                                .accessible_name("ID")
                                .show(&mut cols[0]);
                            field_label(&mut cols[1], theme, crate::i18n::tr("名称"));
                            TextInput::new(&mut form.name)
                                .accessible_name("名称")
                                .show(&mut cols[1]);
                        });
                        ui.add_space(10.0);
                        field_label(ui, theme, crate::i18n::tr("描述"));
                        TextInput::new(&mut form.description)
                            .accessible_name("描述")
                            .multiline(3)
                            .show(ui);
                        ui.add_space(10.0);
                        field_label(ui, theme, "SKILL.md");
                        TextInput::new(&mut form.body)
                            .accessible_name("SKILL.md")
                            .multiline(14)
                            .show(ui);
                    });
                bottom_bar(ui, theme, "⌘S 保存", |ui| {
                    if Button::primary(crate::i18n::tr("保存")).show(ui).clicked() {
                        save = true;
                    }
                    if Button::danger(crate::i18n::tr("删除")).show(ui).clicked() {
                        delete = true;
                    }
                });
            });
        });
        let id = form.id.clone();
        self.form = Some(form.clone());
        if save {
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
