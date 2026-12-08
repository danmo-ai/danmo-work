//! Native desktop shell for danmo-work.
//!
//! Read-only first slice: it consumes the existing `/api/v1` endpoints, keeps
//! the UI responsive with worker threads, and never mutates product state.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use danmo_ui::egui::{self, Align, Context, Layout, Margin, RichText, ScrollArea};
use danmo_ui::markdown::MarkdownView;
use danmo_ui::prelude::*;
use danmo_ui::{Command, CommandRegistry};

use crate::api::{payload_text, Api, EventDto, SessionDto, TurnDto};
use crate::widgets::{Composer, MessageBubble, MessageRole, ToolCard, ToolStatus};

enum Loaded {
    Sessions(Vec<SessionDto>),
    Session { id: String, turns: Vec<TurnDto> },
    Event { id: String, event: EventDto },
    StreamEnded { id: String },
    Sent,
    SendFailed { text: String, error: String },
    Error(String),
}

pub struct NativeApp {
    ctx: Context,
    api: Api,
    tx: Sender<Loaded>,
    rx: Receiver<Loaded>,
    sessions: Vec<SessionDto>,
    selected: Option<String>,
    turns: Vec<TurnDto>,
    events: Vec<EventDto>,
    draft: String,
    loading_sessions: bool,
    loading_session: bool,
    error: Option<String>,
    preset: ThemePreset,
    inspector_open: bool,
    palette: CommandPaletteState,
    commands: CommandRegistry,
    toasts: ToastHost,
    network: bool,
    auto_poll: bool,
    stream_alive: bool,
    last_stream_retry: Instant,
    cancel: Option<Arc<AtomicBool>>,
    last_seq: i64,
    sending: bool,
}

impl NativeApp {
    pub fn new(ctx: &Context) -> Self {
        let mut app = Self::new_headless(ctx);
        app.network = true;
        app.auto_poll = true;
        app.refresh_sessions();
        app
    }

    pub fn new_headless(ctx: &Context) -> Self {
        install(ctx);
        let (tx, rx) = mpsc::channel();
        let mut app = Self {
            ctx: ctx.clone(),
            api: Api::from_env(),
            tx,
            rx,
            sessions: Vec::new(),
            selected: None,
            turns: Vec::new(),
            events: Vec::new(),
            draft: String::new(),
            loading_sessions: false,
            loading_session: false,
            error: None,
            preset: ThemePreset::MacDark,
            inspector_open: true,
            palette: CommandPaletteState::new(),
            commands: CommandRegistry::new(),
            toasts: ToastHost::new(),
            network: false,
            auto_poll: false,
            stream_alive: false,
            last_stream_retry: Instant::now(),
            cancel: None,
            last_seq: 0,
            sending: false,
        };
        app.build_commands();
        app
    }

    /// Seeded state for previews and interaction tests (no network).
    pub fn demo(ctx: &Context) -> Self {
        let mut app = Self::new_headless(ctx);
        app.sessions = vec![
            SessionDto {
                id: "demo-1".to_owned(),
                title: "重构方案讨论".to_owned(),
                model_id: Some("claude-sonnet-4.6".to_owned()),
                agent_id: Some("lead".to_owned()),
                status: "running".to_owned(),
                content: "先梳理剩余工作，再给实现计划".to_owned(),
                updated_at: Some("2026-12-08T12:04:00Z".to_owned()),
                ..Default::default()
            },
            SessionDto {
                id: "demo-2".to_owned(),
                title: "PDF 文本层回归".to_owned(),
                model_id: Some("gpt-5.2".to_owned()),
                status: "completed".to_owned(),
                content: "多栏与竖排语料".to_owned(),
                updated_at: Some("2026-12-07T18:20:00Z".to_owned()),
                ..Default::default()
            },
            SessionDto {
                id: "demo-3".to_owned(),
                title: "Provider 目录".to_owned(),
                model_id: Some("gemini-3-pro".to_owned()),
                status: "idle".to_owned(),
                content: "缓存与离线占位".to_owned(),
                updated_at: Some("2026-12-06T09:10:00Z".to_owned()),
                ..Default::default()
            },
        ];
        app.selected = Some("demo-1".to_owned());
        app.turns = vec![TurnDto {
            id: "turn-1".to_owned(),
            session_id: "demo-1".to_owned(),
            status: "completed".to_owned(),
            agent_id: "lead".to_owned(),
            goal: "梳理剩余工作".to_owned(),
            nested: false,
        }];
        app.events = demo_events();
        app
    }

    fn build_commands(&mut self) {
        self.commands
            .register(Command::new("native.refresh", "刷新会话").category("连接"))
            .register(Command::new("native.inspector", "切换检查器").category("视图"))
            .register(Command::new("native.web", "打开 Web UI").category("视图"))
            .register(Command::new("theme.toggle", "切换深色 / 浅色主题").category("外观"))
            .register(Command::new("theme.mac-dark", "主题：Mac 深色").category("外观"))
            .register(Command::new("theme.mac-light", "主题：Mac 浅色").category("外观"))
            .register(Command::new("theme.nord", "主题：Nord").category("外观"))
            .register(Command::new("theme.tokyo", "主题：Tokyo Night").category("外观"))
            .register(Command::new("theme.minimal", "主题：Minimal 浅色").category("外观"));
    }

    pub fn selected_id(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub fn inspector_open(&self) -> bool {
        self.inspector_open
    }

    pub fn event_count(&self) -> usize {
        self.events.len()
    }

    pub fn draft(&self) -> &str {
        &self.draft
    }

    fn current(&self) -> Option<&SessionDto> {
        let id = self.selected.as_deref()?;
        self.sessions.iter().find(|session| session.id == id)
    }

    fn session_title(session: &SessionDto) -> &str {
        if session.title.trim().is_empty() {
            "未命名会话"
        } else {
            &session.title
        }
    }

    fn set_preset(&mut self, preset: ThemePreset) {
        self.preset = preset;
        apply_theme(&self.ctx, &Theme::preset(preset));
    }

    fn refresh_sessions(&mut self) {
        if self.loading_sessions || !self.network {
            return;
        }
        self.loading_sessions = true;
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api.sessions() {
                Ok(sessions) => Loaded::Sessions(sessions),
                Err(error) => Loaded::Error(error),
            };
            let _ = tx.send(message);
            ctx.request_repaint();
        });
    }

    fn select_session(&mut self, id: String) {
        if self.selected.as_deref() == Some(id.as_str()) {
            return;
        }
        self.selected = Some(id.clone());
        self.turns.clear();
        self.events.clear();
        self.error = None;
        self.last_seq = 0;
        self.stop_stream();
        if !self.network {
            return;
        }
        self.loading_session = true;
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api.turns(&id) {
                Ok(turns) => Loaded::Session { id, turns },
                Err(error) => Loaded::Error(error),
            };
            let _ = tx.send(message);
            ctx.request_repaint();
        });
        self.start_stream();
    }

    fn stop_stream(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.stream_alive = false;
    }

    fn start_stream(&mut self) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        if !self.network {
            return;
        }
        self.stop_stream();
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(cancel.clone());
        self.stream_alive = true;
        self.last_stream_retry = Instant::now();
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        let since = self.last_seq;
        std::thread::spawn(move || {
            let result = api.stream_events(&id, since, &cancel, |event| {
                let _ = tx.send(Loaded::Event {
                    id: id.clone(),
                    event,
                });
                ctx.request_repaint();
            });
            let _ = result;
            let _ = tx.send(Loaded::StreamEnded { id });
            ctx.request_repaint();
        });
    }

    fn send(&mut self) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        let text = self.draft.trim().to_owned();
        if text.is_empty() || self.sending {
            return;
        }
        self.draft.clear();
        if !self.network {
            self.events.push(EventDto {
                seq: self.last_seq + 1,
                kind: "user.message".to_owned(),
                session_id: id,
                payload: serde_json::json!({ "content": text }),
                created_at: None,
                ..Default::default()
            });
            self.last_seq += 1;
            self.toasts.success(&self.ctx, "已发送（演示数据）");
            return;
        }
        self.sending = true;
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api.send_message(&id, &text) {
                Ok(()) => Loaded::Sent,
                Err(error) => Loaded::SendFailed { text, error },
            };
            let _ = tx.send(message);
            ctx.request_repaint();
        });
    }

    fn drain(&mut self) {
        while let Ok(message) = self.rx.try_recv() {
            match message {
                Loaded::Sessions(sessions) => {
                    self.loading_sessions = false;
                    let selected_exists = self
                        .selected
                        .as_deref()
                        .is_some_and(|id| sessions.iter().any(|session| session.id == id));
                    self.sessions = sessions;
                    if !selected_exists {
                        self.selected = None;
                        if let Some(first) = self.sessions.first() {
                            self.select_session(first.id.clone());
                        } else {
                            self.turns.clear();
                            self.events.clear();
                        }
                    }
                }
                Loaded::Session { id, turns } => {
                    if self.selected.as_deref() == Some(id.as_str()) {
                        self.turns = turns;
                        self.loading_session = false;
                    }
                }
                Loaded::Event { id, event } => {
                    if self.selected.as_deref() == Some(id.as_str()) && event.seq > self.last_seq {
                        self.last_seq = event.seq;
                        self.events.push(event);
                        if self.events.len() > 2000 {
                            let drop = self.events.len() - 2000;
                            self.events.drain(0..drop);
                        }
                    }
                }
                Loaded::StreamEnded { id } => {
                    if self.selected.as_deref() == Some(id.as_str()) {
                        self.stream_alive = false;
                        self.last_stream_retry = Instant::now();
                    }
                }
                Loaded::Sent => {
                    self.sending = false;
                    self.toasts.success(&self.ctx, "已发送，等待实时事件");
                }
                Loaded::SendFailed { text, error } => {
                    self.sending = false;
                    if self.draft.is_empty() {
                        self.draft = text;
                    }
                    self.error = Some(error.clone());
                    self.toasts.danger(&self.ctx, error);
                }
                Loaded::Error(error) => {
                    self.loading_sessions = false;
                    self.loading_session = false;
                    self.error = Some(error.clone());
                    self.toasts.danger(&self.ctx, error);
                }
            }
        }
    }

    fn handle_command(&mut self, id: &str) {
        match id {
            "native.refresh" => self.refresh_sessions(),
            "native.inspector" => self.inspector_open = !self.inspector_open,
            "native.web" => {
                self.ctx
                    .open_url(egui::OpenUrl::new_tab("http://127.0.0.1:5801/app/"));
            }
            "theme.toggle" => {
                let preset = self.preset.toggled();
                self.set_preset(preset);
            }
            "theme.mac-dark" => self.set_preset(ThemePreset::MacDark),
            "theme.mac-light" => self.set_preset(ThemePreset::MacLight),
            "theme.nord" => self.set_preset(ThemePreset::NordDark),
            "theme.tokyo" => self.set_preset(ThemePreset::TokyoNight),
            "theme.minimal" => self.set_preset(ThemePreset::MinimalLight),
            _ => {}
        }
    }

    pub fn show_ui(&mut self, root: &mut egui::Ui) {
        let ctx = root.ctx().clone();
        self.drain();
        if self.auto_poll
            && self.selected.is_some()
            && !self.stream_alive
            && self.last_stream_retry.elapsed() > Duration::from_secs(2)
        {
            self.start_stream();
        }
        if self.auto_poll {
            ctx.request_repaint_after(Duration::from_secs(1));
        }

        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::K)) {
            self.palette.toggle();
        }
        let registry = self.commands.clone();
        if let Some(id) = CommandPalette::new(&mut self.palette).show(&ctx, &registry) {
            self.handle_command(id.as_str());
        }

        let theme = Theme::preset(self.preset);
        let palette = theme.palette;

        egui::Panel::top("native-top")
            .exact_size(52.0)
            .frame(egui::Frame::new().fill(palette.bg_base))
            .show(root, |ui| {
                let mut refresh = false;
                let mut toggle_inspector = false;
                let mut open_palette = false;
                let mut next_preset = None;
                let preset = self.preset;
                let inspector_open = self.inspector_open;
                let title = self
                    .current()
                    .map(Self::session_title)
                    .unwrap_or("Native 预览");
                AppBar::new("Danmo Work")
                    .subtitle(title)
                    .border(false)
                    .leading(|ui| {
                        if IconButton::new(Icon::Refresh, "刷新会话")
                            .show(ui)
                            .clicked()
                        {
                            refresh = true;
                        }
                    })
                    .actions(|ui| {
                        let mut selected = preset;
                        let options: Vec<(ThemePreset, &str)> = ThemePreset::ALL
                            .iter()
                            .map(|preset| (*preset, preset.label()))
                            .collect();
                        if Select::new("native-theme", &mut selected, &options)
                            .width(140.0)
                            .show(ui)
                            .changed()
                        {
                            next_preset = Some(selected);
                        }
                        let inspector_label = if inspector_open {
                            "隐藏检查器"
                        } else {
                            "打开检查器"
                        };
                        if IconButton::new(Icon::PanelRight, inspector_label)
                            .selected(inspector_open)
                            .show(ui)
                            .clicked()
                        {
                            toggle_inspector = true;
                        }
                        if Button::new("搜索")
                            .icon(Icon::Search)
                            .shortcut(Keybinding::key(egui::Key::K).command())
                            .show(ui)
                            .clicked()
                        {
                            open_palette = true;
                        }
                        let (label, tone) = if !self.network {
                            ("演示数据", Tone::Neutral)
                        } else if self.stream_alive {
                            ("SSE 已连接", Tone::Success)
                        } else {
                            ("未连接", Tone::Warning)
                        };
                        Badge::new(label).tone(tone).bordered(false).show(ui);
                    })
                    .show(ui);

                if refresh {
                    self.refresh_sessions();
                }
                if toggle_inspector {
                    self.inspector_open = !self.inspector_open;
                }
                if open_palette {
                    self.palette.open();
                }
                if let Some(preset) = next_preset {
                    self.set_preset(preset);
                }
            });

        egui::Panel::left("native-sessions")
            .exact_size(260.0)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(palette.bg_base)
                    .inner_margin(Margin::symmetric(10, 12)),
            )
            .show(root, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("会话")
                            .size(12.0)
                            .color(palette.label_tertiary),
                    );
                    Badge::new(self.sessions.len().to_string())
                        .bordered(false)
                        .show(ui);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let (label, tone) = if !self.network {
                            ("演示", Tone::Neutral)
                        } else if self.stream_alive {
                            ("实时", Tone::Success)
                        } else {
                            ("离线", Tone::Warning)
                        };
                        Badge::new(label).tone(tone).bordered(false).show(ui);
                    });
                });
                ui.add_space(8.0);

                ScrollArea::vertical()
                    .id_salt("native-session-list")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if self.loading_sessions && self.sessions.is_empty() {
                            for _ in 0..5 {
                                Skeleton::text().show(ui);
                                ui.add_space(8.0);
                            }
                        } else if self.sessions.is_empty() {
                            Notice::warning("还没有会话")
                                .body("启动后端后点击刷新，或先在 Web UI 创建会话。")
                                .show(ui);
                            if Button::primary("刷新").show(ui).clicked() {
                                self.refresh_sessions();
                            }
                        } else {
                            let mut clicked_session = None;
                            for session in &self.sessions {
                                let selected =
                                    self.selected.as_deref() == Some(session.id.as_str());
                                let time = short_time(session.updated_at.as_deref());
                                if ListRow::new(Self::session_title(session))
                                    .trailing(time.as_str())
                                    .selected(selected)
                                    .show(ui)
                                    .clicked()
                                {
                                    clicked_session = Some(session.id.clone());
                                }
                                let preview = session.content.lines().next().unwrap_or("").trim();
                                let meta = if preview.is_empty() {
                                    session.model_id.clone().unwrap_or_default()
                                } else {
                                    truncate(preview, 34)
                                };
                                if !meta.is_empty() {
                                    ui.label(
                                        RichText::new(meta)
                                            .size(11.0)
                                            .color(palette.label_quaternary),
                                    );
                                }
                                ui.add_space(6.0);
                            }
                            if let Some(id) = clicked_session {
                                self.select_session(id);
                            }
                        }
                    });
            });

        if self.inspector_open {
            egui::Panel::right("native-inspector")
                .exact_size(300.0)
                .resizable(false)
                .frame(
                    egui::Frame::new()
                        .fill(palette.bg_base)
                        .inner_margin(Margin::symmetric(14, 12)),
                )
                .show(root, |ui| {
                    let session = self.current().cloned();
                    Inspector::new("会话检查器")
                        .subtitle(
                            session
                                .as_ref()
                                .map(Self::session_title)
                                .unwrap_or("未选择"),
                        )
                        .show(ui, |ui| {
                            inspector_section(ui, "meta", "元数据", |ui| {
                                if let Some(session) = &session {
                                    inspector_kv(
                                        ui,
                                        "模型",
                                        session.model_id.as_deref().unwrap_or("—"),
                                    );
                                    inspector_kv(
                                        ui,
                                        "Agent",
                                        session.agent_id.as_deref().unwrap_or("—"),
                                    );
                                    inspector_kv(ui, "状态", status_label(&session.status));
                                    inspector_kv(
                                        ui,
                                        "项目",
                                        session.project_id.as_deref().unwrap_or("—"),
                                    );
                                } else {
                                    inspector_empty(ui, "选择一个会话查看详情。");
                                }
                            });
                            inspector_section(ui, "conn", "连接", |ui| {
                                inspector_kv(ui, "后端", self.api.base());
                                inspector_kv(ui, "Turns", &self.turns.len().to_string());
                                inspector_kv(ui, "Events", &self.events.len().to_string());
                                ui.add_space(6.0);
                                inspector_callout(
                                    ui,
                                    Tone::Accent,
                                    "Native 切片",
                                    "列表与事件走 /sessions、/turns、/events；发送复用现有 /turns，引擎未改动。",
                                );
                            });
                        });
                });
        }

        let mut submitted = false;
        egui::Panel::bottom("native-composer")
            .frame(egui::Frame::new().fill(palette.bg_page))
            .show(root, |ui| {
                ui.add_space(8.0);
                ui.horizontal_top(|ui| {
                    ui.add_space(18.0);
                    ui.vertical(|ui| {
                        ui.set_max_width((ui.available_width() - 18.0).min(860.0));
                        let hint = if self.sending {
                            "发送中…"
                        } else if self.selected.is_some() {
                            "通过现有 /turns 接口发送；引擎未改动"
                        } else {
                            "先选择一个会话"
                        };
                        let result = Composer::new("native-composer-input", &mut self.draft)
                            .placeholder("给 Danmo 发消息，⌘Enter 发送")
                            .hint(hint)
                            .enabled(!self.sending && self.selected.is_some())
                            .show(ui);
                        submitted = result.submitted;
                    });
                    ui.add_space(18.0);
                });
                ui.add_space(10.0);
            });
        if submitted {
            self.send();
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(palette.bg_page))
            .show(root, |ui| {
                ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        ui.add_space(18.0);
                        ui.horizontal_top(|ui| {
                            ui.add_space(22.0);
                            ui.vertical(|ui| {
                                ui.set_max_width((ui.available_width() - 22.0).min(860.0));
                                self.session_header(ui, &theme);
                                if let Some(error) = &self.error {
                                    Notice::danger("后端请求失败").body(error).show(ui);
                                    ui.add_space(10.0);
                                }
                                self.timeline(ui, &theme);
                                ui.add_space(32.0);
                            });
                        });
                    });
            });

        self.toasts.show(&ctx);
    }

    fn session_header(&self, ui: &mut egui::Ui, theme: &Theme) {
        let Some(session) = self.current() else {
            return;
        };
        ui.label(
            RichText::new(Self::session_title(session))
                .size(22.0)
                .strong()
                .color(theme.palette.label_primary),
        );
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            Badge::new(status_label(&session.status))
                .tone(status_tone(&session.status))
                .show(ui);
            if let Some(model) = &session.model_id {
                Badge::new(model.as_str()).show(ui);
            }
            if let Some(agent) = &session.agent_id {
                Badge::new(agent.as_str()).show(ui);
            }
            ui.label(
                RichText::new(session.id.as_str())
                    .size(11.0)
                    .color(theme.palette.label_quaternary),
            );
        });
        ui.add_space(14.0);
    }

    fn timeline(&self, ui: &mut egui::Ui, theme: &Theme) {
        if self.loading_session && self.events.is_empty() {
            for _ in 0..4 {
                Skeleton::new(ui.available_width() * 0.7, 14.0).show(ui);
                ui.add_space(8.0);
            }
            return;
        }
        if self.events.is_empty() {
            if !self.turns.is_empty() {
                ui.label(
                    RichText::new("该会话没有缓冲事件，以下为 Turn 记录：")
                        .size(12.0)
                        .color(theme.palette.label_tertiary),
                );
                ui.add_space(8.0);
                for turn in &self.turns {
                    Card::new()
                        .title(turn.goal.as_str())
                        .subtitle(turn.id.as_str())
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                Badge::new(turn.status.as_str())
                                    .tone(status_tone(&turn.status))
                                    .show(ui);
                                if !turn.agent_id.is_empty() {
                                    Badge::new(turn.agent_id.as_str()).show(ui);
                                }
                            });
                        });
                    ui.add_space(10.0);
                }
            } else {
                EmptyState::new(Icon::Sparkles, "没有可显示的内容")
                    .description("选择左侧会话，或刷新以读取后端数据。")
                    .show(ui);
            }
            return;
        }

        for event in &self.events {
            self.render_event(ui, theme, event);
        }
    }

    fn render_event(&self, ui: &mut egui::Ui, theme: &Theme, event: &EventDto) {
        let kind = event.kind.as_str();
        let text = payload_text(&event.payload).unwrap_or_default();
        match kind {
            "user.message" => {
                let content = if text.is_empty() {
                    "（空消息）"
                } else {
                    text.as_str()
                };
                MessageBubble::new(MessageRole::User)
                    .author("你")
                    .time(short_time(event.created_at.as_deref()).as_str())
                    .text(ui, content);
                ui.add_space(14.0);
            }
            "agent.message" => {
                if text.trim().is_empty() {
                    return;
                }
                MessageBubble::new(MessageRole::Agent)
                    .author("Danmo")
                    .time(short_time(event.created_at.as_deref()).as_str())
                    .show(ui, |ui| {
                        let mut markdown = MarkdownView::new(text.clone()).selectable(true);
                        markdown.show(ui);
                    });
                ui.add_space(14.0);
            }
            kind if kind.starts_with("tool.") => {
                let name = tool_name(event);
                let status = tool_status(event);
                let summary = tool_summary(event);
                let id = format!("native-tool-{}", event.seq);
                let detail = if text.is_empty() {
                    serde_json::to_string_pretty(&event.payload).unwrap_or_default()
                } else {
                    text.clone()
                };
                ToolCard::new(&id, name.as_str())
                    .status(status)
                    .summary(summary.as_str())
                    .preview(truncate(&detail, 80).as_str())
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(detail.as_str())
                                .size(12.0)
                                .color(theme.palette.label_secondary),
                        );
                    });
                ui.add_space(10.0);
            }
            "error" => {
                Notice::danger(kind)
                    .body(if text.is_empty() {
                        "发生错误"
                    } else {
                        text.as_str()
                    })
                    .show(ui);
                ui.add_space(10.0);
            }
            "permission.ask" | "ask_user.pending" => {
                Notice::warning(kind)
                    .body(if text.is_empty() {
                        "等待审批"
                    } else {
                        text.as_str()
                    })
                    .show(ui);
                ui.add_space(10.0);
            }
            "agent.thinking" | "context.compacted" | "report" | "capability.activated" => {
                MessageBubble::new(MessageRole::System).show(ui, |ui| {
                    ui.label(
                        RichText::new(format!("{kind} · {text}"))
                            .size(12.0)
                            .color(theme.palette.label_tertiary),
                    );
                });
                ui.add_space(8.0);
            }
            _ => {
                if !text.trim().is_empty() {
                    MessageBubble::new(MessageRole::System).show(ui, |ui| {
                        ui.label(
                            RichText::new(text.as_str())
                                .size(12.0)
                                .color(theme.palette.label_secondary),
                        );
                    });
                    ui.add_space(8.0);
                }
            }
        }
    }
}

impl eframe::App for NativeApp {
    fn ui(&mut self, root: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.show_ui(root);
    }
}

fn demo_events() -> Vec<EventDto> {
    vec![
        EventDto {
            seq: 1,
            kind: "user.message".to_owned(),
            payload: serde_json::json!({ "content": "先梳理 danmo-ui 的剩余工作，再给出下一步实现计划。" }),
            created_at: Some("2026-12-08T12:04:00Z".to_owned()),
            ..Default::default()
        },
        EventDto {
            seq: 2,
            kind: "agent.message".to_owned(),
            payload: serde_json::json!({
                "text": "## 当前进度\n\n- 组件层与文档 Surface 已完成\n- 性能：Table / Tree / List 虚拟化\n\n下一步是主工作流壳。"
            }),
            created_at: Some("2026-12-08T12:04:10Z".to_owned()),
            ..Default::default()
        },
        EventDto {
            seq: 3,
            kind: "tool.call".to_owned(),
            payload: serde_json::json!({
                "tool": "read_file",
                "summary": "README.md",
                "text": "正在读取 README.md"
            }),
            created_at: Some("2026-12-08T12:04:20Z".to_owned()),
            ..Default::default()
        },
        EventDto {
            seq: 4,
            kind: "tool.result".to_owned(),
            payload: serde_json::json!({
                "tool": "read_file",
                "summary": "README.md",
                "text": "已读取 240 行"
            }),
            created_at: Some("2026-12-08T12:04:24Z".to_owned()),
            ..Default::default()
        },
        EventDto {
            seq: 5,
            kind: "agent.message".to_owned(),
            payload: serde_json::json!({
                "text": "需要我现在开始第一步吗？"
            }),
            created_at: Some("2026-12-08T12:04:30Z".to_owned()),
            ..Default::default()
        },
    ]
}

fn tool_name(event: &EventDto) -> String {
    for key in ["tool", "name"] {
        if let Some(name) = event.payload.get(key).and_then(serde_json::Value::as_str) {
            if !name.is_empty() {
                return name.to_owned();
            }
        }
    }
    event.kind.clone()
}

fn tool_summary(event: &EventDto) -> String {
    for key in ["summary", "args", "input", "path"] {
        if let Some(value) = event.payload.get(key) {
            if let Some(text) = value.as_str() {
                if !text.is_empty() {
                    return text.to_owned();
                }
            }
        }
    }
    String::new()
}

fn tool_status(event: &EventDto) -> ToolStatus {
    let kind = event.kind.to_ascii_lowercase();
    if let Some(status) = event
        .payload
        .get("status")
        .and_then(serde_json::Value::as_str)
    {
        match status.to_ascii_lowercase().as_str() {
            "error" | "failed" => return ToolStatus::Error,
            "running" => return ToolStatus::Running,
            "completed" | "done" => return ToolStatus::Completed,
            "cancelled" => return ToolStatus::Cancelled,
            _ => {}
        }
    }
    if kind.contains("error") || kind.contains("fail") {
        ToolStatus::Error
    } else if kind.contains("result") || kind.contains("complete") {
        ToolStatus::Completed
    } else if kind.contains("call") || kind.contains("start") {
        ToolStatus::Running
    } else {
        ToolStatus::Pending
    }
}

fn status_tone(status: &str) -> Tone {
    match status.to_ascii_lowercase().as_str() {
        "running" => Tone::Accent,
        "completed" | "done" => Tone::Success,
        "failed" | "error" => Tone::Danger,
        "cancelled" | "canceled" => Tone::Warning,
        _ => Tone::Neutral,
    }
}

fn status_label(status: &str) -> &str {
    match status {
        "" => "未知",
        "running" => "运行中",
        "completed" => "已完成",
        "failed" => "失败",
        "cancelled" => "已取消",
        "idle" => "空闲",
        other => other,
    }
}

fn short_time(timestamp: Option<&str>) -> String {
    let Some(timestamp) = timestamp else {
        return String::new();
    };
    if timestamp.len() >= 16 {
        if let Some(time) = timestamp.get(11..16) {
            return time.to_owned();
        }
    }
    timestamp.chars().take(10).collect()
}

fn truncate(text: &str, max: usize) -> String {
    let mut result: String = text.chars().take(max).collect();
    if text.chars().count() > max {
        result.push('…');
    }
    result
}
