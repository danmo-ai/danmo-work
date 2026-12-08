//! Skills module: installed skills from `/skills`.

use std::collections::HashSet;

use danmo_ui::egui::{self, RichText, ScrollArea};
use danmo_ui::markdown::MarkdownView;
use danmo_ui::prelude::*;

use super::dto::Skill;
use super::{empty_block, error_block, loading_block, page_header, source_tone, ModuleCtx, Remote};

#[derive(Default)]
pub struct SkillsModule {
    skills: Remote<Vec<Skill>>,
    filter: String,
    expanded: HashSet<String>,
}

impl SkillsModule {
    pub fn ui(&mut self, ui: &mut egui::Ui, ctx: &ModuleCtx) {
        let refresh = page_header(
            ui,
            ctx.theme,
            "技能",
            "技能来自 GET /skills，包含内置、市场与用户自定义。",
        );
        if refresh {
            self.skills.reset();
        }
        if !ctx.network {
            self.seed_demo();
        }
        ctx.load(&mut self.skills, |api| api.get_json("/skills"));

        TextInput::new(&mut self.filter)
            .hint("搜索技能")
            .icon(Icon::Search)
            .accessible_name("搜索技能")
            .show(ui);
        ui.add_space(8.0);

        ScrollArea::vertical()
            .id_salt("native-skills-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if let Some(error) = self.skills.error().cloned() {
                    error_block(ui, error.as_str());
                    return;
                }
                let Some(skills) = self.skills.value().cloned() else {
                    if self.skills.loading() {
                        loading_block(ui);
                    }
                    return;
                };
                let filter = self.filter.trim().to_lowercase();
                let visible: Vec<&Skill> = skills
                    .iter()
                    .filter(|skill| {
                        filter.is_empty()
                            || skill.name.to_lowercase().contains(&filter)
                            || skill.description.to_lowercase().contains(&filter)
                            || skill.id.to_lowercase().contains(&filter)
                    })
                    .collect();
                if visible.is_empty() {
                    empty_block(
                        ui,
                        Icon::Grid,
                        "没有匹配的技能",
                        "换个关键字，或在 Web 技能页安装。",
                    );
                    return;
                }
                ui.horizontal(|ui| {
                    Badge::new(format!("{} 个", visible.len())).show(ui);
                });
                ui.add_space(6.0);
                for skill in visible {
                    let expanded = self.expanded.contains(&skill.id);
                    let theme = ctx.theme;
                    let response = egui::Frame::new()
                        .fill(theme.palette.surface_inset)
                        .corner_radius(egui::CornerRadius::same(theme.radius.card))
                        .inner_margin(egui::Margin::symmetric(12, 10))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(skill.name.as_str())
                                        .size(13.0)
                                        .strong()
                                        .color(theme.palette.label_primary),
                                );
                                if !skill.source.is_empty() {
                                    Badge::new(skill.source.as_str())
                                        .tone(source_tone(skill.source.as_str()))
                                        .bordered(false)
                                        .show(ui);
                                }
                                if skill.builtin {
                                    Badge::new("内置").bordered(false).show(ui);
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        let icon = if expanded {
                                            Icon::ChevronDown
                                        } else {
                                            Icon::ChevronRight
                                        };
                                        icon.paint(
                                            ui.painter(),
                                            egui::Rect::from_min_size(
                                                ui.cursor().min,
                                                egui::Vec2::splat(12.0),
                                            ),
                                            theme.palette.label_quaternary,
                                        );
                                    },
                                );
                            });
                            if !skill.description.is_empty() {
                                ui.label(
                                    RichText::new(skill.description.as_str())
                                        .size(11.0)
                                        .color(theme.palette.label_tertiary),
                                );
                            }
                            if expanded && !skill.body.trim().is_empty() {
                                ui.add_space(8.0);
                                ui.separator();
                                ui.add_space(8.0);
                                let mut markdown =
                                    MarkdownView::new(skill.body.clone()).selectable(true);
                                markdown.show(ui);
                            }
                        })
                        .response
                        .interact(egui::Sense::click());
                    if response.clicked() && !self.expanded.remove(&skill.id) {
                        self.expanded.insert(skill.id.clone());
                    }
                    ui.add_space(6.0);
                }
            });
    }

    fn seed_demo(&mut self) {
        if self.skills.value().is_some() {
            return;
        }
        self.skills.set(vec![
            Skill {
                id: "brainstorming".to_owned(),
                name: "brainstorming".to_owned(),
                description: "在动手前澄清意图、需求与设计。".to_owned(),
                source: "builtin".to_owned(),
                builtin: true,
                license: "MIT".to_owned(),
                body: "# Brainstorming\n\n先问清目标，再给方案。".to_owned(),
                ..Default::default()
            },
            Skill {
                id: "white-model-previz".to_owned(),
                name: "white-model-previz".to_owned(),
                description: "分镜驱动的 Blender 白模预演。".to_owned(),
                source: "market".to_owned(),
                body: "# 白模预演\n\n1. 读分镜\n2. 摆机位\n3. 渲预览".to_owned(),
                ..Default::default()
            },
        ]);
    }
}
