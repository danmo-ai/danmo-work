//! Plugins (插件): master-detail list + metadata pane, mirroring the Web view.

use danmo_ui::egui::{self, Margin, RichText, ScrollArea};
use danmo_ui::prelude::*;

use super::dto::Plugin;
use super::{avatar, field_label, split_page, ModuleCtx, Remote};

#[derive(Default)]
pub struct PluginsModule {
    plugins: Remote<Vec<Plugin>>,
    selected: Option<String>,
    market_tab: bool,
    market: Remote<crate::api::MarketCatalogDto>,
}

impl PluginsModule {
    pub fn ui(&mut self, ui: &mut egui::Ui, ctx: &ModuleCtx) {
        if !ctx.network {
            self.seed_demo();
        }
        ctx.load(&mut self.plugins, |api| api.get_json("/plugins"));
        let items = self.plugins.value().cloned().unwrap_or_default();
        if self.selected.is_none() {
            self.selected = items.first().map(|p| p.name.clone());
        }
        let selected = self.selected.clone();
        let mut select: Option<String> = None;
        let mut market = self.market_tab;
        split_page(
            ui,
            "native-plugins-split",
            |ui| {
                ui.label(
                    RichText::new(crate::i18n::tr("插件"))
                        .size(14.0)
                        .strong()
                        .color(ctx.theme.palette.label_primary),
                );
                ui.add_space(8.0);
                let tabs = [(false, "本地"), (true, "市场")];
                Segmented::new("native-plugins-source", &mut market, &tabs)
                    .full_width(true)
                    .show(ui);
                ui.add_space(8.0);
                ScrollArea::vertical()
                    .id_salt("native-plugins-list")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for item in &items {
                            let active = selected.as_deref() == Some(item.name.as_str());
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
                                                RichText::new(format!(
                                                    "v{} · {}",
                                                    item.version,
                                                    if item.builtin { "内置" } else { "市场" }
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
                                select = Some(item.name.clone());
                            }
                            ui.add_space(2.0);
                        }
                    });
            },
            |ui| {
                if self.market_tab {
                    super::market_pane(ui, ctx, &mut self.market, "plugin");
                    return;
                }
                let theme = ctx.theme;
                let Some(plugin) = items
                    .iter()
                    .find(|p| Some(p.name.as_str()) == selected.as_deref())
                else {
                    ui.add_space(80.0);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new(crate::i18n::tr("选择插件"))
                                .size(13.0)
                                .color(theme.palette.label_tertiary),
                        );
                    });
                    return;
                };
                ui.add_space(12.0);
                ui.horizontal_top(|ui| {
                    ui.add_space(16.0);
                    ui.vertical(|ui| {
                        ui.set_max_width(ui.available_width() - 32.0);
                        ui.label(
                            RichText::new(plugin.name.as_str())
                                .size(18.0)
                                .strong()
                                .color(theme.palette.label_primary),
                        );
                        ui.add_space(12.0);
                        ScrollArea::vertical()
                            .id_salt("native-plugin-detail")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                kv(ui, theme, "版本", &plugin.version);
                                kv(
                                    ui,
                                    theme,
                                    "来源",
                                    if plugin.builtin { "内置" } else { "市场" },
                                );
                                kv(ui, theme, "作者", &plugin.author.name);
                                kv(ui, theme, "许可", &plugin.license);
                                kv(ui, theme, "描述", &plugin.description);
                                ui.add_space(8.0);
                                field_label(ui, theme, "关键词");
                                ui.horizontal_wrapped(|ui| {
                                    for keyword in &plugin.keywords {
                                        Badge::new(keyword.as_str()).bordered(false).show(ui);
                                    }
                                });
                                ui.add_space(8.0);
                                field_label(ui, theme, crate::i18n::tr("组件"));
                                ui.label(
                                    RichText::new(format!(
                                        "Skills: {}",
                                        plugin.components.skills.join(", ")
                                    ))
                                    .size(12.0)
                                    .color(theme.palette.label_secondary),
                                );
                                ui.label(
                                    RichText::new(format!(
                                        "Experts: {}",
                                        plugin.components.experts.join(", ")
                                    ))
                                    .size(12.0)
                                    .color(theme.palette.label_secondary),
                                );
                                ui.label(
                                    RichText::new(format!(
                                        "MCP: {}",
                                        plugin.components.mcp.join(", ")
                                    ))
                                    .size(12.0)
                                    .color(theme.palette.label_secondary),
                                );
                                ui.add_space(8.0);
                                kv(ui, theme, "安装时间", &plugin.installed_at);
                            });
                    });
                });
            },
        );
        self.market_tab = market;
        if let Some(name) = select {
            self.selected = Some(name);
        }
    }

    fn seed_demo(&mut self) {
        if self.plugins.value().is_some() {
            return;
        }
        self.plugins.set(vec![Plugin {
            name: "artcraft".to_owned(),
            version: "1.0.0".to_owned(),
            description: "ArtCraft office expert.".to_owned(),
            builtin: true,
            market_source: "builtin".to_owned(),
            license: "MIT".to_owned(),
            keywords: vec!["artcraft".to_owned(), "office".to_owned()],
            components: super::dto::PluginComponents {
                skills: vec!["artcraft".to_owned()],
                experts: vec!["artcraft".to_owned()],
                mcp: vec!["wordcraft".to_owned()],
            },
            author: super::dto::PluginAuthor {
                name: "Danmo".to_owned(),
            },
            installed_at: "2026-10-21T05:20:57Z".to_owned(),
        }]);
    }
}

fn kv(ui: &mut egui::Ui, theme: &danmo_ui::Theme, label: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(label)
                .size(12.0)
                .color(theme.palette.label_tertiary),
        );
        ui.add_space(24.0);
        ui.label(
            RichText::new(value)
                .size(12.0)
                .color(theme.palette.label_secondary),
        );
    });
    ui.add_space(6.0);
}
