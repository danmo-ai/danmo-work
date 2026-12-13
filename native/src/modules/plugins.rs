//! Plugins (插件): master-detail list + metadata pane, mirroring the Web view.

use danmo_ui::egui::{self, RichText, ScrollArea};
use danmo_ui::prelude::*;

use super::dto::Plugin;
use super::{
    detail_empty, detail_header, info_row, list_header, list_row, page_shell, section, split_page,
    Module, ModuleCtx, Remote,
};

#[derive(Default)]
pub struct PluginsModule {
    plugins: Remote<Vec<Plugin>>,
    selected: Option<String>,
    market_tab: bool,
    market: Remote<crate::api::MarketCatalogDto>,
}

impl PluginsModule {
    pub fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut ModuleCtx) -> bool {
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
        let mut refresh = false;
        let mut market = self.market_tab;
        let back = std::cell::Cell::new(false);
        let theme = ctx.theme;
        page_shell(
            ui,
            theme,
            Module::Plugins.icon(),
            crate::i18n::tr("插件"),
            crate::i18n::tr("插件把技能、专家和连接器打包分发；已安装的插件在这里查看。"),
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
                    "native-plugins-split",
                    |ui| {
                        let tabs = [
                            (false, crate::i18n::tr("本地")),
                            (true, crate::i18n::tr("市场")),
                        ];
                        Segmented::new("native-plugins-source", &mut market, &tabs)
                            .full_width(true)
                            .show(ui);
                        ui.add_space(10.0);
                        list_header(ui, theme, crate::i18n::tr("插件"), items.len(), None);
                        if items.is_empty() {
                            super::list_empty(ui, theme, crate::i18n::tr("还没有插件"));
                        }
                        ScrollArea::vertical()
                            .id_salt("native-plugins-list")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                for item in &items {
                                    let active = selected.as_deref() == Some(item.name.as_str());
                                    let subtitle = format!(
                                        "v{} · {}",
                                        item.version,
                                        if item.builtin {
                                            crate::i18n::tr("内置")
                                        } else {
                                            crate::i18n::tr("市场")
                                        }
                                    );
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
                            });
                    },
                    |ui| {
                        if self.market_tab {
                            super::market_pane(ui, ctx, &mut self.market, "plugin");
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
                                Badge::new(format!("v{}", plugin.version))
                                    .bordered(false)
                                    .show(ui);
                                Badge::new(if plugin.builtin {
                                    crate::i18n::tr("内置")
                                } else {
                                    crate::i18n::tr("市场")
                                })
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
                            .show(ui, |ui| {
                                section(ui, theme, crate::i18n::tr("基本信息"), "", |ui| {
                                    info_row(
                                        ui,
                                        theme,
                                        crate::i18n::tr("作者"),
                                        &plugin.author.name,
                                    );
                                    ui.add_space(10.0);
                                    info_row(ui, theme, crate::i18n::tr("许可"), &plugin.license);
                                    ui.add_space(10.0);
                                    info_row(
                                        ui,
                                        theme,
                                        crate::i18n::tr("安装时间"),
                                        &plugin.installed_at,
                                    );
                                });
                                ui.add_space(12.0);
                                section(ui, theme, crate::i18n::tr("描述"), "", |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(plugin.description.as_str())
                                                .font(
                                                    danmo_ui::theme(ui.ctx())
                                                        .font_id(TextRole::Nav),
                                                )
                                                .color(theme.palette.label_secondary),
                                        )
                                        .wrap(),
                                    );
                                    if !plugin.keywords.is_empty() {
                                        ui.add_space(10.0);
                                        ui.horizontal_wrapped(|ui| {
                                            for keyword in &plugin.keywords {
                                                Badge::new(keyword.as_str())
                                                    .bordered(false)
                                                    .show(ui);
                                            }
                                        });
                                    }
                                });
                                ui.add_space(12.0);
                                section(
                                    ui,
                                    theme,
                                    crate::i18n::tr("组件"),
                                    crate::i18n::tr("这个插件带来的技能、专家和连接器。"),
                                    |ui| {
                                        for (label, names) in [
                                            (crate::i18n::tr("技能"), &plugin.components.skills),
                                            (crate::i18n::tr("专家"), &plugin.components.experts),
                                            (crate::i18n::tr("连接器"), &plugin.components.mcp),
                                        ] {
                                            ui.horizontal(|ui| {
                                                ui.add_sized(
                                                    egui::Vec2::new(72.0, 18.0),
                                                    egui::Label::new(
                                                        RichText::new(label)
                                                            .font(
                                                                danmo_ui::theme(ui.ctx())
                                                                    .font_id(TextRole::Caption),
                                                            )
                                                            .color(theme.palette.label_tertiary),
                                                    ),
                                                );
                                                if names.is_empty() {
                                                    ui.label(
                                                        RichText::new("—")
                                                            .font(
                                                                danmo_ui::theme(ui.ctx())
                                                                    .font_id(TextRole::Caption),
                                                            )
                                                            .color(theme.palette.label_quaternary),
                                                    );
                                                } else {
                                                    ui.horizontal_wrapped(|ui| {
                                                        for name in names {
                                                            Badge::new(name.as_str())
                                                                .bordered(false)
                                                                .show(ui);
                                                        }
                                                    });
                                                }
                                            });
                                            ui.add_space(8.0);
                                        }
                                    },
                                );
                            });
                    },
                );
            },
        );
        self.market_tab = market;
        if refresh {
            self.plugins.reset();
        }
        if let Some(name) = select {
            self.selected = Some(name);
        }
        back.get()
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
