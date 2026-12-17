//! Searchable skill and expert pickers for the product-owned Composer.

use std::collections::{BTreeMap, HashSet};

use danmo_ui::egui::{self, Align, Layout, Modifiers, RichText, ScrollArea};
use danmo_ui::prelude::*;

use crate::api::AgentDto;
use crate::modules::dto::Skill;

#[derive(Default)]
pub struct PickerResult {
    pub picked: Option<String>,
    pub closed: bool,
}

/// A searchable multi-select skill sheet, anchored above the Composer.
pub fn skill_picker(
    ui: &mut egui::Ui,
    skills: &[Skill],
    selected: &[String],
    query: &mut String,
) -> PickerResult {
    let filtered: Vec<&Skill> = skills
        .iter()
        .filter(|skill| {
            let needle = query.trim().to_lowercase();
            needle.is_empty()
                || skill.id.to_lowercase().contains(&needle)
                || skill.name.to_lowercase().contains(&needle)
                || skill.description.to_lowercase().contains(&needle)
        })
        .collect();
    let (active, confirm, mut result) =
        picker_keyboard(ui, "native-skill-picker", query, filtered.len());
    picker_frame(
        ui,
        crate::i18n::tr("技能"),
        query,
        crate::i18n::tr("搜索技能"),
        &mut result,
        |ui, result| {
            if filtered.is_empty() {
                picker_empty(ui, crate::i18n::tr("没有匹配的技能"));
                return;
            }
            ScrollArea::vertical()
                .id_salt("native-composer-skill-options")
                .max_height(198.0)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for (index, skill) in filtered.iter().enumerate() {
                        let name = if skill.name.is_empty() {
                            skill.id.as_str()
                        } else {
                            skill.name.as_str()
                        };
                        let source = match skill.source.as_str() {
                            "filesystem" => crate::i18n::tr("项目"),
                            "both" => crate::i18n::tr("绑定 + 项目"),
                            _ => crate::i18n::tr("已绑定"),
                        };
                        if picker_row(
                            ui,
                            name,
                            source,
                            skill.description.as_str(),
                            index == active,
                            selected.iter().any(|id| id == &skill.id),
                        )
                        .clicked()
                        {
                            result.picked = Some(skill.id.clone());
                        }
                    }
                });
        },
    );
    if confirm && !filtered.is_empty() {
        result.picked = Some(filtered[active.min(filtered.len() - 1)].id.clone());
    }
    result
}

/// Searchable, grouped expert sheet. Selection remains open for multi-summon.
pub fn expert_picker(
    ui: &mut egui::Ui,
    agents: &[AgentDto],
    selected: &HashSet<String>,
    lead_id: &str,
    query: &mut String,
) -> PickerResult {
    let filtered: Vec<&AgentDto> = agents
        .iter()
        .filter(|agent| {
            if agent.mode != "subagent" || agent.id == lead_id {
                return false;
            }
            let needle = query.trim().to_lowercase();
            needle.is_empty()
                || agent.id.to_lowercase().contains(&needle)
                || agent.name.to_lowercase().contains(&needle)
                || agent.description.to_lowercase().contains(&needle)
                || agent.category.to_lowercase().contains(&needle)
        })
        .collect();
    let (active, confirm, mut result) =
        picker_keyboard(ui, "native-expert-picker", query, filtered.len());
    picker_frame(
        ui,
        crate::i18n::tr("专家"),
        query,
        crate::i18n::tr("搜索专家"),
        &mut result,
        |ui, result| {
            if filtered.is_empty() {
                picker_empty(ui, crate::i18n::tr("没有可召唤的专家"));
                return;
            }
            let mut groups: BTreeMap<&str, Vec<&AgentDto>> = BTreeMap::new();
            for agent in &filtered {
                groups
                    .entry(agent.category.as_str())
                    .or_default()
                    .push(agent);
            }
            ScrollArea::vertical()
                .id_salt("native-composer-expert-options")
                .max_height(198.0)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for (category, agents) in groups {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(if category.is_empty() {
                                crate::i18n::tr("其他")
                            } else {
                                category
                            })
                            .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                            .strong()
                            .color(ui.danmo_theme().palette.label_quaternary),
                        );
                        for agent in agents {
                            let index = filtered
                                .iter()
                                .position(|candidate| candidate.id == agent.id)
                                .unwrap_or(0);
                            let name = if agent.name.is_empty() {
                                agent.id.as_str()
                            } else {
                                agent.name.as_str()
                            };
                            let source = if agent.builtin {
                                crate::i18n::tr("内置")
                            } else if agent.source.contains("market") {
                                crate::i18n::tr("市场")
                            } else {
                                crate::i18n::tr("自定义")
                            };
                            if picker_row(
                                ui,
                                name,
                                source,
                                agent.description.as_str(),
                                index == active,
                                selected.contains(&agent.id),
                            )
                            .clicked()
                            {
                                result.picked = Some(agent.id.clone());
                            }
                        }
                    }
                });
        },
    );
    if confirm && !filtered.is_empty() {
        result.picked = Some(filtered[active.min(filtered.len() - 1)].id.clone());
    }
    result
}

fn picker_keyboard(
    ui: &mut egui::Ui,
    key: &'static str,
    query: &str,
    count: usize,
) -> (usize, bool, PickerResult) {
    let id = ui.make_persistent_id(key);
    let mut state: (String, usize) = ui.data(|data| data.get_temp(id)).unwrap_or_default();
    if state.0 != query {
        state = (query.to_owned(), 0);
    }
    if count > 0 {
        if ui.input_mut(|input| input.consume_key(Modifiers::NONE, egui::Key::ArrowDown)) {
            state.1 = (state.1 + 1) % count;
        }
        if ui.input_mut(|input| input.consume_key(Modifiers::NONE, egui::Key::ArrowUp)) {
            state.1 = (state.1 + count - 1) % count;
        }
    }
    let confirm =
        count > 0 && ui.input_mut(|input| input.consume_key(Modifiers::NONE, egui::Key::Enter));
    let closed = ui.input_mut(|input| input.consume_key(Modifiers::NONE, egui::Key::Escape));
    ui.data_mut(|data| data.insert_temp(id, state.clone()));
    (
        state.1.min(count.saturating_sub(1)),
        confirm,
        PickerResult {
            picked: None,
            closed,
        },
    )
}

fn picker_frame(
    ui: &mut egui::Ui,
    title: &str,
    query: &mut String,
    search_label: &str,
    result: &mut PickerResult,
    content: impl FnOnce(&mut egui::Ui, &mut PickerResult),
) {
    let theme = ui.danmo_theme();
    let pane = WorkspacePane::new()
        .floating(true)
        .fill(theme.palette.bg_base)
        .padding(12, 10)
        .margin(0, 0)
        .frame(&theme)
        .show(ui, |ui| {
            ui.set_width(ui.available_width().min(720.0));
            // Fixed frame height: skill and expert popovers must match even
            // when one list is short and the other scrolls.
            ui.set_min_height(300.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(title)
                        .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Nav))
                        .strong()
                        .color(theme.palette.label_primary),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if IconButton::new(Icon::Close, crate::i18n::tr("关闭"))
                        .size(ControlSize::Small)
                        .show(ui)
                        .clicked()
                    {
                        result.closed = true;
                    }
                });
            });
            ui.add_space(6.0);
            picker_search(ui, query, search_label);
            ui.add_space(4.0);
            content(ui, result);
        });
    danmo_ui::widgets::layout::elevation_lit_top(ui, pane.response.rect, theme.radius.card, &theme);
}

fn picker_empty(ui: &mut egui::Ui, label: &str) {
    ui.add_space(18.0);
    ui.vertical_centered(|ui| {
        ui.label(
            RichText::new(label)
                .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                .color(ui.danmo_theme().palette.label_tertiary),
        );
    });
    ui.add_space(18.0);
}

fn picker_row(
    ui: &mut egui::Ui,
    name: &str,
    source: &str,
    description: &str,
    active: bool,
    selected: bool,
) -> egui::Response {
    // Keyboard-active row gets a subtle neutral wash (Web is-active); only an
    // actually selected row gets the selected accent bar and 已选 badge.
    if active && !selected && ui.is_enabled() {
        let height = if description.is_empty() { 28.0 } else { 44.0 };
        let rect =
            egui::Rect::from_min_size(ui.cursor().min, egui::vec2(ui.available_width(), height));
        let theme = ui.danmo_theme();
        ui.painter().rect_filled(
            rect,
            egui::CornerRadius::same(theme.radius.button),
            theme.palette.row_active,
        );
    }
    let mut row = ListRow::new(name)
        .badge(source, Tone::Neutral)
        .selected(selected);
    if !description.is_empty() {
        row = row.subtitle(description);
    }
    if selected {
        row = row.trailing(crate::i18n::tr("已选"));
    }
    let response = row.show(ui);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, true, selected, name.to_owned())
    });
    response
}

fn picker_search(ui: &mut egui::Ui, query: &mut String, label: &str) {
    TextInput::new(query)
        .id_salt(label)
        .placeholder(label)
        .accessible_name(label)
        .icon(Icon::Search)
        .show(ui);
}
