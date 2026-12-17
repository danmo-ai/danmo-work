//! Plugins (插件): master-detail list + metadata pane, mirroring the Web view.

use danmo_ui::egui::{self, RichText, ScrollArea};
use danmo_ui::prelude::*;

use super::dto::Plugin;
use super::{
    bottom_bar, detail_empty, detail_header, info_row, list_header, list_row, page_shell, section,
    split_page, Module, ModuleCtx, Remote,
};

#[derive(Default)]
pub struct PluginsModule {
    plugins: Remote<Vec<Plugin>>,
    selected: Option<String>,
    market_tab: bool,
    market: Remote<crate::api::MarketCatalogDto>,
    market_selected: Option<String>,
    confirm_uninstall: bool,
}

impl PluginsModule {
    pub fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut ModuleCtx) -> bool {
        if !ctx.network {
            self.seed_demo();
            if self.market.value().is_none() {
                self.market.set(super::demo_market("plugin"));
            }
        }
        ctx.load(&mut self.plugins, |api| api.get_json("/plugins"));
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
        let market_items = if self.market_tab {
            super::market_items(self.market.value(), "plugin")
        } else {
            Vec::new()
        };
        let mut market_selected = self.market_selected.clone();
        let right_market_selected = market_selected.clone();
        let mut market_action = None;
        let mut select: Option<String> = None;
        let mut refresh = false;
        let mut uninstall = false;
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
                    .variant(ButtonVariant::Ghost)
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
                        if market {
                            super::market_rail(ui, theme, &market_items, &mut market_selected);
                        } else {
                            list_header(ui, theme, crate::i18n::tr("插件"), items.len(), None);
                            if items.is_empty() {
                                super::list_empty(ui, theme, crate::i18n::tr("还没有插件"));
                            }
                            ScrollArea::vertical()
                                .id_salt("native-plugins-list")
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    for item in &items {
                                        let active =
                                            selected.as_deref() == Some(item.name.as_str());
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
                        }
                    },
                    |ui| {
                        if self.market_tab {
                            let selected = right_market_selected.as_ref().and_then(|key| {
                                market_items
                                    .iter()
                                    .find(|item| format!("{}:{}", item.source_id, item.id) == *key)
                            });
                            market_action = super::market_detail(ui, theme, selected);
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
                            .max_height(
                                (ui.available_height() - if plugin.builtin { 0.0 } else { 56.0 })
                                    .max(120.0),
                            )
                            .show(ui, |ui| {
                                section(ui, theme, crate::i18n::tr("基本信息"), "", |ui| {
                                    info_row(ui, theme, crate::i18n::tr("版本"), &plugin.version);
                                    if plugin.builtin {
                                        ui.add_space(10.0);
                                        info_row(
                                            ui,
                                            theme,
                                            crate::i18n::tr("来源"),
                                            crate::i18n::tr("内置"),
                                        );
                                    }
                                    ui.add_space(10.0);
                                    info_row(
                                        ui,
                                        theme,
                                        crate::i18n::tr("作者"),
                                        &plugin.author.name,
                                    );
                                    ui.add_space(10.0);
                                    info_row(ui, theme, crate::i18n::tr("许可"), &plugin.license);
                                    if !plugin.homepage.is_empty() {
                                        ui.add_space(10.0);
                                        info_row(
                                            ui,
                                            theme,
                                            crate::i18n::tr("主页"),
                                            &plugin.homepage,
                                        );
                                    }
                                    if !plugin.repository.is_empty() {
                                        ui.add_space(10.0);
                                        info_row(
                                            ui,
                                            theme,
                                            crate::i18n::tr("仓库"),
                                            &plugin.repository,
                                        );
                                    }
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
                                    crate::i18n::tr("这个插件带来的技能、专家、连接器和知识库。"),
                                    |ui| {
                                        for (label, names) in [
                                            (crate::i18n::tr("技能"), &plugin.components.skills),
                                            (crate::i18n::tr("专家"), &plugin.components.experts),
                                            (crate::i18n::tr("连接器"), &plugin.components.mcp),
                                            (
                                                crate::i18n::tr("知识库"),
                                                &plugin.components.knowledge,
                                            ),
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
                                                            .color(theme.palette.label_tertiary),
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
                        if !plugin.builtin {
                            bottom_bar(ui, theme, "", |ui| {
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
        self.market_selected = market_selected;
        if let Some(action) = market_action {
            match action {
                super::MarketAction::Install {
                    source_id,
                    id,
                    overwrite,
                } => {
                    match ctx
                        .api
                        .install_market_overwrite(&source_id, "plugin", &id, overwrite)
                    {
                        Ok(()) => ctx.toasts.success(
                            ctx.ctx,
                            crate::i18n::tr(if overwrite {
                                "已重新安装"
                            } else {
                                "已安装"
                            }),
                        ),
                        Err(error) => ctx.toasts.danger(ctx.ctx, error.as_str()),
                    }
                    self.plugins.reset();
                    self.market.reset();
                }
                super::MarketAction::Uninstall { id } => {
                    match ctx.api.uninstall_market_item("plugin", &id) {
                        Ok(()) => ctx.toasts.success(ctx.ctx, crate::i18n::tr("已卸载")),
                        Err(error) => ctx.toasts.danger(ctx.ctx, error.as_str()),
                    }
                    self.plugins.reset();
                    self.market.reset();
                }
            }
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
                crate::i18n::tr("卸载后，这个插件带来的技能和专家会一并移除："),
                name
            );
            if danmo_ui::widgets::confirm(
                ctx.ctx,
                "native-plugin-uninstall",
                &mut open,
                crate::i18n::tr("卸载插件"),
                message.as_str(),
                crate::i18n::tr("确认卸载"),
                true,
            ) {
                if ctx.network {
                    if let Err(error) = ctx.api.uninstall_market_item("plugin", &name) {
                        ctx.toasts.danger(ctx.ctx, error.as_str());
                    } else {
                        ctx.toasts.success(ctx.ctx, crate::i18n::tr("已卸载"));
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
        self.plugins.set(vec![Plugin {
            name: "browser".to_owned(),
            version: "1.0.0".to_owned(),
            description: "Interactive browser expert: sticky browser_* tools + operator skill."
                .to_owned(),
            builtin: true,
            market_source: "builtin".to_owned(),
            license: "MIT".to_owned(),
            homepage: String::new(),
            repository: String::new(),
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
                mcp: Vec::new(),
                knowledge: Vec::new(),
            },
            author: super::dto::PluginAuthor {
                name: "Danmo".to_owned(),
            },
            installed_at: "2026-08-23T13:08:12Z".to_owned(),
        }]);
    }
}
