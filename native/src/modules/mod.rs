//! Product modules mirrored from the Web UI (Workers, Knowledge, Skills,
//! Plugins, MCP, Automations, Usage).
//!
//! Each module keeps its own state and loads through `Remote`, so the shell
//! only wires navigation. API DTOs stay local to the modules.

pub mod agents;
pub mod automations;
pub mod dto;
pub mod knowledge;
pub mod mcp;
pub mod plugins;
pub mod skills;
pub mod usage;

use crate::t;
use std::sync::mpsc::{channel, Receiver, TryRecvError};

use danmo_ui::egui::{self, Context, RichText, ScrollArea};
use danmo_ui::prelude::*;

use crate::api::Api;

/// Top-level app modules, matching `frontend/src/router/index.ts`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Module {
    Sessions,
    Workers,
    Knowledge,
    Skills,
    Plugins,
    Mcp,
    Automations,
    Usage,
    Settings,
}

impl Module {
    pub const ALL: [Module; 9] = [
        Module::Sessions,
        Module::Workers,
        Module::Knowledge,
        Module::Skills,
        Module::Plugins,
        Module::Mcp,
        Module::Automations,
        Module::Usage,
        Module::Settings,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Module::Sessions => crate::i18n::tr("会话"),
            Module::Workers => crate::i18n::tr("Workers"),
            Module::Knowledge => crate::i18n::tr("知识库"),
            Module::Skills => crate::i18n::tr("技能"),
            Module::Plugins => crate::i18n::tr("插件"),
            Module::Mcp => crate::i18n::tr("MCP"),
            Module::Automations => crate::i18n::tr("自动化"),
            Module::Usage => crate::i18n::tr("用量"),
            Module::Settings => crate::i18n::tr("设置"),
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            Module::Sessions => Icon::List,
            Module::Workers => Icon::Sparkles,
            Module::Knowledge => Icon::FileText,
            Module::Skills => Icon::Grid,
            Module::Plugins => Icon::Folder,
            Module::Mcp => Icon::Terminal,
            Module::Automations => Icon::Play,
            Module::Usage => Icon::Code,
            Module::Settings => Icon::Sliders,
        }
    }
}

/// Everything a module page needs from the shell.
pub struct ModuleCtx<'a> {
    pub api: &'a Api,
    pub ctx: &'a Context,
    pub theme: &'a Theme,
    pub network: bool,
}

impl ModuleCtx<'_> {
    pub fn load<T: Send + 'static>(
        &self,
        remote: &mut Remote<T>,
        load: impl FnOnce(&Api) -> Result<T, String> + Send + 'static,
    ) {
        if !self.network {
            return;
        }
        let api = self.api.clone();
        remote.ensure(self.ctx, move || load(&api));
    }

    pub fn post(&self, path: String) -> Result<(), String> {
        self.api.post_action(&path)
    }
}

/// A value loaded on a worker thread.
pub struct Remote<T> {
    value: Option<T>,
    error: Option<String>,
    loading: bool,
    rx: Option<Receiver<Result<T, String>>>,
    started: bool,
}

impl<T> Default for Remote<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Remote<T> {
    pub fn new() -> Self {
        Self {
            value: None,
            error: None,
            loading: false,
            rx: None,
            started: false,
        }
    }

    pub fn reset(&mut self) {
        *self = Self::new();
    }

    pub fn set(&mut self, value: T) {
        self.value = Some(value);
        self.error = None;
        self.loading = false;
        self.rx = None;
        self.started = true;
    }

    fn poll(&mut self) {
        let Some(rx) = &self.rx else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok(value)) => {
                self.value = Some(value);
                self.error = None;
                self.loading = false;
                self.rx = None;
            }
            Ok(Err(error)) => {
                self.error = Some(error);
                self.loading = false;
                self.rx = None;
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.loading = false;
                self.rx = None;
            }
        }
    }

    pub fn value(&mut self) -> Option<&T> {
        self.poll();
        self.value.as_ref()
    }

    pub fn loading(&mut self) -> bool {
        self.poll();
        self.loading
    }

    pub fn error(&mut self) -> Option<&String> {
        self.poll();
        self.error.as_ref()
    }
}

impl<T: Send + 'static> Remote<T> {
    pub fn ensure(
        &mut self,
        ctx: &Context,
        load: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) {
        if self.started {
            return;
        }
        self.started = true;
        self.loading = true;
        let (tx, rx) = channel();
        self.rx = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(load());
            ctx.request_repaint();
        });
    }
}

/// Per-module UI state owned by the shell.
#[derive(Default)]
pub struct Modules {
    pub agents: agents::AgentsModule,
    pub knowledge: knowledge::KnowledgeModule,
    pub skills: skills::SkillsModule,
    pub plugins: plugins::PluginsModule,
    pub mcp: mcp::McpModule,
    pub automations: automations::AutomationsModule,
    pub usage: usage::UsageModule,
}

/// Page header with title, subtitle and a refresh action.
pub fn page_header(
    ui: &mut egui::Ui,
    theme: &Theme,
    title: &'static str,
    subtitle: &'static str,
) -> bool {
    let title = crate::i18n::tr(title);
    let subtitle = crate::i18n::tr(subtitle);
    let mut refresh = false;
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(
                RichText::new(title)
                    .size(22.0)
                    .strong()
                    .color(theme.palette.label_primary),
            );
            ui.label(
                RichText::new(subtitle)
                    .size(12.0)
                    .color(theme.palette.label_tertiary),
            );
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if IconButton::new(Icon::Refresh, "刷新列表")
                .size(ControlSize::Small)
                .show(ui)
                .clicked()
            {
                refresh = true;
            }
        });
    });
    ui.add_space(12.0);
    refresh
}

pub fn loading_block(ui: &mut egui::Ui) {
    for _ in 0..5 {
        Skeleton::text().show(ui);
        ui.add_space(8.0);
    }
}

pub fn error_block(ui: &mut egui::Ui, error: &str) {
    Notice::danger(t!("加载失败")).body(error).show(ui);
}

pub fn empty_block(ui: &mut egui::Ui, icon: Icon, title: &'static str, body: &'static str) {
    EmptyState::new(icon, crate::i18n::tr(title))
        .description(crate::i18n::tr(body))
        .show(ui);
}

pub fn stat_tile(ui: &mut egui::Ui, theme: &Theme, label: &str, value: &str, hint: &str) {
    egui::Frame::new()
        .fill(theme.palette.surface_inset)
        .corner_radius(egui::CornerRadius::same(theme.radius.card))
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_min_width(150.0);
            ui.label(
                RichText::new(label)
                    .size(11.0)
                    .color(theme.palette.label_tertiary),
            );
            ui.label(
                RichText::new(value)
                    .size(20.0)
                    .strong()
                    .color(theme.palette.label_primary),
            );
            if !hint.is_empty() {
                ui.label(
                    RichText::new(hint)
                        .size(11.0)
                        .color(theme.palette.label_quaternary),
                );
            }
        });
}

/// Counters with thousands separators.
pub fn format_count(value: i64) -> String {
    let digits = value.abs().to_string();
    let mut out = String::new();
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    if value < 0 {
        format!("-{out}")
    } else {
        out
    }
}

/// `1.2M` / `345K` short form for compact rows.
pub fn format_compact(value: i64) -> String {
    let value_f = value as f64;
    if value_f >= 1_000_000_000.0 {
        format!("{:.2}B", value_f / 1_000_000_000.0)
    } else if value_f >= 1_000_000.0 {
        format!("{:.1}M", value_f / 1_000_000.0)
    } else if value_f >= 1_000.0 {
        format!("{:.1}K", value_f / 1_000.0)
    } else {
        format_count(value)
    }
}

pub fn source_tone(source: &str) -> Tone {
    match source {
        "market" => Tone::Accent,
        "user" => Tone::Success,
        _ => Tone::Neutral,
    }
}

/// Brand badge (abbr + color) ported from the Web `provider-icon.ts`.
pub fn provider_badge(theme: &Theme, id: &str, name: &str) -> (String, egui::Color32) {
    const KNOWN: &[(&str, &str, usize)] = &[
        ("openai", "OA", 1),
        ("anthropic", "AN", 3),
        ("deepseek", "DS", 0),
        ("google", "G", 2),
        ("zhipu", "GLM", 6),
        ("qwen", "QW", 4),
        ("moonshot", "K", 5),
        ("minimax", "MM", 4),
        ("ollama", "OL", 5),
        ("siliconflow", "SF", 0),
        ("openrouter", "OR", 2),
        ("together", "TG", 1),
        ("fireworks", "FW", 4),
        ("groq", "GQ", 3),
        ("deepinfra", "DI", 6),
        ("xai", "X", 0),
    ];
    let palette = [
        theme.palette.accent,
        theme.palette.success,
        egui::Color32::from_rgb(0x3b, 0x82, 0xf6),
        theme.palette.warning,
        egui::Color32::from_rgb(0xf5, 0x9e, 0x0b),
        egui::Color32::from_rgb(0x0e, 0xa5, 0xe9),
        theme.palette.danger,
    ];
    fn normalize(raw: &str) -> String {
        let lower = raw.trim().to_lowercase();
        let lower = lower.strip_prefix("llm-").unwrap_or(&lower);
        lower
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '_')
            .collect()
    }
    fn hash_hue(s: &str) -> u32 {
        let mut h: u32 = 0;
        for c in s.chars() {
            h = h.wrapping_mul(31).wrapping_add(c as u32);
        }
        h
    }
    fn initials(raw: &str) -> String {
        let s = raw.trim();
        if s.is_empty() {
            return "?".to_owned();
        }
        let cleaned = s.trim_start_matches("llm-");
        let parts: Vec<&str> = cleaned
            .split(|c: char| c.is_whitespace() || c == '-' || c == '_' || c == '/')
            .filter(|p| !p.is_empty())
            .collect();
        if parts.len() >= 2 {
            let a = parts[0].chars().next().unwrap_or('?');
            let b = parts[1].chars().next().unwrap_or('?');
            return format!("{a}{b}").to_uppercase();
        }
        let alnum: String = cleaned
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || ('\u{4e00}'..='\u{9fff}').contains(c))
            .collect();
        if alnum.is_empty() {
            return "?".to_owned();
        }
        if alnum
            .chars()
            .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
        {
            return alnum.chars().take(1).collect();
        }
        alnum.chars().take(3).collect::<String>().to_uppercase()
    }
    fn resolve_known(key: &str) -> Option<(&'static str, usize)> {
        for (id, abbr, idx) in KNOWN {
            if key == *id {
                return Some((abbr, *idx));
            }
        }
        for (id, abbr, idx) in KNOWN {
            if key.contains(id) || id.contains(key) {
                return Some((abbr, *idx));
            }
        }
        None
    }
    let key = normalize(if id.is_empty() { name } else { id });
    if let Some((abbr, idx)) = resolve_known(&key).or_else(|| resolve_known(&normalize(name))) {
        return (abbr.to_owned(), palette[idx % palette.len()]);
    }
    let seed = normalize(if id.is_empty() { name } else { id });
    let idx = (hash_hue(&seed) as usize) % palette.len();
    (
        initials(if name.is_empty() { id } else { name }),
        palette[idx],
    )
}

/// Colored provider badge square with white abbreviation text.
pub fn provider_avatar(ui: &mut egui::Ui, theme: &Theme, id: &str, name: &str) {
    let (abbr, color) = provider_badge(theme, id, name);
    egui::Frame::new()
        .fill(color)
        .corner_radius(egui::CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(6, 5))
        .show(ui, |ui| {
            ui.label(
                RichText::new(abbr)
                    .size(11.0)
                    .strong()
                    .color(egui::Color32::WHITE),
            );
        });
}

/// Rounded square avatar with the first character, as the Web module lists.
pub fn avatar(ui: &mut egui::Ui, theme: &Theme, label: &str) {
    let initial: String = label.chars().next().unwrap_or('?').to_uppercase().collect();
    egui::Frame::new()
        .fill(theme.palette.fill_muted)
        .corner_radius(egui::CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(7, 5))
        .show(ui, |ui| {
            ui.label(
                RichText::new(initial)
                    .size(12.0)
                    .color(theme.palette.label_secondary),
            );
        });
}

/// Master-detail scaffold: fixed left list column + flexible right pane.
pub fn split_page(
    ui: &mut egui::Ui,
    _id: &'static str,
    left: impl FnOnce(&mut egui::Ui),
    right: impl FnOnce(&mut egui::Ui),
) {
    let theme = theme(ui.ctx());
    let height = ui.available_height();
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(
            egui::Vec2::new(280.0, height),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                egui::Frame::new()
                    .fill(theme.palette.bg_base)
                    .stroke(egui::Stroke::new(1.0, theme.palette.border_subtle))
                    .inner_margin(egui::Margin::symmetric(10, 10))
                    .show(ui, |ui| {
                        ui.set_min_height(height - 20.0);
                        left(ui);
                    });
            },
        );
        ui.add_space(8.0);
        ui.vertical(|ui| {
            right(ui);
        });
    });
}

/// A labelled form field caption.
pub fn field_label(ui: &mut egui::Ui, theme: &Theme, label: &str) {
    ui.label(
        RichText::new(label)
            .size(12.0)
            .color(theme.palette.label_secondary),
    );
    ui.add_space(4.0);
}

/// Bottom action bar: hint left, actions right.
pub fn bottom_bar(
    ui: &mut egui::Ui,
    theme: &Theme,
    hint: &str,
    actions: impl FnOnce(&mut egui::Ui),
) {
    ui.add_space(8.0);
    ui.separator();
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(hint)
                .size(11.0)
                .color(theme.palette.label_quaternary),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), actions);
    });
}

/// Truncate to `max` chars with an ellipsis.
pub fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_owned()
    } else {
        let mut out: String = text.chars().take(max).collect();
        out.push('…');
        out
    }
}

/// Shared market pane: catalog listings for one kind with install actions.
pub fn market_pane(
    ui: &mut egui::Ui,
    ctx: &ModuleCtx,
    remote: &mut Remote<crate::api::MarketCatalogDto>,
    kind: &str,
) {
    ctx.load(remote, |api| api.market_catalog());
    let theme = ctx.theme;
    let catalog = remote.value().cloned().unwrap_or_default();
    if let Some(error) = remote.error().cloned() {
        error_block(ui, &error);
        return;
    }
    let items: Vec<crate::api::MarketListingDto> = catalog
        .items
        .into_iter()
        .filter(|item| item.kind == kind)
        .collect();
    if items.is_empty() {
        ui.add_space(40.0);
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new(crate::i18n::tr("市场暂无该类型条目"))
                    .size(13.0)
                    .color(theme.palette.label_tertiary),
            );
        });
        return;
    }
    let mut install: Option<(String, String, String)> = None;
    ScrollArea::vertical()
        .id_salt(("native-market", kind))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for item in &items {
                egui::Frame::new()
                    .fill(theme.palette.surface_inset)
                    .corner_radius(egui::CornerRadius::same(8))
                    .inner_margin(egui::Margin::symmetric(10, 8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            avatar(ui, theme, &item.name);
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new(item.name.as_str())
                                        .size(12.0)
                                        .color(theme.palette.label_primary),
                                );
                                ui.label(
                                    RichText::new(truncate(&item.description, 40))
                                        .size(10.0)
                                        .color(theme.palette.label_quaternary),
                                );
                            });
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if item.installed {
                                        Badge::new(crate::i18n::tr("已安装"))
                                            .tone(Tone::Success)
                                            .bordered(false)
                                            .show(ui);
                                    } else if Button::new(crate::i18n::tr("安装"))
                                        .size(ControlSize::Small)
                                        .show(ui)
                                        .clicked()
                                    {
                                        install = Some((
                                            item.source_id.clone(),
                                            item.kind.clone(),
                                            item.id.clone(),
                                        ));
                                    }
                                },
                            );
                        });
                    });
                ui.add_space(4.0);
            }
        });
    if let Some((source, kind, id)) = install {
        if ctx.network {
            let _ = ctx.api.install_market(&source, &kind, &id);
            remote.reset();
        }
    }
}
