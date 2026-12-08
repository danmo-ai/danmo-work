//! Plugins module: installed plugin packs from `/plugins`.

use danmo_ui::egui::{self, RichText, ScrollArea};
use danmo_ui::prelude::*;

use super::dto::Plugin;
use super::{empty_block, error_block, loading_block, page_header, source_tone, ModuleCtx, Remote};

#[derive(Default)]
pub struct PluginsModule {
    plugins: Remote<Vec<Plugin>>,
}

impl PluginsModule {
    pub fn ui(&mut self, ui: &mut egui::Ui, ctx: &ModuleCtx) {
        let refresh = page_header(
            ui,
            ctx.theme,
            "插件",
            "插件会同时带来技能、专家与 MCP 服务；这里展示 GET /plugins 的结果。",
        );
        if refresh {
            self.plugins.reset();
        }
        if !ctx.network {
            self.seed_demo();
        }
        ctx.load(&mut self.plugins, |api| api.get_json("/plugins"));

        ScrollArea::vertical()
            .id_salt("native-plugins-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if let Some(error) = self.plugins.error().cloned() {
                    error_block(ui, error.as_str());
                    return;
                }
                let Some(plugins) = self.plugins.value().cloned() else {
                    if self.plugins.loading() {
                        loading_block(ui);
                    }
                    return;
                };
                if plugins.is_empty() {
                    empty_block(
                        ui,
                        Icon::Folder,
                        "还没有插件",
                        "在 Web 插件市场安装后会出现在这里。",
                    );
                    return;
                }
                for plugin in &plugins {
                    plugin_card(ui, ctx.theme, plugin);
                }
            });
    }

    fn seed_demo(&mut self) {
        if self.plugins.value().is_some() {
            return;
        }
        self.plugins.set(vec![
            Plugin {
                name: "browser".to_owned(),
                version: "1.0.0".to_owned(),
                description: "交互式浏览器专家：常驻 browser_* 工具与操作技能。".to_owned(),
                market_source: "builtin".to_owned(),
                builtin: true,
                components: super::dto::PluginComponents {
                    skills: vec!["browser".to_owned()],
                    experts: vec!["browser".to_owned()],
                    mcp: vec![],
                },
                ..Default::default()
            },
            Plugin {
                name: "blender".to_owned(),
                version: "1.0.0".to_owned(),
                description: "Blender 专家：白模预演、bpy 场景与渲染。".to_owned(),
                market_source: "builtin".to_owned(),
                builtin: true,
                components: super::dto::PluginComponents {
                    skills: vec!["blender".to_owned(), "white-model-previz".to_owned()],
                    experts: vec!["blender".to_owned()],
                    mcp: vec!["blender".to_owned()],
                },
                ..Default::default()
            },
        ]);
    }
}

fn plugin_card(ui: &mut egui::Ui, theme: &danmo_ui::Theme, plugin: &Plugin) {
    egui::Frame::new()
        .fill(theme.palette.surface_inset)
        .corner_radius(egui::CornerRadius::same(theme.radius.card))
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(plugin.name.as_str())
                        .size(13.0)
                        .strong()
                        .color(theme.palette.label_primary),
                );
                Badge::new(format!("v{}", plugin.version))
                    .bordered(false)
                    .show(ui);
                if !plugin.market_source.is_empty() {
                    Badge::new(plugin.market_source.as_str())
                        .tone(source_tone(plugin.market_source.as_str()))
                        .bordered(false)
                        .show(ui);
                }
                if !plugin.author.name.is_empty() {
                    ui.label(
                        RichText::new(format!("by {}", plugin.author.name))
                            .size(11.0)
                            .color(theme.palette.label_quaternary),
                    );
                }
            });
            if !plugin.description.is_empty() {
                ui.label(
                    RichText::new(plugin.description.as_str())
                        .size(11.0)
                        .color(theme.palette.label_tertiary),
                );
            }
            let components = &plugin.components;
            let mut chips: Vec<(&str, String)> = Vec::new();
            if !components.skills.is_empty() {
                chips.push(("技能", components.skills.join(", ")));
            }
            if !components.experts.is_empty() {
                chips.push(("专家", components.experts.join(", ")));
            }
            if !components.mcp.is_empty() {
                chips.push(("MCP", components.mcp.join(", ")));
            }
            if !chips.is_empty() {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    for (label, value) in chips {
                        Badge::new(format!("{label} {value}"))
                            .bordered(false)
                            .show(ui);
                    }
                });
            }
        });
    ui.add_space(8.0);
}
