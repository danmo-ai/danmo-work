//! Connectors (连接器): master-detail MCP server editor, mirroring the Web view.

use danmo_ui::egui::{self, Margin, RichText, ScrollArea};
use danmo_ui::prelude::*;

use super::dto::{McpServer, McpTool};
use super::{avatar, bottom_bar, field_label, split_page, truncate, ModuleCtx, Remote};

#[derive(Default)]
pub struct McpModule {
    servers: Remote<Vec<McpServer>>,
    selected: Option<String>,
    form: Option<McpServer>,
    market_tab: bool,
    market: Remote<crate::api::MarketCatalogDto>,
}

impl McpModule {
    pub fn ui(&mut self, ui: &mut egui::Ui, ctx: &ModuleCtx) {
        if !ctx.network {
            self.seed_demo();
        }
        ctx.load(&mut self.servers, |api| api.get_json("/mcp/servers"));
        let servers = self.servers.value().cloned().unwrap_or_default();
        if self.form.is_none() {
            if let Some(first) = servers.first() {
                self.selected = Some(first.id.clone());
                self.form = Some(first.clone());
            }
        }
        let selected_id = self.selected.clone();
        let mut select: Option<String> = None;
        let mut new_request = false;
        let mut market = self.market_tab;
        split_page(
            ui,
            "native-mcp-split",
            |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(crate::i18n::tr("连接器"))
                            .size(14.0)
                            .strong()
                            .color(ctx.theme.palette.label_primary),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if IconButton::new(Icon::Plus, "新建连接器")
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                        {
                            new_request = true;
                        }
                    });
                });
                ui.add_space(8.0);
                let tabs = [(false, "本地"), (true, "市场")];
                if Segmented::new("native-mcp-source", &mut market, &tabs)
                    .full_width(true)
                    .show(ui)
                    .changed()
                {
                    // market catalog not migrated yet
                }
                ui.add_space(8.0);
                ui.label(
                    RichText::new("已安装连接器")
                        .size(11.0)
                        .color(ctx.theme.palette.label_tertiary),
                );
                ui.add_space(4.0);
                ScrollArea::vertical()
                    .id_salt("native-mcp-list")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for server in &servers {
                            let active = selected_id.as_deref() == Some(server.id.as_str());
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
                                        avatar(ui, ctx.theme, &server.name);
                                        ui.vertical(|ui| {
                                            ui.label(
                                                RichText::new(server.name.as_str())
                                                    .size(12.0)
                                                    .color(ctx.theme.palette.label_primary),
                                            );
                                            ui.label(
                                                RichText::new(server.transport.as_str())
                                                    .size(10.0)
                                                    .color(ctx.theme.palette.label_quaternary),
                                            );
                                        });
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                Badge::new(if server.enabled {
                                                    "已启用"
                                                } else {
                                                    "未连接"
                                                })
                                                .tone(if server.enabled {
                                                    Tone::Accent
                                                } else {
                                                    Tone::Neutral
                                                })
                                                .bordered(false)
                                                .show(ui);
                                            },
                                        );
                                    });
                                })
                                .response
                                .interact(egui::Sense::click());
                            let row_label = server.name.clone();
                            response.widget_info(|| {
                                egui::WidgetInfo::labeled(
                                    egui::Role::Button,
                                    true,
                                    row_label.clone(),
                                )
                            });
                            if response.clicked() {
                                select = Some(server.id.clone());
                            }
                            ui.add_space(2.0);
                        }
                    });
            },
            |ui| {
                if self.market_tab {
                    super::market_pane(ui, ctx, &mut self.market, "connector");
                } else {
                    self.detail(ui, ctx);
                }
            },
        );
        self.market_tab = market;
        if new_request {
            self.selected = None;
            self.form = Some(McpServer {
                transport: "stdio".to_owned(),
                enabled: true,
                ..Default::default()
            });
        }
        if let Some(id) = select {
            self.selected = Some(id.clone());
            self.form = servers.iter().find(|s| s.id == id).cloned();
        }
    }

    fn detail(&mut self, ui: &mut egui::Ui, ctx: &ModuleCtx) {
        let theme = ctx.theme;
        let Some(mut form) = self.form.clone() else {
            ui.add_space(80.0);
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new(crate::i18n::tr("选择连接器"))
                        .size(13.0)
                        .color(theme.palette.label_tertiary),
                );
            });
            return;
        };
        let mut save = false;
        let mut delete = false;
        let mut toggle = false;
        let mut refresh = false;
        let mut tool_toggles: Vec<(String, bool)> = Vec::new();
        ui.add_space(12.0);
        ui.horizontal_top(|ui| {
            ui.add_space(16.0);
            ui.vertical(|ui| {
                ui.set_max_width(ui.available_width() - 32.0);
                ui.label(
                    RichText::new(form.name.as_str())
                        .size(18.0)
                        .strong()
                        .color(theme.palette.label_primary),
                );
                ui.add_space(4.0);
                Badge::new(if form.enabled {
                    "已连接"
                } else {
                    "未连接"
                })
                .tone(if form.enabled {
                    Tone::Success
                } else {
                    Tone::Neutral
                })
                .bordered(false)
                .show(ui);
                ui.add_space(12.0);
                ScrollArea::vertical()
                    .id_salt("native-mcp-detail")
                    .auto_shrink([false, false])
                    .max_height(ui.available_height() - 60.0)
                    .show(ui, |ui| {
                        ui.columns(2, |cols| {
                            field_label(&mut cols[0], theme, crate::i18n::tr("名称"));
                            TextInput::new(&mut form.name)
                                .accessible_name("名称")
                                .show(&mut cols[0]);
                            field_label(&mut cols[1], theme, "传输方式");
                            let transports = [
                                ("stdio".to_owned(), "STDIO"),
                                ("sse".to_owned(), "SSE"),
                                ("streamable-http".to_owned(), "Streamable HTTP"),
                            ];
                            Select::new("native-mcp-transport", &mut form.transport, &transports)
                                .width(240.0)
                                .show(&mut cols[1]);
                        });
                        ui.add_space(10.0);
                        field_label(ui, theme, crate::i18n::tr("描述"));
                        TextInput::new(&mut form.description)
                            .accessible_name("描述")
                            .multiline(3)
                            .show(ui);
                        ui.add_space(10.0);
                        if form.transport == "stdio" {
                            ui.columns(2, |cols| {
                                field_label(&mut cols[0], theme, "Command");
                                TextInput::new(&mut form.command)
                                    .accessible_name("Command")
                                    .show(&mut cols[0]);
                                field_label(&mut cols[1], theme, "Args");
                                TextInput::new(&mut form.args)
                                    .accessible_name("Args")
                                    .show(&mut cols[1]);
                            });
                            ui.add_space(10.0);
                            field_label(ui, theme, "环境变量");
                            TextInput::new(&mut form.env)
                                .accessible_name("环境变量")
                                .multiline(3)
                                .show(ui);
                        } else {
                            field_label(ui, theme, "URL");
                            TextInput::new(&mut form.url)
                                .accessible_name("URL")
                                .show(ui);
                        }
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            field_label(ui, theme, "动作");
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if Button::new("刷新动作")
                                        .size(ControlSize::Small)
                                        .show(ui)
                                        .clicked()
                                    {
                                        refresh = true;
                                    }
                                },
                            );
                        });
                        ui.add_space(4.0);
                        if let Some(tools) = form.discovered_tools.as_mut() {
                            for tool in tools.iter_mut() {
                                let mut enabled = tool.enabled.unwrap_or(true);
                                ui.horizontal(|ui| {
                                    if Switch::new(&mut enabled, tool.name.as_str())
                                        .show(ui)
                                        .changed()
                                    {
                                        tool.enabled = Some(enabled);
                                        tool_toggles.push((tool.name.clone(), enabled));
                                    }
                                    ui.label(
                                        RichText::new(truncate(&tool.description, 60))
                                            .size(10.0)
                                            .color(theme.palette.label_quaternary),
                                    );
                                });
                            }
                        }
                        ui.add_space(10.0);
                        ui.columns(2, |cols| {
                            let mut enabled = form.enabled;
                            if Switch::new(&mut enabled, "已启用")
                                .show(&mut cols[0])
                                .changed()
                            {
                                form.enabled = enabled;
                            }
                            let mut ambient = form.ambient_mount;
                            if Switch::new(&mut ambient, "Ambient 挂载（所有主 Agent）")
                                .show(&mut cols[1])
                                .changed()
                            {
                                form.ambient_mount = ambient;
                            }
                        });
                    });
                bottom_bar(ui, theme, "⌘S 保存", |ui| {
                    if Button::primary(crate::i18n::tr("保存")).show(ui).clicked() {
                        save = true;
                    }
                    if Button::danger(crate::i18n::tr("删除")).show(ui).clicked() {
                        delete = true;
                    }
                    if Button::new(if form.enabled { "禁用" } else { "启用" })
                        .show(ui)
                        .clicked()
                    {
                        toggle = true;
                    }
                });
            });
        });
        let id = form.id.clone();
        self.form = Some(form.clone());
        if save {
            if ctx.network {
                let _ = ctx
                    .api
                    .save_mcp_server(Some(&id), serde_json::to_value(&form).unwrap_or_default());
                self.servers.reset();
            } else if let Some(items) = self.servers.value().cloned() {
                let mut kept = items;
                if let Some(item) = kept.iter_mut().find(|s| s.id == id) {
                    *item = form.clone();
                } else {
                    kept.push(form.clone());
                }
                self.servers.set(kept);
            }
            self.selected = Some(id.clone());
        }
        if toggle {
            form.enabled = !form.enabled;
            self.form = Some(form.clone());
            if ctx.network {
                let _ = ctx
                    .api
                    .save_mcp_server(Some(&id), serde_json::to_value(&form).unwrap_or_default());
                self.servers.reset();
            }
        }
        if refresh && ctx.network {
            let _ = ctx.post(format!("/mcp/servers/{id}/refresh-tools"));
            self.servers.reset();
        }
        for (tool, enabled) in tool_toggles {
            if ctx.network {
                let _ = ctx.api.toggle_mcp_tool(&id, &tool, enabled);
            }
        }
        if delete {
            if ctx.network {
                let _ = ctx.api.delete_mcp_server(&id);
                self.servers.reset();
            } else if let Some(items) = self.servers.value().cloned() {
                let kept: Vec<McpServer> = items.into_iter().filter(|s| s.id != id).collect();
                self.servers.set(kept);
            }
            self.form = None;
            self.selected = None;
        }
    }

    fn seed_demo(&mut self) {
        if self.servers.value().is_some() {
            return;
        }
        self.servers.set(vec![McpServer {
            id: "blender".to_owned(),
            name: "Blender".to_owned(),
            description: "Blender 3D via mcp-for-blender addon socket.".to_owned(),
            transport: "stdio".to_owned(),
            command: "uvx".to_owned(),
            args: "mcp-for-blender".to_owned(),
            env: "BLENDER_HOST=127.0.0.1\nBLENDER_PORT=9876".to_owned(),
            enabled: true,
            discovered_tools: Some(vec![McpTool {
                name: "get_scene_info".to_owned(),
                description: "Facts about the scene as text.".to_owned(),
                enabled: Some(true),
            }]),
            ..Default::default()
        }]);
    }
}
