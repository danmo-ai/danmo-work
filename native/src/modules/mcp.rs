//! Connectors (连接器): master-detail MCP server editor, mirroring the Web view.

use danmo_ui::egui::{self, ScrollArea};
use danmo_ui::prelude::*;

use super::dto::{McpServer, McpTool};
use super::{
    bottom_bar, detail_empty, detail_header, field, list_header, list_row, page_shell, section,
    setting_row, setting_toggle, split_page, Module, ModuleCtx, Remote,
};

#[derive(Default)]
pub struct McpModule {
    servers: Remote<Vec<McpServer>>,
    selected: Option<String>,
    form: Option<McpServer>,
    market_tab: bool,
    market: Remote<crate::api::MarketCatalogDto>,
    market_selected: Option<String>,
    headers_text: String,
    header_secrets_text: String,
    access_token: String,
    confirm_delete: bool,
}

impl McpModule {
    pub fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut ModuleCtx) -> bool {
        if !ctx.network {
            self.seed_demo();
            if self.market.value().is_none() {
                self.market.set(super::demo_market("connector"));
            }
        }
        let back = std::cell::Cell::new(false);
        ctx.load(&mut self.servers, |api| api.get_json("/mcp/servers"));
        let mut servers = self.servers.value().cloned().unwrap_or_default();
        servers.sort_by_key(|server| server.name.to_lowercase());
        if self.form.is_none() {
            let preferred = self
                .selected
                .as_ref()
                .and_then(|id| servers.iter().find(|server| &server.id == id))
                .or_else(|| servers.first());
            if let Some(server) = preferred.cloned() {
                self.selected = Some(server.id.clone());
                self.form = Some(server);
                self.reset_secret_editors();
            }
        }
        let selected_id = self.selected.clone();
        let market_items = if self.market_tab {
            super::market_items(self.market.value(), "connector")
        } else {
            Vec::new()
        };
        let mut market_selected = self.market_selected.clone();
        let right_market_selected = market_selected.clone();
        let mut market_action = None;
        let mut select: Option<String> = None;
        let mut new_request = false;
        let mut refresh_list = false;
        let mut market = self.market_tab;
        let theme = ctx.theme;
        page_shell(
            ui,
            theme,
            Module::Mcp.icon(),
            crate::i18n::tr("连接器"),
            crate::i18n::tr("通过 MCP 接入外部工具服务；配置连接方式后刷新动作即可启用。"),
            |ui| {
                if Button::new(crate::i18n::tr("刷新"))
                    .variant(ButtonVariant::Ghost)
                    .size(ControlSize::Small)
                    .show(ui)
                    .clicked()
                {
                    refresh_list = true;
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
                    "native-mcp-split",
                    |ui| {
                        let tabs = [
                            (false, crate::i18n::tr("本地")),
                            (true, crate::i18n::tr("市场")),
                        ];
                        Segmented::new("native-mcp-source", &mut market, &tabs)
                            .full_width(true)
                            .show(ui);
                        ui.add_space(10.0);
                        if market {
                            super::market_rail(ui, theme, &market_items, &mut market_selected);
                        } else {
                            new_request |= list_header(
                                ui,
                                theme,
                                crate::i18n::tr("连接器"),
                                servers.len(),
                                Some("新建连接器"),
                            );
                            if servers.is_empty() {
                                super::list_empty(ui, theme, crate::i18n::tr("还没有连接器"));
                            }
                            ScrollArea::vertical()
                                .id_salt("native-mcp-list")
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    for server in &servers {
                                        let active =
                                            selected_id.as_deref() == Some(server.id.as_str());
                                        let state = match server.status.as_str() {
                                            "connected" => {
                                                (crate::i18n::tr("已连接"), Tone::Success)
                                            }
                                            "error" => (crate::i18n::tr("错误"), Tone::Danger),
                                            _ => (crate::i18n::tr("未连接"), Tone::Neutral),
                                        };
                                        if list_row(
                                            ui,
                                            theme,
                                            active,
                                            server.name.as_str(),
                                            server.name.as_str(),
                                            server.transport.as_str(),
                                            Some(state),
                                        )
                                        .clicked()
                                        {
                                            select = Some(server.id.clone());
                                        }
                                    }
                                    if !servers.iter().any(|server| {
                                        server.id == "codegraph" || server.catalog_id == "codegraph"
                                    }) {
                                        ui.add_space(12.0);
                                        ui.label(
                                            danmo_ui::egui::RichText::new(crate::i18n::tr(
                                                "还没有安装 CodeGraph：它把代码索引提供给 Agent。",
                                            ))
                                            .font(
                                                danmo_ui::theme(ui.ctx())
                                                    .font_id(TextRole::Caption),
                                            )
                                            .color(theme.palette.label_tertiary),
                                        );
                                        ui.add_space(6.0);
                                        if Button::new(crate::i18n::tr("安装 CodeGraph"))
                                            .size(ControlSize::Small)
                                            .show(ui)
                                            .clicked()
                                        {
                                            market = true;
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
                        } else {
                            self.detail(ui, ctx);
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
                        .install_market_overwrite(&source_id, "connector", &id, overwrite)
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
                    self.servers.reset();
                    self.market.reset();
                }
                super::MarketAction::Uninstall { id } => {
                    match ctx.api.uninstall_market_item("connector", &id) {
                        Ok(()) => ctx.toasts.success(ctx.ctx, crate::i18n::tr("已卸载")),
                        Err(error) => ctx.toasts.danger(ctx.ctx, error.as_str()),
                    }
                    self.servers.reset();
                    self.market.reset();
                }
            }
        }
        if refresh_list {
            self.form = None;
            self.servers.reset();
        }
        if new_request {
            self.selected = None;
            self.form = Some(McpServer {
                transport: "stdio".to_owned(),
                enabled: true,
                ambient_mount: true,
                auth: "none".to_owned(),
                ..Default::default()
            });
            self.headers_text.clear();
            self.header_secrets_text.clear();
            self.access_token.clear();
        }
        if let Some(id) = select {
            self.selected = Some(id.clone());
            self.form = servers.iter().find(|s| s.id == id).cloned();
            self.reset_secret_editors();
        }
        back.get()
    }

    fn detail(&mut self, ui: &mut egui::Ui, ctx: &mut ModuleCtx) {
        let theme = ctx.theme;
        let Some(mut form) = self.form.clone() else {
            detail_empty(ui, theme, Icon::Terminal, crate::i18n::tr("选择连接器"));
            return;
        };
        let mut save = false;
        let mut delete = false;
        let can_delete = self.selected.as_deref() == Some(form.id.as_str()) && !form.id.is_empty();
        let mut refresh = false;
        let mut save_token = false;
        let mut tool_toggles: Vec<(String, bool)> = Vec::new();
        let creating = self.selected.is_none();
        let title = if form.name.is_empty() {
            crate::i18n::tr("新建连接器").to_owned()
        } else {
            form.name.clone()
        };
        let avatar = if form.id.is_empty() {
            title.clone()
        } else {
            form.id.clone()
        };
        detail_header(
            ui,
            theme,
            avatar.as_str(),
            title.as_str(),
            |ui| {
                Badge::new(match form.status.as_str() {
                    "connected" => crate::i18n::tr("已连接"),
                    "error" => crate::i18n::tr("错误"),
                    _ => crate::i18n::tr("未连接"),
                })
                .tone(match form.status.as_str() {
                    "connected" => Tone::Success,
                    "error" => Tone::Danger,
                    _ => Tone::Neutral,
                })
                .bordered(false)
                .show(ui);
                if !form.id.is_empty() {
                    ui.label(
                        danmo_ui::egui::RichText::new(form.id.as_str())
                            .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                            .color(theme.palette.label_tertiary),
                    );
                }
            },
            |ui| {
                if Button::new(crate::i18n::tr("刷新动作"))
                    .size(ControlSize::Small)
                    .enabled(!form.id.is_empty())
                    .show(ui)
                    .clicked()
                {
                    refresh = true;
                }
            },
        );
        ScrollArea::vertical()
            .id_salt("native-mcp-detail")
            .auto_shrink([false, false])
            .max_height(ui.available_height() - 64.0)
            .show(ui, |ui| {
                section(ui, theme, crate::i18n::tr("基本信息"), "", |ui| {
                    setting_row(ui, theme, crate::i18n::tr("名称"), "", |ui| {
                        TextInput::new(&mut form.name)
                            .accessible_name("名称")
                            .show(ui)
                    });
                    ui.add_space(12.0);
                    setting_row(
                        ui,
                        theme,
                        crate::i18n::tr("传输方式"),
                        "STDIO 启动本地进程；SSE / HTTP 连接远程服务。",
                        |ui| {
                            let transports = [
                                ("stdio".to_owned(), "STDIO"),
                                ("sse".to_owned(), "SSE"),
                                ("streamable-http".to_owned(), "Streamable HTTP"),
                            ];
                            Select::new("native-mcp-transport", &mut form.transport, &transports)
                                .width(ui.available_width())
                                .show(ui)
                        },
                    );
                    ui.add_space(12.0);
                    setting_row(ui, theme, crate::i18n::tr("描述"), "", |ui| {
                        TextInput::new(&mut form.description)
                            .accessible_name("描述")
                            .multiline(2)
                            .show(ui)
                    });
                });
                ui.add_space(12.0);
                section(
                    ui,
                    theme,
                    crate::i18n::tr("连接"),
                    if form.transport == "stdio" {
                        "启动命令、参数和环境变量。"
                    } else {
                        "服务地址。"
                    },
                    |ui| {
                        if form.transport == "stdio" {
                            ui.columns(2, |columns| {
                                field(&mut columns[0], theme, "Command", "", |ui| {
                                    TextInput::new(&mut form.command)
                                        .accessible_name("Command")
                                        .placeholder("npx")
                                        .mono(true)
                                        .show(ui)
                                });
                                field(&mut columns[1], theme, "Args", "", |ui| {
                                    TextInput::new(&mut form.args)
                                        .accessible_name("Args")
                                        .placeholder("-y @modelcontextprotocol/server-memory")
                                        .mono(true)
                                        .show(ui)
                                });
                            });
                        } else {
                            field(ui, theme, "URL", "", |ui| {
                                TextInput::new(&mut form.url)
                                    .accessible_name("URL")
                                    .placeholder("http://localhost:3000/sse")
                                    .mono(true)
                                    .show(ui)
                            });
                        }
                        ui.add_space(12.0);
                        field(
                            ui,
                            theme,
                            crate::i18n::tr("环境变量"),
                            "每行一个 KEY=VALUE。",
                            |ui| {
                                TextInput::new(&mut form.env)
                                    .accessible_name("环境变量")
                                    .placeholder("KEY=VALUE")
                                    .mono(true)
                                    .multiline(4)
                                    .show(ui);
                            },
                        );
                        if form.transport != "stdio" {
                            ui.add_space(12.0);
                            field(
                                ui,
                                theme,
                                crate::i18n::tr("请求头"),
                                "每行一个 KEY=VALUE。",
                                |ui| {
                                    TextInput::new(&mut self.headers_text)
                                        .accessible_name("请求头")
                                        .placeholder("Authorization=Bearer …")
                                        .mono(true)
                                        .multiline(3)
                                        .show(ui);
                                },
                            );
                            ui.add_space(12.0);
                            setting_row(ui, theme, crate::i18n::tr("认证方式"), "", |ui| {
                                let auths = [
                                    ("none".to_owned(), crate::i18n::tr("无需认证")),
                                    ("headers".to_owned(), crate::i18n::tr("请求头密钥")),
                                    ("oauth".to_owned(), "OAuth"),
                                ];
                                Select::new("native-mcp-auth", &mut form.auth, &auths)
                                    .width(ui.available_width())
                                    .show(ui)
                            });
                            if form.auth == "headers" || form.auth == "oauth" {
                                ui.add_space(12.0);
                                field(
                                    ui,
                                    theme,
                                    crate::i18n::tr("请求头密钥"),
                                    "保存后会写入密钥存储，不回显。",
                                    |ui| {
                                        TextInput::new(&mut self.header_secrets_text)
                                            .accessible_name("请求头密钥")
                                            .placeholder("KEY=VALUE")
                                            .mono(true)
                                            .multiline(3)
                                            .show(ui);
                                    },
                                );
                            }
                            if !creating && form.auth == "oauth" {
                                ui.add_space(12.0);
                                ui.horizontal(|ui| {
                                    TextInput::new(&mut self.access_token)
                                        .accessible_name("访问令牌")
                                        .placeholder("粘贴 Access Token")
                                        .mono(true)
                                        .width((ui.available_width() - 80.0).max(120.0))
                                        .show(ui);
                                    if Button::new(crate::i18n::tr("保存令牌"))
                                        .size(ControlSize::Small)
                                        .enabled(!self.access_token.trim().is_empty())
                                        .show(ui)
                                        .clicked()
                                    {
                                        save_token = true;
                                    }
                                });
                            }
                        }
                    },
                );
                ui.add_space(12.0);
                section(
                    ui,
                    theme,
                    crate::i18n::tr("动作"),
                    crate::i18n::tr("连接器暴露给 Agent 的工具；刷新后逐个启用。"),
                    |ui| match form.discovered_tools.as_mut() {
                        Some(tools) if !tools.is_empty() => {
                            for tool in tools.iter_mut() {
                                let mut enabled = tool.enabled.unwrap_or(true);
                                if setting_toggle(
                                    ui,
                                    theme,
                                    tool.name.as_str(),
                                    tool.description.as_str(),
                                    &mut enabled,
                                ) {
                                    tool.enabled = Some(enabled);
                                    tool_toggles.push((tool.name.clone(), enabled));
                                }
                                ui.add_space(8.0);
                            }
                        }
                        _ => {
                            ui.label(
                                danmo_ui::egui::RichText::new(crate::i18n::tr(
                                    "还没有动作，点右上角刷新。",
                                ))
                                .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                                .color(theme.palette.label_tertiary),
                            );
                        }
                    },
                );
                ui.add_space(12.0);
                section(ui, theme, crate::i18n::tr("挂载"), "", |ui| {
                    setting_toggle(
                        ui,
                        theme,
                        crate::i18n::tr("已启用"),
                        crate::i18n::tr("关闭后 Agent 不会看到这个连接器。"),
                        &mut form.enabled,
                    );
                    ui.add_space(10.0);
                    setting_toggle(
                        ui,
                        theme,
                        crate::i18n::tr("Ambient 挂载"),
                        crate::i18n::tr("开启后所有主 Agent 都能直接使用。"),
                        &mut form.ambient_mount,
                    );
                });
            });
        bottom_bar(ui, theme, "⌘S 保存", |ui| {
            if Button::primary(crate::i18n::tr("保存")).show(ui).clicked() {
                save = true;
            }
            if can_delete
                && Button::danger(crate::i18n::tr("删除连接器"))
                    .icon(Icon::Trash)
                    .size(ControlSize::Small)
                    .show(ui)
                    .clicked()
            {
                delete = true;
            }
        });
        let id = form.id.clone();
        self.form = Some(form.clone());
        if save {
            self.save_current(ctx);
        }
        if save_token && ctx.network {
            match ctx.api.complete_mcp_oauth(&id, self.access_token.trim()) {
                Ok(()) => {
                    self.access_token.clear();
                    self.servers.reset();
                    ctx.toasts.success(ctx.ctx, crate::i18n::tr("令牌已保存"));
                }
                Err(error) => ctx.toasts.danger(ctx.ctx, error.as_str()),
            }
        }
        if refresh && ctx.network {
            let _ = ctx.post(format!("/mcp/servers/{id}/refresh-tools"));
            self.form = None;
            self.servers.reset();
        }
        for (tool, enabled) in tool_toggles {
            if ctx.network {
                let _ = ctx.api.toggle_mcp_tool(&id, &tool, enabled);
                self.servers.reset();
            }
        }
        if delete {
            self.confirm_delete = true;
        }
        if self.confirm_delete {
            let mut open = true;
            let message = format!(
                "{} {}",
                crate::i18n::tr("删除该连接器后无法恢复："),
                form.name
            );
            if danmo_ui::widgets::confirm(
                ui.ctx(),
                "native-mcp-delete",
                &mut open,
                crate::i18n::tr("删除连接器"),
                message.as_str(),
                crate::i18n::tr("确认删除"),
                true,
            ) {
                if ctx.network {
                    let _ = ctx.api.delete_mcp_server(&id);
                    self.servers.reset();
                } else if let Some(items) = self.servers.value().cloned() {
                    let kept: Vec<McpServer> = items.into_iter().filter(|s| s.id != id).collect();
                    self.servers.set(kept);
                }
                self.form = None;
                self.selected = None;
                self.confirm_delete = false;
                ctx.toasts.success(ctx.ctx, crate::i18n::tr("已删除"));
            } else if !open {
                self.confirm_delete = false;
            }
        }
    }

    /// Save the connector being created/edited (⌘S or the footer's 保存).
    pub fn save_current(&mut self, ctx: &mut ModuleCtx) -> bool {
        let Some(mut form) = self.form.clone() else {
            return false;
        };
        if form.name.trim().is_empty() {
            ctx.toasts
                .warning(ctx.ctx, crate::i18n::tr("请填写连接器名称"));
            return false;
        }
        form.name = form.name.trim().to_owned();
        form.headers = parse_secrets(&self.headers_text);
        let creating = self.selected.is_none();
        let id = form.id.clone();
        if ctx.network {
            let mut body = serde_json::to_value(&form).unwrap_or_default();
            let secrets = parse_secrets(&self.header_secrets_text);
            if !secrets.is_empty() {
                body["headerSecrets"] = serde_json::to_value(secrets).unwrap_or_default();
            }
            let result = if creating {
                ctx.api.save_mcp_server(None, body)
            } else {
                ctx.api.save_mcp_server(Some(&id), body)
            };
            match result {
                Ok(saved_id) => {
                    if creating && !saved_id.is_empty() {
                        form.id = saved_id.clone();
                        self.selected = Some(saved_id);
                    }
                }
                Err(error) => {
                    ctx.toasts.danger(ctx.ctx, error.as_str());
                    return false;
                }
            }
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
        self.form = Some(form);
        self.header_secrets_text.clear();
        ctx.toasts.success(ctx.ctx, crate::i18n::tr("已保存"));
        true
    }

    fn reset_secret_editors(&mut self) {
        let headers = self
            .form
            .as_ref()
            .map(|form| {
                form.headers
                    .iter()
                    .map(|(key, value)| format!("{key}={value}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        self.headers_text = headers;
        self.header_secrets_text.clear();
        self.access_token.clear();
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
            status: "connected".to_owned(),
            discovered_tools: Some(vec![McpTool {
                name: "get_scene_info".to_owned(),
                description: "Facts about the scene as text.".to_owned(),
                enabled: Some(true),
            }]),
            ..Default::default()
        }]);
    }
}

fn parse_secrets(text: &str) -> std::collections::BTreeMap<String, String> {
    let mut map = std::collections::BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            let key = key.trim();
            if !key.is_empty() {
                map.insert(key.to_owned(), value.trim().to_owned());
            }
        }
    }
    map
}
