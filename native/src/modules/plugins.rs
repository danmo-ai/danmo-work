//! Plugins (插件): master-detail list + metadata pane, mirroring the Web view.

use danmo_ui::egui::{self, RichText, ScrollArea};
use danmo_ui::prelude::*;

use super::dto::Plugin;
use super::{
    bottom_bar, detail_empty, detail_header, group_label, info_row, list_row, one_line,
    page_shell_split, section, split_page, Module, ModuleCtx, Remote,
};

#[derive(Default)]
pub struct PluginsModule {
    plugins: Remote<Vec<Plugin>>,
    selected: Option<String>,
    market_tab: bool,
    market: Remote<crate::api::MarketCatalogDto>,
    market_sources: Remote<Vec<crate::api::MarketSourceDto>>,
    market_selected: Option<String>,
    pending_market_id: Option<String>,
    market_refresh: bool,
    market_ui: super::MarketUiState,
    confirm_uninstall: bool,
    connectors_dirty: bool,
}

impl PluginsModule {
    pub fn take_connectors_dirty(&mut self) -> bool {
        std::mem::take(&mut self.connectors_dirty)
    }

    pub fn focus_market(&mut self, id: Option<&str>) {
        self.market_tab = true;
        self.pending_market_id = id.map(str::to_owned);
        if id.is_none() {
            self.market_selected = None;
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut ModuleCtx) -> bool {
        if !ctx.network {
            self.seed_demo();
            if self.market.value().is_none() {
                self.market.set(super::demo_market("plugin"));
            }
            if self.market_sources.value().is_none() {
                self.market_sources.set(super::demo_market_sources());
            }
        }
        ctx.load(&mut self.plugins, |api| api.get_json("/plugins"));
        if self.market_tab {
            let force_refresh = std::mem::take(&mut self.market_refresh);
            ctx.load(&mut self.market, move |api| {
                if force_refresh {
                    api.market_catalog_refresh()
                } else {
                    api.market_catalog()
                }
            });
            ctx.load(&mut self.market_sources, |api| api.market_sources());
        }
        let mut items = self.plugins.value().cloned().unwrap_or_default();
        // Rust uses BetterOffice; hide retired ArtCraft and web document plugins.
        items.retain(|plugin| !matches!(plugin.name.as_str(), "artcraft" | "document"));
        items.sort_by_key(|plugin| plugin.name.to_lowercase());
        if self
            .selected
            .as_deref()
            .is_none_or(|name| !items.iter().any(|p| p.name == name))
        {
            self.selected = items.first().map(|p| p.name.clone());
        }
        let selected = self.selected.clone();
        let market_loading = self.market.loading();
        let market_error = self.market.error().cloned();
        let market_catalog = self.market.value().cloned().unwrap_or_default();
        let market_sources = self.market_sources.value().cloned().unwrap_or_default();
        let market_warnings = market_catalog.warnings.clone();
        let market_log = self.market_ui.log.clone();
        let market_items = if self.market_tab {
            super::market_items(Some(&market_catalog), "plugin")
        } else {
            Vec::new()
        };
        if let Some(id) = self.pending_market_id.clone() {
            if let Some(item) = market_items.iter().find(|item| item.id == id) {
                self.market_selected = Some(format!("{}:{}", item.source_id, item.id));
                self.pending_market_id = None;
            } else if !market_loading && self.market.value().is_some() {
                self.pending_market_id = None;
            }
        }
        let mut market_selected = self.market_selected.clone();
        let right_market_selected = market_selected.clone();
        let mut market_action = None;
        let mut market_refresh = false;
        let mut select: Option<String> = None;
        let mut refresh = false;
        let mut uninstall = false;
        let mut market = self.market_tab;
        let back = std::cell::Cell::new(false);
        let theme = ctx.theme;
        page_shell_split(
            ui,
            theme,
            Module::Plugins.icon(),
            crate::i18n::tr("插件"),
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
                    "native-plugins-split",
                    |ui| {
                        let tabs = [
                            (false, crate::i18n::tr("本地")),
                            (true, crate::i18n::tr("市场")),
                        ];
                        Segmented::new("native-plugins-source", &mut market, &tabs)
                            .full_width(true)
                            .show(ui);
                        ui.add_space(8.0);
                        if market {
                            let empty = market_error
                                .clone()
                                .filter(|error| !error.is_empty())
                                .or_else(|| market_warnings.first().cloned())
                                .unwrap_or_else(|| {
                                    crate::i18n::tr("暂无市场条目（请检查 market.sources 或网络）")
                                        .to_owned()
                                });
                            market_refresh |= super::market_rail(
                                ui,
                                theme,
                                &market_items,
                                &mut market_selected,
                                market_loading,
                                empty.as_str(),
                            );
                        } else {
                            if items.is_empty() {
                                super::list_empty(ui, theme, crate::i18n::tr("还没有插件"));
                            }
                            ScrollArea::vertical()
                                .id_salt("native-plugins-list")
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    let builtin: Vec<&Plugin> = items
                                        .iter()
                                        .filter(|plugin| plugin_is_builtin(plugin))
                                        .collect();
                                    let market_plugins: Vec<&Plugin> = items
                                        .iter()
                                        .filter(|plugin| {
                                            !plugin_is_builtin(plugin)
                                                && !plugin.market_source.is_empty()
                                        })
                                        .collect();
                                    let local: Vec<&Plugin> = items
                                        .iter()
                                        .filter(|plugin| {
                                            !plugin_is_builtin(plugin)
                                                && plugin.market_source.is_empty()
                                        })
                                        .collect();
                                    for (label, group) in [
                                        (crate::i18n::tr("内置插件"), builtin),
                                        (crate::i18n::tr("市场插件"), market_plugins),
                                        (crate::i18n::tr("本地插件"), local),
                                    ] {
                                        if group.is_empty() {
                                            continue;
                                        }
                                        group_label(ui, theme, label);
                                        for item in group {
                                            let active =
                                                selected.as_deref() == Some(item.name.as_str());
                                            let subtitle = plugin_row_subtitle(item);
                                            if list_row(
                                                ui,
                                                theme,
                                                active,
                                                item.name.as_str(),
                                                item.name.as_str(),
                                                subtitle.as_str(),
                                                None,
                                            )
                                            .clicked()
                                            {
                                                select = Some(item.name.clone());
                                            }
                                        }
                                    }
                                });
                        }
                    },
                    |ui| {
                        if self.market_tab {
                            let selected = right_market_selected.as_ref().and_then(|key| {
                                market_items
                                    .iter()
                                    .find(|item| format!("{}:{}", item.source_id, item.id) == *key)
                            });
                            market_action = super::market_detail(
                                ui,
                                theme,
                                selected,
                                "plugin",
                                &market_sources,
                                &market_warnings,
                                market_log.as_ref(),
                            );
                            return;
                        }
                        let Some(plugin) = items
                            .iter()
                            .find(|p| Some(p.name.as_str()) == selected.as_deref())
                        else {
                            detail_empty(ui, theme, Icon::Folder, crate::i18n::tr("选择插件"));
                            return;
                        };
                        detail_header(
                            ui,
                            theme,
                            plugin.name.as_str(),
                            plugin.name.as_str(),
                            |ui| {
                                Badge::new(format!(
                                    "v{}",
                                    if plugin.version.is_empty() {
                                        "0.0.0"
                                    } else {
                                        plugin.version.as_str()
                                    }
                                ))
                                .bordered(false)
                                .show(ui);
                                Badge::new(plugin_source_label(plugin))
                                    .tone(if plugin.builtin {
                                        Tone::Neutral
                                    } else {
                                        Tone::Accent
                                    })
                                    .bordered(false)
                                    .show(ui);
                            },
                            |_| {},
                        );
                        ScrollArea::vertical()
                            .id_salt("native-plugin-detail")
                            .auto_shrink([false, false])
                            .max_height(
                                (ui.available_height() - if plugin.builtin { 0.0 } else { 64.0 })
                                    .max(120.0),
                            )
                            .show(ui, |ui| {
                                section(ui, theme, crate::i18n::tr("基本信息"), "", |ui| {
                                    info_row(
                                        ui,
                                        theme,
                                        crate::i18n::tr("版本"),
                                        dash(plugin.version.as_str()),
                                    );
                                    ui.add_space(8.0);
                                    info_row(
                                        ui,
                                        theme,
                                        crate::i18n::tr("来源"),
                                        plugin_source_label(plugin),
                                    );
                                    ui.add_space(8.0);
                                    info_row(
                                        ui,
                                        theme,
                                        crate::i18n::tr("作者"),
                                        dash(plugin.author.name.as_str()),
                                    );
                                    ui.add_space(8.0);
                                    info_row(
                                        ui,
                                        theme,
                                        crate::i18n::tr("许可"),
                                        dash(plugin.license.as_str()),
                                    );
                                    if !plugin.homepage.is_empty() {
                                        ui.add_space(8.0);
                                        info_row(
                                            ui,
                                            theme,
                                            crate::i18n::tr("主页"),
                                            &plugin.homepage,
                                        );
                                    }
                                    if !plugin.repository.is_empty() {
                                        ui.add_space(8.0);
                                        info_row(
                                            ui,
                                            theme,
                                            crate::i18n::tr("仓库"),
                                            &plugin.repository,
                                        );
                                    }
                                    ui.add_space(8.0);
                                    info_row(
                                        ui,
                                        theme,
                                        crate::i18n::tr("安装时间"),
                                        &format_timestamp(plugin.installed_at.as_str()),
                                    );
                                });
                                ui.add_space(12.0);
                                section(ui, theme, crate::i18n::tr("描述"), "", |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(dash(plugin.description.as_str()))
                                                .font(
                                                    danmo_ui::theme(ui.ctx())
                                                        .font_id(TextRole::Nav),
                                                )
                                                .color(theme.palette.label_secondary),
                                        )
                                        .wrap(),
                                    );
                                    if !plugin.keywords.is_empty() {
                                        ui.add_space(8.0);
                                        ui.horizontal_wrapped(|ui| {
                                            for keyword in &plugin.keywords {
                                                Badge::new(keyword.as_str())
                                                    .bordered(false)
                                                    .show(ui);
                                            }
                                        });
                                    }
                                });
                                let has_components = !plugin.components.skills.is_empty()
                                    || !plugin.components.experts.is_empty()
                                    || !plugin.components.mcp.is_empty()
                                    || !plugin.components.knowledge.is_empty()
                                    || !plugin.components.workbenches.is_empty();
                                if has_components {
                                    ui.add_space(12.0);
                                    section(
                                        ui,
                                        theme,
                                        crate::i18n::tr("组件"),
                                        crate::i18n::tr(
                                            "这个插件带来的技能、专家、连接器和知识库。",
                                        ),
                                        |ui| {
                                            for (label, names) in [
                                                (
                                                    crate::i18n::tr("技能"),
                                                    &plugin.components.skills,
                                                ),
                                                (
                                                    crate::i18n::tr("专家"),
                                                    &plugin.components.experts,
                                                ),
                                                (crate::i18n::tr("连接器"), &plugin.components.mcp),
                                                (
                                                    crate::i18n::tr("知识库"),
                                                    &plugin.components.knowledge,
                                                ),
                                            ] {
                                                if names.is_empty() {
                                                    continue;
                                                }
                                                ui.horizontal(|ui| {
                                                    ui.add_sized(
                                                        egui::Vec2::new(72.0, 18.0),
                                                        egui::Label::new(
                                                            RichText::new(label)
                                                                .font(
                                                                    danmo_ui::theme(ui.ctx())
                                                                        .font_id(TextRole::Caption),
                                                                )
                                                                .color(
                                                                    theme.palette.label_tertiary,
                                                                ),
                                                        ),
                                                    );
                                                    ui.horizontal_wrapped(|ui| {
                                                        for name in names {
                                                            Badge::new(name.as_str())
                                                                .bordered(false)
                                                                .show(ui);
                                                        }
                                                    });
                                                });
                                                ui.add_space(8.0);
                                            }
                                            if !plugin.components.workbenches.is_empty() {
                                                ui.horizontal_wrapped(|ui| {
                                                    ui.label(
                                                        RichText::new(crate::i18n::tr("工作台"))
                                                            .font(theme.font_id(TextRole::Caption))
                                                            .color(theme.palette.label_tertiary),
                                                    );
                                                    for workbench in &plugin.components.workbenches
                                                    {
                                                        Badge::new(workbench.name.as_str())
                                                            .tone(Tone::Accent)
                                                            .bordered(false)
                                                            .show(ui);
                                                    }
                                                });
                                            }
                                        },
                                    );
                                }
                            });
                        if !plugin.builtin {
                            bottom_bar(ui, theme, None, |ui| {
                                if Button::danger(crate::i18n::tr("卸载"))
                                    .icon(Icon::Trash)
                                    .show(ui)
                                    .clicked()
                                {
                                    uninstall = true;
                                }
                            });
                        }
                    },
                );
            },
        );
        self.market_tab = market;
        if self.market_selected != market_selected {
            self.market_selected = market_selected;
            self.market_ui.log = None;
        }
        if market_refresh {
            self.market.reset();
            self.market_refresh = true;
        }
        if let Some(action) = market_action {
            match action {
                super::MarketAction::Install {
                    source_id,
                    id,
                    name,
                    overwrite,
                } => {
                    if self
                        .market_ui
                        .install(ctx, "plugin", &source_id, &id, &name, overwrite)
                    {
                        self.plugins.reset();
                        self.market.reset();
                        self.market_refresh = true;
                        self.connectors_dirty = true;
                    }
                }
                super::MarketAction::Uninstall {
                    id,
                    name,
                    source_id,
                    has_uninstall_deps,
                } => {
                    self.market_ui.request_uninstall(
                        "plugin",
                        &id,
                        &name,
                        &source_id,
                        has_uninstall_deps,
                    );
                }
                super::MarketAction::ViewInstalled { .. } => {}
                super::MarketAction::CloseLog => self.market_ui.log = None,
            }
        }
        if self.market_ui.confirm_uninstall(ui, ctx) {
            self.plugins.reset();
            self.market.reset();
            self.market_refresh = true;
            self.connectors_dirty = true;
        }
        if refresh {
            self.plugins.reset();
        }
        if let Some(name) = select {
            self.selected = Some(name);
        }
        if uninstall {
            self.confirm_uninstall = true;
        }
        if self.confirm_uninstall {
            let mut open = true;
            let name = selected.clone().unwrap_or_default();
            let message = format!(
                "{} {}",
                crate::i18n::tr("卸载后，这个插件带来的技能、专家和连接器会一并移除："),
                name
            );
            if danmo_ui::widgets::confirm(
                ctx.ctx,
                "native-plugin-uninstall",
                &mut open,
                crate::i18n::tr("卸载插件"),
                message.as_str(),
                crate::i18n::tr("确认卸载"),
                crate::i18n::tr("取消"),
                true,
            ) {
                if ctx.network {
                    if let Err(error) = ctx.api.uninstall_market_item("plugin", &name) {
                        ctx.toasts.danger(ctx.ctx, error.as_str());
                    } else {
                        ctx.toasts.success(ctx.ctx, crate::i18n::tr("已卸载"));
                        self.connectors_dirty = true;
                    }
                }
                self.plugins.reset();
                self.selected = None;
                self.confirm_uninstall = false;
            } else if !open {
                self.confirm_uninstall = false;
            }
        }
        back.get()
    }

    fn seed_demo(&mut self) {
        if self.plugins.value().is_some() {
            return;
        }
        self.plugins.set(vec![
            Plugin {
                name: "browser".to_owned(),
                version: "1.0.0".to_owned(),
                description: "Interactive browser expert: sticky browser_* tools + operator skill."
                    .to_owned(),
                builtin: true,
                market_source: "builtin".to_owned(),
                license: "MIT".to_owned(),
                root_path: "~/.danmo-work/plugins/browser".to_owned(),
                keywords: vec![
                    "browser".to_owned(),
                    "expert".to_owned(),
                    "builtin".to_owned(),
                    "web".to_owned(),
                ],
                components: super::dto::PluginComponents {
                    skills: vec!["browser".to_owned()],
                    experts: vec!["browser".to_owned()],
                    ..Default::default()
                },
                author: super::dto::PluginAuthor {
                    name: "Danmo".to_owned(),
                    ..Default::default()
                },
                installed_at: "2026-08-23T13:08:12Z".to_owned(),
                ..Default::default()
            },
            Plugin {
                name: "meeting-facilitator".to_owned(),
                version: "1.2.0".to_owned(),
                description: "会议纪要专家和 meeting-notes 技能。".to_owned(),
                market_source: "danmo-curated".to_owned(),
                license: "MIT".to_owned(),
                root_path: "~/.danmo-work/plugins/meeting-facilitator".to_owned(),
                components: super::dto::PluginComponents {
                    skills: vec!["meeting-notes".to_owned()],
                    experts: vec!["meeting-facilitator".to_owned()],
                    ..Default::default()
                },
                author: super::dto::PluginAuthor {
                    name: "Danmo".to_owned(),
                    ..Default::default()
                },
                installed_at: "2026-08-23T13:08:12Z".to_owned(),
                ..Default::default()
            },
            Plugin {
                name: "workspace-notes".to_owned(),
                version: "0.1.0".to_owned(),
                description: "本地放入插件目录的笔记技能。".to_owned(),
                license: "MIT".to_owned(),
                root_path: "~/.danmo-work/plugins/workspace-notes".to_owned(),
                components: super::dto::PluginComponents {
                    skills: vec!["workspace-notes".to_owned()],
                    ..Default::default()
                },
                author: super::dto::PluginAuthor {
                    name: "Local".to_owned(),
                    ..Default::default()
                },
                installed_at: "2026-08-23T13:08:12Z".to_owned(),
                ..Default::default()
            },
        ]);
    }
}

fn dash(value: &str) -> &str {
    if value.is_empty() {
        "-"
    } else {
        value
    }
}

fn format_timestamp(value: &str) -> String {
    super::format_timestamp(value)
}

/// Prefer the plugin description in the list. Version and source stay on the
/// detail pane; the list groups by source.
fn plugin_row_subtitle(plugin: &Plugin) -> String {
    let description = one_line(&plugin.description);
    if !description.is_empty() {
        return description;
    }
    let version = if plugin.version.is_empty() {
        "0.0.0"
    } else {
        plugin.version.as_str()
    };
    format!("v{version}")
}

fn plugin_is_builtin(plugin: &Plugin) -> bool {
    plugin.builtin || plugin.market_source == "builtin"
}

fn plugin_source_label(plugin: &super::dto::Plugin) -> &'static str {
    if plugin_is_builtin(plugin) {
        crate::i18n::tr("内置")
    } else if plugin.market_source.is_empty() {
        crate::i18n::tr("本地")
    } else {
        crate::i18n::tr("市场")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_row_prefers_the_description() {
        let plugin = Plugin {
            name: "browser".to_owned(),
            version: "1.0.0".to_owned(),
            description: "Interactive browser expert.".to_owned(),
            builtin: true,
            ..Default::default()
        };
        assert_eq!(plugin_row_subtitle(&plugin), "Interactive browser expert.");
        assert_eq!(plugin_source_label(&plugin), crate::i18n::tr("内置"));
    }

    #[test]
    fn plugin_row_falls_back_to_version_without_a_description() {
        let plugin = Plugin {
            name: "local".to_owned(),
            version: "2.1.0".to_owned(),
            builtin: false,
            ..Default::default()
        };
        assert_eq!(plugin_row_subtitle(&plugin), "v2.1.0");
        assert_eq!(plugin_source_label(&plugin), crate::i18n::tr("本地"));
    }
}
