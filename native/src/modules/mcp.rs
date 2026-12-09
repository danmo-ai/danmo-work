//! MCP module: configured servers and discovered tools (`/mcp/*`).

use crate::t;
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
    editor: Option<McpForm>,
    delete_confirm: Option<String>,
}

#[derive(Clone, Debug)]
pub struct McpForm {
    pub id: Option<String>,
    pub name: String,
    pub transport: String,
    pub command: String,
    pub args: String,
    pub url: String,
}

impl Default for McpForm {
    fn default() -> Self {
        Self {
            id: None,
            name: String::new(),
            transport: "stdio".to_owned(),
            command: String::new(),
            args: String::new(),
            url: String::new(),
        }
    }
}

impl McpForm {
    fn body(&self) -> serde_json::Value {
        serde_json::json!({
            "name": self.name,
            "transport": self.transport,
            "command": self.command,
            "args": self.args,
            "url": self.url,
            "enabled": true,
        })
    }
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
        if Button::new(t!("新建服务"))
            .icon(Icon::Plus)
            .size(ControlSize::Small)
            .show(ui)
            .clicked()
        {
            self.editor = Some(McpForm::default());
        }
        ui.add_space(8.0);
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
                let mut tool_toggles: Vec<(String, String, bool)> = Vec::new();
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
                                        if IconButton::new(Icon::Trash, t!("删除服务"))
                                            .size(ControlSize::Small)
                                            .show(ui)
                                            .clicked()
                                        {
                                            self.delete_confirm = Some(server.id.clone());
                                        }
                                        if IconButton::new(Icon::Code, t!("编辑服务"))
                                            .size(ControlSize::Small)
                                            .show(ui)
                                            .clicked()
                                        {
                                            self.editor = Some(McpForm {
                                                id: Some(server.id.clone()),
                                                name: server.name.clone(),
                                                transport: server.transport.clone(),
                                                command: server.command.clone(),
                                                args: server.args.clone(),
                                                url: server.url.clone(),
                                            });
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
                                                let mut enabled = tool.enabled.unwrap_or(true);
                                                if Switch::new(&mut enabled, tool.name.as_str())
                                                    .show(ui)
                                                    .changed()
                                                {
                                                    tool_toggles.push((
                                                        server.id.clone(),
                                                        tool.name.clone(),
                                                        enabled,
                                                    ));
                                                }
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
                for (server_id, tool, enabled) in tool_toggles {
                    if ctx.network {
                        let _ = ctx.api.toggle_mcp_tool(&server_id, &tool, enabled);
                        self.servers.reset();
                    } else if let Some(items) = self.servers.value().cloned() {
                        let mut kept = items;
                        if let Some(server) = kept.iter_mut().find(|s| s.id == server_id) {
                            if let Some(tools) = server.discovered_tools.as_mut() {
                                if let Some(item) = tools.iter_mut().find(|t| t.name == tool) {
                                    item.enabled = Some(enabled);
                                }
                            }
                        }
                        self.servers.set(kept);
                    }
                }
                if let Some(id) = self.delete_confirm.clone() {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("删除该 MCP 服务？")
                                .size(11.0)
                                .color(ctx.theme.palette.label_secondary),
                        );
                        if Button::new(t!("取消"))
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                        {
                            self.delete_confirm = None;
                        }
                        if Button::danger(t!("删除"))
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                        {
                            self.delete_confirm = None;
                            if ctx.network {
                                let _ = ctx.api.delete_mcp_server(&id);
                                self.servers.reset();
                            } else if let Some(items) = self.servers.value().cloned() {
                                let kept: Vec<McpServer> =
                                    items.into_iter().filter(|s| s.id != id).collect();
                                self.servers.set(kept);
                            }
                        }
                    });
                }
            });
        self.editor_dialog(ui, ctx);
    }

    fn editor_dialog(&mut self, ui: &mut egui::Ui, ctx: &ModuleCtx) {
        let Some(form) = self.editor.as_mut() else {
            return;
        };
        let egui_ctx = ui.ctx().clone();
        let mut open = true;
        let mut save = false;
        let mut cancel = false;
        danmo_ui::widgets::Dialog::new("native-mcp-editor", "MCP 服务")
            .width(520.0)
            .show(&egui_ctx, &mut open, |ui| {
                TextInput::new(&mut form.name).label(t!("名称")).show(ui);
                ui.add_space(6.0);
                let transports = [
                    ("stdio".to_owned(), "stdio"),
                    ("sse".to_owned(), "SSE"),
                    ("streamable-http".to_owned(), "Streamable HTTP"),
                ];
                Select::new("native-mcp-transport", &mut form.transport, &transports)
                    .width(200.0)
                    .show(ui);
                ui.add_space(6.0);
                if form.transport == "stdio" {
                    TextInput::new(&mut form.command).label("命令").show(ui);
                    ui.add_space(6.0);
                    TextInput::new(&mut form.args).label("参数").show(ui);
                } else {
                    TextInput::new(&mut form.url).label("URL").show(ui);
                }
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if Button::new(t!("取消")).show(ui).clicked() {
                        cancel = true;
                    }
                    if Button::primary(t!("保存"))
                        .enabled(!form.name.trim().is_empty())
                        .show(ui)
                        .clicked()
                    {
                        save = true;
                    }
                });
            });
        if cancel || !open {
            self.editor = None;
        } else if save {
            let form = self.editor.take().unwrap();
            if ctx.network {
                let _ = ctx.api.save_mcp_server(form.id.as_deref(), form.body());
                self.servers.reset();
            } else if let Some(items) = self.servers.value().cloned() {
                let mut kept = items;
                match &form.id {
                    Some(id) => {
                        if let Some(item) = kept.iter_mut().find(|s| &s.id == id) {
                            item.name = form.name.clone();
                            item.transport = form.transport.clone();
                            item.command = form.command.clone();
                            item.args = form.args.clone();
                            item.url = form.url.clone();
                        }
                    }
                    None => kept.push(McpServer {
                        id: format!("mcp-demo-{}", kept.len() + 1),
                        name: form.name.clone(),
                        transport: form.transport.clone(),
                        command: form.command.clone(),
                        args: form.args.clone(),
                        url: form.url.clone(),
                        enabled: true,
                        ..Default::default()
                    }),
                }
                self.servers.set(kept);
            }
        }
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
