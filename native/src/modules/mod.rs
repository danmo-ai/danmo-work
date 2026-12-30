//! Product modules (Workers, Knowledge, Skills, Plugins, MCP, Automations, Usage).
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
pub mod workbench;

use crate::t;
use std::sync::mpsc::{channel, Receiver, TryRecvError};

use danmo_ui::egui::{self, Context, RichText, ScrollArea};
use danmo_ui::prelude::*;

use crate::api::Api;

/// Top-level app modules.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Module {
    Sessions,
    Workbench,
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
            Module::Workbench => crate::i18n::tr("工作台"),
            Module::Workers => crate::i18n::tr("专家团"),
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
            Module::Workbench => Icon::Apps,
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
    pub workbench: workbench::WorkbenchModule,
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

/// Show an RFC 3339 timestamp as `YYYY-MM-DD HH:MM` when it has that shape.
pub fn format_timestamp(value: &str) -> String {
    if value.len() >= 16 && value.as_bytes().get(10) == Some(&b'T') {
        format!("{} {}", &value[..10], &value[11..16])
    } else if value.is_empty() {
        "-".to_owned()
    } else {
        value.to_owned()
    }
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

/// Collapse runs of whitespace so a list-row subtitle stays on one line.
pub fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Horizontal padding of a module page inside the centre pane.
const PAGE_PAD: f32 = 16.0;
/// Width of the list pane of a master-detail page.
const LIST_WIDTH: f32 = 276.0;
/// Page-header icon tile. The title is centred on this tile.
const PAGE_ICON: f32 = 32.0;
/// Gap between the page icon tile and the title.
const PAGE_ICON_GAP: f32 = 8.0;
/// Detail-header avatar (`AvatarSize::Large`). The title is centred on it.
const DETAIL_AVATAR: f32 = 28.0;
/// Gap between the detail avatar and the title.
const DETAIL_AVATAR_GAP: f32 = 12.0;

/// Width-capped block for a horizontal row.
///
/// `allocate_ui_with_layout` centres the *desired* height. A height of 0 is
/// placed on the row centre, then the contents paint downward, so an icon or
/// title beside that block no longer shares its centre line. Callers pass the
/// height the block should occupy; wrapping content may still grow past it.
fn sized_slot<R>(
    ui: &mut egui::Ui,
    width: f32,
    height: f32,
    layout: egui::Layout,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    ui.allocate_ui_with_layout(egui::vec2(width, height), layout, |ui| {
        ui.set_max_width(width);
        add_contents(ui)
    })
    .inner
}

fn page_header(
    ui: &mut egui::Ui,
    theme: &Theme,
    icon: Icon,
    title: &str,
    description: &str,
    actions: impl FnOnce(&mut egui::Ui),
) {
    ui.horizontal(|ui| {
        let (tile, _) = ui.allocate_exact_size(egui::Vec2::splat(PAGE_ICON), egui::Sense::hover());
        icon.paint(
            ui.painter(),
            egui::Rect::from_center_size(tile.center(), egui::Vec2::splat(16.0)),
            theme.palette.label_secondary,
        );
        ui.add_space(PAGE_ICON_GAP);
        // Keep the title from running under 返回 / 刷新.
        let title_width = (ui.available_width() - 220.0).max(120.0);
        sized_slot(
            ui,
            title_width,
            PAGE_ICON,
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(title)
                            .font(theme.font_id(TextRole::Title))
                            .color(theme.palette.label_primary),
                    )
                    .truncate(),
                );
            },
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), actions);
    });
    if !description.is_empty() {
        ui.add_space(2.0);
        // Match the title's left edge: icon, the row gap after it,
        // then the explicit gap before the title.
        let indent = PAGE_ICON + ui.spacing().item_spacing.x + PAGE_ICON_GAP;
        ui.horizontal(|ui| {
            ui.add_space(indent);
            let desc_width = (ui.available_width() - 220.0).max(120.0);
            ui.vertical(|ui| {
                ui.set_max_width(desc_width);
                ui.set_width(desc_width);
                ui.add(
                    egui::Label::new(
                        RichText::new(description)
                            .font(theme.font_id(TextRole::Caption))
                            .color(theme.palette.label_secondary),
                    )
                    .wrap(),
                );
            });
        });
    }
}

/// Page shell for every module: padding, header (icon, title,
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
            top: 12,
            bottom: 12,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            page_header(ui, theme, icon, title, description, actions);
            ui.add_space(12.0);
            content(ui);
        });
}

/// Master-detail shell: padded header, then a full-bleed split body.
pub fn page_shell_split(
    ui: &mut egui::Ui,
    theme: &Theme,
    icon: Icon,
    title: &str,
    description: &str,
    actions: impl FnOnce(&mut egui::Ui),
    content: impl FnOnce(&mut egui::Ui),
) {
    ui.set_min_height(ui.available_height());
    egui::Frame::new()
        .inner_margin(egui::Margin {
            left: PAGE_PAD as i8,
            right: PAGE_PAD as i8,
            top: 12,
            bottom: 8,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            page_header(ui, theme, icon, title, description, actions);
        });
    let hairline = ui.max_rect();
    ui.painter().hline(
        hairline.x_range(),
        ui.cursor().top(),
        egui::Stroke::new(1.0, theme.palette.border_hairline),
    );
    content(ui);
}

/// Master-detail scaffold: a full-bleed chrome list on the left, the detail
/// pane on the right. Both take the full height of the page.
pub fn split_page(
    ui: &mut egui::Ui,
    _id: &'static str,
    left: impl FnOnce(&mut egui::Ui),
    right: impl FnOnce(&mut egui::Ui),
) {
    let theme = theme(ui.ctx());
    let height = ui.available_height();
    // Below the compact breakpoint the list stacks above the detail pane so
    // the form is not squeezed into the leftover strip.
    if ui.available_width() < danmo_ui::core::spec::layout::COMPACT {
        let list_height = (height * 0.38).clamp(140.0, 240.0);
        let band = egui::Rect::from_min_size(
            ui.cursor().min,
            egui::Vec2::new(ui.available_width().max(0.0), list_height),
        );
        ui.painter()
            .rect_filled(band, egui::CornerRadius::ZERO, theme.palette.bg_elevated);
        egui::Frame::new()
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width().max(0.0));
                ui.set_min_height(list_height - 16.0);
                left(ui);
            });
        ui.painter().hline(
            band.x_range(),
            band.bottom(),
            egui::Stroke::new(1.0, theme.palette.border_hairline),
        );
        egui::Frame::new()
            .inner_margin(egui::Margin {
                left: PAGE_PAD as i8,
                right: PAGE_PAD as i8,
                top: 12,
                bottom: 12,
            })
            .show(ui, |ui| {
                ui.set_width(ui.available_width().max(0.0));
                right(ui);
            });
        return;
    }
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(
            egui::Vec2::new(LIST_WIDTH, height),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                let column =
                    egui::Rect::from_min_size(ui.cursor().min, egui::Vec2::new(LIST_WIDTH, height));
                ui.painter().rect_filled(
                    column,
                    egui::CornerRadius::ZERO,
                    theme.palette.bg_elevated,
                );
                ui.painter().vline(
                    column.right(),
                    column.y_range(),
                    egui::Stroke::new(1.0, theme.palette.border_hairline),
                );
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(8, 10))
                    .show(ui, |ui| {
                        ui.set_width((LIST_WIDTH - 16.0).max(0.0));
                        ui.set_min_height((height - 20.0).max(0.0));
                        left(ui);
                    });
            },
        );
        let detail_width = ui.available_width().max(0.0);
        ui.allocate_ui_with_layout(
            egui::Vec2::new(detail_width, height),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                egui::Frame::new()
                    .inner_margin(egui::Margin {
                        left: PAGE_PAD as i8,
                        right: 8,
                        top: 12,
                        bottom: 12,
                    })
                    .show(ui, |ui| {
                        // Keep the floating scrollbar in the outer right margin
                        // strip instead of drawing it over trailing buttons and
                        // sliders; scrolled content reserves content_margin.right.
                        ui.spacing_mut().scroll.content_margin = egui::Margin {
                            left: 0,
                            right: 16,
                            top: 0,
                            bottom: 0,
                        };
                        ui.spacing_mut().scroll.bar_outer_margin = 0.0;
                        ui.set_width(ui.available_width().max(0.0));
                        ui.set_min_height((height - 24.0).max(0.0));
                        right(ui);
                    });
            },
        );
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
        ui.add_space(4.0);
        ui.label(
            RichText::new(title)
                .font(theme.medium_font(13.0))
                .color(theme.palette.label_primary),
        );
        Badge::new(count.to_string()).bordered(false).show(ui);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if let Some(label) = add {
                if crate::widgets::row_action(Icon::Plus, label)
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
                .font(theme.medium_font(11.0))
                .color(theme.palette.label_tertiary),
        );
    });
    ui.add_space(4.0);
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
                .font(theme.font_id(TextRole::Caption))
                .color(theme.palette.label_secondary),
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
        ui.add_space(DETAIL_AVATAR_GAP);
        let title_width = (ui.available_width() - 160.0).max(96.0);
        sized_slot(
            ui,
            title_width,
            DETAIL_AVATAR,
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(title)
                            .font(theme.font_id(TextRole::Title))
                            .color(theme.palette.label_primary),
                    )
                    .truncate(),
                );
            },
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), actions);
    });
    ui.add_space(4.0);
    let indent = DETAIL_AVATAR + ui.spacing().item_spacing.x + DETAIL_AVATAR_GAP;
    ui.horizontal(|ui| {
        ui.add_space(indent);
        ui.spacing_mut().item_spacing.x = 8.0;
        meta(ui);
    });
    ui.add_space(16.0);
}

/// A titled card that groups related fields.
pub fn section<R>(
    ui: &mut egui::Ui,
    theme: &Theme,
    title: &str,
    description: &str,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    egui::Frame::new()
        .fill(theme.palette.bg_group)
        .stroke(egui::Stroke::new(1.0, theme.palette.border_subtle))
        .corner_radius(egui::CornerRadius::same(theme.radius.card))
        .inner_margin(egui::Margin::symmetric(16, 16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            if !title.is_empty() {
                ui.add(
                    egui::Label::new(
                        RichText::new(title)
                            .font(theme.medium_font(14.0))
                            .color(theme.palette.label_primary),
                    )
                    .wrap(),
                );
                if !description.is_empty() {
                    ui.add_space(4.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(description)
                                .font(theme.font_id(TextRole::Caption))
                                .color(theme.palette.label_secondary),
                        )
                        .wrap(),
                    );
                }
                ui.add_space(12.0);
            }
            content(ui)
        })
        .inner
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
    let label_width = (available * 0.34).clamp(150.0, 240.0);
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_width(label_width);
            ui.add(
                egui::Label::new(
                    RichText::new(label)
                        .font(theme.medium_font(13.0))
                        .color(theme.palette.label_primary),
                )
                .wrap(),
            );
            if !description.is_empty() {
                ui.add_space(4.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(description)
                            .font(theme.font_id(TextRole::Caption))
                            .color(theme.palette.label_secondary),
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

/// A read-only settings row: label on the left, value starting beside it.
pub fn info_row(ui: &mut egui::Ui, theme: &Theme, label: &str, value: &str) {
    let label_width = (ui.available_width() * 0.28).clamp(96.0, 160.0);
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(
            egui::vec2(label_width, 0.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(label_width);
                ui.add(
                    egui::Label::new(
                        RichText::new(label)
                            .font(theme.font_id(TextRole::Caption))
                            .color(theme.palette.label_secondary),
                    )
                    .wrap(),
                );
            },
        );
        ui.add_space(8.0);
        ui.add(
            egui::Label::new(
                RichText::new(value)
                    .font(theme.font_id(TextRole::Body))
                    .color(theme.palette.label_primary),
            )
            .wrap(),
        );
    });
}

/// A navigation row: icon and label, with a selected state.
pub fn nav_row(
    ui: &mut egui::Ui,
    _theme: &Theme,
    selected: bool,
    icon: Icon,
    label: &str,
) -> egui::Response {
    let response = ListRow::new(label)
        .sidebar(true)
        .icon(icon)
        .selected(selected)
        .show(ui);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, true, selected, label.to_owned())
    });
    response
}

/// Title and description at the top of a detail pane.
pub fn pane_title(ui: &mut egui::Ui, theme: &Theme, title: &str, description: &str) {
    pane_title_action(ui, theme, title, description, |_| {});
}

/// Detail pane title with its page-level primary action aligned to the right.
pub fn pane_title_action(
    ui: &mut egui::Ui,
    theme: &Theme,
    title: &str,
    description: &str,
    action: impl FnOnce(&mut egui::Ui),
) {
    ui.horizontal(|ui| {
        let title_width = (ui.available_width() - 220.0).max(96.0);
        let title_height = theme.text_style(TextRole::Title).line_height;
        sized_slot(
            ui,
            title_width,
            title_height,
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(title)
                            .font(theme.font_id(TextRole::Title))
                            .color(theme.palette.label_primary),
                    )
                    .truncate(),
                );
            },
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), action);
    });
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
        let label_width = (ui.available_width() - 56.0).max(96.0);
        // A single-line label shares the switch centre. A described label
        // keeps its natural height so the switch centres on the whole block.
        let label_height = if description.is_empty() {
            ui.spacing().interact_size.y
        } else {
            0.0
        };
        let paint_label = |ui: &mut egui::Ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(label)
                        .font(theme.medium_font(13.0))
                        .color(theme.palette.label_primary),
                )
                .wrap(),
            );
            if !description.is_empty() {
                ui.add_space(4.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(description)
                            .font(theme.font_id(TextRole::Caption))
                            .color(theme.palette.label_secondary),
                    )
                    .wrap(),
                );
            }
        };
        if label_height > 0.0 {
            sized_slot(
                ui,
                label_width,
                label_height,
                egui::Layout::left_to_right(egui::Align::Center),
                paint_label,
            );
        } else {
            ui.vertical(|ui| {
                ui.set_max_width(label_width);
                ui.set_width(label_width);
                paint_label(ui);
            });
        }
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

/// Render content in an interaction-disabled scope without the default heavy
/// disabled fade, so read-only builtin details stay legible.
pub fn read_only_scope<R>(
    ui: &mut egui::Ui,
    enabled: bool,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    ui.scope(|ui| {
        if !enabled {
            ui.style_mut().visuals.disabled_alpha = 0.92;
            ui.disable();
        }
        add_contents(ui)
    })
    .inner
}

/// Compact inline notice used on read-only builtin details.
pub fn read_only_banner(ui: &mut egui::Ui, theme: &Theme, title: &str, body: &str) {
    egui::Frame::new()
        .fill(theme.palette.bg_group)
        .stroke(egui::Stroke::new(1.0, theme.palette.border_subtle))
        .corner_radius(egui::CornerRadius::same(theme.radius.card))
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (slot, _) =
                    ui.allocate_exact_size(egui::Vec2::splat(18.0), egui::Sense::hover());
                Icon::Info.paint(
                    ui.painter(),
                    egui::Rect::from_center_size(slot.center(), egui::Vec2::splat(15.0)),
                    theme.palette.accent,
                );
                ui.add_space(6.0);
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(title)
                            .font(theme.medium_font(13.0))
                            .color(theme.palette.label_primary),
                    );
                    if !body.is_empty() {
                        ui.add(
                            egui::Label::new(
                                RichText::new(body)
                                    .font(theme.font_id(TextRole::Caption))
                                    .color(theme.palette.label_secondary),
                            )
                            .wrap(),
                        );
                    }
                });
            });
        });
}

/// Bottom action bar: platform-aware shortcut chip on the left, actions on
/// the right. Callers pass canonical 28px actions so a footer never mixes
/// control heights.
pub fn bottom_bar(
    ui: &mut egui::Ui,
    theme: &Theme,
    shortcut: Option<Keybinding>,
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
    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.spacing_mut().item_spacing.y = 8.0;
        if let Some(shortcut) = shortcut {
            // The shortcut chip only: a trailing word would repeat the primary
            // button's label for assistive tech.
            danmo_ui::widgets::feedback::kbd(ui, shortcut.current_platform());
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), actions);
    });
}

/// A metric card: label, value and an optional hint.
pub fn stat_tile(ui: &mut egui::Ui, theme: &Theme, label: &str, value: &str, hint: &str) {
    egui::Frame::new()
        .fill(theme.palette.bg_group)
        .stroke(egui::Stroke::new(1.0, theme.palette.border_subtle))
        .corner_radius(egui::CornerRadius::same(theme.radius.card))
        .inner_margin(egui::Margin::symmetric(16, 16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(
                egui::Label::new(
                    RichText::new(label)
                        .font(theme.font_id(TextRole::Caption))
                        .color(theme.palette.label_secondary),
                )
                .truncate(),
            );
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(
                    RichText::new(value)
                        .font(theme.font_id(TextRole::Display))
                        .color(theme.palette.label_primary),
                )
                .truncate(),
            );
            if !hint.is_empty() {
                ui.add_space(2.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(hint)
                            .font(theme.font_id(TextRole::Caption))
                            .color(theme.palette.label_tertiary),
                    )
                    .truncate(),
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
            theme.palette.label_tertiary,
        );
        ui.add_space(8.0);
        ui.label(
            RichText::new(message)
                .font(theme.medium_font(13.0))
                .color(theme.palette.label_secondary),
        );
    });
}
/// Demo catalog used by previews and offline mode.
pub fn demo_market(kind: &str) -> crate::api::MarketCatalogDto {
    let listing =
        |id: &str, name: &str, description: &str, installed: bool, compatibility: &str| {
            crate::api::MarketListingDto {
                kind: kind.to_owned(),
                id: id.to_owned(),
                name: name.to_owned(),
                description: description.to_owned(),
                version: "1.2.0".to_owned(),
                source_id: "danmo-curated".to_owned(),
                source_name: "Danmo 精选".to_owned(),
                path: format!("{kind}/{id}"),
                author: "Danmo".to_owned(),
                license: "MIT".to_owned(),
                keywords: vec!["office".to_owned(), "workflow".to_owned()],
                compatibility: compatibility.to_owned(),
                skill_deps: if kind == "skill" {
                    vec!["brainstorming".to_owned()]
                } else {
                    Vec::new()
                },
                connector_deps: if kind == "connector" {
                    Vec::new()
                } else {
                    vec!["codegraph".to_owned()]
                },
                installed,
                ..Default::default()
            }
        };
    let items = match kind {
        "skill" => vec![
            listing(
                "brainstorming",
                "brainstorming",
                "先问清目标，再给方案。",
                true,
                "",
            ),
            listing(
                "pdf-extract",
                "pdf-extract",
                "从 PDF 中提取结构化文本与表格。",
                false,
                "需要 pdftotext",
            ),
        ],
        "plugin" => Vec::new(),
        _ => vec![
            listing("blender", "blender", "Blender 3D via MCP.", true, ""),
            listing(
                "codegraph",
                "codegraph",
                "把代码索引提供给 Agent。",
                false,
                "需要 CodeGraph CLI",
            ),
        ],
    };
    crate::api::MarketCatalogDto {
        items,
        warnings: Vec::new(),
    }
}

pub fn demo_market_sources() -> Vec<crate::api::MarketSourceDto> {
    vec![crate::api::MarketSourceDto {
        id: "danmo-curated".to_owned(),
        name: "Danmo 精选".to_owned(),
        kind: "git".to_owned(),
        enabled: true,
        priority: 1,
        ..Default::default()
    }]
}

/// Market listings for one kind, sorted by name like the Web catalog rail.
pub fn market_items(
    catalog: Option<&crate::api::MarketCatalogDto>,
    kind: &str,
) -> Vec<crate::api::MarketListingDto> {
    let mut items: Vec<crate::api::MarketListingDto> = catalog
        .map(|catalog| {
            catalog
                .items
                .iter()
                .filter(|item| item.kind == kind)
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    items.sort_by_key(|item| item.name.to_lowercase());
    items
}

/// Listing key for the CodeGraph connector in the catalog, preferring an
/// uninstalled entry just like the Web connector page.
pub fn market_codegraph_key(catalog: &crate::api::MarketCatalogDto) -> Option<String> {
    let items = market_items(Some(catalog), "connector");
    let item = items
        .iter()
        .find(|item| item.id == "codegraph" && !item.installed)
        .or_else(|| items.iter().find(|item| item.id == "codegraph"))?;
    Some(listing_key(item))
}

/// Market rows show the listing description. The source stays on the detail
/// pane; install and compatibility badges stay on the trailing edge.
fn market_row_subtitle(item: &crate::api::MarketListingDto) -> String {
    let description = one_line(&item.description);
    if !description.is_empty() {
        return description;
    }
    if item.source_name.is_empty() {
        item.source_id.clone()
    } else {
        item.source_name.clone()
    }
}

/// Market catalog rail: refresh, available/installed groups. Returns true when
/// the refresh action was clicked.
pub fn market_rail(
    ui: &mut egui::Ui,
    theme: &Theme,
    items: &[crate::api::MarketListingDto],
    selected: &mut Option<String>,
    loading: bool,
    empty_message: &str,
) -> bool {
    if selected
        .as_deref()
        .is_none_or(|key| !items.iter().any(|item| listing_key(item) == key))
    {
        *selected = items
            .iter()
            .find(|item| item.installed)
            .or_else(|| items.first())
            .map(listing_key);
    }
    let mut refresh = false;
    ui.horizontal(|ui| {
        ui.add_space(4.0);
        ui.label(
            RichText::new(crate::i18n::tr("市场"))
                .font(theme.medium_font(13.0))
                .color(theme.palette.label_primary),
        );
        Badge::new(items.len().to_string()).bordered(false).show(ui);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if crate::widgets::row_action(Icon::Refresh, crate::i18n::tr("刷新市场"))
                .enabled(!loading)
                .show(ui)
                .clicked()
            {
                refresh = true;
            }
        });
    });
    ui.add_space(8.0);
    if items.is_empty() {
        if loading {
            Skeleton::text().show(ui);
            Skeleton::text().show(ui);
        } else {
            list_empty(ui, theme, empty_message);
        }
        return refresh;
    }
    ScrollArea::vertical()
        .id_salt("native-market-rail")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (label, installed) in [
                (crate::i18n::tr("可安装"), false),
                (crate::i18n::tr("已安装"), true),
            ] {
                let group: Vec<&crate::api::MarketListingDto> = items
                    .iter()
                    .filter(|item| item.installed == installed)
                    .collect();
                if group.is_empty() {
                    continue;
                }
                group_label(ui, theme, label);
                for item in group {
                    let key = listing_key(item);
                    let active = selected.as_deref() == Some(key.as_str());
                    let subtitle = market_row_subtitle(item);
                    let trailing = if item.installed {
                        Some((crate::i18n::tr("已安装"), Tone::Success))
                    } else if !item.compatibility.is_empty() {
                        Some((crate::i18n::tr("兼容性风险"), Tone::Warning))
                    } else {
                        None
                    };
                    if list_row(
                        ui,
                        theme,
                        active,
                        initial_of(item.name.as_str()).as_str(),
                        item.name.as_str(),
                        subtitle.as_str(),
                        trailing,
                    )
                    .clicked()
                    {
                        *selected = Some(key);
                    }
                }
            }
        });
    refresh
}

/// One action requested from the market detail pane.
pub enum MarketAction {
    Install {
        source_id: String,
        id: String,
        name: String,
        overwrite: bool,
    },
    Uninstall {
        id: String,
        name: String,
        source_id: String,
        has_uninstall_deps: bool,
    },
    ViewInstalled {
        id: String,
    },
    CloseLog,
}

#[derive(Clone, Debug, Default)]
pub struct MarketLogData {
    pub id: String,
    pub name: String,
    pub install: Option<crate::api::InstallMarketResultDto>,
    pub uninstall: Option<crate::api::UninstallMarketResultDto>,
}

impl MarketLogData {
    pub fn has_content(&self) -> bool {
        self.install.as_ref().is_some_and(|result| {
            !result.deps_runs.is_empty()
                || !result.deps_script.is_empty()
                || !result.deps_log.is_empty()
        }) || self.uninstall.as_ref().is_some_and(|result| {
            !result.cleanup_runs.is_empty()
                || !result.cleanup_script.is_empty()
                || !result.cleanup_log.is_empty()
        })
    }
}

#[derive(Clone)]
struct PendingMarketUninstall {
    kind: String,
    id: String,
    name: String,
    source_id: String,
    has_uninstall_deps: bool,
}

/// Shared market install/uninstall feedback, confirmation and dependency logs.
#[derive(Default)]
pub struct MarketUiState {
    pending_uninstall: Option<PendingMarketUninstall>,
    pending_cleanup: Option<PendingMarketUninstall>,
    pub log: Option<MarketLogData>,
}

impl MarketUiState {
    pub fn request_uninstall(
        &mut self,
        kind: &str,
        id: &str,
        name: &str,
        source_id: &str,
        has_uninstall_deps: bool,
    ) {
        self.pending_uninstall = Some(PendingMarketUninstall {
            kind: kind.to_owned(),
            id: id.to_owned(),
            name: name.to_owned(),
            source_id: source_id.to_owned(),
            has_uninstall_deps,
        });
    }

    pub fn install(
        &mut self,
        ctx: &mut ModuleCtx,
        kind: &str,
        source_id: &str,
        id: &str,
        name: &str,
        overwrite: bool,
    ) -> bool {
        match ctx
            .api
            .install_market_overwrite(source_id, kind, id, overwrite)
        {
            Ok(result) => {
                let display = if name.is_empty() { id } else { name };
                let has_deps = !result.deps_runs.is_empty() || !result.deps_script.is_empty();
                let message = if kind == "connector" && has_deps {
                    crate::i18n::fill(
                        crate::i18n::tr("已安装连接器「{display}」（如有依赖脚本已执行）"),
                        &[("display", display.to_owned())],
                    )
                } else if overwrite {
                    crate::i18n::fill(
                        crate::i18n::tr("已重新安装「{display}」"),
                        &[("display", display.to_owned())],
                    )
                } else {
                    crate::i18n::fill(
                        crate::i18n::tr("已安装「{display}」"),
                        &[("display", display.to_owned())],
                    )
                };
                self.log = Some(MarketLogData {
                    id: id.to_owned(),
                    name: display.to_owned(),
                    install: Some(result),
                    uninstall: None,
                });
                ctx.toasts.success(ctx.ctx, message.as_str());
                true
            }
            Err(error) => {
                ctx.toasts.danger(ctx.ctx, error.as_str());
                false
            }
        }
    }

    fn finish_uninstall(
        &mut self,
        ctx: &mut ModuleCtx,
        pending: PendingMarketUninstall,
        run_cleanup: bool,
    ) -> bool {
        match ctx.api.uninstall_market_item_opts(
            &pending.kind,
            &pending.id,
            run_cleanup,
            &pending.source_id,
        ) {
            Ok(result) => {
                let message = crate::i18n::tr("已卸载「{}」").replace("{}", &pending.name);
                self.log = Some(MarketLogData {
                    id: pending.id,
                    name: pending.name,
                    install: None,
                    uninstall: Some(result),
                });
                ctx.toasts.success(ctx.ctx, message.as_str());
                true
            }
            Err(error) => {
                ctx.toasts.danger(ctx.ctx, error.as_str());
                false
            }
        }
    }

    /// Draws the market uninstall confirmations. Returns true when a record
    /// was uninstalled so the owning module can reload its data.
    pub fn confirm_uninstall(&mut self, ui: &egui::Ui, ctx: &mut ModuleCtx) -> bool {
        let mut changed = false;
        if let Some(pending) = self.pending_uninstall.clone() {
            let mut open = true;
            let message = crate::i18n::tr("确定卸载「{}」？").replace("{}", &pending.name);
            let confirmed = danmo_ui::widgets::confirm(
                ui.ctx(),
                "native-market-uninstall-confirm",
                &mut open,
                crate::i18n::tr("卸载"),
                message.as_str(),
                crate::i18n::tr("确认卸载"),
                crate::i18n::tr("取消"),
                true,
            );
            if confirmed {
                self.pending_uninstall = None;
                if pending.has_uninstall_deps {
                    self.pending_cleanup = Some(pending);
                } else if self.finish_uninstall(ctx, pending, false) {
                    changed = true;
                }
            } else if !open {
                self.pending_uninstall = None;
            }
        }
        if let Some(pending) = self.pending_cleanup.clone() {
            let mut open = true;
            let message = crate::i18n::fill(
                crate::i18n::tr("是否同时运行「{}」的清理脚本？可能会删除已下载的 CLI/二进制。"),
                &[("", pending.name.clone())],
            );
            let confirmed = danmo_ui::widgets::confirm(
                ui.ctx(),
                "native-market-uninstall-cleanup",
                &mut open,
                crate::i18n::tr("运行清理"),
                message.as_str(),
                crate::i18n::tr("运行清理"),
                crate::i18n::tr("取消"),
                true,
            );
            if confirmed {
                self.pending_cleanup = None;
                if self.finish_uninstall(ctx, pending, true) {
                    changed = true;
                }
            } else if !open {
                self.pending_cleanup = None;
                if self.finish_uninstall(ctx, pending, false) {
                    changed = true;
                }
            }
        }
        changed
    }
}

fn market_external_link(
    item: &crate::api::MarketListingDto,
    sources: &[crate::api::MarketSourceDto],
) -> Option<(String, String)> {
    let source = sources.iter().find(|source| source.id == item.source_id);
    let kind = source.map(|source| source.kind.as_str()).unwrap_or("");
    let is_clawhub = kind == "clawhub" || item.source_id == "clawhub";
    if is_clawhub {
        let slug = if !item.path.is_empty() {
            item.path.clone()
        } else {
            let trimmed = item
                .id
                .strip_prefix("clawhub__")
                .or_else(|| item.id.split_once("__").map(|(_, rest)| rest))
                .unwrap_or(item.id.as_str());
            trimmed.to_owned()
        };
        let url = if !item.author.is_empty() && !slug.is_empty() {
            format!("https://clawhub.ai/{}/skills/{slug}", item.author)
        } else if !slug.is_empty() {
            format!("https://clawhub.ai/skills/{slug}")
        } else {
            "https://clawhub.ai".to_owned()
        };
        return Some((crate::i18n::tr("在 ClawHub 打开").to_owned(), url));
    }
    let is_techleads =
        matches!(kind, "techleads" | "tlc" | "tech-leads-club") || item.source_id == "techleads";
    if is_techleads {
        return Some((
            crate::i18n::tr("打开 Tech Leads Club").to_owned(),
            "https://tech-leads-club.github.io/agent-skills/".to_owned(),
        ));
    }
    None
}

/// Market detail: identity, metadata, dependencies, actions and install logs.
pub fn market_detail(
    ui: &mut egui::Ui,
    theme: &Theme,
    item: Option<&crate::api::MarketListingDto>,
    kind: &str,
    sources: &[crate::api::MarketSourceDto],
    warnings: &[String],
    log: Option<&MarketLogData>,
) -> Option<MarketAction> {
    let mut action = None;
    let enabled_sources: Vec<&crate::api::MarketSourceDto> =
        sources.iter().filter(|source| source.enabled).collect();
    if !enabled_sources.is_empty() {
        let names = enabled_sources
            .iter()
            .map(|source| {
                if source.name.is_empty() {
                    source.id.as_str()
                } else {
                    source.name.as_str()
                }
            })
            .collect::<Vec<_>>()
            .join(" · ");
        ui.label(
            RichText::new(format!("{}: {names}", crate::i18n::tr("已启用源")))
                .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                .color(theme.palette.label_tertiary),
        );
        ui.add_space(6.0);
    }
    if !warnings.is_empty() {
        for warning in warnings {
            ui.add(
                egui::Label::new(
                    RichText::new(warning.as_str())
                        .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                        .color(theme.palette.danger),
                )
                .wrap(),
            );
        }
        ui.add_space(6.0);
    }
    let Some(item) = item else {
        let message = if warnings.is_empty() {
            crate::i18n::tr("选择市场条目")
        } else {
            crate::i18n::tr("暂无市场条目")
        };
        detail_empty(ui, theme, Icon::Sparkles, message);
        return None;
    };
    detail_header(
        ui,
        theme,
        initial_of(item.name.as_str()).as_str(),
        item.name.as_str(),
        |ui| {
            if item.installed {
                Badge::new(crate::i18n::tr("已安装"))
                    .tone(Tone::Success)
                    .bordered(false)
                    .show(ui);
            }
            if !item.compatibility.is_empty() {
                Badge::new(crate::i18n::tr("兼容性风险"))
                    .tone(Tone::Warning)
                    .bordered(false)
                    .show(ui);
            }
        },
        |_| {},
    );
    ScrollArea::vertical()
        .id_salt("native-market-detail")
        .auto_shrink([false, false])
        .max_height((ui.available_height() - 8.0).max(120.0))
        .show(ui, |ui| {
            section(ui, theme, crate::i18n::tr("描述"), "", |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(if item.description.is_empty() {
                            item.id.as_str()
                        } else {
                            item.description.as_str()
                        })
                        .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Nav))
                        .color(theme.palette.label_secondary),
                    )
                    .wrap(),
                );
                if !item.compatibility.is_empty() {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(format!(
                            "{}: {}",
                            crate::i18n::tr("兼容性要求"),
                            item.compatibility
                        ))
                        .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                        .color(theme.palette.warning),
                    );
                }
                if let Some((label, url)) = market_external_link(item, sources) {
                    ui.add_space(8.0);
                    ui.hyperlink_to(label, url);
                }
                if !item.keywords.is_empty() {
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        for keyword in &item.keywords {
                            Badge::new(keyword.as_str()).bordered(false).show(ui);
                        }
                    });
                }
            });
            ui.add_space(12.0);
            section(ui, theme, crate::i18n::tr("市场信息"), "", |ui| {
                info_row(ui, theme, "ID", item.id.as_str());
                if !item.version.is_empty() {
                    ui.add_space(8.0);
                    info_row(ui, theme, crate::i18n::tr("版本"), item.version.as_str());
                }
                let source = if item.source_name.is_empty() {
                    item.source_id.as_str()
                } else {
                    item.source_name.as_str()
                };
                ui.add_space(8.0);
                info_row(ui, theme, crate::i18n::tr("来源"), source);
                if !item.author.is_empty() {
                    ui.add_space(8.0);
                    info_row(ui, theme, crate::i18n::tr("作者"), item.author.as_str());
                }
                if !item.license.is_empty() {
                    ui.add_space(8.0);
                    info_row(ui, theme, crate::i18n::tr("许可"), item.license.as_str());
                }
                if !item.category.is_empty() {
                    ui.add_space(8.0);
                    info_row(ui, theme, crate::i18n::tr("分类"), item.category.as_str());
                }
                if !item.updated_at.is_empty() {
                    ui.add_space(8.0);
                    info_row(
                        ui,
                        theme,
                        crate::i18n::tr("更新时间"),
                        item.updated_at.as_str(),
                    );
                }
            });
            if !item.skill_deps.is_empty()
                || !item.connector_deps.is_empty()
                || !item.deps.is_empty()
                || !item.uninstall_deps.is_empty()
            {
                ui.add_space(12.0);
                section(ui, theme, crate::i18n::tr("依赖"), "", |ui| {
                    if !item.skill_deps.is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(format!("{}:", crate::i18n::tr("依赖技能")))
                                    .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                                    .color(theme.palette.label_tertiary),
                            );
                            for dep in &item.skill_deps {
                                Badge::new(dep.as_str()).bordered(false).show(ui);
                            }
                        });
                        ui.add_space(6.0);
                    }
                    if !item.connector_deps.is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(format!("{}:", crate::i18n::tr("依赖连接器")))
                                    .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                                    .color(theme.palette.label_tertiary),
                            );
                            for dep in &item.connector_deps {
                                Badge::new(dep.as_str()).bordered(false).show(ui);
                            }
                        });
                        ui.add_space(6.0);
                    }
                    for (label, map) in [
                        (crate::i18n::tr("安装脚本"), &item.deps),
                        (crate::i18n::tr("卸载脚本"), &item.uninstall_deps),
                    ] {
                        if map.is_empty() {
                            continue;
                        }
                        ui.label(
                            RichText::new(label)
                                .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                                .color(theme.palette.label_tertiary),
                        );
                        for (platform, path) in map {
                            ui.label(
                                RichText::new(format!("{platform}: {path}"))
                                    .font(theme.font_id(TextRole::MonoSmall))
                                    .color(theme.palette.label_secondary),
                            );
                        }
                        ui.add_space(6.0);
                    }
                });
            }
            if kind == "connector" && !item.deps.is_empty() && !item.installed {
                ui.add_space(8.0);
                ui.label(
                    RichText::new(crate::i18n::tr("安装将执行该连接器的当前平台依赖脚本。"))
                        .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                        .color(theme.palette.label_secondary),
                );
            }
            if item.installed && kind == "connector" {
                ui.add_space(8.0);
                ui.label(
                    RichText::new(crate::i18n::tr("请在「本地」配置鉴权并刷新动作。"))
                        .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                        .color(theme.palette.label_secondary),
                );
            }
            ui.add_space(12.0);
            ui.horizontal_wrapped(|ui| {
                if !item.installed {
                    if Button::primary(crate::i18n::tr("安装")).show(ui).clicked() {
                        action = Some(MarketAction::Install {
                            source_id: item.source_id.clone(),
                            id: item.id.clone(),
                            name: item.name.clone(),
                            overwrite: false,
                        });
                    }
                } else {
                    if kind == "connector"
                        && Button::primary(crate::i18n::tr("配置连接器"))
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                    {
                        action = Some(MarketAction::ViewInstalled {
                            id: item.id.clone(),
                        });
                    }
                    if Button::new(crate::i18n::tr("重新安装"))
                        .size(ControlSize::Small)
                        .show(ui)
                        .clicked()
                    {
                        action = Some(MarketAction::Install {
                            source_id: item.source_id.clone(),
                            id: item.id.clone(),
                            name: item.name.clone(),
                            overwrite: true,
                        });
                    }
                    if Button::danger(crate::i18n::tr("卸载"))
                        .icon(Icon::Trash)
                        .size(ControlSize::Small)
                        .show(ui)
                        .clicked()
                    {
                        action = Some(MarketAction::Uninstall {
                            id: item.id.clone(),
                            name: item.name.clone(),
                            source_id: item.source_id.clone(),
                            has_uninstall_deps: !item.uninstall_deps.is_empty(),
                        });
                    }
                }
            });
            if let Some(log) = log {
                if log.has_content() {
                    ui.add_space(12.0);
                    let mut close = false;
                    egui::Frame::new()
                        .fill(theme.palette.surface_inset)
                        .stroke(egui::Stroke::new(1.0, theme.palette.border_subtle))
                        .corner_radius(egui::CornerRadius::same(theme.radius.card))
                        .inner_margin(egui::Margin::symmetric(12, 10))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(crate::i18n::tr("依赖脚本日志"))
                                        .font(theme.medium_font(12.0))
                                        .color(theme.palette.label_primary),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if Button::new(crate::i18n::tr("关闭"))
                                            .variant(ButtonVariant::Ghost)
                                            .size(ControlSize::Small)
                                            .show(ui)
                                            .clicked()
                                        {
                                            close = true;
                                        }
                                    },
                                );
                            });
                            ui.add_space(6.0);
                            if let Some(install) = &log.install {
                                for run in &install.deps_runs {
                                    if !run.phase.is_empty() && run.phase != "install" {
                                        continue;
                                    }
                                    ui.label(
                                        RichText::new(format!(
                                            "{} {}",
                                            run.connector_id, run.script
                                        ))
                                        .font(theme.font_id(TextRole::Caption))
                                        .color(theme.palette.label_secondary),
                                    );
                                    let log_text = if run.log.is_empty() {
                                        "—"
                                    } else {
                                        run.log.as_str()
                                    };
                                    ui.label(
                                        RichText::new(log_text)
                                            .font(theme.font_id(TextRole::MonoSmall))
                                            .color(theme.palette.label_tertiary),
                                    );
                                    ui.add_space(6.0);
                                }
                                if install.deps_runs.is_empty()
                                    && (!install.deps_script.is_empty()
                                        || !install.deps_log.is_empty())
                                {
                                    ui.label(
                                        RichText::new(install.deps_script.as_str())
                                            .font(theme.font_id(TextRole::Caption))
                                            .color(theme.palette.label_secondary),
                                    );
                                    let log_text = if install.deps_log.is_empty() {
                                        "—"
                                    } else {
                                        install.deps_log.as_str()
                                    };
                                    ui.label(
                                        RichText::new(log_text)
                                            .font(theme.font_id(TextRole::MonoSmall))
                                            .color(theme.palette.label_tertiary),
                                    );
                                }
                            }
                            if let Some(uninstall) = &log.uninstall {
                                for run in &uninstall.cleanup_runs {
                                    ui.label(
                                        RichText::new(format!(
                                            "{} {}",
                                            run.connector_id, run.script
                                        ))
                                        .font(theme.font_id(TextRole::Caption))
                                        .color(theme.palette.label_secondary),
                                    );
                                    let log_text = if run.log.is_empty() {
                                        "—"
                                    } else {
                                        run.log.as_str()
                                    };
                                    ui.label(
                                        RichText::new(log_text)
                                            .font(theme.font_id(TextRole::MonoSmall))
                                            .color(theme.palette.label_tertiary),
                                    );
                                    ui.add_space(6.0);
                                }
                                if uninstall.cleanup_runs.is_empty()
                                    && (!uninstall.cleanup_script.is_empty()
                                        || !uninstall.cleanup_log.is_empty())
                                {
                                    ui.label(
                                        RichText::new(uninstall.cleanup_script.as_str())
                                            .font(theme.font_id(TextRole::Caption))
                                            .color(theme.palette.label_secondary),
                                    );
                                    let log_text = if uninstall.cleanup_log.is_empty() {
                                        "—"
                                    } else {
                                        uninstall.cleanup_log.as_str()
                                    };
                                    ui.label(
                                        RichText::new(log_text)
                                            .font(theme.font_id(TextRole::MonoSmall))
                                            .color(theme.palette.label_tertiary),
                                    );
                                }
                            }
                        });
                    if close {
                        action = Some(MarketAction::CloseLog);
                    }
                }
            }
        });
    action
}

fn listing_key(item: &crate::api::MarketListingDto) -> String {
    format!("{}:{}", item.source_id, item.id)
}

fn is_cjk_ideograph(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF
    )
}

/// Single-glyph tile label for a project/session nav icon.
/// ASCII letters are uppercased; Chinese takes the first Hanzi (not pinyin);
/// leading whitespace, punctuation, symbols and emoji are skipped.
pub fn project_icon_glyph(name: &str) -> String {
    for ch in name.chars() {
        if ch.is_whitespace() {
            continue;
        }
        if ch.is_ascii_alphanumeric() {
            return ch.to_ascii_uppercase().to_string();
        }
        if is_cjk_ideograph(ch) {
            return ch.to_string();
        }
        if ch.is_alphanumeric() {
            return ch.to_uppercase().to_string();
        }
    }
    "?".to_owned()
}

/// Stable palette slot for a tile glyph: the same first glyph always gets the
/// same theme avatar color, across sessions and restarts.
pub fn project_icon_color_index(glyph: &str, palette_len: usize) -> usize {
    if palette_len == 0 {
        return 0;
    }
    let code = glyph.chars().next().map(|ch| ch as u32).unwrap_or(0);
    let mixed = code.wrapping_mul(2_654_435_761) >> 16;
    (mixed as usize) % palette_len
}

fn initial_of(name: &str) -> String {
    name.trim()
        .chars()
        .next()
        .map(|ch| ch.to_uppercase().to_string())
        .unwrap_or_else(|| "?".to_owned())
}

#[cfg(test)]
mod project_icon_tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn project_icon_glyphs_cover_latin_cjk_digits_and_fallbacks() {
        assert_eq!(project_icon_glyph("danmo-work"), "D");
        assert_eq!(project_icon_glyph("Danmo Novel"), "D");
        assert_eq!(project_icon_glyph("  models.dev"), "M");
        assert_eq!(project_icon_glyph("今日天气"), "今");
        assert_eq!(project_icon_glyph("默认项目"), "默");
        assert_eq!(project_icon_glyph("（微信）WeChat"), "微");
        assert_eq!(project_icon_glyph("5090显卡"), "5");
        assert_eq!(project_icon_glyph("🚀 Rocket"), "R");
        assert_eq!(project_icon_glyph("---"), "?");
    }

    #[test]
    fn market_row_prefers_the_description() {
        let item = crate::api::MarketListingDto {
            name: "pdf-extract".to_owned(),
            description: "从 PDF 中提取\n结构化文本。".to_owned(),
            source_id: "danmo-curated".to_owned(),
            source_name: "Danmo 精选".to_owned(),
            ..Default::default()
        };
        assert_eq!(market_row_subtitle(&item), "从 PDF 中提取 结构化文本。");

        let fallback = crate::api::MarketListingDto {
            source_name: "Danmo 精选".to_owned(),
            ..Default::default()
        };
        assert_eq!(market_row_subtitle(&fallback), "Danmo 精选");
    }

    #[test]
    fn one_line_collapses_whitespace() {
        assert_eq!(
            one_line("  先问清目标，\n再给方案。  "),
            "先问清目标， 再给方案。"
        );
    }

    #[test]
    fn project_icon_colors_are_stable_by_first_glyph() {
        let first = project_icon_color_index("今", 9);
        assert_eq!(first, project_icon_color_index("今", 9));
        assert!(first < 9);
        let colors: HashSet<usize> = ["D", "今", "默", "R", "M", "5"]
            .into_iter()
            .map(|glyph| project_icon_color_index(glyph, 9))
            .collect();
        assert!(
            colors.len() >= 3,
            "colors should spread across the palette: {colors:?}"
        );
        assert_eq!(project_icon_color_index("D", 0), 0);
    }
}
