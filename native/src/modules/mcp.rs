//! Connectors (连接器): master-detail MCP server editor, mirroring the Web view.

use danmo_ui::egui::{self, ScrollArea};
use danmo_ui::prelude::*;

use super::dto::{McpServer, McpTool};
use super::{
    bottom_bar, detail_empty, detail_header, field, list_header, list_row, page_shell_split,
    section, setting_row, setting_toggle, split_page, Module, ModuleCtx, Remote,
};

#[derive(Default)]
pub struct McpModule {
    servers: Remote<Vec<McpServer>>,
    selected: Option<String>,
    form: Option<McpServer>,
    market_tab: bool,
    market: Remote<crate::api::MarketCatalogDto>,
    market_sources: Remote<Vec<crate::api::MarketSourceDto>>,
    market_selected: Option<String>,
    market_ui: super::MarketUiState,
    market_focus_codegraph: bool,
    request_market: bool,
    market_refresh: bool,
    pending_view_installed: Option<String>,
    headers_text: String,
    header_secrets_text: String,
    access_token: String,
    oauth_code: String,
    oauth_state: String,
    confirm_delete: bool,
}

impl McpModule {
    pub fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut ModuleCtx) -> bool {
        if !ctx.network {
            self.seed_demo();
            if self.market.value().is_none() {
                self.market.set(super::demo_market("connector"));
            }
            if self.market_sources.value().is_none() {
                self.market_sources.set(super::demo_market_sources());
            }
        }
        let back = std::cell::Cell::new(false);
        ctx.load(&mut self.servers, |api| api.get_json("/mcp/servers"));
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
        let mut servers = self.servers.value().cloned().unwrap_or_default();
        servers.sort_by_key(|server| server.name.to_lowercase());
        if let Some(target) = self.pending_view_installed.clone() {
            if let Some(server) = servers
                .iter()
                .find(|server| server.catalog_id == target || server.id == target)
            {
                self.selected = Some(server.id.clone());
                self.form = Some(server.clone());
                self.reset_secret_editors();
                self.market_tab = false;
                self.pending_view_installed = None;
            } else if self.servers.value().is_some() {
                self.pending_view_installed = None;
                ctx.toasts
                    .warning(ctx.ctx, crate::i18n::tr("未找到已安装的连接器"));
            }
        }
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
        let market_loading = self.market.loading();
        let market_error = self.market.error().cloned();
        let market_catalog = self.market.value().cloned().unwrap_or_default();
        let market_sources = self.market_sources.value().cloned().unwrap_or_default();
        let market_warnings = market_catalog.warnings.clone();
        let market_log = self.market_ui.log.clone();
        if self.market_tab && self.market_focus_codegraph && !market_catalog.items.is_empty() {
            if let Some(key) = super::market_codegraph_key(&market_catalog) {
                self.market_selected = Some(key);
            }
            self.market_focus_codegraph = false;
        }
        let market_items = if self.market_tab {
            super::market_items(Some(&market_catalog), "connector")
        } else {
            Vec::new()
        };
        let mut market_selected = self.market_selected.clone();
        let right_market_selected = market_selected.clone();
        let mut market_action = None;
        let mut market_refresh = false;
        let mut focus_codegraph = false;
        let mut select: Option<String> = None;
        let mut new_request = false;
        let mut refresh_list = false;
        let mut market = self.market_tab;
        let theme = ctx.theme;
        page_shell_split(
            ui,
            theme,
            Module::Mcp.icon(),
            crate::i18n::tr("连接器"),
            crate::i18n::tr("通过 MCP 接入外部工具服务；配置连接方式后刷新动作即可启用。"),
            |ui| {
                if crate::widgets::page_action(crate::i18n::tr("刷新"))
                    .show(ui)
                    .clicked()
                {
                    refresh_list = true;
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
                    "native-mcp-split",
                    |ui| {
                        let tabs = [
                            (false, crate::i18n::tr("本地")),
                            (true, crate::i18n::tr("市场")),
                        ];
                        Segmented::new("native-mcp-source", &mut market, &tabs)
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
                            new_request |= list_header(
                                ui,
                                theme,
                                crate::i18n::tr("连接器"),
                                servers.len(),
                                Some(crate::i18n::tr("新建连接器")),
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
                                            .full_width()
                                            .show(ui)
                                            .clicked()
                                        {
                                            market = true;
                                            focus_codegraph = true;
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
                                "connector",
                                &market_sources,
                                &market_warnings,
                                market_log.as_ref(),
                            );
                        } else {
                            self.detail(ui, ctx);
                        }
                    },
                );
            },
        );
        let requested_market = std::mem::take(&mut self.request_market);
        self.market_tab = if requested_market { true } else { market };
        if focus_codegraph {
            self.market_focus_codegraph = true;
        }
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
                        .install(ctx, "connector", &source_id, &id, &name, overwrite)
                    {
                        self.servers.reset();
                        self.market.reset();
                        self.market_refresh = true;
                    }
                }
                super::MarketAction::Uninstall {
                    id,
                    name,
                    source_id,
                    has_uninstall_deps,
                } => {
                    self.market_ui.request_uninstall(
                        "connector",
                        &id,
                        &name,
                        &source_id,
                        has_uninstall_deps,
                    );
                }
                super::MarketAction::ViewInstalled { id } => {
                    self.market_tab = false;
                    self.pending_view_installed = Some(id);
                    self.market_ui.log = None;
                }
                super::MarketAction::CloseLog => self.market_ui.log = None,
            }
        }
        if self.market_ui.confirm_uninstall(ui, ctx) {
            self.servers.reset();
            self.market.reset();
            self.market_refresh = true;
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
            self.oauth_code.clear();
            self.oauth_state.clear();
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
            ui.add_space(8.0);
            ui.vertical_centered(|ui| {
                ui.horizontal(|ui| {
                    let total = 320.0;
                    ui.add_space(((ui.available_width() - total) * 0.5).max(0.0));
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if Button::new(crate::i18n::tr("市场")).show(ui).clicked() {
                        self.request_market = true;
                    }
                    if Button::new(crate::i18n::tr("安装 CodeGraph"))
                        .show(ui)
                        .clicked()
                    {
                        self.request_market = true;
                        self.market_focus_codegraph = true;
                    }
                });
            });
            return;
        };
        let mut save = false;
        let mut delete = false;
        let can_delete = self.selected.as_deref() == Some(form.id.as_str()) && !form.id.is_empty();
        let mut refresh = false;
        let mut save_token = false;
        let mut begin_oauth = false;
        let mut save_code = false;
        let mut toggle_enabled = false;
        let mut cancel = false;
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
                            .accessible_name(crate::i18n::tr("名称"))
                            .show(ui)
                    });
                    ui.add_space(12.0);
                    setting_row(
                        ui,
                        theme,
                        crate::i18n::tr("传输方式"),
                        crate::i18n::tr("STDIO 启动本地进程；SSE / HTTP 连接远程服务。"),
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
                            .accessible_name(crate::i18n::tr("描述"))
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
                        crate::i18n::tr("启动命令、参数和环境变量。")
                    } else {
                        crate::i18n::tr("服务地址。")
                    },
                    |ui| {
                        if form.transport == "stdio" {
                            ui.columns(2, |columns| {
                                field(
                                    &mut columns[0],
                                    theme,
                                    crate::i18n::tr("启动命令"),
                                    "",
                                    |ui| {
                                        TextInput::new(&mut form.command)
                                            .accessible_name(crate::i18n::tr("启动命令"))
                                            .placeholder("npx")
                                            .mono(true)
                                            .show(ui)
                                    },
                                );
                                field(&mut columns[1], theme, crate::i18n::tr("参数"), "", |ui| {
                                    TextInput::new(&mut form.args)
                                        .accessible_name(crate::i18n::tr("参数"))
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
                            crate::i18n::tr("每行一个 KEY=VALUE。"),
                            |ui| {
                                TextInput::new(&mut form.env)
                                    .accessible_name(crate::i18n::tr("环境变量"))
                                    .placeholder("KEY=VALUE")
                                    .mono(true)
                                    .multiline(4)
                                    .show(ui);
                            },
                        );
                        ui.add_space(12.0);
                        setting_row(
                            ui,
                            theme,
                            crate::i18n::tr("工具超时"),
                            crate::i18n::tr("秒。0 表示使用默认超时。"),
                            |ui| {
                                let mut timeout = form.tool_timeout.max(0) as f32;
                                if Slider::new(&mut timeout)
                                    .range(0.0, 600.0)
                                    .step(1.0)
                                    .show_value(true)
                                    .width(ui.available_width())
                                    .show(ui)
                                    .changed()
                                {
                                    form.tool_timeout = timeout as i64;
                                }
                            },
                        );
                        ui.add_space(12.0);
                        setting_row(
                            ui,
                            theme,
                            crate::i18n::tr("网络策略"),
                            crate::i18n::tr("留空时跟随运行时沙箱网络。"),
                            |ui| {
                                let networks = [
                                    (String::new(), crate::i18n::tr("跟随沙箱")),
                                    ("deny".to_owned(), crate::i18n::tr("禁止联网")),
                                    ("allow".to_owned(), crate::i18n::tr("允许")),
                                    ("allowlist".to_owned(), crate::i18n::tr("域名白名单")),
                                ];
                                Select::new("native-mcp-network", &mut form.network, &networks)
                                    .width(ui.available_width())
                                    .show(ui)
                            },
                        );
                        if form.transport != "stdio" {
                            ui.add_space(12.0);
                            field(
                                ui,
                                theme,
                                crate::i18n::tr("请求头"),
                                crate::i18n::tr("每行一个 KEY=VALUE。"),
                                |ui| {
                                    TextInput::new(&mut self.headers_text)
                                        .accessible_name(crate::i18n::tr("请求头"))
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
                                    crate::i18n::tr("保存后会写入密钥存储，不回显。"),
                                    |ui| {
                                        TextInput::new(&mut self.header_secrets_text)
                                            .accessible_name(crate::i18n::tr("请求头密钥"))
                                            .placeholder("KEY=VALUE")
                                            .mono(true)
                                            .multiline(3)
                                            .show(ui);
                                    },
                                );
                            }
                            if form.auth == "oauth" {
                                ui.add_space(12.0);
                                field(ui, theme, crate::i18n::tr("OAuth 客户端 ID"), "", |ui| {
                                    TextInput::new(&mut form.oauth_client_id)
                                        .accessible_name(crate::i18n::tr("OAuth 客户端 ID"))
                                        .mono(true)
                                        .show(ui);
                                });
                                ui.add_space(12.0);
                                field(ui, theme, crate::i18n::tr("授权地址"), "", |ui| {
                                    TextInput::new(&mut form.oauth_authorize_url)
                                        .accessible_name(crate::i18n::tr("授权地址"))
                                        .mono(true)
                                        .show(ui);
                                });
                                ui.add_space(12.0);
                                field(ui, theme, crate::i18n::tr("令牌地址"), "", |ui| {
                                    TextInput::new(&mut form.oauth_token_url)
                                        .accessible_name(crate::i18n::tr("令牌地址"))
                                        .mono(true)
                                        .show(ui);
                                });
                                ui.add_space(12.0);
                                field(ui, theme, crate::i18n::tr("授权范围"), "", |ui| {
                                    TextInput::new(&mut form.oauth_scopes)
                                        .accessible_name(crate::i18n::tr("授权范围"))
                                        .show(ui);
                                });
                                if !form.oauth_status.is_empty() {
                                    ui.add_space(8.0);
                                    super::info_row(
                                        ui,
                                        theme,
                                        crate::i18n::tr("授权状态"),
                                        form.oauth_status.as_str(),
                                    );
                                }
                            }
                            if !creating && form.auth == "oauth" {
                                ui.add_space(12.0);
                                if Button::new(crate::i18n::tr("开始授权"))
                                    .enabled(!form.oauth_authorize_url.trim().is_empty())
                                    .show(ui)
                                    .clicked()
                                {
                                    begin_oauth = true;
                                }
                                ui.add_space(8.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    ui.spacing_mut().item_spacing.y = 8.0;
                                    TextInput::new(&mut self.oauth_code)
                                        .accessible_name(crate::i18n::tr("授权码"))
                                        .placeholder(crate::i18n::tr("粘贴授权码"))
                                        .mono(true)
                                        .width(ui.available_width().clamp(120.0, 280.0))
                                        .show(ui);
                                    if Button::new(crate::i18n::tr("提交授权码"))
                                        .size(ControlSize::Small)
                                        .enabled(!self.oauth_code.trim().is_empty())
                                        .show(ui)
                                        .clicked()
                                    {
                                        save_code = true;
                                    }
                                });
                                ui.add_space(8.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    ui.spacing_mut().item_spacing.y = 8.0;
                                    TextInput::new(&mut self.access_token)
                                        .accessible_name(crate::i18n::tr("访问令牌"))
                                        .placeholder(crate::i18n::tr("粘贴 Access Token"))
                                        .mono(true)
                                        .width(ui.available_width().clamp(120.0, 280.0))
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
                    ui.add_space(8.0);
                    setting_toggle(
                        ui,
                        theme,
                        crate::i18n::tr("Ambient 挂载"),
                        crate::i18n::tr("开启后所有主 Agent 都能直接使用。"),
                        &mut form.ambient_mount,
                    );
                });
            });
        bottom_bar(
            ui,
            theme,
            Some(Keybinding::key(egui::Key::S).command()),
            |ui| {
                if Button::primary(crate::i18n::tr("保存")).show(ui).clicked() {
                    save = true;
                }
                if !creating
                    && !form.id.is_empty()
                    && Button::new(if form.enabled {
                        crate::i18n::tr("禁用")
                    } else {
                        crate::i18n::tr("启用")
                    })
                    .show(ui)
                    .clicked()
                {
                    toggle_enabled = true;
                }
                if creating && Button::new(crate::i18n::tr("取消")).show(ui).clicked() {
                    cancel = true;
                }
                if can_delete
                    && Button::danger(crate::i18n::tr("删除连接器"))
                        .icon(Icon::Trash)
                        .show(ui)
                        .clicked()
                {
                    delete = true;
                }
            },
        );
        if cancel {
            self.form = None;
            self.selected = None;
            return;
        }
        let id = form.id.clone();
        self.form = Some(form.clone());
        if toggle_enabled {
            form.enabled = !form.enabled;
            self.form = Some(form.clone());
            self.save_current(ctx);
        } else if save {
            self.save_current(ctx);
        }
        if begin_oauth && ctx.network && self.save_current(ctx) {
            let saved_id = self
                .form
                .as_ref()
                .map(|form| form.id.clone())
                .unwrap_or(id.clone());
            match ctx.api.begin_mcp_oauth(&saved_id) {
                Ok(started) if !started.authorize_url.is_empty() => {
                    self.oauth_state = started.state;
                    if let Some(form) = self.form.as_mut() {
                        form.oauth_status = "pending".to_owned();
                    }
                    ctx.ctx
                        .open_url(egui::OpenUrl::new_tab(started.authorize_url));
                    ctx.toasts
                        .success(ctx.ctx, crate::i18n::tr("已打开授权页，完成后粘贴授权码"));
                }
                Ok(_) => ctx.toasts.danger(ctx.ctx, crate::i18n::tr("授权地址为空")),
                Err(error) => ctx.toasts.danger(ctx.ctx, error.as_str()),
            }
        }
        if save_code && ctx.network {
            let token_url = self
                .form
                .as_ref()
                .map(|form| form.oauth_token_url.trim().to_owned())
                .unwrap_or_default();
            if token_url.is_empty() {
                ctx.toasts
                    .warning(ctx.ctx, crate::i18n::tr("请先填写令牌地址"));
            } else if self.save_current(ctx) {
                let saved_id = self
                    .form
                    .as_ref()
                    .map(|form| form.id.clone())
                    .unwrap_or(id.clone());
                match ctx.api.complete_mcp_oauth_code(
                    &saved_id,
                    self.oauth_code.trim(),
                    self.oauth_state.trim(),
                    "",
                ) {
                    Ok(()) => {
                        self.oauth_code.clear();
                        self.oauth_state.clear();
                        self.form = None;
                        self.servers.reset();
                        ctx.toasts.success(ctx.ctx, crate::i18n::tr("授权已完成"));
                    }
                    Err(error) => ctx.toasts.danger(ctx.ctx, error.as_str()),
                }
            }
        }
        if save_token && ctx.network {
            match ctx.api.complete_mcp_oauth(&id, self.access_token.trim()) {
                Ok(()) => {
                    self.access_token.clear();
                    self.form = None;
                    self.servers.reset();
                    ctx.toasts.success(ctx.ctx, crate::i18n::tr("令牌已保存"));
                }
                Err(error) => ctx.toasts.danger(ctx.ctx, error.as_str()),
            }
        }
        if refresh && ctx.network {
            match ctx.post(format!("/mcp/servers/{id}/refresh-tools")) {
                Ok(()) => {
                    self.form = None;
                    self.servers.reset();
                    ctx.toasts.success(ctx.ctx, crate::i18n::tr("动作已刷新"));
                }
                Err(error) => ctx.toasts.danger(ctx.ctx, error.as_str()),
            }
        }
        if !tool_toggles.is_empty() && ctx.network {
            let mut failed = None;
            for (tool, enabled) in tool_toggles {
                if let Err(error) = ctx.api.toggle_mcp_tool(&id, &tool, enabled) {
                    failed = Some(error);
                    break;
                }
            }
            if let Some(error) = failed {
                ctx.toasts.danger(ctx.ctx, error.as_str());
            }
            self.form = None;
            self.servers.reset();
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
                crate::i18n::tr("取消"),
                true,
            ) {
                let mut deleted = true;
                if ctx.network {
                    match ctx.api.delete_mcp_server(&id) {
                        Ok(()) => self.servers.reset(),
                        Err(error) => {
                            ctx.toasts.danger(ctx.ctx, error.as_str());
                            deleted = false;
                        }
                    }
                } else if let Some(items) = self.servers.value().cloned() {
                    let kept: Vec<McpServer> = items.into_iter().filter(|s| s.id != id).collect();
                    self.servers.set(kept);
                }
                if deleted {
                    self.form = None;
                    self.selected = None;
                    ctx.toasts.success(ctx.ctx, crate::i18n::tr("已删除"));
                }
                self.confirm_delete = false;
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
        let mut id = form.id.clone();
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
                    if !saved_id.is_empty() {
                        id = saved_id;
                        form.id = id.clone();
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
            if creating {
                if id.is_empty() {
                    id = format!("mcp-demo-{}", kept.len() + 1);
                    form.id = id.clone();
                }
                kept.push(form.clone());
            } else if let Some(item) = kept.iter_mut().find(|s| s.id == id) {
                *item = form.clone();
            } else {
                kept.push(form.clone());
            }
            self.servers.set(kept);
        }
        self.selected = Some(id);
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
        self.oauth_code.clear();
        self.oauth_state.clear();
    }

    fn seed_demo(&mut self) {
        if self.servers.value().is_some() {
            return;
        }
        self.servers.set(vec![
            McpServer {
                id: "blender".to_owned(),
                name: "Blender".to_owned(),
                description: "Blender 3D via mcp-for-blender addon socket.".to_owned(),
                transport: "stdio".to_owned(),
                command: "uvx".to_owned(),
                args: "mcp-for-blender".to_owned(),
                env: "BLENDER_HOST=127.0.0.1\nBLENDER_PORT=9876".to_owned(),
                enabled: true,
                ambient_mount: true,
                status: "connected".to_owned(),
                discovered_tools: Some(vec![McpTool {
                    name: "get_scene_info".to_owned(),
                    description: "Facts about the scene as text.".to_owned(),
                    enabled: Some(true),
                    input_schema: None,
                }]),
                ..Default::default()
            },
            McpServer {
                id: "remote-docs".to_owned(),
                name: "远程文档".to_owned(),
                description: "HTTP MCP with OAuth.".to_owned(),
                transport: "streamable-http".to_owned(),
                url: "https://example.com/mcp".to_owned(),
                auth: "oauth".to_owned(),
                oauth_client_id: "demo-client".to_owned(),
                oauth_authorize_url: "https://example.com/oauth/authorize".to_owned(),
                oauth_token_url: "https://example.com/oauth/token".to_owned(),
                oauth_scopes: "mcp.read".to_owned(),
                oauth_status: "pending".to_owned(),
                enabled: true,
                ambient_mount: false,
                status: "disconnected".to_owned(),
                ..Default::default()
            },
        ]);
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
