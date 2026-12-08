//! MCP module: configured servers and discovered tools (`/mcp/*`).

use std::collections::HashSet;

use danmo_ui::egui::{self, RichText, ScrollArea};
use danmo_ui::prelude::*;

use super::dto::McpServer;
use super::{empty_block, error_block, loading_block, page_header, source_tone, ModuleCtx, Remote};

#[derive(Default)]
pub struct McpModule {
    servers: Remote<Vec<McpServer>>,
    expanded: HashSet<String>,
    busy: HashSet<String>,
}

impl McpModule {
    pub fn ui(&mut self, ui: &mut egui::Ui, ctx: &ModuleCtx) {
        let refresh = page_header(
            ui,
            ctx.theme,
            "MCP",
            "MCP 服务来自 GET /mcp/servers；可刷新工具列表。",
        );
        if refresh {
            self.servers.reset();
        }
        if !ctx.network {
            self.seed_demo();
        }
        ctx.load(&mut self.servers, |api| api.get_json("/mcp/servers"));

        ScrollArea::vertical()
            .id_salt("native-mcp-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if let Some(error) = self.servers.error().cloned() {
                    error_block(ui, error.as_str());
                    return;
                }
                let Some(servers) = self.servers.value().cloned() else {
                    if self.servers.loading() {
                        loading_block(ui);
                    }
                    return;
                };
                if servers.is_empty() {
                    empty_block(
                        ui,
                        Icon::Terminal,
                        "还没有 MCP 服务",
                        "在 Web MCP 页连接后会出现在这里。",
                    );
                    return;
                }
                let mut refresh_tools: Option<String> = None;
                for server in &servers {
                    let theme = ctx.theme;
                    let expanded = self.expanded.contains(&server.id);
                    let tools = server
                        .discovered_tools
                        .as_ref()
                        .map(|tools| tools.len())
                        .unwrap_or(0);
                    egui::Frame::new()
                        .fill(theme.palette.surface_inset)
                        .corner_radius(egui::CornerRadius::same(theme.radius.card))
                        .inner_margin(egui::Margin::symmetric(12, 10))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(server.name.as_str())
                                        .size(13.0)
                                        .strong()
                                        .color(theme.palette.label_primary),
                                );
                                Badge::new(server.transport.as_str())
                                    .tone(Tone::Neutral)
                                    .bordered(false)
                                    .show(ui);
                                if server.enabled {
                                    Badge::new("已启用")
                                        .tone(Tone::Success)
                                        .bordered(false)
                                        .show(ui);
                                } else {
                                    Badge::new("已停用")
                                        .tone(Tone::Neutral)
                                        .bordered(false)
                                        .show(ui);
                                }
                                if server.ambient_mount {
                                    Badge::new("常驻").bordered(false).show(ui);
                                }
                                if tools > 0 {
                                    Badge::new(format!("{tools} 工具")).bordered(false).show(ui);
                                }
                                if !server.market_source.is_empty() {
                                    Badge::new(server.market_source.as_str())
                                        .tone(source_tone(server.market_source.as_str()))
                                        .bordered(false)
                                        .show(ui);
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        let label = if expanded {
                                            "收起工具"
                                        } else {
                                            "查看工具"
                                        };
                                        if Button::new(label)
                                            .size(ControlSize::Small)
                                            .show(ui)
                                            .clicked()
                                            && !self.expanded.remove(&server.id)
                                        {
                                            self.expanded.insert(server.id.clone());
                                        }
                                        if Button::new("刷新工具")
                                            .size(ControlSize::Small)
                                            .enabled(!self.busy.contains(&server.id))
                                            .show(ui)
                                            .clicked()
                                        {
                                            refresh_tools = Some(server.id.clone());
                                        }
                                    },
                                );
                            });
                            if !server.description.is_empty() {
                                ui.label(
                                    RichText::new(server.description.as_str())
                                        .size(11.0)
                                        .color(theme.palette.label_tertiary),
                                );
                            }
                            let target = if !server.url.is_empty() {
                                server.url.as_str()
                            } else {
                                server.command.as_str()
                            };
                            if !target.is_empty() {
                                ui.label(
                                    RichText::new(target)
                                        .font(theme.font_id(TextRole::MonoSmall))
                                        .size(10.0)
                                        .color(theme.palette.label_quaternary),
                                );
                            }
                            if expanded {
                                ui.add_space(6.0);
                                match &server.discovered_tools {
                                    Some(tools) if !tools.is_empty() => {
                                        for tool in tools.iter().take(40) {
                                            ui.horizontal(|ui| {
                                                let enabled = tool.enabled.unwrap_or(true);
                                                Badge::new(tool.name.as_str())
                                                    .tone(if enabled {
                                                        Tone::Accent
                                                    } else {
                                                        Tone::Neutral
                                                    })
                                                    .bordered(false)
                                                    .show(ui);
                                                ui.label(
                                                    RichText::new(truncate(
                                                        tool.description.as_str(),
                                                        80,
                                                    ))
                                                    .size(10.0)
                                                    .color(theme.palette.label_tertiary),
                                                );
                                            });
                                        }
                                    }
                                    _ => {
                                        ui.label(
                                            RichText::new("还没有发现工具，点「刷新工具」重试。")
                                                .size(11.0)
                                                .color(theme.palette.label_quaternary),
                                        );
                                    }
                                }
                            }
                        });
                    ui.add_space(8.0);
                }
                if let Some(id) = refresh_tools {
                    self.busy.insert(id.clone());
                    let _ = ctx.post(format!("/mcp/servers/{id}/refresh-tools"));
                    self.busy.remove(&id);
                    self.servers.reset();
                }
            });
    }

    fn seed_demo(&mut self) {
        if self.servers.value().is_some() {
            return;
        }
        self.servers.set(vec![McpServer {
            id: "blender".to_owned(),
            name: "Blender".to_owned(),
            description: "驱动本地 Blender 的 MCP 桥。".to_owned(),
            transport: "stdio".to_owned(),
            command: "blender-mcp".to_owned(),
            enabled: true,
            ambient_mount: true,
            market_source: "builtin".to_owned(),
            discovered_tools: Some(vec![
                super::dto::McpTool {
                    name: "get_scene_info".to_owned(),
                    description: "读取当前场景结构。".to_owned(),
                    enabled: Some(true),
                },
                super::dto::McpTool {
                    name: "execute_blender_code".to_owned(),
                    description: "在 Blender 中执行 bpy 脚本。".to_owned(),
                    enabled: Some(true),
                },
            ]),
            ..Default::default()
        }]);
    }
}

fn truncate(value: &str, max: usize) -> String {
    let flat = value.replace('\n', " ");
    if flat.chars().count() <= max {
        flat
    } else {
        let mut out: String = flat.chars().take(max).collect();
        out.push('…');
        out
    }
}
