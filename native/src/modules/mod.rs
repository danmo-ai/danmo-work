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
    pub toasts: &'a mut ToastHost,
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
impl Modules {
    /// Save whatever the active module is editing (the footer's ⌘S shortcut).
    pub fn save_active(&mut self, module: Module, ctx: &mut ModuleCtx) {
        match module {
            Module::Workers => self.agents.save_current(ctx),
            Module::Knowledge => self.knowledge.save_current(ctx),
            Module::Skills => self.skills.save_current(ctx),
            Module::Mcp => self.mcp.save_current(ctx),
            Module::Automations => self.automations.save_current(ctx),
            _ => false,
        };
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
pub fn provider_badge(
    theme: &Theme,
    id: &str,
    name: &str,
) -> (String, egui::Color32, egui::Color32) {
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
    // Theme-derived avatar ramp (Desktop's avatar-bg/border tokens), not fixed hues.
    let palette = theme.palette.avatars;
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
        let (bg, border) = palette[idx % palette.len()];
        return (abbr.to_owned(), bg, border);
    }
    let seed = normalize(if id.is_empty() { name } else { id });
    let idx = (hash_hue(&seed) as usize) % palette.len();
    let (bg, border) = palette[idx];
    (
        initials(if name.is_empty() { id } else { name }),
        bg,
        border,
    )
}

/// Colored provider badge square with white abbreviation text.
pub fn provider_avatar(ui: &mut egui::Ui, theme: &Theme, id: &str, name: &str) {
    let (abbr, color, _) = provider_badge(theme, id, name);
    let index = theme
        .palette
        .avatars
        .iter()
        .position(|(bg, _)| *bg == color)
        .unwrap_or(0);
    danmo_ui::Avatar::new(abbr.as_str())
        .kind(danmo_ui::AvatarKind::Org)
        .size(danmo_ui::AvatarSize::Large)
        .color(index)
        .show(ui);
}

/// Rounded square avatar with the first character, as the Web module lists.
pub fn avatar(ui: &mut egui::Ui, _theme: &Theme, label: &str) {
    danmo_ui::Avatar::new(label)
        .kind(danmo_ui::AvatarKind::Org)
        .size(danmo_ui::AvatarSize::Normal)
        .show(ui);
}

/// A labelled form field caption.
pub fn field_label(ui: &mut egui::Ui, theme: &Theme, label: &str) {
    ui.label(
        RichText::new(label)
            .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
            .color(theme.palette.label_secondary),
    );
    ui.add_space(4.0);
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

/// Horizontal padding of a module page inside the centre pane.
const PAGE_PAD: f32 = 20.0;
/// Width of the list pane of a master-detail page.
const LIST_WIDTH: f32 = 300.0;
/// Gap between the list pane and the detail pane.
const SPLIT_GAP: f32 = 20.0;

/// Page shell for every module: padding, header (icon tile, title,
/// description, actions), then the page content.
pub fn page_shell(
    ui: &mut egui::Ui,
    theme: &Theme,
    icon: Icon,
    title: &str,
    description: &str,
    actions: impl FnOnce(&mut egui::Ui),
    content: impl FnOnce(&mut egui::Ui),
) {
    egui::Frame::new()
        .inner_margin(egui::Margin {
            left: PAGE_PAD as i8,
            right: PAGE_PAD as i8,
            top: 14,
            bottom: 14,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (tile, _) =
                    ui.allocate_exact_size(egui::Vec2::splat(36.0), egui::Sense::hover());
                ui.painter().rect_filled(
                    tile,
                    egui::CornerRadius::same(10),
                    theme.palette.accent_tint,
                );
                icon.paint(
                    ui.painter(),
                    egui::Rect::from_center_size(tile.center(), egui::Vec2::splat(18.0)),
                    theme.palette.accent,
                );
                ui.add_space(12.0);
                ui.vertical(|ui| {
                    ui.add(egui::Label::new(
                        RichText::new(title)
                            .font(theme.font_id(TextRole::Display))
                            .color(theme.palette.label_primary),
                    ));
                    ui.add(
                        egui::Label::new(
                            RichText::new(description)
                                .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Nav))
                                .color(theme.palette.label_tertiary),
                        )
                        .truncate(),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), actions);
            });
            ui.add_space(16.0);
            content(ui);
        });
}

/// Master-detail scaffold: a list card on the left, the detail pane on the
/// right. Both take the full height of the page.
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
            egui::Vec2::new(LIST_WIDTH, height),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                egui::Frame::new()
                    .fill(theme.palette.bg_base)
                    .stroke(egui::Stroke::new(1.0, theme.palette.border_subtle))
                    .corner_radius(egui::CornerRadius::same(theme.radius.card))
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_min_height(height - 16.0);
                        left(ui);
                    });
            },
        );
        ui.add_space(SPLIT_GAP);
        ui.vertical(|ui| {
            // Long forms read best at a bounded width; the list keeps its
            // own card, the detail stops stretching on very wide windows.
            ui.set_max_width(ui.available_width().min(760.0));
            right(ui);
        });
    });
}

/// List pane header: title, count and an optional "+" action. Returns `true`
/// when the action was clicked.
pub fn list_header(
    ui: &mut egui::Ui,
    theme: &Theme,
    title: &str,
    count: usize,
    add: Option<&str>,
) -> bool {
    let mut clicked = false;
    ui.horizontal(|ui| {
        ui.add_space(6.0);
        ui.label(
            RichText::new(title)
                .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Nav))
                .strong()
                .color(theme.palette.label_primary),
        );
        Badge::new(count.to_string()).bordered(false).show(ui);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if let Some(label) = add {
                if IconButton::new(Icon::Plus, label)
                    .size(ControlSize::Small)
                    .show(ui)
                    .clicked()
                {
                    clicked = true;
                }
            }
        });
    });
    ui.add_space(8.0);
    clicked
}

/// A small caption that groups rows in a list pane.
pub fn group_label(ui: &mut egui::Ui, theme: &Theme, text: &str) {
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        ui.label(
            RichText::new(text)
                .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                .color(theme.palette.label_quaternary),
        );
    });
    ui.add_space(2.0);
}

/// Stable colour slot for an avatar, from the id.
/// Shared letter avatar for detail headers and market rows.
pub fn avatar_tile(ui: &mut egui::Ui, _theme: &Theme, label: &str) {
    danmo_ui::Avatar::new(label)
        .kind(danmo_ui::AvatarKind::Org)
        .size(danmo_ui::AvatarSize::Large)
        .decorative(true)
        .show(ui);
}

/// Muted hint inside an empty list pane.
pub fn list_empty(ui: &mut egui::Ui, theme: &Theme, text: &str) {
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        ui.label(
            RichText::new(text)
                .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                .color(theme.palette.label_tertiary),
        );
    });
}

/// One row of a module list: avatar, title, subtitle and an optional badge.
pub fn list_row(
    ui: &mut egui::Ui,
    _theme: &Theme,
    selected: bool,
    avatar: &str,
    title: &str,
    subtitle: &str,
    trailing: Option<(&str, Tone)>,
) -> egui::Response {
    let mut row = ListRow::new(title).avatar(avatar).selected(selected);
    if !subtitle.is_empty() {
        row = row.subtitle(subtitle);
    }
    if let Some((label, tone)) = trailing {
        row = row.badge(label, tone);
    }
    let response = row.show(ui);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, true, selected, title.to_owned())
    });
    response
}

pub fn detail_header(
    ui: &mut egui::Ui,
    theme: &Theme,
    avatar: &str,
    title: &str,
    meta: impl FnOnce(&mut egui::Ui),
    actions: impl FnOnce(&mut egui::Ui),
) {
    ui.horizontal(|ui| {
        avatar_tile(ui, theme, avatar);
        ui.add_space(12.0);
        ui.vertical(|ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(title)
                        .font(theme.font_id(TextRole::Title))
                        .color(theme.palette.label_primary),
                )
                .truncate(),
            );
            ui.horizontal(|ui| meta(ui));
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), actions);
    });
    ui.add_space(12.0);
}

/// A titled card that groups related fields.
pub fn section<R>(
    ui: &mut egui::Ui,
    _theme: &Theme,
    title: &str,
    description: &str,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let mut card = Card::new().padding(16.0);
    if !title.is_empty() {
        card = card.title(title);
        if !description.is_empty() {
            card = card.subtitle(description);
        }
    }
    card.show(ui, content).inner
}

/// A danger zone at the end of a form: destructive actions live away from
/// 保存, so an absent-minded click cannot delete by accident.
pub fn danger_zone(
    ui: &mut egui::Ui,
    theme: &Theme,
    title: &str,
    description: &str,
    actions: impl FnOnce(&mut egui::Ui),
) {
    egui::Frame::new()
        .fill(theme.palette.danger_surface)
        .stroke(egui::Stroke::new(1.0, theme.palette.danger_border))
        .corner_radius(egui::CornerRadius::same(theme.radius.card))
        .inner_margin(egui::Margin::symmetric(16, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                Icon::Alert.paint(
                    ui.painter(),
                    egui::Rect::from_center_size(
                        egui::Pos2::new(ui.cursor().min.x + 8.0, ui.cursor().min.y + 8.0),
                        egui::Vec2::splat(15.0),
                    ),
                    theme.palette.danger,
                );
                ui.add_space(20.0);
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(title)
                            .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Nav))
                            .strong()
                            .color(theme.palette.danger),
                    );
                    if !description.is_empty() {
                        ui.add_space(2.0);
                        ui.add(
                            egui::Label::new(
                                RichText::new(description)
                                    .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                                    .color(theme.palette.label_tertiary),
                            )
                            .wrap(),
                        );
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), actions);
            });
        });
}
/// A settings row: label and description on the left, the control on the
/// right. The control gets the remaining width.
pub fn setting_row<R>(
    ui: &mut egui::Ui,
    theme: &Theme,
    label: &str,
    description: &str,
    control: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let available = ui.available_width();
    let label_width = (available * 0.36).clamp(140.0, 240.0);
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_width(label_width);
            ui.add(
                egui::Label::new(
                    RichText::new(label)
                        .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Nav))
                        .color(theme.palette.label_primary),
                )
                .wrap(),
            );
            if !description.is_empty() {
                ui.add_space(2.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(description)
                            .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                            .color(theme.palette.label_tertiary),
                    )
                    .wrap(),
                );
            }
        });
        ui.add_space(16.0);
        ui.vertical(|ui| {
            ui.set_width(ui.available_width());
            control(ui)
        })
        .inner
    })
    .inner
}

/// A read-only settings row: label on the left, value on the right.
pub fn info_row(ui: &mut egui::Ui, _theme: &Theme, label: &str, value: &str) {
    danmo_ui::inspector_kv(ui, label, value);
}

/// A navigation row: icon and label, with a selected state.
pub fn nav_row(
    ui: &mut egui::Ui,
    _theme: &Theme,
    selected: bool,
    icon: Icon,
    label: &str,
) -> egui::Response {
    let response = ListRow::new(label).icon(icon).selected(selected).show(ui);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, true, selected, label.to_owned())
    });
    response
}

/// Title and description at the top of a detail pane.
pub fn pane_title(ui: &mut egui::Ui, theme: &Theme, title: &str, description: &str) {
    ui.add(egui::Label::new(
        RichText::new(title)
            .font(theme.font_id(TextRole::Title))
            .color(theme.palette.label_primary),
    ));
    if !description.is_empty() {
        ui.add_space(2.0);
        ui.add(
            egui::Label::new(
                RichText::new(description)
                    .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                    .color(theme.palette.label_tertiary),
            )
            .wrap(),
        );
    }
    ui.add_space(12.0);
}
/// A settings row whose control is a switch, right-aligned. Returns `true`
/// when the value changed.
pub fn setting_toggle(
    ui: &mut egui::Ui,
    theme: &Theme,
    label: &str,
    description: &str,
    value: &mut bool,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(label)
                        .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Nav))
                        .color(theme.palette.label_primary),
                )
                .wrap(),
            );
            if !description.is_empty() {
                ui.add_space(2.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(description)
                            .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                            .color(theme.palette.label_tertiary),
                    )
                    .wrap(),
                );
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let mut current = *value;
            // The switch carries the row's label: the text beside it is the
            // visible label, this is its accessible name.
            let response = Switch::new(&mut current, "")
                .show(ui)
                .accessible_name(label);
            if response.changed() {
                *value = current;
                changed = true;
            }
        });
    });
    changed
}

/// A stacked field: label, optional description, then the control.
pub fn field<R>(
    ui: &mut egui::Ui,
    _theme: &Theme,
    label: &str,
    description: &str,
    control: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let mut field = Field::new().label(label);
    if !description.is_empty() {
        field = field.hint(description);
    }
    field.show(ui, control)
}

/// One line of text that ends in an ellipsis instead of overrunning its slot.
pub fn ellipsized(
    ui: &egui::Ui,
    text: &str,
    font: egui::FontId,
    color: egui::Color32,
    max_width: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::single_section(
        text.to_owned(),
        egui::text::TextFormat {
            font_id: font,
            color,
            ..Default::default()
        },
    );
    job.wrap.max_width = max_width.max(0.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('…');
    ui.painter().layout_job(job)
}

/// Bottom action bar: shortcut hint on the left, actions on the right.
pub fn bottom_bar(
    ui: &mut egui::Ui,
    theme: &Theme,
    hint: &str,
    actions: impl FnOnce(&mut egui::Ui),
) {
    ui.add_space(12.0);
    let width = ui.available_width();
    let (line, _) = ui.allocate_exact_size(egui::Vec2::new(width, 1.0), egui::Sense::hover());
    ui.painter().rect_filled(
        line,
        egui::CornerRadius::ZERO,
        theme.palette.border_hairline,
    );
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        // The shortcut chip only: a trailing word would repeat the primary
        // button's label for assistive tech.
        let keys = hint.split_once(' ').map(|(keys, _)| keys).unwrap_or(hint);
        danmo_ui::widgets::feedback::kbd(ui, keys);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), actions);
    });
}

/// A metric card: label, value and an optional hint.
pub fn stat_tile(ui: &mut egui::Ui, theme: &Theme, label: &str, value: &str, hint: &str) {
    egui::Frame::new()
        .fill(theme.palette.bg_base)
        .stroke(egui::Stroke::new(1.0, theme.palette.border_subtle))
        .corner_radius(egui::CornerRadius::same(theme.radius.card))
        .inner_margin(egui::Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_min_width(150.0);
            ui.label(
                RichText::new(label)
                    .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                    .color(theme.palette.label_tertiary),
            );
            ui.add_space(4.0);
            ui.add(egui::Label::new(
                RichText::new(value)
                    .font(theme.font_id(TextRole::Display))
                    .color(theme.palette.label_primary),
            ));
            if !hint.is_empty() {
                ui.add_space(2.0);
                ui.label(
                    RichText::new(hint)
                        .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                        .color(theme.palette.label_quaternary),
                );
            }
        });
}

/// Muted placeholder shown when a detail pane has nothing selected.
pub fn detail_empty(ui: &mut egui::Ui, theme: &Theme, icon: Icon, message: &str) {
    ui.add_space(72.0);
    ui.vertical_centered(|ui| {
        let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(44.0), egui::Sense::hover());
        icon.paint(
            ui.painter(),
            egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(26.0)),
            theme.palette.label_quaternary,
        );
        ui.add_space(10.0);
        ui.label(
            RichText::new(message)
                .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Nav))
                .color(theme.palette.label_tertiary),
        );
    });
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
        detail_empty(
            ui,
            theme,
            Icon::Sparkles,
            crate::i18n::tr("市场暂无该类型条目"),
        );
        return;
    }
    let mut install: Option<(String, String, String)> = None;
    ScrollArea::vertical()
        .id_salt(("native-market", kind))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for item in &items {
                egui::Frame::new()
                    .fill(theme.palette.bg_base)
                    .stroke(egui::Stroke::new(1.0, theme.palette.border_subtle))
                    .corner_radius(egui::CornerRadius::same(theme.radius.card))
                    .inner_margin(egui::Margin::symmetric(14, 12))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            avatar_tile(ui, theme, &item.name);
                            ui.add_space(12.0);
                            ui.vertical(|ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(item.name.as_str())
                                            .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Nav))
                                            .strong()
                                            .color(theme.palette.label_primary),
                                    )
                                    .truncate(),
                                );
                                ui.add_space(2.0);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(item.description.as_str())
                                            .font(
                                                danmo_ui::theme(ui.ctx())
                                                    .font_id(TextRole::Caption),
                                            )
                                            .color(theme.palette.label_tertiary),
                                    )
                                    .wrap(),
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
                                    } else if Button::primary(crate::i18n::tr("安装"))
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
                ui.add_space(8.0);
            }
        });
    if let Some((source, kind, id)) = install {
        if ctx.network {
            let _ = ctx.api.install_market(&source, &kind, &id);
            remote.reset();
        }
    }
}
